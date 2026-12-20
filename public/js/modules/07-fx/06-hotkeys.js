// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function hotkeysText(key, fallback, params) {
  var i18n = (typeof window !== 'undefined' && window.MineradioI18n) || null;
  var text = i18n && typeof i18n.t === 'function' ? i18n.t(key, params) : '';
  if (text && text !== key) {
    if (params && typeof params === "object") {
      Object.keys(params).forEach(function (field) {
        text = text.split('{' + field + '}').join(String(params[field]));
      });
    }
    return text;
  }
  if (fallback == null) return key;
  var out = String(fallback);
  if (params && typeof params === "object") {
    Object.keys(params).forEach(function (field) {
      out = out.split('{' + field + '}').join(String(params[field]));
    });
  }
  return out;
}
function saveHotkeySettings() {
  try { localStorage.setItem(HOTKEY_SETTINGS_STORE_KEY, JSON.stringify(hotkeySettings || getHotkeyDefaults())); } catch (e) { }
}
function hotkeyActionMeta(actionKey) {
  for (var i = 0; i < hotkeyActionsList().length; i++) {
    if (hotkeyActionsList()[i].key === actionKey) return hotkeyActionsList()[i];
  }
  return null;
}
function isModifierKeyCode(code) {
  return /^(ControlLeft|ControlRight|ShiftLeft|ShiftRight|AltLeft|AltRight|MetaLeft|MetaRight)$/i.test(String(code || ''));
}
function normalizeHotkeyEvent(e) {
  if (!e || isModifierKeyCode(e.code)) return '';
  var mods = [];
  if (e.ctrlKey) mods.push('Ctrl');
  if (e.altKey) mods.push('Alt');
  if (e.shiftKey) mods.push('Shift');
  if (e.metaKey) mods.push('Meta');
  var code = e.code || '';
  if (!code && e.key) code = String(e.key).length === 1 ? 'Key' + String(e.key).toUpperCase() : String(e.key);
  if (!code) return '';
  return mods.concat([code]).join('+');
}
function hotkeyDisplayPart(part) {
  if (part === 'Ctrl') return 'Ctrl';
  if (part === 'Alt') return 'Alt';
  if (part === 'Shift') return 'Shift';
  if (part === 'Meta') return 'Win';
  if (part === 'Space') return 'Space';
  if (part === 'ArrowLeft') return 'Left';
  if (part === 'ArrowRight') return 'Right';
  if (part === 'ArrowUp') return 'Up';
  if (part === 'ArrowDown') return 'Down';
  if (/^Key[A-Z]$/.test(part)) return part.slice(3);
  if (/^Digit[0-9]$/.test(part)) return part.slice(5);
  if (/^Numpad[0-9]$/.test(part)) return 'Num' + part.slice(6);
  return part.replace(/^Equal$/, '=').replace(/^Minus$/, '-');
}
function formatHotkey(hotkey) {
  hotkey = String(hotkey || '').trim();
  if (!hotkey) return hotkeysText('bg_media_unset', '未设置');
  return hotkey.split('+').map(hotkeyDisplayPart).join(' + ');
}
function hotkeyToAccelerator(hotkey) {
  var parts = String(hotkey || '').split('+').filter(Boolean);
  if (!parts.length) return '';
  return parts.map(function (part) {
    if (part === 'Ctrl') return 'Control';
    if (part === 'Alt') return 'Alt';
    if (part === 'Shift') return 'Shift';
    if (part === 'Meta') return 'Super';
    if (part === 'Space') return 'Space';
    if (part === 'ArrowLeft') return 'Left';
    if (part === 'ArrowRight') return 'Right';
    if (part === 'ArrowUp') return 'Up';
    if (part === 'ArrowDown') return 'Down';
    if (/^Key[A-Z]$/.test(part)) return part.slice(3);
    if (/^Digit[0-9]$/.test(part)) return part.slice(5);
    return part;
  }).join('+');
}
function hotkeyDuplicateMap(scope) {
  var map = {};
  var source = (hotkeySettings && hotkeySettings[scope]) || {};
  Object.keys(source).forEach(function (action) {
    var key = String(source[action] || '').trim();
    if (!key) return;
    map[key] = (map[key] || 0) + 1;
  });
  return map;
}
function executeHotkeyAction(actionKey, source) {
  if (actionKey === 'togglePlay') return togglePlay();
  if (actionKey === 'prevTrack') return prevTrack(true);
  if (actionKey === 'nextTrack') return nextTrack(true);
  if (actionKey === 'volumeUp') return adjustVolumeByKeyboard(0.05);
  if (actionKey === 'volumeDown') return adjustVolumeByKeyboard(-0.05);
  if (actionKey === 'toggleLike' || actionKey === 'toggle-like') return runToggleLikeHotkey();
  if (actionKey === 'toggleQueue' || actionKey === 'toggle-queue') return runToggleQueueHotkey();
  if (actionKey === 'toggleFullscreen') return toggleFullscreen();
  if (actionKey === 'toggleDesktopInteraction') {
    var api = getDesktopWindowApi && getDesktopWindowApi();
    if (!api || typeof api.getState !== 'function') return;
    return api.getState().then(function (state) {
      if (state && state.isDesktopEmbedded) {
        fx.wallpaperMode = false;
        updateFxInputs();
        return applyWallpaperModeState(true).then(function (result) {
          if (result && result.ok === true) showToast(hotkeysText('hotkey_exited_fullscreen'));
          return result;
        });
      }
      fx.wallpaperMode = true;
      updateFxInputs();
      return applyWallpaperModeState(true).then(function (result) {
        if (result && result.ok === true) showToast(hotkeysText('bind_full_desktop_on') + desktopInteractionHotkeyHint());
        return result;
      });
    }).catch(function () { });
  }
  if (actionKey === 'toggleDesktopLyrics') return toggleFx('desktopLyrics');
}
// P0-5：收藏 / 队列。收藏走与红心按钮相同的 toggleLikeCurrent()（内部 → toggleLikeSong → 平台适配器，
// 会自行 toast「已红心/已取消」或未登录/不支持的提示）；队列走队列按钮同一个 toggleMiniQueue()。
// 两者都做了存在性守卫，避免模块缺失时热键抛错。
function runToggleLikeHotkey() {
  if (typeof toggleLikeCurrent !== 'function') return;
  var song = typeof currentCoverSong === 'function' ? currentCoverSong() : null;
  if (!song) {
    if (typeof showToast === 'function') showToast(hotkeysText('hotkey_toggle_like_no_song', '当前没有可收藏的歌曲'));
    return;
  }
  try {
    var result = toggleLikeCurrent();
    if (result && typeof result.catch === 'function') {
      result.catch(function (err) { console.warn('[Hotkeys] toggleLike failed:', err && (err.message || err)); });
    }
    return result;
  } catch (err) {
    console.warn('[Hotkeys] toggleLike failed:', err && (err.message || err));
  }
}
function runToggleQueueHotkey() {
  if (typeof toggleMiniQueue !== 'function') return;
  try { return toggleMiniQueue(); } catch (err) { console.warn('[Hotkeys] toggleQueue failed:', err && (err.message || err)); }
}
function desktopInteractionHotkeyHint() {
  var binding = hotkeySettings && hotkeySettings.global && hotkeySettings.global.toggleDesktopInteraction;
  return binding ? (hotkeysText('hotkey_press') + formatHotkey(binding) + hotkeysText('hotkey_fullscreen_toggle')) : hotkeysText('hotkey_fullscreen_hint');
}
function handleConfiguredLocalHotkey(e) {
  if (!hotkeySettings || !hotkeySettings.local || isTypingTarget(e.target)) return false;
  if (hotkeyCaptureState || document.getElementById('hotkey-modal') && document.getElementById('hotkey-modal').classList.contains('show')) return false;
  if (freeCamera && freeCamera.active && /^(KeyW|KeyA|KeyS|KeyD|KeyQ|KeyE|Space|ShiftLeft|ShiftRight|ControlLeft|ControlRight)$/.test(e.code)) return false;
  var combo = normalizeHotkeyEvent(e);
  if (!combo) return false;
  var duplicate = hotkeyDuplicateMap('local');
  for (var i = 0; i < hotkeyActionsList().length; i++) {
    var action = hotkeyActionsList()[i];
    if (hotkeySettings.local[action.key] !== combo) continue;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat && !/^volume/.test(action.key)) return true;
    if (duplicate[combo] > 1) return true;
    executeHotkeyAction(action.key, 'local');
    return true;
  }
  return false;
}
function shouldSuppressDefaultConfiguredHotkey(e) {
  if (!hotkeySettings || !hotkeySettings.local) return false;
  var combo = normalizeHotkeyEvent(e);
  if (!combo) return false;
  for (var i = 0; i < hotkeyActionsList().length; i++) {
    var action = hotkeyActionsList()[i];
    if (action.local === combo && hotkeySettings.local[action.key] !== combo) return true;
  }
  return false;
}
// 按钮本体已改为在 index.html 里静态声明（标题栏「?」与「DIY」之间），
// 这里只负责补上重贴订阅：词典异步加载，创建时常常还没就绪，
// hotkeysText() 会返回键名本身（按钮上显示 "hotkey_hotkey"）。它不在控制台的重建范围内，
// 必须单独订阅语言就绪/切换。
// The button itself is now declared statically in index.html (title bar, between "?" and
// "DIY"); this only keeps the relabel subscription. The dictionary loads asynchronously, so
// at creation time the key usually has not arrived and hotkeysText() would return the key
// itself. It sits outside the console rebuild, so it needs its own language subscription.
function ensureHotkeySettingsButton() {
  relabelHotkeySettingsButton();
  if (ensureHotkeySettingsButton._relabelBound) return;
  ensureHotkeySettingsButton._relabelBound = true;
  if (typeof window !== 'undefined' && window.MineradioI18n
    && typeof window.MineradioI18n.onLanguageChange === 'function') {
    window.MineradioI18n.onLanguageChange(function () { relabelHotkeySettingsButton(); });
  }
}
function relabelHotkeySettingsButton() {
  var btn = document.getElementById('hotkey-settings-btn');
  if (btn) btn.textContent = hotkeysText('hotkey_hotkey');
}
// 弹窗的结构文案（外壳/标题/关闭键/页签/提示）由 hotkeysText() 拼成，而词典是异步加载的。
// 这个函数只在 bindHotkeySettings() 里跑一次：词典没就绪时 hotkeysText() 返回键名，
// 键名会被固化进 innerHTML —— 后果是**关闭按钮（hotkey_close_btn）根本不渲染**
// （它本身是一段 HTML 字符串，缺键时只剩纯文本），弹窗只能靠 Esc 关。
// 修法：把结构抽成 hotkeyDialogShell()，每次打开都重建外壳并重新取词。
//
// The dialog shell is assembled from hotkeysText() output while the dictionary loads
// asynchronously, and this function used to run exactly once. With no dictionary the calls
// returned key names baked permanently into innerHTML — which meant hotkey_close_btn (an HTML
// string) never rendered, leaving no close button at all. Fix: keep the shell in a function and
// rebuild it on every open so the text is re-read.
function hotkeyDialogShell() {
  return hotkeysText('hotkey_dialog_open') +
    '<div class="hotkey-head">' +
    hotkeysText('hotkey_dialog_title') +
    hotkeysText('hotkey_close_btn') +
    '</div>' +
    '<div class="hotkey-toolbar">' +
    hotkeysText('hotkey_tabs') +
    hotkeysText('hotkey_note') +
    '</div>' +
    '<div id="hotkey-local-section" class="hotkey-section active"></div>' +
    '<div id="hotkey-global-section" class="hotkey-section"></div>' +
    hotkeysText('hotkey_capture_tip') +
    '</div>';
}

