// 舞台歌词的预热 / 常驻轨道维护（原 02-visual/14-stage-lyrics-rendering.js 的预热与 resident 段）。
//
// 单行预取缓存、整曲预热、切歌/恢复播放时的预热计划、persistent track 的按需建行与裁剪，
// 以及协作构建（分帧让出主线程）的调度。

import { S } from './state.js';
import { beginLyricRowLayerGroupBuild, cancelLyricRowLayerGroupBuild, finishLyricRowLayerGroupBuild, invalidateLyricQualityTextures, lyricTranslationAnchoredY, releaseLyricRowQuality, stepLyricRowLayerGroupBuild } from './row-layers.js';
import { showStageLine } from './stage-renderer.js';
import { applyLyricTranslationModeToTrackEntries, buildStageLyricDisplayPayload, findStageLyricIndexAtTime, lyricLineDisplayTextAt, makeStageLyricTranslationEntry, stageLyricTrackBaseEntry, stageLyricTrackKeyForMode } from './stage-track.js';

const win = typeof window !== 'undefined' ? window : globalThis;

function stageLyricColorSignature(value) {
  if (!value) return '';
  if (value.getHexString) return value.getHexString();
  return String(value);
}

function stageLyricPrewarmStyleKey(options) {
  var pal = win.stageLyrics && win.stageLyrics.palette || {};
  var parts = [
    win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode),
    win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode),
    Math.round(win.lyricContextSpreadValue() * 1000),
    Math.round(win.lyricContextOpacityValue() * 1000),
    Math.round(win.lyricTranslationGapValue() * 1000),
    Math.round(win.lyricTranslationScaleValue() * 1000),
    Math.round(win.lyricTranslationOpacityValue() * 1000),
    Math.round((Number(win.fx && win.fx.lyricLineHeight) || 1) * 1000),
    Math.round((Number(win.fx && win.fx.lyricLetterSpacing) || 0) * 1000),
    Math.round((Number(win.fx && win.fx.lyricWeight) || 700) * 10),
    Math.round((Number(win.fx && win.fx.lyricCustomLineCount) || 0) * 10),
    win.fx && win.fx.lyricMotionStyle || '',
    win.fx && win.fx.lyricColorMode || '',
    win.fx && win.fx.lyricColor || '',
    win.fx && win.fx.lyricHighlightMode || '',
    win.fx && win.fx.lyricHighlightColor || '',
    win.fx && win.fx.lyricGlowLinked !== false ? 'glow-linked' : 'glow-detached',
    win.fx && win.fx.lyricGlowColor || ''
  ];
  if (!options || !options.omitLivePalette) {
    parts.push(
      stageLyricColorSignature(pal.primary),
      stageLyricColorSignature(pal.secondary),
      stageLyricColorSignature(pal.highlight),
      stageLyricColorSignature(pal.glowColor)
    );
  }
  return parts.join('|');
}

function stageLyricPrewarmBuildGuardKey() {
  return stageLyricPrewarmStyleKey({ omitLivePalette: true });
}

function stageLyricPreparedKey(payload) {
  payload = win.normalizeStageLyricPayload(payload);
  if (!payload || !payload.key) return '';
  return [
    payload.key,
    payload.trackKey || '',
    payload.trackStart == null ? '' : payload.trackStart,
    payload.trackEnd == null ? '' : payload.trackEnd,
    payload.trackLightweight ? 'light' : 'full',
    Array.isArray(payload.trackEntries) ? payload.trackEntries.length : 0,
    stageLyricPrewarmStyleKey()
  ].join('::');
}

function stageLyricRenderSignatureForCurrentState() {
  var lyricSignature = typeof win.currentAppliedLyricRenderSignature === 'function' ? win.currentAppliedLyricRenderSignature() : '';
  if (!lyricSignature) return '';
  return lyricSignature + '::style::' + stageLyricPrewarmStyleKey();
}

function stageLyricCanPreserveSameRender(signature) {
  if (!signature || !win.stageLyrics || win.stageLyrics.renderSignature !== signature) return false;
  if (win.stageLyrics.current || win.stageLyrics.currentPayload || win.stageLyrics.currentDisplayKey) return true;
  return !!(S.stageLyricPrewarm && (S.stageLyricPrewarm.mesh || S.stageLyricPrewarm.timer || S.stageLyricPrewarm.workTimer || S.stageLyricPrewarm.workRaf || S.stageLyricPrewarm.build));
}

function stageLyricPrewarmPayload() {
  return S.stageLyricPrewarm && S.stageLyricPrewarm.mesh && S.stageLyricPrewarm.mesh.userData
    ? S.stageLyricPrewarm.mesh.userData.payload
    : null;
}

function stageLyricLightPrewarmReason(reason) {
  return /^(intro-first-line|renderLyrics|renderLyrics-title|toggleLyricsPanel|setParticleLyricsSilently|track-demand-light|startup-restore|startup-restore-lyrics|playback-resume|playback-started)$/.test(String(reason || ''))
    || /^quality-switch/i.test(String(reason || ''));
}

function clearStageLyricFullTrackWarmup() {
  if (S.stageLyricFullTrackWarmupTimer) {
    clearTimeout(S.stageLyricFullTrackWarmupTimer);
    S.stageLyricFullTrackWarmupTimer = 0;
  }
  if (S.stageLyricFullTrackWarmupIdle && typeof window.cancelIdleCallback === 'function') {
    window.cancelIdleCallback(S.stageLyricFullTrackWarmupIdle);
  }
  S.stageLyricFullTrackWarmupIdle = 0;
  S.stageLyricFullTrackWarmupTargetAt = 0;
}

function cancelStageLyricPrewarmBuildOnly() {
  if (S.stageLyricPrewarm.workTimer) {
    clearTimeout(S.stageLyricPrewarm.workTimer);
    S.stageLyricPrewarm.workTimer = 0;
  }
  if (S.stageLyricPrewarm.workRaf) {
    cancelAnimationFrame(S.stageLyricPrewarm.workRaf);
    S.stageLyricPrewarm.workRaf = 0;
  }
  if (S.stageLyricPrewarm.build && S.stageLyricPrewarm.build.state && typeof win.cancelCooperativeLyricMeshBuild === 'function') {
    win.cancelCooperativeLyricMeshBuild(S.stageLyricPrewarm.build.state);
  }
  S.stageLyricPrewarm.build = null;
  if (typeof window !== 'undefined' && S.lyricBuildStats) {
    S.lyricBuildStats.active = false;
  }
}

function disposeStageLyricPrewarmMesh() {
  if (S.stageLyricPrewarm.timer) {
    clearTimeout(S.stageLyricPrewarm.timer);
    S.stageLyricPrewarm.timer = 0;
  }
  cancelStageLyricPrewarmBuildOnly();
  if (S.stageLyricPrewarm.mesh) {
    win.disposeLyricMesh(S.stageLyricPrewarm.mesh);
    S.stageLyricPrewarm.mesh = null;
  }
  S.stageLyricPrewarm.key = '';
  S.stageLyricPrewarm.targetIndex = null;
  S.stageLyricPrewarm.lightweight = false;
  S.stageLyricPrewarm.dueAt = 0;
}

function clearStageLyricSingleLinePrewarmItem(key) {
  if (!S.stageLyricSingleLinePrewarm || !S.stageLyricSingleLinePrewarm.items || !key) return;
  var item = S.stageLyricSingleLinePrewarm.items[key];
  if (!item) return;
  if (item.timer) clearTimeout(item.timer);
  if (item.mesh) win.disposeLyricMesh(item.mesh);
  delete S.stageLyricSingleLinePrewarm.items[key];
  S.stageLyricSingleLinePrewarm.order = (S.stageLyricSingleLinePrewarm.order || []).filter(function (entryKey) { return entryKey !== key; });
}

function clearStageLyricSingleLinePrewarmCache() {
  if (!S.stageLyricSingleLinePrewarm || !S.stageLyricSingleLinePrewarm.items) return;
  Object.keys(S.stageLyricSingleLinePrewarm.items).forEach(clearStageLyricSingleLinePrewarmItem);
  S.stageLyricSingleLinePrewarm.order = [];
}

function trimStageLyricSingleLinePrewarmCache() {
  if (!S.stageLyricSingleLinePrewarm) return;
  var maxItems = Math.max(1, Number(S.stageLyricSingleLinePrewarm.max) || 4);
  while ((S.stageLyricSingleLinePrewarm.order || []).length > maxItems) {
    clearStageLyricSingleLinePrewarmItem(S.stageLyricSingleLinePrewarm.order[0]);
  }
}

function stageLyricNowMs() {
  return window.performance && performance.now ? performance.now() : Date.now();
}

function stageLyricTextLoadInfo() {
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  var translationMode = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode);
  var key = stageLyricTrackKeyForMode(mode) + '|native=' + (win.lyricsHasNativeKaraoke ? 1 : 0);
  if (S.stageLyricTextLoadCache && S.stageLyricTextLoadCache.key === key && S.stageLyricTextLoadCache.info) return S.stageLyricTextLoadCache.info;
  var total = win.lyricsLines && win.lyricsLines.length ? win.lyricsLines.length : 0;
  var charTotal = 0;
  var cjkTotal = 0;
  var nativeWordLines = 0;
  var translationLines = 0;
  for (var i = 0; i < total; i++) {
    var line = win.lyricsLines[i] || {};
    var text = win.normalizeStageLyricText(line.text);
    var translation = win.normalizeLyricTranslationText(line.translation);
    if (text) {
      charTotal += Array.from(text).length;
      cjkTotal += (text.match(/[\u3400-\u9fff\uf900-\ufaff]/g) || []).length;
    }
    if (translation) {
      translationLines += 1;
      charTotal += Array.from(translation).length;
      cjkTotal += (translation.match(/[\u3400-\u9fff\uf900-\ufaff]/g) || []).length;
    }
    if (line.words && line.words.length) nativeWordLines += 1;
  }
  var cjkRatio = charTotal > 0 ? cjkTotal / charTotal : 0;
  var multiLineLoad = mode !== 'single';
  var denseCjk = cjkTotal >= 24 && cjkRatio >= 0.18;
  var layeredRows = total * (translationMode !== 'off' ? 2 : 1);
  var preferLightweight = !!(multiLineLoad && denseCjk && (total >= 12 || nativeWordLines >= 4 || layeredRows >= 20));
  var info = {
    total: total,
    cjkTotal: cjkTotal,
    cjkRatio: cjkRatio,
    nativeWordLines: nativeWordLines,
    translationLines: translationLines,
    preferLightweight: preferLightweight
  };
  S.stageLyricTextLoadCache = { key: key, info: info };
  return info;
}

function stageLyricPreferLightweightTrack() {
  var info = stageLyricTextLoadInfo();
  return !!(info && info.preferLightweight);
}

function stageLyricShouldSkipFullTrackWarmup(reason) {
  if (!stageLyricPreferLightweightTrack()) return false;
  return false;
}

function clearStageLyricRestoreWarmup() {
  S.stageLyricRestoreWarmup.time = 0;
  S.stageLyricRestoreWarmup.token = 0;
  S.stageLyricRestoreWarmup.until = 0;
  S.stageLyricRestoreWarmup.reason = '';
}

function stageLyricRestoreWarmupSeconds() {
  var seconds = Number(S.stageLyricRestoreWarmup && S.stageLyricRestoreWarmup.time) || 0;
  if (seconds < 0.35) return null;
  if (S.stageLyricRestoreWarmup.token && typeof win.trackSwitchToken !== 'undefined' && S.stageLyricRestoreWarmup.token !== win.trackSwitchToken) {
    clearStageLyricRestoreWarmup();
    return null;
  }
  if ((Number(S.stageLyricRestoreWarmup.until) || 0) < stageLyricNowMs()) {
    clearStageLyricRestoreWarmup();
    return null;
  }
  var actual = win.audio && isFinite(Number(win.audio.currentTime)) ? Math.max(0, Number(win.audio.currentTime) || 0) : 0;
  if (typeof win.isExternalPlaybackActive === 'function' && win.isExternalPlaybackActive()) {
    actual = Math.max(0, Number(win.externalPlaybackCurrentSeconds()) || 0);
  }
  if (actual > 0.35 && Math.abs(actual - seconds) <= 1.25) {
    return actual;
  }
  if (actual > seconds + 2.5) {
    clearStageLyricRestoreWarmup();
    return actual;
  }
  return seconds;
}

function stageLyricIndexForSeconds(seconds) {
  if (!win.lyricsLines || !win.lyricsLines.length) return -1;
  var lyricT = typeof win.getAdjustedLyricPlaybackTime === 'function' ? win.getAdjustedLyricPlaybackTime(seconds) : seconds;
  var idx = findStageLyricIndexAtTime(lyricT);
  if (idx < 0) idx = 0;
  return Math.max(0, Math.min(win.lyricsLines.length - 1, idx));
}

function scheduleStageLyricRestorePrewarm(reason, delay) {
  var seconds = stageLyricRestoreWarmupSeconds();
  if (seconds == null) return false;
  var idx = stageLyricIndexForSeconds(seconds);
  if (idx < 0) return false;
  scheduleStageLyricPrewarmForIndex(idx, reason || 'startup-restore', delay == null ? 16 : delay);
  return true;
}

