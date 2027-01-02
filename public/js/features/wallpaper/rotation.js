// 壁纸引擎集合轮换（随机定时切换 + 「燃烧殆尽」过渡）。
//
// 轮换集合勾选/配置条/定时器、候选与目标挑取、切换时的 burn 过渡（经 window.MineradioWpeBurn）、
// 图层稳定等待与轮换 UI 注入。


import { W, WALLPAPER_ENGINE_ROTATION_BURN_DURATION_MS, WALLPAPER_ENGINE_ROTATION_BURN_PREPARE_TIMEOUT_MS, WALLPAPER_ENGINE_ROTATION_BURN_REVEAL_TIMEOUT_MS, WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES, WALLPAPER_ENGINE_ROTATION_INTERVAL_MAX, WALLPAPER_ENGINE_ROTATION_INTERVAL_MIN, WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS, WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY } from './state.js';
import { cancelWallpaperEngineHostRecovery, wallpaperEngineDesktopHostIsVisible } from './host-session.js';
import { renderWallpaperEngineLibrary } from './library.js';
import { normalizeWallpaperEngineSelection, saveWallpaperEngineIdSet, saveWallpaperEngineRotationConfig, saveWallpaperEngineSelection } from './persist.js';
import { applyWallpaperEngineBackground, updateWallpaperEngineEntryUi, wallpaperEngineLibraryText, wallpaperEngineProjectById } from './visuals.js';

const root = typeof window !== 'undefined' ? window : globalThis;

// 轮换文案与壁纸库共用 i18n 约定：缺键时用中文兜底模板（params 由 wallpaperEngineLibraryText 替换）。
export function rotationText(key, fallback, params) {
  return wallpaperEngineLibraryText(key, fallback, params);
}

export function clampWallpaperEngineRotationMinutes(value) {
  return Math.max(
    WALLPAPER_ENGINE_ROTATION_INTERVAL_MIN,
    Math.min(
      WALLPAPER_ENGINE_ROTATION_INTERVAL_MAX,
      Math.round(Number(value) || WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES)
    )
  );
}

export function wallpaperEngineRotationCandidates() {
  var list = [];
  W.wallpaperEngineRotationSet.forEach(function (id) {
    var item = wallpaperEngineProjectById(id);
    if (item && (item.playable || item.enginePlayable || item.nativeVideoPlayable || item.hasPreview)) list.push(item);
  });
  return list;
}

// 至少两张可播项目才有意义；随机池排除当前壁纸（与二改版一致）。
export function wallpaperEngineRotationTargetItem() {
  var candidates = wallpaperEngineRotationCandidates();
  if (candidates.length < 2) return null;
  var currentId = String(W.wallpaperEngineSelection && W.wallpaperEngineSelection.id || '');
  var pool = candidates.filter(function (item) { return item.id !== currentId; });
  if (!pool.length) pool = candidates;
  return pool[Math.floor(Math.random() * pool.length)] || null;
}

export function toggleWallpaperEngineRotationItem(id) {
  var value = String(id || '');
  if (!/^[a-f0-9]{24}$/i.test(value)) return;
  if (W.wallpaperEngineRotationSet.has(value)) W.wallpaperEngineRotationSet.delete(value);
  else W.wallpaperEngineRotationSet.add(value);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY, W.wallpaperEngineRotationSet);
  renderWallpaperEngineLibrary();
  updateWallpaperEngineRotationUi();
}

export function setWallpaperEngineRotationEnabled(enabled) {
  W.wallpaperEngineRotationConfig.enabled = enabled === true;
  saveWallpaperEngineRotationConfig();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
  if (W.wallpaperEngineRotationConfig.enabled) {
    root.showToast(rotationText('wallpaper_rotation_enabled_toast', '已开启集合轮换：每 {minutes} 分钟随机切换一张', { minutes: W.wallpaperEngineRotationConfig.intervalMinutes }));
  } else {
    root.showToast(rotationText('wallpaper_rotation_disabled_toast', '已关闭集合轮换'));
  }
}

export function setWallpaperEngineRotationInterval(value) {
  W.wallpaperEngineRotationConfig.intervalMinutes = clampWallpaperEngineRotationMinutes(value);
  saveWallpaperEngineRotationConfig();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
  root.showToast(rotationText('wallpaper_rotation_interval_toast', '壁纸轮换间隔已设为 {minutes} 分钟', { minutes: W.wallpaperEngineRotationConfig.intervalMinutes }));
}

export function clearWallpaperEngineRotationSet() {
  W.wallpaperEngineRotationSet.clear();
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_ROTATION_SET_STORE_KEY, W.wallpaperEngineRotationSet);
  renderWallpaperEngineLibrary();
  updateWallpaperEngineRotationUi();
  root.showToast(rotationText('wallpaper_rotation_cleared_toast', '已清空轮换集合'));
}