// 关闭键缺键时的兜底：即使词典永远拿不到热键文案，关闭按钮也必须存在，
// 不能让用户只能按 Esc。§hotkey_close_btn 就是这个按钮本身。
// Fallback for the close button: even if the dictionary never loads, the button must exist —
// the user must not be left with Esc as the only way out. The key is the button itself.
var HOTKEY_CLOSE_FALLBACK = '<button class="hotkey-close" type="button" data-hotkey-close aria-label="\u5173\u95ed">\u00d7</button>';

function ensureHotkeyModal() {
  var modal = document.getElementById('hotkey-modal');
  if (modal) return modal;
  modal = document.createElement('div');
  modal.id = 'hotkey-modal';
  modal.className = 'hotkey-modal';
  modal.innerHTML = hotkeyDialogShell();
  if (!modal.querySelector('[data-hotkey-close]')) {
    var head = modal.querySelector('.hotkey-head');
    if (head) head.insertAdjacentHTML('beforeend', HOTKEY_CLOSE_FALLBACK);
  }
  document.body.appendChild(modal);
  modal.addEventListener('click', function (e) {
    if (e.target === modal || e.target.closest('[data-hotkey-close]')) closeHotkeySettings();
    var scopeBtn = e.target.closest('[data-hotkey-scope]');
    if (scopeBtn) setHotkeyModalScope(scopeBtn.getAttribute('data-hotkey-scope'));
    var bindBtn = e.target.closest('[data-hotkey-bind]');
    if (bindBtn) startHotkeyCapture(bindBtn.getAttribute('data-hotkey-action'), bindBtn.getAttribute('data-hotkey-bind'));
    var resetBtn = e.target.closest('[data-hotkey-reset]');
    if (resetBtn) resetHotkeyBinding(resetBtn.getAttribute('data-hotkey-action'), resetBtn.getAttribute('data-hotkey-reset'));
    var mediaKeysBtn = e.target.closest('[data-hotkey-media-toggle]');
    if (mediaKeysBtn) toggleMediaKeys();
  });
  return modal;
}

