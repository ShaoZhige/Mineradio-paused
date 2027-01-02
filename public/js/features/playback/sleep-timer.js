// ============================================================================
// 睡眠定时（P0-4）— 独立模块，不再并入 14-player-controls.js
// Sleep timer (P0-4) — standalone module; 14-player-controls.js stays untouched.
//
// 行为对照二改版 05-playback/14-player-controls.js 的睡眠定时段：
//   * 预设 15/30/45/60/90 分钟 + 自定义 1–999 分钟；
//   * 到点后若正在播放 → 淡出并暂停（不退出程序、不切歌）；未在播放 → 只清状态；
//   * 状态持久化到 localStorage['mineradio-sleep-timer-v1']，刷新/重启后按 deadline 只恢复剩余时间；
//   * 启动/取消/到点都有 toast 提示。
//
// 入口按钮由本模块动态注入到 #controls 的 .control-cluster.modes 里 (#volume-control 之前)，
// 不改 index.html / 14-player-controls.js；每次 init/ensure 都会先按 id 查找，DOM 被重建后能重新挂回。
//
// 给存档扩展 / 播放历史等复用的全局接口（都是顶层函数，同时挂到 window.MineradioSleepTimer）：
//   sleepTimerState                      { enabled, deadline, totalMs, startedAt, timeoutId, intervalId }
//   sleepTimerStart(minutes)             按分钟启动（1–999，非法值 toast 并返回）
//   sleepTimerCancel()                   取消并清持久化（幂等；未启用时也确保 key 被清）
//   sleepTimerRestoreState(raw)          ★ 恢复入口：接受 { deadline, totalMs, startedAt } 或 { remainingMs, totalMs }
//                                        保留原始 deadline，仅恢复剩余时间；过期/非法则清 key 并返回 false
//   sleepTimerRestoreFromStore()         从 localStorage 恢复（deadline 未过期续跑，过期/损坏清 key）
//   sleepTimerStartTimers() / sleepTimerStopTimers()   仅重排/停掉 timeout+interval（改完 state 后调用）
//   sleepTimerSavePersisted() / sleepTimerClearPersisted() / sleepTimerLoadPersisted()
//   sleepTimerUpdateUi() / sleepTimerUpdateCountdown()
//   sleepTimerGetSnapshot()              { enabled, deadline, totalMs, startedAt, remainingMs }
//   sleepTimerGetRemainingMs()
//   initSleepTimerUi() / ensureSleepTimerUi()
//
// 本文件是 ESM 叶子模块（原 js/modules/05-playback/22-sleep-timer.js）：
//   - 顶层不再制造全局量：对外名字用 export，挂回 window（MineradioSleepTimer 与下面
//     这些顶层函数名，存档扩展 00-preset-archive-data.js 仍按裸全局名读它们）由
//     js/legacy/bridge.js 负责；语言切换重贴、boot 后初始化也由 bridge 调。
//   - 对其他 classic 模块提供的全局函数/状态一律在**调用时**经 window 取（ESM 早于
//     classic 模块求值，顶层解构会拿到 undefined）。
//   - `playing` 已收口到 store/playback.js（期 3a），暂停时直接 patchPlayback，不再写 window。
// ============================================================================
import { patchPlayback } from '../../store/playback.js';
import { readJson, writeJson, removeRaw } from '../../core/storage.js';

const SLEEP_TIMER_STORE_KEY = 'mineradio-sleep-timer-v1';
const SLEEP_TIMER_PRESETS = [15, 30, 45, 60, 90];
const SLEEP_TIMER_MIN_MINUTES = 1;
const SLEEP_TIMER_MAX_MINUTES = 999;
const SLEEP_TIMER_DEFAULT_TOTAL_MS = 60000;

const sleepTimerState = {
  enabled: false,
  deadline: 0,
  totalMs: 0,
  startedAt: 0,
  timeoutId: null,
  intervalId: null
};

let sleepTimerUi = null;
let sleepTimerGlobalsBound = false;
let sleepTimerObserver = null;
let sleepTimerObserverRoot = null;
let sleepTimerEnsureQueued = false;