// 二改版里这里还有 1s 的 watcher 只记录当前曲目 key（切歌不再触发轮换）。4.x 没有旧逻辑，
// 也没有需要跟随曲目重置的状态，所以不移植那个每秒空转的 watcher；轮换只由定时器触发。
export function stopWallpaperEngineRotationTimer() {
  if (W.wallpaperEngineRotationIntervalTimer) {
    clearInterval(W.wallpaperEngineRotationIntervalTimer);
    W.wallpaperEngineRotationIntervalTimer = 0;
  }
}

export function restartWallpaperEngineRotationTimer() {
  stopWallpaperEngineRotationTimer();
  if (W.wallpaperEngineRotationConfig.enabled !== true) return;
  var minutes = clampWallpaperEngineRotationMinutes(W.wallpaperEngineRotationConfig.intervalMinutes);
  W.wallpaperEngineRotationConfig.intervalMinutes = minutes;
  W.wallpaperEngineRotationIntervalTimer = setInterval(function () {
    try {
      var outcome = maybeRotateWallpaperEngineCollection('timer');
      if (outcome && typeof outcome.catch === 'function') outcome.catch(function () { });
    } catch (error) { }
  }, minutes * 60 * 1000);
}

// 燃烧过渡（wpe-burn）辅助：全部失败/超时都静默继续，绝不阻塞切壁纸。
export function prepareWallpaperEngineBurnTransition(burn) {
  return new Promise(function (resolve) {
    var settled = false;
    var timer = setTimeout(function () {
      if (settled) return;
      settled = true;
      resolve();
    }, WALLPAPER_ENGINE_ROTATION_BURN_PREPARE_TIMEOUT_MS);
    function finish() {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    }
    try {
      Promise.resolve(burn.prepare({ durationMs: WALLPAPER_ENGINE_ROTATION_BURN_DURATION_MS })).then(finish, finish);
    } catch (error) {
      finish();
    }
  });
}

export function revealWallpaperEngineBurnTransition(burn) {
  return new Promise(function (resolve) {
    var settled = false;
    var timer = setTimeout(function () {
      if (settled) return;
      settled = true;
      resolve();
    }, WALLPAPER_ENGINE_ROTATION_BURN_REVEAL_TIMEOUT_MS);
    function finish() {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    }
    try {
      Promise.resolve(burn.reveal()).then(finish, finish);
    } catch (error) {
      finish();
    }
  });
}

// 有 helper 时：prepare → 原切换 → 等新层上屏（或失败/超时）→ reveal。没有 helper 时同步直切（原行为）。
export function runWallpaperEngineSwitchWithBurnTransition(performSwitch) {
  var burn = (typeof window !== 'undefined' && window.MineradioWpeBurn) || null;
  if (!burn || typeof burn.prepare !== 'function' || typeof burn.reveal !== 'function') {
    return performSwitch();
  }
  if (typeof burn.isAvailable === 'function') {
    try {
      if (!burn.isAvailable()) return performSwitch();
    } catch (error) {
      return performSwitch();
    }
  }
  return (async function () {
    await prepareWallpaperEngineBurnTransition(burn);
    var tokenBefore = W.wallpaperEngineLayerToken;
    var result;
    try {
      result = await performSwitch();
    } catch (error) {
      await revealWallpaperEngineBurnTransition(burn);
      throw error;
    }
    if (W.wallpaperEngineLayerToken !== tokenBefore) {
      await waitForWallpaperEngineLayerSettled(W.wallpaperEngineLayerToken, WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS);
    }
    await revealWallpaperEngineBurnTransition(burn);
    return result;
  })();
}

// 原生新层真正上屏（layerReady）或失败（layerFailed）时放行等待者；只认最新 token。
export function settleWallpaperEngineLayerWaiters(token) {
  if (!W.wallpaperEngineLayerSettleWaiters.length) return;
  if (token !== W.wallpaperEngineLayerToken) return;
  var waiters = W.wallpaperEngineLayerSettleWaiters.slice();
  W.wallpaperEngineLayerSettleWaiters = [];
  waiters.forEach(function (waiter) { waiter.finish(); });
}

export function waitForWallpaperEngineLayerSettled(token, timeoutMs) {
  return new Promise(function (resolve) {
    var waiter = { token: token, timer: 0 };
    var settled = false;
    function finish() {
      if (settled) return;
      settled = true;
      if (waiter.timer) {
        clearTimeout(waiter.timer);
        waiter.timer = 0;
      }
      var index = W.wallpaperEngineLayerSettleWaiters.indexOf(waiter);
      if (index !== -1) W.wallpaperEngineLayerSettleWaiters.splice(index, 1);
      resolve();
    }
    waiter.finish = finish;
    W.wallpaperEngineLayerSettleWaiters.push(waiter);
    waiter.timer = setTimeout(finish, Math.max(50, Number(timeoutMs) || WALLPAPER_ENGINE_ROTATION_LAYER_SETTLE_TIMEOUT_MS));
  });
}