function requestStageLyricRestoreWarmup(seconds, token, reason) {
  seconds = Math.max(0, Number(seconds) || 0);
  if (seconds < 0.35) return false;
  S.stageLyricRestoreWarmup.time = seconds;
  S.stageLyricRestoreWarmup.token = Number(token) || 0;
  S.stageLyricRestoreWarmup.until = stageLyricNowMs() + 18000;
  S.stageLyricRestoreWarmup.reason = reason || 'startup-restore';
  requestStageLyricWarmup(S.stageLyricRestoreWarmup.reason, 220);
  scheduleStageLyricRestorePrewarm(S.stageLyricRestoreWarmup.reason, 16);
  if (typeof scheduleStageLyricFullTrackWarmup === 'function') scheduleStageLyricFullTrackWarmup('track-ready-fast', 140);
  return true;
}

function requestStageLyricWarmup(reason, ms) {
  var duration = win.clampRange(Number(ms) || 120, 24, 900);
  S.stageLyricWarmup.until = Math.max(Number(S.stageLyricWarmup.until) || 0, stageLyricNowMs() + duration);
  S.stageLyricWarmup.reason = reason || '';
}

function clearStageLyricWarmup() {
  S.stageLyricWarmup.until = 0;
  S.stageLyricWarmup.reason = '';
}

function invalidateStageLyricPayloadForNewLyrics(reason) {
  S.stageLyricTrackGeneration += 1;
  if (typeof invalidateLyricQualityTextures === 'function') invalidateLyricQualityTextures(reason || 'new-lyrics');
  cancelStageLyricResidentBuild();
  clearStageLyricFullTrackWarmup();
  disposeStageLyricPrewarmMesh();
  clearStageLyricSingleLinePrewarmCache();
  if (/track-switch-pending/i.test(String(reason || ''))) {
    S.stageLyricTrackSwitchBootstrapUntil = stageLyricNowMs() + 4800;
  }
  S.stageLyricTextLoadCache = { key: '', info: null };
  if (typeof S.stageLyricTrackCache !== 'undefined' && S.stageLyricTrackCache) {
    S.stageLyricTrackCache = { key: '', entries: null, lineMap: null, start: 0, end: -1 };
  }
  if (!win.stageLyrics) return;
  if (win.stageLyrics.currentIdx >= 0) {
    win.stageLyrics.currentIdx = -1;
    win.stageLyrics.currentDisplayKey = '';
    win.stageLyrics.currentPayload = null;
  }
  win.stageLyrics.renderSignature = '';
  S.stageLyricWarmup.reason = reason || S.stageLyricWarmup.reason || '';
}

// 清掉挂在 rAF 上的过期预热：隐藏期间 rAF 不回调，句柄一直非零，而 tickLyricsParticles
// 在「预热未完成」时会直接 return —— 不清理的话恢复窗口后歌词会卡在切走之前那一首。
// Dropping warmup stranded on a dead rAF: the tick bails out while warmup is pending, so
// without this the lyrics could stay stuck on the previous track after a restore.
function clearStaleStageLyricWarmup(reason) {
  if (S.stageLyricPrewarm.workRaf) {
    try { cancelAnimationFrame(S.stageLyricPrewarm.workRaf); } catch (e) { }
    S.stageLyricPrewarm.workRaf = 0;
  }
  if (S.stageLyricPrewarm.timer) {
    clearTimeout(S.stageLyricPrewarm.timer);
    S.stageLyricPrewarm.timer = 0;
  }
  if (S.stageLyricPrewarm.workTimer) {
    clearTimeout(S.stageLyricPrewarm.workTimer);
    S.stageLyricPrewarm.workTimer = 0;
  }
  S.stageLyricPrewarm.dueAt = 0;
  clearStageLyricWarmup();
  if (typeof win.stageLyrics !== 'undefined' && win.stageLyrics) {
    // 让下一帧重建当前句（时间轴可能已经跳到很远的地方，缓存的 payload 不再可信）。
    // Force the next frame to rebuild the line: playback time may have jumped far ahead.
    win.stageLyrics.currentPayload = null;
    win.stageLyrics.currentDisplayKey = '';
  }
  if (reason && window.__mineradioDebugLyrics) console.log('[StageLyricWarmup] cleared after', reason);
}

function stageLyricWarmupPending() {  if (S.stageLyricPrewarm.mesh) return false;
  if (S.stageLyricPrewarm.timer || S.stageLyricPrewarm.workTimer || S.stageLyricPrewarm.workRaf || S.stageLyricPrewarm.build) return true;
  if (win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode) === 'single') {
    var singleLineIndex = stageLyricSingleLineBootstrapIndex();
    if (singleLineIndex >= 0 && stageLyricSingleLineIndexPrewarmReady(singleLineIndex)) return false;
  }
  return (Number(S.stageLyricWarmup.until) || 0) > stageLyricNowMs();
}

function stageLyricPayloadIsSingleLine(payload) {
  if (!payload) return false;
  return win.normalizeLyricDisplayMode(payload.mode || (win.fx && win.fx.lyricDisplayMode)) === 'single';
}

function lyricVerticalFloatEnabled() {
  return !win.fx || win.fx.lyricVerticalFloat !== false;
}

function stageLyricSingleLineTrackStub(index) {
  var idx = Math.max(0, Math.round(Number(index) || 0));
  return { entries: [], activeLine: 0, start: idx, end: idx, lightweight: false };
}

function stageLyricSingleLineNextIndex(index) {
  if (!win.lyricsLines || !win.lyricsLines.length || win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode) !== 'single') return -1;
  var start = Math.max(0, Math.round(Number(index) || 0)) + 1;
  for (var i = start; i < win.lyricsLines.length; i++) {
    if (lyricLineDisplayTextAt(i)) return i;
  }
  return -1;
}

function stageLyricSingleLineNextPrewarmReady(currentIndex) {
  var nextIndex = stageLyricSingleLineNextIndex(currentIndex);
  return stageLyricSingleLineIndexPrewarmReady(nextIndex);
}

function stageLyricSingleLineIndexPrewarmReady(index) {
  if (index < 0) return true;
  var payload = buildStageLyricDisplayPayload(index);
  if (!payload) return false;
  if (stageLyricSingleLinePrewarmCanServePayload(payload)) return true;
  if (!S.stageLyricPrewarm || S.stageLyricPrewarm.targetIndex !== index) return false;
  return !!(payload && stageLyricPrewarmCanServePayload(payload));
}

function stageLyricSingleLineUpcomingIndexes(index, count) {
  var out = [];
  var cursor = Math.max(0, Math.round(Number(index) || 0));
  var limit = Math.max(1, Number(count) || 4);
  while (out.length < limit) {
    cursor = stageLyricSingleLineNextIndex(cursor);
    if (cursor < 0) break;
    out.push(cursor);
  }
  return out;
}

function stageLyricSingleLinePrewarmDelay(currentIndex, targetIndex, lyricTime, slot) {
  var currentLine = win.lyricsLines && win.lyricsLines[currentIndex];
  var targetLine = win.lyricsLines && win.lyricsLines[targetIndex];
  var baseTime = Number(lyricTime || (currentLine && currentLine.t) || 0);
  var secondsUntil = targetLine && isFinite(Number(targetLine.t))
    ? Math.max(0, Number(targetLine.t) - baseTime)
    : 0;
  if (slot <= 0) return secondsUntil > 2.0 ? 32 : (secondsUntil > 1.0 ? 8 : 0);
  if (secondsUntil < 1.2) return slot * 18;
  if (secondsUntil < 2.4) return 36 + slot * 34;
  return Math.min(180, 52 + slot * 46);
}

function stageLyricSingleLinePrewarmCanServePayload(payload) {
  if (!stageLyricPayloadIsSingleLine(payload)) return false;
  var key = stageLyricPreparedKey(payload);
  var item = key && S.stageLyricSingleLinePrewarm && S.stageLyricSingleLinePrewarm.items
    ? S.stageLyricSingleLinePrewarm.items[key]
    : null;
  return !!(item && item.mesh);
}

function takeStageLyricSingleLinePrewarmMesh(payload) {
  if (!stageLyricPayloadIsSingleLine(payload)) return null;
  var key = stageLyricPreparedKey(payload);
  var item = key && S.stageLyricSingleLinePrewarm && S.stageLyricSingleLinePrewarm.items
    ? S.stageLyricSingleLinePrewarm.items[key]
    : null;
  if (!item || !item.mesh) return null;
  var mesh = item.mesh;
  item.mesh = null;
  if (item.timer) clearTimeout(item.timer);
  delete S.stageLyricSingleLinePrewarm.items[key];
  S.stageLyricSingleLinePrewarm.order = (S.stageLyricSingleLinePrewarm.order || []).filter(function (entryKey) { return entryKey !== key; });
  return mesh;
}

function scheduleStageLyricSingleLineCachePrewarm(index, reason, delay) {
  if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) return false;
  var payload = buildStageLyricDisplayPayload(index);
  if (!stageLyricPayloadIsSingleLine(payload)) return false;
  var key = stageLyricPreparedKey(payload);
  if (!key) return false;
  if (stageLyricPrewarmCanServePayload(payload)) return true;
  var wait = Math.max(0, Number(delay) || 0);
  var dueAt = stageLyricNowMs() + wait;
  var item = S.stageLyricSingleLinePrewarm.items[key];
  if (item) {
    if (item.mesh) return true;
    if (item.timer && (!item.dueAt || dueAt >= item.dueAt - 8)) return true;
    if (item.timer) clearTimeout(item.timer);
  } else {
    item = { mesh: null, timer: 0, targetIndex: index, dueAt: 0 };
    S.stageLyricSingleLinePrewarm.items[key] = item;
    S.stageLyricSingleLinePrewarm.order = (S.stageLyricSingleLinePrewarm.order || []).filter(function (entryKey) { return entryKey !== key; });
    S.stageLyricSingleLinePrewarm.order.push(key);
  }
  item.targetIndex = index;
  item.dueAt = dueAt;
  item.timer = setTimeout(function () {
    item.timer = 0;
    item.dueAt = 0;
    if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) {
      clearStageLyricSingleLinePrewarmItem(key);
      return;
    }
    if (item.mesh || stageLyricPrewarmCanServePayload(payload)) return;
    try {
      var mesh = win.buildLyricMesh(payload);
      win.primeLyricMeshOpacity(mesh, 0);
      mesh.visible = false;
      item.mesh = mesh;
      item.payload = payload;
      trimStageLyricSingleLinePrewarmCache();
    } catch (e) {
      clearStageLyricSingleLinePrewarmItem(key);
    }
  }, wait);
  trimStageLyricSingleLinePrewarmCache();
  return true;
}

function scheduleStageLyricSingleLineNextPrewarm(currentIndex, lyricTime, reason) {
  if (!win.fx || !win.fx.particleLyrics) return false;
  var upcoming = stageLyricSingleLineUpcomingIndexes(currentIndex, 6);
  if (!upcoming.length) return false;
  var allReady = true;
  for (var i = 0; i < upcoming.length; i++) {
    var targetIndex = upcoming[i];
    if (stageLyricSingleLineIndexPrewarmReady(targetIndex)) continue;
    allReady = false;
    var delay = stageLyricSingleLinePrewarmDelay(currentIndex, targetIndex, lyricTime, i);
    var prewarmReason = i === 0 ? (reason || 'single-line-next') : ('single-line-lookahead-' + (i + 1));
    scheduleStageLyricSingleLineCachePrewarm(targetIndex, prewarmReason, delay);
  }
  return allReady || stageLyricSingleLineNextPrewarmReady(currentIndex);
}

function scheduleStageLyricSingleLineBootstrapPrewarm(reason, delay) {
  if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) return false;
  if (win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode) !== 'single') return false;
  var currentIndex = stageLyricSingleLineBootstrapIndex();
  if (currentIndex < 0) return false;
  var wait = Math.max(0, Number(delay) || 0);
  var currentCoveredBySharedPrewarm = !!(
    S.stageLyricPrewarm &&
    S.stageLyricPrewarm.targetIndex === currentIndex &&
    (S.stageLyricPrewarm.timer || S.stageLyricPrewarm.mesh)
  );
  if (!currentCoveredBySharedPrewarm && !stageLyricSingleLineIndexPrewarmReady(currentIndex)) {
    scheduleStageLyricSingleLineCachePrewarm(currentIndex, (reason || 'single-line-bootstrap') + '-current', Math.min(wait, 8));
  }
  var upcoming = stageLyricSingleLineUpcomingIndexes(currentIndex, 6);
  for (var i = 0; i < upcoming.length; i++) {
    if (stageLyricSingleLineIndexPrewarmReady(upcoming[i])) continue;
    scheduleStageLyricSingleLineCachePrewarm(upcoming[i], (reason || 'single-line-bootstrap') + '-lookahead-' + (i + 1), Math.max(0, Math.min(wait + 8 + i * 18, 96)));
  }
  return true;
}

