// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function playlistDetailText(key, fallback, params) {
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
var playlistPanelDetailState = { key: '', loading: false, loadingMore: false, playlist: null, tracks: [], token: 0, total: 0, nextOffset: 0, hasMore: false, page: 0, scrollTop: 0, controller: null, warmTimer: 0, renderLimit: PLAYLIST_DETAIL_INITIAL_RENDER, error: '', message: '' };
function queueVirtualSpacerHtml(height) {
  height = Math.max(0, Math.round(Number(height) || 0));
  return height ? '<div class="queue-virtual-spacer" aria-hidden="true" style="height:' + height + 'px"></div>' : '';
}
function queuePanelVirtualWindow(list, scroller, total, selfScroll, forceIndex) {
  total = Math.max(0, Number(total) || 0);
  if (!total) return { start: 0, end: 0, top: 0, bottom: 0 };
  var rowStep = QUEUE_VIRTUAL_ROW_STEP;
  var viewport = Math.max(rowStep * 4, Number(scroller && scroller.clientHeight) || rowStep * 9);
  var visibleRows = Math.max(4, Math.ceil(viewport / rowStep));
  var start = 0;
  if (forceIndex != null && forceIndex >= 0 && forceIndex < total) {
    start = Math.max(0, Math.floor(forceIndex - visibleRows * 0.42) - QUEUE_VIRTUAL_OVERSCAN);
  } else if (selfScroll) {
    start = Math.max(0, Math.floor((Number(scroller && scroller.scrollTop) || 0) / rowStep) - QUEUE_VIRTUAL_OVERSCAN);
  } else if (list && scroller && list.getBoundingClientRect && scroller.getBoundingClientRect) {
    var listRect = list.getBoundingClientRect();
    var scrollerRect = scroller.getBoundingClientRect();
    var visibleTop = Math.max(0, scrollerRect.top - listRect.top);
    start = Math.max(0, Math.floor(visibleTop / rowStep) - QUEUE_VIRTUAL_OVERSCAN);
  }
  var maxRows = visibleRows + QUEUE_VIRTUAL_OVERSCAN * 2;
  var end = Math.min(total, start + maxRows);
  start = Math.max(0, Math.min(start, Math.max(0, total - maxRows)));
  end = Math.min(total, Math.max(end, start + maxRows));
  return { start: start, end: end, top: start * rowStep, bottom: Math.max(0, total - end) * rowStep };
}
// rAF 句柄可能被丢弃（窗口最小化、页面被遮挡、渲染进程刚从后台回到前台）：那个 id 再也不会
// 回调，而 `if (state.raf) return` 会一直把它当成「已经排过队」，于是之后每次滚动都被短路，
// 列表从此不再换窗口——占位符留在原地，就是一片空白。超过一个心跳就当作句柄已死，重新排队。
// A rAF handle can be dropped (minimised window, occluded page, renderer back from background):
// the id never calls back, while `if (state.raf) return` keeps treating it as queued, so every
// later scroll is short-circuited, the list stops re-windowing and the spacers sit there as blank
// space. Past one heartbeat the handle is presumed dead and re-armed.
var PANEL_VIRTUAL_RAF_STALE_MS = 400;
function takePanelVirtualFrame(state) {
  if (!state) return false;
  if (state.raf) {
    if (Date.now() - (state.rafAt || 0) < PANEL_VIRTUAL_RAF_STALE_MS) return false;
    try { cancelAnimationFrame(state.raf); } catch (e) { }
    state.raf = 0;
  }
  state.rafAt = Date.now();
  return true;
}
function scheduleQueuePanelVirtualRender() {
  if (!takePanelVirtualFrame(queuePanelVirtualState)) return;
  queuePanelVirtualState.raf = requestAnimationFrame(function () {
    queuePanelVirtualState.raf = 0;
    if (miniQueueOpen) renderMiniQueuePanel({ animate: false, scrollCurrent: false });
    if (queueViewTab === 'queue' && isPlaylistPanelVisibleForRender()) {
      renderQueuePanel({ animate: false, scrollCurrent: false });
    }
  });
}
function maybeRequestPlaylistQueuePageFromScroller(scroller) {
  if (!scroller || typeof requestPlaylistQueueHydrationForBrowse !== 'function') return false;
  if (scroller.scrollTop + scroller.clientHeight < scroller.scrollHeight - QUEUE_VIRTUAL_ROW_STEP * 6) return false;
  return requestPlaylistQueueHydrationForBrowse();
}
function queuePanelItemKey(song, fallback) {
  try {
    if (typeof queueItemKey === 'function') return queueItemKey(song) || fallback;
  } catch (e) { }
  return song && (song.id || song.mid || song.localKey || song.name) || fallback;
}
function bindMiniQueueLazyRender() {
  var list = document.getElementById('mini-queue-list');
  if (!list || miniQueueLazyBound) return;
  miniQueueLazyBound = true;
  list.addEventListener('scroll', function () {
    if (!miniQueueOpen) return;
    scheduleQueuePanelVirtualRender();
    maybeRequestPlaylistQueuePageFromScroller(list);
  }, { passive: true });
}
function normalizePlaylistProvider(provider) {
  if (provider === 'mineradio') return 'mineradio';
  if (provider === 'applemusic' || provider === 'appleMusic' || provider === 'apple_music') return 'applemusic';
  if (provider === 'qq' || provider === 'kugou' || provider === 'qishui' || provider === 'spotify') return provider;
  return 'netease';
}
function playlistProviderLabel(provider) {
  provider = normalizePlaylistProvider(provider);
  if (provider === 'mineradio') return 'MR';
  return provider === 'qq' ? 'QQ' : (provider === 'kugou' ? 'KG' : (provider === 'qishui' ? 'QS' : (provider === 'spotify' ? 'SP' : (provider === 'applemusic' ? 'AM' : 'NE'))));
}
function playlistProviderName(provider) {
  provider = normalizePlaylistProvider(provider);
  if (provider === 'mineradio') return playlistDetailText('pl_builtin');
  if (provider === 'spotify') return 'Spotify';
  if (provider === 'applemusic') return 'Apple Music';
  return provider === 'qq' ? playlistDetailText('login_qq', 'QQ 音乐') : (provider === 'kugou' ? playlistDetailText('provider_kugou') : (provider === 'qishui' ? playlistDetailText('provider_qishui') : playlistDetailText('track_netease_music')));
}
function playlistPanelKey(provider, id) {
  provider = normalizePlaylistProvider(provider);
  return provider + ':' + String(id || '');
}
function playlistPanelProviderId(provider, id) {
  provider = normalizePlaylistProvider(provider);
  if (provider === 'mineradio') return 'mineradio:' + id;
  if (provider === 'qq') return 'qq:' + id;
  if (provider === 'kugou') return 'kugou:' + id;
  if (provider === 'qishui') return 'qishui:' + id;
  if (provider === 'spotify') return 'spotify:' + id;
  if (provider === 'applemusic') return 'applemusic:' + id;
  return id;
}
function playlistCardPriority(pl) {
  if (!pl) return 10;
  if (pl.virtual || String(pl.id || '') === 'spotify-liked' || Number(pl.specialType || 0) === 5) return 0;
  return 1;
}
function prioritizePlaylistGroupItems(items) {
  return (items || []).map(function (pl, idx) {
    return { pl: pl, idx: idx, priority: playlistCardPriority(pl) };
  }).sort(function (a, b) {
    if (a.priority !== b.priority) return a.priority - b.priority;
    return a.idx - b.idx;
  }).map(function (entry) { return entry.pl; });
}
function playlistPanelNoticeHtml(text, isError) {
  text = String(text || '').trim();
  if (!text) text = playlistDetailText('pl_no_playable');
  return '<div style="text-align:center;padding:14px 10px;color:' + (isError ? 'rgba(255,180,160,.82)' : 'rgba(255,255,255,.30)') + ';font-size:11.5px;line-height:1.55">' + escHtml(text) + '</div>';
}
// 分页取代了原来的内部滚动：一页固定 PLAYLIST_DETAIL_PAGE_SIZE 首，左右翻页（2026-10-26）。
// 页数按 total 算而不是按已加载条数算——列表是流式拉的，用已加载条数会让页数在拉取过程中跳变。
// Paging replaces the old inner scroll: a fixed page size and left/right paging. The page count
// follows total, not the loaded rows, or it would shift while batches stream in.
function playlistPanelDetailPageOf(st) {
  st = st || playlistPanelDetailState;
  var total = Math.max(0, Number(st.total) || 0, (st.tracks || []).length);
  var pages = Math.max(1, Math.ceil(total / PLAYLIST_DETAIL_PAGE_SIZE));
  var page = Math.min(Math.max(0, Number(st.page) || 0), pages - 1);
  return { page: page, pages: pages, total: total };
}
function playlistPanelDetailRowsHtml(options) {
  options = options || {};
  var st = playlistPanelDetailState;
  var tracks = st.tracks || [];
  if (st.loading && !tracks.length) {
    return playlistDetailText('pl_first_batch_html');
  }
  // 一整批都被过滤掉（例如整页条目暂时都不可播）但后面还有页时，不能说"没有歌"：
  // 那会让用户以为歌单是空的，实际还在往下拉。继续显示加载态，等真的拉完再下结论。
  // An all-filtered batch with pages left is not "empty playlist": keep the loading state.
  if (!tracks.length && (st.hasMore || st.loadingMore)) {
    return playlistDetailText('pl_first_batch_html');
  }
  if (!tracks.length) return playlistPanelNoticeHtml(st.message || st.error || '', !!st.error);
  var pageInfo = playlistPanelDetailPageOf(st);
  var pageStart = pageInfo.page * PLAYLIST_DETAIL_PAGE_SIZE;
  var pageTracks = tracks.slice(pageStart, pageStart + PLAYLIST_DETAIL_PAGE_SIZE);
  // 翻到一页还没拉回来的位置：先给占位，补齐后由 loadMore 重绘。不做成空白，
  // 否则用户会以为这个歌单到这儿就没了。
  // A page whose rows are not fetched yet gets a placeholder rather than an empty box.
  if (!pageTracks.length && st.hasMore) {
    return '<div class="pl-detail-row pl-detail-loading-row"><span class="queue-hydration-spinner spinning"></span><div style="flex:1;min-width:0"><div class="pl-detail-row-title">' +
      escHtml(playlistDetailText('pl_preloading_more')) + '</div></div></div>';
  }
  // 多选态：行首插勾选框，并隐藏逐行移除按钮（此时点行只切换勾选，留着移除按钮是误导）。
  // In multi-select a checkbox is prefixed and the per-row remove button is hidden: a click then
  // only toggles the tick, so a visible remove button would be misleading.
  var msDetailActive = typeof playlistMultiActiveFor === 'function' && playlistMultiActiveFor('detail', st.key);
  var rows = pageTracks.map(function (song, localIndex) {
    var i = pageStart + localIndex;
    var thumb = songCoverSrc(song, 60);
    var imgTag = thumb ? '<img src="' + escHtml(thumb) + '" alt="" loading="lazy" decoding="async" data-on-error="this.style.opacity=0.2">' : '<div style="width:34px;height:34px;border-radius:7px;background:rgba(255,255,255,.06);flex:0 0 auto"></div>';
    var removeButton = !msDetailActive && normalizePlaylistProvider((st.key || '').split(':')[0]) === 'mineradio'
      && !(st.playlist && st.playlist.virtual)
      ? '<button type="button" class="pl-detail-remove" data-pl-detail-remove="' + i + playlistDetailText('pl_remove_button_suffix')
      : '';
    var msCheck = msDetailActive && typeof playlistMultiCheckboxHtml === 'function' ? playlistMultiCheckboxHtml(i) : '';
    var msClass = msDetailActive && typeof playlistMultiRowClass === 'function' ? playlistMultiRowClass(i) : '';
    return '<div class="pl-detail-row' + msClass + '" data-pl-detail-row="' + i + '">' +
      msCheck + imgTag +
      '<div style="flex:1;min-width:0"><div class="pl-detail-row-title">' + escHtml(song.name || '') + '</div>' +
      '<button type="button" class="pl-detail-row-artist" data-pl-detail-artist="' + i + '">' + escHtml(song.artist || playlistDetailText('track_unknown_artist')) + '</button></div>' + removeButton +
      '</div>';
  }).join('');
  if (st.error) rows += playlistDetailText('pl_more_failed_html');
  return rows;
}
var PLAYLIST_REORDER_STORE_KEY = 'mineradio-playlist-reorder-v1';
function playlistReorderKey(pl) {
  if (!pl) return '';
  return playlistPanelKey(normalizePlaylistProvider(pl.provider), pl.id);
}
function readPlaylistReorderKeys() {
  try {
    var raw = localStorage.getItem(PLAYLIST_REORDER_STORE_KEY);
    var keys = raw ? JSON.parse(raw) : [];
    return Array.isArray(keys) ? keys.filter(Boolean) : [];
  } catch (e) {
    return [];
  }
}
function savePlaylistReorderKeys() {
  try {
    localStorage.setItem(PLAYLIST_REORDER_STORE_KEY, JSON.stringify(userPlaylists.map(playlistReorderKey).filter(Boolean)));
  } catch (e) { }
}
function applyUserPlaylistOrder() {
  if (!userPlaylists || !userPlaylists.length) return false;
  var keys = readPlaylistReorderKeys();
  if (!keys.length) return false;
  var rank = {};
  keys.forEach(function (key, idx) {
    if (rank[key] == null) rank[key] = idx;
  });
  userPlaylists = userPlaylists.map(function (pl, idx) {
    return { pl: pl, idx: idx, rank: rank[playlistReorderKey(pl)] };
  }).sort(function (a, b) {
    var ar = a.rank;
    var br = b.rank;
    var ah = ar != null;
    var bh = br != null;
    if (ah && bh) return ar - br;
    if (ah) return -1;
    if (bh) return 1;
    return a.idx - b.idx;
  }).map(function (entry) { return entry.pl; });
  return true;
}
function moveUserPlaylistIndex(fromIdx, toIdx, opts) {
  opts = opts || {};
  fromIdx = Math.round(Number(fromIdx));
  toIdx = Math.round(Number(toIdx));
  if (!userPlaylists || !userPlaylists.length) return false;
  if (!isFinite(fromIdx) || !isFinite(toIdx)) return false;
  if (fromIdx < 0 || fromIdx >= userPlaylists.length) return false;
  toIdx = Math.max(0, Math.min(userPlaylists.length - 1, toIdx));
  if (fromIdx === toIdx) return false;
  var item = userPlaylists.splice(fromIdx, 1)[0];
  userPlaylists.splice(toIdx, 0, item);
  playlistCatalogRevision += 1;
  savePlaylistReorderKeys();
  if (opts.renderPanel !== false) renderUserPlaylistsList({ animate: false });
  if (opts.rebuildShelf !== false) safeShelfRebuild('playlist-reorder', true);
  return true;
}
function playlistTracksEndpoint(provider, id, params) {
  provider = normalizePlaylistProvider(provider);
  var query = 'id=' + encodeURIComponent(id);
  if (params) {
    Object.keys(params).forEach(function (key) {
      if (params[key] == null || params[key] === '') return;
      query += '&' + encodeURIComponent(key) + '=' + encodeURIComponent(params[key]);
    });
  }
  if (provider === 'qq') return '/api/qq/playlist/tracks?' + query;
  if (provider === 'kugou') return '/api/kugou/playlist/tracks?' + query;
  if (provider === 'qishui') return '/api/qishui/playlist/tracks?' + query;
  if (provider === 'spotify') return '/api/spotify/playlist/tracks?' + query;
  if (provider === 'applemusic') return '/api/apple-music/playlist/tracks?' + query;
  return '/api/playlist/tracks?' + query;
}
function fetchPlaylistTracksPage(provider, id, params, requestOptions) {
  provider = normalizePlaylistProvider(provider);
  if (provider === 'mineradio') {
    // 虚拟本地歌单的曲目直接从内存里的本地库分页，不走内置歌单的 IPC 与磁盘索引。
    if (isLocalLibraryPlaylist(provider, id)) return localLibraryTracksPage(params || {});
    return builtInPlaylistTracksPage(id, params || {});
  }
  return apiJson(playlistTracksEndpoint(provider, id, params), requestOptions || {});
}
// 分页条：只有一页时整条不渲染，因此它的高度也要参与台账估算（见 playlistPanelDetailShellHeight）。
// The pager is omitted entirely when a single page holds everything, so its height is part of the
// ledger estimate.
function playlistPanelDetailPagerHtml() {
  var info = playlistPanelDetailPageOf();
  if (info.pages <= 1) return '';
  var prevOff = info.page <= 0;
  var nextOff = info.page >= info.pages - 1;
  return '<div class="pl-detail-pager">' +
    '<button type="button" class="pl-pager-btn"' + (prevOff ? ' disabled' : '') + ' data-pl-page="prev" aria-label="' +
    escHtml(playlistDetailText('pl_page_prev')) + '" title="' + escHtml(playlistDetailText('pl_page_prev')) + '">‹</button>' +
    '<span class="pl-pager-indicator">' + (info.page + 1) + ' / ' + info.pages + '</span>' +
    '<button type="button" class="pl-pager-btn"' + (nextOff ? ' disabled' : '') + ' data-pl-page="next" aria-label="' +
    escHtml(playlistDetailText('pl_page_next')) + '" title="' + escHtml(playlistDetailText('pl_page_next')) + '">›</button>' +
    '</div>';
}
function playlistPanelDetailHtml(pl, provider, detailWindow) {
  provider = normalizePlaylistProvider(provider);
  var key = playlistPanelKey(provider, pl && pl.id);
  if (playlistPanelDetailState.key !== key) return '';
  var rows = playlistPanelDetailRowsHtml(detailWindow);
  var canUncollect = !!(pl && pl.subscribed && !pl.virtual && (provider === 'netease' || provider === 'qishui' || provider === 'spotify'));
  var collectionButton = canUncollect
    ? playlistDetailText('pl_uncollect_button')
    : '';
  // 虚拟本地歌单不能改名也不能删除——它就是本地库本身，所以不给这两个按钮。
  // The virtual local playlist cannot be renamed or deleted; it is the library itself.
  var builtInActions = provider === 'mineradio' && !(pl && pl.virtual)
    ? playlistDetailText('pl_rename_delete_buttons')
    : '';
  var multiButton = '<button type="button" class="pl-detail-multi' + (typeof playlistMultiActiveFor === 'function' && playlistMultiActiveFor('detail', key) ? ' active' : '') + '" data-pl-detail-multi="' + escHtml(key) + '">' + escHtml(playlistDetailText('ms_select', '多选')) + '</button>';
  // 「导出」对所有歌单都给（内置和平台都能导成文件分享）；只有虚拟的本地曲库不给 ——
  // 它的曲目 id 绑的是本机文件，导出去在别人机器上是一排点不响的灰条。
  // Export is offered for every playlist, built-in or platform; only the virtual local library is
  // excluded, since its ids point at files on this machine.
  var exportButton = !(pl && pl.virtual)
    ? '<button class="fx-mini-btn ghost pl-detail-aux-btn" type="button" data-pl-detail-export="' + escHtml(key) + '">' + escHtml(playlistDetailText('pl_export_file', '导出歌单')) + '</button>'
    : '';
  // 摘要头（封面 / 歌单名 / 曲目数 / 已载入计数）整块去掉：这些在未展开的卡片上已经有了，
  // 展开后再重复一遍等于同一个信息说两次，还把「播放歌单」按钮挤到下面。
  // 现在详情从卡片下沿直接接按钮行，再跟曲目和分页条。
  // The summary block is gone: the collapsed card already carries cover, name and track count, so
  // repeating it pushed the actions down for nothing. The detail now starts with the action row.
  return '<div class="pl-inline-detail" data-pl-detail="' + escHtml(key) + '">' +
    '<div class="pl-detail-actions"><button class="pl-detail-play" type="button" data-pl-detail-play="' + escHtml(key) + playlistDetailText('pl_play_button_suffix') + collectionButton + builtInActions + exportButton + multiButton + '</div>' +
    '<div class="pl-detail-list" data-pl-detail-scroll="' + escHtml(key) + '">' + rows + '</div>' +
    playlistPanelDetailPagerHtml() +
    '</div>';
}
function renderPlaylistPanelDetailState() {
  renderUserPlaylistsList();
}
function scrollPlaylistPanelDetailIntoView(key) {
  var panel = document.getElementById('playlist-panel');
  var scroller = playlistPanelScrollEl();
  if (!panel || !scroller || !key) return;
  requestAnimationFrame(function () {
    var detail = null;
    Array.prototype.some.call(scroller.querySelectorAll('[data-pl-detail]'), function (node) {
      if (node.getAttribute('data-pl-detail') === key) {
        detail = node;
        return true;
      }
      return false;
    });
    if (!detail) return;
    var anchor = detail.previousElementSibling || detail;
    // 工具条已经移到滚动区外面，展开的卡片停在滚动区顶部往下 12px，不会被盖住。
    var anchorTop = anchor.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
    var top = Math.max(0, anchorTop - 12);
    try { scroller.scrollTo({ top: top, behavior: 'smooth' }); }
    catch (e) { scroller.scrollTop = top; }
  });
}
function cancelPlaylistPanelDetailRequest() {
  if (playlistPanelDetailState.warmTimer) clearTimeout(playlistPanelDetailState.warmTimer);
  playlistPanelDetailState.warmTimer = 0;
  if (playlistPanelDetailState.controller) {
    try { playlistPanelDetailState.controller.abort(); } catch (e) { }
  }
  playlistPanelDetailState.controller = null;
}
function appendPlaylistPanelDetailTracks(target, incoming) {
  var seen = Object.create(null);
  (target || []).forEach(function (song, index) { seen[queuePanelItemKey(song, 'old:' + index)] = true; });
  var added = 0;
  (incoming || []).forEach(function (song, index) {
    var key = queuePanelItemKey(song, 'new:' + index);
    if (!song || seen[key]) return;
    seen[key] = true;
    target.push(song);
    added += 1;
  });
  return added;
}
function renderPlaylistPanelDetailRows() {
  if (!playlistPanelDetailState.key) return;
  renderUserPlaylistsList({ animate: false, preserveScroll: true });
}
function bindPlaylistPanelDetailScroller() {
  // 歌单详情与左栏共用 #playlist-panel 的单一滚动轴；行窗口由外层滚动位置驱动。
}
// 卡片上的「N 首」来自歌单目录那一页，而曲目页会带回这首歌单真正的总数。两边不一致时
// 用后者纠正目录里的那一行：userPlaylists 引用的是同一个对象，紧接着的重绘就会显示正确值，
// 架子和首页下次渲染也跟着对。
// The card's track count comes from the catalog page; the track page reports the real total.
// When they disagree, correct the catalog row — userPlaylists holds the same object, so the very
// next render shows it, and the shelf/home tiles pick it up on their next pass.
function syncPlaylistCatalogTrackCount(provider, pid, total) {
  total = Number(total) || 0;
  if (!(total > 0)) return false;
  var list = typeof playlistCatalogProviderArray === 'function' ? playlistCatalogProviderArray(provider) : null;
  if (!Array.isArray(list) || !list.length) return false;
  var changed = false;
  list.forEach(function (pl) {
    if (!pl || String(pl.id || '') !== String(pid)) return;
    if (Number(pl.trackCount) === total) return;
    pl.trackCount = total;
    changed = true;
  });
  return changed;
}
async function loadMorePlaylistPanelDetailTracks(reason) {
  var st = playlistPanelDetailState;
  if (!st.key || st.loadingMore || (reason !== 'initial' && !st.hasMore)) return false;
  var parts = st.key.split(':');
  var provider = normalizePlaylistProvider(parts[0]);
  var pid = parts.slice(1).join(':');
  var offset = reason === 'initial' ? 0 : Math.max(0, Number(st.nextOffset) || st.tracks.length);
  var token = st.token;
  var controller = window.AbortController ? new AbortController() : null;
  var timer = controller ? setTimeout(function () { controller.abort(); }, 12000) : 0;
  st.controller = controller;
  st.loadingMore = reason !== 'initial';
  if (st.loadingMore) renderPlaylistPanelDetailRows();
  try {
    var r = await fetchPlaylistTracksPage(provider, pid, { limit: PLAYLIST_DETAIL_BATCH_SIZE, offset: offset }, controller ? { signal: controller.signal } : { timeoutMs: 12000 });
    if (playlistPanelDetailState.token !== token || playlistPanelDetailState.key !== st.key) return false;
    var rawTracks = r && r.tracks || [];
    if (r && r.error && !rawTracks.length) throw new Error(r.message || r.error);
    var mapped = rawTracks.map(cloneSong);
    var added = appendPlaylistPanelDetailTracks(st.tracks, mapped);
    var responseTotal = Number(r && (r.total || (r.playlist && r.playlist.trackCount))) || 0;
    st.total = Math.max(st.total || 0, responseTotal, st.tracks.length);
    st.nextOffset = Math.max(offset + rawTracks.length, Number(r && r.nextOffset) || 0);
    st.hasMore = !!(r && r.hasMore);
    if (!rawTracks.length || (!added && st.nextOffset <= offset)) st.hasMore = false;
    st.loading = false;
    st.loadingMore = false;
    st.error = (r && r.error) || '';
    st.message = (r && (r.message || r.warning)) || '';
    if (r && r.playlist) st.playlist = Object.assign({}, st.playlist || {}, r.playlist);
    if (syncPlaylistCatalogTrackCount(provider, pid, responseTotal) && typeof scheduleShelfRebuild === 'function') {
      scheduleShelfRebuild('playlist-track-count', true);
    }
    if (reason === 'initial') {
      renderPlaylistPanelDetailState();
      scrollPlaylistPanelDetailIntoView(st.key);
      if (st.hasMore) {
        st.warmTimer = setTimeout(function () {
          st.warmTimer = 0;
          if (playlistPanelDetailState.token === token && playlistPanelDetailState.key === st.key) loadMorePlaylistPanelDetailTracks('warm');
        }, 320);
      }
    } else {
      renderPlaylistPanelDetailRows();
    }
    return added > 0;
  } catch (e) {
    if (playlistPanelDetailState.token !== token || (e && e.name === 'AbortError')) return false;
    console.warn('[PlaylistPanelDetailPage]', pid, reason, e);
    st.loading = false;
    st.loadingMore = false;
    st.hasMore = false;
    st.error = 'PLAYLIST_DETAIL_PAGE_FAILED';
    st.message = st.tracks.length ? playlistDetailText('pl_more_load_failed') : playlistDetailText('pl_detail_load_failed');
    if (reason === 'initial') renderPlaylistPanelDetailState();
    else renderPlaylistPanelDetailRows();
    return false;
  } finally {
    if (timer) clearTimeout(timer);
    if (playlistPanelDetailState.token === token && playlistPanelDetailState.controller === controller) playlistPanelDetailState.controller = null;
  }
}
async function openPlaylistPanelDetail(provider, pid, title) {
  if (!pid) return;
  // 切到另一个歌单（或收起当前详情）时，之前那一批勾选已经不属于眼前的列表了。
  // Opening another playlist (or collapsing this one) leaves the old selection attached to a list
  // that is no longer on screen.
  if (typeof playlistMultiExit === 'function') playlistMultiExit();
  provider = normalizePlaylistProvider(provider);
  var key = playlistPanelKey(provider, pid);
  var pl = userPlaylists.find(function (item) { return playlistPanelKey(normalizePlaylistProvider(item.provider), item.id) === key; }) || { id: pid, provider: provider, name: title || playlistDetailText('pl_detail') };
  if (playlistPanelDetailState.key === key) {
    cancelPlaylistPanelDetailRequest();
    playlistPanelDetailState.key = '';
    playlistPanelDetailState.tracks = [];
    playlistPanelDetailState.playlist = null;
    playlistPanelDetailState.renderLimit = PLAYLIST_DETAIL_INITIAL_RENDER;
    playlistPanelDetailState.error = '';
    playlistPanelDetailState.message = '';
    renderPlaylistPanelDetailState();
    return;
  }
  cancelPlaylistPanelDetailRequest();
  var token = ++playlistPanelDetailState.token;
  playlistPanelDetailState = { key: key, loading: true, loadingMore: false, playlist: pl, tracks: [], token: token, total: Number(pl.trackCount) || 0, nextOffset: 0, hasMore: true, page: 0, scrollTop: 0, controller: null, warmTimer: 0, renderLimit: PLAYLIST_DETAIL_INITIAL_RENDER, error: '', message: '' };
  renderPlaylistPanelDetailState();
  scrollPlaylistPanelDetailIntoView(key);
  await loadMorePlaylistPanelDetailTracks('initial');
}
// 翻页：页内数据没拉回来时先把这一页补够再重绘，避免翻过去看到一行占位。
// Flipping to a page whose rows are still missing fetches them first, so the page never shows a
// placeholder that the user would read as "the playlist ends here".
async function gotoPlaylistPanelDetailPage(delta) {
  var st = playlistPanelDetailState;
  if (!st || !st.key) return false;
  var info = playlistPanelDetailPageOf(st);
  var next = Math.min(Math.max(0, info.page + (Number(delta) || 0)), info.pages - 1);
  if (next === info.page) return false;
  st.page = next;
  renderPlaylistPanelDetailRows();
  var need = Math.min(info.total, (next + 1) * PLAYLIST_DETAIL_PAGE_SIZE);
  var guard = 0;
  while (st.key && st.tracks.length < need && st.hasMore && !st.loadingMore && guard < 40) {
    guard += 1;
    var before = st.tracks.length;
    var grown = await loadMorePlaylistPanelDetailTracks('page');
    if (!grown || st.tracks.length <= before) break;
  }
  if (st.key) renderPlaylistPanelDetailRows();
  return true;
}
function playPlaylistPanelDetail() {
  var st = playlistPanelDetailState;
  if (!st || !st.key) return;
  var parts = st.key.split(':');
  var provider = normalizePlaylistProvider(parts[0]);
  var pid = parts.slice(1).join(':');
  var title = st.playlist && st.playlist.name || '';
  // 虚拟本地歌单的曲目只在内存里，没有可查的内置歌单记录：把已加载的当种子传进去，
  // 否则整单播放会去问内置歌单 IPC 并失败。后续分页仍由本地库那一路继续补。
  // The virtual local playlist has no stored record: seed the queue with what is loaded, or the
  // whole-playlist path would ask the built-in playlist IPC and come back empty.
  if (isLocalLibraryPlaylist(provider, pid)) {
    loadPlaylistIntoQueueById(playlistPanelProviderId(provider, pid), true, title, {
      seedTracks: st.tracks,
      total: st.total,
      nextOffset: st.nextOffset,
      hasMore: st.hasMore,
      playlist: st.playlist,
      preserveHomeState: true
    });
    return;
  }
  loadPlaylistIntoQueueById(playlistPanelProviderId(provider, pid), true, title);
}
async function togglePlaylistPanelCollection(collected) {
  var state = playlistPanelDetailState;
  if (!state || !state.key || !state.playlist) return;
  var parts = state.key.split(':');
  var provider = normalizePlaylistProvider(parts[0]);
  var id = parts.slice(1).join(':');
  var endpoint = provider === 'netease'
    ? '/api/playlist/subscribe'
    : (provider === 'qishui'
      ? '/api/qishui/playlist/collect'
      : (provider === 'spotify' ? '/api/spotify/playlist/collect' : ''));
  if (!endpoint) {
    showToast(playlistProviderName(provider) + playlistDetailText('pl_collect_unsupported'));
    return;
  }
  try {
    var result = await apiJson(endpoint, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        id: id,
        playlistId: id,
        subscribed: !!collected,
        collected: !!collected,
        spotifyUri: state.playlist.spotifyUri || '',
      })
    });
    if (!result || result.error || result.success === false) throw new Error(result && (result.message || result.error) || 'PLAYLIST_COLLECTION_FAILED');
    showToast(collected ? playlistDetailText('pl_collected') : playlistDetailText('pl_uncollected'));
    cancelPlaylistPanelDetailRequest();
    playlistPanelDetailState.key = '';
    playlistPanelDetailState.tracks = [];
    playlistPanelDetailState.playlist = null;
    await refreshUserPlaylists(true);
    renderPlaylistPanelDetailState();
  } catch (err) {
    showToast(/SCOPE|PERMISSION/i.test(String(err && err.message || ''))
      ? playlistDetailText('pl_reauthorize_collect')
      : playlistDetailText('pl_collect_failed'));
  }
}
function playPlaylistPanelDetailTrack(index) {
  var tracks = playlistPanelDetailState.tracks || [];
  if (!tracks[index]) return;
  var parts = playlistPanelDetailState.key.split(':');
  var provider = normalizePlaylistProvider(parts[0]);
  var pid = parts.slice(1).join(':');
  loadPlaylistIntoQueueById(playlistPanelProviderId(provider, pid), true, playlistPanelDetailState.playlist && playlistPanelDetailState.playlist.name || '', {
    seedTracks: tracks,
    startIndex: index,
    total: playlistPanelDetailState.total,
    nextOffset: playlistPanelDetailState.nextOffset,
    hasMore: playlistPanelDetailState.hasMore,
    preserveHomeState: true
  });
}
function openPlaylistPanelDetailArtist(index) {
  var song = playlistPanelDetailState.tracks && playlistPanelDetailState.tracks[index];
  if (song) openArtistDetailForSong(song);
}
function resetPlaylistPanelRenderLimit() {
  playlistPanelRenderLimit = PLAYLIST_PANEL_BATCH_SIZE;
}
// 平台切换器（2026-10-26）：不同平台的歌单不再纵向堆叠成多组，而是由顶部一行胶囊切换，
// 一次只渲染选中的那个平台。原先的「分组折叠」随之删除——切到某个平台只剩一组，折叠等于清空。
// 选中项持久化，重开面板保持上次看的平台。
// Providers are no longer stacked as vertical groups: a pill row at the top switches between them
// and only the selected provider is rendered. The old per-group collapse is gone with it.
var PLAYLIST_ACTIVE_PROVIDER_KEY = 'mineradio-playlist-active-provider-v1';
var playlistPanelActiveProvider = (function () {
  try {
    return (window.localStorage && window.localStorage.getItem(PLAYLIST_ACTIVE_PROVIDER_KEY)) || '';
  } catch (e) {
    return '';
  }
})();
// 平台展示顺序固定，不随登录状态变化，避免同一平台的位置跳来跳去。
// The order is fixed so a provider never jumps around as accounts log in and out.
var PLAYLIST_PROVIDER_ORDER = ['mineradio', 'netease', 'qq', 'kugou', 'qishui', 'spotify', 'applemusic'];
function playlistPanelProviderBuckets() {
  var groups = {};
  PLAYLIST_PROVIDER_ORDER.forEach(function (key) { groups[key] = []; });
  var rows = Array.isArray(userPlaylists) ? userPlaylists : [];
  rows.forEach(function (pl, sourceIndex) {
    var key = normalizePlaylistProvider(pl && pl.provider);
    if (!groups[key]) groups[key] = [];
    groups[key].push({ pl: pl, sourceIndex: sourceIndex });
  });
  PLAYLIST_PROVIDER_ORDER.forEach(function (key) {
    groups[key].sort(function (a, b) {
      var priority = playlistCardPriority(a.pl) - playlistCardPriority(b.pl);
      return priority || (a.sourceIndex - b.sourceIndex);
    });
  });
  return groups;
}
// 只列出当前真有歌单的平台：空平台不占位置，也不给一个点了没反应的按钮。
// Only providers that actually hold playlists get a pill; an empty tab would just be a dead click.
function playlistPanelAvailableProviders(buckets) {
  buckets = buckets || playlistPanelProviderBuckets();
  return PLAYLIST_PROVIDER_ORDER.filter(function (key) {
    return (buckets[key] || []).length > 0;
  });
}
// 选中项一旦失效（退出登录、该平台歌单被清空）就落回第一个有内容的平台，
// 否则列表会整片空白。
// A stale selection falls back to the first non-empty provider, so the list is never blank.
function resolvePlaylistPanelActiveProvider(buckets, available) {
  buckets = buckets || playlistPanelProviderBuckets();
  available = available || playlistPanelAvailableProviders(buckets);
  if (!available.length) return '';
  if (available.indexOf(playlistPanelActiveProvider) >= 0) return playlistPanelActiveProvider;
  // 落回第一个非空平台时把结果写回内存态（不落盘）：否则全局值一直是空串，
  // 切换器高亮的其实是推算值，而点那个平台会被 setPlaylistPanelActiveProvider 当成
  // 「换了一个平台」再整表重绘一次。
  // Falling back also writes the result back in memory (not to storage): otherwise the global
  // stays empty while the switcher highlights a computed value, and clicking that very pill would
  // be treated as a switch and rebuild the whole ledger for nothing.
  playlistPanelActiveProvider = available[0];
  return playlistPanelActiveProvider;
}
function setPlaylistPanelActiveProvider(key) {
  if (!key || key === playlistPanelActiveProvider) return;
  playlistPanelActiveProvider = key;
  try {
    if (window.localStorage) window.localStorage.setItem(PLAYLIST_ACTIVE_PROVIDER_KEY, key);
  } catch (e) { }
  // 换平台等于换掉整份条目台账，必须让缓存失效后重排。
  playlistPanelVirtualCache.revision = -1;
  schedulePlaylistPanelVirtualRender();
}
var playlistPanelVirtualCache = { revision: -1, detailKey: '', detailSig: '', entries: [], offsets: [0], totalHeight: 0, raf: 0 };
// detailSig -> 实测高度。样式或语言变化都会让估算值漂移，实测值优先，
// 这样 offsets 不必依赖常量永远准确。
var playlistPanelDetailMeasure = {};
function playlistPanelMeasuredDetailHeight(sig) {
  var measured = Number(playlistPanelDetailMeasure[sig]);
  return measured > 0 ? Math.round(measured) : 0;
}
function syncPlaylistPanelMeasuredDetailHeight(sig) {
  if (!sig) return false;
  var node = document.querySelector('#pl-list .pl-inline-detail[data-pl-detail]');
  if (!node) return false;
  var measured = Math.round(node.getBoundingClientRect().height);
  if (!(measured > 0)) return false;
  if (Math.abs(measured - playlistPanelMeasuredDetailHeight(sig)) <= 4) return false;
  playlistPanelDetailMeasure[sig] = measured;
  // 让虚拟表在下一次构建时读到新高度（sig 不等就会重建）
  playlistPanelVirtualCache.detailSig = '';
  return true;
}
// 详情高度 = 按钮行（外壳）+ 当前页行数 × 行距 + 提示块 + 分页条。
// 分页之后高度变成可精确预估的量（一页最多 6 行），不再依赖「一屏多少行」这种视口推算；
// 实测值仍然优先，用于兜住最后一页行数不足时的收缩。
// The height is now computable: chrome + one page of rows + notice + pager.
function playlistPanelDetailShellHeight() {
  var st = playlistPanelDetailState || {};
  var info = playlistPanelDetailPageOf(st);
  var loaded = (st.tracks && st.tracks.length) || 0;
  var rows = st.loading && !loaded ? 1 : Math.min(PLAYLIST_DETAIL_PAGE_SIZE, Math.max(0, loaded - info.page * PLAYLIST_DETAIL_PAGE_SIZE));
  var noticeHeight = st.loading && !loaded ? 0 : (loaded ? 0 : 74);
  var pagerHeight = info.pages > 1 ? PLAYLIST_DETAIL_OUTER_FOOTER_HEIGHT : 0;
  return PLAYLIST_DETAIL_OUTER_CHROME_HEIGHT + rows * PLAYLIST_DETAIL_ROW_STEP + noticeHeight + pagerHeight;
}
// 本地曲库在「我的歌单」里以一个虚拟歌单出现（#462）：不落存储、不占内置歌单名额与曲目上限，
// 内容永远等于本地库本身——导入、删除、重新扫描都不需要再同步一份。原来的「本地库」入口保持不变。
// The local library shows up as one virtual playlist: nothing is persisted, so it can never drift
// from the library itself and no sync pass is needed after import or delete.
var LOCAL_LIBRARY_PLAYLIST_ID = '__local-library__';
function isLocalLibraryPlaylist(provider, id) {
  return normalizePlaylistProvider(provider) === 'mineradio' && String(id || '') === LOCAL_LIBRARY_PLAYLIST_ID;
}
function localLibraryPlaylistEntry() {
  var tracks = (typeof persistentLocalLibraryTracks !== 'undefined' && Array.isArray(persistentLocalLibraryTracks)) ? persistentLocalLibraryTracks : [];
  if (!tracks.length) return null;
  var first = tracks[0] || {};
  return {
    provider: 'mineradio',
    source: 'mineradio',
    id: LOCAL_LIBRARY_PLAYLIST_ID,
    name: playlistDetailText('discover_local_music', '本地音乐'),
    cover: first.cover || first.picUrl || '',
    trackCount: tracks.length,
    creator: 'Mineradio',
    builtin: true,
    virtual: true,
    shelfPane: 'mine',
    subscribed: false
  };
}
function localLibraryTracksPage(params) {
  var all = (typeof persistentLocalLibraryTracks !== 'undefined' && Array.isArray(persistentLocalLibraryTracks)) ? persistentLocalLibraryTracks : [];
  var offset = Math.max(0, Number(params && params.offset) || 0);
  var limit = Math.max(1, Number(params && params.limit) || all.length || 1);
  var slice = all.slice(offset, offset + limit).map(cloneSong);
  return {
    ok: true,
    playlist: localLibraryPlaylistEntry() || {},
    tracks: slice,
    total: all.length,
    nextOffset: offset + slice.length,
    hasMore: offset + slice.length < all.length
  };
}
// 任何重建 userPlaylists 的地方都要过这一道：登录/退出/强制刷新都会用 builtInPlaylists 重置整个
// 数组，直接赋值会把虚拟本地歌单冲掉，于是「本地音乐」时隐时现。统一走这里就不会漏。
// Every place that rebuilds userPlaylists goes through this: login/logout/force-refresh reset the
// array from builtInPlaylists, and a plain assignment silently drops the virtual local playlist.
function withLocalLibraryPlaylist(list) {
  var rows = Array.isArray(list) ? list : [];
  var out = rows.filter(function (pl) {
    return !(pl && String(pl.id || '') === LOCAL_LIBRARY_PLAYLIST_ID);
  });
  var localEntry = localLibraryPlaylistEntry();
  if (localEntry) out.unshift(localEntry);
  return out;
}
function playlistPanelBuildVirtualEntries() {
  var detailSig = [
    playlistPanelDetailState.key || '',
    playlistPanelDetailState.loading ? 1 : 0,
    playlistPanelDetailState.loadingMore ? 1 : 0,
    playlistPanelDetailState.tracks && playlistPanelDetailState.tracks.length || 0,
    playlistPanelDetailState.total || 0,
    playlistPanelDetailState.hasMore ? 1 : 0,
    playlistPanelDetailState.error || '',
    playlistPanelDetailState.page || 0
  ].join('|');
  if (playlistPanelVirtualCache.revision === playlistCatalogRevision &&
      playlistPanelVirtualCache.detailKey === playlistPanelDetailState.key &&
      playlistPanelVirtualCache.detailSig === detailSig &&
      playlistPanelVirtualCache.searchQuery === playlistSearchQuery) return playlistPanelVirtualCache;
  var buckets = playlistPanelProviderBuckets();
  var available = playlistPanelAvailableProviders(buckets);
  var activeProvider = resolvePlaylistPanelActiveProvider(buckets, available);
  var items = buckets[activeProvider] || [];
  // 搜索只过滤卡片名单，不动平台桶与切换器：一条都没匹配上时，用户还得能换平台去看。
  // 匹配的是歌单名（卡片上写的那一行），不逐张去拉歌单曲目。
  if (playlistSearchQuery) {
    items = items.filter(function (entry) {
      return panelSearchHit(entry && entry.pl && entry.pl.name, playlistSearchQuery);
    });
  }
  // 平台切换器已经表明当前看的是哪个平台，列表里不再需要分组标题，条目台账从
  // 「标题 + 卡片」简化为只有卡片（详情仍插在它自己那张卡片后面）。
  // The switcher already names the provider, so no group header enters the ledger anymore.
  var entries = [];
  items.forEach(function (entry) {
    entries.push({ type: 'card', pl: entry.pl, sourceIndex: entry.sourceIndex, height: 69 });
    var cardKey = playlistPanelKey(normalizePlaylistProvider(entry.pl.provider), entry.pl.id);
    if (playlistPanelDetailState.key === cardKey) {
      entries.push({ type: 'detail', pl: entry.pl, provider: normalizePlaylistProvider(entry.pl.provider), height: playlistPanelMeasuredDetailHeight(detailSig) || playlistPanelDetailShellHeight() });
    }
  });
  var offsets = [0];
  entries.forEach(function (entry) { offsets.push(offsets[offsets.length - 1] + entry.height); });
  playlistPanelVirtualCache = {
    revision: playlistCatalogRevision,
    detailKey: playlistPanelDetailState.key,
    detailSig: detailSig,
    searchQuery: playlistSearchQuery,
    entries: entries,
    offsets: offsets,
    totalHeight: offsets[offsets.length - 1] || 0,
    activeProvider: activeProvider,
    availableProviders: available,
    raf: playlistPanelVirtualCache.raf || 0
  };
  return playlistPanelVirtualCache;
}
function playlistPanelOffsetIndex(offsets, value) {
  var lo = 0, hi = Math.max(0, offsets.length - 1);
  while (lo < hi) {
    var mid = Math.floor((lo + hi + 1) / 2);
    if (offsets[mid] <= value) lo = mid;
    else hi = mid - 1;
  }
  return Math.max(0, Math.min(offsets.length - 2, lo));
}
// 详情条目（展开的歌单）在台账里是一条独立记录，高度好几百像素，但它和上一张卡片是
// 一个整体。虚拟窗口的 start/end 是按卡片高度切出来的，正好落在详情上时就会把它切成
// 「高度算进去了、节点没渲染」——面板上凭空多出一整块空白，位置就在展开的卡片下面。
// 这里把两个边界往外扩，直到不再切开任何详情。
// A detail entry is a standalone ledger record a few hundred pixels tall that visually belongs to
// the card above it. The window is sliced by card height, so it can land exactly on a detail and
// leave "reserved but never rendered" space — a blank hole right under the expanded card. Both
// edges grow outward until no detail is split.
function playlistPanelExpandWindowForDetail(entries, start, end) {
  var list = Array.isArray(entries) ? entries : [];
  start = Number(start) || 0;
  end = Number(end) || 0;
  while (end < list.length && list[end] && list[end].type === 'detail') end++;
  while (start > 0 && list[start] && list[start].type === 'detail') start--;
  return { start: start, end: end };
}
function playlistCatalogFooterHtml() {
  var state = playlistCatalogSyncState || {};
  var providerStates = state.providers || {};
  var totals = Object.keys(providerStates).reduce(function (acc, key) {
    var item = providerStates[key] || {};
    acc.loaded += Number(item.loaded) || 0;
    acc.total += Math.max(Number(item.total) || 0, Number(item.loaded) || 0);
    if (item.hasMore || item.loading) acc.pending = true;
    return acc;
  }, { loaded: 0, total: 0, pending: !!state.loading });
  if (totals.pending) {
    return '<div class="playlist-catalog-status"><span class="queue-hydration-spinner spinning"></span><span>'
      + escHtml(playlistDetailText('pl_loading_bg') + totals.loaded + (totals.total ? '/' + totals.total : ''))
      + '</span></div>';
  }
  // 错误行只由**当前**失败状态决定：没有平台失败就整行消失。
  // 老版本把失败写进常驻字段，于是后台某一页超时之后，即使全部歌单都加载完了，
  // 「部分歌单载入失败」也会一直挂在列表底部。
  // The error row reflects only the CURRENT failure set: no failed provider, no row. The old
  // version latched the failure, so one timed-out background page left the warning pinned
  // under a fully loaded list.
  var failed = state.failedProviders || [];
  if (!failed.length) return '';
  var missing = typeof playlistCatalogDataMissing === 'function' && playlistCatalogDataMissing();
  // 首屏就一条没取到的平台只提示一次（noticeUntil 过期后自己收起来）。
  // A platform that lost nothing gets a single timed notice instead of a permanent warning.
  if (!missing && Number(state.noticeUntil || 0) <= Date.now()) return '';
  var authExpiredProvider = (state.authExpiredProviders || [])[0] || '';
  // 只有**全部**失败都是登录过期时才说「登录已过期」并给「重新登录」：
  // 混着普通失败时重试才是唯一能推进的动作。
  // Only when every failure is an expired session does the row say so and offer "sign in again";
  // with a mixed set, retrying is the only action that can make progress.
  var authExpiredOnly = failed.length > 0 && (state.authExpiredProviders || []).length === failed.length;
  var singleName = failed.length === 1 ? playlistProviderName(failed[0]) : '';
  var label;
  if (authExpiredOnly) {
    label = singleName + playlistDetailText('pl_provider_auth_expired');
  } else if (!missing) {
    label = singleName + playlistDetailText('pl_provider_not_loaded');
  } else if (!userPlaylists.length) {
    label = playlistDetailText('pl_provider_load_failed');
  } else if (singleName) {
    label = singleName + playlistDetailText('pl_provider_load_failed');
  } else {
    label = playlistDetailText('pl_partial_failed_prefix') + userPlaylists.length + playlistDetailText('pl_count_unit');
  }
  var action = authExpiredOnly && authExpiredProvider
    ? '<button type="button" class="pl-catalog-action" data-pl-catalog-relogin="' + escHtml(authExpiredProvider) + '">'
      + escHtml(playlistDetailText('pl_relogin')) + '</button>'
    : '<button type="button" class="pl-catalog-action" data-pl-catalog-retry="1">'
      + escHtml(playlistDetailText('pl_retry')) + '</button>';
  return '<div class="playlist-catalog-status is-error" role="status">'
    + '<span class="pl-catalog-warn" aria-hidden="true">!</span>'
    + '<span class="pl-catalog-label">' + escHtml(label) + '</span>' + action + '</div>';
}
function schedulePlaylistPanelVirtualRender() {
  if (!takePanelVirtualFrame(playlistPanelVirtualCache)) return;
  playlistPanelVirtualCache.raf = requestAnimationFrame(function () {
    playlistPanelVirtualCache.raf = 0;
    if (queueViewTab !== 'playlists') return;
    renderUserPlaylistsList({ animate: false, preserveScroll: true });
  });
}
function bindPlaylistPanelLazyRender() {
  var scroller = playlistPanelScrollEl();
  bindMiniQueueLazyRender();
  if (!scroller || playlistPanelLazyBound) return;
  playlistPanelLazyBound = true;
  scroller.addEventListener('scroll', function () {
    if (queueViewTab === 'queue') {
      scheduleQueuePanelVirtualRender();
      maybeRequestPlaylistQueuePageFromScroller(scroller);
    }
    if (queueViewTab === 'playlists') {
      schedulePlaylistPanelVirtualRender();
    }
  }, { passive: true });
}
// 平台切换器只在真有两个以上平台有歌单时才出现：只有一个平台时它点了也不会有任何变化，
// 纯粹占掉面板本就紧张的高度。
// The switcher only shows with two or more non-empty providers; a single pill would do nothing but
// eat height the panel barely has.
// 切换器在 sticky 区里，不在 #pl-list 内部，所以 #pl-list 的事件委托收不到它，得单独绑一次。
// 每次重绘只换 innerHTML，宿主节点不变，绑定一次就够。
// The switcher lives in the sticky block, outside #pl-list, so the list delegation never sees it.
// Only the innerHTML is rebuilt, so one binding on the host is enough.
function bindPlaylistProviderTabs() {
  var host = document.getElementById('pl-provider-tabs');
  if (!host || host.getAttribute('data-pl-bound') === '1') return;
  host.setAttribute('data-pl-bound', '1');
  host.addEventListener('click', function (e) {
    var btn = e.target && e.target.closest ? e.target.closest('[data-pl-provider]') : null;
    if (!btn) return;
    e.preventDefault();
    setPlaylistPanelActiveProvider(btn.getAttribute('data-pl-provider'));
  });
}
function renderPlaylistProviderTabs(cache) {
  var host = document.getElementById('pl-provider-tabs');
  if (!host) return;
  bindPlaylistProviderTabs();
  var onPlaylists = typeof queueViewTab === 'undefined' || queueViewTab === 'playlists';
  // 切换器现在住在 #pl-pane 里，页签离开「我的歌单」时整个 pane 就是 display:none，
  // 不需要再清空内容 —— 清了反而会在 `switchPlaylistTab(..., {refresh:false})` 时留下空壳。
  // The switcher now lives inside #pl-pane, which the tab switch hides outright; clearing its
  // markup here would leave an empty shell for callers that pass {refresh:false}.
  if (!onPlaylists) return;
  if (!cache) cache = playlistPanelBuildVirtualEntries();
  var available = cache.availableProviders || [];
  if (available.length < 2) {
    host.innerHTML = '';
    host.style.display = 'none';
    return;
  }
  var active = (cache && cache.activeProvider) || '';
  host.style.display = '';
  host.innerHTML = available.map(function (key) {
    var full = playlistProviderName(key);
    var isActive = key === active;
    return '<button type="button" class="pl-provider-tab' + (isActive ? ' active' : '') + '"'
      + ' data-pl-provider="' + escHtml(key) + '"'
      + ' aria-pressed="' + (isActive ? 'true' : 'false') + '"'
      + ' title="' + escHtml(full) + '" aria-label="' + escHtml(full) + '">'
      + escHtml(playlistProviderLabel(key)) + '</button>';
  }).join('');
}
function renderUserPlaylistsList(opts) {
  opts = opts || {};
  var $pl = document.getElementById('pl-list');
  var seq = ++playlistRenderSeq;
  // 歌单页签的小结（共 N 个歌单）跟着真实列表一起刷新：空列表/搜索无结果等提前返回也覆盖。
  if (typeof refreshQueueSummaryBar === 'function') refreshQueueSummaryBar();
  if (!userPlaylists.length) {
    renderPlaylistProviderTabs(null);
    // 一条歌单都没有时，状态行可能正是「为什么没有」的答案（全部平台失败 / 登录过期），
    // 所以这种情况下让它顶替「未找到歌单」，别把失败伪装成空列表。
    // With zero playlists the status row IS the explanation (every provider failed, or a
    // session expired), so it replaces "未找到歌单" instead of hiding the failure.
    var emptyFooter = playlistCatalogFooterHtml();
    $pl.innerHTML = (playlistCatalogSyncState && playlistCatalogSyncState.loading)
      ? miniQueueSkeleton() + emptyFooter
      : (emptyFooter || playlistDetailText('pl_not_found_html'));
    return;
  }
  var scroller = playlistPanelScrollEl();
  var keepTop = scroller ? scroller.scrollTop : 0;
  function playlistCardHtml(pl, sourceIndex) {
    var provider = normalizePlaylistProvider(pl.provider);
    var providerLabel = playlistProviderLabel(provider);
    var thumb = pl.cover ? (provider === 'netease' ? (pl.cover + '?param=88y88') : pl.cover) : '';
    var imgTag = thumb ? '<img src="' + thumb + '" alt="" loading="lazy" decoding="async" data-on-error="this.style.opacity=0.2">' : (provider === 'mineradio' ? '<div class="pl-built-in-placeholder">MR</div>' : '<div style="width:44px;height:44px;border-radius:8px;background:rgba(255,255,255,.06);flex-shrink:0"></div>');
    var key = playlistPanelKey(provider, pl.id);
    var isExpanded = playlistPanelDetailState.key === key;
    var expanded = isExpanded ? ' expanded' : '';
    return '<div class="pl-card' + expanded + '" aria-expanded="' + (isExpanded ? 'true' : 'false') + '" data-playlist-provider="' + provider + '" data-playlist-id="' + escHtml(String(pl.id || '')) + '" data-playlist-title="' + escHtml(pl.name || '') + '" data-playlist-index="' + sourceIndex + '">' +
      imgTag +
      '<div style="flex:1;min-width:0"><div class="pl-name">' + escHtml(pl.name) + '<span class="tag-source ' + provider + '" style="margin-left:6px;vertical-align:1px">' + providerLabel + '</span></div><div class="pl-sub">' + pl.trackCount + playlistDetailText('pl_tracks_prefix') + escHtml(pl.creator || '') + '</div></div>' +
      '</div>';
  }
  var cache = playlistPanelBuildVirtualEntries();
  renderPlaylistProviderTabs(cache);
  if (playlistSearchQuery && !cache.entries.length) {
    // 搜索无结果：切换器留着，用户可以直接换平台再看；不要把「没匹配」说成「未找到歌单」。
    $pl.innerHTML = playlistDetailText('pl_search_no_playlist_html');
    return;
  }
  var listRect = $pl.getBoundingClientRect();
  var scrollerRect = scroller && scroller.getBoundingClientRect ? scroller.getBoundingClientRect() : { top: 0 };
  var visibleTop = scroller ? Math.max(0, scrollerRect.top - listRect.top) : 0;
  var viewport = Math.max(420, Number(scroller && scroller.clientHeight) || 620);
  var start = playlistPanelOffsetIndex(cache.offsets, Math.max(0, visibleTop - PLAYLIST_CARD_VIRTUAL_OVERSCAN_PX));
  var end = Math.min(cache.entries.length, playlistPanelOffsetIndex(cache.offsets, visibleTop + viewport + PLAYLIST_CARD_VIRTUAL_OVERSCAN_PX) + 1);
  // 详情块和它上面那张卡片是一体的：虚拟窗口只要把它切在任意一侧边界上，台账里那
  // 三四百像素就没人渲染，面板上会凭空出现一整块空白——正是「展开歌单后下面空一大截」。
  // 两个边界都往外扩到不切开详情为止。
  // The detail block belongs to the card above it: if the virtual window cuts it at either edge,
  // the few hundred pixels it holds in the ledger get rendered by nobody and read as a blank hole
  // in the panel. Both edges therefore grow until no detail is split from its card.
  var expanded = playlistPanelExpandWindowForDetail(cache.entries, start, end);
  start = expanded.start;
  end = expanded.end;
  // 台账总高还撑不出滚动条时，占位符永远滚不走，只会变成一块死空白：索性整份渲染。
  // When the ledger is too short to produce a scrollbar, a spacer can never be scrolled away — it
  // just sits there as dead space, so everything is rendered instead.
  if (cache.totalHeight <= viewport + PLAYLIST_CARD_VIRTUAL_OVERSCAN_PX) {
    start = 0;
    end = cache.entries.length;
  }
  function playlistPanelWindowHtml(winStart, winEnd) {
    var openGap = cache.offsets[winStart] || 0;
    var restGap = Math.max(0, cache.totalHeight - (cache.offsets[winEnd] || cache.totalHeight));
    var out = '<div class="playlist-virtual-spacer" aria-hidden="true" style="height:' + Math.round(openGap) + 'px"></div>';
    for (var k = winStart; k < winEnd; k++) {
      var item = cache.entries[k];
      if (item.type === 'card') out += playlistCardHtml(item.pl, item.sourceIndex);
      else if (item.type === 'detail') {
        out += playlistPanelDetailHtml(item.pl, item.provider);
      }
    }
    return out + '<div class="playlist-virtual-spacer" aria-hidden="true" style="height:' + Math.round(restGap) + 'px"></div>' + playlistCatalogFooterHtml();
  }
  $pl.innerHTML = playlistPanelWindowHtml(start, end);
  // 赋值之后自检：还有条目被虚拟掉，而面板已经滚不动了 —— 那一截用户永远够不到，
  // 面板里就只剩一块空白（用户报的「歌单下面是空的」）。歌单列表本来就不长，
  // 这种情况直接整份渲染，不再省那几十个节点。
  // Post-render check: entries are still windowed out while the panel can no longer scroll, so
  // that slice can never be reached and reads as a blank block. The list is short enough to render
  // whole in that case instead of saving a few dozen nodes.
  if (end < cache.entries.length && scroller && scroller.scrollHeight <= scroller.clientHeight + 4) {
    start = 0;
    end = cache.entries.length;
    $pl.innerHTML = playlistPanelWindowHtml(start, end);
  }
  if (scroller && opts.preserveScroll) scroller.scrollTop = keepTop;
  // 详情高度最终以实际渲染结果为准：首次估算若与实测差超过 4px，记录后重排一次。
  if (playlistPanelDetailState.key && syncPlaylistPanelMeasuredDetailHeight(cache.detailSig)) {
    schedulePlaylistPanelVirtualRender();
  }
  bindPlaylistPanelDetailScroller();
  // 搜索只筛已加载的那些：这时候再按「滚到列表末尾」去拉下一页，会把所有平台的歌单
  // 一路拉完，只为给一个过滤结果凑数。
  if (!playlistSearchQuery && typeof requestNextPlaylistCatalogPage === 'function' && end >= cache.entries.length - 8) requestNextPlaylistCatalogPage('panel-near-end');
  if (opts.animate && seq === playlistRenderSeq) animateVisiblePanelList($pl, '.pl-card', playlistPanelScrollEl());
  if (typeof refreshQueueSummaryBar === 'function') refreshQueueSummaryBar();
}
// 播客的平台切换器和歌单是同一套胶囊行：列出所有已登录的平台，一次只渲染一个。
// 但播客接口目前只有网易云提供，其余平台登录了也没有内容可拉——那就明说「暂无可用播客接口」，
// 让空面板看得出原因，而不是让用户以为数据在加载。
// Podcasts reuse the playlist pill row and list every logged-in provider, one rendered at a time.
// Only NetEase exposes podcast endpoints, so the rest say so explicitly instead of showing an
// empty list that reads as a loading failure.
var PODCAST_ACTIVE_PROVIDER_KEY = 'mineradio-podcast-active-provider-v1';
var podcastPanelActiveProvider = (function () {
  try {
    return (window.localStorage && window.localStorage.getItem(PODCAST_ACTIVE_PROVIDER_KEY)) || '';
  } catch (e) {
    return '';
  }
})();
// 平台清单从注册表派生，顺序即注册表顺序（网易云→QQ→酷狗→汽水→Spotify），
// 新增平台只改注册表就能出现在这里。
var PODCAST_PROVIDER_SUPPORTED = { netease: true };
function podcastPanelAvailableProviders() {
  return providerRegistryKeysWith('login').filter(function (key) {
    return typeof playlistCatalogProviderLoggedIn === 'function' && playlistCatalogProviderLoggedIn(key);
  });
}
function podcastPanelProviderSupported(provider) {
  return PODCAST_PROVIDER_SUPPORTED[normalizePlaylistProvider(provider)] === true;
}
function resolvePodcastPanelActiveProvider(available) {
  available = available || podcastPanelAvailableProviders();
  if (!available.length) return '';
  if (available.indexOf(podcastPanelActiveProvider) >= 0) return podcastPanelActiveProvider;
  // 有网易云就落回网易云：那是唯一真有内容可看的平台，默认落在空平台上等于一进来就是占位。
  // Prefer NetEase when it is logged in: it is the only provider with content to show.
  podcastPanelActiveProvider = available.indexOf('netease') >= 0 ? 'netease' : available[0];
  return podcastPanelActiveProvider;
}
function setPodcastPanelActiveProvider(key) {
  if (!key || key === podcastPanelActiveProvider) return;
  podcastPanelActiveProvider = key;
  try {
    if (window.localStorage) window.localStorage.setItem(PODCAST_ACTIVE_PROVIDER_KEY, key);
  } catch (e) { }
  renderMyPodcastCollections({ animate: true });
}
function bindPodcastProviderTabs() {
  var host = document.getElementById('podcast-provider-tabs');
  if (!host || host.getAttribute('data-podcast-bound') === '1') return;
  host.setAttribute('data-podcast-bound', '1');
  host.addEventListener('click', function (e) {
    var btn = e.target && e.target.closest ? e.target.closest('[data-podcast-provider]') : null;
    if (!btn) return;
    e.preventDefault();
    setPodcastPanelActiveProvider(btn.getAttribute('data-podcast-provider'));
  });
}
// 返回当前生效的平台；没有平台登录时收起整行并返回空串。
function renderPodcastProviderTabs() {
  var host = document.getElementById('podcast-provider-tabs');
  var available = podcastPanelAvailableProviders();
  var active = resolvePodcastPanelActiveProvider(available);
  if (!host) return active;
  bindPodcastProviderTabs();
  // 只要有一个平台登录就显示这一行：播客面板的切换器同时是「当前看的是哪个平台」的唯一标识，
  // 收掉之后平台归属就无从判断。歌单那边可以按数量收起，是因为平台名在卡片标签上还看得到。
  // Keep the row whenever any provider is logged in: this switcher is also the only indicator of
  // which provider the podcast list belongs to. The playlists pane can hide a single pill because
  // its cards carry a provider tag.
  if (!available.length) {
    host.innerHTML = '';
    host.style.display = 'none';
    return '';
  }
  host.style.display = '';
  host.innerHTML = available.map(function (key) {
    var full = playlistProviderName(key);
    var isActive = key === active;
    // 没有播客接口的平台在标题里点明，免得点进去才发现是空的。
    var title = podcastPanelProviderSupported(key)
      ? full
      : full + ' · ' + playlistDetailText('pod_provider_unsupported_title', '暂无可用播客接口');
    return '<button type="button" class="pl-provider-tab' + (isActive ? ' active' : '') + '"'
      + ' data-podcast-provider="' + escHtml(key) + '"'
      + ' aria-pressed="' + (isActive ? 'true' : 'false') + '"'
      + ' title="' + escHtml(title) + '" aria-label="' + escHtml(title) + '">'
      + escHtml(playlistProviderLabel(key)) + '</button>';
  }).join('');
  return active;
}
function renderMyPodcastCollections(opts) {
  opts = opts || {};
  var $pod = document.getElementById('podcast-list');
  if (!$pod) return;
  // 播客页签的小结（共 N 个播客）跟着真实列表一起刷新：未登录/无接口/空列表等提前返回也覆盖。
  if (typeof refreshQueueSummaryBar === 'function') refreshQueueSummaryBar();
  var activeProvider = renderPodcastProviderTabs();
  if (!activeProvider) {
    $pod.innerHTML = playlistDetailText('pl_login_podcast_html');
    return;
  }
  if (!podcastPanelProviderSupported(activeProvider)) {
    $pod.innerHTML = playlistDetailText(
      'pl_podcast_provider_unsupported_html',
      '<div style="text-align:center;padding:14px 0;color:rgba(255,255,255,.28);font-size:11.5px">{provider} 暂无可用播客接口</div>',
      { provider: escHtml(playlistProviderName(activeProvider)) }
    );
    return;
  }
  var items = myPodcastCollections || [];
  if (!items.length) {
    $pod.innerHTML = playlistDetailText('pl_no_podcast_html');
    return;
  }
  // 播客搜索只过滤显示，不改 myPodcastCollections：清空关键词即恢复完整列表，
  // 小结「共 N 个播客」仍按未过滤的总数显示。
  if (podcastSearchQuery) {
    items = items.filter(function (pc) {
      return panelSearchHit(pc && pc.title, podcastSearchQuery)
        || panelSearchHit(pc && pc.sub, podcastSearchQuery);
    });
    if (!items.length) {
      $pod.innerHTML = playlistDetailText(
        'pl_search_no_podcast_html',
        '<div style="text-align:center;padding:24px 0;color:rgba(255,255,255,.32);font-size:11.5px">没有匹配的播客</div>'
      );
      return;
    }
  }
  $pod.innerHTML = items.map(function (pc) {
    var thumb = pc.cover ? coverUrlWithSize(pc.cover, 88) : '';
    var imgTag = thumb ? '<img src="' + thumb + '" alt="" loading="lazy" decoding="async" data-on-error="this.style.opacity=0.2">' : '<div style="width:44px;height:44px;border-radius:8px;background:rgba(0,245,212,.07);flex-shrink:0"></div>';
    return '<div class="pl-card podcast-card" data-podcast-key="' + escHtml(pc.key || '') + '" data-podcast-title="' + escHtml(pc.title || '') + '">' +
      imgTag +
      '<div style="flex:1;min-width:0"><div class="pl-name">' + escHtml(pc.title || '') + '</div><div class="pl-sub">' + (pc.count || 0) + playlistDetailText('pl_items_prefix') + escHtml(pc.sub || '') + '</div></div>' +
      '</div>';
  }).join('');
  if (opts.animate) animateVisiblePanelList($pod, '.pl-card', playlistPanelScrollEl());
  if (typeof refreshQueueSummaryBar === 'function') refreshQueueSummaryBar();
}
document.getElementById('pl-list').addEventListener('click', function (e) {
  var catalogRetry = e.target && e.target.closest ? e.target.closest('[data-pl-catalog-retry]') : null;
  if (catalogRetry) {
    e.preventDefault();
    e.stopPropagation();
    if (typeof retryPlaylistCatalogProviders === 'function') retryPlaylistCatalogProviders();
    return;
  }
  var catalogRelogin = e.target && e.target.closest ? e.target.closest('[data-pl-catalog-relogin]') : null;
  if (catalogRelogin) {
    e.preventDefault();
    e.stopPropagation();
    // 登录过期重试没有意义，直接把对应平台的登录弹窗打开。
    // Retrying an expired session is pointless; open that provider's login modal instead.
    if (typeof showLoginModal === 'function') showLoginModal({ provider: catalogRelogin.getAttribute('data-pl-catalog-relogin') || 'kugou' });
    return;
  }
  var pagerBtn = e.target && e.target.closest ? e.target.closest('[data-pl-page]') : null;
  if (pagerBtn) {
    e.preventDefault();
    e.stopPropagation();
    if (!pagerBtn.disabled) gotoPlaylistPanelDetailPage(pagerBtn.getAttribute('data-pl-page') === 'next' ? 1 : -1);
    return;
  }
  var playDetail = e.target && e.target.closest ? e.target.closest('[data-pl-detail-play]') : null;
  if (playDetail) {
    e.preventDefault();
    e.stopPropagation();
    playPlaylistPanelDetail();
    return;
  }
  var collection = e.target && e.target.closest ? e.target.closest('[data-pl-detail-collection]') : null;
  if (collection) {
    e.preventDefault();
    e.stopPropagation();
    togglePlaylistPanelCollection(collection.getAttribute('data-pl-detail-collection') === '1');
    return;
  }
  var rename = e.target && e.target.closest ? e.target.closest('[data-pl-detail-rename]') : null;
  if (rename) {
    e.preventDefault();
    e.stopPropagation();
    if (playlistPanelDetailState.playlist) renameBuiltInPlaylist(playlistPanelDetailState.playlist.id, playlistPanelDetailState.playlist.name);
    return;
  }
  // 导出走当前展开的那一份数据（playlistPanelDetailState），名字用它，而不是从 key 反解 ——
  // 平台歌单的 key 里只有 id，取不到标题。
  // Export reads the currently expanded playlist for its name; the panel key only carries the id.
  var exportFile = e.target && e.target.closest ? e.target.closest('[data-pl-detail-export]') : null;
  if (exportFile) {
    e.preventDefault();
    e.stopPropagation();
    if (typeof exportPlaylistByPanelKey === 'function') {
      var exportPlaylist = playlistPanelDetailState.playlist || null;
      exportPlaylistByPanelKey(
        playlistPanelDetailState.key,
        exportPlaylist && exportPlaylist.name || ''
      );
    }
    return;
  }
  var removePlaylist = e.target && e.target.closest ? e.target.closest('[data-pl-detail-delete]') : null;
  if (removePlaylist) {
    e.preventDefault();
    e.stopPropagation();
    if (playlistPanelDetailState.playlist) deleteBuiltInPlaylist(playlistPanelDetailState.playlist.id, playlistPanelDetailState.playlist.name);
    return;
  }
  var removeTrack = e.target && e.target.closest ? e.target.closest('[data-pl-detail-remove]') : null;
  if (removeTrack) {
    e.preventDefault();
    e.stopPropagation();
    var detailParts = String(playlistPanelDetailState.key || '').split(':');
    if (normalizePlaylistProvider(detailParts[0]) === 'mineradio') removeTrackFromBuiltInPlaylist(detailParts.slice(1).join(':'), Number(removeTrack.getAttribute('data-pl-detail-remove')));
    return;
  }
  var artist = e.target && e.target.closest ? e.target.closest('[data-pl-detail-artist]') : null;
  if (artist) {
    e.preventDefault();
    e.stopPropagation();
    openPlaylistPanelDetailArtist(Number(artist.getAttribute('data-pl-detail-artist')));
    return;
  }
  var row = e.target && e.target.closest ? e.target.closest('[data-pl-detail-row]') : null;
  if (row) {
    e.preventDefault();
    e.stopPropagation();
    playPlaylistPanelDetailTrack(Number(row.getAttribute('data-pl-detail-row')));
    return;
  }
  var card = e.target && e.target.closest ? e.target.closest('.pl-card') : null;
  if (!card) return;
  var provider = card.getAttribute('data-playlist-provider') || 'netease';
  var pid = card.getAttribute('data-playlist-id') || '';
  openPlaylistPanelDetail(provider, pid, card.getAttribute('data-playlist-title') || '');
});
