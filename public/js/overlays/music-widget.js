    'use strict';
    // Mineradio 4.2.0 P2-2 桌面悬浮窗（Tauri 版，照二改版 public/music-widget.html 移植）。
    // 与 Electron 版的差异只在「窗口怎么拖」「状态从哪来」：
    //   - 拖动：Electron 用 -webkit-app-region:drag；这里改为 mousedown → desktopWindow.startMusicWidgetDrag()
    //     → Rust start_dragging()，按钮/进度条/关闭按钮不触发窗口拖动。
    //   - 状态：Rust 在 on_page_load(Finished) 推第一帧、之后每次 update_music_widget 再推；
    //     bridge 补丁把它派发给 onMusicWidgetState 的订阅者（本页的 applyState）。
    //     payload 形状照二改版 buildMusicWidgetStatePayload：{title,artist,cover,lyric,playing,currentTime,duration}；
    //     另有三项可选扩展：lang（语言，跟随主窗）、labels（界面文案）、accent（主题色）。
    //   - 控制/seek/close：desktopWindow.controlMusicWidget / seekMusicWidget / closeMusicWidget（照旧）。
    var api = window.desktopWindow || null;
    var clockEl = document.getElementById('clock');
    var dateEl = document.getElementById('date');
    var widgetEl = document.getElementById('widget');
    var coverEl = document.getElementById('cover');
    var titleEl = document.getElementById('title');
    var artistEl = document.getElementById('artist');
    var lyricEl = document.getElementById('lyric');
    var fillEl = document.getElementById('fill');
    var trackEl = document.getElementById('track');
    var curTimeEl = document.getElementById('curTime');
    var durTimeEl = document.getElementById('durTime');
    var closeBtn = document.getElementById('closeBtn');
    var pinBtn = document.getElementById('pinBtn');
    var prevBtn = document.getElementById('prevBtn');
    var nextBtn = document.getElementById('nextBtn');
    var toggleBtn = document.getElementById('toggleBtn');
    var toggleIcon = document.getElementById('toggleIcon');
    var WEAKDAYS = ['星期日', '星期一', '星期二', '星期三', '星期四', '星期五', '星期六'];
    var DEFAULT_LABELS = {
      close: '关闭桌面小组件',
      closeAria: '关闭桌面小组件',
      pin: '钉住桌面小组件',
      unpin: '取消钉住',
      defaultTitle: 'Mineradio',
      defaultArtist: '未在播放',
      noLyric: '暂无歌词',
      prev: '上一曲',
      next: '下一曲',
      toggle: '播放 / 暂停'
    };
    var labels = {
      close: DEFAULT_LABELS.close,
      closeAria: DEFAULT_LABELS.closeAria,
      pin: DEFAULT_LABELS.pin,
      unpin: DEFAULT_LABELS.unpin,
      defaultTitle: DEFAULT_LABELS.defaultTitle,
      defaultArtist: DEFAULT_LABELS.defaultArtist,
      noLyric: DEFAULT_LABELS.noLyric,
      prev: DEFAULT_LABELS.prev,
      next: DEFAULT_LABELS.next,
      toggle: DEFAULT_LABELS.toggle
    };
    var DEFAULT_ACCENT = { accent: '#00f5d4', soft: '#9cffdf', rgb: '0,245,212', softRgb: '156,255,223' };
    var lang = 'zh-CN';
    var state = { title: 'Mineradio', artist: '', cover: '', lyric: '', playing: false, currentTime: 0, duration: 0 };
    var pinned = false;
    var pinInitialized = false;
    var seekDragState = null;
    var lastPointerSeekAt = 0;

    function pad(n) { return (n < 10 ? '0' : '') + n; }
    function fmtTime(sec) {
      sec = Number(sec) || 0;
      if (!isFinite(sec) || sec < 0) sec = 0;
      var m = Math.floor(sec / 60);
      var s = Math.floor(sec % 60);
      return m + ':' + pad(s);
    }
    function isZh() { return /^zh/i.test(String(lang || '')); }
    function tickClock() {
      var d = new Date();
      clockEl.textContent = pad(d.getHours()) + ':' + pad(d.getMinutes()) + ':' + pad(d.getSeconds());
      if (isZh()) {
        dateEl.textContent = (d.getFullYear()) + '年' + (d.getMonth() + 1) + '月' + d.getDate() + '日 ' + WEAKDAYS[d.getDay()];
        return;
      }
      // 非中文界面：用 Intl 按当前语言格式化日期；WebView2 不支持时退回中文格式。
      try {
        dateEl.textContent = new Intl.DateTimeFormat(lang, {
          month: 'long', day: 'numeric', weekday: 'long'
        }).format(d);
      } catch (err) {
        dateEl.textContent = d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' + WEAKDAYS[d.getDay()];
      }
    }

    // ---- 主题色：把主窗 accent（#rrggbb）写进 CSS 变量；非法值回退二改版默认青绿 ----
    function parseHex(value) {
      var m = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(value || '').trim());
      if (!m) return null;
      var hex = m[1];
      if (hex.length === 3) hex = hex.charAt(0) + hex.charAt(0) + hex.charAt(1) + hex.charAt(1) + hex.charAt(2) + hex.charAt(2);
      return {
        r: parseInt(hex.slice(0, 2), 16),
        g: parseInt(hex.slice(2, 4), 16),
        b: parseInt(hex.slice(4, 6), 16)
      };
    }
    function toHex(c) { return '#' + padHex(c.r) + padHex(c.g) + padHex(c.b); }
    function padHex(n) { var s = Math.max(0, Math.min(255, Math.round(n))).toString(16); return s.length < 2 ? '0' + s : s; }
    function applyAccent(value) {
      var root = document.documentElement.style;
      var c = parseHex(value);
      if (!c) {
        root.setProperty('--mw-accent', DEFAULT_ACCENT.accent);
        root.setProperty('--mw-accent-soft', DEFAULT_ACCENT.soft);
        root.setProperty('--mw-accent-rgb', DEFAULT_ACCENT.rgb);
        root.setProperty('--mw-soft-rgb', DEFAULT_ACCENT.softRgb);
        root.setProperty('--mw-border', 'rgba(' + DEFAULT_ACCENT.softRgb + ',.22)');
        root.setProperty('--mw-glow', 'rgba(' + DEFAULT_ACCENT.rgb + ',.30)');
        return;
      }
      // soft = accent 与白色 40% 混合（二改版 #00f5d4 → #9cffdf 是同一方向的浅色）
      var soft = {
        r: Math.round(c.r + (255 - c.r) * 0.40),
        g: Math.round(c.g + (255 - c.g) * 0.40),
        b: Math.round(c.b + (255 - c.b) * 0.40)
      };
      var rgb = c.r + ',' + c.g + ',' + c.b;
      var softRgb = soft.r + ',' + soft.g + ',' + soft.b;
      root.setProperty('--mw-accent', toHex(c));
      root.setProperty('--mw-accent-soft', toHex(soft));
      root.setProperty('--mw-accent-rgb', rgb);
      root.setProperty('--mw-soft-rgb', softRgb);
      root.setProperty('--mw-border', 'rgba(' + softRgb + ',.22)');
      root.setProperty('--mw-glow', 'rgba(' + rgb + ',.30)');
    }

    function applyLabels(next) {
      if (!next || typeof next !== 'object') return;
      for (var key in labels) {
        if (Object.prototype.hasOwnProperty.call(labels, key) && typeof next[key] === 'string' && next[key]) {
          labels[key] = next[key];
        }
      }
      closeBtn.title = labels.close;
      closeBtn.setAttribute('aria-label', labels.closeAria);
      syncPinUi();
      prevBtn.title = labels.prev;
      prevBtn.setAttribute('aria-label', labels.prev);
      nextBtn.title = labels.next;
      nextBtn.setAttribute('aria-label', labels.next);
      toggleBtn.title = labels.toggle;
      toggleBtn.setAttribute('aria-label', labels.toggle);
      if (!state.artist) artistEl.textContent = labels.defaultArtist;
      if (!state.lyric) lyricEl.textContent = labels.noLyric;
    }

    function renderProgress(overrideRatio) {
      var duration = state.duration || 0;
      var current = Math.max(0, Math.min(duration, Number(state.currentTime) || 0));
      var ratio = (typeof overrideRatio === 'number' && isFinite(overrideRatio))
        ? Math.max(0, Math.min(1, overrideRatio))
        : (duration > 0 ? current / duration : 0);
      fillEl.style.width = Math.round(ratio * 1000) / 10 + '%';
      curTimeEl.textContent = fmtTime(ratio * duration);
      durTimeEl.textContent = duration > 0 ? fmtTime(duration) : '0:00';
    }
    function renderToggleIcon(playing) {
      toggleIcon.innerHTML = playing
        ? '<path d="M7 5h3v14H7zM14 5h3v14h-3z"/>'
        : '<path d="M7 5l12 7-12 7z"/>';
    }

    // ---- 钉住：整窗鼠标穿透，只让图钉与关闭按钮恢复交互（轮询在 Rust 侧） ----
    function pinInteractiveRects() {
      var result = [];
      var buttons = [pinBtn, closeBtn];
      var scale = window.devicePixelRatio || 1;
      for (var i = 0; i < buttons.length; i++) {
        var r = buttons[i].getBoundingClientRect();
        // Rust 的窗口/光标坐标是物理像素；CSS 矩形要按 DPI 缩放后再交过去。
        result.push({ x: r.left * scale, y: r.top * scale, w: r.width * scale, h: r.height * scale });
      }
      return result;
    }
    function syncPinUi() {
      pinBtn.setAttribute('aria-pressed', pinned ? 'true' : 'false');
      pinBtn.title = pinned ? labels.unpin : labels.pin;
      pinBtn.setAttribute('aria-label', pinBtn.title);
      document.body.classList.toggle('pinned', pinned);
    }
    function sendPinToBackend() {
      if (!api || typeof api.setMusicWidgetPinned !== 'function') return;
      try {
        var result = api.setMusicWidgetPinned(pinned, pinned ? pinInteractiveRects() : []);
        if (result && typeof result.catch === 'function') result.catch(function () {});
      } catch (_) {}
    }
    function setPinned(next, notify) {
      next = next === true;
      var changed = pinned !== next;
      pinned = next;
      if (pinned) seekDragState = null;
      syncPinUi();
      if (notify && changed) sendPinToBackend();
    }

    function applyState(payload) {
      payload = payload || {};
      if (payload.labels && typeof payload.labels === 'object') applyLabels(payload.labels);
      if (typeof payload.lang === 'string' && payload.lang) {
        lang = payload.lang;
        document.documentElement.lang = lang;
      }
      if (typeof payload.accent === 'string') applyAccent(payload.accent);
      // pinned 只认第一帧：之后主窗的进度推送不覆盖本页刚切换的钉住状态。
      if (typeof payload.pinned === 'boolean' && !pinInitialized) {
        pinInitialized = true;
        setPinned(payload.pinned, true);
      }
      state.title = payload.title || labels.defaultTitle || 'Mineradio';
      state.artist = payload.artist || '';
      state.cover = payload.cover || '';
      state.lyric = payload.lyric || '';
      state.playing = payload.playing === true;
      state.currentTime = Number(payload.currentTime) || 0;
      state.duration = Number(payload.duration) || 0;
      titleEl.textContent = state.title;
      artistEl.textContent = state.artist || labels.defaultArtist;
      lyricEl.textContent = state.lyric || labels.noLyric;
      if (state.cover) {
        coverEl.src = state.cover;
        coverEl.style.opacity = '1';
      } else {
        coverEl.removeAttribute('src');
        coverEl.style.opacity = '0.25';
      }
      renderToggleIcon(state.playing);
      renderProgress();
      tickClock();
    }

    // ---- 进度条：拖动即时预览，松手才 seek；单击直接 seek（照二改版） ----
    function ratioAt(clientX) {
      var rect = trackEl.getBoundingClientRect();
      if (!rect.width) return null;
      return Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    }
    function sendSeek(ratio) {
      if (api && typeof api.seekMusicWidget === 'function') api.seekMusicWidget(ratio);
    }
    function updateSeekDrag(clientX) {
      var ratio = ratioAt(clientX);
      if (ratio === null) return;
      renderProgress(ratio);
      if (seekDragState) seekDragState.ratio = ratio;
    }
    function commitSeekDrag() {
      if (seekDragState && typeof seekDragState.ratio === 'number' && seekDragState.moved) {
        sendSeek(seekDragState.ratio);
        lastPointerSeekAt = Date.now();
      }
      seekDragState = null;
    }
    trackEl.addEventListener('click', function (e) {
      if (pinned) return;
      // 一次指针点击会先后触发 pointerup(commit) 与 click：不重复发 seek。
      if (Date.now() - lastPointerSeekAt < 400) return;
      var ratio = ratioAt(e.clientX);
      if (ratio === null) return;
      sendSeek(ratio);
    });
    trackEl.addEventListener('pointerdown', function (e) {
      if (pinned) return;
      if (e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      seekDragState = { ratio: 0, moved: false };
      try { trackEl.setPointerCapture(e.pointerId); } catch (err) { }
      updateSeekDrag(e.clientX);
    });
    trackEl.addEventListener('pointermove', function (e) {
      if (!seekDragState) return;
      seekDragState.moved = true;
      updateSeekDrag(e.clientX);
    });
    trackEl.addEventListener('pointerup', function (e) {
      if (!seekDragState) return;
      updateSeekDrag(e.clientX);
      commitSeekDrag();
    });
    trackEl.addEventListener('pointercancel', function () {
      seekDragState = null;
      renderProgress();
    });

    // ---- 播放控制：上一曲 / 播放暂停 / 下一曲 ----
    function widgetControl(action) {
      if (api && typeof api.controlMusicWidget === 'function') api.controlMusicWidget(action);
    }
    prevBtn.addEventListener('click', function (e) { e.preventDefault(); widgetControl('prev'); });
    nextBtn.addEventListener('click', function (e) { e.preventDefault(); widgetControl('next'); });
    toggleBtn.addEventListener('click', function (e) { e.preventDefault(); widgetControl('toggle'); });
    pinBtn.addEventListener('click', function (e) {
      e.preventDefault();
      e.stopPropagation();
      setPinned(!pinned, true);
    });
    closeBtn.addEventListener('click', function (e) {
      e.preventDefault();
      e.stopPropagation();
      if (api && typeof api.closeMusicWidget === 'function') api.closeMusicWidget();
    });
    // 二改版里的空回调（渲染端执行后会推送新状态）；保留注册以保持页面结构一致。
    if (api && typeof api.onMusicWidgetControl === 'function') {
      api.onMusicWidgetControl(function (payload) {
        if (payload && payload.action === 'toggle') {
          // 主窗执行 toggle 后会推新状态（含 playing），此处无需额外处理。
        }
      });
    }

    // ---- 窗口拖动：照 Electron 的 -webkit-app-region:drag 区域（整张卡片 minus 按钮/进度条/关闭） ----
    widgetEl.addEventListener('mousedown', function (e) {
      if (pinned) return;
      if (e.button !== 0) return;
      var target = e.target;
      if (target && target.closest && target.closest('button, .mw-progress, .mw-track')) return;
      if (!api || typeof api.startMusicWidgetDrag !== 'function') return;
      e.preventDefault();
      api.startMusicWidgetDrag();
    });
    // 禁止图片拖拽幽灵 / 右键 WebView 菜单 / 文本选择拖动。
    widgetEl.addEventListener('dragstart', function (e) { e.preventDefault(); });
    document.addEventListener('contextmenu', function (e) { e.preventDefault(); });
    window.addEventListener('resize', function () {
      if (pinned) sendPinToBackend();
    });

    tickClock();
    setInterval(tickClock, 250);
    renderProgress();
    syncPinUi();
    if (api && typeof api.onMusicWidgetState === 'function') {
      api.onMusicWidgetState(applyState);
    }
    document.body.classList.add('show');
  