function resetPreparedStageLyricMesh(mesh, payload, lineStep) {
  if (!mesh) return null;
  payload = win.normalizeStageLyricPayload(payload);
  if (mesh.parent) mesh.parent.remove(mesh);
  var singleLineSwap = payload && win.normalizeLyricDisplayMode(payload.mode) === 'single';
  var enterDir = singleLineSwap ? 0 : (lineStep > 0 ? -1 : (lineStep < 0 ? 1 : 0));
  mesh.visible = true;
  var singleLineStartX = singleLineSwap ? 0 : (Math.random() - 0.5) * 0.045;
  mesh.position.set(singleLineStartX, 0.20, 1.46 - Math.abs(enterDir) * 0.055);
  mesh.scale.setScalar(0.96);
  mesh.userData = mesh.userData || {};
  mesh.userData.age = 0;
  mesh.userData.state = 'in';
  mesh.userData.lastLyricProgress = -1;
  mesh.userData.targetLyricProgress = 0;
  mesh.userData.shownLyricProgress = 0;
  mesh.userData.enterDirection = enterDir;
  mesh.userData.exitDirection = 0;
  mesh.userData.glitchBurst = 0;
  mesh.userData.glitchHold = 0;
  mesh.userData.progressPreviewMotionLocked = false;
  mesh.userData.progressPreviewMotionBlend = 1;
  delete mesh.userData.progressPreviewHoldX;
  delete mesh.userData.progressPreviewHoldY;
  delete mesh.userData.progressPreviewHoldZ;
  delete mesh.userData.progressPreviewHoldScale;
  delete mesh.userData.progressPreviewHoldRotationZ;
  mesh.userData.displayKey = payload ? payload.key : '';
  mesh.userData.payload = payload;
  var data = mesh.userData.lyric || {};
  if (data.context && data.context.userData) {
    data.context.userData.progressPreviewMotionLocked = false;
    data.context.userData.progressPreviewMotionBlend = 1;
  }
  var lineWorldStep = win.clampRange(Number(data.lineWorldStep) || 0.38, 0.20, 0.94);
  if (!singleLineSwap) mesh.position.y += enterDir * lineWorldStep;
  if (data && isFinite(Number(data.trackTargetVirtualIndex))) {
    data.trackScrollOffset = Number(data.trackTargetVirtualIndex);
    data.trackScrollPrimed = true;
    data.trackScrollSnapUntil = (typeof performance !== 'undefined' && performance.now ? performance.now() : Date.now()) + 120;
  }
  win.primeLyricMeshOpacity(mesh, 0);
  win.updateLyricMeshProgress(mesh, 0);
  return mesh;
}

function takeStageLyricPrewarmMesh(payload) {
  var key = stageLyricPreparedKey(payload);
  if (!key || !S.stageLyricPrewarm.mesh) return null;
  if (S.stageLyricPrewarm.key === key) {
    var exactMesh = S.stageLyricPrewarm.mesh;
    S.stageLyricPrewarm.mesh = null;
    S.stageLyricPrewarm.key = '';
    S.stageLyricPrewarm.targetIndex = null;
    S.stageLyricPrewarm.dueAt = 0;
    return exactMesh;
  }
  var data = S.stageLyricPrewarm.mesh.userData && S.stageLyricPrewarm.mesh.userData.lyric;
  var targetLineIndex = payload && payload.trackIndex != null ? Number(payload.trackIndex) : NaN;
  if (
    data && data.usesTrack && payload && payload.trackKey && data.trackKey === payload.trackKey &&
    isFinite(targetLineIndex) &&
    data.trackStart != null && data.trackEnd != null &&
    targetLineIndex >= Number(data.trackStart) && targetLineIndex <= Number(data.trackEnd) &&
    win.setLyricTrackTarget(S.stageLyricPrewarm.mesh, payload)
  ) {
    var trackMesh = S.stageLyricPrewarm.mesh;
    S.stageLyricPrewarm.mesh = null;
    S.stageLyricPrewarm.key = '';
    S.stageLyricPrewarm.targetIndex = null;
    S.stageLyricPrewarm.dueAt = 0;
    return trackMesh;
  }
  if (S.stageLyricPrewarm.key !== key) {
    if (S.stageLyricPrewarm.mesh) disposeStageLyricPrewarmMesh();
    return null;
  }
  return null;
}

function stageLyricMeshCanServePayload(mesh, payload) {
  if (!mesh || !mesh.userData || !mesh.userData.lyric || !payload) return false;
  var data = mesh.userData.lyric;
  if (!data.usesTrack || !data.rowLayers || !data.rowLayers.length) return false;
  if (!payload.trackLightweight && data.trackLightweight) return false;
  if (!payload.trackKey || data.trackKey !== payload.trackKey) return false;
  if (payload.trackIndex == null || !isFinite(Number(payload.trackIndex))) return false;
  var targetLineIndex = Number(payload.trackIndex);
  if (data.trackStart != null && isFinite(Number(data.trackStart)) && targetLineIndex < Number(data.trackStart)) return false;
  if (data.trackEnd != null && isFinite(Number(data.trackEnd)) && targetLineIndex > Number(data.trackEnd)) return false;
  return true;
}

function stageLyricPrewarmCanServePayload(payload) {
  if (stageLyricSingleLinePrewarmCanServePayload(payload)) return true;
  var key = stageLyricPreparedKey(payload);
  if (!key || !S.stageLyricPrewarm.mesh) return false;
  return S.stageLyricPrewarm.key === key || stageLyricMeshCanServePayload(S.stageLyricPrewarm.mesh, payload);
}

function stageLyricCurrentMeshAlreadyPreparedForPayload(payload) {
  if (!win.stageLyrics || !win.stageLyrics.current || !payload) return false;
  if (payload.trackKey && payload.trackIndex != null) {
    return stageLyricMeshCanServePayload(win.stageLyrics.current, payload);
  }
  return !!(win.stageLyrics.currentDisplayKey === payload.key);
}

function stageLyricPreparedFullPayloadForIndex(index) {
  var prepared = stageLyricPrewarmPayload();
  if (!prepared || prepared.trackLightweight || !prepared.trackKey || !S.stageLyricPrewarm.mesh) return null;
  if (!win.lyricsLines || !win.lyricsLines.length) return null;
  index = Math.max(0, Math.min(win.lyricsLines.length - 1, Math.round(Number(index) || 0)));
  var payload = buildStageLyricDisplayPayload(index);
  if (!payload || payload.trackLightweight) return null;
  return stageLyricMeshCanServePayload(S.stageLyricPrewarm.mesh, payload) ? payload : null;
}

function stageLyricPrewarmFullCanServeIndex(index) {
  return !!stageLyricPreparedFullPayloadForIndex(index);
}

function shouldDeferStageLyricSyncBuild(payload, redrawOnly) {
  if (redrawOnly || !payload || !win.lyricsLines || !win.lyricsLines.length) return false;
  if (stageLyricPayloadIsSingleLine(payload)) return false;
  if (payload.trackLightweight) return false;
  var multiLineLoad = stageLyricMultiLineWarmupLoad();
  if (!multiLineLoad && win.lyricsLines.length < 24) return false;
  if (payload.trackIndex == null || !payload.trackKey) return false;
  if (win.stageLyrics.current && stageLyricMeshCanServePayload(win.stageLyrics.current, payload)) return false;
  if (stageLyricPrewarmCanServePayload(payload)) return false;
  return true;
}

function requestStageLyricDemandPrewarm(payload) {
  if (!payload) return;
  requestStageLyricWarmup('track-demand', 180);
  var singleLineDemand = stageLyricPayloadIsSingleLine(payload);
  var reason = singleLineDemand ? 'single-line-demand' : (payload.trackLightweight ? 'track-demand-light' : 'track-demand');
  var delay = singleLineDemand ? 0 : 16;
  if (payload.trackIndex != null && isFinite(Number(payload.trackIndex))) {
    if (singleLineDemand) scheduleStageLyricSingleLineCachePrewarm(Number(payload.trackIndex), reason, delay);
    else scheduleStageLyricPrewarmForIndex(Number(payload.trackIndex), reason, delay);
  } else {
    scheduleStageLyricPrewarm(reason, delay);
  }
  if (payload.trackLightweight && typeof scheduleStageLyricFullTrackWarmup === 'function') {
    scheduleStageLyricFullTrackWarmup('lightweight-upgrade', 120);
  }
}

function ensureStageLyricPlaybackWarmup(reason, delay) {
  if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) return false;
  var idx = win.stageLyrics && win.stageLyrics.currentIdx >= 0 ? win.stageLyrics.currentIdx : chooseStageLyricPrewarmIndex();
  if (idx < 0) return false;
  var now = stageLyricNowMs();
  if (
    S.stageLyricPlaybackWarmupLastIndex === idx &&
    now - S.stageLyricPlaybackWarmupLastAt < 680 &&
    (S.stageLyricPrewarm.timer || S.stageLyricPrewarm.workTimer || S.stageLyricPrewarm.workRaf || S.stageLyricPrewarm.build || S.stageLyricPrewarm.mesh || S.stageLyricFullTrackWarmupTimer)
  ) {
    return true;
  }
  S.stageLyricPlaybackWarmupLastAt = now;
  S.stageLyricPlaybackWarmupLastIndex = idx;
  requestStageLyricWarmup(reason || 'playback-resume', 220);
  scheduleStageLyricPrewarmForIndex(idx, reason || 'playback-resume', delay == null ? 16 : delay);
  if (typeof scheduleStageLyricFullTrackWarmup === 'function') scheduleStageLyricFullTrackWarmup('track-ready-fast', 96);
  return true;
}

function requestStageLyricLightweightUpgrade(reason, delay) {
  if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) return false;
  var now = stageLyricNowMs();
  if (
    now - S.stageLyricLightweightUpgradeLastAt < 900 &&
    (S.stageLyricFullTrackWarmupTimer || S.stageLyricPrewarm.timer || S.stageLyricPrewarm.workTimer || S.stageLyricPrewarm.workRaf || S.stageLyricPrewarm.build || S.stageLyricPrewarm.mesh)
  ) {
    return true;
  }
  S.stageLyricLightweightUpgradeLastAt = now;
  if (typeof scheduleStageLyricFullTrackWarmup === 'function') {
    scheduleStageLyricFullTrackWarmup(reason || 'lightweight-upgrade', delay == null ? 132 : delay);
    return true;
  }
  return ensureStageLyricPlaybackWarmup(reason || 'lightweight-upgrade', delay == null ? 32 : delay);
}

function stageLyricCurrentUsesPersistentTrack() {
  var data = win.stageLyrics && win.stageLyrics.current && win.stageLyrics.current.userData && win.stageLyrics.current.userData.lyric;
  return !!(data && data.trackPersistent);
}

function stageLyricResidentRowKey(row) {
  if (!row) return '';
  var lineIndex = row.isTranslation
    ? (row.parentIndex != null ? Number(row.parentIndex) : Number(row.lineIndex))
    : Number(row.lineIndex);
  if (!isFinite(lineIndex)) return '';
  return Math.round(lineIndex) + '|' + (row.isTranslation ? 'translation' : 'primary');
}

function updateStageLyricPersistentResidentBounds(data) {
  if (!data || !Array.isArray(data.rowLayers)) return;
  var start = Infinity;
  var end = -Infinity;
  var count = 0;
  for (var i = 0; i < data.rowLayers.length; i++) {
    var row = data.rowLayers[i];
    if (!row || !row.isPrimary || row.lineIndex == null || !isFinite(Number(row.lineIndex))) continue;
    var lineIndex = Math.round(Number(row.lineIndex));
    start = Math.min(start, lineIndex);
    end = Math.max(end, lineIndex);
    count += 1;
  }
  data.trackResidentStart = isFinite(start) ? start : 0;
  data.trackResidentEnd = isFinite(end) ? end : -1;
  data.trackResidentPrimaryCount = count;
}

