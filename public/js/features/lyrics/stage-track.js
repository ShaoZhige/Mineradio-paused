// 舞台歌词的文本测量与轨道数据装配（原 02-visual/14-stage-lyrics-rendering.js 的测量/轨道段）。
//
// 逐字卡拉 OK 进度与词界测量（canvas 度量缓存）、显示行/翻译行取词、按显示模式拼装 track entries 与
// 舞台 payload，以及按播放秒查当前行。

import { S } from './state.js';
import { stageLyricMeshCanServePayload, stageLyricMultiLineWarmupLoad, stageLyricPrewarmCanServePayload, stageLyricSingleLineTrackStub } from './stage-prewarm.js';

const win = typeof window !== 'undefined' ? window : globalThis;

function lyricKaraokeMeasureContext() {
  if (!S.lyricKaraokeMeasureCanvas) S.lyricKaraokeMeasureCanvas = document.createElement('canvas');
  return S.lyricKaraokeMeasureCanvas.getContext('2d');
}

function lyricKaraokeMetricsKey(line) {
  return [
    line && line.text || '',
    line && line.words && line.words.length || 0,
    win.normalizeLyricFontKey(win.fx && win.fx.lyricFont),
    Math.round(win.lyricFontWeightValue()),
    Math.round((Number(win.fx && win.fx.lyricLetterSpacing) || 0) * 10000)
  ].join('|');
}

function lyricKaraokeWordRanges(line) {
  if (!line || !line.words || !line.words.length || !line.text) return null;
  var key = lyricKaraokeMetricsKey(line);
  if (line._karaokeMetricKey === key && Array.isArray(line._karaokeWordRanges)) return line._karaokeWordRanges;
  var ctx = lyricKaraokeMeasureContext();
  var text = String(line.text || '');
  var fontSize = 128;
  var fullWidth = Math.max(1, win.lyricMeasureTextAtSize(ctx, text, fontSize, win.lyricFontWeightValue()));
  var ranges = line.words.map(function (w) {
    var c0 = Math.max(0, Math.min(text.length, Math.floor(Number(w.c0) || 0)));
    var c1 = Math.max(c0, Math.min(text.length, Math.ceil(Number(w.c1) || c0)));
    var p0 = win.lyricMeasureTextAtSize(ctx, text.slice(0, c0), fontSize, win.lyricFontWeightValue()) / fullWidth;
    var p1 = win.lyricMeasureTextAtSize(ctx, text.slice(0, c1), fontSize, win.lyricFontWeightValue()) / fullWidth;
    if (!isFinite(p0)) p0 = c0 / Math.max(1, line.charCount || text.length);
    if (!isFinite(p1)) p1 = c1 / Math.max(1, line.charCount || text.length);
    return {
      p0: win.clampRange(p0, 0, 1),
      p1: win.clampRange(Math.max(p1, p0), 0, 1)
    };
  });
  line._karaokeMetricKey = key;
  line._karaokeWordRanges = ranges;
  return ranges;
}

function lyricLineHasNativeKaraoke(line) {
  return !!(line && Array.isArray(line.words) && line.words.length && Number(line.charCount) > 0);
}

function getLyricLineProgress(line, nextLine, now) {
  if (!line) return 0;
  if (lyricLineHasNativeKaraoke(line)) {
    now = Math.max(0, Number(now) || 0);
    var ranges = lyricKaraokeWordRanges(line);
    var lastP = 0;
    for (var i = 0; i < line.words.length; i++) {
      var w = line.words[i];
      var ws = w.t;
      var we = w.t + Math.max(0.08, w.d || 0.24);
      if (now < ws) return lastP;
      var local = now >= we ? 1 : (now - ws) / Math.max(0.08, we - ws);
      local = Math.max(0, Math.min(1, local));
      var range = ranges && ranges[i] || null;
      var p0 = range ? range.p0 : ((w.c0 || 0) / line.charCount);
      var p1 = range ? range.p1 : ((w.c1 || 0) / line.charCount);
      var p = p0 + (p1 - p0) * local;
      lastP = Math.max(lastP, p);
      if (now < we) return lastP;
    }
    return 1;
  }
  now += 0.020;
  var nextT = nextLine && nextLine.t > line.t ? nextLine.t : Math.min((win.audio && win.audio.duration) || now + 4, line.t + (line.duration || 4.8));
  var span = Math.max(0.75, nextT - line.t);
  var prog = Math.max(0, Math.min(1, (now - line.t) / span));
  return prog * prog * (3 - 2 * prog);
}

