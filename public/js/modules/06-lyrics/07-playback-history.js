// ============================================================================
// 播放历史 + 一键续播（P0-2）— 独立模块
//
// 对照二改版 06-lyrics/07-playback-history.js（新文件）移植：
//   * 本地最近播放 50 首，持久化在 localStorage['mineradio-playback-history-v1']；
//   * 同一首歌 60 秒内重复起播只刷新时间，不新增记录；
//   * 播放中每 10 秒把当前进度落盘，切歌 / 暂停 / 播完 / 拖动进度时立即写入当前进度；
//   * 点历史条目（单曲续播）或「恢复上次播放」（最新一首）→ 定位到队列里那首歌，
//     用 playQueueAt(idx, { manual: true, resumeAt }) 从上次进度继续；
//   * 入口按钮动态注入「我的歌单」工具条（#pl-toolbar），弹层挂到 body 上（position: fixed），
//     因为 #playlist-panel 是 overflow:hidden + contain:layout paint，面板内绝对定位的弹层会被裁掉。
//
// 给 05-playback/13-playback-start-audio.js 的钩子（顶层函数，同时挂在 window 上）：
//   recordPlaybackHistory(song)              起播成功时调用：记一条历史（并处理待恢复进度）
//   flushPlaybackHistoryProgress(reason)     切歌 / 暂停 / 结束 / seek 时调用：落当前播放进度
//   restorePlaybackHistoryLatest()           一键续播（最新一首）
//   restorePlaybackHistoryEntry(entry)       单曲续播
//   clearPlaybackHistory()                   清空历史
//   initPlaybackHistory()                    重新尝试注入入口（幂等）
//
// 与首页的 dash_recent_plays（02-listen-stats.js 的收听统计 + 05-home-actions.js 的
// playHomeRecent）互不影响：那套按播放次数点击统计、只能重播不能续播进度；本模块只管
// 「最近播放 50 首 + 断点续播」，历史记录独立存在自己的 key 里。
// ============================================================================

var PLAYBACK_HISTORY_STORE_KEY = 'mineradio-playback-history-v1';
var PLAYBACK_HISTORY_VERSION = 1;
var PLAYBACK_HISTORY_LIMIT = 50;
var PLAYBACK_HISTORY_DEDUPE_MS = 60000;
var PLAYBACK_HISTORY_PROGRESS_TICK_MS = 10000;

var PLAYBACK_HISTORY_SONG_FIELDS = [
  'provider', 'source', 'type', 'id', 'mid', 'songmid', 'mediaMid', 'media_mid', 'qqId',
  'spotifyId', 'spotifyUri', 'spotifyUrl', 'uri', 'albumUri',
  'hash', 'fileHash', 'audioHash', 'albumId', 'album_id', 'albumMid', 'albummid', 'albumAudioId', 'album_audio_id',
  'mixSongId', 'hqHash', 'sqHash', 'resHash', 'fee', 'playable', 'playbackMode', 'recommendationSource',
  'name', 'title', 'artist', 'album', 'cover', 'picUrl', 'duration', 'durationMs', 'dt',
  'programId', 'radioId', 'radioName',
  'localKey', 'localFileId', 'localUrl',
  'catalogId', 'appleMusicId', 'providerSongId'
];

var PLAYBACK_HISTORY_BTN_SVG = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"></circle><path d="M12 7v5l3.2 1.8"></path></svg>';

var playbackHistoryCache = null;
var playbackHistoryProgressTimer = null;
var playbackHistoryActiveKey = '';
var playbackHistoryPendingResumeAt = null; // { key, at }：起播成功后由 recordPlaybackHistory 消费
var playbackHistoryMediaBound = false;
var playbackHistoryI18nHooked = false;
var playbackHistoryOpenTimer = null;
var playbackHistoryInitRetries = 0;
var playbackHistoryGlobalHooksBound = false;