function sleepTimerText(key, fallback, params) {
  var text = '';
  try {
    if (typeof window !== 'undefined' && window.MineradioI18n && typeof window.MineradioI18n.t === 'function') {
      text = window.MineradioI18n.t(key, params);
    }
  } catch (e) { text = ''; }
  if (!text || text === key) text = fallback;
  if (params && typeof params === 'object') {
    text = String(text).replace(/\{(\w+)\}/g, function (m, name) {
      return params[name] != null ? String(params[name]) : m;
    });
  }
  return text;
}

function sleepTimerPad2(n) {
  return (n < 10 ? '0' : '') + n;
}

function sleepTimerFormatRemaining(secs) {
  secs = Math.max(0, Math.round(Number(secs) || 0));
  var h = Math.floor(secs / 3600);
  var m = Math.floor((secs % 3600) / 60);
  var s = secs % 60;
  return h > 0 ? h + ':' + sleepTimerPad2(m) + ':' + sleepTimerPad2(s) : sleepTimerPad2(m) + ':' + sleepTimerPad2(s);
}

function sleepTimerFormatClock(timestamp) {
  var d = new Date(Number(timestamp));
  if (isNaN(d.getTime())) return '';
  return sleepTimerPad2(d.getHours()) + ':' + sleepTimerPad2(d.getMinutes());
}

function sleepTimerNormalizeMinutes(minutes) {
  var value = Math.round(Number(minutes));
  if (!isFinite(value) || value < SLEEP_TIMER_MIN_MINUTES || value > SLEEP_TIMER_MAX_MINUTES) return 0;
  return value;
}

function sleepTimerPersistedStartedAt() {
  var startedAt = Number(sleepTimerState.startedAt);
  if (isFinite(startedAt) && startedAt > 0) return startedAt;
  return sleepTimerState.deadline - sleepTimerState.totalMs;
}

// ---- 持久化 ----------------------------------------------------------------
// 存档扩展会读同一个 key，格式固定 { version:1, deadline, totalMs, startedAt }。
function sleepTimerSavePersisted() {
  writeJson(SLEEP_TIMER_STORE_KEY, {
    version: 1,
    deadline: sleepTimerState.deadline,
    totalMs: sleepTimerState.totalMs,
    startedAt: sleepTimerPersistedStartedAt()
  });
}

function sleepTimerLoadPersisted() {
  var data = readJson(SLEEP_TIMER_STORE_KEY, null);
  if (!data || !data.deadline || !isFinite(Number(data.deadline))) return null;
  data.deadline = Number(data.deadline);
  data.totalMs = Math.max(0, Number(data.totalMs) || SLEEP_TIMER_DEFAULT_TOTAL_MS);
  data.startedAt = Number(data.startedAt) || (data.deadline - data.totalMs);
  return data;
}

function sleepTimerClearPersisted() {
  removeRaw(SLEEP_TIMER_STORE_KEY);
}

// ---- 计时器 ----------------------------------------------------------------
function sleepTimerStopTimers() {
  if (sleepTimerState.timeoutId) { clearTimeout(sleepTimerState.timeoutId); sleepTimerState.timeoutId = null; }
  if (sleepTimerState.intervalId) { clearInterval(sleepTimerState.intervalId); sleepTimerState.intervalId = null; }
}

// 只按当前 state 重排计时器；不校验 enabled（外部改完 state 直接调用即可）。
function sleepTimerStartTimers() {
  sleepTimerStopTimers();
  var delay = Math.max(0, sleepTimerState.deadline - Date.now());
  sleepTimerState.timeoutId = setTimeout(function () { sleepTimerFire(); }, delay + 60);
  sleepTimerState.intervalId = setInterval(function () { sleepTimerTick(); }, 1000);
  sleepTimerTick();
}

// ---- 启动 / 取消 / 到点 ----------------------------------------------------
function sleepTimerStart(minutes) {
  var totalMinutes = sleepTimerNormalizeMinutes(minutes);
  if (!totalMinutes) {
    if (typeof window.showToast === 'function') {
      window.showToast(sleepTimerText('sleep_timer_toast_invalid', '请输入 1-999 之间的分钟数'));
    }
    return;
  }
  sleepTimerStopTimers();
  sleepTimerState.enabled = true;
  sleepTimerState.totalMs = totalMinutes * 60000;
  sleepTimerState.startedAt = Date.now();
  sleepTimerState.deadline = sleepTimerState.startedAt + sleepTimerState.totalMs;
  sleepTimerSavePersisted();
  sleepTimerStartTimers();
  sleepTimerUpdateUi();
  if (typeof window.showToast === 'function') {
    window.showToast(sleepTimerText('sleep_timer_toast_set', '睡眠定时已设定：{m} 分钟后暂停播放', { m: totalMinutes }));
  }
}