function lyricLineDisplayTextAt(index) {
  var line = win.lyricsLines && win.lyricsLines[index];
  return win.normalizeStageLyricText(line && line.text);
}

function lyricLineTranslationTextAt(index) {
  var line = win.lyricsLines && win.lyricsLines[index];
  return win.normalizeLyricTranslationText(line && line.translation);
}

function stageLyricContextEntry(index, currentIndex) {
  var line = win.lyricsLines && win.lyricsLines[index];
  var text = lyricLineDisplayTextAt(index);
  if (!text) return null;
  var delta = index - currentIndex;
  var abs = Math.abs(delta);
  var translation = win.normalizeLyricTranslationText(line && line.translation);
  if (delta === 0) return { text: text, role: 'current', alpha: 1, scale: 1, translation: translation, lineIndex: index, virtualIndex: win.lyricPrimaryVirtualIndex(index) };
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  var contextOpacity = win.lyricContextOpacityValue();
  var nearAlpha = mode === 'cinema' ? contextOpacity : contextOpacity * 0.92;
  var farAlpha = mode === 'cinema' ? contextOpacity * 0.64 : contextOpacity * 0.52;
  var nearScale = mode === 'cinema' ? 0.90 : 0.88;
  var farScale = mode === 'cinema' ? 0.82 : 0.78;
  return {
    text: text,
    role: delta < 0 ? 'prev' : 'next',
    alpha: win.clampRange(abs > 1 ? farAlpha : nearAlpha, 0.18, 0.92),
    scale: abs > 1 ? farScale : nearScale,
    translation: translation,
    lineIndex: index,
    virtualIndex: win.lyricPrimaryVirtualIndex(index)
  };
}

function makeStageLyricTranslationEntry(entry, isCurrent) {
  var text = win.normalizeLyricTranslationText(entry && entry.translation);
  if (!text) return null;
  var parentRole = entry.role || 'context';
  var scale = win.lyricTranslationScaleValue();
  var parentIndex = entry && entry.lineIndex != null
    ? Number(entry.lineIndex)
    : (entry && entry.parentIndex != null
      ? Number(entry.parentIndex)
      : (entry && entry.virtualIndex != null ? Number(entry.virtualIndex) : 0));
  var baseAlpha = entry.alpha == null ? (isCurrent ? 1 : 0.58) : entry.alpha;
  return {
    text: text,
    role: 'translation',
    parentRole: parentRole,
    translationLine: true,
    alpha: isCurrent ? win.clampRange(win.lyricTranslationOpacityValue() + 0.08, 0.48, 1) : win.clampRange(baseAlpha * 0.62, 0.24, 0.60),
    scale: isCurrent ? win.clampRange(scale * 1.08, 0.70, 1.12) : win.clampRange(scale * 0.92, 0.50, 0.96),
    weight: 650,
    lineOffset: 0,
    parentIndex: parentIndex,
    lineIndex: entry && entry.lineIndex != null ? Number(entry.lineIndex) : undefined,
    virtualIndex: win.lyricTranslationVirtualIndex(parentIndex)
  };
}

function applyLyricTranslationModeToEntries(entries, activeLine, maxRowsOverride) {
  entries = Array.isArray(entries) ? entries : [];
  activeLine = Math.max(0, Math.min(entries.length - 1, activeLine || 0));
  var mode = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode);
  if (mode === 'off' || !entries.length) return { entries: entries, activeLine: activeLine };
  var activeEntry = entries[activeLine];
  var activeTranslation = makeStageLyricTranslationEntry(activeEntry, true);
  if (!activeTranslation) return { entries: entries, activeLine: activeLine };
  if (mode === 'dual') {
    if (entries.length <= 1) return { entries: [activeEntry, activeTranslation], activeLine: 0 };
    var dualOut = [];
    var dualActiveLine = 0;
    for (var di = 0; di < entries.length; di++) {
      var dualEntry = entries[di];
      if (di === activeLine) dualActiveLine = dualOut.length;
      dualOut.push(dualEntry);
      if (di === activeLine) {
        dualOut.push(activeTranslation);
      } else if (di === activeLine + 1) {
        var nextTranslation = makeStageLyricTranslationEntry(dualEntry, false);
        if (nextTranslation) dualOut.push(nextTranslation);
      }
    }
    return { entries: dualOut, activeLine: dualActiveLine };
  }
  var out = [];
  var nextActiveLine = 0;
  var maxRows = Math.max(1, Math.round(Number(maxRowsOverride) || 10));
  for (var i = 0; i < entries.length; i++) {
    var entry = entries[i];
    if (out.length >= maxRows) break;
    if (i === activeLine) nextActiveLine = out.length;
    out.push(entry);
    var shouldTranslate = i === activeLine || mode === 'multi';
    if (shouldTranslate && out.length < maxRows) {
      var tr = makeStageLyricTranslationEntry(entry, i === activeLine);
      if (tr) out.push(tr);
    }
  }
  return { entries: out.length ? out : entries, activeLine: nextActiveLine };
}