function cancelStageLyricResidentBuild() {
  cancelStageLyricResidentDemand();
  if (S.stageLyricResidentBuild.timer) clearTimeout(S.stageLyricResidentBuild.timer);
  if (S.stageLyricResidentBuild.raf && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(S.stageLyricResidentBuild.raf);
  S.stageLyricResidentBuild.timer = 0;
  S.stageLyricResidentBuild.raf = 0;
  S.stageLyricResidentBuild.token += 1;
  var job = S.stageLyricResidentBuild.job;
  S.stageLyricResidentBuild.job = null;
  if (job && job.state) {
    if (typeof cancelLyricRowLayerGroupBuild === 'function') cancelLyricRowLayerGroupBuild(job.state);
    else if (job.state.root) win.disposeLyricMesh(job.state.root);
  }
  if (typeof window !== 'undefined' && S.lyricResidentStats) {
    S.lyricResidentStats.active = false;
  }
}

function cancelStageLyricResidentDemand() {
  if (S.stageLyricResidentDemand.timer) clearTimeout(S.stageLyricResidentDemand.timer);
  S.stageLyricResidentDemand.timer = 0;
  S.stageLyricResidentDemand.mesh = null;
  S.stageLyricResidentDemand.targetIndex = -1;
  S.stageLyricResidentDemand.options = null;
}

function scheduleStageLyricResidentDemand(mesh, targetIndex, options) {
  S.stageLyricResidentDemand.mesh = mesh;
  S.stageLyricResidentDemand.targetIndex = targetIndex;
  S.stageLyricResidentDemand.options = options || {};
  if (stageLyricProgressPreviewActive()) S.stageLyricResidentDemand.options.interactive = true;
  if (S.stageLyricResidentDemand.timer) return true;
  S.stageLyricResidentDemand.timer = setTimeout(function () {
    var demandMesh = S.stageLyricResidentDemand.mesh;
    var demandTarget = S.stageLyricResidentDemand.targetIndex;
    var demandOptions = S.stageLyricResidentDemand.options || {};
    var coalescedOptions = {};
    for (var optionKey in demandOptions) coalescedOptions[optionKey] = demandOptions[optionKey];
    coalescedOptions.urgent = false;
    coalescedOptions.coalesced = true;
    cancelStageLyricResidentDemand();
    ensureStageLyricPersistentTrackRows(demandMesh, demandTarget, coalescedOptions);
  }, 48);
  return true;
}

function buildStageLyricResidentPayload(index, start, end, options) {
  options = options || {};
  if (!win.lyricsLines || !win.lyricsLines.length) return null;
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  var last = win.lyricsLines.length - 1;
  start = Math.max(0, Math.min(last, Math.round(Number(start) || 0)));
  end = Math.max(start, Math.min(last, Math.round(Number(end) || start)));
  index = Math.max(start, Math.min(end, Math.round(Number(index) || start)));
  var entries = [];
  var activeLine = 0;
  for (var i = start; i <= end; i++) {
    var entry = stageLyricTrackBaseEntry(i);
    if (!entry) continue;
    if (i === index) activeLine = entries.length;
    entries.push(entry);
  }
  if (!entries.length) return null;
  var translated = applyLyricTranslationModeToTrackEntries(entries, activeLine, entries.length * 2 + 2);
  return {
    mode: mode,
    key: 'resident|' + stageLyricTrackKeyForMode(mode) + '|' + start + '-' + end + '|' + index,
    activeLine: translated.activeLine,
    entries: translated.entries,
    trackIndex: index,
    trackKey: stageLyricTrackKeyForMode(mode),
    trackEntries: translated.entries,
    trackStart: start,
    trackEnd: end,
    trackLightweight: true,
    trackTextOnly: options.textOnly === true
  };
}

function disposeStageLyricResidentRow(row) {
  if (!row) return;
  if (typeof releaseLyricRowQuality === 'function') releaseLyricRowQuality(row, true);
  if (row.mesh) win.disposeLyricMesh(row.mesh);
  if (row.readability) win.disposeLyricMesh(row.readability);
  if (row.glow) win.disposeLyricMesh(row.glow);
}

function alignStageLyricResidentEffectToRow(row, effect, zOffset) {
  if (!row || !row.mesh || !effect) return;
  effect.position.copy(row.mesh.position);
  effect.position.z += Number(zOffset) || 0;
  effect.scale.copy(row.mesh.scale);
}

function stageLyricResidentDisplayedScrollOffset(data, fallbackOffset) {
  if (!data || !Array.isArray(data.rowLayers) || !data.rowLayers.length) return fallbackOffset;
  var lineStepWorld = win.clampRange(Number(data.lineWorldStep) || 0.38, 0.20, 0.94);
  var samples = [];
  for (var i = 0; i < data.rowLayers.length; i++) {
    var row = data.rowLayers[i];
    if (!row || !row.isPrimary || !row.mesh || !isFinite(Number(row.virtualIndex)) || !isFinite(Number(row.mesh.position.y))) continue;
    var visualOffset = Number(row.virtualIndex) + Number(row.mesh.position.y) / lineStepWorld;
    if (isFinite(visualOffset)) samples.push(visualOffset);
  }
  if (!samples.length) return fallbackOffset;
  samples.sort(function (a, b) { return a - b; });
  var middle = Math.floor(samples.length / 2);
  return samples.length % 2 ? samples[middle] : (samples[middle - 1] + samples[middle]) * 0.5;
}

function stageLyricResidentTransformSnapshot(data) {
  data = data || {};
  var previewMotionLock = typeof stageLyricProgressPreviewActive === 'function' && stageLyricProgressPreviewActive();
  var pendingLineIndex = data.trackPendingPayload && isFinite(Number(data.trackPendingPayload.trackIndex))
    ? Number(data.trackPendingPayload.trackIndex)
    : null;
  var targetLineIndex = previewMotionLock && pendingLineIndex != null
    ? pendingLineIndex
    : (isFinite(Number(data.trackTargetLineIndex)) ? Number(data.trackTargetLineIndex) : 0);
  var targetVirtualIndex = previewMotionLock
    ? win.lyricPrimaryVirtualIndex(targetLineIndex)
    : (isFinite(Number(data.trackTargetVirtualIndex)) ? Number(data.trackTargetVirtualIndex) : win.lyricPrimaryVirtualIndex(targetLineIndex));
  var sharedScrollOffset = isFinite(Number(data.trackScrollOffset)) ? Number(data.trackScrollOffset) : targetVirtualIndex;
  var displayedScrollOffset = stageLyricResidentDisplayedScrollOffset(data, sharedScrollOffset);
  return {
    previewMotionLock: previewMotionLock,
    targetLineIndex: targetLineIndex,
    targetVirtualIndex: targetVirtualIndex,
    // Resident rows join the coordinate system that is on screen *now*.
    // Pending/final targets only choose what to build; using them as the
    // birth coordinate makes late rows fly in from another scroll phase.
    scrollOffset: displayedScrollOffset
  };
}

function primeStageLyricResidentRowTransform(data, row, transformSnapshot) {
  if (!data || !row || !row.mesh) return;
  var snapshot = transformSnapshot || stageLyricResidentTransformSnapshot(data);
  var targetLineIndex = Number(snapshot.targetLineIndex) || 0;
  var targetVirtualIndex = isFinite(Number(snapshot.targetVirtualIndex)) ? Number(snapshot.targetVirtualIndex) : win.lyricPrimaryVirtualIndex(targetLineIndex);
  var scrollOffset = isFinite(Number(snapshot.scrollOffset)) ? Number(snapshot.scrollOffset) : targetVirtualIndex;
  var lineStepWorld = win.clampRange(Number(data.lineWorldStep) || 0.38, 0.20, 0.94);
  var translationLineStepWorld = win.clampRange(Number(data.translationLineStepWorld) || lineStepWorld, 0.20, 0.78);
  var rowVirtualIndex = isFinite(Number(row.virtualIndex)) ? Number(row.virtualIndex) : targetVirtualIndex;
  var rowLineIndex = isFinite(Number(row.lineIndex)) ? Number(row.lineIndex) : null;
  var isActive = !!row.isPrimary && rowLineIndex === targetLineIndex;
  var parentIndex = row.isTranslation
    ? (isFinite(Number(row.parentIndex)) ? Number(row.parentIndex) : rowLineIndex)
    : null;
  var currentTranslation = row.isTranslation && parentIndex === targetLineIndex;
  var visibilityAbs = row.isTranslation && parentIndex != null
    ? Math.abs(win.lyricPrimaryVirtualIndex(parentIndex) - scrollOffset)
    : Math.abs(rowVirtualIndex - scrollOffset);
  var yTarget = -(rowVirtualIndex - scrollOffset) * lineStepWorld;
  if (row.isTranslation) {
    yTarget = lyricTranslationAnchoredY(row, rowVirtualIndex, targetVirtualIndex, lineStepWorld, translationLineStepWorld, scrollOffset, 0, currentTranslation, true);
  }
  var zTarget = 0.055 - Math.pow(Math.min(5.5, visibilityAbs), 1.06) * 0.145 + (currentTranslation ? 0.065 : 0);
  var scaleDistance = isActive || currentTranslation ? 0 : visibilityAbs;
  var scaleTarget = win.clampRange(1 - Math.min(5.5, scaleDistance) * 0.026, 0.84, 1.02);
  if (row.isTranslation) {
    scaleTarget *= win.clampRange(Number(row.fontScale) || 1, 0.72, 1.34);
    if (currentTranslation) scaleTarget *= 1.16;
  }
  row.mesh.position.set(0, yTarget, zTarget);
  row.mesh.scale.setScalar(scaleTarget);
  alignStageLyricResidentEffectToRow(row, row.readability, -0.012);
  alignStageLyricResidentEffectToRow(row, row.glow, -0.030);
}

function mergeStageLyricResidentBundle(mesh, bundle) {
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !bundle || !Array.isArray(bundle.rows)) return 0;
  var existing = {};
  for (var i = 0; i < data.rowLayers.length; i++) {
    var existingKey = stageLyricResidentRowKey(data.rowLayers[i]);
    if (existingKey) existing[existingKey] = data.rowLayers[i];
  }
  var added = 0;
  var textParent = data.contextGroup || data.rowLayerGroup;
  var effectParent = data.readabilityGroup || data.rowLayerGroup;
  var transformSnapshot = stageLyricResidentTransformSnapshot(data);
  for (var ri = 0; ri < bundle.rows.length; ri++) {
    var row = bundle.rows[ri];
    var key = stageLyricResidentRowKey(row);
    var existingRow = key ? existing[key] : null;
    if (existingRow) {
      if (!existingRow.readability && row.readability) {
        if (row.readability.parent) row.readability.parent.remove(row.readability);
        effectParent.add(row.readability);
        existingRow.readability = row.readability;
        existingRow.readabilityMat = row.readabilityMat;
        existingRow.renderReadabilityUploaded = false;
        alignStageLyricResidentEffectToRow(existingRow, existingRow.readability, -0.012);
        row.readability = null;
        row.readabilityMat = null;
      }
      if (!existingRow.glow && row.glow) {
        if (row.glow.parent) row.glow.parent.remove(row.glow);
        effectParent.add(row.glow);
        existingRow.glow = row.glow;
        existingRow.glowMat = row.glowMat;
        existingRow.renderGlowUploaded = false;
        alignStageLyricResidentEffectToRow(existingRow, existingRow.glow, -0.030);
        row.glow = null;
        row.glowMat = null;
      }
      disposeStageLyricResidentRow(row);
      continue;
    }
    if (!key) {
      disposeStageLyricResidentRow(row);
      continue;
    }
    existing[key] = row;
    if (row.mesh) {
      if (row.mesh.parent) row.mesh.parent.remove(row.mesh);
      textParent.add(row.mesh);
    }
    if (row.readability) {
      if (row.readability.parent) row.readability.parent.remove(row.readability);
      effectParent.add(row.readability);
    }
    if (row.glow) {
      if (row.glow.parent) row.glow.parent.remove(row.glow);
      effectParent.add(row.glow);
    }
    row.renderWindowActive = false;
    row.renderRevealAt = 0;
    primeStageLyricResidentRowTransform(data, row, transformSnapshot);
    data.rowLayers.push(row);
    added += 1;
  }
  data.rowLayers.sort(function (a, b) {
    var av = isFinite(Number(a && a.virtualIndex)) ? Number(a.virtualIndex) : 0;
    var bv = isFinite(Number(b && b.virtualIndex)) ? Number(b.virtualIndex) : 0;
    return av - bv;
  });
  if (bundle.group) win.disposeLyricMesh(bundle.group);
  updateStageLyricPersistentResidentBounds(data);
  return added;
}

function finishStageLyricResidentBuild(job) {
  if (!job || S.stageLyricResidentBuild.job !== job) return;
  S.stageLyricResidentBuild.job = null;
  S.stageLyricResidentBuild.timer = 0;
  S.stageLyricResidentBuild.raf = 0;
  var bundle = finishLyricRowLayerGroupBuild(job.state);
  var data = job.mesh && job.mesh.userData && job.mesh.userData.lyric;
  if (!bundle || !data || !data.trackPersistent || win.stageLyrics.current !== job.mesh || data.trackKey !== job.trackKey) {
    if (bundle && bundle.group) win.disposeLyricMesh(bundle.group);
    return;
  }
  var added = mergeStageLyricResidentBundle(job.mesh, bundle);
  var demandIndex = data.trackPendingPayload && data.trackPendingPayload.trackIndex != null
    ? Number(data.trackPendingPayload.trackIndex)
    : Number(data.trackTargetLineIndex);
  if (!data.trackPendingPayload) trimStageLyricPersistentTrackRows(job.mesh, demandIndex);
  else if (job.interactive && job.textOnly && stageLyricProgressPreviewActive()) {
    // A long pointer drag can finish several now-stale text-only windows before
    // the newest demand is ready. Keep the committed window plus the newest
    // preview window, instead of retaining every row crossed by the pointer.
    trimStageLyricPersistentTrackRows(job.mesh, demandIndex, {
      interactive: true,
      preserveTargetIndex: data.trackTargetLineIndex
    });
  }
  // Keep extending the cheap text runway first.  Once it is complete,
  // ensureStageLyricPersistentTrackRows schedules effects only for the visible
  // window, so effect work can never split the continuous scrolling track.
  ensureStageLyricPersistentTrackRows(job.mesh, demandIndex, {
    reason: 'persistent-track-continue',
    urgent: !!data.trackPendingPayload,
    interactive: !!(job.interactive || stageLyricProgressPreviewActive())
  });
  if (typeof window !== 'undefined') {
    S.lyricResidentStats = {
      active: !!S.stageLyricResidentBuild.job,
      rootId: job.mesh.id,
      trackKey: data.trackKey,
      residentStart: data.trackResidentStart,
      residentEnd: data.trackResidentEnd,
      residentPrimaryCount: data.trackResidentPrimaryCount,
      residentRows: data.rowLayers.length,
      lastAddedRows: added,
      lastBuildMs: Math.max(0, stageLyricNowMs() - job.startedAt)
    };
  }
}