function sleepTimerCancel() {
  var wasEnabled = !!sleepTimerState.enabled;
  sleepTimerStopTimers();
  sleepTimerState.enabled = false;
  sleepTimerState.deadline = 0;
  sleepTimerState.totalMs = 0;
  sleepTimerState.startedAt = 0;
  sleepTimerClearPersisted();
  sleepTimerUpdateUi();
  if (wasEnabled && typeof window.showToast === 'function') {
    window.showToast(sleepTimerText('sleep_timer_toast_cancelled', '睡眠定时已取消'));
  }
}

// 到点暂停：尽量走与「暂停按钮」相同的收尾（淡出、停自动混音/无缝预加载、同步 playing 与 UI），
// 但只暂停、不切歌、不退出。任何一步缺失都不影响其余步骤。
function sleepTimerPausePlayback() {
  // 下面这些状态/函数都由 classic 模块在全局提供（ESM 先于它们求值，只能在调用时经 window 取）。
  var hostAudio = typeof window.audio !== 'undefined' ? window.audio : null;
  if (!(hostAudio && !hostAudio.paused)) return;
  try {
    if (typeof window.cuefieldAutoMixExecuting !== 'undefined' && window.cuefieldAutoMixExecuting && typeof window.resetCuefieldAutoMix === 'function') {
      window.resetCuefieldAutoMix('sleep-timer-pause');
    }
  } catch (e) { console.warn('[SleepTimer] reset auto mix failed:', e && (e.message || e)); }
  try {
    var gapless = typeof window.albumGaplessState !== 'undefined' ? window.albumGaplessState : null;
    if (gapless && gapless.preload
      && (gapless.preload.mixPending || gapless.preload.mixStarted)
      && typeof window.clearAlbumGaplessPreload === 'function') {
      window.clearAlbumGaplessPreload('sleep-timer-pause');
    }
  } catch (e) { console.warn('[SleepTimer] clear gapless preload failed:', e && (e.message || e)); }
  if (typeof window.fadeOutAndPauseAudio === 'function') {
    Promise.resolve(window.fadeOutAndPauseAudio()).then(function () {
      if (typeof window.audio !== 'undefined' && window.audio && !window.audio.paused) return;
      patchPlayback({ playing: false });
      if (typeof window.setPlayIcon === 'function') window.setPlayIcon(false);
      if (typeof window.hideLoading === 'function') window.hideLoading();
      if (typeof window.forcePlaybackControlsInteractive === 'function') window.forcePlaybackControlsInteractive();
      if (typeof window.safePlaybackStep === 'function') {
        window.safePlaybackStep('sleep-timer-pause', function () {
          if (typeof window.syncPlaybackStateFromAudioEvent === 'function') window.syncPlaybackStateFromAudioEvent('sleep-timer-pause');
        });
      }
    }).catch(function (err) {
      console.warn('[SleepTimer] pause failed:', err && (err.message || err));
    });
    return;
  }
  try { hostAudio.pause(); } catch (err) { console.warn('[SleepTimer] pause failed:', err && (err.message || err)); }
  patchPlayback({ playing: false });
  if (typeof window.setPlayIcon === 'function') window.setPlayIcon(false);
  if (typeof window.syncPlaybackStateFromAudioEvent === 'function') {
    try { window.syncPlaybackStateFromAudioEvent('sleep-timer-pause'); } catch (e) { console.warn('[SleepTimer] sync state failed:', e && (e.message || e)); }
  }
}

function sleepTimerFire() {
  if (!sleepTimerState.enabled) return;
  sleepTimerStopTimers();
  sleepTimerState.enabled = false;
  sleepTimerState.deadline = 0;
  sleepTimerState.totalMs = 0;
  sleepTimerState.startedAt = 0;
  sleepTimerClearPersisted();
  var wasPlaying = !!(typeof window.audio !== 'undefined' && window.audio && !window.audio.paused);
  if (wasPlaying) sleepTimerPausePlayback();
  sleepTimerUpdateUi();
  if (typeof window.showToast === 'function') {
    window.showToast(wasPlaying
      ? sleepTimerText('sleep_timer_toast_fired_paused', '睡眠定时到点，播放已暂停')
      : sleepTimerText('sleep_timer_toast_fired', '睡眠定时到点'));
  }
}