// 词典就绪 / 语言切换后重建外壳：键名固化的字段（标题、说明、页签）才能换成真实文案。
// Rebuild the shell once the dictionary is ready and on every language switch, so the text
// frozen into innerHTML gets replaced with real copy.
function refreshHotkeyModalShell() {
  var modal = document.getElementById('hotkey-modal');
  if (!modal) return;
  // 重建外壳后把当前 scope 记回 data 属性，页签才不会跳回"局内热键"。
  // Put the current scope back after rebuilding, or the tabs jump back to local.
  var scope = modal.getAttribute('data-scope') || 'local';
  modal.innerHTML = hotkeyDialogShell();
  if (!modal.querySelector('[data-hotkey-close]')) {
    var head = modal.querySelector('.hotkey-head');
    if (head) head.insertAdjacentHTML('beforeend', HOTKEY_CLOSE_FALLBACK);
  }
  modal.setAttribute('data-scope', scope);
  renderHotkeySettings();
  setHotkeyModalScope(scope);
}

function hotkeyStatusMarkup(scope, actionKey, binding, duplicate) {
  if (!binding) return hotkeysText('hotkey_unset');
  if (duplicate && duplicate[binding] > 1) return hotkeysText('hotkey_duplicate');
  if (scope === 'local') return hotkeysText('hotkey_status_available_html');
  var status = hotkeyGlobalStatus[actionKey];
  if (!status) return hotkeysText('hotkey_status_pending_html');
  if (status.ok) return hotkeysText('hotkey_status_available_html');
  var source = status.conflict && status.conflict.sourceName || hotkeysText('desktop_hotkey_source', '系统 / 其他软件');
  return '<span class="hotkey-status conflict"><span class="source-icon">!</span>' + escHtml(source) + '</span>';
}
function renderHotkeyScope(scope) {
  var wrap = document.getElementById(scope === 'global' ? 'hotkey-global-section' : 'hotkey-local-section');
  if (!wrap) return;
  var duplicate = hotkeyDuplicateMap(scope);
  var html = '';
  var groups = {};
  hotkeyActionsList().forEach(function (action) {
    (groups[action.category] = groups[action.category] || []).push(action);
  });
  Object.keys(groups).forEach(function (category) {
    html += '<div class="hotkey-group"><div class="hotkey-group-title">' + escHtml(category) + '</div>';
    groups[category].forEach(function (action) {
      var binding = (hotkeySettings[scope] && hotkeySettings[scope][action.key]) || '';
      html += '<div class="hotkey-row">' +
        '<div class="hotkey-name">' + escHtml(action.label) + '</div>' +
        '<button class="hotkey-key' + (hotkeyCaptureState && hotkeyCaptureState.scope === scope && hotkeyCaptureState.action === action.key ? ' capturing' : '') + '" type="button" data-hotkey-bind="' + scope + '" data-hotkey-action="' + action.key + '">' + escHtml(hotkeyCaptureState && hotkeyCaptureState.scope === scope && hotkeyCaptureState.action === action.key ? hotkeysText('hotkey_press_combo') : formatHotkey(binding)) + '</button>' +
        '<button class="hotkey-reset" type="button" data-hotkey-reset="' + scope + '" data-hotkey-action="' + action.key + hotkeysText('hotkey_default_btn_suffix') +
        hotkeyStatusMarkup(scope, action.key, binding, duplicate) +
        '</div>';
    });
    html += '</div>';
  });
  // 系统媒体键开关（P3-3）：只出现在全局页签。它不绑组合键，而是控制渲染层 mediaSession
  // （WebView2 → SMTC / 任务栏播放条 / 锁屏 / 硬件媒体键）是否接收系统媒体控制。
  if (scope === 'global') {
    var mediaOn = mediaKeysEnabled();
    var mediaDesc = hotkeysText('media_keys_desc', '使用系统媒体控制（任务栏播放条 / 锁屏 / 硬件媒体键）。关闭后硬件媒体键不再控制 Mineradio。');
    html += '<div class="hotkey-group hotkey-media-keys-group">' +
      '<div class="hotkey-group-title">' + escHtml(hotkeysText('media_keys_title', '系统媒体键')) + '</div>' +
      '<div class="hotkey-row">' +
      '<div class="hotkey-name">' + escHtml(hotkeysText('media_keys_title', '系统媒体键')) + '</div>' +
      '<button class="hotkey-key" type="button" data-hotkey-media-toggle aria-pressed="' + (mediaOn ? 'true' : 'false') + '">' +
      escHtml(mediaOn ? hotkeysText('media_keys_status_on', '已开启') : hotkeysText('media_keys_status_off', '已关闭')) + '</button>' +
      '<span></span>' +
      '<span class="hotkey-status" title="' + escHtml(mediaDesc) + '">' + escHtml(mediaDesc) + '</span>' +
      '</div>' +
      '</div>';
  }
  wrap.innerHTML = html;
}
function renderHotkeySettings() {
  var modal = ensureHotkeyModal();
  var active = modal.getAttribute('data-scope') || 'local';
  modal.classList.toggle('capturing', !!hotkeyCaptureState);
  modal.querySelectorAll('[data-hotkey-scope]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-hotkey-scope') === active);
  });
  var local = document.getElementById('hotkey-local-section');
  var global = document.getElementById('hotkey-global-section');
  if (local) local.classList.toggle('active', active === 'local');
  if (global) global.classList.toggle('active', active === 'global');
  renderHotkeyScope('local');
  renderHotkeyScope('global');
}
function setHotkeyModalScope(scope) {
  var modal = ensureHotkeyModal();
  modal.setAttribute('data-scope', scope === 'global' ? 'global' : 'local');
  renderHotkeySettings();
}
function openHotkeySettings() {
  var modal = ensureHotkeyModal();
  // 每次打开都重建外壳：首次创建时词典可能还没就绪，键名已被固化进 innerHTML。
  // Rebuild the shell on every open: at first creation the dictionary may not be ready yet and
  // the key names are already baked into innerHTML.
  refreshHotkeyModalShell();
  modal.classList.add('show');
  modal.setAttribute('data-scope', modal.getAttribute('data-scope') || 'local');
  renderHotkeySettings();
  registerGlobalHotkeys();
}
function closeHotkeySettings() {
  hotkeyCaptureState = null;
  var modal = document.getElementById('hotkey-modal');
  if (modal) modal.classList.remove('show', 'capturing');
}
function startHotkeyCapture(action, scope) {
  hotkeyCaptureState = { action: action, scope: scope === 'global' ? 'global' : 'local' };
  var modal = ensureHotkeyModal();
  modal.setAttribute('data-scope', hotkeyCaptureState.scope);
  renderHotkeySettings();
}
function setHotkeyBinding(action, scope, value) {
  if (!hotkeySettings) hotkeySettings = getHotkeyDefaults();
  if (!hotkeySettings[scope]) hotkeySettings[scope] = {};
  hotkeySettings[scope][action] = value || '';
  saveHotkeySettings();
  renderHotkeySettings();
  if (scope === 'global') registerGlobalHotkeys();
}
function resetHotkeyBinding(action, scope) {
  var meta = hotkeyActionMeta(action);
  if (!meta) return;
  setHotkeyBinding(action, scope, scope === 'global' ? meta.global : meta.local);
}
function registerGlobalHotkeys() {
  var api = getDesktopWindowApi && getDesktopWindowApi();
  if (!api || typeof api.configureGlobalHotkeys !== 'function') {
    hotkeyGlobalStatus = {};
    renderHotkeySettings();
    return Promise.resolve();
  }
  var duplicate = hotkeyDuplicateMap('global');
  var bindings = [];
  hotkeyActionsList().forEach(function (action) {
    var key = hotkeySettings.global && hotkeySettings.global[action.key];
    if (!key || duplicate[key] > 1) return;
    var accelerator = hotkeyToAccelerator(key);
    if (accelerator) bindings.push({ action: action.key, accelerator: accelerator });
  });
  return api.configureGlobalHotkeys(bindings).then(function (res) {
    var next = {};
    (res && res.results || []).forEach(function (item) {
      next[item.action] = item;
    });
    hotkeyGlobalStatus = next;
    renderHotkeySettings();
  }).catch(function () {
    hotkeyGlobalStatus = {};
    renderHotkeySettings();
  });
}
var globalHotkeyListenerBound = false;
function bindHotkeySettings() {
  ensureHotkeySettingsButton();
  ensureHotkeyModal();
  // 语言切换时重贴：弹窗外壳的标题/说明/页签都是取词结果，切换后必须重建。
  // Repaint on language change: the dialog shell's title, note and tabs are all translated
  // output, so they have to be rebuilt.
  if (!bindHotkeySettings._relabelBound
    && typeof window !== 'undefined' && window.MineradioI18n
    && typeof window.MineradioI18n.onLanguageChange === 'function') {
    bindHotkeySettings._relabelBound = true;
    window.MineradioI18n.onLanguageChange(function () { refreshHotkeyModalShell(); thumbarLastSignature = ''; });
  }
  if (!globalHotkeyListenerBound) {
    var api = getDesktopWindowApi && getDesktopWindowApi();
    if (api && typeof api.onGlobalHotkey === 'function') {
      globalHotkeyListenerBound = true;
      api.onGlobalHotkey(function (payload) {
        if (!payload || !payload.action) return;
        executeHotkeyAction(payload.action, 'global');
      });
    }
  }
  registerGlobalHotkeys();
  registerMediaKeys();
}
document.addEventListener('keydown', function (e) {
  var hotkeyModal = document.getElementById('hotkey-modal');
  if (!hotkeyCaptureState) {
    if (hotkeyModal && hotkeyModal.classList.contains('show') && e.code === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeHotkeySettings();
    }
    return;
  }
  e.preventDefault();
  e.stopPropagation();
  if (e.code === 'Escape') {
    hotkeyCaptureState = null;
    renderHotkeySettings();
    return;
  }
  if (e.code === 'Backspace' || e.code === 'Delete') {
    var clearTarget = hotkeyCaptureState;
    hotkeyCaptureState = null;
    setHotkeyBinding(clearTarget.action, clearTarget.scope, '');
    return;
  }
  var combo = normalizeHotkeyEvent(e);
  if (!combo) return;
  var target = hotkeyCaptureState;
  hotkeyCaptureState = null;
  setHotkeyBinding(target.action, target.scope, combo);
}, true);