function runStageLyricResidentBuild(job) {
  S.stageLyricResidentBuild.timer = 0;
  S.stageLyricResidentBuild.raf = 0;
  if (!job || S.stageLyricResidentBuild.job !== job || job.token !== S.stageLyricResidentBuild.token) return;
  var data = job.mesh && job.mesh.userData && job.mesh.userData.lyric;
  if (!data || !data.trackPersistent || win.stageLyrics.current !== job.mesh || data.trackKey !== job.trackKey) {
    cancelStageLyricResidentBuild();
    return;
  }
  if (stageLyricShouldYieldToPendingInput() && !job.interactive && !job.textOnly) {
    scheduleStageLyricResidentBuildWork(job, 12);
    return;
  }
  var startedAt = stageLyricNowMs();
  var phaseLimit = job.textOnly ? 8 : (job.interactive ? 5 : 2);
  var phaseBudget = job.textOnly ? 2.8 : (job.interactive ? 3.4 : 4.2);
  var done = stepLyricRowLayerGroupBuild(job.state, phaseLimit, phaseBudget);
  var chunkMs = stageLyricNowMs() - startedAt;
  job.maxChunkMs = Math.max(job.maxChunkMs, chunkMs);
  if (done) {
    finishStageLyricResidentBuild(job);
    return;
  }
  scheduleStageLyricResidentBuildWork(job, chunkMs >= 4.2 ? 8 : 0);
}

function scheduleStageLyricResidentBuildWork(job, delay) {
  if (!job || S.stageLyricResidentBuild.job !== job) return;
  delay = Math.max(0, Number(delay) || 0);
  var queue = function () {
    S.stageLyricResidentBuild.timer = 0;
    if (!job || S.stageLyricResidentBuild.job !== job) return;
    if (typeof requestAnimationFrame === 'function' && typeof document !== 'undefined' && document.visibilityState === 'visible') {
      S.stageLyricResidentBuild.raf = requestAnimationFrame(function () {
        S.stageLyricResidentBuild.raf = 0;
        runStageLyricResidentBuild(job);
      });
    } else {
      S.stageLyricResidentBuild.timer = setTimeout(function () { runStageLyricResidentBuild(job); }, 12);
    }
  };
  if (delay > 0) S.stageLyricResidentBuild.timer = setTimeout(queue, delay);
  else queue();
}

function startStageLyricResidentBuild(mesh, targetIndex, start, end, options) {
  options = options || {};
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !data.trackPersistent) return false;
  cancelStageLyricResidentBuild();
  var payload = buildStageLyricResidentPayload(targetIndex, start, end, { textOnly: options.textOnly === true });
  if (!payload) return false;
  var maskLayout = data.persistentMaskLayout || { fontSize: 128, lineHeight: 138 };
  var state = beginLyricRowLayerGroupBuild(payload, maskLayout, Number(data.worldW) || 6.10, Number(data.worldH) || 1.2, win.stageLyrics.palette, win.lyricMotionProfile());
  // Resident chunks are extensions of one continuous track.  Reuse the
  // original track spacing instead of recalculating it from a compact raster.
  if (state && isFinite(Number(data.lineWorldStep))) state.lineStepWorld = Number(data.lineWorldStep);
  if (state && isFinite(Number(data.translationLineStepWorld))) state.translationLineStepWorld = Number(data.translationLineStepWorld);
  var job = {
    mesh: mesh,
    trackKey: data.trackKey,
    targetIndex: targetIndex,
    start: start,
    end: end,
    reason: options.reason || '',
    textOnly: options.textOnly === true,
    effectsOnly: options.effectsOnly === true,
    interactive: options.interactive === true,
    state: state,
    token: S.stageLyricResidentBuild.token,
    startedAt: stageLyricNowMs(),
    maxChunkMs: 0
  };
  S.stageLyricResidentBuild.job = job;
  if (typeof window !== 'undefined') {
    S.lyricResidentStats = {
      active: true,
      rootId: mesh.id,
      trackKey: data.trackKey,
      buildStart: start,
      buildEnd: end,
      reason: job.reason,
      residentPrimaryCount: data.trackResidentPrimaryCount,
      residentRows: data.rowLayers.length
    };
  }
  scheduleStageLyricResidentBuildWork(job, 0);
  return true;
}

function stageLyricPersistentResidentRowMap(data) {
  var map = {};
  if (!data || !Array.isArray(data.rowLayers)) return map;
  for (var i = 0; i < data.rowLayers.length; i++) {
    var row = data.rowLayers[i];
    var key = stageLyricResidentRowKey(row);
    if (key) map[key] = row;
  }
  return map;
}

function stageLyricPersistentLineRowsResident(data, lineIndex, rowMap) {
  lineIndex = Math.round(Number(lineIndex));
  if (!isFinite(lineIndex) || !win.lyricsLines || lineIndex < 0 || lineIndex >= win.lyricsLines.length) return true;
  var entry = stageLyricTrackBaseEntry(lineIndex);
  if (!entry) return true;
  rowMap = rowMap || stageLyricPersistentResidentRowMap(data);
  if (!rowMap[lineIndex + '|primary']) return false;
  if (
    win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode) !== 'off' &&
    makeStageLyricTranslationEntry(entry, false) &&
    !rowMap[lineIndex + '|translation']
  ) return false;
  return true;
}

function stageLyricPersistentLineEffectsResident(data, lineIndex, rowMap) {
  lineIndex = Math.round(Number(lineIndex));
  if (!isFinite(lineIndex) || !win.lyricsLines || lineIndex < 0 || lineIndex >= win.lyricsLines.length) return true;
  var entry = stageLyricTrackBaseEntry(lineIndex);
  if (!entry) return true;
  rowMap = rowMap || stageLyricPersistentResidentRowMap(data);
  var primary = rowMap[lineIndex + '|primary'];
  if (!primary || !primary.readability || !primary.glow) return false;
  if (win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode) !== 'off' && makeStageLyricTranslationEntry(entry, false)) {
    var translation = rowMap[lineIndex + '|translation'];
    if (!translation || !translation.readability || !translation.glow) return false;
  }
  return true;
}

function stageLyricPersistentTargetRowsReady(mesh, targetIndex, options) {
  options = options || {};
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !data.trackPersistent || !win.lyricsLines || !win.lyricsLines.length) return false;
  targetIndex = Math.max(0, Math.min(win.lyricsLines.length - 1, Math.round(Number(targetIndex) || 0)));
  var offsets = win.lyricDisplayOffsetsForMode(data.displayMode || (win.fx && win.fx.lyricDisplayMode));
  var required = {};
  for (var oi = 0; oi < offsets.length; oi++) {
    var lineIndex = targetIndex + Math.round(Number(offsets[oi]) || 0);
    if (lineIndex < 0 || lineIndex >= win.lyricsLines.length) continue;
    var entry = stageLyricTrackBaseEntry(lineIndex);
    if (!entry) continue;
    required[lineIndex + '|primary'] = true;
    if (win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode) !== 'off' && makeStageLyricTranslationEntry(entry, lineIndex === targetIndex)) {
      required[lineIndex + '|translation'] = true;
    }
  }
  var requiredKeys = Object.keys(required);
  if (!requiredKeys.length) return false;
  var rows = stageLyricPersistentResidentRowMap(data);
  for (var ki = 0; ki < requiredKeys.length; ki++) {
    var requiredRow = rows[requiredKeys[ki]];
    if (!requiredRow || !requiredRow.mesh || !requiredRow.renderLineUploaded) return false;
    if (options.effects === true) {
      if (!requiredRow.readability || !requiredRow.renderReadabilityUploaded) return false;
      if (!requiredRow.glow || !requiredRow.renderGlowUploaded) return false;
    }
  }
  return true;
}

function stageLyricPersistentTargetEffectsReady(mesh, targetIndex) {
  return stageLyricPersistentTargetRowsReady(mesh, targetIndex, { effects: true });
}

function stageLyricPersistentNextTextRunwayRange(data, targetIndex, rowMap) {
  if (!data || !win.lyricsLines || !win.lyricsLines.length) return null;
  var last = win.lyricsLines.length - 1;
  targetIndex = Math.max(0, Math.min(last, Math.round(Number(targetIndex) || 0)));
  rowMap = rowMap || stageLyricPersistentResidentRowMap(data);
  var nextIndex = -1;
  var previousIndex = -1;
  for (var next = targetIndex; next <= last; next++) {
    if (lyricLineDisplayTextAt(next) && !stageLyricPersistentLineRowsResident(data, next, rowMap)) {
      nextIndex = next;
      break;
    }
  }
  for (var previous = targetIndex - 1; previous >= 0; previous--) {
    if (lyricLineDisplayTextAt(previous) && !stageLyricPersistentLineRowsResident(data, previous, rowMap)) {
      previousIndex = previous;
      break;
    }
  }
  if (nextIndex < 0 && previousIndex < 0) {
    data.trackTextRunwayComplete = true;
    data.trackTextRunwayReadyAt = stageLyricNowMs();
    return null;
  }
  data.trackTextRunwayComplete = false;
  var preferPrevious = data.trackTextRunwayDirection === 'previous';
  var usePrevious = previousIndex >= 0 && (nextIndex < 0 || preferPrevious);
  data.trackTextRunwayDirection = usePrevious ? 'next' : 'previous';
  var chunkSize = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode) === 'off' ? 36 : 24;
  if (usePrevious) {
    return {
      start: Math.max(0, previousIndex - chunkSize + 1),
      end: previousIndex
    };
  }
  return {
    start: nextIndex,
    end: Math.min(last, nextIndex + chunkSize - 1)
  };
}

function commitStageLyricPersistentPendingTarget(mesh) {
  var data = mesh && mesh.userData && mesh.userData.lyric;
  var payload = data && data.trackPendingPayload;
  if (!payload || payload.trackIndex == null || !stageLyricPersistentTargetRowsReady(mesh, payload.trackIndex)) return false;
  return win.setLyricTrackTarget(mesh, payload);
}