function sleepTimerTick() {
  if (!sleepTimerState.enabled) return;
  if (Date.now() >= sleepTimerState.deadline) { sleepTimerFire(); return; }
  sleepTimerUpdateCountdown();
}

// 后台节流/休眠唤醒后 timeout 可能迟到：窗口重新可见/聚焦时主动补一次 tick。
function sleepTimerCatchUp() {
  if (document.visibilityState === 'hidden') return;
  // 兜底：万一 #controls 的父容器也被整体换掉、观察器丢失，回到前台时把入口补回来。
  if (!document.getElementById('sleep-timer-control') && ensureSleepTimerUi()) {
    sleepTimerUpdateUi();
    sleepTimerSyncPopoverAria();
    sleepTimerWatchControls();
  }
  sleepTimerTick();
}

// ---- 状态恢复 / 对外快照 ----------------------------------------------------
// 启动时从 localStorage 恢复：deadline 仍在未来 → 保留原 deadline 续跑；过期或损坏 → 清 key 回到空闲。
function sleepTimerRestoreFromStore() {
  var saved = sleepTimerLoadPersisted();
  if (saved && saved.deadline > Date.now()) {
    sleepTimerState.enabled = true;
    sleepTimerState.deadline = saved.deadline;
    sleepTimerState.totalMs = saved.totalMs;
    sleepTimerState.startedAt = saved.startedAt;
    sleepTimerStartTimers();
    return true;
  }
  sleepTimerStopTimers();
  sleepTimerState.enabled = false;
  sleepTimerState.deadline = 0;
  sleepTimerState.totalMs = 0;
  sleepTimerState.startedAt = 0;
  sleepTimerClearPersisted();
  return false;
}

// 外部（存档扩展 / 播放历史）恢复入口：
//   raw = { deadline, totalMs, startedAt } 或 { remainingMs, totalMs }
//   * deadline > now → 原样保留 deadline，只按剩余时间续跑；写回同一 key 并刷新 UI；返回 true
//   * 已过期 / 无有效剩余 → 清 key、停表、回到空闲；返回 false（不暂停、不 toast）
function sleepTimerRestoreState(raw) {
  sleepTimerStopTimers();
  raw = raw && typeof raw === 'object' ? raw : {};
  var now = Date.now();
  var deadline = Number(raw.deadline);
  if (!isFinite(deadline) || deadline <= 0) {
    var remaining = Number(raw.remainingMs);
    deadline = isFinite(remaining) && remaining > 0 ? now + remaining : 0;
  }
  if (!(deadline > now)) {
    sleepTimerState.enabled = false;
    sleepTimerState.deadline = 0;
    sleepTimerState.totalMs = 0;
    sleepTimerState.startedAt = 0;
    sleepTimerClearPersisted();
    sleepTimerUpdateUi();
    return false;
  }
  var totalMs = Number(raw.totalMs);
  if (!isFinite(totalMs) || totalMs <= 0) totalMs = deadline - now;
  var startedAt = Number(raw.startedAt);
  sleepTimerState.enabled = true;
  sleepTimerState.deadline = deadline;
  sleepTimerState.totalMs = totalMs;
  sleepTimerState.startedAt = isFinite(startedAt) && startedAt > 0 ? startedAt : (deadline - totalMs);
  sleepTimerSavePersisted();
  sleepTimerStartTimers();
  sleepTimerUpdateUi();
  return true;
}

function sleepTimerGetRemainingMs() {
  if (!sleepTimerState.enabled) return 0;
  return Math.max(0, sleepTimerState.deadline - Date.now());
}

function sleepTimerGetSnapshot() {
  return {
    enabled: !!sleepTimerState.enabled,
    deadline: sleepTimerState.deadline,
    totalMs: sleepTimerState.totalMs,
    startedAt: sleepTimerState.startedAt,
    remainingMs: sleepTimerGetRemainingMs()
  };
}