function applyLyricTranslationModeToTrackEntries(entries, activeLine, maxRowsOverride) {
  entries = Array.isArray(entries) ? entries : [];
  activeLine = Math.max(0, Math.min(entries.length - 1, activeLine || 0));
  var mode = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode);
  if (mode === 'off' || !entries.length) return { entries: entries, activeLine: activeLine };
  var maxRows = Math.max(1, Math.round(Number(maxRowsOverride) || 24));
  var out = [];
  var nextActiveLine = 0;
  for (var i = 0; i < entries.length && out.length < maxRows; i++) {
    var entry = entries[i];
    var isCurrentEntry = i === activeLine;
    if (isCurrentEntry) nextActiveLine = out.length;
    var rowEntry = isCurrentEntry
      ? win.cloneStageLyricEntryForLayer(entry, { role: 'current', alpha: 1, scale: 1 })
      : entry;
    out.push(rowEntry);
    var shouldTranslate = mode !== 'off';
    if (shouldTranslate && out.length < maxRows) {
      var tr = makeStageLyricTranslationEntry(rowEntry, isCurrentEntry);
      if (tr) out.push(tr);
    }
  }
  return { entries: out.length ? out : entries, activeLine: nextActiveLine };
}

function stageLyricTrackKeyForMode(mode) {
  mode = win.normalizeLyricDisplayMode(mode);
  var first = win.lyricsLines && win.lyricsLines[0];
  var last = win.lyricsLines && win.lyricsLines.length ? win.lyricsLines[win.lyricsLines.length - 1] : null;
  var song = Array.isArray(win.playQueue) && win.currentIdx >= 0 && win.playQueue[win.currentIdx] ? win.playQueue[win.currentIdx] : null;
  var songKey = song ? (typeof win.songProviderKey === 'function' ? win.songProviderKey(song) : String(song.id || song.mid || song.name || '')) : '';
  return [
    'track',
    songKey,
    S.stageLyricTrackGeneration,
    mode,
    win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode),
    win.lyricDisplayLineCountForMode(mode),
    Math.round(win.lyricContextOpacityValue() * 100),
    Math.round(win.lyricTranslationGapValue() * 100),
    Math.round(win.lyricTranslationScaleValue() * 100),
    Math.round(win.lyricTranslationOpacityValue() * 100),
    win.lyricsLines ? win.lyricsLines.length : 0,
    first ? Math.round((first.t || 0) * 1000) : 0,
    last ? Math.round((last.t || 0) * 1000) : 0,
    first ? win.normalizeStageLyricText(first.text).slice(0, 16) : '',
    last ? win.normalizeStageLyricText(last.text).slice(0, 16) : '',
    win.lyricsTranslationLines ? win.lyricsTranslationLines.length : 0,
    first ? win.normalizeLyricTranslationText(first.translation).slice(0, 16) : '',
    last ? win.normalizeLyricTranslationText(last.translation).slice(0, 16) : ''
  ].join('|');
}

function stageLyricTrackBaseEntry(index) {
  var line = win.lyricsLines && win.lyricsLines[index];
  var text = lyricLineDisplayTextAt(index);
  if (!text) return null;
  return {
    text: text,
    role: 'context',
    alpha: win.clampRange(win.lyricContextOpacityValue(), 0.18, 0.92),
    scale: 0.88,
    translation: win.normalizeLyricTranslationText(line && line.translation),
    lineIndex: index,
    virtualIndex: win.lyricPrimaryVirtualIndex(index)
  };
}