function ensureStageLyricPersistentTrackRows(mesh, targetIndex, options) {
  options = options || {};
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !data.trackPersistent || !win.lyricsLines || !win.lyricsLines.length || win.stageLyrics.current !== mesh) return false;
  var last = win.lyricsLines.length - 1;
  targetIndex = Math.max(0, Math.min(last, Math.round(Number(targetIndex) || 0)));
  var residentRowMap = stageLyricPersistentResidentRowMap(data);
  var offsets = win.lyricDisplayOffsetsForMode(data.displayMode || (win.fx && win.fx.lyricDisplayMode));
  var minOffset = 0;
  var maxOffset = 0;
  for (var oi = 0; oi < offsets.length; oi++) {
    minOffset = Math.min(minOffset, Math.round(Number(offsets[oi]) || 0));
    maxOffset = Math.max(maxOffset, Math.round(Number(offsets[oi]) || 0));
  }
  var interactivePreview = !!(options.interactive || stageLyricProgressPreviewActive());
  // Normal playback keeps a long, text-only runway similar to the private
  // build's continuous track, without paying its 200+ row startup cost.
  var desiredStart = Math.max(0, targetIndex + minOffset - (interactivePreview ? 4 : 6));
  var desiredEnd = Math.min(last, targetIndex + maxOffset + (interactivePreview ? 10 : 24));
  var visibleStart = Math.max(0, targetIndex + minOffset);
  var visibleEnd = Math.min(last, targetIndex + maxOffset);
  var targetMissing = !stageLyricPersistentLineRowsResident(data, targetIndex, residentRowMap);
  var firstVisibleMissing = -1;
  for (var visibleIndex = visibleStart; visibleIndex <= visibleEnd; visibleIndex++) {
    if (lyricLineDisplayTextAt(visibleIndex) && !stageLyricPersistentLineRowsResident(data, visibleIndex, residentRowMap)) { firstVisibleMissing = visibleIndex; break; }
  }
  var firstMissing = firstVisibleMissing;
  if (firstMissing < 0) {
    for (var i = desiredStart; i <= desiredEnd; i++) {
      if (lyricLineDisplayTextAt(i) && !stageLyricPersistentLineRowsResident(data, i, residentRowMap)) { firstMissing = i; break; }
    }
  }
  if (firstMissing < 0) {
    var firstEffectsMissing = -1;
    for (var effectIndex = visibleStart; effectIndex <= visibleEnd; effectIndex++) {
      if (lyricLineDisplayTextAt(effectIndex) && !stageLyricPersistentLineEffectsResident(data, effectIndex, residentRowMap)) {
        firstEffectsMissing = effectIndex;
        break;
      }
    }
    cancelStageLyricResidentDemand();
    if (firstEffectsMissing >= 0) {
      var effectJob = S.stageLyricResidentBuild.job;
      if (effectJob && effectJob.mesh === mesh) {
        if (!effectJob.textOnly && effectJob.start <= visibleStart && effectJob.end >= visibleEnd) return true;
        cancelStageLyricResidentBuild();
      }
      return startStageLyricResidentBuild(mesh, targetIndex, visibleStart, visibleEnd, {
        reason: options.reason || 'persistent-track-visible-effects',
        effectsOnly: true,
        interactive: interactivePreview
      });
    }
    // Once the visible window is complete, keep extending the cheap text-only
    // track in the background until the whole song is resident.  This restores
    // the private build's one-piece scroll without paying for off-screen glow
    // and readability layers.
    if (!interactivePreview && !data.trackPendingPayload) {
      var activeRunwayJob = S.stageLyricResidentBuild.job;
      if (activeRunwayJob && activeRunwayJob.mesh === mesh) return true;
      var runwayRange = stageLyricPersistentNextTextRunwayRange(data, targetIndex, residentRowMap);
      if (runwayRange) {
        return startStageLyricResidentBuild(mesh, targetIndex, runwayRange.start, runwayRange.end, {
          reason: options.reason || 'persistent-track-full-text-runway',
          textOnly: true,
          interactive: false
        });
      }
    }
    trimStageLyricPersistentTrackRows(mesh, targetIndex);
    return true;
  }
  if (options.urgent && !options.coalesced && stageLyricProgressPreviewActive()) {
    return scheduleStageLyricResidentDemand(mesh, targetIndex, options);
  }
  cancelStageLyricResidentDemand();
  var buildStart = firstVisibleMissing >= 0 ? visibleStart : firstMissing;
  var buildEnd = firstVisibleMissing >= 0 ? visibleEnd : buildStart;
  var usable = 0;
  for (var initialIndex = buildStart; initialIndex <= buildEnd; initialIndex++) {
    if (lyricLineDisplayTextAt(initialIndex) && !stageLyricPersistentLineRowsResident(data, initialIndex, residentRowMap)) usable += 1;
  }
  var chunkLimit = interactivePreview ? Math.max(8, offsets.length) : Math.max(28, offsets.length);
  if (!interactivePreview || firstVisibleMissing < 0) {
    while (buildEnd < desiredEnd && usable < chunkLimit) {
      buildEnd += 1;
      if (lyricLineDisplayTextAt(buildEnd) && !stageLyricPersistentLineRowsResident(data, buildEnd, residentRowMap)) usable += 1;
    }
  }
  buildEnd = Math.max(buildStart, Math.min(last, buildEnd));
  var activeJob = S.stageLyricResidentBuild.job;
  if (activeJob && activeJob.mesh === mesh) {
    var activeCoversVisibleWindow = activeJob.start <= visibleStart && activeJob.end >= visibleEnd;
    if (firstVisibleMissing >= 0 && activeCoversVisibleWindow && (!interactivePreview || activeJob.textOnly)) return true;
    if (firstVisibleMissing < 0 && !targetMissing) return true;
    cancelStageLyricResidentBuild();
  }
  return startStageLyricResidentBuild(mesh, targetIndex, buildStart, buildEnd, {
    reason: options.reason || (targetMissing ? 'persistent-track-demand' : 'persistent-track-ahead'),
    textOnly: true,
    interactive: interactivePreview
  });
}

function trimStageLyricPersistentTrackRows(mesh, targetIndex, options) {
  options = options || {};
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !data.trackPersistent || !Array.isArray(data.rowLayers) || !data.rowLayers.length || !win.lyricsLines || !win.lyricsLines.length) return false;
  targetIndex = Math.max(0, Math.min((win.lyricsLines && win.lyricsLines.length ? win.lyricsLines.length - 1 : 0), Math.round(Number(targetIndex) || 0)));
  var offsets = win.lyricDisplayOffsetsForMode(data.displayMode || (win.fx && win.fx.lyricDisplayMode));
  var minOffset = 0;
  var maxOffset = 0;
  for (var oi = 0; oi < offsets.length; oi++) {
    minOffset = Math.min(minOffset, Math.round(Number(offsets[oi]) || 0));
    maxOffset = Math.max(maxOffset, Math.round(Number(offsets[oi]) || 0));
  }
  var interactive = options.interactive === true;
  var keepStart = Math.max(0, targetIndex + minOffset - (interactive ? 3 : 6));
  var keepEnd = Math.min(win.lyricsLines.length - 1, targetIndex + maxOffset + (interactive ? 5 : 24));
  var preserveTargetIndex = Number(options.preserveTargetIndex);
  var preserveStart = Infinity;
  var preserveEnd = -Infinity;
  if (interactive && isFinite(preserveTargetIndex)) {
    preserveTargetIndex = Math.max(0, Math.min(win.lyricsLines.length - 1, Math.round(preserveTargetIndex)));
    preserveStart = Math.max(0, preserveTargetIndex + minOffset - 2);
    preserveEnd = Math.min(win.lyricsLines.length - 1, preserveTargetIndex + maxOffset + 2);
  }
  var releasedEffects = 0;
  for (var i = 0; i < data.rowLayers.length; i++) {
    var row = data.rowLayers[i];
    var lineIndex = row && row.isTranslation
      ? (row.parentIndex != null ? Number(row.parentIndex) : Number(row.lineIndex))
      : Number(row && row.lineIndex);
    var roundedLineIndex = isFinite(lineIndex) ? Math.round(lineIndex) : null;
    var keepForTarget = roundedLineIndex != null && roundedLineIndex >= keepStart && roundedLineIndex <= keepEnd;
    var keepForCommittedWindow = roundedLineIndex != null && roundedLineIndex >= preserveStart && roundedLineIndex <= preserveEnd;
    var keepEffects = roundedLineIndex == null || keepForTarget || keepForCommittedWindow ||
      roundedLineIndex === targetIndex || roundedLineIndex === preserveTargetIndex;
    if (keepEffects) continue;
    // Text rows are the continuous whole-song runway.  Only their expensive
    // off-screen effect layers are evicted; deleting the text row itself would
    // reintroduce the load/merge break the user sees while seeking.
    if (row.readability) {
      win.disposeLyricMesh(row.readability);
      row.readability = null;
      row.readabilityMat = null;
      row.renderReadabilityUploaded = false;
      releasedEffects += 1;
    }
    if (row.glow) {
      win.disposeLyricMesh(row.glow);
      row.glow = null;
      row.glowMat = null;
      row.renderGlowUploaded = false;
      releasedEffects += 1;
    }
  }
  updateStageLyricPersistentResidentBounds(data);
  return releasedEffects > 0;
}

function initializeStageLyricPersistentTrack(mesh, payload) {
  var data = mesh && mesh.userData && mesh.userData.lyric;
  var mode = win.normalizeLyricDisplayMode(payload && payload.mode || data && data.displayMode || (win.fx && win.fx.lyricDisplayMode));
  if (!data || !data.usesTrack || mode === 'single' || !win.lyricsLines || !win.lyricsLines.length) return false;
  if (!data.trackPersistent) {
    data.trackPersistent = true;
    data.trackLightweight = false;
    data.trackStart = 0;
    data.trackEnd = win.lyricsLines.length - 1;
    data.trackScrollWindowKey = data.trackKey || (payload && payload.trackKey) || '';
    if (!isFinite(Number(data.trackScrollOffset))) {
      data.trackScrollOffset = isFinite(Number(data.trackTargetVirtualIndex))
        ? Number(data.trackTargetVirtualIndex)
        : win.lyricPrimaryVirtualIndex(Number(data.trackTargetLineIndex) || 0);
    }
    data.trackScrollPrimed = true;
    data.trackTextRunwayComplete = false;
    data.trackTextRunwayReadyAt = 0;
    data.trackTextRunwayDirection = 'next';
    var layoutMask = data.activeMask || data.mask || {};
    var stableLayout = typeof win.stableStageLyricRowMaskLayout === 'function'
      ? win.stableStageLyricRowMaskLayout()
      : { fontSize: 128, lineHeight: 138 };
    data.persistentMaskLayout = {
      fontSize: Number(layoutMask.logicalFontSize) || Number(stableLayout.fontSize) || 128,
      lineHeight: Number(layoutMask.logicalLineHeight) || Number(stableLayout.lineHeight) || (Number(stableLayout.fontSize) || 128) * 1.08
    };
    data.activeMask = null;
    if (mesh.userData.payload) {
      mesh.userData.payload.trackStart = 0;
      mesh.userData.payload.trackEnd = win.lyricsLines.length - 1;
      mesh.userData.payload.trackLightweight = false;
    }
    updateStageLyricPersistentResidentBounds(data);
  }
  clearStageLyricFullTrackWarmup();
  ensureStageLyricPersistentTrackRows(mesh, payload && payload.trackIndex != null ? payload.trackIndex : data.trackTargetLineIndex, { reason: 'persistent-track-bootstrap' });
  return true;
}

function stageLyricCurrentUsesLightweightTrack() {
  var data = win.stageLyrics && win.stageLyrics.current && win.stageLyrics.current.userData && win.stageLyrics.current.userData.lyric;
  return !!(data && data.trackLightweight);
}

function stageLyricTrackRevealReady(mesh) {
  var data = mesh && mesh.userData && mesh.userData.lyric;
  if (!data || !data.usesTrack) return true;
  if (data.renderInitialTextReady !== true) return false;
  var readyAt = Number(data.renderInitialTextReadyAt) || 0;
  return !readyAt || stageLyricNowMs() - readyAt >= 48;
}

function stageLyricShouldHoldOutgoingForReveal(current, incoming) {
  var currentData = current && current.userData && current.userData.lyric;
  var incomingData = incoming && incoming.userData && incoming.userData.lyric;
  return !!(
    currentData && incomingData && currentData.usesTrack && incomingData.usesTrack &&
    currentData.trackKey && currentData.trackKey === incomingData.trackKey &&
    incomingData.renderInitialTextReady !== true
  );
}

function releaseStageLyricRevealHoldsForSuccessor(successor) {
  if (!successor || !win.stageLyrics || !win.stageLyrics.outgoing) return;
  for (var i = 0; i < win.stageLyrics.outgoing.length; i++) {
    var outgoing = win.stageLyrics.outgoing[i];
    if (!outgoing || !outgoing.userData || outgoing.userData.lyricRevealSuccessor !== successor) continue;
    outgoing.userData.lyricRevealSuccessor = null;
    outgoing.userData.age = 0;
  }
}

function stageLyricLightweightPrewarmAwaitingTakeover() {
  if (!S.stageLyricPrewarm) return false;
  if (S.stageLyricPrewarm.build && S.stageLyricPrewarm.build.lightweight) return true;
  if (
    S.stageLyricPrewarm.lightweight &&
    (S.stageLyricPrewarm.timer || S.stageLyricPrewarm.workTimer || S.stageLyricPrewarm.workRaf)
  ) return true;
  var prepared = stageLyricPrewarmPayload();
  return !!(
    S.stageLyricPrewarm.mesh && prepared && prepared.trackLightweight &&
    (!win.stageLyrics || Number(win.stageLyrics.currentIdx) < 0)
  );
}

function stageLyricCurrentCanResumeWithoutWarmup() {
  if (!win.stageLyrics || !win.stageLyrics.current || !win.stageLyrics.currentPayload || win.stageLyrics.currentIdx < 0) return false;
  return !stageLyricCurrentUsesLightweightTrack();
}

function upgradeCurrentStageLyricFromPreparedTrack(reason) {
  if (!win.stageLyrics || !win.stageLyrics.current || win.stageLyrics.currentIdx < 0 || !stageLyricMultiLineWarmupLoad()) return false;
  if (stageLyricPayloadIsSingleLine(win.stageLyrics.currentPayload)) return false;
  var data = win.stageLyrics.current.userData && win.stageLyrics.current.userData.lyric;
  if (!data || !data.trackLightweight) return false;
  var idx = Number(win.stageLyrics.currentIdx);
  if (!isFinite(idx)) return false;
  var payload = stageLyricPreparedFullPayloadForIndex(idx);
  if (!payload) {
    if ((Number(S.stageLyricResumeUpgradeDeferUntil) || 0) > stageLyricNowMs()) return false;
    requestStageLyricLightweightUpgrade(reason || 'lightweight-upgrade', 132);
    return false;
  }
  var progress = win.stageLyrics.current.userData ? (win.stageLyrics.current.userData.lastLyricProgress || 0) : 0;
  win.stageLyrics.transitionLineStep = 0;
  if (!showStageLine(payload, false)) return false;
  win.stageLyrics.currentPayload = payload;
  win.stageLyrics.currentDisplayKey = payload.key;
  win.updateLyricMeshProgress(win.stageLyrics.current, progress);
  if (win.stageLyrics.current && win.stageLyrics.current.userData) {
    win.stageLyrics.current.userData.age = Math.max(Number(win.stageLyrics.current.userData.age) || 0, 0.36);
  }
  return true;
}

function stageLyricProgressPreviewActive() {
  return typeof win.isProgressDragPreviewActive === 'function' && win.isProgressDragPreviewActive();
}

