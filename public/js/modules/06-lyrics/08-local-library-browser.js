// ============================================================================
// 08-local-library-browser.js — 本地歌单（M3U / M3U8 / PLS 导入）+ 队列导出 M3U
//                               + 本地音乐库浏览器（P2-3 m3u-ui）
//
// 职责（全部自注入，不要求 index.html 改动）：
//   1. 上传面板追加「导入本地歌单」「本地音乐库」两个入口按钮；
//   2. 队列工具栏追加「导出 M3U」按钮（导出当前播放队列）；
//   3. 拖拽 .m3u/.m3u8/.pls 到窗口时，从 Tauri 拖放事件里读回绝对路径再走桥导入；
//   4. 本地音乐库浮层：全部 / 专辑 / 艺人 / 文件夹（读本地曲库）+ 本地歌单
//      （多歌单、新建 / 重命名 / 删除 / 加歌 / 移出 / 点播 / 加入队列）。
//
// 桥接口（契约 D:\Temp\mr-port\contracts\local-playlists.md）：
//   window.desktopWindow.importLocalPlaylistFiles(paths?)  → 返回 { ok, canceled?, error?, library, playlists }
//   window.desktopWindow.exportLocalQueueAsM3u(payload?)   → 返回 { ok, canceled?, path, written, skipped, error? }
// 本地歌单持久化：localStorage['mineradio-local-playlists-v1']
//   { version: 1, activeId: 'lp_...' | null, playlists: [ { id, kind, name, source, tracks, createdAt, updatedAt } ] }
//
// i18n：只写中文 key 到 D:\Temp\mr-port\i18n\local-playlists.json；运行时优先读
//       window.MineradioI18n.t(key)，未命中用本文件内中文 fallback（同样带 {占位}）。
// 自测钩子：window.MineradioLocalPlaylists（见文件尾）。
// ============================================================================