function lyricMeshTrackWindow(index, mode, options) {
  options = options || {};
  var last = win.lyricsLines && win.lyricsLines.length ? win.lyricsLines.length - 1 : -1;
  if (last < 0) return { start: 0, end: -1 };
  var idx = Math.max(0, Math.min(last, Math.round(Number(index) || 0)));
  mode = win.normalizeLyricDisplayMode(mode);
  var lineCount = win.lyricDisplayLineCountForMode(mode);
  var translationMode = win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode);
  var hasTranslations = translationMode !== 'off';
  var total = last + 1;
  var lightweightTrack = !!options.lightweightTrack;
  if (lightweightTrack) {
    var denseMultiLine = mode !== 'single' || translationMode === 'multi' || translationMode === 'dual';
    var lightFullTrackLimit = hasTranslations ? (denseMultiLine ? 6 : 10) : (denseMultiLine ? 10 : 14);
    if (total <= lightFullTrackLimit) return { start: 0, end: last, lightweight: true };
    var lightPageSize = Math.ceil(lineCount * (hasTranslations ? (denseMultiLine ? 0.88 : 1.22) : (denseMultiLine ? 0.96 : 1.12))) + (hasTranslations ? (denseMultiLine ? 4 : 5) : (denseMultiLine ? 5 : 6));
    if (mode === 'cinema' || mode === 'custom') lightPageSize += Math.ceil(lineCount * 0.30);
    var lightMin = denseMultiLine ? Math.max(lineCount + 2, hasTranslations ? 8 : 9) : (hasTranslations ? 9 : 10);
    var lightMax = denseMultiLine ? Math.max(lightMin, hasTranslations ? lineCount + 4 : lineCount + 6) : (hasTranslations ? 18 : 24);
    lightPageSize = Math.max(lightMin, Math.min(total, lightPageSize));
    lightPageSize = Math.min(lightPageSize, lightMax);
    var lightOverlap = Math.max(2, Math.ceil(lineCount * (hasTranslations ? (denseMultiLine ? 0.30 : 0.45) : (denseMultiLine ? 0.26 : 0.35))) + 2);
    lightOverlap = Math.min(Math.floor(lightPageSize * 0.30), lightOverlap);
    var lightStep = Math.max(5, lightPageSize - lightOverlap);
    var lightStart = Math.floor(idx / lightStep) * lightStep - lightOverlap;
    lightStart = Math.max(0, lightStart);
    var lightEnd = Math.min(last, lightStart + lightPageSize - 1);
    if (lightEnd - lightStart + 1 < lightPageSize && lightStart > 0) lightStart = Math.max(0, lightEnd - lightPageSize + 1);
    return { start: lightStart, end: lightEnd, lightweight: true };
  }
  var denseFullMultiLine = mode !== 'single' || translationMode === 'multi' || translationMode === 'dual';
  var fullTrackLimit = hasTranslations ? (denseFullMultiLine ? 180 : 220) : (denseFullMultiLine ? 260 : 320);
  if (total <= fullTrackLimit) return { start: 0, end: last };
  var pageSize = hasTranslations ? (denseFullMultiLine ? 180 : 152) : (denseFullMultiLine ? 260 : 216);
  if (mode === 'cinema' || mode === 'custom') pageSize += Math.ceil(lineCount * 2.2);
  pageSize = Math.max(pageSize, Math.ceil(lineCount * (hasTranslations ? 7.2 : 6.2)) + (hasTranslations ? 42 : 52));
  pageSize = Math.max(denseFullMultiLine ? 160 : 96, Math.min(total, pageSize));
  var overlap = Math.max(denseFullMultiLine ? 64 : 36, Math.ceil(lineCount * (hasTranslations ? 3.4 : 2.8)) + 22);
  overlap = Math.min(Math.floor(pageSize * 0.58), overlap);
  var step = Math.max(48, pageSize - overlap);
  var start = Math.floor(idx / step) * step - overlap;
  start = Math.max(0, start);
  var end = Math.min(last, start + pageSize - 1);
  if (end - start + 1 < pageSize && start > 0) start = Math.max(0, end - pageSize + 1);
  return { start: start, end: end };
}