// ============================================================================
// P0-5 热键扩展（收藏 / 队列）
// 动作表本体 hotkeyActionsList() 在 00-state/00-core-stores.js（Lead 独占，未改）。这里包一层，
// 在保留原动作的前提下追加两条；设置弹窗渲染、默认值、冲突校验（hotkeyDuplicateMap）、
// 全局注册（registerGlobalHotkeys）与 executeHotkeyAction 因此自动包含它们。
//   toggleLike  默认全局 Ctrl+Alt+KeyH → hotkeyToAccelerator → Control+Alt+H → VK 'H'
//   toggleQueue 默认全局 Ctrl+Alt+KeyQ → hotkeyToAccelerator → Control+Alt+Q → VK 'Q'
// local 默认留空：全局热键在窗口聚焦时也会触发，若同时绑局内键，一次按键会执行两遍。
// 音量 +/- 继续沿用既有 volumeUp/volumeDown → adjustVolumeByKeyboard(±0.05)（已含 0–100% 边界、
// 静音区间恢复与百分比 toast），默认全局 Ctrl+Alt+ArrowUp/Down 已由 p3/misc.rs 的
// parse_accelerator/named_key_vk 支持（单字母、up/down 均在表内），Rust 侧无需改动。
// ============================================================================
var __mineradioBaseHotkeyActionsList = hotkeyActionsList;
hotkeyActionsList = function hotkeyActionsList() {
  var list = __mineradioBaseHotkeyActionsList.apply(this, arguments) || [];
  for (var i = 0; i < list.length; i++) {
    if (list[i] && list[i].key === 'toggleLike') return list;
  }
  return list.concat([
    {
      key: 'toggleLike',
      label: hotkeysText('hotkey_toggle_like', '红心收藏 / 取消收藏'),
      category: hotkeysText('hotkey_cat_playback', '播放'),
      local: '',
      global: 'Ctrl+Alt+KeyH'
    },
    {
      key: 'toggleQueue',
      label: hotkeysText('hotkey_toggle_queue', '显示 / 隐藏播放队列'),
      category: hotkeysText('hotkey_cat_playback', '播放'),
      local: '',
      global: 'Ctrl+Alt+KeyQ'
    }
  ]);
};