// ---- UI 更新 ---------------------------------------------------------------
function sleepTimerUpdateCountdown() {
  var label = '--:--';
  if (sleepTimerState.enabled) {
    var secs = Math.max(0, Math.ceil((sleepTimerState.deadline - Date.now()) / 1000));
    label = sleepTimerFormatRemaining(secs);
  }
  var el = document.getElementById('sleep-timer-countdown');
  if (el) el.textContent = label;
  var target = document.getElementById('sleep-timer-target');
  if (target) {
    target.textContent = sleepTimerState.enabled
      ? sleepTimerText('sleep_timer_target', '{time} 到点暂停', { time: sleepTimerFormatClock(sleepTimerState.deadline) })
      : '';
  }
  var btn = document.getElementById('sleep-timer-btn');
  if (btn) {
    var title = sleepTimerState.enabled
      ? sleepTimerText('sleep_timer_title_remaining', '睡眠定时（剩余 {time}）', { time: label })
      : sleepTimerText('sleep_timer_title', '睡眠定时');
    btn.title = title;
    btn.setAttribute('aria-label', title);
  }
}

function sleepTimerUpdateUi() {
  var btn = document.getElementById('sleep-timer-btn');
  if (btn) {
    btn.classList.toggle('active', !!sleepTimerState.enabled);
    btn.setAttribute('aria-pressed', sleepTimerState.enabled ? 'true' : 'false');
  }
  var active = document.getElementById('sleep-timer-active');
  if (active) active.classList.toggle('show', !!sleepTimerState.enabled);
  var status = document.getElementById('sleep-timer-status');
  if (status) {
    status.textContent = sleepTimerState.enabled
      ? sleepTimerText('sleep_timer_status_on', '已启用')
      : '';
  }
  sleepTimerUpdateCountdown();
}

function sleepTimerIsPopoverVisible() {
  var wrap = document.getElementById('sleep-timer-control');
  if (!wrap) return false;
  if (wrap.classList.contains('open')) return true;
  try { if (wrap.matches && wrap.matches(':hover')) return true; } catch (e) { }
  return !!(wrap.contains && document.activeElement && wrap.contains(document.activeElement));
}

function sleepTimerSyncPopoverAria() {
  var btn = document.getElementById('sleep-timer-btn');
  if (!btn) return;
  btn.setAttribute('aria-expanded', sleepTimerIsPopoverVisible() ? 'true' : 'false');
}

function sleepTimerClosePopover() {
  var wrap = document.getElementById('sleep-timer-control');
  if (!wrap) return;
  wrap.classList.remove('open');
  sleepTimerSyncPopoverAria();
}