function stageLyricPlaybackSeconds() {
  var preview = typeof win.getProgressDragPreviewSeconds === 'function' ? win.getProgressDragPreviewSeconds() : null;
  if (preview != null && isFinite(Number(preview))) return Math.max(0, Number(preview));
  var restoreSeconds = stageLyricRestoreWarmupSeconds();
  if (restoreSeconds != null) return restoreSeconds;
  if (typeof win.getPlaybackCurrentSeconds === 'function') return Math.max(0, Number(win.getPlaybackCurrentSeconds()) || 0);
  return win.audio && isFinite(Number(win.audio.currentTime)) ? Math.max(0, Number(win.audio.currentTime)) : 0;
}

function stageLyricProgressSeekVisualReady(seconds) {
  if (!win.lyricsLines || !win.lyricsLines.length || !win.stageLyrics || !win.stageLyrics.current) return false;
  var t = Math.max(0, Number(seconds) || 0);
  var lyricT = typeof win.getAdjustedLyricPlaybackTime === 'function' ? win.getAdjustedLyricPlaybackTime(t) : t;
  var targetIndex = findStageLyricIndexAtTime(lyricT);
  if (targetIndex < 0) return win.stageLyrics.currentIdx === -2;
  if (Number(win.stageLyrics.currentIdx) !== Number(targetIndex)) return false;
  var data = win.stageLyrics.current.userData && win.stageLyrics.current.userData.lyric;
  if (!data || !data.trackPersistent) return true;
  if (Number(data.trackTargetLineIndex) !== Number(targetIndex)) return false;
  if (data.trackPendingPayload) return false;
  return stageLyricPersistentTargetRowsReady(win.stageLyrics.current, targetIndex);
}

function chooseStageLyricPrewarmIndex() {
  if (!win.lyricsLines || !win.lyricsLines.length) return -1;
  if (
    (Number(S.stageLyricTrackSwitchBootstrapUntil) || 0) > stageLyricNowMs() &&
    (!win.stageLyrics || win.stageLyrics.currentIdx < 0)
  ) {
    return 0;
  }
  var idx = -1;
  try {
    var t = stageLyricPlaybackSeconds();
    var lyricT = typeof win.getAdjustedLyricPlaybackTime === 'function' ? win.getAdjustedLyricPlaybackTime(t) : t;
    idx = findStageLyricIndexAtTime(lyricT);
  } catch (e) {
    idx = -1;
  }
  if (idx < 0) idx = 0;
  return Math.max(0, Math.min(win.lyricsLines.length - 1, idx));
}

function stageLyricSingleLineBootstrapIndex() {
  if (!win.lyricsLines || !win.lyricsLines.length) return -1;
  if (win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode) !== 'single') return -1;
  if (win.stageLyrics && win.stageLyrics.currentIdx >= 0) return Math.max(0, Math.min(win.lyricsLines.length - 1, win.stageLyrics.currentIdx));
  return chooseStageLyricPrewarmIndex();
}

function stageLyricShouldBuildCooperatively(payload) {
  return !!(
    payload && win.normalizeLyricDisplayMode(payload.mode) !== 'single' &&
    Array.isArray(payload.trackEntries) && payload.trackEntries.length > 2 &&
    typeof win.beginCooperativeLyricMeshBuild === 'function' &&
    typeof win.stepCooperativeLyricMeshBuild === 'function' &&
    typeof win.finishCooperativeLyricMeshBuild === 'function'
  );
}

function updateStageLyricBuildStats(job, active, chunkMs) {
  if (typeof window === 'undefined') return;
  var stats = S.lyricBuildStats || {};
  var buildState = job && job.state;
  var rowState = job && job.state && job.state.rowState;
  var phase = job && job.lastPhase || buildState && buildState.lastPhase || '';
  stats.active = !!active;
  stats.reason = job && job.reason || stats.reason || '';
  stats.lightweight = !!(job && job.lightweight);
  stats.totalRows = buildState ? Number(buildState.totalRows) || 0 : Number(stats.totalRows) || 0;
  stats.builtRows = rowState ? Number(rowState.cursor) || 0 : (active ? Number(stats.builtRows) || 0 : Number(stats.totalRows) || 0);
  stats.totalPhases = buildState ? Number(buildState.totalPhases) || 0 : Number(stats.totalPhases) || 0;
  stats.builtPhases = buildState ? Number(buildState.completedPhases) || 0 : Number(stats.builtPhases) || 0;
  stats.lastPhase = phase || stats.lastPhase || '';
  stats.lastChunkMs = Number(chunkMs) || 0;
  stats.maxChunkMs = Math.max(Number(stats.maxChunkMs) || 0, Number(chunkMs) || 0);
  stats.phaseMaxMs = stats.phaseMaxMs || {};
  if (phase) stats.phaseMaxMs[phase] = Math.max(Number(stats.phaseMaxMs[phase]) || 0, Number(chunkMs) || 0);
  if (job && job.startedAt) stats.elapsedMs = Math.max(0, stageLyricNowMs() - job.startedAt);
  if (!active && job && job.startedAt) stats.lastBuildMs = Math.max(0, stageLyricNowMs() - job.startedAt);
  S.lyricBuildStats = stats;
}

function finishStageLyricCooperativePrewarm(job) {
  if (!job || S.stageLyricPrewarm.build !== job) return;
  var startedAt = stageLyricNowMs();
  var mesh = null;
  try {
    mesh = win.finishCooperativeLyricMeshBuild(job.state);
  } catch (e) {
    cancelStageLyricPrewarmBuildOnly();
    return;
  }
  S.stageLyricPrewarm.build = null;
  S.stageLyricPrewarm.workTimer = 0;
  S.stageLyricPrewarm.workRaf = 0;
  job.lastPhase = 'mesh-finalize';
  if (
    !mesh || job.token !== S.stageLyricPrewarm.token || !win.fx || !win.fx.particleLyrics ||
    !win.lyricsLines || !win.lyricsLines.length || stageLyricPrewarmBuildGuardKey() !== job.guardKey
  ) {
    if (mesh) win.disposeLyricMesh(mesh);
    updateStageLyricBuildStats(job, false, stageLyricNowMs() - startedAt);
    return;
  }
  if (typeof win.applyLyricPaletteToMesh === 'function') win.applyLyricPaletteToMesh(mesh);
  var finalKey = stageLyricPreparedKey(job.payload);
  if (!finalKey) {
    win.disposeLyricMesh(mesh);
    updateStageLyricBuildStats(job, false, stageLyricNowMs() - startedAt);
    return;
  }
  if (S.stageLyricPrewarm.mesh && S.stageLyricPrewarm.mesh !== mesh) win.disposeLyricMesh(S.stageLyricPrewarm.mesh);
  win.primeLyricMeshOpacity(mesh, 0);
  mesh.visible = false;
  S.stageLyricPrewarm.mesh = mesh;
  S.stageLyricPrewarm.key = finalKey;
  S.stageLyricPrewarm.lightweight = job.lightweight;
  clearStageLyricWarmup();
  if (!job.lightweight && stageLyricCurrentUsesPersistentTrack()) {
    disposeStageLyricPrewarmMesh();
    ensureStageLyricPersistentTrackRows(win.stageLyrics.current, win.stageLyrics.currentIdx, { reason: 'discard-full-track-takeover' });
  } else if (!job.lightweight && stageLyricCurrentUsesLightweightTrack()) {
    upgradeCurrentStageLyricFromPreparedTrack(job.reason || 'full-prewarm-ready');
  }
  updateStageLyricBuildStats(job, false, stageLyricNowMs() - startedAt);
}

function stageLyricShouldYieldToPendingInput() {
  try {
    return !!(
      typeof navigator !== 'undefined' && navigator.scheduling && typeof navigator.scheduling.isInputPending === 'function' &&
      navigator.scheduling.isInputPending({ includeContinuous: true })
    );
  } catch (e) {
    return false;
  }
}

function stageLyricCooperativeNextDelay(job, chunkMs) {
  chunkMs = Math.max(0, Number(chunkMs) || 0);
  if (chunkMs >= 8) return 24;
  if (chunkMs >= 5) return 14;
  if (chunkMs >= 3.5) return 8;
  return job && job.lightweight ? 0 : 6;
}

function scheduleStageLyricCooperativeWork(job, delay) {
  if (!job || S.stageLyricPrewarm.build !== job) return;
  delay = Math.max(0, Number(delay) || 0);
  function runAfterPaint() {
    S.stageLyricPrewarm.workTimer = 0;
    if (!job || S.stageLyricPrewarm.build !== job) return;
    var canFrameAlign = typeof document !== 'undefined' && document.visibilityState === 'visible' && typeof requestAnimationFrame === 'function';
    if (!canFrameAlign) {
      S.stageLyricPrewarm.workTimer = setTimeout(function () {
        S.stageLyricPrewarm.workTimer = 0;
        runStageLyricCooperativePrewarm(job);
      }, 12);
      return;
    }
    S.stageLyricPrewarm.workRaf = requestAnimationFrame(function () {
      S.stageLyricPrewarm.workRaf = 0;
      if (!job || S.stageLyricPrewarm.build !== job) return;
      S.stageLyricPrewarm.workTimer = setTimeout(function () {
        S.stageLyricPrewarm.workTimer = 0;
        runStageLyricCooperativePrewarm(job);
      }, 0);
    });
  }
  if (delay > 0) S.stageLyricPrewarm.workTimer = setTimeout(runAfterPaint, delay);
  else runAfterPaint();
}

function runStageLyricCooperativePrewarm(job) {
  S.stageLyricPrewarm.workTimer = 0;
  if (!job || S.stageLyricPrewarm.build !== job) return;
  if (
    job.token !== S.stageLyricPrewarm.token || !win.fx || !win.fx.particleLyrics ||
    !win.lyricsLines || !win.lyricsLines.length || stageLyricPrewarmBuildGuardKey() !== job.guardKey
  ) {
    cancelStageLyricPrewarmBuildOnly();
    return;
  }
  if (stageLyricShouldYieldToPendingInput()) {
    scheduleStageLyricCooperativeWork(job, 16);
    return;
  }
  if (job.readyToFinish) {
    finishStageLyricCooperativePrewarm(job);
    return;
  }
  var startedAt = stageLyricNowMs();
  var done = false;
  try {
    done = win.stepCooperativeLyricMeshBuild(job.state, 1, 4.2);
  } catch (e) {
    cancelStageLyricPrewarmBuildOnly();
    return;
  }
  var chunkMs = stageLyricNowMs() - startedAt;
  job.lastPhase = job.state && job.state.lastPhase || '';
  updateStageLyricBuildStats(job, true, chunkMs);
  if (done) {
    job.readyToFinish = true;
    scheduleStageLyricCooperativeWork(job, stageLyricCooperativeNextDelay(job, chunkMs));
    return;
  }
  scheduleStageLyricCooperativeWork(job, stageLyricCooperativeNextDelay(job, chunkMs));
}

function startStageLyricCooperativePrewarm(payload, key, token, lightweight, reason) {
  cancelStageLyricPrewarmBuildOnly();
  var state = win.beginCooperativeLyricMeshBuild(payload);
  var job = {
    state: state,
    payload: payload,
    key: key,
    guardKey: stageLyricPrewarmBuildGuardKey(),
    token: token,
    lightweight: !!lightweight,
    reason: reason || '',
    startedAt: stageLyricNowMs(),
    lastPhase: 'queued',
    readyToFinish: false
  };
  S.stageLyricPrewarm.build = job;
  if (typeof window !== 'undefined') {
    S.lyricBuildStats = {
      active: true,
      reason: job.reason,
      lightweight: job.lightweight,
      totalRows: Number(state.totalRows) || 0,
      builtRows: 0,
      totalPhases: Number(state.totalPhases) || 0,
      builtPhases: 0,
      lastPhase: 'queued',
      lastChunkMs: 0,
      maxChunkMs: 0,
      phaseMaxMs: {},
      elapsedMs: 0,
      lastBuildMs: 0
    };
  }
  scheduleStageLyricCooperativeWork(job, 0);
}