// 老用户的 hotkeySettings 是在本模块执行前由 00b-local-readers.readHotkeySettings() 用旧动作表
// 合并出来的，当时还没有新键 → 这两个 key 缺失，设置弹窗里会显示「未设置」并丢掉默认全局键。
// 这里只补「缺失」的键（用户主动清空保存成 '' 的不会被覆盖），补完写回一次。
var HOTKEY_EXTRA_DEFAULTS = {
  toggleLike: { local: '', global: 'Ctrl+Alt+KeyH' },
  toggleQueue: { local: '', global: 'Ctrl+Alt+KeyQ' }
};
function ensureSleepHotkeyDefaults() {
  if (typeof hotkeySettings === 'undefined' || !hotkeySettings) {
    if (typeof getHotkeyDefaults === 'function') hotkeySettings = getHotkeyDefaults();
    else return;
  }
  var changed = false;
  ['local', 'global'].forEach(function (scope) {
    if (!hotkeySettings[scope] || typeof hotkeySettings[scope] !== 'object') {
      hotkeySettings[scope] = {};
      changed = true;
    }
    Object.keys(HOTKEY_EXTRA_DEFAULTS).forEach(function (action) {
      if (!Object.prototype.hasOwnProperty.call(hotkeySettings[scope], action)) {
        hotkeySettings[scope][action] = HOTKEY_EXTRA_DEFAULTS[action][scope];
        changed = true;
      }
    });
  });
  if (changed && typeof saveHotkeySettings === 'function') saveHotkeySettings();
}
ensureSleepHotkeyDefaults();