// ---- DOM 注入 --------------------------------------------------------------
function buildSleepTimerDom() {
  var wrap = document.createElement('div');
  wrap.id = 'sleep-timer-control';
  wrap.className = 'sleep-timer-control volume-control';

  var btn = document.createElement('button');
  btn.type = 'button';
  btn.id = 'sleep-timer-btn';
  btn.className = 'ctrl-btn sleep-timer-btn';
  btn.title = sleepTimerText('sleep_timer_title', '睡眠定时');
  btn.setAttribute('aria-label', sleepTimerText('sleep_timer_title', '睡眠定时'));
  btn.setAttribute('aria-haspopup', 'dialog');
  btn.setAttribute('aria-expanded', 'false');
  btn.setAttribute('aria-pressed', 'false');
  btn.innerHTML = '<svg width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24" aria-hidden="true">'
    + '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>';

  var pop = document.createElement('div');
  pop.className = 'sleep-timer-popover volume-popover';
  pop.setAttribute('role', 'dialog');
  pop.setAttribute('aria-label', sleepTimerText('sleep_timer_title', '睡眠定时'));
  pop.addEventListener('click', function (e) { e.stopPropagation(); });

  var head = document.createElement('div');
  head.className = 'sleep-timer-head';
  var title = document.createElement('span');
  title.className = 'sleep-timer-title';
  title.textContent = sleepTimerText('sleep_timer_title', '睡眠定时');
  var status = document.createElement('span');
  status.id = 'sleep-timer-status';
  status.className = 'sleep-timer-status';
  head.appendChild(title);
  head.appendChild(status);
  pop.appendChild(head);

  var hint = document.createElement('div');
  hint.className = 'sleep-timer-hint';
  hint.textContent = sleepTimerText('sleep_timer_hint', '到点自动暂停播放，不退出程序');
  pop.appendChild(hint);

  var presets = document.createElement('div');
  presets.className = 'sleep-timer-presets';
  presets.setAttribute('role', 'group');
  var presetButtons = [];
  SLEEP_TIMER_PRESETS.forEach(function (m) {
    var b = document.createElement('button');
    b.type = 'button';
    b.className = 'sleep-timer-preset';
    b.setAttribute('data-min', String(m));
    b.textContent = sleepTimerText('sleep_timer_preset_label', '{m} 分钟', { m: m });
    b.title = sleepTimerText('sleep_timer_preset_title', '设为 {m} 分钟后暂停播放', { m: m });
    presetButtons.push(b);
    presets.appendChild(b);
  });
  pop.appendChild(presets);

  var custom = document.createElement('div');
  custom.className = 'sleep-timer-custom';
  var input = document.createElement('input');
  input.type = 'number';
  input.id = 'sleep-timer-custom-input';
  input.className = 'sleep-timer-custom-input';
  input.min = String(SLEEP_TIMER_MIN_MINUTES);
  input.max = String(SLEEP_TIMER_MAX_MINUTES);
  input.step = '1';
  input.setAttribute('inputmode', 'numeric');
  input.setAttribute('autocomplete', 'off');
  input.placeholder = sleepTimerText('sleep_timer_custom_placeholder', '自定义（分钟）');
  input.setAttribute('aria-label', sleepTimerText('sleep_timer_custom_aria', '自定义睡眠定时分钟数'));
  var applyBtn = document.createElement('button');
  applyBtn.type = 'button';
  applyBtn.id = 'sleep-timer-custom-apply';
  applyBtn.className = 'sleep-timer-apply';
  applyBtn.textContent = sleepTimerText('sleep_timer_custom_apply', '设定');
  applyBtn.title = sleepTimerText('sleep_timer_custom_apply_title', '按输入的分钟数启动睡眠定时');
  custom.appendChild(input);
  custom.appendChild(applyBtn);
  pop.appendChild(custom);

  var active = document.createElement('div');
  active.id = 'sleep-timer-active';
  active.className = 'sleep-timer-active';
  var countdown = document.createElement('div');
  countdown.id = 'sleep-timer-countdown';
  countdown.className = 'sleep-timer-countdown';
  countdown.textContent = '--:--';
  var target = document.createElement('div');
  target.id = 'sleep-timer-target';
  target.className = 'sleep-timer-target';
  var cancelBtn = document.createElement('button');
  cancelBtn.type = 'button';
  cancelBtn.id = 'sleep-timer-cancel-btn';
  cancelBtn.className = 'sleep-timer-cancel';
  cancelBtn.textContent = sleepTimerText('sleep_timer_cancel_btn', '取消定时');
  cancelBtn.title = sleepTimerText('sleep_timer_cancel_title', '取消睡眠定时');
  active.appendChild(countdown);
  active.appendChild(target);
  active.appendChild(cancelBtn);
  pop.appendChild(active);

  wrap.appendChild(btn);
  wrap.appendChild(pop);
  return {
    wrap: wrap,
    btn: btn,
    pop: pop,
    presetButtons: presetButtons,
    customInput: input,
    customApply: applyBtn,
    cancelBtn: cancelBtn,
    active: active
  };
}

function sleepTimerApplyCustomInput() {
  var input = document.getElementById('sleep-timer-custom-input');
  var raw = input ? input.value : '';
  var minutes = sleepTimerNormalizeMinutes(raw);
  if (!minutes) {
    if (typeof window.showToast === 'function') {
      window.showToast(sleepTimerText('sleep_timer_toast_invalid', '请输入 1-999 之间的分钟数'));
    }
    if (input && typeof input.focus === 'function') input.focus();
    return;
  }
  sleepTimerStart(minutes);
  if (input) input.value = '';
}

function sleepTimerTogglePanel(e) {
  if (e && typeof e.stopPropagation === 'function') e.stopPropagation();
  var wrap = document.getElementById('sleep-timer-control');
  if (!wrap) {
    wrap = ensureSleepTimerUi();
    if (!wrap) return;
  }
  wrap.classList.toggle('open');
  sleepTimerSyncPopoverAria();
}