function buildStageLyricMeshTrackEntries(index, mode, options) {
  mode = win.normalizeLyricDisplayMode(mode);
  if (!win.lyricsLines || !win.lyricsLines.length || index < 0) return { entries: [], activeLine: 0, start: 0, end: -1 };
  var windowInfo = lyricMeshTrackWindow(index, mode, options);
  var start = windowInfo.start;
  var end = windowInfo.end;
  var entries = [];
  var activeLine = 0;
  for (var i = start; i <= end; i++) {
    var entry = stageLyricTrackBaseEntry(i);
    if (!entry) continue;
    if (i === index) activeLine = entries.length;
    entries.push(entry);
  }
  if (!entries.length) return { entries: [], activeLine: 0, start: start, end: end };
  var translated = applyLyricTranslationModeToTrackEntries(entries, activeLine, entries.length * 2 + 2);
  var lineMap = {};
  for (var ri = 0; ri < translated.entries.length; ri++) {
    var row = translated.entries[ri];
    if (row && !row.translationLine && row.lineIndex != null && isFinite(Number(row.lineIndex))) lineMap[Number(row.lineIndex)] = ri;
  }
  return {
    entries: translated.entries,
    activeLine: isFinite(Number(lineMap[Math.max(0, Math.round(Number(index) || 0))])) ? Number(lineMap[Math.max(0, Math.round(Number(index) || 0))]) : translated.activeLine,
    start: start,
    end: end,
    lightweight: !!windowInfo.lightweight
  };
}

function lyricBufferedTrackWindow(index, mode) {
  var last = win.lyricsLines && win.lyricsLines.length ? win.lyricsLines.length - 1 : -1;
  if (last < 0) return { start: 0, end: -1 };
  // The steady multi-line path must be one mesh for the entire song.  The
  // lightweight first paint is still allowed to use a small page, but once
  // this cooperative build takes over, changing lyric lines must only move
  // the existing scroll target rather than swapping in a new page.
  return { start: 0, end: last };
}

function buildStageLyricTrackEntries(index, mode) {
  mode = win.normalizeLyricDisplayMode(mode);
  if (!win.lyricsLines || !win.lyricsLines.length || index < 0) return { entries: [], activeLine: 0, start: 0, end: -1 };
  var windowInfo = lyricBufferedTrackWindow(index, mode);
  var cacheKey = stageLyricTrackKeyForMode(mode) + '|win=' + windowInfo.start + '-' + windowInfo.end;
  if (S.stageLyricTrackCache && S.stageLyricTrackCache.key === cacheKey && Array.isArray(S.stageLyricTrackCache.entries)) {
    var cachedLine = S.stageLyricTrackCache.lineMap && S.stageLyricTrackCache.lineMap[Math.max(0, Math.round(Number(index) || 0))];
    return {
      entries: S.stageLyricTrackCache.entries,
      activeLine: isFinite(Number(cachedLine)) ? Number(cachedLine) : 0,
      start: S.stageLyricTrackCache.start,
      end: S.stageLyricTrackCache.end,
      lightweight: !!S.stageLyricTrackCache.lightweight
    };
  }
  var start = windowInfo.start;
  var end = windowInfo.end;
  var entries = [];
  var activeLine = 0;
  for (var i = start; i <= end; i++) {
    var entry = stageLyricTrackBaseEntry(i);
    if (!entry) continue;
    if (i === index) activeLine = entries.length;
    entries.push(entry);
  }
  if (!entries.length) return { entries: [], activeLine: 0, start: start, end: end };
  var translated = applyLyricTranslationModeToTrackEntries(entries, activeLine, entries.length * 2 + 2);
  var lineMap = {};
  for (var ri = 0; ri < translated.entries.length; ri++) {
    var row = translated.entries[ri];
    if (row && !row.translationLine && row.lineIndex != null && isFinite(Number(row.lineIndex))) lineMap[Number(row.lineIndex)] = ri;
  }
  S.stageLyricTrackCache = { key: cacheKey, entries: translated.entries, lineMap: lineMap, start: start, end: end, lightweight: false };
  return {
    entries: translated.entries,
    activeLine: isFinite(Number(lineMap[Math.max(0, Math.round(Number(index) || 0))])) ? Number(lineMap[Math.max(0, Math.round(Number(index) || 0))]) : translated.activeLine,
    start: start,
    end: end,
    lightweight: false
  };
}