// ============================================================================
// P3-3 系统媒体键开关 + 任务栏缩略图按钮同步
// ----------------------------------------------------------------------------
// 媒体键本体：WebView2 的 navigator.mediaSession → Windows SMTC（19-media-session.js）。
// 这里只负责按用户开关调用 setMediaSessionEnabled(enabled)，并经桥接通知 Rust
// （p3_media_keys_configure 只记录 enabled，不调用 RegisterHotKey）。
// 任务栏缩略图按钮：每 300ms 比较「playing + 四个 tooltip」签名，变化才调
// api.setThumbarPlaying(playing, labels)（Rust 侧 ITaskbarList3::ThumbBarUpdateButtons）。
// 按钮点击由 Rust 以 `mineradio-global-hotkey` {action} 事件送回，bindHotkeySettings() 里
// 既有的 onGlobalHotkey 订阅会调 executeHotkeyAction(action)（prevTrack / togglePlay / nextTrack）。
// 开关存独立 localStorage 键（不动 00b-local-readers.readHotkeySettings 的热键设置结构，
// 避免刷新后被默认值覆盖）；默认开启，与 Electron 原版默认行为一致。
// ============================================================================
var MEDIA_KEYS_ENABLED_STORE_KEY = 'mineradio-media-keys-enabled-v1';
var thumbarLastSignature = '';
var thumbarWatcherTimer = null;

