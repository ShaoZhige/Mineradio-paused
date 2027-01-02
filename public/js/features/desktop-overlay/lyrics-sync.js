// 桌面歌词推送：把当前歌词行、进度、配色与律动数据组装成 payload 交给主进程。

import { S, getDesktopWindowApi } from './state.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function currentDesktopSongMeta() {
  var song = root.playQueue && root.currentIdx >= 0 ? root.playQueue[root.currentIdx] : null;
  song = song || root.currentLyricSong && root.currentLyricSong() || {};
  return {
    title: song.name || song.title || 'Mineradio',
    artist: song.artist || song.ar || song.author || '',
    cover: (typeof root.songCoverSrc === 'function' && song) ? (root.songCoverSrc(song, 360) || song.cover || '') : (song.cover || '')
  };
}

export function normalizeDesktopLyricText(text) {
  return String(text || '').replace(/\s+/g, ' ').trim();
}

export function currentDesktopLyricSnapshot() {
  // 先问运行时缓存：窗口隐藏时渲染循环会停，但缓存由音频事件 + 250ms 心跳推进，
  // 所以这里拿到的一定是当前这一首的当前句，而不是上一首留下的残影。
  // Ask the runtime cache first. The render loop stalls while the window is hidden, but the
  // cache keeps advancing on audio events and a heartbeat, so this never returns the line we
  // were on before the track changed.
  var cached = typeof root.lyricRuntimeSnapshot === 'function' ? root.lyricRuntimeSnapshot(900) : null;
  if (cached && cached.updatedAt) {
    var cachedText = normalizeDesktopLyricText(cached.text || '');
    if (cachedText) {
      return {
        text: cachedText,
        progress: root.clampRange(Number(cached.progress) || 0, 0, 1),
        progressSpan: Math.max(0.75, Number(cached.span) || 4.8)
      };
    }
  }
  var rawT = root.audio && isFinite(root.audio.currentTime) ? Number(root.audio.currentTime) : 0;
  var t = typeof root.getAdjustedLyricPlaybackTime === 'function' ? root.getAdjustedLyricPlaybackTime(rawT) : rawT;
  var lines = Array.isArray(root.lyricsLines) ? root.lyricsLines : [];
  if (root.playing && root.audio && lines.length) {
    var idx = -1;
    for (var i = 0; i < lines.length; i++) {
      if (lines[i].t <= t + 0.05) idx = i;
      else break;
    }
    if (idx >= 0) {
      var curLine = lines[idx] || { t: t, text: '' };
      var nextLine = lines[idx + 1];
      var nextT = nextLine && nextLine.t > curLine.t ? nextLine.t : Math.min((root.audio && root.audio.duration) || t + 4, curLine.t + (curLine.duration || 4.8));
      var span = Math.max(0.75, nextT - curLine.t);
      return {
        text: normalizeDesktopLyricText(curLine.text || root.currentLyricFallbackText()),
        progress: root.getLyricLineProgress(curLine, nextLine, t),
        progressSpan: span
      };
    }
    var introText = normalizeDesktopLyricText(root.currentLyricFallbackText());
    if (introText) {
      var firstLine = lines[0];
      var introEnd = firstLine && firstLine.t > 0 ? firstLine.t : Math.min((root.audio && root.audio.duration) || 4.8, 4.8);
      return {
        text: introText,
        progress: root.getLyricLineProgress({ t: 0, text: introText, duration: Math.max(0.8, introEnd), charCount: Math.max(1, introText.length), fallback: true }, null, t),
        progressSpan: Math.max(0.8, introEnd)
      };
    }
  }
  if (root.stageLyrics && root.stageLyrics.currentText) {
    return {
      text: normalizeDesktopLyricText(root.stageLyrics.currentText),
      progress: root.stageLyrics.current && root.stageLyrics.current.userData ? root.clampRange(Number(root.stageLyrics.current.userData.lastLyricProgress) || 0, 0, 1) : 0,
      progressSpan: 4.8
    };
  }
  return { text: normalizeDesktopLyricText(currentDesktopSongMeta().title || 'Mineradio'), progress: 0, progressSpan: 4.8 };
}