function bindSleepTimerUi(parts) {
  if (!parts || !parts.wrap) return;
  parts.btn.addEventListener('click', function (e) {
    sleepTimerTogglePanel(e);
  });
  parts.wrap.addEventListener('mouseenter', function () { sleepTimerSyncPopoverAria(); });
  parts.wrap.addEventListener('mouseleave', function () { sleepTimerSyncPopoverAria(); });
  parts.wrap.addEventListener('focusin', function () { sleepTimerSyncPopoverAria(); });
  parts.wrap.addEventListener('focusout', function () { sleepTimerSyncPopoverAria(); });
  parts.presetButtons.forEach(function (b) {
    b.addEventListener('click', function (e) {
      if (e && typeof e.stopPropagation === 'function') e.stopPropagation();
      sleepTimerStart(b.getAttribute('data-min'));
    });
  });
  parts.customApply.addEventListener('click', function (e) {
    if (e && typeof e.stopPropagation === 'function') e.stopPropagation();
    sleepTimerApplyCustomInput();
  });
  parts.customInput.addEventListener('keydown', function (e) {
    if (e && e.key === 'Enter') {
      if (typeof e.preventDefault === 'function') e.preventDefault();
      sleepTimerApplyCustomInput();
    }
  });
  parts.cancelBtn.addEventListener('click', function (e) {
    if (e && typeof e.stopPropagation === 'function') e.stopPropagation();
    sleepTimerCancel();
  });
}

// 幂等：已存在就直接复用；被外部重建掉的 DOM 会重新注入并重新绑事件。
function ensureSleepTimerUi() {
  if (typeof document === 'undefined') return null;
  var existing = document.getElementById('sleep-timer-control');
  if (existing) return existing;
  var controls = document.getElementById('controls');
  if (!controls) return null;
  var parts = buildSleepTimerDom();
  var anchor = document.getElementById('volume-control');
  if (anchor && anchor.parentNode) {
    // 实际 DOM：#volume-control 在 .control-cluster.modes 里（不是 #controls 的直接子节点），
    // 所以按锚点自己的父节点插入 → 睡眠按钮紧挨在音量按钮左侧、同属 .modes 簇。
    anchor.parentNode.insertBefore(parts.wrap, anchor);
  } else {
    var cluster = controls.querySelector('.control-cluster.modes');
    if (cluster) cluster.appendChild(parts.wrap);
    else controls.appendChild(parts.wrap);
  }
  sleepTimerUi = parts;
  bindSleepTimerUi(parts);
  return parts.wrap;
}

// 语言切换时重建文案（保留展开状态与当前倒计时）。
function relabelSleepTimerUi() {
  if (typeof document === 'undefined') return;
  var old = document.getElementById('sleep-timer-control');
  if (!old || !old.parentNode) return;
  var wasOpen = old.classList.contains('open');
  old.parentNode.removeChild(old);
  sleepTimerUi = null;
  var wrap = ensureSleepTimerUi();
  if (wrap && wasOpen) wrap.classList.add('open');
  sleepTimerUpdateUi();
  sleepTimerSyncPopoverAria();
}

function sleepTimerHandleDocumentClick(e) {
  var wrap = document.getElementById('sleep-timer-control');
  if (!wrap) return;
  var target = e && e.target;
  if (target && typeof wrap.contains === 'function' && wrap.contains(target)) return;
  if (wrap.classList.contains('open')) sleepTimerClosePopover();
}

function sleepTimerHandleDocumentKeydown(e) {
  if (!e || e.key !== 'Escape') return;
  sleepTimerClosePopover();
}

function sleepTimerBindGlobalListeners() {
  if (sleepTimerGlobalsBound || typeof document === 'undefined') return;
  sleepTimerGlobalsBound = true;
  document.addEventListener('click', sleepTimerHandleDocumentClick);
  document.addEventListener('keydown', sleepTimerHandleDocumentKeydown);
  document.addEventListener('visibilitychange', sleepTimerCatchUp);
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener('focus', sleepTimerCatchUp);
  }
  sleepTimerWatchControls();
}