function scheduleStageLyricPrewarmForIndex(targetIndex, reason, delay) {
  var hasTarget = targetIndex != null && isFinite(Number(targetIndex));
  var prewarmIndex = hasTarget ? Math.round(Number(targetIndex)) : null;
  if (hasTarget && win.lyricsLines && win.lyricsLines.length) prewarmIndex = Math.max(0, Math.min(win.lyricsLines.length - 1, prewarmIndex));
  var lightweight = stageLyricLightPrewarmReason(reason);
  var wait = delay == null ? 90 : Number(delay);
  if (!isFinite(wait)) wait = 90;
  wait = Math.max(0, wait);
  if (lightweight && S.stageLyricPrewarm.mesh) {
    var guardIndex = prewarmIndex != null ? prewarmIndex : chooseStageLyricPrewarmIndex();
    if (stageLyricPrewarmFullCanServeIndex(guardIndex)) {
      upgradeCurrentStageLyricFromPreparedTrack(reason || 'full-prewarm-before-light');
      return;
    }
  }
  if (!lightweight && stageLyricLightweightPrewarmAwaitingTakeover()) {
    queueStageLyricFullTrackWarmupRetry(reason || 'track-ready', Math.max(96, wait));
    return;
  }
  var dueAt = stageLyricNowMs() + wait;
  if (S.stageLyricPrewarm.timer && S.stageLyricPrewarm.targetIndex === prewarmIndex && S.stageLyricPrewarm.lightweight === lightweight) {
    var existingDueAt = Number(S.stageLyricPrewarm.dueAt) || 0;
    if (!existingDueAt || dueAt >= existingDueAt - 8) return;
  }
  if (S.stageLyricPrewarm.build && S.stageLyricPrewarm.targetIndex === prewarmIndex && S.stageLyricPrewarm.lightweight === lightweight) return;
  if (S.stageLyricPrewarm.timer) clearTimeout(S.stageLyricPrewarm.timer);
  S.stageLyricPrewarm.timer = 0;
  cancelStageLyricPrewarmBuildOnly();
  S.stageLyricPrewarm.token += 1;
  S.stageLyricPrewarm.targetIndex = prewarmIndex;
  S.stageLyricPrewarm.lightweight = lightweight;
  S.stageLyricPrewarm.dueAt = dueAt;
  var token = S.stageLyricPrewarm.token;
  if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) {
    disposeStageLyricPrewarmMesh();
    return;
  }
  S.stageLyricPrewarm.timer = setTimeout(function () {
    S.stageLyricPrewarm.timer = 0;
    S.stageLyricPrewarm.dueAt = 0;
    if (token !== S.stageLyricPrewarm.token) return;
    if (!win.fx || !win.fx.particleLyrics || !win.lyricsLines || !win.lyricsLines.length) return;
    var idx = prewarmIndex != null ? prewarmIndex : chooseStageLyricPrewarmIndex();
    if (idx < 0) return;
    if (lightweight && S.stageLyricPrewarm.mesh && stageLyricPrewarmFullCanServeIndex(idx)) {
      upgradeCurrentStageLyricFromPreparedTrack(reason || 'full-prewarm-before-light');
      return;
    }
    var payload = buildStageLyricDisplayPayload(idx, { lightweightTrack: lightweight });
    var key = stageLyricPreparedKey(payload);
    if (!key || stageLyricCurrentMeshAlreadyPreparedForPayload(payload)) {
      if (S.stageLyricPrewarm.mesh) disposeStageLyricPrewarmMesh();
      return;
    }
    if (S.stageLyricPrewarm.mesh && S.stageLyricPrewarm.key !== key) {
      win.disposeLyricMesh(S.stageLyricPrewarm.mesh);
      S.stageLyricPrewarm.mesh = null;
      S.stageLyricPrewarm.key = '';
    }
    if (S.stageLyricPrewarm.mesh && S.stageLyricPrewarm.key === key) return;
    try {
      if (stageLyricShouldBuildCooperatively(payload)) {
        startStageLyricCooperativePrewarm(payload, key, token, lightweight, reason);
        return;
      }
      var mesh = win.buildLyricMesh(payload);
      win.primeLyricMeshOpacity(mesh, 0);
      mesh.visible = false;
      S.stageLyricPrewarm.mesh = mesh;
      S.stageLyricPrewarm.key = key;
      S.stageLyricPrewarm.lightweight = lightweight;
      clearStageLyricWarmup();
      if (!lightweight && stageLyricCurrentUsesPersistentTrack()) {
        disposeStageLyricPrewarmMesh();
        ensureStageLyricPersistentTrackRows(win.stageLyrics.current, win.stageLyrics.currentIdx, { reason: 'discard-full-track-takeover' });
      } else if (!lightweight && stageLyricCurrentUsesLightweightTrack()) {
        upgradeCurrentStageLyricFromPreparedTrack(reason || 'full-prewarm-ready');
      }
    } catch (e) {
      disposeStageLyricPrewarmMesh();
    }
  }, wait);
}

function scheduleStageLyricPrewarm(reason, delay) {
  var singleLineIndex = stageLyricSingleLineBootstrapIndex();
  scheduleStageLyricPrewarmForIndex(singleLineIndex >= 0 ? singleLineIndex : null, reason, delay);
}

function stageLyricMultiLineWarmupLoad() {
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  return mode !== 'single';
}

function stageLyricFullTrackWarmupDelay(delay, reason) {
  var base = Math.max(64, Number(delay) || 180);
  if (!stageLyricMultiLineWarmupLoad()) return base;
  var reasonText = String(reason || '');
  if (/lyrics-ready-preload/i.test(reasonText)) return Math.max(base, 24);
  if (/lightweight-upgrade|track-ready-fast|playback-resume|playback-started|startup-restore/i.test(reasonText)) return Math.max(base, 420);
  if (/track-demand/i.test(reasonText)) return Math.max(base, 260);
  var total = win.lyricsLines && win.lyricsLines.length ? win.lyricsLines.length : 0;
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  var lineCount = win.lyricDisplayLineCountForMode(mode);
  var translationMode = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode);
  var extra = Math.min(1200, total * (translationMode === 'off' ? 3.0 : 4.8));
  return Math.max(base, 760 + extra + lineCount * 38 + (translationMode === 'multi' ? 260 : 0));
}

function queueStageLyricFullTrackWarmupRetry(reason, delay) {
  var retryDelay = win.clampRange(Number(delay) || 140, 96, 420);
  var targetAt = stageLyricNowMs() + retryDelay;
  if (
    S.stageLyricFullTrackWarmupTimer && S.stageLyricFullTrackWarmupTargetAt &&
    targetAt >= S.stageLyricFullTrackWarmupTargetAt - 8
  ) return true;
  if (S.stageLyricFullTrackWarmupTimer) clearTimeout(S.stageLyricFullTrackWarmupTimer);
  S.stageLyricFullTrackWarmupTargetAt = targetAt;
  S.stageLyricFullTrackWarmupTimer = setTimeout(function () {
    S.stageLyricFullTrackWarmupTimer = 0;
    S.stageLyricFullTrackWarmupTargetAt = 0;
    runStageLyricFullTrackWarmup(reason || 'track-ready');
  }, retryDelay);
  return true;
}

function runStageLyricFullTrackWarmup(reason) {
  if (stageLyricCurrentUsesPersistentTrack()) {
    ensureStageLyricPersistentTrackRows(win.stageLyrics.current, win.stageLyrics.currentIdx, { reason: reason || 'persistent-track-warmup' });
    return true;
  }
  if (stageLyricLightweightPrewarmAwaitingTakeover()) {
    queueStageLyricFullTrackWarmupRetry(reason || 'track-ready', 140);
    return false;
  }
  var run = function () {
    if (stageLyricLightweightPrewarmAwaitingTakeover()) {
      queueStageLyricFullTrackWarmupRetry(reason || 'track-ready', 140);
      return;
    }
    scheduleStageLyricPrewarm(reason || 'track-ready', stageLyricMultiLineWarmupLoad() ? 96 : 24);
  };
  if (stageLyricMultiLineWarmupLoad() && window.requestIdleCallback) {
    S.stageLyricFullTrackWarmupIdle = window.requestIdleCallback(function () {
      S.stageLyricFullTrackWarmupIdle = 0;
      run();
    }, { timeout: 1500 });
  } else run();
  return true;
}

function scheduleStageLyricFullTrackWarmup(reason, delay) {
  if (stageLyricCurrentUsesPersistentTrack()) {
    ensureStageLyricPersistentTrackRows(win.stageLyrics.current, win.stageLyrics.currentIdx, { reason: reason || 'persistent-track-warmup' });
    return true;
  }
  if (stageLyricShouldSkipFullTrackWarmup(reason)) return false;
  if (S.stageLyricFullTrackWarmupIdle) return true;
  if (S.stageLyricPrewarm.build && !S.stageLyricPrewarm.build.lightweight) return true;
  var prepared = stageLyricPrewarmPayload();
  if (prepared && !prepared.trackLightweight) return true;
  var warmupDelay = stageLyricFullTrackWarmupDelay(delay, reason);
  var now = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
  var targetAt = now + warmupDelay;
  if (S.stageLyricFullTrackWarmupTimer && S.stageLyricFullTrackWarmupTargetAt && targetAt >= S.stageLyricFullTrackWarmupTargetAt - 8) return;
  if (S.stageLyricFullTrackWarmupTimer) clearTimeout(S.stageLyricFullTrackWarmupTimer);
  S.stageLyricFullTrackWarmupTargetAt = targetAt;
  S.stageLyricFullTrackWarmupTimer = setTimeout(function () {
    S.stageLyricFullTrackWarmupTimer = 0;
    S.stageLyricFullTrackWarmupTargetAt = 0;
    runStageLyricFullTrackWarmup(reason || 'track-ready');
  }, warmupDelay);
  return true;
}

export { alignStageLyricResidentEffectToRow, buildStageLyricResidentPayload, cancelStageLyricPrewarmBuildOnly, cancelStageLyricResidentBuild, cancelStageLyricResidentDemand, chooseStageLyricPrewarmIndex, clearStageLyricFullTrackWarmup, clearStageLyricRestoreWarmup, clearStageLyricSingleLinePrewarmCache, clearStageLyricSingleLinePrewarmItem, clearStageLyricWarmup, clearStaleStageLyricWarmup, commitStageLyricPersistentPendingTarget, disposeStageLyricPrewarmMesh, disposeStageLyricResidentRow, ensureStageLyricPersistentTrackRows, ensureStageLyricPlaybackWarmup, finishStageLyricCooperativePrewarm, finishStageLyricResidentBuild, initializeStageLyricPersistentTrack, invalidateStageLyricPayloadForNewLyrics, lyricVerticalFloatEnabled, mergeStageLyricResidentBundle, primeStageLyricResidentRowTransform, queueStageLyricFullTrackWarmupRetry, releaseStageLyricRevealHoldsForSuccessor, requestStageLyricDemandPrewarm, requestStageLyricLightweightUpgrade, requestStageLyricRestoreWarmup, requestStageLyricWarmup, resetPreparedStageLyricMesh, runStageLyricCooperativePrewarm, runStageLyricFullTrackWarmup, runStageLyricResidentBuild, scheduleStageLyricCooperativeWork, scheduleStageLyricFullTrackWarmup, scheduleStageLyricPrewarm, scheduleStageLyricPrewarmForIndex, scheduleStageLyricResidentBuildWork, scheduleStageLyricResidentDemand, scheduleStageLyricRestorePrewarm, scheduleStageLyricSingleLineBootstrapPrewarm, scheduleStageLyricSingleLineCachePrewarm, scheduleStageLyricSingleLineNextPrewarm, shouldDeferStageLyricSyncBuild, stageLyricCanPreserveSameRender, stageLyricColorSignature, stageLyricCooperativeNextDelay, stageLyricCurrentCanResumeWithoutWarmup, stageLyricCurrentMeshAlreadyPreparedForPayload, stageLyricCurrentUsesLightweightTrack, stageLyricCurrentUsesPersistentTrack, stageLyricFullTrackWarmupDelay, stageLyricIndexForSeconds, stageLyricLightPrewarmReason, stageLyricLightweightPrewarmAwaitingTakeover, stageLyricMeshCanServePayload, stageLyricMultiLineWarmupLoad, stageLyricNowMs, stageLyricPayloadIsSingleLine, stageLyricPersistentLineEffectsResident, stageLyricPersistentLineRowsResident, stageLyricPersistentNextTextRunwayRange, stageLyricPersistentResidentRowMap, stageLyricPersistentTargetEffectsReady, stageLyricPersistentTargetRowsReady, stageLyricPlaybackSeconds, stageLyricPreferLightweightTrack, stageLyricPreparedFullPayloadForIndex, stageLyricPreparedKey, stageLyricPrewarmBuildGuardKey, stageLyricPrewarmCanServePayload, stageLyricPrewarmFullCanServeIndex, stageLyricPrewarmPayload, stageLyricPrewarmStyleKey, stageLyricProgressPreviewActive, stageLyricProgressSeekVisualReady, stageLyricRenderSignatureForCurrentState, stageLyricResidentDisplayedScrollOffset, stageLyricResidentRowKey, stageLyricResidentTransformSnapshot, stageLyricRestoreWarmupSeconds, stageLyricShouldBuildCooperatively, stageLyricShouldHoldOutgoingForReveal, stageLyricShouldSkipFullTrackWarmup, stageLyricShouldYieldToPendingInput, stageLyricSingleLineBootstrapIndex, stageLyricSingleLineIndexPrewarmReady, stageLyricSingleLineNextIndex, stageLyricSingleLineNextPrewarmReady, stageLyricSingleLinePrewarmCanServePayload, stageLyricSingleLinePrewarmDelay, stageLyricSingleLineTrackStub, stageLyricSingleLineUpcomingIndexes, stageLyricTextLoadInfo, stageLyricTrackRevealReady, stageLyricWarmupPending, startStageLyricCooperativePrewarm, startStageLyricResidentBuild, takeStageLyricPrewarmMesh, takeStageLyricSingleLinePrewarmMesh, trimStageLyricPersistentTrackRows, trimStageLyricSingleLinePrewarmCache, updateStageLyricBuildStats, updateStageLyricPersistentResidentBounds, upgradeCurrentStageLyricFromPreparedTrack };