function mediaKeysEnabled() {
  try {
    if (localStorage.getItem(MEDIA_KEYS_ENABLED_STORE_KEY) === '0') return false;
  } catch (e) { }
  return true;
}

function mediaKeysStoreEnabled(enabled) {
  try { localStorage.setItem(MEDIA_KEYS_ENABLED_STORE_KEY, enabled ? '1' : '0'); } catch (e) { }
}

// 四个任务栏按钮 tooltip 的本地化文字（新 i18n key 见 D:\Temp\mr-port\i18n\media_keys.json；
// 缺键时 fallback 与 Rust DEFAULT_TIPS 一致）。
function mediaKeysThumbarLabels() {
  return {
    prev: hotkeysText('media_keys_thumbar_prev', '上一首'),
    play: hotkeysText('media_keys_thumbar_play', '播放'),
    pause: hotkeysText('media_keys_thumbar_pause', '暂停'),
    next: hotkeysText('media_keys_thumbar_next', '下一首')
  };
}

function thumbarSignature(playingNow, labels) {
  return (playingNow ? '1' : '0') + '|' + labels.prev + '|' + labels.play + '|' + labels.pause + '|' + labels.next;
}

function sendThumbarPlaying(force) {
  var api = getDesktopWindowApi && getDesktopWindowApi();
  if (!api || typeof api.setThumbarPlaying !== 'function') return false;
  var isPlaying = typeof playing !== 'undefined' && !!playing;
  var labels = mediaKeysThumbarLabels();
  var signature = thumbarSignature(isPlaying, labels);
  if (!force && signature === thumbarLastSignature) return false;
  thumbarLastSignature = signature;
  try {
    var pending = api.setThumbarPlaying(isPlaying, labels);
    if (pending && typeof pending.catch === 'function') pending.catch(function () { });
  } catch (error) {
    thumbarLastSignature = '';
    console.warn('[MediaKeys] setThumbarPlaying failed:', error && (error.message || error));
    return false;
  }
  return true;
}