(function () {
  'use strict';

  var LOCAL_PLAYLISTS_STORAGE_KEY = 'mineradio-local-playlists-v1';
  var PLAYLIST_UPLOAD_EXT_RE = /\.(m3u8?|pls)$/i;

  // ---------------------------------------------------------------------------
  // i18n 文本助手（与 queue-extras 同风格：dict 未命中时回退中文 fallback）
  // ---------------------------------------------------------------------------
  function localPlaylistText(key, fallback, params) {
    var i18n = (typeof window !== 'undefined' && window.MineradioI18n) || null;
    var text = i18n && typeof i18n.t === 'function' ? i18n.t(key, params) : '';
    if (text && text !== key) {
      if (params && typeof params === 'object') {
        Object.keys(params).forEach(function (field) {
          text = String(text).split('{' + field + '}').join(String(params[field]));
        });
      }
      return String(text);
    }
    if (fallback == null) return key;
    var out = String(fallback);
    if (params && typeof params === 'object') {
      Object.keys(params).forEach(function (field) {
        out = out.split('{' + field + '}').join(String(params[field]));
      });
    }
    return out;
  }

  function localPlaylistToast(message) {
    if (!message) return;
    if (typeof showToast === 'function') {
      try { showToast(message); return; } catch (_) {}
    }
    if (typeof console !== 'undefined' && console && typeof console.log === 'function') {
      console.log('[local-playlists] ' + message);
    }
  }

  function localPlaylistEsc(value) {
    if (typeof escHtml === 'function') {
      try { return escHtml(value == null ? '' : String(value)); } catch (_) {}
    }
    return String(value == null ? '' : value)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  // ---------------------------------------------------------------------------
  // 路径 / 标识 / 时间小工具
  // ---------------------------------------------------------------------------
  function localPlaylistBaseName(p) {
    var s = String(p == null ? '' : p);
    var idx = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'));
    return idx >= 0 ? s.slice(idx + 1) : s;
  }

  function localPlaylistStripPlaylistExt(name) {
    return String(name == null ? '' : name).replace(/\.(m3u8?|pls)$/i, '');
  }

  function localPlaylistNewId(prefix) {
    var rand = '';
    try { rand = Math.random().toString(36).slice(2, 8); } catch (_) { rand = 'x'; }
    return String(prefix || 'lp') + '_' + Date.now().toString(36) + rand;
  }

  function localPlaylistPathCompareKey(p) {
    return String(p == null ? '' : p).trim().replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
  }

  function localPlaylistFormatDuration(seconds) {
    var total = Math.round(Number(seconds) || 0);
    if (!isFinite(total) || total <= 0) return '';
    var h = Math.floor(total / 3600);
    var m = Math.floor((total % 3600) / 60);
    var s = total % 60;
    var ss = s < 10 ? '0' + s : String(s);
    if (h > 0) return h + ':' + (m < 10 ? '0' + m : m) + ':' + ss;
    return m + ':' + ss;
  }

  function localPlaylistSongIdentity(song) {
    if (!song || typeof song !== 'object') return '';
    var raw = String(song.localFileId || song.localKey || song.trackId || song.id || '').trim();
    return raw.replace(/^local:/i, '').toLowerCase();
  }

  function localPlaylistTrackRefKey(ref) {
    if (!ref || typeof ref !== 'object') return '';
    if (ref.localFileId) return 'local:' + String(ref.localFileId).toLowerCase();
    if (ref.trackId) return 'id:' + String(ref.trackId).toLowerCase();
    if (ref.path) return 'path:' + String(ref.path).toLowerCase();
    if (ref.localUrl) return 'url:' + String(ref.localUrl);
    return 'any:' + String(ref.name || ref.title || '') + '|' + String(ref.artist || '');
  }

  function localPlaylistDedupeTrackRefs(tracks) {
    var seen = {};
    var out = [];
    (Array.isArray(tracks) ? tracks : []).forEach(function (ref) {
      var key = localPlaylistTrackRefKey(ref);
      if (!key || seen[key]) return;
      seen[key] = true;
      out.push(ref);
    });
    return out;
  }

  // ---------------------------------------------------------------------------
  // 本地歌单存储（localStorage['mineradio-local-playlists-v1']）
  // ---------------------------------------------------------------------------
  function localPlaylistEmptyState() {
    return { version: 1, activeId: null, playlists: [] };
  }

  function localPlaylistNormalizeSource(raw) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
    var out = {};
    if (raw.file != null) out.file = String(raw.file);
    if (raw.format != null) out.format = String(raw.format);
    if (raw.encoding != null) out.encoding = String(raw.encoding);
    if (raw.importedAt != null) out.importedAt = Number(raw.importedAt) || 0;
    if (Array.isArray(raw.missing)) out.missing = raw.missing.slice(0, 500).map(String);
    if (Array.isArray(raw.urls)) out.urls = raw.urls.slice(0, 500).map(String);
    if (Array.isArray(raw.skipped)) {
      out.skipped = raw.skipped.slice(0, 500).map(function (item) {
        if (item && typeof item === 'object') {
          return { line: Number(item.line) || 0, value: String(item.value == null ? '' : item.value), reason: String(item.reason || '') };
        }
        return { line: 0, value: String(item), reason: '' };
      });
    }
    return Object.keys(out).length ? out : null;
  }

  // 单条曲目引用：本地曲目 { localFileId, trackId, path, title, artist, duration, inLibrary }；
  // 也兼容 fork 2.1.3 的 trackIds: string[]（迁移为带 trackId 的引用）与虚拟歌单里的在线曲目对象。
  function localPlaylistNormalizeTrackRef(raw) {
    if (typeof raw === 'string') {
      var rawId = raw.trim();
      if (!rawId) return null;
      var bare = rawId.replace(/^local:/i, '');
      return {
        localFileId: bare,
        trackId: /^local:/i.test(rawId) ? rawId : ('local:' + bare),
        path: '',
        title: '',
        artist: '',
        duration: 0,
        inLibrary: true
      };
    }
    if (!raw || typeof raw !== 'object') return null;
    var out = Object.assign({}, raw);
    var localFileId = String(raw.localFileId || '').replace(/^local:/i, '');
    var trackId = String(raw.trackId || '');
    if (!trackId && raw.id && /^local:/i.test(String(raw.id))) trackId = String(raw.id);
    if (!localFileId && /^local:/i.test(trackId)) localFileId = trackId.replace(/^local:/i, '');
    if (!localFileId && raw.localKey) localFileId = String(raw.localKey).replace(/^local:/i, '');
    if (!trackId && localFileId) trackId = 'local:' + localFileId;
    if (localFileId || trackId) {
      out.localFileId = localFileId || trackId.replace(/^local:/i, '');
      out.trackId = trackId || ('local:' + localFileId);
      if (raw.path != null) out.path = String(raw.path);
      if (raw.title != null) out.title = String(raw.title);
      if (raw.artist != null) out.artist = String(raw.artist);
      if (raw.duration != null) out.duration = Math.max(0, Number(raw.duration) || 0);
      out.inLibrary = raw.inLibrary !== false;
    }
    return out;
  }

  function localPlaylistNormalizePlaylist(raw, usedIds) {
    if (!raw || typeof raw !== 'object') return null;
    var kind = raw.kind === 'virtual' ? 'virtual' : 'local';
    var name = String(raw.name == null ? '' : raw.name).trim() || localPlaylistText('local_playlist_untitled', '未命名歌单');
    var id = String(raw.id == null ? '' : raw.id).trim();
    if (!id || (usedIds && usedIds[id])) id = localPlaylistNewId(kind === 'virtual' ? 'vp' : 'lp');
    while (usedIds && usedIds[id]) id = localPlaylistNewId(kind === 'virtual' ? 'vp' : 'lp');
    if (usedIds) usedIds[id] = true;
    var createdRaw = Number(raw.createdAt);
    var updatedRaw = Number(raw.updatedAt);
    var createdAt = isFinite(createdRaw) && createdRaw > 0 ? createdRaw : Date.now();
    var updatedAt = isFinite(updatedRaw) && updatedRaw > 0 ? updatedRaw : createdAt;
    var tracks = [];
    if (Array.isArray(raw.tracks)) tracks = raw.tracks.map(localPlaylistNormalizeTrackRef).filter(Boolean);
    else if (Array.isArray(raw.trackIds)) tracks = raw.trackIds.map(localPlaylistNormalizeTrackRef).filter(Boolean);
    tracks = localPlaylistDedupeTrackRefs(tracks);
    var playlist = { id: id, kind: kind, name: name, tracks: tracks, createdAt: createdAt, updatedAt: updatedAt };
    var source = localPlaylistNormalizeSource(raw.source);
    if (source) playlist.source = source;
    return playlist;
  }

  function localPlaylistsNormalizeState(parsed) {
    var state = localPlaylistEmptyState();
    if (!parsed || typeof parsed !== 'object') return state;
    var list = Array.isArray(parsed) ? parsed : (Array.isArray(parsed.playlists) ? parsed.playlists : []);
    var usedIds = {};
    list.forEach(function (raw) {
      var playlist = localPlaylistNormalizePlaylist(raw, usedIds);
      if (playlist) state.playlists.push(playlist);
    });
    var wantedActive = parsed && typeof parsed.activeId === 'string' ? parsed.activeId : '';
    if (wantedActive && state.playlists.some(function (p) { return p.id === wantedActive; })) state.activeId = wantedActive;
    return state;
  }

  function loadLocalPlaylists() {
    try {
      if (typeof localStorage === 'undefined' || !localStorage) return localPlaylistEmptyState();
      var raw = localStorage.getItem(LOCAL_PLAYLISTS_STORAGE_KEY);
      if (!raw) return localPlaylistEmptyState();
      return localPlaylistsNormalizeState(JSON.parse(raw));
    } catch (_) {
      return localPlaylistEmptyState();
    }
  }

  function saveLocalPlaylists(state) {
    try {
      if (typeof localStorage === 'undefined' || !localStorage) return false;
      var payload = {
        version: 1,
        activeId: state && state.activeId ? state.activeId : null,
        playlists: (state && Array.isArray(state.playlists) ? state.playlists : [])
      };
      localStorage.setItem(LOCAL_PLAYLISTS_STORAGE_KEY, JSON.stringify(payload));
      return true;
    } catch (err) {
      localPlaylistToast(localPlaylistText('local_playlist_save_failed', '本地歌单保存失败（存储空间不足或被禁用）'));
      return false;
    }
  }

  function findLocalPlaylist(state, id) {
    var wanted = String(id == null ? '' : id);
    if (!wanted || !state || !Array.isArray(state.playlists)) return null;
    for (var i = 0; i < state.playlists.length; i++) {
      if (state.playlists[i] && state.playlists[i].id === wanted) return state.playlists[i];
    }
    return null;
  }

  function createLocalPlaylist(name) {
    var clean = String(name == null ? '' : name).trim();
    if (!clean) return null;
    var state = loadLocalPlaylists();
    var now = Date.now();
    var playlist = {
      id: localPlaylistNewId('lp'),
      kind: 'local',
      name: clean,
      source: { file: '', format: '', encoding: '', importedAt: now },
      tracks: [],
      createdAt: now,
      updatedAt: now
    };
    state.playlists.push(playlist);
    state.activeId = playlist.id;
    if (!saveLocalPlaylists(state)) return null;
    return playlist;
  }

  function renameLocalPlaylist(id, name) {
    var clean = String(name == null ? '' : name).trim();
    if (!clean) return false;
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, id);
    if (!playlist) return false;
    playlist.name = clean;
    playlist.updatedAt = Date.now();
    return saveLocalPlaylists(state);
  }

  function deleteLocalPlaylistById(id) {
    var state = loadLocalPlaylists();
    var idx = -1;
    for (var i = 0; i < state.playlists.length; i++) {
      if (state.playlists[i] && state.playlists[i].id === id) { idx = i; break; }
    }
    if (idx < 0) return false;
    var removed = state.playlists.splice(idx, 1)[0];
    if (state.activeId === id) state.activeId = null;
    var saved = saveLocalPlaylists(state);
    if (localLibraryBrowserPlaylistId === id) {
      localLibraryBrowserPlaylistId = '';
      localLibraryBrowserView = 'playlists';
    }
    localPlaylistToast(localPlaylistText('local_playlist_deleted', '已删除本地歌单「{name}」', { name: removed.name }));
    refreshLocalLibraryBrowser();
    return saved;
  }

  // ---------------------------------------------------------------------------
  // 本地曲库（#462 虚拟「本地曲库」节点 = persistentLocalLibraryTracks）
  // ---------------------------------------------------------------------------
  function localPlaylistLibrarySongs() {
    var source = (typeof persistentLocalLibraryTracks !== 'undefined' && Array.isArray(persistentLocalLibraryTracks)) ? persistentLocalLibraryTracks : [];
    var out = [];
    source.forEach(function (song) {
      if (!song || !song.localUrl) return;
      if (!(song.localKey || song.localFileId || song.id)) return;
      var copy = Object.assign({}, song);
      if (typeof hydrateCustomCover === 'function') {
        try { copy = hydrateCustomCover(copy) || copy; } catch (_) {}
      }
      out.push(copy);
    });
    return out;
  }

  function localPlaylistSongFromImport(raw) {
    var song = Object.assign({}, raw);
    var fileId = String(song.localFileId || song.localKey || song.id || '').replace(/^local:/i, '');
    if (!song.localKey && fileId) song.localKey = fileId;
    if (!song.localFileId && fileId) song.localFileId = fileId;
    if (!song.id && fileId) song.id = 'local:' + fileId;
    song.localMissing = false;
    if (typeof hydrateCustomCover === 'function') {
      try { song = hydrateCustomCover(song) || song; } catch (_) {}
    }
    song.localMissing = false;
    return song;
  }

  // 把 Rust 导入结果里的 library（added/updated/unchanged 的完整曲目 JSON 快照）并回本地曲库。
  function localPlaylistApplyImportLibrary(library) {
    var stats = { added: 0, updated: 0, unchanged: 0 };
    if (!library || typeof library !== 'object' || library.ok !== true) return stats;
    var added = Array.isArray(library.added) ? library.added : [];
    var updated = Array.isArray(library.updated) ? library.updated : [];
    var unchanged = Array.isArray(library.unchanged) ? library.unchanged : [];
    stats.added = added.length;
    stats.updated = updated.length;
    stats.unchanged = unchanged.length;
    var existing = (typeof persistentLocalLibraryTracks !== 'undefined' && Array.isArray(persistentLocalLibraryTracks)) ? persistentLocalLibraryTracks.slice() : [];
    function keyOf(song) {
      if (!song) return '';
      return String(song.localFileId || song.localKey || song.id || '').replace(/^local:/i, '').toLowerCase();
    }
    added.forEach(function (raw) {
      if (!raw || typeof raw !== 'object') return;
      var song = localPlaylistSongFromImport(raw);
      var key = keyOf(song);
      if (!key) return;
      for (var i = 0; i < existing.length; i++) {
        if (existing[i] && keyOf(existing[i]) === key) {
          existing[i] = Object.assign({}, existing[i], song);
          return;
        }
      }
      existing.push(song);
    });
    updated.forEach(function (raw) {
      if (!raw || typeof raw !== 'object') return;
      var song = localPlaylistSongFromImport(raw);
      var key = keyOf(song);
      if (!key) return;
      var found = false;
      for (var i = 0; i < existing.length; i++) {
        if (existing[i] && keyOf(existing[i]) === key) {
          existing[i] = Object.assign({}, existing[i], song);
          found = true;
          break;
        }
      }
      if (!found) existing.push(song);
    });
    unchanged.forEach(function (raw) {
      if (!raw || typeof raw !== 'object') return;
      var key = keyOf(raw);
      if (!key) return;
      for (var i = 0; i < existing.length; i++) {
        if (existing[i] && keyOf(existing[i]) === key) {
          existing[i].localMissing = false;
          if (!existing[i].localKey) existing[i].localKey = String(raw.localKey || key);
          break;
        }
      }
      // 曲库内存里没有但 Rust 说已存在（例如被旧的恢复逻辑过滤掉）：补回来
      var has = existing.some(function (song) { return song && keyOf(song) === key; });
      if (!has) {
        var rebuilt = Object.assign({}, raw);
        if (!rebuilt.localKey) rebuilt.localKey = String(raw.localKey || key);
        if (!rebuilt.localFileId) rebuilt.localFileId = key;
        if (!rebuilt.id) rebuilt.id = 'local:' + key;
        if (rebuilt.localUrl) existing.push(rebuilt);
      }
    });
    existing = existing.filter(function (song) {
      return song && song.localUrl && (song.localKey || song.localFileId || song.id);
    });
    var refreshed = false;
    if (typeof refreshPersistentLocalLibraryTracks === 'function') {
      try { refreshPersistentLocalLibraryTracks(); refreshed = true; } catch (err) { refreshed = false; }
    }
    if (!refreshed) {
      persistentLocalLibraryTracks = existing;
      if (typeof safeRenderQueuePanel === 'function') { try { safeRenderQueuePanel('local-playlist-import'); } catch (_) {} }
      if (typeof syncLocalLibraryPlaylistNode === 'function') { try { syncLocalLibraryPlaylistNode('local-playlist-import'); } catch (_) {} }
    }
    return stats;
  }

  // ---------------------------------------------------------------------------
  // 播放 / 入队  glue（与本地曲库既有 importLocalAudioSongs 同一套全局量）
  // ---------------------------------------------------------------------------
  function localPlaylistPlaySelection(songs, startIndex) {
    var list = (Array.isArray(songs) ? songs : []).filter(Boolean);
    if (!list.length) {
      localPlaylistToast(localPlaylistText('local_playlist_nothing_playable', '歌单里没有可播放的曲目'));
      return false;
    }
    var index = Math.max(0, Math.min(list.length - 1, Number(startIndex) || 0));
    if (typeof cloneSong === 'function') {
      try { list = list.map(function (song) { return cloneSong(song); }); } catch (_) {}
    } else {
      list = list.map(function (song) { return Object.assign({}, song); });
    }
    if (typeof playQueueAt !== 'function') {
      localPlaylistToast(localPlaylistText('local_playlist_playback_unavailable', '播放链路未就绪，请稍后重试'));
      return false;
    }
    // 与二改版 playLocalLibraryTrack 一致：起播前先收起本地库浮层（加入队列/移出等操作保持浮层打开）
    try { closeLocalMusicLibraryBrowser(); } catch (_) {}
    homeForcedOpen = false;
    homeSuppressed = false;
    if (typeof setHomeControlsLocked === 'function') { try { setHomeControlsLocked(false); } catch (_) {} }
    playQueue = list;
    currentIdx = index;
    currentLocalSong = null;
    activeRadioContext = null;
    if (typeof safeRenderQueuePanel === 'function') {
      try { safeRenderQueuePanel('local-playlist-play', { scrollCurrent: (typeof miniQueueOpen !== 'undefined' ? !!miniQueueOpen : false) }); } catch (_) {}
    }
    if (typeof safeShelfRebuild === 'function') { try { safeShelfRebuild('local-playlist-play', true); } catch (_) {} }
    if (typeof forcePlaybackControlsInteractive === 'function') { try { forcePlaybackControlsInteractive(); } catch (_) {} }
    if (typeof updateEmptyHomeVisibility === 'function') { try { updateEmptyHomeVisibility({ forceLoad: false }); } catch (_) {} }
    var song = list[index] || {};
    localPlaylistToast(localPlaylistText('local_playlist_now_playing', '正在播放：{name}', {
      name: String(song.name || song.title || '') || localPlaylistText('local_playlist_unknown_track', '未知曲目')
    }));
    var started = null;
    try { started = playQueueAt(index, { manual: true }); } catch (err) {
      console.warn('[local-playlists] playQueueAt failed', err);
      started = null;
    }
    if (started && typeof started.then === 'function') {
      started.then(function () {
        if (typeof updateEmptyHomeVisibility === 'function') {
          try { updateEmptyHomeVisibility({ forceLoad: true }); } catch (_) {}
        }
      }).catch(function (err) { console.warn('[local-playlists] playback start failed', err); });
    }
    return true;
  }

  function localPlaylistAppendToQueue(songs) {
    var list = (Array.isArray(songs) ? songs : []).filter(Boolean);
    if (!list.length) {
      localPlaylistToast(localPlaylistText('local_playlist_nothing_playable', '歌单里没有可播放的曲目'));
      return 0;
    }
    if (typeof playQueue === 'undefined' || !Array.isArray(playQueue)) {
      localPlaylistToast(localPlaylistText('local_playlist_playback_unavailable', '播放链路未就绪，请稍后重试'));
      return 0;
    }
    list.forEach(function (song) {
      var copy;
      if (typeof cloneSong === 'function') { try { copy = cloneSong(song); } catch (_) { copy = null; } }
      playQueue.push(copy || Object.assign({}, song));
    });
    if (typeof safeRenderQueuePanel === 'function') { try { safeRenderQueuePanel('local-playlist-enqueue'); } catch (_) {} }
    if (typeof safeShelfRebuild === 'function') { try { safeShelfRebuild('queue-song'); } catch (_) {} }
    if (list.length === 1) {
      localPlaylistToast(localPlaylistText('local_playlist_queued_one', '已加入播放队列：{name}', {
        name: String(list[0].name || list[0].title || '') || localPlaylistText('local_playlist_unknown_track', '未知曲目')
      }));
    } else {
      localPlaylistToast(localPlaylistText('local_playlist_queued_many', '已将 {count} 首加入播放队列', { count: list.length }));
    }
    return list.length;
  }

  // ---------------------------------------------------------------------------
  // 拖拽：Tauri 原生拖放事件（tauri://drag-drop { paths }) 缓存 → 05 的 drop
  // 监听合成假 File（只有 name，无路径）→ routeLocalPlaylistUploadFiles → 按文件名取路径。
  // bridge 的监听注册在我们之前，同一事件里先同步合成 drop，所以路径缓存要延后到
  // 定时器（宏任务）里再读。
  // ---------------------------------------------------------------------------
  var localPlaylistDroppedPaths = null;
  var localPlaylistDropListenerBound = false;

  function listenLocalPlaylistDropPaths() {
    if (localPlaylistDropListenerBound) return true;
    try {
      if (typeof window === 'undefined' || !window) return false;
      var tauri = window.__TAURI__ || null;
      var internals = (tauri && tauri.internals) || window.__TAURI_INTERNALS__ || null;
      if (!internals || typeof internals.invoke !== 'function' || typeof internals.transformCallback !== 'function') return false;
      var handlerId = internals.transformCallback(function (message) {
        try {
          var payload = message && message.payload;
          var paths = payload && Array.isArray(payload.paths) ? payload.paths : [];
          if (!paths.length) return;
          localPlaylistDroppedPaths = {
            paths: paths.filter(function (p) { return typeof p === 'string' && p; }),
            at: Date.now()
          };
        } catch (_) {}
      });
      var pending = internals.invoke('plugin:event|listen', {
        event: 'tauri://drag-drop',
        target: { kind: 'Any' },
        handler: handlerId
      });
      if (pending && typeof pending.catch === 'function') pending.catch(function () {});
      localPlaylistDropListenerBound = true;
      return true;
    } catch (_) {
      return false;
    }
  }

  function isPlaylistUploadFile(file) {
    if (!file) return false;
    var name = typeof file === 'string' ? file : file.name;
    if (typeof name !== 'string') return false;
    return PLAYLIST_UPLOAD_EXT_RE.test(name.trim());
  }

  function importDroppedPlaylistFiles(names) {
    var cache = localPlaylistDroppedPaths;
    localPlaylistDroppedPaths = null;
    var wanted = (Array.isArray(names) ? names : []).map(function (n) {
      return localPlaylistBaseName(String(n == null ? '' : n)).trim().toLowerCase();
    }).filter(Boolean);
    var paths = [];
    if (cache && Array.isArray(cache.paths) && wanted.length) {
      // 按拖入顺序对齐：同名文件各取一个尚未用掉的路径
      var used = {};
      wanted.forEach(function (name) {
        for (var i = 0; i < cache.paths.length; i++) {
          if (used[i]) continue;
          if (localPlaylistBaseName(cache.paths[i]).trim().toLowerCase() === name) {
            used[i] = true;
            paths.push(cache.paths[i]);
            break;
          }
        }
      });
    }
    if (!paths.length) {
      localPlaylistToast(localPlaylistText('local_playlist_drop_path_unavailable', '无法读取拖入歌单的路径，请点上传面板里的「导入本地歌单」选择文件'));
      return Promise.resolve({ ok: false, error: 'DROP_PATH_UNAVAILABLE', library: null, playlists: [] });
    }
    return importLocalPlaylistFilesWithFeedback(paths);
  }

  // 由 05-upload-dragdrop.js handleFiles() 在选文件/拖拽时最先调用：
  //   - 只要这堆文件全是 .m3u/.m3u8/.pls → 拦截（返回 true），走桥导入，不进音频导入；
  //   - 只要混有音频等其它文件 → 返回 false，交给既有的本地音频导入（音频优先）。
  function routeLocalPlaylistUploadFiles(files, opts) {
    var list = Array.prototype.slice.call(files || []);
    if (!list.length) return false;
    var playlistNames = [];
    var otherCount = 0;
    list.forEach(function (file) {
      if (isPlaylistUploadFile(file)) {
        var name = typeof file === 'string' ? file : file.name;
        playlistNames.push(String(name || ''));
      } else {
        otherCount += 1;
      }
    });
    if (!playlistNames.length || otherCount > 0) return false;
    var schedule = typeof setTimeout === 'function' ? setTimeout : function (fn) { fn(); return 0; };
    schedule(function () { importDroppedPlaylistFiles(playlistNames); }, 0);
    return true;
  }

  // ---------------------------------------------------------------------------
  // 导入流程（契约 §6.3）
  // ---------------------------------------------------------------------------
  // 错误码兜底中文（i18n 字典命中时优先用翻译；未接入 i18n 时也不直接露 WRITE_FAILED 之类的码）
  var LOCAL_PLAYLIST_ERROR_FALLBACK = {
    DIALOG_FAILED: '无法打开系统对话框',
    EXPORT_TASK_FAILED: '导出任务执行失败，请稍后重试',
    FILE_NOT_FOUND: '找不到文件：它可能已被移动或删除',
    FILE_TOO_LARGE: '文件过大，无法导入',
    IMPORT_TASK_FAILED: '导入任务执行失败，请稍后重试',
    INVALID_EXPORT_PATH: '导出路径无效',
    NOT_A_FILE: '不是普通文件',
    NOT_ABSOLUTE: '需要绝对路径',
    NOT_AUDIO: '不是可识别的音频文件',
    NO_PLAYLIST_FILES: '没有可导入的歌单文件',
    NO_TRACKS: '播放队列中没有可导出的曲目',
    PLAYLIST_IMPORT_FAILED: '导入歌单失败，请稍后重试',
    READ_FAILED: '读取文件失败',
    TOO_MANY_FILES: '文件数量超过上限',
    TOO_MANY_TRACKS: '曲目数量超过上限',
    UNREADABLE: '文件无法读取',
    UNSUPPORTED_PLAYLIST_FORMAT: '不支持的歌单格式（仅支持 M3U / M3U8 / PLS）',
    WRITE_FAILED: '写入文件失败'
  };

  function localPlaylistErrorText(code, fallback) {
    var raw = String(code == null ? '' : code).trim();
    if (!raw) return fallback || localPlaylistText('local_playlist_unknown_error', '未知错误');
    var key = 'local_playlist_error_' + raw;
    var builtin = Object.prototype.hasOwnProperty.call(LOCAL_PLAYLIST_ERROR_FALLBACK, raw) ? LOCAL_PLAYLIST_ERROR_FALLBACK[raw] : '';
    var text = localPlaylistText(key, builtin || null);
    if (text && text !== key) return text;
    return fallback || raw;
  }

  function localPlaylistTrackFromEntry(entry) {
    if (!entry || typeof entry !== 'object') return null;
    var localFileId = String(entry.localFileId || '').replace(/^local:/i, '');
    var trackId = String(entry.trackId || (localFileId ? 'local:' + localFileId : ''));
    if (!localFileId && /^local:/i.test(trackId)) localFileId = trackId.replace(/^local:/i, '');
    if (!localFileId && !trackId) return null;
    return {
      localFileId: localFileId,
      trackId: trackId || ('local:' + localFileId),
      path: String(entry.path || ''),
      title: String(entry.title || localPlaylistBaseName(entry.path || '') || ''),
      artist: String(entry.artist || ''),
      duration: Number(entry.duration) || 0,
      inLibrary: entry.inLibrary !== false
    };
  }

  function localPlaylistMergeImportPlaylists(parsedPlaylists) {
    var state = loadLocalPlaylists();
    var merged = { imported: 0, updated: 0, failed: [], last: null, foundTracks: 0 };
    var now = Date.now();
    (Array.isArray(parsedPlaylists) ? parsedPlaylists : []).forEach(function (item) {
      if (!item || typeof item !== 'object') return;
      // Rust 实际返回（契约 §2）：{ path, entries, urls:[{url,...}], skipped:[{value,reason,...}] }；
      // 同时兼容 sourcePath / tracks 别名（自测与旧数据）。
      var sourcePath = String(item.sourcePath || item.file || item.path || '').trim();
      var fileName = sourcePath ? localPlaylistBaseName(sourcePath) : '';
      if (item.ok === false) {
        merged.failed.push({
          file: fileName || String(item.name || '') || localPlaylistText('local_playlist_unnamed_file', '未命名文件'),
          error: String(item.error || ''),
          message: String(item.message || '')
        });
        return;
      }
      if (item.canceled === true) return;
      var tracks = [];
      var rawEntries = Array.isArray(item.entries) ? item.entries : (Array.isArray(item.tracks) ? item.tracks : []);
      tracks = rawEntries.map(localPlaylistTrackFromEntry).filter(Boolean);
      tracks = localPlaylistDedupeTrackRefs(tracks);
      merged.foundTracks += tracks.length;
      var source = {
        file: sourcePath,
        format: String(item.format || ''),
        encoding: String(item.encoding || ''),
        importedAt: Number(item.importedAt) || now
      };
      if (Array.isArray(item.missing) && item.missing.length) source.missing = item.missing.slice(0, 500).map(function (m) {
        return (m && typeof m === 'object') ? { path: String(m.path || ''), reason: String(m.reason || '') } : String(m);
      });
      if (Array.isArray(item.urls) && item.urls.length) source.urls = item.urls.slice(0, 500).map(function (u) {
        if (u && typeof u === 'object') return String(u.url || '');
        return String(u);
      }).filter(Boolean);
      if (Array.isArray(item.skipped) && item.skipped.length) source.skipped = item.skipped.slice(0, 500).map(function (s) {
        if (s && typeof s === 'object') {
          return { line: Number(s.line) || 0, value: String(s.value == null ? '' : s.value), reason: String(s.reason || '') };
        }
        return { line: 0, value: String(s), reason: '' };
      });
      var existing = null;
      if (sourcePath) {
        var wantedPath = localPlaylistPathCompareKey(sourcePath);
        for (var i = 0; i < state.playlists.length; i++) {
          var candidate = state.playlists[i];
          if (candidate && candidate.kind === 'local' && candidate.source && candidate.source.file &&
              localPlaylistPathCompareKey(candidate.source.file) === wantedPath) {
            existing = candidate;
            break;
          }
        }
      }
      var parsedName = String(item.playlistName || localPlaylistStripPlaylistExt(String(item.name || '').trim()) || '').trim();
      if (existing) {
        existing.source = source;
        existing.tracks = tracks;
        existing.updatedAt = now;
        merged.updated += 1;
        merged.last = existing;
      } else {
        var name = parsedName || localPlaylistStripPlaylistExt(fileName) || localPlaylistText('local_playlist_untitled', '未命名歌单');
        var playlist = {
          id: localPlaylistNewId('lp'),
          kind: 'local',
          name: name,
          source: source,
          tracks: tracks,
          createdAt: now,
          updatedAt: now
        };
        state.playlists.push(playlist);
        merged.imported += 1;
        merged.last = playlist;
      }
    });
    if (merged.last) state.activeId = merged.last.id;
    if (merged.imported || merged.updated) saveLocalPlaylists(state);
    return merged;
  }

  function localPlaylistImportIssuesText(state) {
    // state: { missing, urls, skipped } 数字
    var parts = [];
    if (state.missing > 0) parts.push(localPlaylistText('local_playlist_import_issue_missing', '缺失 {count} 首', { count: state.missing }));
    if (state.urls > 0) parts.push(localPlaylistText('local_playlist_import_issue_urls', '网络地址 {count} 个未导入', { count: state.urls }));
    if (state.skipped > 0) parts.push(localPlaylistText('local_playlist_import_issue_skipped', '忽略 {count} 条', { count: state.skipped }));
    return parts.join('、');
  }

  function localPlaylistShowImportSummary(merged, parsedPlaylists, libraryStats) {
    var list = Array.isArray(parsedPlaylists) ? parsedPlaylists : [];
    var addedCount = libraryStats && libraryStats.added ? libraryStats.added : 0;
    var existingCount = libraryStats ? ((libraryStats.updated || 0) + (libraryStats.unchanged || 0)) : 0;
    var missingCount = 0, urlCount = 0, skippedCount = 0;
    list.forEach(function (item) {
      if (!item || typeof item !== 'object') return;
      if (Array.isArray(item.missing)) missingCount += item.missing.length;
      if (Array.isArray(item.urls)) urlCount += item.urls.length;
      if (Array.isArray(item.skipped)) skippedCount += item.skipped.length;
    });
    var totalOk = merged.imported + merged.updated;
    if (totalOk > 0) {
      if (totalOk === 1 && merged.last) {
        var okKey = merged.imported > 0 ? 'local_playlist_imported_ok' : 'local_playlist_imported_updated_ok';
        var okFallback = merged.imported > 0
          ? '已导入歌单「{name}」：本地曲库新增 {added} 首，已存在 {existing} 首'
          : '已更新歌单「{name}」：本地曲库新增 {added} 首，已存在 {existing} 首';
        localPlaylistToast(localPlaylistText(okKey, okFallback, {
          name: merged.last.name, added: addedCount, existing: existingCount
        }));
      } else {
        localPlaylistToast(localPlaylistText('local_playlist_imported_multi', '已导入 {count} 个本地歌单：本地曲库新增 {added} 首，已存在 {existing} 首', {
          count: totalOk, added: addedCount, existing: existingCount
        }));
      }
    }
    var issuesText = localPlaylistImportIssuesText({ missing: missingCount, urls: urlCount, skipped: skippedCount });
    var schedule = typeof setTimeout === 'function' ? setTimeout : function (fn) { fn(); return 0; };
    if (merged.failed.length) {
      var first = merged.failed[0];
      var reason = localPlaylistErrorText(first.error, first.message);
      var failText = merged.failed.length === 1
        ? localPlaylistText('local_playlist_import_failed_reason', '导入歌单失败：{reason}', { reason: reason })
        : localPlaylistText('local_playlist_import_failed_files', '{count} 个文件导入失败：{reason}', { count: merged.failed.length, reason: reason });
      if (totalOk > 0) schedule(function () { localPlaylistToast(failText); }, 1400);
      else localPlaylistToast(failText);
    }
    if (issuesText) {
      var issueMsg = localPlaylistText('local_playlist_import_issues', '注意：{detail}', { detail: issuesText });
      schedule(function () { localPlaylistToast(issueMsg); }, (totalOk > 0 || merged.failed.length) ? 2600 : 0);
    }
    if (!totalOk && !merged.failed.length && arrayHasOkFile(list) === false && list.length) {
      // 解析结果没有任何可用歌单（理论上只在极端情况出现）
      localPlaylistToast(localPlaylistText('local_playlist_import_no_valid', '没有导入任何歌单'));
    }
  }

  function arrayHasOkFile(list) {
    return (Array.isArray(list) ? list : []).some(function (item) { return item && item.ok !== false && item.canceled !== true; });
  }

  async function importLocalPlaylistFilesWithFeedback(paths) {
    var bridge = (typeof window !== 'undefined' && window.desktopWindow) || null;
    if (!bridge || typeof bridge.importLocalPlaylistFiles !== 'function') {
      localPlaylistToast(localPlaylistText('local_playlist_bridge_unavailable', '仅桌面版支持导入本地歌单'));
      return { ok: false, error: 'BRIDGE_UNAVAILABLE', library: null, playlists: [] };
    }
    var requestPaths = null;
    if (Array.isArray(paths) && paths.length) {
      requestPaths = paths.filter(function (p) { return typeof p === 'string' && p.trim(); });
      if (!requestPaths.length) {
        localPlaylistToast(localPlaylistText('local_playlist_error_NO_PLAYLIST_FILES', '没有可导入的歌单文件'));
        return { ok: false, error: 'NO_PLAYLIST_FILES', library: null, playlists: [] };
      }
    }
    var result;
    try {
      result = requestPaths ? await bridge.importLocalPlaylistFiles(requestPaths) : await bridge.importLocalPlaylistFiles();
    } catch (err) {
      result = { ok: false, error: 'IMPORT_TASK_FAILED', library: null, playlists: [] };
    }
    if (!result || typeof result !== 'object') {
      result = { ok: false, error: 'IMPORT_TASK_FAILED', library: null, playlists: [] };
    }
    if (result.canceled === true) return result;
    var parsedPlaylists = Array.isArray(result.playlists) ? result.playlists : [];
    if (!result.ok && !parsedPlaylists.length) {
      localPlaylistToast(localPlaylistText('local_playlist_import_failed_reason', '导入歌单失败：{reason}', {
        reason: localPlaylistErrorText(result.error, result.message)
      }));
      return result;
    }
    var libraryStats = { added: 0, updated: 0, unchanged: 0 };
    if (result.library && result.library.ok === true) {
      libraryStats = localPlaylistApplyImportLibrary(result.library);
    } else if (result.library && result.library.ok === false) {
      localPlaylistToast(localPlaylistText('local_playlist_import_library_failed', '歌单已解析，但写入本地曲库失败：{reason}', {
        reason: localPlaylistErrorText(result.library.error, result.library.message)
      }));
    }
    var merged = localPlaylistMergeImportPlaylists(parsedPlaylists);
    localPlaylistShowImportSummary(merged, parsedPlaylists, libraryStats);
    refreshLocalLibraryBrowser();
    return result;
  }

  // ---------------------------------------------------------------------------
  // 队列导出 M3U（契约 §6.4）
  // ---------------------------------------------------------------------------
  async function exportQueueAsM3U(opts) {
    opts = opts || {};
    var bridge = (typeof window !== 'undefined' && window.desktopWindow) || null;
    if (!bridge || typeof bridge.exportLocalQueueAsM3u !== 'function') {
      localPlaylistToast(localPlaylistText('local_playlist_export_bridge_unavailable', '仅桌面版支持导出 M3U'));
      return { ok: false, error: 'BRIDGE_UNAVAILABLE' };
    }
    var queue = (typeof playQueue !== 'undefined' && Array.isArray(playQueue)) ? playQueue.filter(Boolean) : [];
    if (!queue.length) {
      localPlaylistToast(localPlaylistText('local_playlist_export_empty', '播放队列是空的，没有可导出的歌曲'));
      return { ok: false, error: 'NO_TRACKS' };
    }
    var payload = {
      tracks: queue.slice(),
      name: String(opts.name || '').trim() || localPlaylistText('local_playlist_export_default_name', 'Mineradio 播放队列')
    };
    if (opts.path) payload.path = String(opts.path);
    localPlaylistToast(localPlaylistText('local_playlist_export_start', '正在导出队列为 M3U…'));
    var result;
    try {
      result = await bridge.exportLocalQueueAsM3u(payload);
    } catch (err) {
      result = { ok: false, error: 'EXPORT_TASK_FAILED', message: String(err && err.message || err || '') };
    }
    if (!result || typeof result !== 'object') result = { ok: false, error: 'EXPORT_TASK_FAILED' };
    if (result.canceled === true) {
      localPlaylistToast(localPlaylistText('local_playlist_export_canceled', '已取消导出'));
      return result;
    }
    if (result.ok !== true) {
      localPlaylistToast(localPlaylistText('local_playlist_export_failed_reason', '导出失败：{reason}', {
        reason: localPlaylistErrorText(result.error, result.message)
      }));
      return result;
    }
    var written = Number(result.written) || Number(result.count) || 0;
    var path = String(result.path || '');
    localPlaylistToast(localPlaylistText('local_playlist_export_done', '已导出 {written} 首到 {path}', { written: written, path: path }));
    var skipped = Number(result.skipped) || 0;
    if (skipped > 0) {
      var schedule = typeof setTimeout === 'function' ? setTimeout : function (fn) { fn(); return 0; };
      schedule(function () {
        localPlaylistToast(localPlaylistText('local_playlist_export_skipped', '其中 {count} 首不在本地曲库或缺少文件路径，未写入', { count: skipped }));
      }, 1500);
    }
    return result;
  }

  // ---------------------------------------------------------------------------
  // 自注入入口按钮1：队列工具栏「导出 M3U」
  // ---------------------------------------------------------------------------
  var localPlaylistUiInstalling = false;
  var localPlaylistUiObserver = null;
  var localPlaylistUiRetryTimers = [];

  function installLocalQueueM3UExportButton() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return null;
    var existing = document.getElementById('queue-export-m3u-btn');
    if (existing) return existing;
    var toolbar = document.getElementById('queue-toolbar');
    if (!toolbar) return null;
    var btn = document.createElement('button');
    btn.type = 'button';
    btn.id = 'queue-export-m3u-btn';
    btn.className = 'queue-action-btn llb-export-btn';
    var titleText = localPlaylistText('local_playlist_export_btn_title', '把当前播放队列导出为 M3U 歌单文件');
    btn.title = titleText;
    btn.setAttribute('aria-label', titleText);
    btn.textContent = localPlaylistText('local_playlist_export_btn', '导出 M3U');
    btn.addEventListener('click', function (ev) {
      if (ev && ev.preventDefault) ev.preventDefault();
      if (ev && ev.stopPropagation) ev.stopPropagation();
      if (btn.disabled) return;
      btn.disabled = true;
      var done = function () { try { btn.disabled = false; } catch (_) {} };
      try {
        var started = exportQueueAsM3U({ trigger: 'queue-toolbar' });
        if (started && typeof started.then === 'function') started.then(done, done); else done();
      } catch (_) { done(); }
    });
    // 动作组（清空 / 多选 / 导出 M3U）在 #queue-toolbar 左侧，排序下拉在右侧；
    // 导出按钮紧跟多选，和其它动作同一套 .queue-action-btn 外观。
    var group = toolbar.querySelector('.queue-actions') || toolbar.lastElementChild;
    if (!group || group.id === 'play-mode-chip' || (group.classList && group.classList.contains('queue-chip'))) group = toolbar;
    group.appendChild(btn);
    return btn;
  }

  // 自注入入口按钮2：上传面板「导入本地歌单」「本地音乐库」
  var LOCAL_PLAYLIST_IMPORT_SVG = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 5.5h16v13H4z"/><path d="M8 10h8M8 14h5"/><path d="M15.5 3.5v5M13 6h5"/></svg>';
  var LOCAL_PLAYLIST_BROWSER_SVG = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V6l10-2v12"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="16.5" cy="16" r="2.5"/></svg>';

  function installLocalLibraryBrowserButton() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return false;
    var panel = document.getElementById('upload-panel');
    if (!panel) return false;
    var changed = false;
    if (!document.getElementById('import-local-playlist-btn')) {
      var importBtn = document.createElement('button');
      importBtn.type = 'button';
      importBtn.id = 'import-local-playlist-btn';
      importBtn.className = 'upload-choice llb-import-choice';
      importBtn.innerHTML = LOCAL_PLAYLIST_IMPORT_SVG + '<span><strong id="import-local-playlist-btn-title"></strong><small id="import-local-playlist-btn-desc"></small></span>';
      var importTitle = importBtn.querySelector('#import-local-playlist-btn-title');
      if (importTitle) importTitle.textContent = localPlaylistText('local_playlist_import_card_title', '导入本地歌单');
      var importDesc = importBtn.querySelector('#import-local-playlist-btn-desc');
      if (importDesc) importDesc.textContent = localPlaylistText('local_playlist_import_card_desc', 'M3U / M3U8 / PLS，写入曲库并保存为本地歌单');
      importBtn.title = localPlaylistText('local_playlist_import_card_desc', 'M3U / M3U8 / PLS，写入曲库并保存为本地歌单');
      importBtn.addEventListener('click', function (ev) {
        if (ev && ev.preventDefault) ev.preventDefault();
        if (ev && ev.stopPropagation) ev.stopPropagation();
        if (importBtn.disabled) return;
        importBtn.disabled = true;
        var done = function () { try { importBtn.disabled = false; } catch (_) {} };
        try {
          var started = importLocalPlaylistFilesWithFeedback();
          if (started && typeof started.then === 'function') started.then(done, done); else done();
        } catch (_) { done(); }
      });
      panel.appendChild(importBtn);
      changed = true;
    }
    if (!document.getElementById('open-local-library-browser-btn')) {
      var browserBtn = document.createElement('button');
      browserBtn.type = 'button';
      browserBtn.id = 'open-local-library-browser-btn';
      browserBtn.className = 'upload-choice llb-browser-choice';
      browserBtn.innerHTML = LOCAL_PLAYLIST_BROWSER_SVG + '<span><strong id="open-local-library-browser-btn-title"></strong><small id="open-local-library-browser-btn-desc"></small></span>';
      var browserTitle = browserBtn.querySelector('#open-local-library-browser-btn-title');
      if (browserTitle) browserTitle.textContent = localPlaylistText('local_playlist_browser_card_title', '本地音乐库');
      var browserDesc = browserBtn.querySelector('#open-local-library-browser-btn-desc');
      if (browserDesc) browserDesc.textContent = localPlaylistText('local_playlist_browser_card_desc', '按专辑 / 艺人 / 文件夹浏览，管理本地歌单');
      var browserAria = localPlaylistText('local_playlist_browser_card_title', '本地音乐库') + ' / ' + localPlaylistText('local_playlist_browser_card_desc', '按专辑 / 艺人 / 文件夹浏览，管理本地歌单');
      browserBtn.title = browserAria;
      browserBtn.setAttribute('aria-label', browserAria);
      browserBtn.addEventListener('click', function (ev) {
        if (ev && ev.preventDefault) ev.preventDefault();
        if (ev && ev.stopPropagation) ev.stopPropagation();
        openLocalMusicLibraryBrowser();
      });
      panel.appendChild(browserBtn);
      changed = true;
    }
    return changed;
  }

  function installLocalPlaylistUi() {
    if (localPlaylistUiInstalling) return;
    localPlaylistUiInstalling = true;
    try {
      installLocalQueueM3UExportButton();
      installLocalLibraryBrowserButton();
    } finally {
      localPlaylistUiInstalling = false;
    }
  }

  function ensureLocalPlaylistUiObserver() {
    if (localPlaylistUiObserver) return;
    if (typeof MutationObserver !== 'function') return;
    if (typeof document === 'undefined' || !document || !document.body) return;
    try {
      localPlaylistUiObserver = new MutationObserver(function () {
        if (localPlaylistUiInstalling) return;
        // 只补缺的入口：队列工具栏/上传面板被整体重绘时重新挂回
        if (!document.getElementById('queue-export-m3u-btn') || !document.getElementById('import-local-playlist-btn') || !document.getElementById('open-local-library-browser-btn')) {
          installLocalPlaylistUi();
        }
      });
      localPlaylistUiObserver.observe(document.body, { childList: true, subtree: true });
    } catch (_) {
      localPlaylistUiObserver = null;
    }
  }

  function refreshLocalPlaylistStaticLabels() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return;
    var exportBtn = document.getElementById('queue-export-m3u-btn');
    if (exportBtn) {
      var exportTitle = localPlaylistText('local_playlist_export_btn_title', '把当前播放队列导出为 M3U 歌单文件');
      exportBtn.textContent = localPlaylistText('local_playlist_export_btn', '导出 M3U');
      exportBtn.title = exportTitle;
      exportBtn.setAttribute('aria-label', exportTitle);
    }
    var importTitle = document.getElementById('import-local-playlist-btn-title');
    if (importTitle) importTitle.textContent = localPlaylistText('local_playlist_import_card_title', '导入本地歌单');
    var importDesc = document.getElementById('import-local-playlist-btn-desc');
    if (importDesc) importDesc.textContent = localPlaylistText('local_playlist_import_card_desc', 'M3U / M3U8 / PLS，写入曲库并保存为本地歌单');
    var importBtn = document.getElementById('import-local-playlist-btn');
    if (importBtn) importBtn.title = localPlaylistText('local_playlist_import_card_desc', 'M3U / M3U8 / PLS，写入曲库并保存为本地歌单');
    var browserTitle = document.getElementById('open-local-library-browser-btn-title');
    if (browserTitle) browserTitle.textContent = localPlaylistText('local_playlist_browser_card_title', '本地音乐库');
    var browserDesc = document.getElementById('open-local-library-browser-btn-desc');
    if (browserDesc) browserDesc.textContent = localPlaylistText('local_playlist_browser_card_desc', '按专辑 / 艺人 / 文件夹浏览，管理本地歌单');
    var browserBtn = document.getElementById('open-local-library-browser-btn');
    if (browserBtn) {
      var aria = localPlaylistText('local_playlist_browser_card_title', '本地音乐库') + ' / ' + localPlaylistText('local_playlist_browser_card_desc', '按专辑 / 艺人 / 文件夹浏览，管理本地歌单');
      browserBtn.title = aria;
      browserBtn.setAttribute('aria-label', aria);
    }
    refreshLocalLibraryBrowser();
  }

  // ---------------------------------------------------------------------------
  // 本地音乐库浏览器：状态与浮层构建
  // ---------------------------------------------------------------------------
  var localLibraryBrowserView = 'all';        // 'all' | 'album' | 'artist' | 'folder' | 'playlists' | 'playlist-detail'
  var localLibraryBrowserPlaylistId = '';
  var localLibraryBrowserQuery = '';
  var localPlaylistDialogState = null;

  function isLocalLibraryBrowserOpen() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return false;
    var overlay = document.getElementById('local-library-browser');
    return !!(overlay && overlay.classList && overlay.classList.contains('show'));
  }

  function buildLocalMusicLibraryBrowser() {
    if (typeof document === 'undefined' || !document || !document.body) return null;
    var existing = document.getElementById('local-library-browser');
    if (existing) return existing;
    var overlay = document.createElement('div');
    overlay.id = 'local-library-browser';
    overlay.className = 'llb-overlay';
    overlay.setAttribute('role', 'dialog');
    overlay.setAttribute('aria-modal', 'true');
    overlay.setAttribute('aria-hidden', 'true');
    overlay.setAttribute('aria-label', localPlaylistText('local_playlist_browser_title', '本地音乐库'));
    overlay.innerHTML = [
      '<div class="llb-card">',
      '  <div class="llb-head">',
      '    <div class="llb-head-text">',
      '      <div class="llb-title"></div>',
      '      <div class="llb-subtitle"></div>',
      '    </div>',
      '    <span class="llb-count"></span>',
      '    <button type="button" class="llb-icon-btn llb-close">×</button>',
      '  </div>',
      '  <div class="llb-tabs">',
      '    <button type="button" class="llb-tab" data-llb-view="all"></button>',
      '    <button type="button" class="llb-tab" data-llb-view="album"></button>',
      '    <button type="button" class="llb-tab" data-llb-view="artist"></button>',
      '    <button type="button" class="llb-tab" data-llb-view="folder"></button>',
      '    <button type="button" class="llb-tab" data-llb-view="playlists"></button>',
      '    <div class="llb-search"><input type="search" class="llb-search-input" autocomplete="off" spellcheck="false"></div>',
      '    <button type="button" class="llb-btn llb-btn-primary llb-new-playlist"></button>',
      '  </div>',
      '  <div class="llb-body"></div>',
      '</div>'
    ].join('\n');
    var titleEl = overlay.querySelector('.llb-title');
    if (titleEl) titleEl.textContent = localPlaylistText('local_playlist_browser_title', '本地音乐库');
    var subtitleEl = overlay.querySelector('.llb-subtitle');
    if (subtitleEl) subtitleEl.textContent = localPlaylistText('local_playlist_browser_subtitle', '按专辑 / 艺人 / 文件夹浏览本地歌曲；本地歌单保存在本机');
    var closeBtn = overlay.querySelector('.llb-close');
    if (closeBtn) {
      var closeLabel = localPlaylistText('local_playlist_close', '关闭');
      closeBtn.title = closeLabel;
      closeBtn.setAttribute('aria-label', closeLabel);
    }
    var tabDefs = [
      ['all', 'local_playlist_tab_all', '全部'],
      ['album', 'local_playlist_tab_album', '专辑'],
      ['artist', 'local_playlist_tab_artist', '艺人'],
      ['folder', 'local_playlist_tab_folder', '文件夹'],
      ['playlists', 'local_playlist_tab_playlists', '本地歌单']
    ];
    tabDefs.forEach(function (def) {
      var tab = overlay.querySelector('.llb-tab[data-llb-view="' + def[0] + '"]');
      if (tab) tab.textContent = localPlaylistText(def[1], def[2]);
    });
    var newBtn = overlay.querySelector('.llb-new-playlist');
    if (newBtn) newBtn.textContent = '+ ' + localPlaylistText('local_playlist_new', '新建歌单');
    var searchInput = overlay.querySelector('.llb-search-input');
    if (searchInput) {
      searchInput.placeholder = localPlaylistText('local_playlist_search_placeholder', '搜索本地歌曲 / 歌手 / 专辑');
      searchInput.setAttribute('aria-label', localPlaylistText('local_playlist_search_placeholder', '搜索本地歌曲 / 歌手 / 专辑'));
      searchInput.addEventListener('input', function () {
        localLibraryBrowserQuery = String(searchInput.value || '');
        refreshLocalLibraryBrowser();
      });
    }
    if (closeBtn) {
      closeBtn.addEventListener('click', function (ev) {
        if (ev && ev.preventDefault) ev.preventDefault();
        if (ev && ev.stopPropagation) ev.stopPropagation();
        closeLocalMusicLibraryBrowser();
      });
    }
    if (newBtn) {
      newBtn.addEventListener('click', function (ev) {
        if (ev && ev.preventDefault) ev.preventDefault();
        if (ev && ev.stopPropagation) ev.stopPropagation();
        openLocalPlaylistNameDialog('create', '');
      });
    }
    overlay.addEventListener('click', function (ev) {
      if (ev && ev.target === overlay) closeLocalMusicLibraryBrowser();
      else onLocalLibraryBrowserClick(ev);
    });
    overlay.addEventListener('keydown', onLocalLibraryBrowserKeydown);
    document.body.appendChild(overlay);
    return overlay;
  }

  function closeLocalMusicLibraryBrowser() {
    closeLocalPlaylistDialog();
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return;
    var overlay = document.getElementById('local-library-browser');
    if (!overlay) return;
    overlay.classList.remove('show');
    overlay.setAttribute('aria-hidden', 'true');
  }

  function openLocalMusicLibraryBrowser() {
    if (typeof document === 'undefined' || !document || !document.body) return null;
    var overlay = buildLocalMusicLibraryBrowser();
    if (!overlay) return null;
    var state = loadLocalPlaylists();
    if (localLibraryBrowserView === 'playlist-detail' && !findLocalPlaylist(state, localLibraryBrowserPlaylistId)) {
      localLibraryBrowserView = 'playlists';
      localLibraryBrowserPlaylistId = '';
    }
    overlay.classList.add('show');
    overlay.setAttribute('aria-hidden', 'false');
    refreshLocalLibraryBrowser();
    var body = overlay.querySelector('.llb-body');
    if (body) body.scrollTop = 0;
    var closeBtn = overlay.querySelector('.llb-close');
    if (closeBtn && typeof closeBtn.focus === 'function') { try { closeBtn.focus(); } catch (_) {} }
    return overlay;
  }

  function switchLocalLibraryBrowserView(view) {
    if (view !== 'album' && view !== 'artist' && view !== 'folder' && view !== 'playlists') view = 'all';
    localLibraryBrowserView = view;
    localLibraryBrowserPlaylistId = '';
    localLibraryBrowserQuery = '';
    refreshLocalLibraryBrowser();
    if (typeof document !== 'undefined' && document) {
      var overlay = document.getElementById('local-library-browser');
      var body = overlay && overlay.querySelector('.llb-body');
      if (body) body.scrollTop = 0;
    }
  }

  function openLocalPlaylistDetail(id) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, id);
    if (!playlist) { refreshLocalLibraryBrowser(); return false; }
    localLibraryBrowserView = 'playlist-detail';
    localLibraryBrowserPlaylistId = id;
    if (state.activeId !== id) {
      state.activeId = id;
      saveLocalPlaylists(state);
    }
    refreshLocalLibraryBrowser();
    if (typeof document !== 'undefined' && document) {
      var overlay = document.getElementById('local-library-browser');
      var body = overlay && overlay.querySelector('.llb-body');
      if (body) body.scrollTop = 0;
    }
    return true;
  }

  // ---------------------------------------------------------------------------
  // 浏览器渲染
  // ---------------------------------------------------------------------------
  function localPlaylistAlbumOf(song) {
    return String((song && song.album) || '').trim() || '__unknown_album__';
  }
  function localPlaylistArtistOf(song) {
    return String((song && song.artist) || '').trim() || '__unknown_artist__';
  }
  function localPlaylistFolderOf(song) {
    var p = String((song && song.localPath) || '').trim();
    if (!p) return '__unknown_folder__';
    var norm = p.replace(/\//g, '\\');
    var idx = norm.lastIndexOf('\\');
    if (idx <= 0) return '__unknown_folder__';
    return norm.slice(0, idx);
  }
  function localPlaylistGroupTitleOf(song, view) {
    if (view === 'album') {
      var album = String((song && song.album) || '').trim();
      return album || localPlaylistText('local_playlist_unknown_album', '未知专辑');
    }
    if (view === 'artist') {
      var artist = String((song && song.artist) || '').trim();
      return artist || localPlaylistText('local_playlist_unknown_artist', '未知艺人');
    }
    var folder = localPlaylistFolderOf(song);
    return folder === '__unknown_folder__' ? localPlaylistText('local_playlist_unknown_folder', '未知文件夹') : folder;
  }
  function localPlaylistGroupKeyOf(song, view) {
    if (view === 'album') return localPlaylistAlbumOf(song);
    if (view === 'artist') return localPlaylistArtistOf(song);
    return localPlaylistFolderOf(song);
  }

  function localPlaylistThumbHtml(song, fallbackGlyph) {
    var esc = localPlaylistEsc;
    var cover = '';
    if (typeof songCoverSrc === 'function') {
      try { cover = String(songCoverSrc(song) || ''); } catch (_) { cover = ''; }
    }
    if (!cover) cover = String((song && song.cover) || '');
    if (cover) return '<img class="llb-thumb" src="' + esc(cover) + '" alt="" draggable="false">';
    return '<span class="llb-thumb llb-thumb-fallback" aria-hidden="true">' + esc(fallbackGlyph || '♪') + '</span>';
  }

  function localPlaylistRowHtml(song, key) {
    var esc = localPlaylistEsc;
    var titleText = String((song && (song.name || song.title)) || '') || localPlaylistText('local_playlist_unknown_track', '未知曲目');
    var artist = String((song && song.artist) || '').trim();
    var album = String((song && song.album) || '').trim();
    var subParts = [];
    if (artist) subParts.push(artist);
    if (album && album !== artist) subParts.push(album);
    var sub = subParts.join(' · ') || localPlaylistText('local_playlist_local_file_tag', '本地文件');
    var addTitle = localPlaylistText('local_playlist_add_to_playlist', '加入本地歌单');
    var queueTitle = localPlaylistText('local_playlist_queue_btn', '加入队列');
    var duration = localPlaylistFormatDuration(song && song.duration);
    return [
      '<div class="llb-row" role="button" tabindex="0" data-llb-play-key="' + esc(key) + '" title="' + esc(titleText) + '">',
      localPlaylistThumbHtml(song),
      '<div class="llb-row-main"><div class="llb-row-title">' + esc(titleText) + '</div><div class="llb-row-sub">' + esc(sub) + '</div></div>',
      duration ? '<span class="llb-row-duration">' + esc(duration) + '</span>' : '',
      '<button type="button" class="llb-mini-btn llb-mini-icon" data-llb-add-key="' + esc(key) + '" title="' + esc(addTitle) + '" aria-label="' + esc(addTitle) + '">+</button>',
      '<button type="button" class="llb-mini-btn" data-llb-queue-key="' + esc(key) + '" title="' + esc(queueTitle) + '" aria-label="' + esc(queueTitle) + '">' + esc(localPlaylistText('local_playlist_queue_short', '加队列')) + '</button>',
      '</div>'
    ].join('');
  }

  function localPlaylistGroupedHtml(items, view) {
    var esc = localPlaylistEsc;
    var groups = [];
    var map = {};
    items.forEach(function (item) {
      var gkey = localPlaylistGroupKeyOf(item.song, view);
      var group = map[gkey];
      if (!group) {
        group = { key: gkey, title: localPlaylistGroupTitleOf(item.song, view), items: [] };
        map[gkey] = group;
        groups.push(group);
      }
      group.items.push(item);
    });
    groups.sort(function (a, b) {
      try { return String(a.title).localeCompare(String(b.title), undefined, { sensitivity: 'base' }); } catch (_) {
        return String(a.title) < String(b.title) ? -1 : (String(a.title) > String(b.title) ? 1 : 0);
      }
    });
    return groups.map(function (group) {
      return '<div class="llb-group"><div class="llb-group-title"><span class="llb-group-name" title="' + esc(group.title) + '">' + esc(group.title) + '</span><span class="llb-group-count">' + esc(localPlaylistText('local_playlist_song_count', '{count} 首', { count: group.items.length })) + '</span></div><div class="llb-list">' + group.items.map(function (item) { return localPlaylistRowHtml(item.song, item.key); }).join('') + '</div></div>';
    }).join('');
  }

  function localPlaylistLibraryEmptyHtml() {
    var esc = localPlaylistEsc;
    return '<div class="llb-empty"><div class="llb-empty-icon">♫</div>' +
      '<div class="llb-empty-title">' + esc(localPlaylistText('local_playlist_library_empty', '本地音乐库为空')) + '</div>' +
      '<div class="llb-empty-hint">' + esc(localPlaylistText('local_playlist_library_empty_hint', '导入歌曲、文件夹或 M3U / M3U8 / PLS 歌单后，会显示在这里。')) + '</div>' +
      '<div class="llb-empty-actions">' +
      '<button type="button" class="llb-btn llb-btn-primary" data-llb-action="import-audio">' + esc(localPlaylistText('local_playlist_empty_import_audio', '导入歌曲 / 文件夹')) + '</button>' +
      '<button type="button" class="llb-btn" data-llb-action="import-playlists">' + esc(localPlaylistText('local_playlist_empty_import_playlists', '导入 M3U / M3U8 / PLS')) + '</button>' +
      '</div></div>';
  }

  function localPlaylistPlaylistsHtml(state) {
    var esc = localPlaylistEsc;
    var playlists = state && Array.isArray(state.playlists) ? state.playlists : [];
    if (!playlists.length) {
      return '<div class="llb-empty"><div class="llb-empty-icon">♫</div>' +
        '<div class="llb-empty-title">' + esc(localPlaylistText('local_playlist_playlists_empty', '还没有本地歌单')) + '</div>' +
        '<div class="llb-empty-hint">' + esc(localPlaylistText('local_playlist_playlists_empty_hint', '点「新建歌单」手动创建，或通过「导入本地歌单」导入 M3U / M3U8 / PLS 歌单。')) + '</div></div>';
    }
    var playAll = localPlaylistText('local_playlist_play_all', '播放全部');
    var renameLabel = localPlaylistText('local_playlist_rename', '重命名');
    var deleteLabel = localPlaylistText('local_playlist_delete', '删除');
    return '<div class="llb-playlists">' + playlists.map(function (pl) {
      var count = Array.isArray(pl.tracks) ? pl.tracks.length : 0;
      var kindLabel = pl.kind === 'virtual'
        ? localPlaylistText('local_playlist_kind_virtual', '虚拟歌单')
        : localPlaylistText('local_playlist_kind_local', '本地歌单');
      var meta = localPlaylistText('local_playlist_song_count', '{count} 首', { count: count });
      if (pl.source && pl.source.format) meta += ' · ' + String(pl.source.format).toUpperCase();
      if (pl.source && pl.source.encoding) meta += ' · ' + String(pl.source.encoding).toUpperCase();
      return [
        '<div class="llb-playlist-card" role="button" tabindex="0" data-llb-open-playlist="' + esc(pl.id) + '">',
        '<span class="llb-playlist-icon" aria-hidden="true">≡</span>',
        '<div class="llb-row-main"><div class="llb-row-title">' + esc(pl.name) + '</div><div class="llb-row-sub">' + esc(meta) + '</div></div>',
        '<span class="llb-chip' + (pl.kind === 'virtual' ? ' llb-chip-virtual' : '') + '">' + esc(kindLabel) + '</span>',
        '<button type="button" class="llb-mini-btn" data-llb-play-all="' + esc(pl.id) + '">' + esc(playAll) + '</button>',
        '<button type="button" class="llb-mini-btn llb-mini-icon" data-llb-rename="' + esc(pl.id) + '" title="' + esc(renameLabel) + '" aria-label="' + esc(renameLabel) + '">✎</button>',
        '<button type="button" class="llb-mini-btn llb-mini-icon llb-mini-danger" data-llb-delete="' + esc(pl.id) + '" title="' + esc(deleteLabel) + '" aria-label="' + esc(deleteLabel) + '">×</button>',
        '</div>'
      ].join('');
    }).join('') + '</div>';
  }

  function localPlaylistResolveTrackRef(ref, libByKey) {
    if (!ref || typeof ref !== 'object') return { song: null, playable: false };
    var id = localPlaylistSongIdentity(ref);
    var libSong = id && libByKey ? libByKey[id] : null;
    if (libSong) return { song: libSong, playable: true };
    if (ref.localUrl) return { song: Object.assign({}, ref), playable: true };
    return { song: null, playable: false };
  }

  function localPlaylistDetailRowHtml(ref, trackIndex, resolution) {
    var esc = localPlaylistEsc;
    var song = resolution.song || {};
    var missing = !resolution.playable;
    var titleText = String(song.name || song.title || (ref && (ref.title || ref.name)) || '') || localPlaylistText('local_playlist_unknown_track', '未知曲目');
    var artist = String(song.artist || (ref && ref.artist) || '').trim();
    var sub = artist || localPlaylistText('local_playlist_local_file_tag', '本地文件');
    var duration = localPlaylistFormatDuration(song.duration || (ref && ref.duration));
    var removeLabel = localPlaylistText('local_playlist_remove_track', '移出歌单');
    var queueTitle = localPlaylistText('local_playlist_queue_btn', '加入队列');
    var queueBtn = missing ? '' : '<button type="button" class="llb-mini-btn" data-llb-queue-item="' + trackIndex + '" title="' + esc(queueTitle) + '" aria-label="' + esc(queueTitle) + '">' + esc(localPlaylistText('local_playlist_queue_short', '加队列')) + '</button>';
    var rowAttr = missing ? '' : ' role="button" tabindex="0" data-llb-play-item="' + trackIndex + '"';
    var missingChip = missing ? '<span class="llb-chip llb-chip-warn">' + esc(localPlaylistText('local_playlist_track_missing_short', '未找到曲目')) + '</span>' : '';
    return [
      '<div class="llb-row' + (missing ? ' is-missing' : '') + '"' + rowAttr + ' title="' + esc(titleText) + '">',
      localPlaylistThumbHtml(song, missing ? '?' : '♪'),
      '<div class="llb-row-main"><div class="llb-row-title">' + esc(titleText) + '</div><div class="llb-row-sub">' + esc(sub) + '</div></div>',
      duration ? '<span class="llb-row-duration">' + esc(duration) + '</span>' : '',
      missingChip,
      queueBtn,
      '<button type="button" class="llb-mini-btn llb-mini-icon llb-mini-danger" data-llb-remove-item="' + trackIndex + '" title="' + esc(removeLabel) + '" aria-label="' + esc(removeLabel) + '">×</button>',
      '</div>'
    ].join('');
  }

  function localPlaylistDetailHtml(state, playlist) {
    var esc = localPlaylistEsc;
    var lib = localPlaylistLibrarySongs();
    var libByKey = {};
    lib.forEach(function (song) {
      var k = localPlaylistSongIdentity(song);
      if (k && !libByKey[k]) libByKey[k] = song;
    });
    var kindLabel = playlist.kind === 'virtual'
      ? localPlaylistText('local_playlist_kind_virtual', '虚拟歌单')
      : localPlaylistText('local_playlist_kind_local', '本地歌单');
    var head = [];
    head.push('<div class="llb-detail-head">');
    head.push('<button type="button" class="llb-mini-btn llb-tab-back" data-llb-action="back">' + esc(localPlaylistText('local_playlist_back', '← 返回歌单列表')) + '</button>');
    head.push('<div class="llb-detail-title" title="' + esc(playlist.name) + '">' + esc(playlist.name) + '</div>');
    head.push('<span class="llb-chip">' + esc(kindLabel) + '</span>');
    head.push('<span class="llb-detail-spacer"></span>');
    head.push('<button type="button" class="llb-btn llb-btn-primary" data-llb-play-all="' + esc(playlist.id) + '">' + esc(localPlaylistText('local_playlist_play_all', '播放全部')) + '</button>');
    head.push('<button type="button" class="llb-btn" data-llb-queue-all="' + esc(playlist.id) + '">' + esc(localPlaylistText('local_playlist_enqueue_all', '全部加入队列')) + '</button>');
    head.push('<button type="button" class="llb-btn" data-llb-rename="' + esc(playlist.id) + '">' + esc(localPlaylistText('local_playlist_rename', '重命名')) + '</button>');
    head.push('<button type="button" class="llb-btn llb-btn-danger" data-llb-delete="' + esc(playlist.id) + '">' + esc(localPlaylistText('local_playlist_delete', '删除')) + '</button>');
    head.push('</div>');
    var src = playlist.source || {};
    var meta = [];
    if (src.file) meta.push(localPlaylistText('local_playlist_source_file', '来源：{file}', { file: src.file }));
    if (src.format) {
      var fmt = String(src.format).toUpperCase();
      if (src.encoding) fmt += ' · ' + String(src.encoding).toUpperCase();
      meta.push(fmt);
    }
    var trackCount = Array.isArray(playlist.tracks) ? playlist.tracks.length : 0;
    meta.push(localPlaylistText('local_playlist_song_count', '{count} 首', { count: trackCount }));
    if (Array.isArray(src.missing) && src.missing.length) meta.push(localPlaylistText('local_playlist_import_issue_missing', '缺失 {count} 首', { count: src.missing.length }));
    if (Array.isArray(src.urls) && src.urls.length) meta.push(localPlaylistText('local_playlist_import_issue_urls', '网络地址 {count} 个未导入', { count: src.urls.length }));
    if (Array.isArray(src.skipped) && src.skipped.length) meta.push(localPlaylistText('local_playlist_import_issue_skipped', '忽略 {count} 条', { count: src.skipped.length }));
    head.push('<div class="llb-detail-meta">' + esc(meta.join(' · ')) + '</div>');
    var tracks = Array.isArray(playlist.tracks) ? playlist.tracks : [];
    if (!tracks.length) {
      head.push('<div class="llb-empty"><div class="llb-empty-title">' + esc(localPlaylistText('local_playlist_playlist_empty', '歌单还是空的')) + '</div>');
      head.push('<div class="llb-empty-hint">' + esc(localPlaylistText('local_playlist_playlist_empty_hint', '去「全部 / 专辑 / 艺人 / 文件夹」给歌曲点 + 就能加入歌单。')) + '</div></div>');
      return head.join('');
    }
    var rows = tracks.map(function (ref, index) {
      return localPlaylistDetailRowHtml(ref, index, localPlaylistResolveTrackRef(ref, libByKey));
    }).join('');
    head.push('<div class="llb-list">' + rows + '</div>');
    return head.join('');
  }

  function refreshLocalLibraryBrowser() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return;
    var overlay = document.getElementById('local-library-browser');
    if (!overlay || !overlay.classList || !overlay.classList.contains('show')) return;
    var body = overlay.querySelector('.llb-body');
    if (!body) return;
    var state = loadLocalPlaylists();
    var view = localLibraryBrowserView;
    if (view !== 'album' && view !== 'artist' && view !== 'folder' && view !== 'playlists' && view !== 'playlist-detail') view = 'all';
    var activeTab = view === 'playlist-detail' ? 'playlists' : view;
    var tabs = overlay.querySelectorAll('.llb-tab');
    Array.prototype.forEach.call(tabs, function (tab) {
      var isActive = tab.getAttribute('data-llb-view') === activeTab;
      if (isActive) tab.classList.add('is-active'); else tab.classList.remove('is-active');
      tab.setAttribute('aria-pressed', isActive ? 'true' : 'false');
    });
    var searchWrap = overlay.querySelector('.llb-search');
    var showSearch = view !== 'playlists' && view !== 'playlist-detail';
    if (searchWrap) {
      if (showSearch) searchWrap.classList.remove('is-hidden'); else searchWrap.classList.add('is-hidden');
    }
    var searchInput = overlay.querySelector('.llb-search-input');
    if (searchInput) {
      if (!showSearch) localLibraryBrowserQuery = '';
      else if (searchInput.value !== localLibraryBrowserQuery) searchInput.value = localLibraryBrowserQuery;
    }
    var libAll = localPlaylistLibrarySongs();
    var countEl = overlay.querySelector('.llb-count');
    if (countEl) {
      countEl.textContent = libAll.length ? localPlaylistText('local_playlist_song_count', '{count} 首', { count: libAll.length }) : '';
      countEl.title = localPlaylistText('local_playlist_library_count_title', '本地曲库共 {count} 首', { count: libAll.length });
    }
    if (view === 'playlists') {
      body.innerHTML = localPlaylistPlaylistsHtml(state);
      return;
    }
    if (view === 'playlist-detail') {
      var playlist = findLocalPlaylist(state, localLibraryBrowserPlaylistId);
      if (!playlist) {
        localLibraryBrowserView = 'playlists';
        localLibraryBrowserPlaylistId = '';
        body.innerHTML = localPlaylistPlaylistsHtml(state);
        return;
      }
      body.innerHTML = localPlaylistDetailHtml(state, playlist);
      return;
    }
    if (!libAll.length) {
      body.innerHTML = localPlaylistLibraryEmptyHtml();
      return;
    }
    var query = String(localLibraryBrowserQuery || '').trim().toLowerCase();
    var items = libAll.map(function (song) {
      return { song: song, key: localPlaylistSongIdentity(song) };
    }).filter(function (item) { return !!item.key; });
    if (query) {
      items = items.filter(function (item) {
        var s = item.song;
        var fields = [s.name, s.title, s.artist, s.album, s.localPath];
        for (var i = 0; i < fields.length; i++) {
          if (String(fields[i] == null ? '' : fields[i]).toLowerCase().indexOf(query) >= 0) return true;
        }
        return false;
      });
    }
    if (!items.length) {
      body.innerHTML = '<div class="llb-empty"><div class="llb-empty-title">' + localPlaylistEsc(localPlaylistText('local_playlist_search_empty', '没有匹配的本地歌曲')) + '</div></div>';
      return;
    }
    if (view === 'all') {
      body.innerHTML = '<div class="llb-list">' + items.map(function (item) { return localPlaylistRowHtml(item.song, item.key); }).join('') + '</div>';
    } else {
      body.innerHTML = localPlaylistGroupedHtml(items, view);
    }
  }

  // ---------------------------------------------------------------------------
  // 浏览器交互
  // ---------------------------------------------------------------------------
  function localPlaylistFindLibrarySongByKey(key) {
    var wanted = String(key == null ? '' : key).replace(/^local:/i, '').toLowerCase();
    if (!wanted) return null;
    var list = localPlaylistLibrarySongs();
    for (var i = 0; i < list.length; i++) {
      if (localPlaylistSongIdentity(list[i]) === wanted) return { song: list[i], songs: list, index: i };
    }
    return null;
  }

  function playLocalLibraryByKey(key) {
    var found = localPlaylistFindLibrarySongByKey(key);
    if (!found) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return;
    }
    localPlaylistPlaySelection(found.songs, found.index);
  }

  function queueLocalLibraryByKey(key) {
    var found = localPlaylistFindLibrarySongByKey(key);
    if (!found) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return;
    }
    localPlaylistAppendToQueue([found.song]);
  }

  function collectLocalPlaylistPlayables(playlist) {
    var lib = localPlaylistLibrarySongs();
    var libByKey = {};
    lib.forEach(function (song) {
      var k = localPlaylistSongIdentity(song);
      if (k && !libByKey[k]) libByKey[k] = song;
    });
    var songs = [];
    var positions = [];
    var tracks = (playlist && Array.isArray(playlist.tracks)) ? playlist.tracks : [];
    tracks.forEach(function (ref) {
      var resolution = localPlaylistResolveTrackRef(ref, libByKey);
      if (resolution.playable && resolution.song) {
        positions.push(songs.length);
        songs.push(resolution.song);
      } else {
        positions.push(-1);
      }
    });
    return { songs: songs, positions: positions };
  }

  function playLocalPlaylistById(id) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, id);
    if (!playlist) return;
    var resolved = collectLocalPlaylistPlayables(playlist);
    localPlaylistPlaySelection(resolved.songs, 0);
  }

  function queueLocalPlaylistById(id) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, id);
    if (!playlist) return;
    localPlaylistAppendToQueue(collectLocalPlaylistPlayables(playlist).songs);
  }

  function playLocalPlaylistDetailItem(trackIndex) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, localLibraryBrowserPlaylistId);
    if (!playlist) return;
    var resolved = collectLocalPlaylistPlayables(playlist);
    var pos = resolved.positions[Number(trackIndex)];
    if (pos == null || pos < 0) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return;
    }
    localPlaylistPlaySelection(resolved.songs, pos);
  }

  function queueLocalPlaylistDetailItem(trackIndex) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, localLibraryBrowserPlaylistId);
    if (!playlist) return;
    var resolved = collectLocalPlaylistPlayables(playlist);
    var pos = resolved.positions[Number(trackIndex)];
    if (pos == null || pos < 0) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return;
    }
    localPlaylistAppendToQueue([resolved.songs[pos]]);
  }

  function removeLocalPlaylistDetailItem(trackIndex) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, localLibraryBrowserPlaylistId);
    if (!playlist || !Array.isArray(playlist.tracks)) return;
    var idx = Number(trackIndex);
    if (!isFinite(idx) || idx < 0 || idx >= playlist.tracks.length) return;
    playlist.tracks.splice(idx, 1);
    playlist.updatedAt = Date.now();
    if (saveLocalPlaylists(state)) localPlaylistToast(localPlaylistText('local_playlist_removed', '已从歌单移除'));
    refreshLocalLibraryBrowser();
  }

  function addLocalLibraryTrackToPlaylist(playlistId, trackKey) {
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, playlistId);
    if (!playlist) return false;
    var found = localPlaylistFindLibrarySongByKey(trackKey);
    if (!found) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return false;
    }
    var song = found.song;
    var fileId = String(song.localFileId || song.localKey || '').replace(/^local:/i, '');
    var trackId = (song.id && /^local:/i.test(String(song.id))) ? String(song.id) : ('local:' + fileId);
    if (!fileId) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return false;
    }
    var ref = {
      localFileId: fileId,
      trackId: trackId,
      path: String(song.localPath || ''),
      title: String(song.name || song.title || ''),
      artist: String(song.artist || ''),
      duration: Number(song.duration) || 0,
      inLibrary: true
    };
    var key = localPlaylistTrackRefKey(ref);
    var dup = (Array.isArray(playlist.tracks) ? playlist.tracks : []).some(function (t) {
      return localPlaylistTrackRefKey(t) === key;
    });
    if (dup) {
      localPlaylistToast(localPlaylistText('local_playlist_already_in', '该曲目已在歌单「{name}」中', { name: playlist.name }));
      return false;
    }
    if (!Array.isArray(playlist.tracks)) playlist.tracks = [];
    playlist.tracks.push(ref);
    playlist.updatedAt = Date.now();
    if (!saveLocalPlaylists(state)) return false;
    localPlaylistToast(localPlaylistText('local_playlist_added_to', '已加入歌单「{name}」', { name: playlist.name }));
    refreshLocalLibraryBrowser();
    return true;
  }

  function onLocalLibraryBrowserKeydown(ev) {
    if (!ev) return;
    if (ev.key === 'Escape') {
      if (ev.preventDefault) ev.preventDefault();
      closeLocalMusicLibraryBrowser();
      return;
    }
    if (ev.key !== 'Enter' && ev.key !== ' ') return;
    var target = ev.target;
    if (!target || typeof target.matches !== 'function') return;
    if (target.matches('[data-llb-play-key],[data-llb-play-item],[data-llb-open-playlist]')) {
      if (ev.preventDefault) ev.preventDefault();
      if (typeof target.click === 'function') target.click();
    }
  }

  function onLocalLibraryBrowserClick(ev) {
    var target = ev && ev.target;
    if (!target || typeof target.closest !== 'function') return;
    var el;
    function hit(selector) { return target.closest(selector); }
    if ((el = hit('.llb-close'))) { if (ev.preventDefault) ev.preventDefault(); closeLocalMusicLibraryBrowser(); return; }
    if ((el = hit('[data-llb-view]'))) { if (ev.preventDefault) ev.preventDefault(); switchLocalLibraryBrowserView(el.getAttribute('data-llb-view')); return; }
    if ((el = hit('[data-llb-action]'))) {
      if (ev.preventDefault) ev.preventDefault();
      var action = String(el.getAttribute('data-llb-action') || '');
      if (action === 'back') { switchLocalLibraryBrowserView('playlists'); return; }
      if (action === 'import-playlists') { importLocalPlaylistFilesWithFeedback(); return; }
      if (action === 'import-audio' || action === 'import-folder') {
        closeLocalMusicLibraryBrowser();
        if (typeof triggerUploadInput === 'function') { try { triggerUploadInput('audio'); } catch (_) {} }
        return;
      }
      return;
    }
    // 行内小按钮优先于整行点击
    if ((el = hit('[data-llb-add-key]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); openLocalPlaylistAddTrackDialog(el.getAttribute('data-llb-add-key')); return; }
    if ((el = hit('[data-llb-queue-key]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); queueLocalLibraryByKey(el.getAttribute('data-llb-queue-key')); return; }
    if ((el = hit('[data-llb-queue-item]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); queueLocalPlaylistDetailItem(Number(el.getAttribute('data-llb-queue-item'))); return; }
    if ((el = hit('[data-llb-remove-item]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); removeLocalPlaylistDetailItem(Number(el.getAttribute('data-llb-remove-item'))); return; }
    if ((el = hit('[data-llb-play-all]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); playLocalPlaylistById(el.getAttribute('data-llb-play-all')); return; }
    if ((el = hit('[data-llb-queue-all]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); queueLocalPlaylistById(el.getAttribute('data-llb-queue-all')); return; }
    if ((el = hit('[data-llb-rename]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); openLocalPlaylistNameDialog('rename', el.getAttribute('data-llb-rename')); return; }
    if ((el = hit('[data-llb-delete]'))) { if (ev.preventDefault) ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); deleteLocalPlaylistWithConfirm(el.getAttribute('data-llb-delete')); return; }
    if ((el = hit('[data-llb-open-playlist]'))) { if (ev.preventDefault) ev.preventDefault(); openLocalPlaylistDetail(el.getAttribute('data-llb-open-playlist')); return; }
    if ((el = hit('[data-llb-play-key]'))) { if (ev.preventDefault) ev.preventDefault(); playLocalLibraryByKey(el.getAttribute('data-llb-play-key')); return; }
    if ((el = hit('[data-llb-play-item]'))) { if (ev.preventDefault) ev.preventDefault(); playLocalPlaylistDetailItem(Number(el.getAttribute('data-llb-play-item'))); return; }
  }

  // ---------------------------------------------------------------------------
  // 浮层内小对话框（新建 / 重命名 / 删除确认 / 把曲目加入哪个歌单）
  // ---------------------------------------------------------------------------
  function closeLocalPlaylistDialog() {
    if (typeof document === 'undefined' || !document || typeof document.getElementById !== 'function') return;
    var layer = document.getElementById('llb-dialog-layer');
    if (layer && layer.parentNode) layer.parentNode.removeChild(layer);
    localPlaylistDialogState = null;
  }

  function localPlaylistDialogLayer() {
    var existing = document.getElementById('llb-dialog-layer');
    if (existing) return existing;
    var layer = document.createElement('div');
    layer.id = 'llb-dialog-layer';
    layer.className = 'llb-dialog-layer';
    document.body.appendChild(layer);
    layer.addEventListener('click', function (ev) {
      if (ev && ev.target === layer) closeLocalPlaylistDialog();
    });
    layer.addEventListener('keydown', function (ev) {
      if (!ev) return;
      if (ev.key === 'Escape') {
        if (ev.preventDefault) ev.preventDefault();
        if (ev.stopPropagation) ev.stopPropagation();
        closeLocalPlaylistDialog();
        return;
      }
      if (ev.key === 'Enter' && !ev.isComposing) {
        var tag = ev.target && ev.target.tagName ? String(ev.target.tagName).toUpperCase() : '';
        if (tag === 'INPUT' || tag === 'SELECT') {
          if (ev.preventDefault) ev.preventDefault();
          if (ev.stopPropagation) ev.stopPropagation();
          confirmLocalPlaylistDialog();
        }
      }
    });
    return layer;
  }

  function bindLocalPlaylistDialogButtons(layer) {
    var cancelBtn = layer.querySelector('[data-llb-dialog-cancel]');
    if (cancelBtn) cancelBtn.addEventListener('click', function (ev) {
      if (ev && ev.preventDefault) ev.preventDefault();
      if (ev && ev.stopPropagation) ev.stopPropagation();
      closeLocalPlaylistDialog();
    });
    var confirmBtn = layer.querySelector('[data-llb-dialog-confirm]');
    if (confirmBtn) confirmBtn.addEventListener('click', function (ev) {
      if (ev && ev.preventDefault) ev.preventDefault();
      if (ev && ev.stopPropagation) ev.stopPropagation();
      confirmLocalPlaylistDialog();
    });
  }

  function confirmLocalPlaylistDialog() {
    var dialog = localPlaylistDialogState;
    if (!dialog) { closeLocalPlaylistDialog(); return; }
    var layer = document.getElementById('llb-dialog-layer');
    if (!layer) { closeLocalPlaylistDialog(); return; }
    if (dialog.mode === 'create' || dialog.mode === 'rename') {
      var input = layer.querySelector('.llb-dialog-input');
      var name = String(input ? input.value : '').trim();
      if (!name) {
        var errEl = layer.querySelector('.llb-dialog-error');
        if (errEl) errEl.textContent = localPlaylistText('local_playlist_name_required', '请输入歌单名称');
        if (input && typeof input.focus === 'function') { try { input.focus(); } catch (_) {} }
        return;
      }
      if (dialog.mode === 'create') {
        var created = createLocalPlaylist(name);
        closeLocalPlaylistDialog();
        if (created) {
          localPlaylistToast(localPlaylistText('local_playlist_created', '已创建本地歌单「{name}」', { name: created.name }));
          localLibraryBrowserView = 'playlist-detail';
          localLibraryBrowserPlaylistId = created.id;
          refreshLocalLibraryBrowser();
        }
        return;
      }
      var renamed = renameLocalPlaylist(dialog.id, name);
      closeLocalPlaylistDialog();
      if (renamed) localPlaylistToast(localPlaylistText('local_playlist_renamed', '已重命名为「{name}」', { name: name }));
      refreshLocalLibraryBrowser();
      return;
    }
    if (dialog.mode === 'add-track') {
      var select = layer.querySelector('.llb-dialog-select');
      var playlistId = select ? String(select.value || '') : '';
      if (!playlistId) return;
      closeLocalPlaylistDialog();
      addLocalLibraryTrackToPlaylist(playlistId, dialog.trackKey);
      return;
    }
    if (dialog.mode === 'confirm-delete') {
      var id = dialog.id;
      closeLocalPlaylistDialog();
      deleteLocalPlaylistById(id);
      return;
    }
    closeLocalPlaylistDialog();
  }

  function openLocalPlaylistNameDialog(mode, playlistId) {
    if (typeof document === 'undefined' || !document || !document.body) return;
    var esc = localPlaylistEsc;
    var playlist = null;
    if (mode === 'rename') {
      var state = loadLocalPlaylists();
      playlist = findLocalPlaylist(state, playlistId);
      if (!playlist) return;
    }
    var layer = localPlaylistDialogLayer();
    var titleText = mode === 'rename'
      ? localPlaylistText('local_playlist_rename_title', '重命名本地歌单')
      : localPlaylistText('local_playlist_new_title', '新建本地歌单');
    var nameValue = playlist ? playlist.name : '';
    layer.innerHTML = [
      '<div class="llb-dialog" role="dialog" aria-modal="true">',
      '<div class="llb-dialog-title">' + esc(titleText) + '</div>',
      '<input type="text" class="llb-dialog-input" maxlength="80" placeholder="' + esc(localPlaylistText('local_playlist_name_placeholder', '输入歌单名称')) + '" value="' + esc(nameValue) + '">',
      '<div class="llb-dialog-error" role="alert"></div>',
      '<div class="llb-dialog-actions">',
      '<button type="button" class="llb-btn" data-llb-dialog-cancel>' + esc(localPlaylistText('local_playlist_cancel', '取消')) + '</button>',
      '<button type="button" class="llb-btn llb-btn-primary" data-llb-dialog-confirm>' + esc(mode === 'rename' ? localPlaylistText('local_playlist_confirm_rename', '保存') : localPlaylistText('local_playlist_confirm_create', '创建')) + '</button>',
      '</div></div>'
    ].join('');
    localPlaylistDialogState = { mode: mode, id: playlist ? playlist.id : '' };
    bindLocalPlaylistDialogButtons(layer);
    var input = layer.querySelector('.llb-dialog-input');
    if (input && typeof input.focus === 'function') {
      try { input.focus(); if (typeof input.select === 'function') input.select(); } catch (_) {}
    }
  }

  function openLocalPlaylistAddTrackDialog(trackKey) {
    if (typeof document === 'undefined' || !document || !document.body) return;
    var esc = localPlaylistEsc;
    var key = String(trackKey == null ? '' : trackKey);
    var found = localPlaylistFindLibrarySongByKey(key);
    if (!found) {
      localPlaylistToast(localPlaylistText('local_playlist_track_unavailable', '该曲目已不在本地曲库中，无法播放'));
      return;
    }
    var state = loadLocalPlaylists();
    var layer = localPlaylistDialogLayer();
    var title = localPlaylistText('local_playlist_add_dialog_title', '把「{name}」加入歌单', {
      name: String(found.song.name || found.song.title || '') || localPlaylistText('local_playlist_unknown_track', '未知曲目')
    });
    var cancelLabel = esc(localPlaylistText('local_playlist_cancel', '取消'));
    if (!state.playlists.length) {
      layer.innerHTML = [
        '<div class="llb-dialog" role="dialog" aria-modal="true">',
        '<div class="llb-dialog-title">' + esc(title) + '</div>',
        '<div class="llb-dialog-error">' + esc(localPlaylistText('local_playlist_add_dialog_none', '还没有本地歌单，请先在「本地歌单」里新建一个')) + '</div>',
        '<div class="llb-dialog-actions">',
        '<button type="button" class="llb-btn" data-llb-dialog-cancel>' + cancelLabel + '</button>',
        '<button type="button" class="llb-btn llb-btn-primary" data-llb-dialog-new>' + esc(localPlaylistText('local_playlist_new', '新建歌单')) + '</button>',
        '</div></div>'
      ].join('');
      localPlaylistDialogState = { mode: 'info' };
      bindLocalPlaylistDialogButtons(layer);
      var newBtn = layer.querySelector('[data-llb-dialog-new]');
      if (newBtn) newBtn.addEventListener('click', function (ev) {
        if (ev && ev.preventDefault) ev.preventDefault();
        if (ev && ev.stopPropagation) ev.stopPropagation();
        closeLocalPlaylistDialog();
        openLocalPlaylistNameDialog('create', '');
      });
      return;
    }
    var options = state.playlists.map(function (pl) {
      var count = Array.isArray(pl.tracks) ? pl.tracks.length : 0;
      return '<option value="' + esc(pl.id) + '">' + esc(pl.name + '（' + localPlaylistText('local_playlist_song_count', '{count} 首', { count: count }) + '）') + '</option>';
    }).join('');
    layer.innerHTML = [
      '<div class="llb-dialog" role="dialog" aria-modal="true">',
      '<div class="llb-dialog-title">' + esc(title) + '</div>',
      '<select class="llb-dialog-select">' + options + '</select>',
      '<div class="llb-dialog-error" role="alert"></div>',
      '<div class="llb-dialog-actions">',
      '<button type="button" class="llb-btn" data-llb-dialog-cancel>' + cancelLabel + '</button>',
      '<button type="button" class="llb-btn llb-btn-primary" data-llb-dialog-confirm>' + esc(localPlaylistText('local_playlist_add_dialog_confirm', '加入')) + '</button>',
      '</div></div>'
    ].join('');
    localPlaylistDialogState = { mode: 'add-track', trackKey: key };
    var select = layer.querySelector('.llb-dialog-select');
    if (select && state.activeId) {
      for (var i = 0; i < select.options.length; i++) {
        if (select.options[i].value === state.activeId) { select.selectedIndex = i; break; }
      }
    }
    bindLocalPlaylistDialogButtons(layer);
    if (select && typeof select.focus === 'function') { try { select.focus(); } catch (_) {} }
  }

  function deleteLocalPlaylistWithConfirm(id) {
    if (typeof document === 'undefined' || !document || !document.body) return;
    var state = loadLocalPlaylists();
    var playlist = findLocalPlaylist(state, id);
    if (!playlist) return;
    var layer = localPlaylistDialogLayer();
    layer.innerHTML = [
      '<div class="llb-dialog" role="dialog" aria-modal="true">',
      '<div class="llb-dialog-title">' + localPlaylistEsc(localPlaylistText('local_playlist_delete_confirm', '确定删除本地歌单「{name}」？只删除本机歌单记录，不会影响歌曲文件。', { name: playlist.name })) + '</div>',
      '<div class="llb-dialog-actions">',
      '<button type="button" class="llb-btn" data-llb-dialog-cancel>' + localPlaylistEsc(localPlaylistText('local_playlist_cancel', '取消')) + '</button>',
      '<button type="button" class="llb-btn llb-btn-danger" data-llb-dialog-confirm>' + localPlaylistEsc(localPlaylistText('local_playlist_delete', '删除')) + '</button>',
      '</div></div>'
    ].join('');
    localPlaylistDialogState = { mode: 'confirm-delete', id: id };
    bindLocalPlaylistDialogButtons(layer);
    var confirmBtn = layer.querySelector('[data-llb-dialog-confirm]');
    if (confirmBtn && typeof confirmBtn.focus === 'function') { try { confirmBtn.focus(); } catch (_) {} }
  }

  // ---------------------------------------------------------------------------
  // 全局键盘（Esc 关浮层）与 初始化
  // ---------------------------------------------------------------------------
  function onLocalPlaylistDocumentKeydown(ev) {
    if (!ev || ev.key !== 'Escape') return;
    if (!isLocalLibraryBrowserOpen()) return;
    // 对话框有自己的 Esc 处理（stopPropagation），走到这里说明没有对话框
    closeLocalMusicLibraryBrowser();
  }

  function initLocalPlaylistModule() {
    listenLocalPlaylistDropPaths();
    installLocalPlaylistUi();
    ensureLocalPlaylistUiObserver();
    if (typeof window !== 'undefined' && window && typeof window.addEventListener === 'function') {
      window.addEventListener('load', function () {
        installLocalPlaylistUi();
        ensureLocalPlaylistUiObserver();
      });
      window.addEventListener('storage', function (ev) {
        if (!ev || ev.key !== LOCAL_PLAYLISTS_STORAGE_KEY) return;
        refreshLocalLibraryBrowser();
      });
    }
    if (typeof document !== 'undefined' && document && typeof document.addEventListener === 'function') {
      document.addEventListener('keydown', onLocalPlaylistDocumentKeydown);
    }
    if (typeof window !== 'undefined' && window && window.MineradioI18n && typeof window.MineradioI18n.onLanguageChange === 'function') {
      try { window.MineradioI18n.onLanguageChange(refreshLocalPlaylistStaticLabels); } catch (_) {}
    }
    if (typeof setTimeout === 'function') {
      var t1 = setTimeout(function () { installLocalPlaylistUi(); refreshLocalLibraryBrowser(); }, 400);
      var t2 = setTimeout(function () { installLocalPlaylistUi(); refreshLocalLibraryBrowser(); }, 1600);
      localPlaylistUiRetryTimers.push(t1, t2);
    }
  }

  // ---------------------------------------------------------------------------
  // 对外句柄（自测 / 诊断 / Lead 集成可用；也方便以后别的模块触发）
  // ---------------------------------------------------------------------------
  window.MineradioLocalPlaylists = {
    storageKey: LOCAL_PLAYLISTS_STORAGE_KEY,
    loadState: loadLocalPlaylists,
    saveState: saveLocalPlaylists,
    importFiles: importLocalPlaylistFilesWithFeedback,
    importDroppedFileNames: importDroppedPlaylistFiles,
    exportQueue: exportQueueAsM3U,
    routeDropFiles: routeLocalPlaylistUploadFiles,
    isPlaylistUploadFile: isPlaylistUploadFile,
    openBrowser: openLocalMusicLibraryBrowser,
    closeBrowser: closeLocalMusicLibraryBrowser,
    refreshBrowser: refreshLocalLibraryBrowser,
    switchView: switchLocalLibraryBrowserView,
    openPlaylistDetail: openLocalPlaylistDetail,
    createPlaylist: createLocalPlaylist,
    renamePlaylist: renameLocalPlaylist,
    deletePlaylist: deleteLocalPlaylistById,
    addTrackToPlaylist: addLocalLibraryTrackToPlaylist,
    errorText: localPlaylistErrorText,
    installUi: installLocalPlaylistUi,
    isBrowserOpen: isLocalLibraryBrowserOpen,
    setDropPathsForTest: function (paths) {
      localPlaylistDroppedPaths = { paths: Array.isArray(paths) ? paths.slice() : [], at: Date.now() };
    }
  };

  initLocalPlaylistModule();
})();