// 轮换切换：与用户点选激活等价的 selection 维护（含视觉字段），但走安静链路、不关库、不弹 toast。
// 返回 Promise<boolean>（true 表示切换已启动）；切换中重入直接返回 false。
export function applyWallpaperEngineRotationItem(item) {
  if (!item || W.wallpaperEngineRotationSwitching) return false;
  W.wallpaperEngineRotationSwitching = true;
  var outcome;
  try {
    outcome = runWallpaperEngineSwitchWithBurnTransition(function () {
      var preferEngine = item.enginePlayable === true;
      var previous = W.wallpaperEngineSelection || {};
      W.wallpaperEngineSelection = normalizeWallpaperEngineSelection({
        active: true,
        id: item.id,
        title: item.title,
        kind: preferEngine ? 'engine' : (item.playable ? 'media' : 'preview'),
        mediaType: preferEngine ? 'video' : (item.playable ? item.mediaType : 'image'),
        mediaAnimated: item.mediaAnimated,
        projectType: item.projectType,
        hasPreview: item.hasPreview,
        previewAnimated: item.previewAnimated,
        visualOpacity: previous.visualOpacity,
        visualPositionX: previous.visualPositionX,
        visualPositionY: previous.visualPositionY,
        visualScale: previous.visualScale,
        updatedAt: item.updatedAt
      });
      W.wallpaperEngineDesktopPreviewActive = false;
      W.wallpaperEngineDesktopPreviewUsesAsset = false;
      cancelWallpaperEngineHostRecovery(true);
      saveWallpaperEngineSelection();
      W.wallpaperEngineRuntimeError = '';
      var applied = applyWallpaperEngineBackground(item, true);
      if (applied) updateWallpaperEngineEntryUi(rotationText('wallpaper_rotation_entry_prefix', '集合轮换 · {title}', { title: item.title || 'Wallpaper Engine' }));
      renderWallpaperEngineLibrary();
      return applied;
    });
  } catch (error) {
    W.wallpaperEngineRotationSwitching = false;
    throw error;
  }
  return Promise.resolve(outcome).then(function (applied) {
    W.wallpaperEngineRotationSwitching = false;
    return applied !== false;
  }, function (error) {
    W.wallpaperEngineRotationSwitching = false;
    throw error;
  });
}

export function maybeRotateWallpaperEngineCollection(reason) {
  if (W.wallpaperEngineRotationSwitching) return false;
  if (W.wallpaperEngineRotationConfig.enabled !== true) return false;
  if (!W.wallpaperEngineSelection || W.wallpaperEngineSelection.active !== true) return false;
  if (typeof document !== 'undefined' && document.hidden) return false;
  if (typeof wallpaperEngineDesktopHostIsVisible === 'function' && !wallpaperEngineDesktopHostIsVisible()) return false;
  if (typeof root.desktopBackdropUsesDesktopWallpaper === 'function' && root.desktopBackdropUsesDesktopWallpaper()) return false;
  var target = wallpaperEngineRotationTargetItem();
  if (!target) return false;
  return applyWallpaperEngineRotationItem(target);
}

// ── 轮换 UI（卡片按钮 / 工具栏入口 / 设置条）──────────────────────────────────────
export function wallpaperEngineRotationSettingsBar() {
  return typeof document !== 'undefined' ? document.getElementById('wallpaper-engine-rotation-settings') : null;
}

export function toggleWallpaperEngineRotationSettingsBar(forceShow) {
  var bar = wallpaperEngineRotationSettingsBar();
  if (!bar) return;
  var show = typeof forceShow === 'boolean' ? forceShow : (bar.style.display === 'none' || !bar.style.display);
  bar.style.display = show ? 'flex' : 'none';
  if (show) updateWallpaperEngineRotationUi();
}

export function updateWallpaperEngineRotationUi() {
  if (typeof document === 'undefined') return;
  var enabledInput = document.getElementById('wallpaper-engine-rotation-enabled');
  if (enabledInput) enabledInput.checked = W.wallpaperEngineRotationConfig.enabled === true;
  var intervalInput = document.getElementById('wallpaper-engine-rotation-interval');
  if (intervalInput) intervalInput.value = String(clampWallpaperEngineRotationMinutes(W.wallpaperEngineRotationConfig.intervalMinutes));
  var count = document.getElementById('wallpaper-engine-rotation-count');
  if (count) count.textContent = rotationText('wallpaper_rotation_count', '集合 {count} 张', { count: W.wallpaperEngineRotationSet.size });
  var toggleButton = document.getElementById('wallpaper-engine-rotation-toggle-btn');
  if (toggleButton) {
    var bar = wallpaperEngineRotationSettingsBar();
    var expanded = !!(bar && bar.style.display !== 'none');
    toggleButton.setAttribute('aria-expanded', expanded ? 'true' : 'false');
    if (toggleButton.classList) toggleButton.classList.toggle('active', W.wallpaperEngineRotationConfig.enabled === true);
  }
  var clearButton = document.getElementById('wallpaper-engine-rotation-clear');
  if (clearButton) clearButton.disabled = W.wallpaperEngineRotationSet.size === 0;
}

