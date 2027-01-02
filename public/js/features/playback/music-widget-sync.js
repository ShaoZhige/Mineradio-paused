// ============================================================================
// 23-music-widget-sync.js — 桌面悬浮窗（P2-2）：主窗侧入口 / 状态推送 / 控制
// ----------------------------------------------------------------------------
// 对齐二改版 `public/js/modules/07-fx/06-hotkeys.js:447-570` 的 musicWidget* 逻辑：
//   - 入口按钮动态插在均衡器按钮（#eq-control）后面；本仓库的均衡器在底部控制区
//     （#controls .control-cluster.modes），所以入口落在播放器控制区，而不是
//     panel-tabs；没有均衡器时退回二改版的 fallback（#playlist-panel .panel-tabs）。
//   - 点入口 → desktopWindow.toggleMusicWidget({})（Rust `toggle_music_widget`）：
//     无窗建窗、有窗关闭；成功后 toast「桌面小组件已开启 / 已关闭」。
//   - 悬浮窗开着时每 800ms 推一次完整状态（buildMusicWidgetStatePayload）；开窗
//     成功、控件/进度事件后立即补推。主窗 → 悬浮窗的状态由 Rust 直接 eval 注入
//     `window.__mineradioMusicWidgetPushState`，不走事件系统。
//   - 悬浮窗 → 主窗：desktopWindow.onMusicWidgetSeek / onMusicWidgetControl /
//     onMusicWidgetClosed（bridge 里是 100ms 轮询事件队列）→ 调现有
//     commitProgressSeek / togglePlay / nextTrack / prevTrack。
//   - 跨重启：二改版只记内存位置、不持久化开关（启动不自动开窗）。位置记忆由
//     Rust 侧落盘 data 目录（见 p3/music_widget.rs），这里只负责「启动默认隐藏」。
//
// 本文件是 ESM 叶子模块（原 js/modules/05-playback/23-music-widget-sync.js）：
//   - 保持原有 IIFE 结构，只把「挂 window.MineradioMusicWidget / 注册 boot 钩子」改成导出，
//     由 js/legacy/bridge.js 挂回 window 并在 boot 后调用 initMusicWidgetSync()。
//   - 依赖的 classic 全局（见下）一律在调用时经 window 取（ESM 早于 classic 模块求值）。
//
// 依赖的全局（classic 模块提供，调用时从 window 取）：
//   getDesktopWindowApi()        10-shell/04-desktop-overlay-fullscreen.js
//   currentDesktopSongMeta()     10-shell/04-desktop-overlay-fullscreen.js
//   currentDesktopLyricSnapshot()10-shell/04-desktop-overlay-fullscreen.js
//   commitProgressSeek()         06-lyrics/04-progress-seek.js
//   togglePlay() / nextTrack() / prevTrack()   05-playback/14-player-controls.js
//   showToast()                  09-idle-toast-libraries.js
//   window.MineradioI18n         core/i18n.js（由 bridge 挂到 window）
//   audio / playing              00-state/00-core-stores.js 等
// ============================================================================
const musicWidgetModule = (function () {
  'use strict';

  var PUSH_INTERVAL_MS = 800;
  var FOLLOW_UP_DELAY_MS = 260;
  var ENTRY_ROW_ID = 'music-widget-entry';
  var ENTRY_BTN_ID = 'music-widget-btn';
  // 二改版 music-widget.html 里入口按钮的显示器图标（19px 描边，跟随 currentColor）。
  var ENTRY_ICON_SVG = '<svg width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24" aria-hidden="true">'
    + '<rect x="3.5" y="4.5" width="17" height="13" rx="2.2"></rect>'
    + '<circle cx="12" cy="12.5" r="3.4"></circle>'
    + '<path d="M12 10.6v1.9l1.2.9"></path>'
    + '</svg>';

  var musicWidgetPushTimer = 0;
  var musicWidgetPushActive = false;
  var musicWidgetEventsBound = false;
  var musicWidgetUnsubscribers = [];
  var musicWidgetFollowUpTimer = 0;
  var musicWidgetInitialized = false;
  var musicWidgetLangHooked = false;
  var musicWidgetEntryRow = null;
  var musicWidgetEntryMountTimer = 0;

  // --------------------------------------------------------------------------
  // 小工具：i18n（xxxText(key, fallback, params) 模式，缺词回退中文）
  // --------------------------------------------------------------------------

  function musicWidgetText(key, fallback, params) {
    var text = fallback == null ? '' : String(fallback);
    try {
      var i18n = window.MineradioI18n;
      if (i18n && typeof i18n.t === 'function') {
        var translated = i18n.t(key, params);
        if (translated && translated !== key) text = String(translated);
      }
    } catch (_) {}
    if (params && typeof params === 'object') {
      Object.keys(params).forEach(function (name) {
        text = text.split('{' + name + '}').join(String(params[name]));
      });
    }
    return text;
  }

  // 桌面桥：与 10-shell/04-desktop-overlay-fullscreen.js 的 getDesktopWindowApi() 相同
  // 语义（浏览器里 window.desktopWindow 不存在 → 返回 null）。这里做一层防御，
  // 避免脚本执行顺序变化时直接抛 ReferenceError。
  function musicWidgetDesktopApi() {
    try {
      if (typeof window.getDesktopWindowApi === 'function') {
        var api = window.getDesktopWindowApi();
        if (api) return api;
      }
    } catch (_) {}
    var dw = window.desktopWindow;
    return dw && dw.isDesktop ? dw : null;
  }

  function musicWidgetLang() {
    try {
      var i18n = window.MineradioI18n;
      if (i18n) {
        if (typeof i18n.htmlLang === 'function') {
          var htmlLang = i18n.htmlLang();
          if (htmlLang) return String(htmlLang);
        }
        if (typeof i18n.getLanguage === 'function') {
          var raw = i18n.getLanguage();
          if (raw) return String(raw).replace(/_/g, '-');
        }
      }
    } catch (_) {}
    var docLang = document.documentElement && document.documentElement.lang;
    return docLang ? String(docLang) : 'zh-CN';
  }

  function musicWidgetAccent() {
    try {
      var fx = window.fx;
      if (fx && typeof fx.uiAccentColor === 'string' && fx.uiAccentColor) return fx.uiAccentColor;
    } catch (_) {}
    return '';
  }

  // 悬浮窗内的界面文案（按钮 title / 占位文案）。改语言后由下一次推送刷新。
  function musicWidgetLabels() {
    return {
      close: musicWidgetText('music_widget_close', '关闭桌面小组件'),
      closeAria: musicWidgetText('music_widget_close_aria', '关闭桌面小组件'),
      pin: musicWidgetText('music_widget_pin', '钉住桌面小组件'),
      unpin: musicWidgetText('music_widget_unpin', '取消钉住'),
      defaultTitle: musicWidgetText('music_widget_default_title', 'Mineradio'),
      defaultArtist: musicWidgetText('music_widget_default_artist', '未在播放'),
      noLyric: musicWidgetText('music_widget_no_lyric', '暂无歌词'),
      prev: musicWidgetText('music_widget_prev', '上一曲'),
      next: musicWidgetText('music_widget_next', '下一曲'),
      toggle: musicWidgetText('music_widget_toggle', '播放 / 暂停')
    };
  }

  // --------------------------------------------------------------------------
  // 主窗 → 悬浮窗 的状态 payload（字段与二改版一致，另加 lang/labels/accent）
  // --------------------------------------------------------------------------

  function buildMusicWidgetStatePayload() {
    var meta = { title: 'Mineradio', artist: '', cover: '' };
    try {
      if (typeof window.currentDesktopSongMeta === 'function') {
        var info = window.currentDesktopSongMeta();
        if (info && typeof info === 'object') {
          meta = {
            title: info.title || meta.title,
            artist: info.artist || '',
            cover: info.cover || ''
          };
        }
      }
    } catch (_) {}

    var lyricInfo = { text: '', progress: 0 };
    try {
      if (typeof window.currentDesktopLyricSnapshot === 'function') {
        var lyric = window.currentDesktopLyricSnapshot();
        if (lyric && typeof lyric === 'object') {
          lyricInfo = { text: lyric.text || '', progress: Number(lyric.progress) || 0 };
        }
      }
    } catch (_) {}

    var current = 0;
    var duration = 0;
    var media = null;
    try {
      if (typeof window.audio !== 'undefined' && window.audio) media = window.audio;
      if (media) {
        current = Number(media.currentTime);
        duration = Number(media.duration);
      }
    } catch (_) {}
    if (!isFinite(current) || current < 0) current = 0;
    if (!isFinite(duration) || duration < 0) duration = 0;

    // 播放态优先用全局 playing（外部音源 / 交叉淡化时 audio.paused 未必同步），
    // 没有全局变量时退回 audio.paused。
    var isPlaying = false;
    if (typeof window.playing === 'boolean') isPlaying = window.playing;
    else if (media) isPlaying = !media.paused && !media.ended;

    return {
      enabled: musicWidgetPushActive === true,
      title: meta.title || musicWidgetText('music_widget_default_title', 'Mineradio'),
      artist: meta.artist || '',
      cover: meta.cover || '',
      lyric: lyricInfo.text || '',
      lyricProgress: lyricInfo.progress,
      playing: isPlaying,
      currentTime: current,
      duration: duration,
      lang: musicWidgetLang(),
      labels: musicWidgetLabels(),
      accent: musicWidgetAccent()
    };
  }

  function pushMusicWidgetState() {
    if (!musicWidgetPushActive) return;
    var api = musicWidgetDesktopApi();
    if (!api || typeof api.updateMusicWidget !== 'function') {
      stopMusicWidgetPush();
      return;
    }
    var payload;
    try {
      payload = buildMusicWidgetStatePayload();
    } catch (error) {
      console.warn('music widget payload failed:', error);
      return;
    }
    try {
      // updateMusicWidget 只更新 Rust 侧缓存并转给已存在的悬浮窗，不会建窗。
      var pending = api.updateMusicWidget(payload);
      if (pending && typeof pending.then === 'function') {
        pending.then(function () {}, function () {});
      }
    } catch (error) {
      console.warn('music widget update failed:', error);
    }
  }

  // 控制 / seek 之后立即推一次，再在 FOLLOW_UP_DELAY_MS 后补推一次：
  // togglePlay 是 async、上一曲/下一曲换歌元数据也是异步落定的，靠 800ms 定时器
  // 最多晚一拍的反馈由这里的补推抹平。
  function scheduleMusicWidgetFollowUpPush() {
    if (musicWidgetFollowUpTimer) clearTimeout(musicWidgetFollowUpTimer);
    musicWidgetFollowUpTimer = setTimeout(function () {
      musicWidgetFollowUpTimer = 0;
      if (musicWidgetPushActive) pushMusicWidgetState();
    }, FOLLOW_UP_DELAY_MS);
  }

  // --------------------------------------------------------------------------
  // 推送开关 / 事件订阅生命周期
  // --------------------------------------------------------------------------

  function bindMusicWidgetEvents() {
    if (musicWidgetEventsBound) return;
    var api = musicWidgetDesktopApi();
    if (!api) return;
    musicWidgetEventsBound = true;
    if (typeof api.onMusicWidgetSeek === 'function') {
      var offSeek = api.onMusicWidgetSeek(handleMusicWidgetSeek);
      if (typeof offSeek === 'function') musicWidgetUnsubscribers.push(offSeek);
    }
    if (typeof api.onMusicWidgetControl === 'function') {
      var offControl = api.onMusicWidgetControl(handleMusicWidgetControl);
      if (typeof offControl === 'function') musicWidgetUnsubscribers.push(offControl);
    }
    if (typeof api.onMusicWidgetClosed === 'function') {
      var offClosed = api.onMusicWidgetClosed(handleMusicWidgetClosed);
      if (typeof offClosed === 'function') musicWidgetUnsubscribers.push(offClosed);
    }
  }

  function unbindMusicWidgetEvents() {
    musicWidgetEventsBound = false;
    var list = musicWidgetUnsubscribers;
    musicWidgetUnsubscribers = [];
    for (var i = 0; i < list.length; i++) {
      try {
        list[i]();
      } catch (_) {}
    }
  }

  function startMusicWidgetPush() {
    musicWidgetPushActive = true;
    syncMusicWidgetEntryButton();
    // 先订阅再推第一帧：避免悬浮窗首帧就绪后用户马上点按，事件却还没人收。
    bindMusicWidgetEvents();
    if (!musicWidgetPushTimer) {
      musicWidgetPushTimer = setInterval(pushMusicWidgetState, PUSH_INTERVAL_MS);
    }
    pushMusicWidgetState();
  }

  function stopMusicWidgetPush() {
    musicWidgetPushActive = false;
    if (musicWidgetPushTimer) {
      clearInterval(musicWidgetPushTimer);
      musicWidgetPushTimer = 0;
    }
    if (musicWidgetFollowUpTimer) {
      clearTimeout(musicWidgetFollowUpTimer);
      musicWidgetFollowUpTimer = 0;
    }
    // 退订后 bridge 的轮询定时器会自动停表（没有订阅不轮询）。
    unbindMusicWidgetEvents();
    syncMusicWidgetEntryButton();
  }

  // 悬浮窗被关掉（× / 主窗 toggle / 其它途径）：停止推送与事件轮询。
  // 下一轮 toggle 打开时会重新订阅（Rust open_widget 会清掉队列里上一轮的旧事件）。
  function handleMusicWidgetClosed() {
    stopMusicWidgetPush();
  }

  function clampMusicWidgetRatio(value) {
    // null / undefined / '' / 布尔不能被 Number() 悄悄转成 0 或 1（那会变成 seek 到 0）。
    if (value === null || value === undefined || value === '' || typeof value === 'boolean') return NaN;
    var ratio = Number(value);
    if (!isFinite(ratio)) return NaN;
    return Math.max(0, Math.min(1, ratio));
  }

  function handleMusicWidgetSeek(payload) {
    // 退订后 bridge 不会再派发；这里再兜一层，防止同批事件里 closed 之后残留的 seek 生效。
    if (!musicWidgetPushActive) return;
    var ratio = payload && typeof payload === 'object' ? clampMusicWidgetRatio(payload.ratio) : NaN;
    if (!isFinite(ratio)) return;
    var media = null;
    try {
      if (typeof window.audio !== 'undefined' && window.audio) media = window.audio;
    } catch (_) {}
    var total = media ? Number(media.duration) : 0;
    if (!isFinite(total) || total <= 0) return;
    var target = Math.max(0, Math.min(total, ratio * total));
    try {
      if (typeof window.commitProgressSeek === 'function') {
        // 二改版：commitProgressSeek(target, !!(audio && !audio.paused))
        window.commitProgressSeek(target, !!(media && !media.paused));
      } else if (media) {
        media.currentTime = target;
      } else {
        return;
      }
    } catch (error) {
      console.warn('music widget seek failed:', error);
      return;
    }
    pushMusicWidgetState();
    scheduleMusicWidgetFollowUpPush();
  }

  function handleMusicWidgetControl(payload) {
    if (!musicWidgetPushActive) return;
    var action = payload && payload.action;
    try {
      if (action === 'prev') {
        if (typeof window.prevTrack === 'function') window.prevTrack();
      } else if (action === 'next') {
        if (typeof window.nextTrack === 'function') window.nextTrack();
      } else if (action === 'toggle') {
        if (typeof window.togglePlay === 'function') {
          var pending = window.togglePlay();
          if (pending && typeof pending.catch === 'function') {
            pending.catch(function (error) { console.warn('music widget toggle failed:', error); });
          }
        }
      }
    } catch (error) {
      console.warn('music widget control failed:', error);
    }
    pushMusicWidgetState();
    scheduleMusicWidgetFollowUpPush();
  }

  // --------------------------------------------------------------------------
  // 入口按钮（主窗）：完全照二改版的动态注入，不改 14-player-controls.js
  // --------------------------------------------------------------------------

  function syncMusicWidgetEntryButton() {
    var btn = document.getElementById(ENTRY_BTN_ID);
    if (!btn) return;
    var active = musicWidgetPushActive === true;
    if (btn.classList) btn.classList.toggle('active', active);
    btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    btn.title = musicWidgetText('music_widget_entry_title', '桌面悬浮窗');
    btn.setAttribute('aria-label', musicWidgetText('music_widget_entry_aria', '桌面悬浮窗'));
  }

  function buildMusicWidgetEntryRow() {
    var row = document.createElement('div');
    row.id = ENTRY_ROW_ID;
    row.className = 'music-widget-entry';
    var btn = document.createElement('button');
    btn.id = ENTRY_BTN_ID;
    btn.type = 'button';
    btn.className = 'ctrl-btn music-widget-btn';
    btn.title = musicWidgetText('music_widget_entry_title', '桌面悬浮窗');
    btn.setAttribute('aria-label', musicWidgetText('music_widget_entry_aria', '桌面悬浮窗'));
    btn.setAttribute('aria-pressed', 'false');
    btn.innerHTML = ENTRY_ICON_SVG;
    btn.addEventListener('click', function (event) {
      if (event) {
        event.preventDefault();
        event.stopPropagation();
      }
      toggleMusicWidgetDesktop();
    });
    row.appendChild(btn);
    return row;
  }

  // 二改版挂载规则：插在 `#eq-control` 后面（均衡器在左侧歌单面板头部图标行，所以小组件
  // 按钮也跟着进图标行）；没有均衡器时 append 到 `#playlist-panel .queue-head-act`，再退回
  // `.panel-tabs`。幂等：已经紧挨着 EQ 按钮就不动 DOM。
  function musicWidgetPlaceEntryRow(row) {
    if (!row) return false;
    var eqWrap = document.getElementById('eq-control');
    if (eqWrap && eqWrap.parentNode) {
      if (row.parentNode !== eqWrap.parentNode || row.previousElementSibling !== eqWrap) {
        eqWrap.parentNode.insertBefore(row, eqWrap.nextSibling);
      }
      return true;
    }
    if (row.parentNode) return true;
    var headAct = document.querySelector('#playlist-panel .queue-head-act');
    if (headAct) { headAct.appendChild(row); return true; }
    var tabsRow = document.querySelector('#playlist-panel .panel-tabs');
    if (!tabsRow) return false;
    tabsRow.appendChild(row);
    return true;
  }

  function mountMusicWidgetEntryButton() {
    if (!musicWidgetEntryRow) musicWidgetEntryRow = document.getElementById(ENTRY_ROW_ID);
    if (!musicWidgetEntryRow) musicWidgetEntryRow = buildMusicWidgetEntryRow();
    if (!musicWidgetPlaceEntryRow(musicWidgetEntryRow)) return false;
    syncMusicWidgetEntryButton();
    return true;
  }

  // 面板骨架/均衡器按钮可能比本模块晚挂载（各模块初始化时序不同）：
  // 失败时最多重试 10 次（每次 200ms），并另在 DCL / load / 延时后再校正一次位置。
  function ensureMusicWidgetEntryMounted(attempt) {
    if (mountMusicWidgetEntryButton()) return;
    if (attempt >= 10) return;
    if (musicWidgetEntryMountTimer) clearTimeout(musicWidgetEntryMountTimer);
    musicWidgetEntryMountTimer = setTimeout(function () {
      musicWidgetEntryMountTimer = 0;
      ensureMusicWidgetEntryMounted(attempt + 1);
    }, 200);
  }

  function toggleMusicWidgetDesktop() {
    var api = musicWidgetDesktopApi();
    if (!api || typeof api.toggleMusicWidget !== 'function') {
      try {
        if (typeof window.showToast === 'function') {
          window.showToast(musicWidgetText('music_widget_toast_unavailable', '桌面小组件仅桌面版可用'));
        }
      } catch (_) {}
      return Promise.resolve({ ok: false, enabled: false, error: 'MUSIC_WIDGET_DESKTOP_API_UNAVAILABLE' });
    }
    return Promise.resolve()
      .then(function () { return api.toggleMusicWidget({}); })
      .then(function (res) {
        if (res && res.ok === true) {
          var enabled = res.enabled === true;
          try {
            if (typeof window.showToast === 'function') {
              window.showToast(enabled
                ? musicWidgetText('music_widget_toast_on', '桌面小组件已开启')
                : musicWidgetText('music_widget_toast_off', '桌面小组件已关闭'));
            }
          } catch (_) {}
          if (enabled) startMusicWidgetPush();
          else stopMusicWidgetPush();
        } else {
          console.warn('music widget toggle failed:', res && res.error);
        }
        return res;
      })
      .catch(function (error) {
        console.warn('music widget toggle failed:', error);
        return { ok: false, enabled: false, error: 'MUSIC_WIDGET_TOGGLE_FAILED' };
      });
  }

  // 入口样式自包含：模块自己补 <link href="css/music-widget-entry.css">，不依赖
  // Lead 改 index.html 的 <head>；已经由 index.html 引入过（href 带不带 ?v= 都算）就跳过。
  function ensureMusicWidgetEntryStyle() {
    try {
      if (document.querySelector('link[data-mineradio-music-widget-entry], link[href*="music-widget-entry.css"]')) return;
      var head = document.head || document.documentElement;
      if (!head) return;
      var link = document.createElement('link');
      link.rel = 'stylesheet';
      link.href = 'css/music-widget-entry.css';
      link.setAttribute('data-mineradio-music-widget-entry', '1');
      head.appendChild(link);
    } catch (_) {}
  }

  // --------------------------------------------------------------------------
  // 语言切换：刷新入口按钮提示 + 立即推一帧（悬浮窗的日期格式/文案跟着换）
  // i18n.onLanguageChange(fn) 没有取消订阅的返回值，注册一次即可。
  // --------------------------------------------------------------------------

  function bindMusicWidgetLanguage() {
    if (musicWidgetLangHooked) return;
    try {
      var i18n = window.MineradioI18n;
      if (!i18n || typeof i18n.onLanguageChange !== 'function') return;
      musicWidgetLangHooked = true;
      i18n.onLanguageChange(function () {
        syncMusicWidgetEntryButton();
        if (musicWidgetPushActive) pushMusicWidgetState();
      });
    } catch (_) {}
  }

  // --------------------------------------------------------------------------
  // 初始化
  // --------------------------------------------------------------------------

  function initMusicWidgetSync() {
    if (musicWidgetInitialized) return;
    musicWidgetInitialized = true;
    ensureMusicWidgetEntryStyle();
    bindMusicWidgetLanguage();

    var runMountPass = function () { ensureMusicWidgetEntryMounted(0); };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', runMountPass);
    } else {
      runMountPass();
    }
    // 均衡器按钮可能晚一步才挂进 DOM：等 load 完再校正一次位置，并给一个延时兜底。
    try {
      window.addEventListener('load', function () { setTimeout(runMountPass, 50); });
    } catch (_) {}
    setTimeout(runMountPass, 1200);
  }

  // 导出给 bridge：API 对象与初始化入口（挂 window / 延迟初始化由 bridge 负责）。
  return {
    api: {
      isActive: function () { return musicWidgetPushActive === true; },
      toggle: toggleMusicWidgetDesktop,
      start: startMusicWidgetPush,
      stop: stopMusicWidgetPush,
      push: pushMusicWidgetState,
      buildPayload: buildMusicWidgetStatePayload,
      mount: mountMusicWidgetEntryButton
    },
    init: initMusicWidgetSync
  };
})();

export const MineradioMusicWidget = musicWidgetModule.api;
export const initMusicWidgetSync = musicWidgetModule.init;