function startThumbarPlayingWatcher() {
  if (thumbarWatcherTimer) return;
  thumbarWatcherTimer = setInterval(function () { sendThumbarPlaying(false); }, 300);
  sendThumbarPlaying(false);
}

// 把当前开关应用到两处：渲染层 SMTC（setMediaSessionEnabled）+ Rust 侧（桥接，只记录）。
// bindHotkeySettings() 在启动时调用一次（07-bindings-shelf-immersive.js）。
function registerMediaKeys() {
  var enabled = mediaKeysEnabled();
  if (typeof setMediaSessionEnabled === 'function') {
    try { setMediaSessionEnabled(enabled); } catch (error) {
      console.warn('[MediaKeys] setMediaSessionEnabled failed:', error && (error.message || error));
    }
  }
  var api = getDesktopWindowApi && getDesktopWindowApi();
  if (api && typeof api.configureMediaKeys === 'function') {
    try {
      var pending = api.configureMediaKeys(enabled);
      if (pending && typeof pending.catch === 'function') pending.catch(function () { });
    } catch (error) {
      console.warn('[MediaKeys] configureMediaKeys failed:', error && (error.message || error));
    }
  }
  // 任务栏缩略图按钮与媒体键开关无关：即使关闭媒体键，缩略图上的播放/暂停等按钮仍可用。
  // （与 Electron 原版「configureMediaKeys 只影响硬件媒体键」一致。）
  startThumbarPlayingWatcher();
  thumbarLastSignature = '';
  sendThumbarPlaying(true);
  return enabled;
}

function setMediaKeysEnabled(enabled) {
  var next = enabled !== false;
  mediaKeysStoreEnabled(next);
  registerMediaKeys();
  renderHotkeySettings();
  return next;
}

function toggleMediaKeys() {
  return setMediaKeysEnabled(!mediaKeysEnabled());
}