function playbackHistoryText(key, fallback, params) {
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

// ---------------------------------------------------------------------------
// 歌曲快照 / key / 读取辅助
// ---------------------------------------------------------------------------

function playbackHistorySongKey(song) {
  if (!song || typeof song !== 'object') return '';
  try {
    if (typeof queueItemKey === 'function') {
      var known = queueItemKey(song);
      if (known) return String(known);
    }
  } catch (e) { }
  var provider = String(song.provider || song.source || '').toLowerCase();
  var id = song.id || song.mid || song.songmid || song.hash || song.fileHash || song.audioHash || song.programId || song.catalogId || song.appleMusicId || song.providerSongId || '';
  if (id !== '' && id != null) return provider + ':' + String(id);
  if (song.localKey || song.localFileId) return 'local:' + String(song.localKey || song.localFileId).replace(/^local:/, '');
  var name = song.name || song.title || '';
  var artist = song.artist || '';
  if (!name && !artist) return '';
  return 'name:' + name + '|' + artist;
}

function playbackHistorySongSnapshot(song) {
  if (!song || typeof song !== 'object') return null;
  var snap = {};
  for (var i = 0; i < PLAYBACK_HISTORY_SONG_FIELDS.length; i++) {
    var field = PLAYBACK_HISTORY_SONG_FIELDS[i];
    var value = song[field];
    if (value !== undefined && value !== null && value !== '') snap[field] = value;
  }
  if (Array.isArray(song.artists)) {
    var artists = [];
    for (var j = 0; j < song.artists.length && artists.length < 6; j++) {
      var a = song.artists[j];
      var an = typeof a === 'string' ? a : (a && (a.name || a.artistName || a.title) || '');
      if (an) artists.push(String(an));
    }
    if (artists.length) snap.artists = artists;
  }
  if (!snap.name && snap.title) snap.name = snap.title;
  if (!snap.title && snap.name) snap.title = snap.name;
  if (!snap.artist && snap.artists && snap.artists.length) snap.artist = snap.artists.join(' / ');
  if (!snap.cover && snap.picUrl) snap.cover = snap.picUrl;
  return snap;
}

function playbackHistorySongName(song) {
  var name = song && (song.name || song.title || song.songName);
  name = name == null ? '' : String(name).trim();
  return name || playbackHistoryText('playback_history_unknown_song', '未知歌曲');
}

function playbackHistorySongArtist(song) {
  var artist = song && song.artist;
  artist = artist == null ? '' : String(artist).trim();
  if (!artist && song && Array.isArray(song.artists)) {
    artist = song.artists.map(function (a) {
      return typeof a === 'string' ? a : (a && (a.name || a.artistName || '') || '');
    }).filter(Boolean).join(' / ');
  }
  return artist || playbackHistoryText('playback_history_unknown_artist', '未知歌手');
}

function playbackHistoryIsLocalSong(song) {
  if (!song || typeof song !== 'object') return false;
  return song.type === 'local' || song.source === 'local' || !!song.localKey || !!song.localFileId || !!song.localUrl;
}

function playbackHistoryPlayingNow() {
  try {
    if (typeof playbackIsPlayingNow === 'function') return !!playbackIsPlayingNow();
  } catch (e) { }
  try {
    return !!(typeof audio !== 'undefined' && audio && !audio.paused && !audio.ended);
  } catch (e2) { }
  return false;
}

function playbackHistoryCurrentSeconds() {
  try {
    if (typeof getPlaybackCurrentSeconds === 'function') {
      var live = Number(getPlaybackCurrentSeconds()) || 0;
      return live > 0 && isFinite(live) ? live : 0;
    }
  } catch (e) { }
  try {
    if (typeof audio !== 'undefined' && audio) {
      var raw = Number(audio.currentTime) || 0;
      return raw > 0 && isFinite(raw) ? raw : 0;
    }
  } catch (e2) { }
  return 0;
}

function playbackHistorySongDuration(song) {
  if (!song) return 0;
  var duration = 0;
  try {
    if (typeof playbackDurationFromSong === 'function') duration = Number(playbackDurationFromSong(song)) || 0;
  } catch (e) { duration = 0; }
  if (!(duration > 0)) {
    var raw = Number(song.durationMs) || Number(song.dt) || Number(song.duration) || 0;
    if (raw > 10000) raw = raw / 1000; // durationMs / dt 一般是毫秒
    duration = raw > 0 ? raw : 0;
  }
  return duration > 0 && isFinite(duration) ? duration : 0;
}

function playbackHistoryLiveDuration(song) {
  var duration = 0;
  try {
    if (typeof getPlaybackDurationSeconds === 'function') duration = Number(getPlaybackDurationSeconds()) || 0;
  } catch (e) { duration = 0; }
  if (!(duration > 0) || !isFinite(duration)) duration = playbackHistorySongDuration(song);
  return duration > 0 && isFinite(duration) ? duration : 0;
}

function playbackHistoryCurrentSongKey() {
  try {
    if (typeof currentCoverSong === 'function') {
      var song = currentCoverSong();
      if (song) return playbackHistorySongKey(song);
    }
  } catch (e) { }
  return '';
}

function playbackHistoryClampProgress(progress, song) {
  var at = Number(progress) || 0;
  if (!(at > 0) || !isFinite(at)) return 0;
  var duration = playbackHistorySongDuration(song);
  if (duration > 0) {
    var maxAt = Math.max(0, duration - 2); // 离结尾 2 秒就当作从头开始，避免一恢复立刻播完
    if (at > maxAt) at = maxAt;
  }
  return Math.round(at * 10) / 10;
}

// ---------------------------------------------------------------------------
// 存储
// ---------------------------------------------------------------------------

function playbackHistoryRead() {
  if (playbackHistoryCache) return playbackHistoryCache;
  var parsed = null;
  try {
    var raw = localStorage.getItem(PLAYBACK_HISTORY_STORE_KEY);
    if (raw) parsed = JSON.parse(raw);
  } catch (e) { parsed = null; }
  var entries = [];
  if (parsed && Array.isArray(parsed.entries)) {
    for (var i = 0; i < parsed.entries.length && entries.length < PLAYBACK_HISTORY_LIMIT; i++) {
      var entry = parsed.entries[i];
      if (!entry || typeof entry !== 'object' || !entry.song || typeof entry.song !== 'object') continue;
      var key = typeof entry.key === 'string' && entry.key ? entry.key : playbackHistorySongKey(entry.song);
      if (!key) continue;
      entries.push({
        time: Number(entry.time) || 0,
        key: key,
        progress: Math.max(0, Number(entry.progress) || 0),
        song: entry.song
      });
    }
  }
  playbackHistoryCache = {
    version: PLAYBACK_HISTORY_VERSION,
    savedAt: Number(parsed && parsed.savedAt) || 0,
    entries: entries
  };
  return playbackHistoryCache;
}

function playbackHistoryWrite() {
  try {
    if (playbackHistoryCache) localStorage.setItem(PLAYBACK_HISTORY_STORE_KEY, JSON.stringify(playbackHistoryCache));
    return true;
  } catch (e) {
    return false;
  }
}

// ---------------------------------------------------------------------------
// 记录 / 进度
// ---------------------------------------------------------------------------

function playbackHistoryRecord(song) {
  try {
    if (!song || typeof song !== 'object') return false;
    var snap = playbackHistorySongSnapshot(song);
    if (!snap) return false;
    var key = playbackHistorySongKey(snap);
    if (!key) return false;
    var store = playbackHistoryRead();
    var now = Date.now();
    var pending = playbackHistoryPendingResumeAt;
    var pendingAt = 0;
    if (pending && pending.key === key) {
      pendingAt = Math.max(0, Number(pending.at) || 0);
      playbackHistoryPendingResumeAt = null;
    }
    var latest = store.entries[0];
    if (latest && latest.key === key) {
      var elapsed = now - (Number(latest.time) || 0);
      latest.time = now;
      latest.song = snap;
      if (elapsed >= 0 && elapsed < PLAYBACK_HISTORY_DEDUPE_MS) {
        // 60 秒内重播同一首：不新增记录；只有用户明确点了历史续播才刷新进度
        if (pendingAt > 0) latest.progress = Math.max(Number(latest.progress) || 0, playbackHistoryClampProgress(pendingAt, snap));
      } else {
        // 超过 60 秒再次播放同一首：刷新最新一条，不新增相邻重复项
        latest.progress = playbackHistoryClampProgress(pendingAt, snap);
      }
    } else {
      store.entries.unshift({
        time: now,
        key: key,
        progress: playbackHistoryClampProgress(pendingAt, snap),
        song: snap
      });
    }
    if (store.entries.length > PLAYBACK_HISTORY_LIMIT) store.entries.length = PLAYBACK_HISTORY_LIMIT;
    store.version = PLAYBACK_HISTORY_VERSION;
    store.savedAt = now;
    playbackHistoryActiveKey = key;
    playbackHistoryWrite();
    playbackHistoryEnsureTicker();
    playbackHistoryRender();
    return true;
  } catch (e) {
    try { console.warn('[playback-history] record failed:', e); } catch (e2) { }
    return false;
  }
}

// 13-playback-start-audio.js 的起播成功钩子
function recordPlaybackHistory(song) {
  return playbackHistoryRecord(song);
}

function playbackHistoryCaptureProgress() {
  try {
    var store = playbackHistoryRead();
    var latest = store.entries[0];
    if (!latest) return false;
    if (!playbackHistoryActiveKey || latest.key !== playbackHistoryActiveKey) return false;
    if (latest.key !== playbackHistoryCurrentSongKey()) return false;
    var seconds = playbackHistoryCurrentSeconds();
    if (!(seconds > 0) || !isFinite(seconds)) return false;
    var duration = playbackHistoryLiveDuration(latest.song);
    if (duration > 0) {
      var maxAt = Math.max(0, duration - 0.5);
      if (seconds > maxAt) seconds = maxAt;
    }
    seconds = Math.round(seconds * 10) / 10;
    if (seconds <= (Number(latest.progress) || 0) + 0.05) return false; // 进度只前进不回退（与二改版 Math.max 一致）
    latest.progress = seconds;
    store.savedAt = Date.now();
    playbackHistoryWrite();
    return true;
  } catch (e) {
    try { console.warn('[playback-history] progress capture failed:', e); } catch (e2) { }
    return false;
  }
}

// 13-playback-start-audio.js 的切歌 / 媒体事件钩子（不要求正在播放）
function flushPlaybackHistoryProgress(reason) {
  try {
    if (playbackHistoryCaptureProgress()) {
      playbackHistoryUpdateLatestRowDom();
      return true;
    }
  } catch (e) { }
  return false;
}

function playbackHistoryProgressTick() {
  try {
    if (!playbackHistoryPlayingNow()) return;
    if (playbackHistoryCaptureProgress()) playbackHistoryUpdateLatestRowDom();
  } catch (e) { }
}

function playbackHistoryEnsureTicker() {
  if (playbackHistoryProgressTimer) return;
  playbackHistoryProgressTimer = setInterval(playbackHistoryProgressTick, PLAYBACK_HISTORY_PROGRESS_TICK_MS);
}

function bindPlaybackHistoryMediaEvents() {
  if (playbackHistoryMediaBound || typeof document === 'undefined') return;
  playbackHistoryMediaBound = true;
  var handler = function (ev) {
    try {
      var target = ev && ev.target;
      if (!target || typeof audio === 'undefined' || target !== audio) return;
      var type = ev.type;
      if (type === 'play' || type === 'playing') {
        playbackHistoryEnsureTicker();
        return;
      }
      if (type === 'pause' || type === 'ended' || type === 'seeked') {
        // 切歌时 playQueueAt 会先递增 trackSwitchToken 再暂停旧音源，旧音源的迟到事件不落盘
        if (target.__mineradioTrackSwitchToken !== trackSwitchToken) return;
        flushPlaybackHistoryProgress('media-' + type);
      }
    } catch (e) { }
  };
  ['play', 'playing', 'pause', 'ended', 'seeked'].forEach(function (type) {
    document.addEventListener(type, handler, true);
  });
}

// ---------------------------------------------------------------------------
// 展示
// ---------------------------------------------------------------------------

function playbackHistoryFormatRelativeTime(ts) {
  ts = Number(ts) || 0;
  if (!ts) return '';
  var diff = Date.now() - ts;
  if (diff < 0) diff = 0;
  if (diff < 60000) return playbackHistoryText('playback_history_just_now', '刚刚');
  if (diff < 3600000) return playbackHistoryText('playback_history_minutes_ago', '{n} 分钟前', { n: Math.floor(diff / 60000) });
  if (diff < 86400000) return playbackHistoryText('playback_history_hours_ago', '{n} 小时前', { n: Math.floor(diff / 3600000) });
  if (diff < 2592000000) return playbackHistoryText('playback_history_days_ago', '{n} 天前', { n: Math.floor(diff / 86400000) });
  var d = new Date(ts);
  return playbackHistoryText('playback_history_month_day', '{m}月{d}日', { m: d.getMonth() + 1, d: d.getDate() });
}

function playbackHistoryFormatProgress(sec) {
  var value = Math.max(0, Math.round(Number(sec) || 0));
  try {
    if (typeof formatProgramTime === 'function') {
      var text = formatProgramTime(value);
      if (text) return String(text);
    }
  } catch (e) { }
  var m = Math.floor(value / 60);
  var s = value % 60;
  return m + ':' + (s < 10 ? '0' : '') + s;
}

function playbackHistoryEntryCover(entry) {
  var song = entry && entry.song;
  if (!song) return '';
  try {
    if (typeof hydrateCustomCover === 'function') song = hydrateCustomCover(Object.assign({}, song));
    if (typeof songCoverSrc === 'function') {
      var src = songCoverSrc(song, 200);
      if (src) return src;
    }
  } catch (e) { }
  var raw = song.cover || song.picUrl || '';
  if (!raw) return '';
  try {
    if (typeof coverUrlWithSize === 'function') return coverUrlWithSize(raw, 200) || raw;
  } catch (e2) { }
  return raw;
}

function playbackHistoryEntrySubText(entry) {
  var artist = playbackHistorySongArtist(entry && entry.song);
  var progress = Number(entry && entry.progress) || 0;
  if (progress >= 1) {
    return playbackHistoryText('playback_history_item_played_to', '{artist} · 播至 {time}', { artist: artist, time: playbackHistoryFormatProgress(progress) });
  }
  return artist;
}

function playbackHistoryEntryTitle(entry) {
  var progress = Number(entry && entry.progress) || 0;
  if (progress >= 1) {
    return playbackHistoryText('playback_history_item_title_resume', '从 {time} 继续播放', { time: playbackHistoryFormatProgress(progress) });
  }
  return playbackHistoryText('playback_history_item_title_play', '播放 {name}', { name: playbackHistorySongName(entry && entry.song) });
}

function playbackHistoryUpdateLatestRowDom() {
  if (typeof document === 'undefined') return;
  try {
    var list = document.getElementById('playback-history-list');
    if (!list) return;
    var first = list.querySelector('.playback-history-item[data-history-index="0"]');
    if (!first) return;
    var store = playbackHistoryRead();
    var latest = store.entries[0];
    if (!latest) return;
    var nameEl = first.querySelector('.playback-history-name');
    if (nameEl) nameEl.textContent = playbackHistorySongName(latest.song);
    var subEl = first.querySelector('.playback-history-sub');
    if (subEl) subEl.textContent = playbackHistoryEntrySubText(latest);
    var timeEl = first.querySelector('.playback-history-time');
    if (timeEl) timeEl.textContent = playbackHistoryFormatRelativeTime(latest.time);
    first.title = playbackHistoryEntryTitle(latest);
  } catch (e) { }
}

function playbackHistoryRender() {
  if (typeof document === 'undefined') return;
  try {
    var list = document.getElementById('playback-history-list');
    var restoreBtn = document.getElementById('playback-history-restore-btn');
    var store = playbackHistoryRead();
    var entries = store.entries || [];
    if (restoreBtn) restoreBtn.disabled = entries.length === 0;
    if (!list) return;
    while (list.firstChild) list.removeChild(list.firstChild);
    if (!entries.length) {
      var empty = document.createElement('div');
      empty.className = 'playback-history-empty';
      empty.textContent = playbackHistoryText('playback_history_empty', '暂无播放记录');
      list.appendChild(empty);
      return;
    }
    entries.forEach(function (entry, index) {
      var item = document.createElement('button');
      item.type = 'button';
      item.className = 'playback-history-item';
      item.setAttribute('data-history-index', String(index));
      item.title = playbackHistoryEntryTitle(entry);

      var cover = document.createElement('div');
      cover.className = 'playback-history-cover';
      var note = document.createElement('span');
      note.className = 'playback-history-note';
      note.textContent = '♪';
      var coverSrc = playbackHistoryEntryCover(entry);
      if (coverSrc) {
        var img = document.createElement('img');
        img.src = coverSrc;
        img.alt = '';
        img.loading = 'lazy';
        img.draggable = false;
        img.addEventListener('error', function () {
          img.style.display = 'none';
          if (cover.firstChild === img) cover.insertBefore(note, img);
        });
        cover.appendChild(img);
      } else {
        cover.appendChild(note);
      }

      var meta = document.createElement('div');
      meta.className = 'playback-history-meta';
      var name = document.createElement('div');
      name.className = 'playback-history-name';
      name.textContent = playbackHistorySongName(entry.song);
      var sub = document.createElement('div');
      sub.className = 'playback-history-sub';
      sub.textContent = playbackHistoryEntrySubText(entry);
      meta.appendChild(name);
      meta.appendChild(sub);

      var timeEl = document.createElement('div');
      timeEl.className = 'playback-history-time';
      timeEl.textContent = playbackHistoryFormatRelativeTime(entry.time);

      item.appendChild(cover);
      item.appendChild(meta);
      item.appendChild(timeEl);
      item.addEventListener('click', function (ev) {
        if (ev) { try { ev.stopPropagation(); } catch (e) { } }
        restorePlaybackHistoryEntry(entry);
      });
      list.appendChild(item);
    });
  } catch (e) {
    try { console.warn('[playback-history] render failed:', e); } catch (e2) { }
  }
}

function playbackHistoryApplyStaticText() {
  if (typeof document === 'undefined') return;
  try {
    var entryAria = playbackHistoryText('playback_history_entry_aria', '最近播放');
    var btn = document.getElementById('playback-history-btn');
    if (btn) {
      btn.setAttribute('aria-label', entryAria);
      btn.setAttribute('title', entryAria);
    }
    var pop = document.getElementById('playback-history-popover');
    if (pop) pop.setAttribute('aria-label', entryAria);
    var title = document.getElementById('playback-history-title');
    if (title) title.textContent = playbackHistoryText('playback_history_title', '最近播放');
    var restoreBtn = document.getElementById('playback-history-restore-btn');
    if (restoreBtn) {
      restoreBtn.textContent = playbackHistoryText('playback_history_restore_latest', '恢复上次播放');
      restoreBtn.title = playbackHistoryText('playback_history_restore_latest_title', '一键恢复最近播放的歌曲与进度');
    }
    var clearBtn = document.getElementById('playback-history-clear-btn');
    if (clearBtn) {
      clearBtn.textContent = playbackHistoryText('playback_history_clear', '清空');
      clearBtn.title = playbackHistoryText('playback_history_clear_title', '清空全部播放历史');
    }
  } catch (e) { }
}

// ---------------------------------------------------------------------------
// 续播
// ---------------------------------------------------------------------------

function playbackHistoryFindLocalSong(song) {
  var lib = null;
  try {
    if (typeof persistentLocalLibraryTracks !== 'undefined' && Array.isArray(persistentLocalLibraryTracks)) lib = persistentLocalLibraryTracks;
  } catch (e) { lib = null; }
  if (!lib || !lib.length || !song) return null;
  var wantId = String(song.localFileId || '').replace(/^local:/, '');
  var wantKey = String(song.localKey || '').replace(/^local:/, '');
  var wantName = String(song.name || song.title || wantId || wantKey || '').replace(/^local:/, '');
  for (var i = 0; i < lib.length; i++) {
    var track = lib[i];
    if (!track || !track.localUrl) continue;
    var tid = String(track.localFileId || '').replace(/^local:/, '');
    var tkey = String(track.localKey || '').replace(/^local:/, '');
    if (wantId && tid && wantId === tid) return track;
    if (wantKey && tkey && wantKey === tkey) return track;
    if (wantName && (tkey === wantName || tid === wantName)) return track;
  }
  return null;
}

function playbackHistoryPanelOpen() {
  if (typeof document === 'undefined') return false;
  var wrap = document.getElementById('playback-history-control');
  return !!(wrap && wrap.classList.contains('open'));
}

function playbackHistoryStopOpenWatch() {
  if (playbackHistoryOpenTimer) {
    clearInterval(playbackHistoryOpenTimer);
    playbackHistoryOpenTimer = null;
  }
}

function playbackHistoryStartOpenWatch() {
  playbackHistoryStopOpenWatch();
  playbackHistoryOpenTimer = setInterval(function () {
    if (!playbackHistoryPanelOpen()) { playbackHistoryStopOpenWatch(); return; }
    var btn = document.getElementById('playback-history-btn');
    if (!btn) { closePlaybackHistoryPanel(); return; }
    var rect = btn.getBoundingClientRect();
    var vw = window.innerWidth || 0;
    var vh = window.innerHeight || 0;
    // 歌单面板被关掉 / 按钮滚出视口时，挂在 body 上的弹层也要跟着收掉
    if (!(rect.width > 0 && rect.height > 0) || rect.right <= 0 || rect.bottom <= 0 || rect.top >= vh || rect.left >= vw) {
      closePlaybackHistoryPanel();
      return;
    }
    playbackHistoryPositionPopover();
  }, 250);
}

function playbackHistoryPositionPopover() {
  if (typeof document === 'undefined') return;
  var btn = document.getElementById('playback-history-btn');
  var pop = document.getElementById('playback-history-popover');
  if (!btn || !pop) return;
  var rect = btn.getBoundingClientRect();
  var vw = window.innerWidth || document.documentElement.clientWidth || 1024;
  var vh = window.innerHeight || document.documentElement.clientHeight || 768;
  var width = Math.min(300, Math.max(200, vw - 16));
  // 按钮在左侧歌单面板里时，弹层贴着面板右侧打开（不盖住歌单列表）；放不下再退回按钮右对齐。
  var panel = btn.closest ? btn.closest('#playlist-panel') : null;
  var panelRect = panel ? panel.getBoundingClientRect() : null;
  if (panelRect && panelRect.width > 0 && panelRect.right > 0 && panelRect.right + 10 + width <= vw - 8) {
    pop.style.width = width + 'px';
    pop.style.left = Math.round(panelRect.right + 10) + 'px';
    pop.style.right = 'auto';
    pop.style.bottom = 'auto';
    pop.style.top = Math.round(rect.top - 4) + 'px';
    pop.style.maxHeight = Math.round(Math.max(140, Math.min(430, vh - rect.top - 12))) + 'px';
    return;
  }
  var left = rect.right - width;
  if (left < 8) left = 8;
  if (left + width > vw - 8) left = Math.max(8, vw - width - 8);
  pop.style.width = width + 'px';
  pop.style.left = Math.round(left) + 'px';
  pop.style.right = 'auto';
  var spaceBelow = vh - rect.bottom - 16;
  var spaceAbove = rect.top - 16;
  if (spaceBelow < 180 && spaceAbove > spaceBelow) {
    pop.style.top = 'auto';
    pop.style.bottom = Math.round(vh - rect.top + 8) + 'px';
    pop.style.maxHeight = Math.round(Math.max(140, Math.min(430, spaceAbove))) + 'px';
  } else {
    pop.style.bottom = 'auto';
    pop.style.top = Math.round(rect.bottom + 8) + 'px';
    pop.style.maxHeight = Math.round(Math.max(140, Math.min(430, spaceBelow))) + 'px';
  }
}

function closePlaybackHistoryPanel() {
  if (typeof document === 'undefined') return;
  var wrap = document.getElementById('playback-history-control');
  if (wrap) wrap.classList.remove('open');
  var pop = document.getElementById('playback-history-popover');
  if (pop) {
    pop.classList.remove('open');
    pop.setAttribute('aria-hidden', 'true');
  }
  var btn = document.getElementById('playback-history-btn');
  if (btn) btn.setAttribute('aria-expanded', 'false');
  playbackHistoryStopOpenWatch();
}

function togglePlaybackHistoryPanel(ev) {
  if (ev) { try { ev.stopPropagation(); } catch (e) { } }
  if (typeof document === 'undefined') return;
  var wrap = document.getElementById('playback-history-control');
  if (!wrap) return;
  if (wrap.classList.contains('open')) {
    closePlaybackHistoryPanel();
    return;
  }
  try { if (typeof closeVolumePanel === 'function') closeVolumePanel(true); } catch (e2) { }
  playbackHistoryApplyStaticText();
  playbackHistoryRender();
  wrap.classList.add('open');
  var pop = document.getElementById('playback-history-popover');
  if (pop) {
    pop.classList.add('open');
    pop.setAttribute('aria-hidden', 'false');
  }
  var btn = document.getElementById('playback-history-btn');
  if (btn) btn.setAttribute('aria-expanded', 'true');
  playbackHistoryPositionPopover();
  playbackHistoryStartOpenWatch();
}

function restorePlaybackHistoryEntry(entry) {
  if (!entry || !entry.song || typeof entry.song !== 'object') return false;
  try {
    if (typeof playQueue === 'undefined' || !Array.isArray(playQueue)) return false;
    var song = Object.assign({}, entry.song);
    var targetKey = entry.key || playbackHistorySongKey(song);
    var idx = -1;
    for (var i = 0; i < playQueue.length; i++) {
      if (playQueue[i] && playbackHistorySongKey(playQueue[i]) === targetKey) { idx = i; break; }
    }
    if (playbackHistoryIsLocalSong(song)) {
      var fresh = playbackHistoryFindLocalSong(song);
      var resolvedUrl = (fresh && fresh.localUrl) || (idx >= 0 && playQueue[idx] && playQueue[idx].localUrl) || song.localUrl || '';
      if (!resolvedUrl) {
        if (typeof showToast === 'function') showToast(playbackHistoryText('playback_history_local_reimport', '上次播放的是本地文件，请重新导入后继续'));
        closePlaybackHistoryPanel();
        return false;
      }
      song.localUrl = resolvedUrl;
      if (idx >= 0 && playQueue[idx] && playQueue[idx].localUrl !== resolvedUrl) playQueue[idx].localUrl = resolvedUrl;
    }
    try { if (typeof hydrateCustomCover === 'function') song = hydrateCustomCover(song); } catch (e2) { }
    if (idx < 0) {
      playQueue.push(song);
      idx = playQueue.length - 1;
    }
    var resumeAt = playbackHistoryClampProgress(entry.progress, song);
    var pending = { key: targetKey, at: resumeAt };
    playbackHistoryPendingResumeAt = pending;
    var songName = playbackHistorySongName(song);
    var progressText = playbackHistoryFormatProgress(resumeAt);
    var result = playQueueAt(idx, { manual: true, resumeAt: resumeAt });
    var clearPending = function () {
      if (playbackHistoryPendingResumeAt === pending) playbackHistoryPendingResumeAt = null;
    };
    if (result && typeof result.then === 'function') {
      result.then(function (ok) {
        clearPending();
        if (!ok) return;
        if (typeof showToast === 'function') {
          showToast(resumeAt > 0
            ? playbackHistoryText('playback_history_restored_with_progress', '已恢复播放：{name}（{time}）', { name: songName, time: progressText })
            : playbackHistoryText('playback_history_restored', '已开始播放：{name}', { name: songName }));
        }
      }, function () { clearPending(); });
    } else {
      clearPending();
    }
    closePlaybackHistoryPanel();
    return true;
  } catch (e) {
    playbackHistoryPendingResumeAt = null;
    try { console.warn('[playback-history] restore failed:', e); } catch (e2) { }
    return false;
  }
}

function restorePlaybackHistoryLatest() {
  try {
    var store = playbackHistoryRead();
    var latest = store.entries[0];
    if (!latest) {
      if (typeof showToast === 'function') showToast(playbackHistoryText('playback_history_empty', '暂无播放记录'));
      return false;
    }
    return restorePlaybackHistoryEntry(latest);
  } catch (e) {
    return false;
  }
}

function clearPlaybackHistory() {
  try {
    playbackHistoryCache = { version: PLAYBACK_HISTORY_VERSION, savedAt: Date.now(), entries: [] };
    playbackHistoryActiveKey = '';
    playbackHistoryPendingResumeAt = null;
    playbackHistoryWrite();
    playbackHistoryRender();
    if (typeof showToast === 'function') showToast(playbackHistoryText('playback_history_cleared', '播放历史已清空'));
    return true;
  } catch (e) {
    return false;
  }
}

// ---------------------------------------------------------------------------
// UI 注入 / 初始化
// ---------------------------------------------------------------------------

function buildPlaybackHistoryControl() {
  var existing = document.getElementById('playback-history-control');
  var existingPop = document.getElementById('playback-history-popover');
  if (existing && existingPop) return true;
  if (!document.body) return false;
  var host = document.getElementById('pl-toolbar')
    || document.querySelector('#pl-pane .queue-toolbar')
    || document.getElementById('queue-toolbar');
  if (!host) return false;
  if (!existing) {
    var wrap = document.createElement('div');
    wrap.id = 'playback-history-control';
    wrap.className = 'playback-history-control';
    var btn = document.createElement('button');
    btn.id = 'playback-history-btn';
    btn.className = 'playback-history-btn';
    btn.type = 'button';
    btn.setAttribute('aria-haspopup', 'dialog');
    btn.setAttribute('aria-controls', 'playback-history-popover');
    btn.setAttribute('aria-expanded', 'false');
    btn.innerHTML = PLAYBACK_HISTORY_BTN_SVG;
    btn.addEventListener('click', togglePlaybackHistoryPanel);
    wrap.appendChild(btn);
    host.appendChild(wrap);
  }
  if (!existingPop) {
    var pop = document.createElement('div');
    pop.id = 'playback-history-popover';
    pop.className = 'playback-history-popover';
    pop.setAttribute('role', 'dialog');
    pop.setAttribute('aria-hidden', 'true');
    var head = document.createElement('div');
    head.className = 'playback-history-head';
    var title = document.createElement('span');
    title.id = 'playback-history-title';
    title.className = 'playback-history-title';
    var actions = document.createElement('div');
    actions.className = 'playback-history-actions';
    var restoreBtn = document.createElement('button');
    restoreBtn.id = 'playback-history-restore-btn';
    restoreBtn.className = 'playback-history-action';
    restoreBtn.type = 'button';
    restoreBtn.addEventListener('click', function (ev) {
      if (ev) ev.stopPropagation();
      restorePlaybackHistoryLatest();
    });
    var clearBtn = document.createElement('button');
    clearBtn.id = 'playback-history-clear-btn';
    clearBtn.className = 'playback-history-action';
    clearBtn.type = 'button';
    clearBtn.addEventListener('click', function (ev) {
      if (ev) ev.stopPropagation();
      clearPlaybackHistory();
    });
    actions.appendChild(restoreBtn);
    actions.appendChild(clearBtn);
    head.appendChild(title);
    head.appendChild(actions);
    var list = document.createElement('div');
    list.id = 'playback-history-list';
    list.className = 'playback-history-list';
    pop.appendChild(head);
    pop.appendChild(list);
    pop.addEventListener('click', function (ev) { if (ev) ev.stopPropagation(); });
    document.body.appendChild(pop);
  }
  playbackHistoryApplyStaticText();
  playbackHistoryRender();
  return true;
}

function bindPlaybackHistoryDismiss() {
  if (typeof document === 'undefined' || document._mineradioPlaybackHistoryDismissBound) return;
  document._mineradioPlaybackHistoryDismissBound = true;
  document.addEventListener('pointerdown', function (ev) {
    var wrap = document.getElementById('playback-history-control');
    if (!wrap || !wrap.classList.contains('open')) return;
    var pop = document.getElementById('playback-history-popover');
    var target = ev && ev.target;
    if (target && (wrap.contains(target) || (pop && pop.contains(target)))) return;
    closePlaybackHistoryPanel();
  }, true);
  document.addEventListener('keydown', function (ev) {
    if (!ev || ev.key !== 'Escape') return;
    if (playbackHistoryPanelOpen()) closePlaybackHistoryPanel();
  }, true);
}

function hookPlaybackHistoryI18n() {
  if (playbackHistoryI18nHooked) return;
  playbackHistoryI18nHooked = true;
  try {
    if (typeof window !== 'undefined' && window.MineradioI18n && typeof window.MineradioI18n.onLanguageChange === 'function') {
      window.MineradioI18n.onLanguageChange(function () {
        playbackHistoryApplyStaticText();
        playbackHistoryRender();
      });
    }
  } catch (e) { }
}

function initPlaybackHistory() {
  playbackHistoryEnsureTicker();
  bindPlaybackHistoryMediaEvents();
  bindPlaybackHistoryDismiss();
  hookPlaybackHistoryI18n();
  var built = false;
  try { built = buildPlaybackHistoryControl(); } catch (e) { built = false; }
  if (!built && playbackHistoryInitRetries < 20) {
    playbackHistoryInitRetries += 1;
    setTimeout(initPlaybackHistory, 400);
    return false;
  }
  if (built) {
    if (!playbackHistoryGlobalHooksBound) {
      playbackHistoryGlobalHooksBound = true;
      try {
        window.addEventListener('resize', function () { if (playbackHistoryPanelOpen()) playbackHistoryPositionPopover(); });
        document.addEventListener('scroll', function () { if (playbackHistoryPanelOpen()) playbackHistoryPositionPopover(); }, true);
      } catch (e2) { }
    }
    playbackHistoryApplyStaticText();
    playbackHistoryRender();
  }
  return built;
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initPlaybackHistory);
  } else {
    initPlaybackHistory();
  }
}
if (typeof window !== 'undefined') window.initPlaybackHistory = initPlaybackHistory;