function buildStageLyricDisplayPayload(index, options) {
  options = options || {};
  var mode = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode);
  var current = stageLyricContextEntry(index, index);
  if (!current) return null;
  if (mode === 'single') {
    var singleTrack = stageLyricSingleLineTrackStub(index);
    var singleTranslated = applyLyricTranslationModeToEntries([current], 0);
    return {
      mode: mode,
      key: 'single|' + index + '|' + singleTranslated.entries.map(function (entry) { return entry.role + ':' + entry.text; }).join('\n'),
      activeLine: singleTranslated.activeLine,
      entries: singleTranslated.entries,
      trackIndex: index,
      trackKey: '',
      trackEntries: singleTrack.entries,
      trackStart: singleTrack.start,
      trackEnd: singleTrack.end,
      trackLightweight: false
    };
  }
  var track = options.lightweightTrack
    ? buildStageLyricMeshTrackEntries(index, mode, options)
    : buildStageLyricTrackEntries(index, mode);
  var offsets = win.lyricDisplayOffsetsForMode(mode);
  var entries = [];
  var activeLine = 0;
  for (var i = 0; i < offsets.length; i++) {
    var offset = offsets[i];
    var entry = stageLyricContextEntry(index + offset, index);
    if (!entry) continue;
    if (offset === 0) activeLine = entries.length;
    entries.push(entry);
  }
  if (mode === 'dual' && entries.length < 2) {
    var prev = stageLyricContextEntry(index - 1, index);
    if (prev) {
      entries.unshift(prev);
      activeLine += 1;
    }
  }
  if (!entries.length) entries = [current];
  activeLine = Math.max(0, Math.min(entries.length - 1, activeLine));
  var translated = applyLyricTranslationModeToEntries(entries, activeLine, entries.length * 2 + 2);
  entries = translated.entries;
  activeLine = translated.activeLine;
  return {
    mode: mode,
    key: mode + '|' + index + '|' + activeLine + '|' + entries.map(function (entry) { return entry.role + ':' + entry.text; }).join('\n'),
    activeLine: activeLine,
    entries: entries,
    trackIndex: index,
    trackKey: stageLyricTrackKeyForMode(mode),
    trackEntries: track.entries,
    trackStart: track.start,
    trackEnd: track.end,
    trackLightweight: !!track.lightweight
  };
}

function buildStageLyricPlaybackPayload(index) {
  var needsFirstLineTakeover = win.stageLyrics && win.stageLyrics.currentIdx < 0;
  var multiLineWarmup = stageLyricMultiLineWarmupLoad();
  var shouldStartLightweight = needsFirstLineTakeover && multiLineWarmup;
  if (multiLineWarmup) {
    var currentData = win.stageLyrics && win.stageLyrics.current && win.stageLyrics.current.userData && win.stageLyrics.current.userData.lyric;
    var currentIsLightweight = !!(currentData && currentData.trackLightweight);
    var lightweightPayload = buildStageLyricDisplayPayload(index, { lightweightTrack: true });
    if (needsFirstLineTakeover && (shouldStartLightweight || stageLyricPrewarmCanServePayload(lightweightPayload))) return lightweightPayload;
    if (currentIsLightweight && lightweightPayload && stageLyricMeshCanServePayload(win.stageLyrics.current, lightweightPayload)) return lightweightPayload;
    var fullPayload = buildStageLyricDisplayPayload(index);
    if (currentIsLightweight && fullPayload && !stageLyricPrewarmCanServePayload(fullPayload) && lightweightPayload) return lightweightPayload;
    return fullPayload;
  }
  return buildStageLyricDisplayPayload(index);
}

function findStageLyricIndexAtTime(t) {
  if (!win.lyricsLines || !win.lyricsLines.length) return -1;
  var target = (Number(t) || 0) + 0.05;
  var lo = 0;
  var hi = win.lyricsLines.length - 1;
  var ans = -1;
  while (lo <= hi) {
    var mid = (lo + hi) >> 1;
    var lineTime = Number(win.lyricsLines[mid] && win.lyricsLines[mid].t) || 0;
    if (lineTime <= target) {
      ans = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans;
}

export { applyLyricTranslationModeToEntries, applyLyricTranslationModeToTrackEntries, buildStageLyricDisplayPayload, buildStageLyricMeshTrackEntries, buildStageLyricPlaybackPayload, buildStageLyricTrackEntries, findStageLyricIndexAtTime, getLyricLineProgress, lyricBufferedTrackWindow, lyricKaraokeMeasureContext, lyricKaraokeMetricsKey, lyricKaraokeWordRanges, lyricLineDisplayTextAt, lyricLineHasNativeKaraoke, lyricLineTranslationTextAt, lyricMeshTrackWindow, makeStageLyricTranslationEntry, stageLyricContextEntry, stageLyricTrackBaseEntry, stageLyricTrackKeyForMode };