export function desktopOverlayColorValue(value, fallback) {
  var raw = String(value || '').trim();
  fallback = String(fallback || '#d6f8ff').trim();
  if (/^#[0-9a-f]{3}$/i.test(raw) || /^#[0-9a-f]{6}$/i.test(raw)) return root.normalizeHexColor(raw, fallback);
  if (/^rgba?\(/i.test(raw) || /^hsla?\(/i.test(raw)) return raw;
  return root.normalizeHexColor(raw, fallback);
}

export function desktopOverlayColors() {
  var pal = root.stageLyrics && root.stageLyrics.palette || {};
  return {
    primary: desktopOverlayColorValue(pal.primary || root.fx.lyricColor || '#d6f8ff', '#d6f8ff'),
    secondary: desktopOverlayColorValue(pal.secondary || root.fx.visualTintColor || '#9cffdf', '#9cffdf'),
    highlight: desktopOverlayColorValue(pal.highlight || root.fx.lyricHighlightColor || '#fff0b8', '#fff0b8'),
    glow: desktopOverlayColorValue(pal.glowColor || pal.secondary || pal.primary || root.fx.lyricGlowColor || '#9cffdf', '#9cffdf')
  };
}

export function desktopLyricsMotionPayload() {
  return {
    lyricGlow: !!root.fx.lyricGlow,
    lyricGlowBeat: !!root.fx.lyricGlowBeat,
    lyricGlowStrength: root.fx.lyricGlow ? root.clampRange(Number(root.fx.lyricGlowStrength) || 0, 0, 0.85) : 0,
    highBloom: root.stageLyrics && isFinite(root.stageLyrics.highBloom) ? root.clampRange(root.stageLyrics.highBloom, 0, 1.45) : 0,
    beatGlow: root.stageLyrics && isFinite(root.stageLyrics.beatGlow) ? root.clampRange(root.stageLyrics.beatGlow, 0, 1.7) : 0,
    beatPulse: isFinite(root.beatPulse) ? root.clampRange(root.beatPulse, 0, 1.4) : 0,
    bass: isFinite(root.bass) ? root.clampRange(root.bass, 0, 1.2) : 0
  };
}

export function desktopLyricsPlaybackPayload() {
  var time = root.audio && isFinite(root.audio.currentTime) ? Number(root.audio.currentTime) : 0;
  var duration = root.audio && isFinite(root.audio.duration) ? Number(root.audio.duration) : 0;
  var rate = root.audio && isFinite(root.audio.playbackRate) && root.audio.playbackRate > 0 ? Number(root.audio.playbackRate) : 1;
  return {
    time: Math.max(0, time),
    duration: Math.max(0, duration),
    rate: root.clampRange(rate, 0.25, 4)
  };
}

export function desktopLyricsActiveBeatMap() {
  var useDj = !!(root.djMode && root.djMode.active && root.currentDjBeatMap);
  return {
    source: useDj ? 'dj' : 'mr',
    map: useDj ? root.currentDjBeatMap : root.currentBeatMap
  };
}

export function desktopLyricsBeatMapPayload(force) {
  var selected = desktopLyricsActiveBeatMap();
  var map = selected && selected.map;
  var source = selected && selected.source || 'mr';
  var cameraCount = map ? ((map.cameraBeats && map.cameraBeats.length) || (map.beats && map.beats.length) || (map.kicks && map.kicks.length) || 0) : 0;
  var pulseCount = map ? ((map.pulseBeats && map.pulseBeats.length) || (map.kicks && map.kicks.length) || 0) : 0;
  var duration = map && isFinite(map.duration) ? Number(map.duration) : 0;
  var partialUntil = map && isFinite(map.partialUntilSec) ? Number(map.partialUntilSec) : 0;
  var key = map
    ? [source, map.analyzedAt || 0, cameraCount, pulseCount, Math.round(duration * 10), Math.round(partialUntil * 10), map.tempoSource || 'local'].join('|')
    : 'none';
  var shouldSendMap = !!force || key !== S.desktopOverlayPushState.lastLyricsBeatKey;
  S.desktopOverlayPushState.lastLyricsBeatKey = key;
  var payload = { beatMapKey: key };
  if (shouldSendMap) payload.beatMap = map ? root.packLocalBeatMap(map) : null;
  return payload;
}

export function notifyDesktopLyricsBeatMapReady() {
  try {
    if (root.fx && root.fx.desktopLyrics) pushDesktopLyricsState(true);
  } catch (e) { }
}

export function desktopLyricsPushInterval() {
  var fps = root.normalizeDesktopLyricsFps(root.fx && root.fx.desktopLyricsFps);
  if (!fps) return 8;
  return Math.max(8, Math.min(42, 1000 / fps));
}

export function desktopLyricsCurrentCustomFontId() {
  var font = root.customLyricFontRecordForKey(root.fx && root.fx.lyricFont);
  return font ? font.id : '';
}

export function desktopLyricsCustomFontPayload(includeDataUrl) {
  var font = root.customLyricFontRecordForKey(root.fx && root.fx.lyricFont);
  if (!font) return null;
  var payload = {
    id: font.id,
    family: font.family,
    name: font.name
  };
  if (includeDataUrl !== false) payload.dataUrl = font.dataUrl;
  return payload;
}

export function desktopLyricsPayload(forceBeatMap, includeCustomFontData) {
  var meta = currentDesktopSongMeta();
  var lyric = currentDesktopLyricSnapshot();
  var beatPayload = desktopLyricsBeatMapPayload(!!forceBeatMap);
  var payload = {
    enabled: !!root.fx.desktopLyrics && !root.isDevelopmentLockedFx('desktopLyrics'),
    text: lyric.text,
    progress: lyric.progress,
    progressSpan: lyric.progressSpan,
    title: meta.title,
    artist: meta.artist,
    playing: !!root.playing,
    size: root.clampRange(Number(root.fx.desktopLyricsSize) || root.fxDefaults.desktopLyricsSize, 0.72, 1.55),
    opacity: root.clampRange(root.fx.desktopLyricsOpacity == null ? root.fxDefaults.desktopLyricsOpacity : Number(root.fx.desktopLyricsOpacity), 0.28, 1),
    y: root.clampRange(root.fx.desktopLyricsY == null ? root.fxDefaults.desktopLyricsY : Number(root.fx.desktopLyricsY), 0.08, 0.92),
    clickThrough: root.isDevelopmentLockedFx('desktopLyricsClickThrough') ? true : root.fx.desktopLyricsClickThrough !== false,
    lyricGlowParticles: !!root.fx.lyricGlowParticles,
    cinema: root.fx.desktopLyricsCinema !== false,
    highlightFollow: root.fx.desktopLyricsHighlight === true,
    frameRate: root.normalizeDesktopLyricsFps(root.fx.desktopLyricsFps),
    fontFamily: root.lyricFontStackForKey(root.fx.lyricFont),
    customFont: desktopLyricsCustomFontPayload(includeCustomFontData),
    fontWeight: root.lyricFontWeightValue(),
    letterSpacing: root.clampRange(Number(root.fx.lyricLetterSpacing) || 0, -0.04, 0.18),
    lineHeight: root.lyricLineHeightFactor(),
    lyricScale: root.clampRange(Number(root.fx.lyricScale) || 1, 0.35, 1.65),
    feather: root.lyricsHasNativeKaraoke ? 0.030 : 0.055,
    motion: desktopLyricsMotionPayload(),
    playback: desktopLyricsPlaybackPayload(),
    beatMapKey: beatPayload.beatMapKey,
    colors: desktopOverlayColors()
  };
  if (Object.prototype.hasOwnProperty.call(beatPayload, 'beatMap')) payload.beatMap = beatPayload.beatMap;
  return payload;
}

export function pushDesktopLyricsState(force) {
  var api = getDesktopWindowApi();
  if (!api || typeof api.updateDesktopLyrics !== 'function') return;
  var now = performance.now();
  if (!force && now - S.desktopOverlayPushState.lyricsAt < desktopLyricsPushInterval()) return;
  var currentCustomFontId = desktopLyricsCurrentCustomFontId();
  var includeCustomFontData = !!currentCustomFontId && currentCustomFontId !== S.desktopOverlayPushState.lastLyricsCustomFontId;
  var payload = desktopLyricsPayload(!!force, includeCustomFontData);
  var colors = payload.colors || {};
  var motion = payload.motion || {};
  var payloadCustomFontId = payload.customFont ? payload.customFont.id : '';
  var key = payload.enabled + '|' + payload.text + '|' + Math.round(payload.progress * 1000) + '|' + Math.round((payload.progressSpan || 0) * 100) + '|' + payload.playing + '|' + payload.size + '|' + payload.opacity + '|' + payload.y + '|' + payload.clickThrough + '|' + payload.cinema + '|' + payload.highlightFollow + '|' + payload.frameRate + '|' + payload.fontFamily + '|' + payloadCustomFontId + '|' + payload.fontWeight + '|' + payload.letterSpacing + '|' + payload.lineHeight + '|' + payload.lyricScale + '|' + payload.feather + '|' + payload.beatMapKey + '|' + colors.primary + '|' + colors.secondary + '|' + colors.highlight + '|' + colors.glow + '|' + motion.lyricGlow + '|' + motion.lyricGlowBeat + '|' + Math.round((motion.lyricGlowStrength || 0) * 100) + '|' + Math.round((motion.highBloom || 0) * 100) + '|' + Math.round((motion.beatGlow || 0) * 100) + '|' + Math.round((motion.beatPulse || 0) * 100) + '|' + Math.round((motion.bass || 0) * 100);
  if (!force && key === S.desktopOverlayPushState.lastLyricsKey && now - S.desktopOverlayPushState.lyricsAt < 900) return;
  S.desktopOverlayPushState.lyricsAt = now;
  S.desktopOverlayPushState.lastLyricsKey = key;
  S.desktopOverlayPushState.lastLyricsCustomFontId = payloadCustomFontId;
  api.updateDesktopLyrics(payload).catch(function (e) { console.warn('desktop lyrics update failed:', e); });
}

export function applyDesktopLyricsState(force) {
  var api = getDesktopWindowApi();
  if (!api) return;
  root.normalizeDevelopmentLockedFxState();
  var payload = desktopLyricsPayload(true, true);
  var payloadCustomFontId = payload.customFont ? payload.customFont.id : '';
  if (typeof api.setDesktopLyricsEnabled === 'function') {
    S.desktopOverlayPushState.lastLyricsCustomFontId = payloadCustomFontId;
    api.setDesktopLyricsEnabled(!!payload.enabled, payload).catch(function (e) { console.warn('desktop lyrics state failed:', e); });
  } else {
    S.desktopOverlayPushState.lastLyricsCustomFontId = '';
  }
  pushDesktopLyricsState(!!force);
}