// 播放器重渲染保护：若 #controls 的子树被整体替换（innerHTML='' / replaceChildren 等）把注入的
// 睡眠按钮冲掉，MutationObserver 会在下一帧重新注入并恢复状态显示。平时元素在就直接返回，零成本。
function sleepTimerQueueEnsure() {
  if (sleepTimerEnsureQueued) return;
  sleepTimerEnsureQueued = true;
  var run = function () {
    sleepTimerEnsureQueued = false;
    if (typeof document === 'undefined') return;
    if (!document.getElementById('controls')) return;
    if (!document.getElementById('sleep-timer-control')) {
      if (ensureSleepTimerUi()) {
        sleepTimerUpdateUi();
        sleepTimerSyncPopoverAria();
      }
    }
    sleepTimerWatchControls();
  };
  if (typeof requestAnimationFrame === 'function') requestAnimationFrame(run);
  else setTimeout(run, 60);
}

function sleepTimerWatchControls() {
  if (typeof MutationObserver === 'undefined' || typeof document === 'undefined') return;
  var controls = document.getElementById('controls');
  var root = controls && controls.parentNode ? controls.parentNode : document.body;
  if (!root) return;
  if (sleepTimerObserver && sleepTimerObserverRoot === root) return;
  if (sleepTimerObserver) { try { sleepTimerObserver.disconnect(); } catch (e) { } }
  sleepTimerObserverRoot = root;
  try {
    sleepTimerObserver = new MutationObserver(function () {
      if (document.getElementById('sleep-timer-control')) return;
      sleepTimerQueueEnsure();
    });
    sleepTimerObserver.observe(root, { childList: true, subtree: true });
  } catch (e) { sleepTimerObserver = null; }
}

// 启动入口（模块末尾用 __mineradioDefer 自登记；load 完所有模块后执行）。
function initSleepTimerUi() {
  if (typeof document === 'undefined') return;
  var wrap = ensureSleepTimerUi();
  sleepTimerBindGlobalListeners();
  sleepTimerRestoreFromStore();
  sleepTimerUpdateUi();
  sleepTimerSyncPopoverAria();
  if (!wrap && !initSleepTimerUi.retryBound) {
    initSleepTimerUi.retryBound = true;
    // 极端情况下 boot 钩子早于 #controls 解析：等 DOM 就绪后再注入一次。
    document.addEventListener('DOMContentLoaded', function () { initSleepTimerUi(); });
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('load', function () { initSleepTimerUi(); }, { once: true });
    }
  }
}

// ---- 导出（window 桥 / 语言切换重贴 / boot 延迟初始化都在 js/legacy/bridge.js） ----
// MineradioSleepTimer 对应迁移前的 window.MineradioSleepTimer（存档扩展 / 播放历史 /
// 控制台调试读它）；下面这批同名导出对应迁移前的顶层全局（00-preset-archive-data.js
// 按裸名读它们），bridge 会逐个挂回 window。
export const MineradioSleepTimer = {
  STORAGE_KEY: SLEEP_TIMER_STORE_KEY,
  PRESETS: SLEEP_TIMER_PRESETS,
  state: sleepTimerState,
  text: sleepTimerText,
  start: sleepTimerStart,
  cancel: sleepTimerCancel,
  restoreState: sleepTimerRestoreState,
  restoreFromStore: sleepTimerRestoreFromStore,
  startTimers: sleepTimerStartTimers,
  stopTimers: sleepTimerStopTimers,
  savePersisted: sleepTimerSavePersisted,
  loadPersisted: sleepTimerLoadPersisted,
  clearPersisted: sleepTimerClearPersisted,
  updateUi: sleepTimerUpdateUi,
  updateCountdown: sleepTimerUpdateCountdown,
  getSnapshot: sleepTimerGetSnapshot,
  getRemainingMs: sleepTimerGetRemainingMs,
  formatRemaining: sleepTimerFormatRemaining,
  ensureUi: ensureSleepTimerUi,
  init: initSleepTimerUi
};

export {
  SLEEP_TIMER_STORE_KEY,
  SLEEP_TIMER_PRESETS,
  sleepTimerState,
  sleepTimerStart,
  sleepTimerCancel,
  sleepTimerRestoreState,
  sleepTimerRestoreFromStore,
  sleepTimerStartTimers,
  sleepTimerStopTimers,
  sleepTimerSavePersisted,
  sleepTimerLoadPersisted,
  sleepTimerClearPersisted,
  sleepTimerUpdateUi,
  sleepTimerUpdateCountdown,
  sleepTimerGetSnapshot,
  sleepTimerGetRemainingMs,
  sleepTimerFormatRemaining,
  ensureSleepTimerUi,
  initSleepTimerUi,
  relabelSleepTimerUi,
};