export function injectWallpaperEngineRotationControls() {
  if (typeof document === 'undefined') return;
  var toolbar = typeof document.querySelector === 'function'
    ? document.querySelector('#wallpaper-engine-modal .wallpaper-engine-toolbar') : null;
  if (toolbar && !document.getElementById('wallpaper-engine-rotation-toggle-btn')) {
    var toggleButton = document.createElement('button');
    toggleButton.type = 'button';
    toggleButton.id = 'wallpaper-engine-rotation-toggle-btn';
    toggleButton.className = 'fx-mini-btn ghost';
    toggleButton.textContent = rotationText('wallpaper_rotation_toggle', '轮换');
    toggleButton.title = rotationText('wallpaper_rotation_toggle_hint', '设置壁纸轮换：勾选卡片加入集合，定时随机切换');
    toggleButton.setAttribute('aria-controls', 'wallpaper-engine-rotation-settings');
    toggleButton.setAttribute('aria-expanded', 'false');
    toggleButton.addEventListener('click', function (event) {
      if (event) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        if (typeof event.stopPropagation === 'function') event.stopPropagation();
      }
      toggleWallpaperEngineRotationSettingsBar();
    });
    toolbar.appendChild(toggleButton);
  }
  injectWallpaperEngineRotationSettingsBar();
  updateWallpaperEngineRotationUi();
}

export function injectWallpaperEngineRotationSettingsBar() {
  if (typeof document === 'undefined') return;
  if (document.getElementById('wallpaper-engine-rotation-settings')) return;
  var status = document.getElementById('wallpaper-engine-library-status');
  if (!status || !status.parentNode) return;
  var bar = document.createElement('div');
  bar.id = 'wallpaper-engine-rotation-settings';
  bar.className = 'wallpaper-engine-rotation-settings';
  bar.style.display = 'none';
  bar.innerHTML =
    '<label title="' + root.escHtml(rotationText('wallpaper_rotation_enable_hint', '在集合内随机轮换，不会换到当前壁纸')) + '"><input type="checkbox" id="wallpaper-engine-rotation-enabled"> ' + root.escHtml(rotationText('wallpaper_rotation_enable', '启用集合轮换')) + '</label>' +
    '<label title="' + root.escHtml(rotationText('wallpaper_rotation_interval_hint', '定时轮换间隔（分钟，1–240）')) + '">' + root.escHtml(rotationText('wallpaper_rotation_every_before', '每')) + ' <input type="number" id="wallpaper-engine-rotation-interval" min="1" max="240" step="1"> ' + root.escHtml(rotationText('wallpaper_rotation_every_after', '分钟')) + '</label>' +
    '<span class="wallpaper-engine-rotation-count" id="wallpaper-engine-rotation-count"></span>' +
    '<button type="button" class="fx-mini-btn ghost" id="wallpaper-engine-rotation-clear" title="' + root.escHtml(rotationText('wallpaper_rotation_clear_hint', '清空已勾选的集合')) + '">' + root.escHtml(rotationText('wallpaper_rotation_clear', '清空集合')) + '</button>';
  status.parentNode.insertBefore(bar, status);
  var enabledInput = document.getElementById('wallpaper-engine-rotation-enabled');
  if (enabledInput) enabledInput.addEventListener('change', function () {
    setWallpaperEngineRotationEnabled(enabledInput.checked === true);
  });
  var intervalInput = document.getElementById('wallpaper-engine-rotation-interval');
  if (intervalInput) intervalInput.addEventListener('change', function () {
    setWallpaperEngineRotationInterval(intervalInput.value);
  });
  var clearButton = document.getElementById('wallpaper-engine-rotation-clear');
  if (clearButton) clearButton.addEventListener('click', function (event) {
    if (event && typeof event.stopPropagation === 'function') event.stopPropagation();
    clearWallpaperEngineRotationSet();
  });
  updateWallpaperEngineRotationUi();
}

export function initializeWallpaperEngineRotation() {
  injectWallpaperEngineRotationControls();
  restartWallpaperEngineRotationTimer();
  updateWallpaperEngineRotationUi();
}
