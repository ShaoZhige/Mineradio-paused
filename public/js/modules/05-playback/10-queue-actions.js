// 本模块界面文案统一走 i18n；词典是唯一文案来源，缺键时退回内置中文模板。
// UI copy in this module goes through i18n; the dictionary is the single source of copy.
// 两种形态：xxxText('key') 缺键返回键名；xxxText('key', '兜底') 显式指定缺键时显示什么；
// xxxText('key', '含 {p} 的模板', {p: v}) 带插值，params 同时喂给 t() 与兜底模板。
// Two call shapes: key-only shows the bare key on a miss; an explicit fallback says what to
// show instead; params interpolate into both the dictionary hit and the fallback template.
function queueActionsText(key, fallback, params) {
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

function queueSong(song, opts) {
  opts = opts || {};
  if (!song) return -1;
  var cloned = cloneSong(song);
  var insertAt = playQueue.length;
  if (opts.position === 'next') {
    var key = queueItemKey(cloned);
    var existing = -1;
    if (key) {
      for (var i = 0; i < playQueue.length; i++) {
        if (queueItemKey(playQueue[i]) === key) { existing = i; break; }
      }
    }
    if (existing === currentIdx) return currentIdx;
    if (existing >= 0) {
      cloned = playQueue.splice(existing, 1)[0];
      if (currentIdx >= 0 && existing < currentIdx) currentIdx -= 1;
    }
    var hasCurrent = currentIdx >= 0 && currentIdx < playQueue.length;
    insertAt = hasCurrent ? Math.min(playQueue.length, currentIdx + 1) : playQueue.length;
    playQueue.splice(insertAt, 0, cloned);
  } else {
    playQueue.push(cloned);
    insertAt = playQueue.length - 1;
  }
  safeRenderQueuePanel('queue-song');
  safeShelfRebuild('queue-song');
  return insertAt;
}
function queueSongNext(song) {
  return queueSong(song, { position: 'next' });
}
function queueSearchResult(i) {
  var song = playlist[i]; if (!song) return;
  queueSongNext(song);
  showToast(queueActionsText('search_set_next_prefix') + song.name);
}
function queueDetailSongNext(song) {
  if (!song || song.type === 'podcast-radio') return;
  queueSongNext(song);
  showToast(queueActionsText('search_set_next_prefix') + (song.name || ''));
}
function queueIndexNext(i) {
  i = Number(i);
  if (!isFinite(i) || i < 0 || i >= playQueue.length) return;
  var song = playQueue[i];
  queueSongNext(song);
  showToast(queueActionsText('search_set_next_prefix') + (song && song.name ? song.name : ''));
}
function openQueueArtist(i) {
  var song = playQueue && playQueue[i];
  if (song) openArtistDetailForSong(song);
}
function moveQueueIndexToTop(idx) {
  idx = Number(idx);
  if (!isFinite(idx) || idx < 0 || idx >= playQueue.length) return -1;
  if (idx === 0) return 0;
  var item = playQueue.splice(idx, 1)[0];
  playQueue.unshift(item);
  if (currentIdx === idx) currentIdx = 0;
  else if (currentIdx >= 0 && currentIdx < idx) currentIdx += 1;
  saveQueueOrderForCurrentQueue('queue-move-top');
  return 0;
}
function moveQueueIndex(fromIdx, toIdx, opts) {
  opts = opts || {};
  fromIdx = Math.round(Number(fromIdx));
  toIdx = Math.round(Number(toIdx));
  if (!playQueue.length) return false;
  if (!isFinite(fromIdx) || !isFinite(toIdx)) return false;
  if (fromIdx < 0 || fromIdx >= playQueue.length) return false;
  toIdx = Math.max(0, Math.min(playQueue.length - 1, toIdx));
  if (fromIdx === toIdx) return false;
  var currentSong = currentIdx >= 0 && currentIdx < playQueue.length ? playQueue[currentIdx] : null;
  var item = playQueue.splice(fromIdx, 1)[0];
  playQueue.splice(toIdx, 0, item);
  if (currentSong) {
    var nextCurrentIdx = playQueue.indexOf(currentSong);
    currentIdx = nextCurrentIdx >= 0 ? nextCurrentIdx : Math.min(currentIdx, playQueue.length - 1);
  } else {
    currentIdx = -1;
  }
  if (opts.renderPanel !== false) safeRenderQueuePanel('queue-reorder', { animate: false, scrollCurrent: false, deferWhenHidden: false });
  if (opts.rebuildShelf !== false) safeShelfRebuild('queue-reorder', true);
  if (opts.persistSnapshot !== false && typeof saveLastPlaybackSnapshot === 'function') saveLastPlaybackSnapshot(true, 'queue-reorder');
  saveQueueOrderForCurrentQueue('queue-reorder');
  return true;
}
function playSearchResult(i) {
  var song = playlist[i]; if (!song) return;
  homeForcedOpen = false;
  homeSuppressed = false;
  setHomeControlsLocked(false);
  if (!playQueue.length) { playQueue.unshift(cloneSong(song)); currentIdx = 0; }
  else {
    var matchIdx = -1;
    var targetKey = queueItemKey(song);
    for (var j = 0; j < playQueue.length; j++) if (queueItemKey(playQueue[j]) === targetKey) { matchIdx = j; break; }
    if (matchIdx >= 0) currentIdx = moveQueueIndexToTop(matchIdx);
    else { playQueue.unshift(cloneSong(song)); currentIdx = 0; }
  }
  $results.classList.remove('show');
  $input.value = ''; $input.blur();
  playQueueAt(currentIdx);
}

// ============================================================
//  队列增强（P0-3）：排序 / 置顶置底 / 当前队列顺序持久化
// ============================================================
// 只持久化「当前队列」的顺序：localStorage[QUEUE_ORDER_STORE_KEY] = JSON.stringify(queueItemKey[])。
// - 不按歌单/来源分别存 map；歌单打开时仍用歌单原有顺序，绝不在这里按存序重排。
// - 只有重启后恢复「上次播放快照」的同一个队列时，才把存下的 key 序列套回去。
// - 存的是完整 key 序列（保序、含重复歌），重复曲按出现先后一一配对；新加进队列、
//   不在存序里的曲目排在已匹配曲目之后，并保持它们原来的相对顺序。
// - 任何重排都只动 playQueue 的元素并重定位 currentIdx，不调用 playQueueAt/play，
//   所以正在播放的音频、当前曲对象与播放不被打断。
var queueSortMode = '';
var queueOrderPersistState = {
  installed: false,
  bootDone: false,
  // 上次退出时正在放本地曲目：队列要等本地库异步恢复（restorePersistedLocalLibrary）才出现，
  // 先保留旧存序，等它恢复出队列的那一帧再套用。
  localPending: false,
  // 本地库恢复得足够快、在 boot hook 之前就画过一帧 'local-library-missing'（当前曲已不在库里，
  // 快照被清掉）：记一笔，boot hook 仍能把存序套到恢复出来的曲库队列上。
  sawLocalMissingBeforeBoot: false,
  lastPayload: null
};
var QUEUE_ORDER_MAX_KEYS = 20000;

function readPersistedQueueOrderKeys() {
  try {
    var raw = localStorage.getItem(QUEUE_ORDER_STORE_KEY);
    if (!raw) return [];
    var parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    var keys = [];
    for (var i = 0; i < parsed.length && keys.length < QUEUE_ORDER_MAX_KEYS; i++) {
      if (typeof parsed[i] === 'string' && parsed[i]) keys.push(parsed[i]);
    }
    return keys;
  } catch (e) {
    return [];
  }
}
function currentQueueOrderPayload() {
  if (!Array.isArray(playQueue) || !playQueue.length) return '';
  var keys = [];
  for (var i = 0; i < playQueue.length && i < QUEUE_ORDER_MAX_KEYS; i++) keys.push(queueItemKey(playQueue[i]));
  return JSON.stringify(keys);
}
function saveQueueOrderForCurrentQueue(reason) {
  var state = queueOrderPersistState;
  if (!state.bootDone) return false;
  if (state.localPending) {
    // 本地库恢复还没回来：队列还是空的就先别动旧顺序；队列已经换成别的（非本地恢复）才覆盖。
    if (!Array.isArray(playQueue) || !playQueue.length) return false;
    state.localPending = false;
  }
  var payload = currentQueueOrderPayload();
  if (payload === state.lastPayload) return false;
  try {
    if (payload) localStorage.setItem(QUEUE_ORDER_STORE_KEY, payload);
    else localStorage.removeItem(QUEUE_ORDER_STORE_KEY);
    state.lastPayload = payload;
    return true;
  } catch (e) {
    return false;
  }
}
// 把存下的 key 顺序套到当前 playQueue。返回是否真的重排。
function applyQueueOrderKeysToCurrentQueue(keys) {
  if (!Array.isArray(keys) || keys.length < 2) return false;
  if (!Array.isArray(playQueue) || playQueue.length < 2) return false;
  var positions = Object.create(null);
  for (var k = 0; k < keys.length; k++) {
    var key = keys[k];
    if (!key) continue;
    if (!positions[key]) positions[key] = [];
    positions[key].push(k);
  }
  var entries = [];
  var matched = 0;
  for (var i = 0; i < playQueue.length; i++) {
    var songKey = queueItemKey(playQueue[i]);
    var rank = Infinity;
    if (songKey && positions[songKey] && positions[songKey].length) {
      rank = positions[songKey].shift();
      matched++;
    }
    entries.push({ song: playQueue[i], rank: rank, order: i });
  }
  // 至少对上一半（以队列与存序里较短的一方为准）才认为这份存序属于当前队列，
  // 否则可能把旧队列的顺序错套到新队列上 —— 宁愿按当前顺序不动。
  if (matched < 2 || matched * 2 < Math.min(playQueue.length, keys.length)) return false;
  entries.sort(function (a, b) {
    if (a.rank !== b.rank) return a.rank < b.rank ? -1 : 1;
    return a.order - b.order;
  });
  var newCurrent = -1;
  for (var n = 0; n < entries.length; n++) {
    playQueue[n] = entries[n].song;
    if (entries[n].order === currentIdx) newCurrent = n;
  }
  if (newCurrent >= 0) currentIdx = newCurrent;
  return true;
}
// 「默认」排序基线：记录队列最初的顺序（歌单载入时为歌单原始顺序；其它来源在首次排序前懒捕获）。
// 只存 key 序列并按队列引用判归属；恢复默认复用 applyQueueOrderKeysToCurrentQueue 的重复键配对
// 与「未匹配曲目后置」逻辑，所以续页/新加入的曲目会按出现顺序留在末尾，已删除的曲目自然忽略。
var queueDefaultOrderState = { queueRef: null, keys: [] };
function queueOrderKeysCoverCurrentQueue(keys) {
  if (!Array.isArray(keys) || keys.length < 2) return false;
  if (!Array.isArray(playQueue) || playQueue.length < 2) return false;
  var seen = Object.create(null);
  for (var k = 0; k < keys.length; k++) {
    var key = keys[k];
    if (!key) continue;
    if (!seen[key]) seen[key] = 0;
    seen[key] += 1;
  }
  var matched = 0;
  for (var i = 0; i < playQueue.length; i++) {
    var songKey = queueItemKey(playQueue[i]);
    if (songKey && seen[songKey] > 0) {
      seen[songKey] -= 1;
      matched += 1;
    }
  }
  // 与 applyQueueOrderKeysToCurrentQueue 同一门槛：至少对上一半，避免把旧队列的顺序套到新队列上。
  return matched >= 2 && matched * 2 >= Math.min(playQueue.length, keys.length);
}
function captureQueueDefaultOrder(reason) {
  if (!Array.isArray(playQueue)) return false;
  var keys = [];
  for (var i = 0; i < playQueue.length && i < QUEUE_ORDER_MAX_KEYS; i++) keys.push(queueItemKey(playQueue[i]));
  queueDefaultOrderState.queueRef = playQueue;
  queueDefaultOrderState.keys = keys;
  // 新队列（如载入歌单）从「默认」状态开始：清掉上一条队列留下的排序模式与按钮显示。
  queueSortMode = '';
  if (typeof updateQueueSortToolbarActive === 'function') updateQueueSortToolbarActive();
  return true;
}
// 歌单续页：按接口返回的歌单原始顺序（未打乱前）把新页 key 追加进基线。
function appendQueueDefaultOrderSongs(songs) {
  if (!Array.isArray(songs) || !songs.length) return;
  var state = queueDefaultOrderState;
  if (!state || state.queueRef !== playQueue || !Array.isArray(state.keys)) return;
  for (var i = 0; i < songs.length && state.keys.length < QUEUE_ORDER_MAX_KEYS; i++) {
    state.keys.push(queueItemKey(songs[i]));
  }
}
function ensureQueueDefaultOrderForCurrentQueue() {
  var state = queueDefaultOrderState;
  if (state && state.queueRef === playQueue && queueOrderKeysCoverCurrentQueue(state.keys)) return true;
  return captureQueueDefaultOrder('ensure');
}
function restoreQueueDefaultOrder() {
  if (!Array.isArray(playQueue) || playQueue.length < 2) return false;
  if (!ensureQueueDefaultOrderForCurrentQueue()) return false;
  return applyQueueOrderKeysToCurrentQueue(queueDefaultOrderState.keys);
}
function queueSortStrCompare(a, b) {
  a = a == null ? '' : String(a);
  b = b == null ? '' : String(b);
  try {
    return a.localeCompare(b, 'zh-Hans-CN', { numeric: true });
  } catch (e) {
    return a < b ? -1 : (a > b ? 1 : 0);
  }
}
function queueSortDurationMs(song) {
  if (!song) return 0;
  if (typeof playbackDurationFromSong === 'function') {
    var seconds = Number(playbackDurationFromSong(song)) || 0;
    return isFinite(seconds) && seconds > 0 ? seconds * 1000 : 0;
  }
  var ms = Number(song.durationMs != null ? song.durationMs : song.dt);
  if (isFinite(ms) && ms > 0) return ms;
  var raw = Number(song.duration);
  return isFinite(raw) && raw > 0 ? raw * 1000 : 0;
}
function makeQueueSortCompare(mode) {
  if (mode === 'artist') {
    return function (a, b) { return queueSortStrCompare(a.artist, b.artist) || queueSortStrCompare(a.name, b.name); };
  }
  if (mode === 'duration') {
    return function (a, b) { return (queueSortDurationMs(a) - queueSortDurationMs(b)) || queueSortStrCompare(a.name, b.name); };
  }
  return function (a, b) { return queueSortStrCompare(a.name, b.name); };
}
function queueSortModeLabel(mode) {
  if (mode === 'default') return queueActionsText('queue_sort_done_default', '已恢复默认顺序');
  if (mode === 'artist') return queueActionsText('queue_sort_done_artist', '已按歌手排序队列');
  if (mode === 'duration') return queueActionsText('queue_sort_done_duration', '已按时长排序队列');
  if (mode === 'random') return queueActionsText('queue_sort_done_random', '已随机打乱队列');
  return queueActionsText('queue_sort_done_title', '已按标题排序队列');
}
function sortQueueBy(mode) {
  mode = String(mode || '');
  if (mode === 'default') {
    if (!Array.isArray(playQueue) || !playQueue.length) return false;
    if (playQueue.length < 2) {
      showToast(queueActionsText('queue_sort_too_short', '队列不足两首，无需排序'));
      return false;
    }
    restoreQueueDefaultOrder();
    queueSortMode = '';
    safeRenderQueuePanel('queue-sort-default', { animate: true, scrollCurrent: true, deferWhenHidden: false });
    safeShelfRebuild('queue-sort-default', true);
    if (typeof saveLastPlaybackSnapshot === 'function') saveLastPlaybackSnapshot(true, 'queue-sort-default');
    saveQueueOrderForCurrentQueue('queue-sort-default');
    if (typeof updateQueueSortToolbarActive === 'function') updateQueueSortToolbarActive();
    showToast(queueSortModeLabel('default'));
    return true;
  }
  if (mode !== 'title' && mode !== 'artist' && mode !== 'duration' && mode !== 'random') mode = 'title';
  if (!Array.isArray(playQueue) || !playQueue.length) return false;
  if (playQueue.length < 2) {
    showToast(queueActionsText('queue_sort_too_short', '队列不足两首，无需排序'));
    return false;
  }
  // 第一次排序前先把当前队列顺序记成「默认」基线（从歌单载入时基线已是歌单原始顺序，不会被覆盖）。
  ensureQueueDefaultOrderForCurrentQueue();
  // 用「原下标」标记当前曲：重排后按标记找回 currentIdx，即使队列里有重复引用也不丢。
  var entries = [];
  for (var i = 0; i < playQueue.length; i++) entries.push({ song: playQueue[i], order: i });
  if (mode === 'random') {
    if (typeof shuffleArrayInPlace === 'function') {
      shuffleArrayInPlace(entries);
    } else {
      for (var s = entries.length - 1; s > 0; s--) {
        var j = Math.floor(Math.random() * (s + 1));
        var swap = entries[s]; entries[s] = entries[j]; entries[j] = swap;
      }
    }
  } else {
    var compare = makeQueueSortCompare(mode);
    entries.sort(function (a, b) { return compare(a.song, b.song) || (a.order - b.order); });
  }
  var newCurrent = -1;
  for (var n = 0; n < entries.length; n++) {
    playQueue[n] = entries[n].song;
    if (entries[n].order === currentIdx) newCurrent = n;
  }
  if (currentIdx >= 0 && currentIdx < playQueue.length) {
    currentIdx = newCurrent >= 0 ? newCurrent : Math.max(0, Math.min(currentIdx, playQueue.length - 1));
  }
  queueSortMode = mode;
  safeRenderQueuePanel('queue-sort-' + mode, { animate: true, scrollCurrent: true, deferWhenHidden: false });
  safeShelfRebuild('queue-sort-' + mode, true);
  if (typeof saveLastPlaybackSnapshot === 'function') saveLastPlaybackSnapshot(true, 'queue-sort-' + mode);
  saveQueueOrderForCurrentQueue('queue-sort-' + mode);
  if (typeof updateQueueSortToolbarActive === 'function') updateQueueSortToolbarActive();
  showToast(queueSortModeLabel(mode));
  return true;
}
// 启动过程中队列可能在 boot hook 之前被换掉（例如自动续播失败退回首页推荐队列）：
// 只有当前队列确实还是快照恢复出来的那个（current 对得上），才把旧存序套上去。
function queueMatchesRestoredSnapshot(snapshot) {
  if (!snapshot || !Array.isArray(playQueue) || !playQueue.length) return false;
  var snapCurrent = snapshot.current || null;
  if (snapCurrent && currentIdx >= 0 && playQueue[currentIdx]) {
    var curKey = queueItemKey(playQueue[currentIdx]);
    var snapCurrentKey = queueItemKey(snapCurrent);
    if (curKey && snapCurrentKey) return curKey === snapCurrentKey;
  }
  var snapQueue = Array.isArray(snapshot.queue) ? snapshot.queue : [];
  if (!snapQueue.length) return false;
  var counts = Object.create(null);
  for (var i = 0; i < snapQueue.length; i++) {
    var key = queueItemKey(snapQueue[i]);
    if (key) counts[key] = (counts[key] || 0) + 1;
  }
  var limit = Math.min(playQueue.length, snapQueue.length);
  var overlap = 0;
  for (var j = 0; j < limit; j++) {
    var queueKey = queueItemKey(playQueue[j]);
    if (queueKey && counts[queueKey] > 0) {
      counts[queueKey] -= 1;
      overlap += 1;
    }
  }
  return limit > 0 && overlap >= Math.ceil(limit * 0.8);
}
// 启动时只对「恢复出来的上次播放队列」套用存序（不刷新页面内新开的歌单）。
function restoreQueueOrderOnBoot() {
  var state = queueOrderPersistState;
  if (state.bootDone) return;
  try {
    var snapshot = typeof restoredLastPlaybackSnapshot !== 'undefined' ? restoredLastPlaybackSnapshot : null;
    var queueReady = Array.isArray(playQueue) && playQueue.length > 0;
    var waitingLocal = false;
    if (snapshot && !queueReady) {
      try {
        waitingLocal = typeof isLocalPlaybackSnapshot === 'function'
          ? !!isLocalPlaybackSnapshot(snapshot)
          : !!(snapshot.current && (snapshot.current.type === 'local' || snapshot.current.localKey || snapshot.current.localMissing));
      } catch (e) { waitingLocal = false; }
      if (!waitingLocal && typeof currentLocalSong !== 'undefined' && currentLocalSong) waitingLocal = true;
    }
    if (waitingLocal) {
      // 本地库是异步恢复的：先放行保存逻辑，但保持「等本地队列」标记，别让空队列覆盖旧存序。
      state.bootDone = true;
      state.localPending = true;
      return;
    }
    if (queueReady && ((snapshot && queueMatchesRestoredSnapshot(snapshot)) || state.sawLocalMissingBeforeBoot)) {
      var keys = readPersistedQueueOrderKeys();
      if (keys.length >= 2) {
        var applied = applyQueueOrderKeysToCurrentQueue(keys);
        // 此刻 bootDone 仍为 false，包装的 safeRenderQueuePanel 不会顺手保存；
        // 先渲染一帧再置 bootDone，下面统一保存（套用成功即与存序相同，不重复写）。
        if (applied && typeof safeRenderQueuePanel === 'function') {
          safeRenderQueuePanel('queue-order-restore', { animate: false, scrollCurrent: false, deferWhenHidden: false });
        }
      }
    }
    state.bootDone = true;
    if (queueReady) saveQueueOrderForCurrentQueue('queue-order-boot');
  } catch (e) {
    state.bootDone = true;
    console.warn('[QueueOrder] boot restore', e);
  }
}
// 队列顺序只在「队列本身变了」时落盘。现有所有队列改动都会经过 safeRenderQueuePanel，
// 而播放快照的定时保存（saveLastPlaybackSnapshot）是兜底；两者都在这里薄薄包一层，
// 这样不用改 09-queue-snapshot / 14-player-controls 等共享模块。
function installQueueOrderRuntimeHooks() {
  var state = queueOrderPersistState;
  if (state.installed || typeof window === 'undefined') return;
  if (typeof window.safeRenderQueuePanel !== 'function' || typeof window.saveLastPlaybackSnapshot !== 'function') return;
  state.installed = true;
  var originalRenderQueuePanel = window.safeRenderQueuePanel;
  var originalSavePlaybackSnapshot = window.saveLastPlaybackSnapshot;
  window.safeRenderQueuePanel = function (reason, opts) {
    if (!state.bootDone && reason === 'local-library-missing') state.sawLocalMissingBeforeBoot = true;
    if (state.bootDone && state.localPending && Array.isArray(playQueue)) {
      var localReason = reason === 'local-library-restore' || reason === 'local-library-missing';
      if (localReason) {
        // 到这一帧本地库才把队列交回来：先套存序并重定位 currentIdx，再走原本的渲染。
        state.localPending = false;
        if (playQueue.length >= 2) {
          try {
            applyQueueOrderKeysToCurrentQueue(readPersistedQueueOrderKeys());
          } catch (e) {
            console.warn('[QueueOrder] apply-local-restore', e);
          }
        }
      } else if (playQueue.length) {
        // 恢复完成前队列已经换成了别的（用户点了歌单/加了歌）：新队列保持自己的原始顺序。
        state.localPending = false;
      }
    }
    var out = originalRenderQueuePanel.apply(this, arguments);
    saveQueueOrderForCurrentQueue('render:' + reason);
    return out;
  };
  window.saveLastPlaybackSnapshot = function (force, reason) {
    var out = originalSavePlaybackSnapshot.apply(this, arguments);
    saveQueueOrderForCurrentQueue('snapshot:' + reason);
    return out;
  };
  window.addEventListener('beforeunload', function () { saveQueueOrderForCurrentQueue('beforeunload'); });
  window.addEventListener('pagehide', function () { saveQueueOrderForCurrentQueue('pagehide'); });
}
installQueueOrderRuntimeHooks();
if (typeof window !== 'undefined' && typeof window.__mineradioDefer === 'function') {
  // loader 在最后一个模块加载完才依次跑 boot hooks（晚于同步的 startup 恢复/首帧渲染，
  // 早于绝大多数启动自动续播的定时器），是套用存序且不打断播放的最佳时机。
  window.__mineradioDefer(function () {
    installQueueOrderRuntimeHooks();
    restoreQueueOrderOnBoot();
  });
} else if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
  window.addEventListener('load', function () {
    installQueueOrderRuntimeHooks();
    restoreQueueOrderOnBoot();
  });
}
