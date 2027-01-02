// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function searchPanelText(key, fallback, params) {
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
var searchTimer = null;
var searchRequestSeq = 0;
var searchLastResultQuery = '';
var searchProviderNotice = '';
var SEARCH_HISTORY_STORE_KEY = 'mineradio-search-history';
var SEARCH_HISTORY_STORE_VERSION = 3;
// 搜索历史里可存的 mode：'song' 与 'podcast' 是本模块自己的检索方式（不是平台），
// 平台那部分从注册表派生 —— 新增平台自动进历史清单，不需要记得回来改这一行。
// Modes the search history may store: 'song' and 'podcast' are this module's own query kinds rather
// than platforms, so only the platform half derives from the registry — a new platform is covered
// automatically instead of relying on someone remembering this line.
var SEARCH_HISTORY_MODES = ['song'].concat(providerRegistryKeysWith('mainSearch'), ['podcast']);
var MUSIC_SEARCH_INITIAL_VISIBLE = 18;
var MUSIC_SEARCH_APPEND_BATCH = 14;
var MUSIC_SEARCH_MAX_RESULTS = 180;
// 单个平台的搜索上限：结果已经按平台逐个出，慢的那个不该把整页永远挂在"搜索中"。
// Per-provider ceiling: results now paint per platform, so a slow one must not leave the page
// stuck in "searching" forever.
var SEARCH_PROVIDER_TIMEOUT_MS = 12000;
// 搜索结果行的虚拟化参数。行高先用 CSS 推出的 61px 兜底（padding 10×2 + 封图 40 + 下边框 1），
// 首次渲染后会用相邻两行的 offsetTop 差实测校正 —— 标题和 meta 都是单行省略号，
// 换行不会发生，所以定高模型成立。
// Virtualisation parameters for the result rows. 61px is the CSS-derived fallback
// (10px padding ×2 + 40px cover + 1px border); after the first paint it is corrected with the
// measured offsetTop delta between two rows. Title and meta both truncate to one line, so the
// fixed-height model holds.
var SEARCH_RESULT_ROW_STEP = 61;
var SEARCH_RESULT_OVERSCAN = 6;
// 首帧兜底视口：第一次渲染时 #search-area 的 .has-results 由 MutationObserver 异步挂上，
// 那一刻 clientHeight 还是 0，窗口会塌成「只有 overscan」。用 CSS 的 max-height 当兜底。
// First-frame fallback viewport: on the first render #search-area only gets .has-results from an
// asynchronous MutationObserver, so clientHeight is still 0 and the window would collapse to the
// overscan alone. Fall back to the CSS max-height.
var SEARCH_RESULT_FALLBACK_VIEWPORT = 360;
var searchResultRowStep = SEARCH_RESULT_ROW_STEP;
var searchResultVirtualFrame = 0;
var searchResultVirtualActive = false;
var searchResultVirtualBound = false;
var searchResultVirtualRange = { start: -1, end: -1, key: '' };
var searchLoadMoreObserver = null;
var pendingSearchProviderPages = null;
var searchMusicRenderState = {
  key: '',
  query: '',
  mode: 'song',
  songs: [],
  visibleCount: 0,
  appending: false,
  loadingMore: false,
  providerPages: {},
  remoteHasMore: false
};
var $input = document.getElementById('search-input');
var $results = document.getElementById('search-results');
var $loading = document.getElementById('loading-overlay');
function setSearchHistorySurface(on) {
  if ($results) $results.classList.toggle('search-history-surface', !!on);
  if (on) searchResultVirtualActive = false;
}
function syncSearchAreaResultState() {
  var searchArea = document.getElementById('search-area');
  if (!searchArea || !$results) return;
  var hasVisibleResults = $results.classList.contains('show') && $results.children.length > 0;
  var hasIntent = !!($input && String($input.value || '').trim()) || searchMode === 'podcast';
  searchArea.classList.toggle('has-results', hasVisibleResults && hasIntent);
}
// 搜索进行中：空首页的平台页签靠这个类保持可见（见 search.css 的同名规则）。
// In-flight marker: keeps the tab bar on the empty home (see the matching rule in search.css).
function setSearchBusy(on) {
  var searchArea = document.getElementById('search-area');
  if (searchArea) searchArea.classList.toggle('search-busy', !!on);
}
// 用户动过搜索区之后，页签不再因为"没有结果"被收走：空查询点一下页签、把输入框清空，
// 都不该让整条页签消失（旧行为就是这样，点完就再也切不回来）。
// Once the user has worked the search area, the bar stops disappearing just because there are no
// results: an empty query plus a tab click used to hide it for good.
function markSearchTabsTouched() {
  var searchArea = document.getElementById('search-area');
  if (searchArea) searchArea.classList.add('search-tabs-touched');
}
if (window.MutationObserver && $results) {
  new MutationObserver(syncSearchAreaResultState).observe($results, { childList: true, attributes: true, attributeFilter: ['class'] });
}
function isMusicSearchMode(mode) {
  return mode !== 'podcast';
}
function searchResultKey(q, mode) {
  return (mode || searchMode || 'song') + '|' + String(q || '').trim();
}
function disconnectSearchLoadMoreObserver() {
  if (searchLoadMoreObserver) searchLoadMoreObserver.disconnect();
  searchLoadMoreObserver = null;
}
function resetSearchMusicRenderState() {
  disconnectSearchLoadMoreObserver();
  searchMusicRenderState.key = '';
  searchMusicRenderState.query = '';
  searchMusicRenderState.mode = 'song';
  searchMusicRenderState.songs = [];
  searchMusicRenderState.visibleCount = 0;
  searchMusicRenderState.appending = false;
  searchMusicRenderState.loadingMore = false;
  searchMusicRenderState.providerPages = {};
  searchMusicRenderState.remoteHasMore = false;
  pendingSearchProviderPages = null;
}
function clearSearchResults() {
  searchRequestSeq++;
  searchLastResultQuery = '';
  resetSearchMusicRenderState();
  playlist = [];
  podcastResults = [];
  podcastPrograms = [];
  podcastCurrentRadio = null;
  setSearchBusy(false);
  $results.innerHTML = '';
  $results.classList.remove('show', 'search-history-surface');
}
function emptySearchHistoryState() {
  return { version: SEARCH_HISTORY_STORE_VERSION, items: [] };
}
function normalizeSearchHistoryItems(items) {
  var seen = {};
  return (Array.isArray(items) ? items : []).map(function (value) {
    return String(value || '').trim();
  }).filter(function (value) {
    var key = value.toLowerCase();
    if (!value || seen[key]) return false;
    seen[key] = true;
    return true;
  }).slice(0, 10);
}
function readSearchHistoryState() {
  var state = emptySearchHistoryState();
  try {
    var raw = JSON.parse(localStorage.getItem(SEARCH_HISTORY_STORE_KEY) || '[]');
    if (Array.isArray(raw)) {
      state.items = normalizeSearchHistoryItems(raw);
      return state;
    }
    if (!raw || typeof raw !== 'object') return state;
    if (Array.isArray(raw.items)) {
      state.items = normalizeSearchHistoryItems(raw.items);
      return state;
    }
    var sourceModes = raw.modes && typeof raw.modes === 'object' ? raw.modes : raw;
    var migratedItems = [];
    SEARCH_HISTORY_MODES.forEach(function (mode) {
      migratedItems = migratedItems.concat(Array.isArray(sourceModes[mode]) ? sourceModes[mode] : []);
    });
    state.items = normalizeSearchHistoryItems(migratedItems);
    return state;
  } catch (e) {
    return state;
  }
}
function writeSearchHistoryState(state) {
  var normalized = emptySearchHistoryState();
  normalized.items = normalizeSearchHistoryItems(state && state.items);
  try { localStorage.setItem(SEARCH_HISTORY_STORE_KEY, JSON.stringify(normalized)); } catch (e) { }
}
function readSearchHistory() {
  return readSearchHistoryState().items.slice();
}
function writeSearchHistory(items) {
  writeSearchHistoryState({ items: items });
}
function rememberSearchQuery(q) {
  q = String(q || '').trim();
  if (!q) return;
  var items = readSearchHistory().filter(function (item) { return item.toLowerCase() !== q.toLowerCase(); });
  items.unshift(q);
  writeSearchHistory(items);
}
function renderSearchHistory() {
  resetSearchMusicRenderState();
  var items = readSearchHistory();
  if (!items.length) {
    $results.innerHTML = '';
    $results.classList.remove('show', 'search-history-surface');
    return false;
  }
  $results.innerHTML =
    '<div class="search-history">' +
    '<div class="search-history-head"><span>' + escHtml(searchPanelText('search_history', '搜索历史')) + searchPanelText('search_history_clear_html') +
    '<div class="search-history-list">' +
    items.map(function (q) { return '<button class="search-history-chip" type="button" data-history-query="' + escHtml(q) + '">' + escHtml(q) + '</button>'; }).join('') +
    '</div>' +
    '</div>';
  setSearchHistorySurface(true);
  $results.classList.add('show');
  requestAnimationFrame(updateSearchPillGlassDisplacementMap);
  return true;
}
function clearSearchHistory() {
  writeSearchHistory([]);
  if (!renderSearchHistory() && searchMode === 'podcast') loadPodcastHot();
}
function runSearchHistory(q) {
  q = String(q || '').trim();
  if (!q) return;
  $input.value = q;
  setPeek(document.getElementById('search-area'), true, 'search');
  doSearch(q);
  $input.focus();
}
function updateSearchModeTabs() {
  var songBtn = document.getElementById('search-mode-song');
  var neteaseBtn = document.getElementById('search-mode-netease');
  var qqBtn = document.getElementById('search-mode-qq');
  var kugouBtn = document.getElementById('search-mode-kugou');
  var qishuiBtn = document.getElementById('search-mode-qishui');
  var podcastBtn = document.getElementById('search-mode-podcast');
  if (songBtn) {
    songBtn.classList.toggle('active', searchMode === 'song');
    songBtn.setAttribute('aria-selected', searchMode === 'song' ? 'true' : 'false');
  }
  if (neteaseBtn) {
    neteaseBtn.classList.toggle('active', searchMode === 'netease');
    neteaseBtn.setAttribute('aria-selected', searchMode === 'netease' ? 'true' : 'false');
  }
  if (qqBtn) {
    qqBtn.classList.toggle('active', searchMode === 'qq');
    qqBtn.setAttribute('aria-selected', searchMode === 'qq' ? 'true' : 'false');
  }
  if (kugouBtn) {
    kugouBtn.classList.toggle('active', searchMode === 'kugou');
    kugouBtn.setAttribute('aria-selected', searchMode === 'kugou' ? 'true' : 'false');
  }
  if (qishuiBtn) {
    qishuiBtn.classList.toggle('active', searchMode === 'qishui');
    qishuiBtn.setAttribute('aria-selected', searchMode === 'qishui' ? 'true' : 'false');
  }
  if (podcastBtn) {
    podcastBtn.classList.toggle('active', searchMode === 'podcast');
    podcastBtn.setAttribute('aria-selected', searchMode === 'podcast' ? 'true' : 'false');
  }
  if ($input) {
    $input.placeholder = searchMode === 'podcast'
      ? searchPanelText('search_podcast_radio')
      : (searchMode === 'kugou' ? searchPanelText('search_kugou_music') : (searchMode === 'qq' ? searchPanelText('search_qq') : (searchMode === 'netease' ? searchPanelText('search_netease') : searchPanelText('search_placeholder', '搜索歌曲、歌手...'))));
  }
  if ($input && searchMode === 'qishui') $input.placeholder = searchPanelText('search_qishui_match');
  // 分文件注入时 updateSearchPillGlassDisplacementMap 还在 05-playback/15，此刻可能尚未加载。
  // 跳过是安全的：启动预热任务（10-shell/05 的 scheduleUiWarmTask，900ms）还会再调一次。
  // Under split injection that helper lives in 05-playback/15 and may not exist yet. Skipping is
  // safe: the 900ms startup warm task calls it again.
  requestAnimationFrame(function () {
    if (typeof updateSearchPillGlassDisplacementMap === 'function') updateSearchPillGlassDisplacementMap();
  });
}
function setSearchMode(mode) {
  // 没有 SP 独立页签：Spotify 搜索受 Premium 限制，单平台页签只会搜出空白。
  // Spotify 结果仍会在「全部」里合并展示（provider 注册表带 mainSearch 能力时）。
  // No standalone SP tab: Spotify search is Premium-gated, so a per-platform tab only shows
  // an empty page. Spotify results still merge into the "All" tab when the provider registry
  // exposes mainSearch for it.
  mode = (mode === 'podcast' || mode === 'netease' || mode === 'qq' || mode === 'kugou' || mode === 'qishui') ? mode : 'song';
  markSearchTabsTouched();
  if (searchMode === mode) {
    // 再点一次当前页签 = 重新搜一遍。搜索偶尔会卡在"没反应"的状态，用户的第一反应
    // 就是把这个按钮再按一下；以前这里直接 return，等于按了没反应。
    // Clicking the already-selected tab re-runs the query: that is what users do when a search
    // looks stuck, and this used to `return` silently.
    var again = $input ? $input.value.trim() : '';
    if (again) doSearch(again);
    else if (!renderSearchHistory() && searchMode === 'podcast') loadPodcastHot();
    return;
  }
  searchMode = mode;
  updateSearchModeTabs();
  clearSearchResults();
  var searchArea = document.getElementById('search-area');
  if (searchArea) setPeek(searchArea, true, 'search');
  var q = $input ? $input.value.trim() : '';
  if (searchMode === 'podcast') {
    if (q) doSearch(q);
    else if (!renderSearchHistory()) loadPodcastHot();
  } else if (q) {
    doSearch(q);
  } else {
    renderSearchHistory();
  }
}
function podcastMetaText(item) {
  item = item || {};
  var bits = [];
  if (item.djName) bits.push(item.djName);
  if (item.programCount) bits.push(item.programCount + ' episodes');
  if (item.subCount) bits.push(Math.round(item.subCount / 1000) + 'k follows');
  return bits.join('  ·  ');
}
function formatProgramTime(sec) {
  sec = Math.max(0, Number(sec) || 0);
  var h = Math.floor(sec / 3600);
  var m = Math.floor((sec % 3600) / 60);
  var s = Math.floor(sec % 60);
  return h ? (h + ':' + String(m).padStart(2, '0') + ':' + String(s).padStart(2, '0')) : (m + ':' + String(s).padStart(2, '0'));
}
function programMetaText(item) {
  item = item || {};
  var bits = [];
  if (item.radioName || item.artist) bits.push(item.radioName || item.artist);
  if (item.djName && item.djName !== item.artist) bits.push(item.djName);
  if (item.duration) bits.push(formatProgramTime(Math.round(item.duration / 1000)));
  return bits.join('  ·  ');
}
function searchThumbHtml(src) {
  return src
    ? '<img src="' + coverUrlWithSize(src, 80) + '" alt="" loading="lazy" data-on-error="this.style.opacity=0.2">'
    : '<div style="width:40px;height:40px;border-radius:6px;background:rgba(255,255,255,0.06);flex-shrink:0"></div>';
}
function renderPodcastRadios(items, label) {
  setSearchHistorySurface(false);
  searchResultVirtualActive = false;
  podcastResults = items || [];
  podcastPrograms = [];
  playlist = [];
  if (!podcastResults.length) {
    $results.innerHTML = '<div class="search-empty">No podcast found</div>';
    $results.classList.add('show');
    return;
  }
  $results.innerHTML = podcastResults.map(function (p, i) {
    return '<div class="search-result">' +
      '<div style="display:flex;align-items:center;gap:12px;flex:1;min-width:0" data-on-click="openPodcastPrograms(' + i + ')">' +
      searchThumbHtml(p.cover) +
      '<div class="search-result-info">' +
      '<div class="search-result-title">' + escHtml(p.name || '') + '<span class="tag-podcast">Podcast</span></div>' +
      '<div class="search-result-meta">' + escHtml(podcastMetaText(p) || label || 'NetEase Radio') + '</div>' +
      '</div>' +
      '</div>' +
      '<button class="add-btn" title="Open" data-on-click="event.stopPropagation();openPodcastPrograms(' + i + ')">›</button>' +
      '</div>';
  }).join('');
  $results.classList.add('show');
  if (window.gsap) animateListItems($results, '.search-result', { x: 0, y: 6, stagger: 0.012, duration: 0.18, limit: 18 });
}
async function loadPodcastHot() {
  var requestSeq = ++searchRequestSeq;
  setSearchHistorySurface(false);
  $results.innerHTML = '<div class="search-empty">Loading podcasts...</div>';
  $results.classList.add('show');
  try {
    var data = await apiJson('/api/podcast/hot?limit=18');
    if (requestSeq !== searchRequestSeq || searchMode !== 'podcast') return;
    renderPodcastRadios(data.podcasts || [], 'Hot podcasts');
  } catch (err) {
    console.error('Podcast hot:', err);
    if (requestSeq === searchRequestSeq) $results.innerHTML = '<div class="search-empty">Podcast load failed</div>';
  }
}
async function doPodcastSearch(q) {
  var requestSeq = ++searchRequestSeq;
  try {
    var data = await apiJson('/api/podcast/search?keywords=' + encodeURIComponent(q) + '&limit=18');
    if (requestSeq !== searchRequestSeq || searchMode !== 'podcast' || $input.value.trim() !== q) return;
    var podcasts = data.podcasts || [];
    if (podcasts.length) rememberSearchQuery(q);
    renderPodcastRadios(podcasts, 'Search results');
  } catch (err) {
    console.error('Podcast search:', err);
  }
}
async function openPodcastPrograms(i) {
  var radio = podcastResults[i]; if (!radio) return;
  var requestSeq = ++searchRequestSeq;
  setSearchHistorySurface(false);
  podcastCurrentRadio = radio;
  $results.innerHTML = '<div class="search-empty">Loading episodes...</div>';
  $results.classList.add('show');
  try {
    var data = await apiJson('/api/podcast/programs?id=' + encodeURIComponent(radio.id) + '&limit=' + PLAYLIST_LAZY_BATCH_SIZE);
    if (requestSeq !== searchRequestSeq || searchMode !== 'podcast') return;
    podcastCurrentRadio = Object.assign({}, radio, data.radio || {});
    podcastPrograms = data.programs || [];
    playlist = podcastPrograms;
    renderPodcastPrograms();
  } catch (err) {
    console.error('Podcast programs:', err);
    if (requestSeq === searchRequestSeq) $results.innerHTML = '<div class="search-empty">Episodes load failed</div>';
  }
}
function renderPodcastPrograms() {
  setSearchHistorySurface(false);
  searchResultVirtualActive = false;
  var radio = podcastCurrentRadio || {};
  if (!podcastPrograms.length) {
    $results.innerHTML = '<div class="podcast-result-head"><button class="podcast-back-btn" data-on-click="event.stopPropagation();renderPodcastRadios(podcastResults)">‹</button><div class="search-result-info"><div class="search-result-title">' + escHtml(radio.name || 'Podcast') + '</div><div class="search-result-meta">No playable episodes</div></div></div>';
    $results.classList.add('show');
    return;
  }
  $results.innerHTML =
    '<div class="podcast-result-head">' +
    '<button class="podcast-back-btn" data-on-click="event.stopPropagation();renderPodcastRadios(podcastResults)">‹</button>' +
    searchThumbHtml(radio.cover) +
    '<div class="search-result-info"><div class="search-result-title">' + escHtml(radio.name || 'Podcast') + '<span class="tag-podcast">Podcast</span></div><div class="search-result-meta">' + escHtml(radio.djName || (podcastPrograms.length + ' episodes')) + '</div></div>' +
    '</div>' +
    podcastPrograms.map(function (p, i) {
      return '<div class="search-result">' +
        '<div style="display:flex;align-items:center;gap:12px;flex:1;min-width:0" data-on-click="playPodcastProgram(' + i + ')">' +
        searchThumbHtml(p.cover) +
        '<div class="search-result-info">' +
        '<div class="search-result-title">' + escHtml(p.name || '') + '</div>' +
        '<div class="search-result-meta">' + escHtml(programMetaText(p)) + '</div>' +
        '</div>' +
        '</div>' +
        '<button class="add-btn" title="' + escHtml(searchPanelText('next_play', '下一首播放')) + '" data-on-click="event.stopPropagation();queuePodcastProgram(' + i + ')">+</button>' +
        '</div>';
    }).join('');
  $results.classList.add('show');
  if (window.gsap) animateListItems($results, '.search-result', { x: 0, y: 6, stagger: 0.010, duration: 0.18, limit: 18 });
}
function queuePodcastProgram(i) {
  var item = podcastPrograms[i]; if (!item) return;
  queueSongNext(item);
  showToast(searchPanelText('search_set_next_prefix') + item.name);
}
function playPodcastProgram(i) {
  var item = podcastPrograms[i]; if (!item) return;
  playSearchResult(i);
}

$input.addEventListener('input', function () {
  clearTimeout(searchTimer);
  var q = $input.value.trim();
  searchRequestSeq++;
  searchLastResultQuery = '';
  resetSearchMusicRenderState();
  if (!q) {
    playlist = [];
    if (!renderSearchHistory() && searchMode === 'podcast') loadPodcastHot();
    return;
  }
  if (isMusicSearchMode(searchMode)) {
    setSearchHistorySurface(false);
    $results.innerHTML = searchPanelText('search_searching_quote_prefix_html') + escHtml(q) + searchQuoteClose() + '…</div>';
    $results.classList.add('show');
  }
  searchTimer = setTimeout(function () { doSearch(q); }, 180);
});
$input.addEventListener('focus', function () {
  var searchArea = document.getElementById('search-area');
  if (searchArea) setPeek(searchArea, true, 'search');
  markSearchTabsTouched();
  if (!$input.value.trim()) {
    if (!renderSearchHistory() && searchMode === 'podcast') loadPodcastHot();
  } else if ($results.children.length > 0) {
    $results.classList.add('show');
  }
});
var searchBoxEl = document.getElementById('search-box');
if (searchBoxEl) {
  searchBoxEl.addEventListener('click', function () {
    if ($input) $input.focus();
  });
}
$input.addEventListener('keydown', function (e) {
  if (e.key === 'Enter') {
    e.preventDefault();
    clearTimeout(searchTimer);
    var q = $input.value.trim();
    if (isMusicSearchMode(searchMode) && q && playlist.length && searchLastResultQuery === searchResultKey(q)) $results.classList.add('show');
    else doSearch(q, { autoPlayFirst: false });
  } else if (e.key === 'Escape') {
    clearTimeout(searchTimer);
    $input.blur();
    clearSearchResults();
    if (!emptyHomeActive) setPeek(document.getElementById('search-area'), false, 'search');
  }
});
$results.addEventListener('click', function (e) {
  var loadMore = e.target && e.target.closest ? e.target.closest('[data-search-load-more]') : null;
  if (loadMore) {
    e.preventDefault();
    e.stopPropagation();
    appendNextSearchResults();
    return;
  }
  var clearBtn = e.target && e.target.closest ? e.target.closest('[data-clear-history]') : null;
  if (clearBtn) {
    e.preventDefault();
    e.stopPropagation();
    clearSearchHistory();
    return;
  }
  var item = e.target && e.target.closest ? e.target.closest('[data-history-query]') : null;
  if (item) {
    e.preventDefault();
    e.stopPropagation();
    runSearchHistory(item.getAttribute('data-history-query') || '');
  }
});
$results.addEventListener('scroll', function () {
  if (!$results.classList.contains('show')) return;
  if ($results.scrollTop + $results.clientHeight >= $results.scrollHeight - 96) appendNextSearchResults();
}, { passive: true });
document.addEventListener('click', function (e) {
  var searchArea = document.getElementById('search-area');
  if (!searchArea.contains(e.target)) {
    $results.classList.remove('show');
    if (!emptyHomeActive) setPeek(searchArea, false, 'search');
  }
});
updateSearchModeTabs();

function songProviderKey(song) {
  if (song && (song.provider === 'applemusic' || song.provider === 'appleMusic' || song.source === 'applemusic' || song.source === 'appleMusic' || song.type === 'applemusic' || song.appleMusicId || song.catalogId && song.playbackMode === 'external')) return 'applemusic';
  if (song && (song.provider === 'spotify' || song.source === 'spotify' || song.type === 'spotify' || song.spotifyId || song.spotifyUri)) return 'spotify';
  if (song && (song.provider === 'qq' || song.source === 'qq' || song.type === 'qq')) return 'qq';
  if (song && (song.provider === 'qishui' || song.source === 'qishui' || song.type === 'qishui')) return 'qishui';
  if (song && (song.provider === 'kugou' || song.source === 'kugou' || song.type === 'kugou' || song.hash || song.audioHash)) return 'kugou';
  return 'netease';
}
function songSourceTagHtml(song, opts) {
  opts = opts || {};
  var rawKey = song && (song.resolvedPlaybackProvider || song.playbackProvider || song.audioProvider || song.providerResolved || '');
  var key = /^(netease|qq|kugou|qishui|spotify|applemusic)$/.test(String(rawKey || '')) ? String(rawKey) : songProviderKey(song);
  var label = key === 'qq' ? 'QQ' : (key === 'kugou' ? 'KG' : (key === 'qishui' ? 'QS' : (key === 'spotify' ? 'SP' : (key === 'applemusic' ? 'AM' : 'NE'))));
  if (opts.switcher) {
    return '<button type="button" class="tag-source ' + key + searchPanelText('search_switcher_chip_html') + label + '</button>';
  }
  return '<span class="tag-source ' + key + '">' + label + '</span>';
}
var controlSourceSwitcherState = { open: false, loading: false, requestId: 0, anchor: null };
// 平台清单来自注册表：名称、徽标与搜索接口都从那里派生，这里不再自己维护一份。
// The platform list comes from the registry: names, badges and search endpoints all derive from it,
// so this file no longer keeps its own copy.
function controlSourceProviders() {
  return providerRegistryKeysWith('sourceSwitcher').map(function (key) {
    return {
      key: key,
      label: providerRegistryBadge(key),
      title: providerRegistryCompactTitle(key)
    };
  });
}
function controlSourceProviderTitle(provider) {
  var item = controlSourceProviders().filter(function (p) { return p.key === provider; })[0];
  return item ? item.title : provider;
}
function controlSourceSearchUrl(provider, query) {
  // 各平台的 limit 本来就不一样（网易云 10、其余 8），所以由调用方给出而不是统一。
  // Limits genuinely differ per platform (netease 10, the rest 8), so the caller supplies it.
  return providerRegistrySearchUrl(provider, query, provider === 'netease' ? 10 : 8);
}
function ensureControlSourceSwitcher() {
  var el = document.getElementById('control-source-switcher');
  if (el) return el;
  el = document.createElement('div');
  el.id = 'control-source-switcher';
  el.className = 'control-source-switcher';
  el.setAttribute('role', 'menu');
  el.addEventListener('click', function (e) { e.stopPropagation(); });
  document.body.appendChild(el);
  return el;
}
function currentControlSong() {
  return Array.isArray(playQueue) && currentIdx >= 0 && currentIdx < playQueue.length ? playQueue[currentIdx] : null;
}
function controlSourceSwitchQuery(song) {
  song = song || {};
  var artist = String(song.artist || '').split(/\s*\/\s*|\s*,\s*|\s*&\s*/)[0] || '';
  return [song.name || song.title || '', artist].filter(Boolean).join(' ').trim();
}
function controlSourcePositionSwitcher(anchor) {
  var el = ensureControlSourceSwitcher();
  anchor = anchor || controlSourceSwitcherState.anchor;
  if (!anchor || !anchor.getBoundingClientRect) return;
  var rect = anchor.getBoundingClientRect();
  var width = Math.min(276, window.innerWidth - 24);
  var left = Math.max(12, Math.min(window.innerWidth - width - 12, rect.left + rect.width / 2 - width / 2));
  el.style.width = width + 'px';
  el.style.left = left + 'px';
  el.style.bottom = Math.max(18, window.innerHeight - rect.top + 10) + 'px';
}
function closeControlSourceSwitcher() {
  var el = document.getElementById('control-source-switcher');
  controlSourceSwitcherState.open = false;
  controlSourceSwitcherState.loading = false;
  controlSourceSwitcherState.anchor = null;
  if (el) el.classList.remove('show', 'loading');
}
function controlSourceMatchSong(entry) {
  if (!entry) return null;
  if (entry.song) return entry.song;
  return entry.name ? entry : null;
}
function controlSourceMatchIssue(entry) {
  return entry && entry.issue ? entry.issue : 'no_source';
}
function renderControlSourceSwitcher(matches) {
  var el = ensureControlSourceSwitcher();
  var song = currentControlSong();
  var current = songProviderKey(song);
  matches = matches || {};
  el.classList.toggle('loading', !!controlSourceSwitcherState.loading);
  el.innerHTML =
    searchPanelText('search_switcher_head_html') + (controlSourceSwitcherState.loading ? searchPanelText('search_matching') : searchPanelText('search_keep_progress')) + '</small></div>' +
    '<div class="control-source-options">' +
    controlSourceProviders().map(function (provider) {
      var entry = matches[provider.key];
      var match = controlSourceMatchSong(entry);
      var issue = controlSourceMatchIssue(entry);
      var active = provider.key === current;
      var ready = active || !!match;
      var providerLimited = !!(match && provider.key === 'spotify' && match.playable === false);
      var cleanStatus = active ? searchPanelText('source_state_active', '当前') : (providerLimited ? searchPanelText('source_state_limited', '匹配源') : (match ? searchPanelText('source_state_switchable', '可切换') : (controlSourceSwitcherState.loading ? searchPanelText('source_state_checking', '检测中') : controlSourceIssueLabel(issue))));
      var title = active ? searchPanelText('source_current_label', '当前音源') : (providerLimited ? (provider.title + ': ' + searchPanelText('source_auto_switch', '播放将自动换源')) : (match ? searchPanelText('source_switch_to', '切换到 {provider}', { provider: provider.title }) : (provider.title + ': ' + controlSourceIssueLabel(issue))));
      var status = active ? searchPanelText('source_state_active', '当前') : (providerLimited ? searchPanelText('source_state_limited', '匹配源') : (match ? searchPanelText('source_state_switchable', '可切换') : (controlSourceSwitcherState.loading ? searchPanelText('source_state_checking', '检测中') : searchPanelText('source_state_no_match', '无匹配'))));
      return '<button type="button" class="control-source-option' + (active ? ' active' : '') + (!ready ? ' disabled' : '') + '" data-source-provider="' + provider.key + '" title="' + escHtml(title) + '" ' + (!ready ? 'disabled ' : '') + 'data-on-click="switchCurrentSongSource(\'' + provider.key + '\')">' +
        '<span class="tag-source ' + provider.key + '">' + provider.label + '</span>' +
        '<span class="control-source-option-title">' + provider.title + '</span>' +
        '<small>' + cleanStatus + '</small>' +
        '</button>';
    }).join('') +
    '</div>';
  controlSourcePositionSwitcher();
}
async function findControlSourceMatchResult(song, provider) {
  var query = controlSourceSwitchQuery(song);
  if (!query) return { song: null, issue: 'no_source' };
  var data = await apiJson(controlSourceSearchUrl(provider, query), { timeoutMs: 6000 });
  var list = data && (data.songs || data.result || []);
  if (!Array.isArray(list) || !list.length) return { song: null, issue: 'no_source' };
  var best = null;
  var bestScore = -Infinity;
  var bestIssue = 'no_source';
  for (var i = 0; i < list.length; i++) {
    var candidate = list[i];
    var issue = sourceCandidateRejectReason(song, candidate, provider);
    if (issue) {
      if (bestIssue === 'no_source' || issue === 'blocked_artist' || issue === 'artist_extra' || issue === 'artist_mismatch') bestIssue = issue;
      continue;
    }
    var score = typeof scoreSongSearchResult === 'function' ? scoreSongSearchResult(candidate, query, i) : 0;
    if (typeof isSameTitleArtist === 'function' && isSameTitleArtist(song, candidate)) score += 120;
    if (candidate && candidate.playable === false) score -= 18;
    if (score > bestScore) {
      bestScore = score;
      best = candidate;
    }
  }
  return best && bestScore >= 24 ? { song: cloneSong(best), issue: '' } : { song: null, issue: bestIssue };
}
async function findControlSourceMatch(song, provider) {
  var strictResult = await findControlSourceMatchResult(song, provider);
  return strictResult && strictResult.song ? strictResult.song : null;
}
async function loadControlSourceMatches(song, requestId) {
  var matches = {};
  var providers = controlSourceProviders();
  await Promise.all(providers.map(async function (provider) {
    if (songProviderKey(song) === provider.key) {
      matches[provider.key] = { song: song, issue: '' };
      return;
    }
    try {
      matches[provider.key] = await findControlSourceMatchResult(song, provider.key);
    } catch (err) {
      console.warn('[SourceSwitchSearch]', provider.key, err);
      matches[provider.key] = { song: null, issue: 'no_source' };
    }
  }));
  if (requestId !== controlSourceSwitcherState.requestId || !controlSourceSwitcherState.open) return;
  controlSourceSwitcherState.loading = false;
  renderControlSourceSwitcher(matches);
  controlSourceSwitcherState.matches = matches;
}
function toggleControlSourceSwitcher(e) {
  if (e) {
    e.preventDefault();
    e.stopPropagation();
  }
  var song = currentControlSong();
  if (!song || song.type === 'local' || song.source === 'local' || song.localUrl || song.type === 'podcast') {
    showToast(searchPanelText('search_song_no_switch'));
    return;
  }
  var anchor = e && e.currentTarget ? e.currentTarget : null;
  var el = ensureControlSourceSwitcher();
  if (controlSourceSwitcherState.open && controlSourceSwitcherState.anchor === anchor) {
    closeControlSourceSwitcher();
    return;
  }
  controlSourceSwitcherState.open = true;
  controlSourceSwitcherState.loading = true;
  controlSourceSwitcherState.anchor = anchor;
  controlSourceSwitcherState.requestId++;
  controlSourceSwitcherState.matches = {};
  renderControlSourceSwitcher({ [songProviderKey(song)]: { song: song, issue: '' } });
  controlSourcePositionSwitcher(anchor);
  el.classList.add('show');
  loadControlSourceMatches(song, controlSourceSwitcherState.requestId);
}
async function switchCurrentSongSource(provider) {
  provider = normalizePlaybackProvider(provider);
  var song = currentControlSong();
  if (!song) return;
  var currentProvider = songProviderKey(song);
  var previousSong = cloneSong(song);
  if (provider === currentProvider) {
    closeControlSourceSwitcher();
    return;
  }
  var requestId = ++controlSourceSwitcherState.requestId;
  controlSourceSwitcherState.loading = true;
  renderControlSourceSwitcher(controlSourceSwitcherState.matches || {});
  try {
    var entry = controlSourceSwitcherState.matches && controlSourceSwitcherState.matches[provider];
    var match = controlSourceMatchSong(entry);
    var issue = controlSourceMatchIssue(entry);
    if (!match) {
      var lookup = await findControlSourceMatchResult(song, provider);
      match = lookup && lookup.song ? lookup.song : null;
      issue = lookup && lookup.issue ? lookup.issue : issue;
      if (controlSourceSwitcherState.matches) controlSourceSwitcherState.matches[provider] = lookup || { song: null, issue: issue || 'no_source' };
    }
    if (requestId !== controlSourceSwitcherState.requestId) return;
    if (!match) {
      showSourceFallbackNotice(searchPanelText('search_no_switchable'), controlSourceProviderTitle(provider) + searchPanelText('search_no_match_suffix'));
      showSourceFallbackNotice(searchPanelText('search_platform_no_official'), controlSourceProviderTitle(provider) + ': ' + controlSourceIssueLabel(issue));
      controlSourceSwitcherState.loading = false;
      renderControlSourceSwitcher(controlSourceSwitcherState.matches || {});
      return;
    }
    match.manualSourceSwitchFrom = currentProvider;
    match.manualSourceSwitchAt = Date.now();
    playQueue[currentIdx] = hydrateCustomCover(match);
    closeControlSourceSwitcher();
    safeRenderQueuePanel('manual-source-switch', { scrollCurrent: miniQueueOpen });
    updateControlTrackInfo(playQueue[currentIdx]);
    showSourceFallbackNotice(searchPanelText('search_switching_source'), (song.name || searchPanelText('track_current_song')) + ' -> ' + controlSourceProviderTitle(provider));
    var started = await playQueueAt(currentIdx, {
      manual: true,
      resumeAt: currentResumeSeconds(0),
      preserveHomeState: true,
      sourceSwitch: true
    });
    // playQueueAt 用返回值表示「这一首有没有真的放起来」；手动换源失败时它会弹如实提示并返回 false，
    // 这里必须把队列项恢复成原歌曲，否则用户会停在切过去但没声的那首上（issue #8）。
    // playQueueAt reports whether playback actually started; a failed manual switch must restore
    // the queue item instead of leaving a silent, unplayable track in place.
    if (started === false && currentIdx >= 0 && currentIdx < playQueue.length) {
      playQueue[currentIdx] = hydrateCustomCover(previousSong);
      safeRenderQueuePanel('manual-source-switch-restore', { scrollCurrent: miniQueueOpen });
      updateControlTrackInfo(playQueue[currentIdx]);
      showSourceFallbackNotice(searchPanelText('search_switch_failed'), searchPanelText('search_kept_queue'));
    }
  } catch (err) {
    console.warn('[SourceSwitch]', provider, err);
    if (currentIdx >= 0 && currentIdx < playQueue.length) {
      playQueue[currentIdx] = hydrateCustomCover(previousSong);
      safeRenderQueuePanel('manual-source-switch-restore', { scrollCurrent: miniQueueOpen });
      updateControlTrackInfo(playQueue[currentIdx]);
    }
    showSourceFallbackNotice(searchPanelText('search_switch_failed'), searchPanelText('search_kept_queue'));
  } finally {
    controlSourceSwitcherState.loading = false;
    forcePlaybackControlsInteractive();
  }
}
document.addEventListener('click', function (e) {
  var el = document.getElementById('control-source-switcher');
  if (!el || !controlSourceSwitcherState.open) return;
  if (el.contains(e.target)) return;
  if (controlSourceSwitcherState.anchor && controlSourceSwitcherState.anchor.contains && controlSourceSwitcherState.anchor.contains(e.target)) return;
  closeControlSourceSwitcher();
});
window.addEventListener('resize', function () {
  if (controlSourceSwitcherState.open) controlSourcePositionSwitcher();
});
function songRequiresVip(song) {
  song = song || {};
  if (song.fee === 1 || song.vip === true || song.isVip === true || song.isVIP === true) return true;
  if (song.vipRequired === true || song.needVip === true || song.need_vip === true || song.onlyVipPlayable === true || song.only_vip_playable === true) return true;
  if (song.trial === true || song.preview === true) return true;
  var labelInfo = song.label_info || song.labelInfo || {};
  if (labelInfo.only_vip_playable === true || labelInfo.onlyVipPlayable === true || labelInfo.vip === true) return true;
  var restriction = song.restriction || {};
  var text = [
    song.category,
    song.reason,
    song.error,
    song.message,
    restriction.category,
    restriction.reason,
    restriction.error,
    restriction.message,
  ].join(' ');
  return /vip_required|paid_required|trial_only|need_vip|only_vip|vip/i.test(text);
}
function songVipTagHtml(song) {
  return songRequiresVip(song) ? '<span class="tag-vip">VIP</span>' : '';
}
function searchResultMetaText(song) {
  var bits = [];
  if (song.artist) bits.push(song.artist);
  if (song.album) bits.push(song.album);
  if (songProviderKey(song) === 'qq' && !song.playable) bits.push(searchPanelText('search_qq_need_auth'));
  if (songProviderKey(song) === 'kugou' && !song.playable) bits.push(searchPanelText('search_kugou_need_auth'));
  if (songProviderKey(song) === 'qishui' && !song.playable) bits.push(searchPanelText('search_qishui_match_auto'));
  if (songProviderKey(song) === 'spotify' && !song.playable) bits.push(searchPanelText('search_spotify_match_auto'));
  return bits.join('  ·  ') || songSourceLabel(song);
}
function searchResultMetaHtml(song, index) {
  song = song || {};
  var artist = String(song.artist || '').trim();
  var bits = [];
  if (song.album) bits.push(song.album);
  if (songProviderKey(song) === 'qq' && !song.playable) bits.push(searchPanelText('search_qq_need_auth'));
  if (songProviderKey(song) === 'kugou' && !song.playable) bits.push(searchPanelText('search_kugou_need_auth'));
  if (songProviderKey(song) === 'qishui' && !song.playable) bits.push(searchPanelText('search_qishui_match_auto'));
  if (songProviderKey(song) === 'spotify' && !song.playable) bits.push(searchPanelText('search_spotify_match_auto'));
  var tail = bits.length ? (' · ' + escHtml(bits.join('  ·  '))) : '';
  if (!artist) return escHtml(searchResultMetaText(song));
  return '<button class="search-artist-link" type="button" data-on-click="event.stopPropagation();openSearchResultArtist(' + index + ')">' + escHtml(artist) + '</button>' + tail;
}
function openSearchResultArtist(index) {
  var song = playlist && playlist[index];
  if (!song) return;
  openArtistDetailForSong(song);
}
// 搜索面板能选到的平台来自注册表的 mainSearch 能力，不再单独维护清单。
// The platforms the search panel offers come from the registry's mainSearch capability.
var MUSIC_SEARCH_PROVIDER_ORDER = providerRegistryKeysWith('mainSearch');
function searchProviderStatus(provider) {
  if (typeof platformStatus === 'function') return platformStatus(provider);
  if (provider === 'spotify') return spotifyLoginStatus;
  if (provider === 'qishui') return qishuiLoginStatus;
  if (provider === 'kugou') return kugouLoginStatus;
  if (provider === 'qq') return qqLoginStatus;
  return loginStatus;
}
function searchProviderCanSearch(provider) {
  var st = searchProviderStatus(provider) || {};
  var capabilities = st.capabilities || {};
  if (st.searchReady === true || st.publicCatalog === true || capabilities.search === true) return true;
  if (provider === 'spotify') return !!(st.loggedIn && !st.reauthRequired);
  // 其余走公开目录检索的平台由注册表的 mainSearch 能力决定。登录态管的是私有推荐、收藏与
  // 播放权限，不决定发现能力。
  // Which remaining platforms expose public catalogue search is decided by the registry's mainSearch
  // capability. Login governs private recommendations, collections and playback rights — not
  // discovery.
  return providerRegistryHasCapability(provider, 'mainSearch');
}
function searchModeProvider(mode) {
  return providerRegistryHasCapability(mode, 'mainSearch') ? String(mode) : '';
}
function activeSearchProvidersForMode(mode) {
  var specific = searchModeProvider(mode);
  if (specific) return searchProviderCanSearch(specific) ? [specific] : [];
  return MUSIC_SEARCH_PROVIDER_ORDER.filter(searchProviderCanSearch);
}
function searchProviderLoginNotice(mode) {
  var specific = searchModeProvider(mode);
  if (specific) {
    var meta = typeof platformMeta === 'function' ? platformMeta(specific) : { label: specific };
    return (meta.label || specific) + searchPanelText('search_not_ready_suffix');
  }
  return searchPanelText('search_no_catalog_source');
}
function searchProviderUrl(provider, q, limit, offset) {
  var suffix = '&limit=' + limit + '&offset=' + Math.max(0, Number(offset) || 0);
  // 注册表给的是不带 limit 的基址，这里补上分页后缀（各调用方的 limit 不同，不能统一）。
  // The registry supplies the bare endpoint; the pagination suffix is appended here because callers
  // genuinely pass different limits.
  var base = providerRegistrySearchUrl(provider, q, 0);
  return base ? base + suffix : '/api/search?keywords=' + encodeURIComponent(q) + suffix;
}
function simpleSearchNorm(text) {
  return String(text || '').toLowerCase()
    .replace(/[（(【\[].*?[）)】\]]/g, '')
    .replace(/[\s·・,，。.!！?？'"“”‘’|\-_/]+/g, '');
}
function searchQueryTokens(text) {
  var source = String(text || '');
  var raw = source.normalize ? source.normalize('NFKC').toLowerCase() : source.toLowerCase();
  return raw.split(/[\s·・，。,.!?！？"“”‘’()（）【】\[\]\-_/]+/).map(function (token) {
    return simpleSearchNorm(token);
  }).filter(function (token, index, all) {
    if (!token || /^(qq|网易云|网易云音乐|酷狗|酷狗音乐|汽水|汽水音乐|spotify|applemusic|apple music|苹果音乐)$/.test(token)) return false;
    return all.indexOf(token) === index;
  });
}
function searchVersionSignature(text) {
  var source = String(text || '');
  var raw = source.normalize ? source.normalize('NFKC').toLowerCase() : source.toLowerCase();
  var signatures = [];
  [
    ['live', /\blive\b|现场|演唱会/],
    ['remix', /\bremix\b|\bmix\b|混音|重混|dj版|dj\s+version/],
    ['acoustic', /\bacoustic\b|不插电|木吉他版/],
    ['instrumental', /\binstrumental\b|伴奏|纯音乐/],
    ['cover', /\bcover\b|翻唱|致敬版/],
    ['demo', /\bdemo\b|试听版/],
    ['sped', /sped\s*up|加速版|变速版/],
    ['slowed', /slowed|慢速版/]
  ].forEach(function (entry) {
    if (entry[1].test(raw)) signatures.push(entry[0]);
  });
  return signatures.sort().join('+');
}
function searchTokenCoverage(tokens, song) {
  var name = simpleSearchNorm(song && song.name);
  var artist = simpleSearchNorm(song && song.artist);
  var album = simpleSearchNorm(song && song.album);
  var matched = 0;
  var titleMatched = 0;
  var artistMatched = 0;
  (tokens || []).forEach(function (token) {
    var hitTitle = !!(token && name.indexOf(token) >= 0);
    var hitArtist = !!(token && artist.indexOf(token) >= 0);
    var hitAlbum = !!(token && album.indexOf(token) >= 0);
    if (hitTitle || hitArtist || hitAlbum) matched++;
    if (hitTitle) titleMatched++;
    if (hitArtist) artistMatched++;
  });
  return { total: (tokens || []).length, matched: matched, titleMatched: titleMatched, artistMatched: artistMatched };
}
function searchMentionsKnownArtist(q, artist) {
  var rawQ = String(q || '').toLowerCase();
  var rawArtist = String(artist || '').toLowerCase();
  if (!rawArtist) return false;
  if (/周杰伦|周杰倫|jay\s*chou/.test(rawQ) && /周杰伦|周杰倫|jay\s*chou/.test(rawArtist)) return true;
  var nq = simpleSearchNorm(q);
  var na = simpleSearchNorm(artist);
  return !!(na && na.length >= 2 && nq.indexOf(na) >= 0);
}
function searchLooksLikeDerivative(text) {
  return /(翻唱|cover|伴奏|instrumental|remix|片段|demo|女声|男声|karaoke|完整版\s*cover|抖音版|dj版|合唱版|改编版|赵露思版|超燃|硬曲|剪辑|二创|氛围|浴室|节奏版|进行曲|加速版|慢速版|变速|串烧|tribute|made\s*famous\s*by)/i.test(String(text || ''));
}
var SOURCE_SWITCH_BLOCKED_ARTIST_TOKENS = ['asablue'];
var SOURCE_SWITCH_STRICT_ARTIST_ALIASES = [
  ['周杰伦', 'jaychou', 'zhoujielun']
];
function sourceSwitchArtistParts(song) {
  if (typeof artistNameParts === 'function') return artistNameParts(song);
  var parts = [];
  if (song && Array.isArray(song.artists)) {
    song.artists.forEach(function (a) { if (a && a.name) parts.push(a.name); });
  }
  if (song && song.artist) {
    String(song.artist).split(/\s*\/\s*|\s*,\s*|\s*&\s*| feat\.? | ft\.? /i).forEach(function (name) {
      if (name && name.trim()) parts.push(name.trim());
    });
  }
  return parts.map(simpleSearchNorm).filter(Boolean);
}
function sourceSwitchPartMatches(a, b) {
  return !!(a && b && (a === b || a.indexOf(b) >= 0 || b.indexOf(a) >= 0));
}
function sourceSwitchPartsOverlap(sourceParts, candidateParts) {
  return sourceParts.some(function (sourcePart) {
    return candidateParts.some(function (candidatePart) { return sourceSwitchPartMatches(sourcePart, candidatePart); });
  });
}
function sourceSwitchSongHasBlockedArtist(song) {
  var raw = String(((song && song.name) || '') + ' ' + ((song && song.artist) || '') + ' ' + ((song && song.album) || '')).toLowerCase();
  var norm = simpleSearchNorm(raw);
  return SOURCE_SWITCH_BLOCKED_ARTIST_TOKENS.some(function (token) {
    return raw.indexOf(token) >= 0 || norm.indexOf(simpleSearchNorm(token)) >= 0;
  });
}
function sourceSwitchStrictArtistRuleForSong(song) {
  var joined = sourceSwitchArtistParts(song).join('|');
  if (!joined) return null;
  for (var i = 0; i < SOURCE_SWITCH_STRICT_ARTIST_ALIASES.length; i++) {
    var aliases = SOURCE_SWITCH_STRICT_ARTIST_ALIASES[i];
    if (aliases.some(function (alias) { return joined.indexOf(simpleSearchNorm(alias)) >= 0; })) return aliases;
  }
  return null;
}
function sourceSwitchCandidateHasUnexpectedArtist(sourceParts, candidateParts) {
  if (!sourceParts.length || !candidateParts.length) return false;
  return candidateParts.some(function (candidatePart) {
    return !sourceParts.some(function (sourcePart) { return sourceSwitchPartMatches(sourcePart, candidatePart); });
  });
}
function sourceCandidateRejectReason(source, candidate, provider) {
  if (!source || !candidate) return 'no_source';
  var sourceTitle = simpleSearchNorm(source.name || source.title || '');
  var candidateTitle = simpleSearchNorm(candidate.name || candidate.title || '');
  if (!sourceTitle || !candidateTitle || sourceTitle !== candidateTitle) return 'title_mismatch';
  if (sourceSwitchSongHasBlockedArtist(candidate)) return 'blocked_artist';
  var raw = String(((candidate && candidate.name) || '') + ' ' + ((candidate && candidate.artist) || '') + ' ' + ((candidate && candidate.album) || '')).toLowerCase();
  if (searchLooksLikeDerivative(raw)) return 'derivative';
  var sourceParts = sourceSwitchArtistParts(source);
  var candidateParts = sourceSwitchArtistParts(candidate);
  if (!sourceParts.length || !candidateParts.length || !sourceSwitchPartsOverlap(sourceParts, candidateParts)) return 'artist_mismatch';
  if (sourceSwitchStrictArtistRuleForSong(source) && sourceSwitchCandidateHasUnexpectedArtist(sourceParts, candidateParts)) return 'artist_extra';
  return '';
}
function controlSourceIssueLabel(issue) {
  if (issue === 'blocked_artist' || issue === 'derivative') return searchPanelText('search_cover_disabled');
  if (issue === 'artist_mismatch' || issue === 'artist_extra') return searchPanelText('search_non_original');
  return searchPanelText('search_no_official_source');
}
var SEARCH_ORIGINAL_ARTIST_HINTS = [
  { titles: ['日落大道'], artists: ['梁博'] },
  { titles: ['beautyandabeat', 'beauty and a beat'], artists: ['justin bieber', 'nicki minaj'] }
];
function searchPopularityScore(song, sourceIndex) {
  var hot = Number(song && (song.popularity || song.hot || song.heat || song.hotScore || song.score || song.playCount || song.playcount || song.listenCount || song.rankScore || 0));
  var score = 0;
  if (isFinite(hot) && hot > 0) {
    score += hot <= 100 ? Math.min(12, hot / 8) : Math.min(14, Math.log(hot + 1) * 1.2);
  }
  // Every provider maps a missing rank differently (often to zero), so the
  // actual response position is the only comparable, stable tie-breaker.
  score += Math.max(0, 12 - Math.max(0, Number(sourceIndex) || 0) * 0.55);
  return score;
}
function searchCanonicalSongKey(song) {
  var title = simpleSearchNorm(song && song.name);
  var artists = sourceSwitchArtistParts(song).slice(0, 3).sort();
  if (!title || !artists.length) return '';
  var version = searchVersionSignature(((song && song.name) || '') + ' ' + ((song && song.album) || '')) || 'studio';
  return title + '|' + artists.join('/') + '|' + version;
}
function scoreSongSearchResult(song, q, sourceIndex) {
  var nq = simpleSearchNorm(q);
  var name = simpleSearchNorm(song && song.name);
  var artist = simpleSearchNorm(song && song.artist);
  var album = simpleSearchNorm(song && song.album);
  var raw = String(((song && song.name) || '') + ' ' + ((song && song.artist) || '') + ' ' + ((song && song.album) || '')).toLowerCase();
  var tokens = searchQueryTokens(q);
  var coverage = searchTokenCoverage(tokens, song);
  var queryVersion = searchVersionSignature(q);
  var songVersion = searchVersionSignature(raw);
  var artistMentioned = searchMentionsKnownArtist(q, song && song.artist);
  var score = 0;
  if (name === nq) score += 170;
  else if (name && nq && nq.indexOf(name) >= 0) score += 112;
  else if (name && nq && name.indexOf(nq) === 0) score += 82;
  else if (name && nq && name.indexOf(nq) >= 0) score += 58;
  if (artistMentioned || (artist && nq && nq.indexOf(artist) >= 0)) score += 88;
  else if (artist && nq && artist.indexOf(nq) >= 0) score += 32;
  if (album && nq && (album === nq || nq.indexOf(album) >= 0)) score += 12;
  if (coverage.total) {
    score += coverage.titleMatched * 34 + coverage.artistMatched * 26;
    if (coverage.matched === coverage.total) score += 54;
    else score -= (coverage.total - coverage.matched) * 46;
  }
  if (queryVersion) {
    score += songVersion === queryVersion ? 64 : -72;
  } else if (songVersion) {
    score -= 46;
  } else if (searchLooksLikeDerivative(raw)) {
    score -= 34;
  }
  score += searchPopularityScore(song, sourceIndex);
  if (song && song.playable === false) score -= 6;
  return score;
}
function mergeSongSearchResults(neteaseSongs, qqSongs, kugouSongs, qishuiSongs, spotifySongs, applemusicSongs, limit, q) {
  var out = [];
  var providerSeen = {};
  var canonicalSeen = {};
  function push(song, sourceIndex) {
    if (!song || !song.name) return;
    var key = songProviderKey(song) + ':' + (song.mid || song.id || (song.name + '|' + song.artist));
    if (providerSeen[key]) return;
    providerSeen[key] = true;
    song._searchScore = scoreSongSearchResult(song, q, sourceIndex);
    var canonicalKey = searchCanonicalSongKey(song);
    if (canonicalKey && canonicalSeen[canonicalKey] != null) {
      var existingIndex = canonicalSeen[canonicalKey];
      if ((song._searchScore || 0) > (out[existingIndex]._searchScore || 0)) out[existingIndex] = song;
      return;
    }
    if (canonicalKey) canonicalSeen[canonicalKey] = out.length;
    out.push(song);
  }
  (neteaseSongs || []).forEach(function (song, i) { push(song, i); });
  (qqSongs || []).forEach(function (song, i) { push(song, i); });
  (kugouSongs || []).forEach(function (song, i) { push(song, i); });
  (qishuiSongs || []).forEach(function (song, i) { push(song, i); });
  (spotifySongs || []).forEach(function (song, i) { push(song, i); });
  (applemusicSongs || []).forEach(function (song, i) { push(song, i); });
  out.sort(function (a, b) { return (b._searchScore || 0) - (a._searchScore || 0); });
  return out.slice(0, limit);
}
function searchProviderPagesHaveMore(providerPages) {
  return Object.keys(providerPages || {}).some(function (provider) {
    return !!(providerPages[provider] && providerPages[provider].hasMore);
  });
}
function mergeUniqueSearchSongPools(existing, incoming) {
  var out = [];
  var providerSeen = {};
  var canonicalSeen = {};
  function push(song) {
    if (!song || !song.name || out.length >= MUSIC_SEARCH_MAX_RESULTS) return;
    var providerKey = songProviderKey(song) + ':' + (song.mid || song.id || (song.name + '|' + song.artist));
    var canonicalKey = searchCanonicalSongKey(song);
    if (providerSeen[providerKey] || (canonicalKey && canonicalSeen[canonicalKey])) return;
    providerSeen[providerKey] = true;
    if (canonicalKey) canonicalSeen[canonicalKey] = true;
    out.push(song);
  }
  (existing || []).forEach(push);
  (incoming || []).forEach(push);
  return out;
}
async function fetchMusicSearchResults(q, mode, previousPages, onPartial) {
  searchProviderNotice = '';
  var providers = activeSearchProvidersForMode(mode);
  if (!providers.length) {
    searchProviderNotice = searchProviderLoginNotice(mode);
    return { songs: [], providerPages: {}, hasMore: false };
  }
  previousPages = previousPages && typeof previousPages === 'object' ? previousPages : null;
  var providerPages = {};
  Object.keys(previousPages || {}).forEach(function (provider) {
    providerPages[provider] = Object.assign({}, previousPages[provider]);
  });
  var pageLimitByProvider = { netease: 18, qq: 12, kugou: 12, qishui: 12, spotify: 10, applemusic: 10 };
  var fetchProviders = providers.filter(function (provider) {
    return !previousPages || !previousPages[provider] || previousPages[provider].hasMore;
  });
  var songsByProvider = { netease: [], qq: [], kugou: [], qishui: [], spotify: [], applemusic: [] };
  function mergedSongs() {
    return mergeSongSearchResults(
      songsByProvider.netease,
      songsByProvider.qq,
      songsByProvider.kugou,
      songsByProvider.qishui,
      songsByProvider.spotify,
      songsByProvider.applemusic,
      MUSIC_SEARCH_MAX_RESULTS,
      q
    );
  }
  function ingest(entry) {
    var provider = entry.provider;
    if (entry.error) {
      console.warn(controlSourceProviderTitle(provider) + ' search failed:', entry.error);
      providerPages[provider] = Object.assign({}, providerPages[provider] || {}, { hasMore: false, failed: true });
      return;
    }
    var body = entry.body || {};
    var songs = Array.isArray(body.songs) ? body.songs : [];
    var offset = entry.offset;
    var requestedLimit = entry.requestedLimit;
    var nextOffset = Number(body.nextOffset);
    if (!isFinite(nextOffset) || nextOffset <= offset) nextOffset = offset + songs.length;
    var hasMore = body.hasMore === true;
    if (body.hasMore == null) hasMore = songs.length >= requestedLimit;
    if (!songs.length || nextOffset <= offset) hasMore = false;
    providerPages[provider] = {
      offset: offset,
      limit: Number(body.limit) || requestedLimit,
      nextOffset: nextOffset,
      hasMore: hasMore,
      total: Number(body.total) || 0,
      failed: false
    };
    songsByProvider[provider] = songs;
    if (body.message && !songs.length && !searchProviderNotice) searchProviderNotice = body.message;
  }
  // 各平台各自结算、各自上报：「全部」不再等最后一个慢平台才出第一条结果。
  // 同一个平台超时就按失败处理，整页也就不会永远停在"搜索中"。
  // Every provider settles and reports on its own, so "All" paints the first answer instead of
  // waiting for the slowest platform; a provider that times out is simply marked failed.
  var tasks = fetchProviders.map(function (provider) {
    var previous = previousPages && previousPages[provider];
    var offset = previous ? Math.max(0, Number(previous.nextOffset) || 0) : 0;
    var limit = pageLimitByProvider[provider] || 12;
    return apiJson(searchProviderUrl(provider, q, limit, offset), { timeoutMs: SEARCH_PROVIDER_TIMEOUT_MS })
      .then(function (value) {
        return { provider: provider, offset: offset, requestedLimit: limit, body: value || {} };
      }, function (error) {
        return { provider: provider, offset: offset, requestedLimit: limit, error: error };
      })
      .then(function (entry) {
        ingest(entry);
        if (typeof onPartial === 'function') {
          try {
            onPartial({ songs: mergedSongs(), providerPages: providerPages, hasMore: searchProviderPagesHaveMore(providerPages) });
          } catch (err) {
            console.warn('[SearchPartial]', err);
          }
        }
        return entry;
      });
  });
  await Promise.all(tasks);
  var songs = mergedSongs();
  return { songs: songs, providerPages: providerPages, hasMore: searchProviderPagesHaveMore(providerPages) };
}
function searchSongResultHtml(s, i) {
    var vipTag = songVipTagHtml(s);
    var sourceTag = songSourceTagHtml(s);
    var sourceClass = songProviderKey(s) + '-source';
    var thumb = songCoverSrc(s, 80);
    var imgTag = thumb
      ? '<img src="' + thumb + '" alt="" loading="lazy" data-on-error="this.style.opacity=0.2">'
      : '<div style="width:40px;height:40px;border-radius:6px;background:rgba(255,255,255,0.06);flex-shrink:0"></div>';
    return '<div class="search-result ' + sourceClass + '">' +
      '<div style="display:flex;align-items:center;gap:12px;flex:1;min-width:0" data-on-click="playSearchResult(' + i + ')">' +
      imgTag +
      '<div class="search-result-info">' +
      '<div class="search-result-title">' + escHtml(s.name) + sourceTag + vipTag + '</div>' +
      '<div class="search-result-meta">' + searchResultMetaHtml(s, i) + '</div>' +
      '</div>' +
      '</div>' +
      '<button class="song-action-btn' + (isSongLiked(s) ? ' liked' : '') + '" data-like-index="' + i + '" title="' + (isSongLiked(s) ? searchPanelText('track_unheart') : searchPanelText('track_heart_like')) + '" data-on-click="event.stopPropagation();toggleLikeSearchResult(' + i + ')">' + heartIconSvg() + '</button>' +
      searchPanelText('search_collect_btn_html') + i + ')">' + playlistPlusIconSvg() + '</button>' +
      '<button class="add-btn" title="' + escHtml(searchPanelText('next_play', '下一首播放')) + '" data-on-click="event.stopPropagation();queueSearchResult(' + i + ')">+</button>' +
      '</div>';
}
// 搜索结果原本是「只增不减」：首屏 18 条，滚到底再追加 14 条，最多累积到 180 行、
// 约 1600 个元素常驻 DOM，滚过去的行永远不回收。这里改成定高窗口渲染：只渲染当前可见
// 区间 ± overscan，上下用 spacer 撑出总高度，滚动时按 scrollTop 重算区间。
// 与歌单那几套虚拟表的区别：搜索结果是自己滚（#search-results 自身 overflow-y:auto），
// 不需要「外层滚动容器 - 列表容器 BCR」那套偏移换算。
// Results used to be append-only: 18 on first paint, +14 whenever you hit the bottom, up to 180
// rows (~1600 elements) that stayed in the DOM forever. This renders a fixed-height window
// instead — only the visible range ± overscan, with spacers carrying the total height.
// Unlike the playlist virtual tables, #search-results scrolls itself, so no outer-scroller offset
// arithmetic is needed.
function searchResultVirtualWindow() {
  var total = searchMusicRenderState.visibleCount;
  var step = searchResultRowStep > 20 ? searchResultRowStep : SEARCH_RESULT_ROW_STEP;
  var scrollTop = Math.max(0, Number($results && $results.scrollTop) || 0);
  var measured = Math.max(0, Number($results && $results.clientHeight) || 0);
  var viewport = measured > 0 ? measured : SEARCH_RESULT_FALLBACK_VIEWPORT;
  var needed = Math.ceil(viewport / step) + SEARCH_RESULT_OVERSCAN * 2;
  var start = Math.max(0, Math.floor(scrollTop / step) - SEARCH_RESULT_OVERSCAN);
  var end = Math.min(total, start + needed);
  if (end - start < needed) start = Math.max(0, end - needed);
  return {
    start: start,
    end: end,
    top: start * step,
    bottom: Math.max(0, (total - end) * step),
    total: total,
    step: step
  };
}
function measureSearchResultRowStep() {
  if (!$results) return;
  var rows = $results.querySelectorAll('.search-result');
  if (rows.length >= 2) {
    var delta = rows[1].offsetTop - rows[0].offsetTop;
    if (delta > 20 && Math.abs(delta - searchResultRowStep) > 0.5) searchResultRowStep = delta;
  } else if (rows.length === 1) {
    var single = rows[0].offsetHeight;
    if (single > 20 && Math.abs(single - searchResultRowStep) > 0.5) searchResultRowStep = single;
  }
}
function renderSearchResultWindow(force) {
  if (!searchResultVirtualActive || !$results) return;
  var win = searchResultVirtualWindow();
  var key = searchMusicRenderState.key;
  if (!force
    && searchResultVirtualRange.key === key
    && searchResultVirtualRange.start === win.start
    && searchResultVirtualRange.end === win.end) {
    return;
  }
  searchResultVirtualRange = { start: win.start, end: win.end, key: key };
  var songs = searchMusicRenderState.songs;
  var html = '';
  if (win.top > 0) html += '<div class="search-result-virtual-spacer" style="height:' + win.top + 'px"></div>';
  for (var i = win.start; i < win.end; i++) html += searchSongResultHtml(songs[i], i);
  if (win.bottom > 0) html += '<div class="search-result-virtual-spacer" style="height:' + win.bottom + 'px"></div>';
  html += searchLoadMoreSentinelHtml();
  $results.innerHTML = html;
  syncLikeStatusForSongs(songs.slice(win.start, win.end));
  observeSearchLoadMoreSentinel();
  measureSearchResultRowStep();
}
function bindSearchResultVirtualScroll() {
  if (searchResultVirtualBound || !$results) return;
  searchResultVirtualBound = true;
  $results.addEventListener('scroll', function () {
    if (!searchResultVirtualActive) return;
    if (searchResultVirtualFrame) return;
    searchResultVirtualFrame = requestAnimationFrame(function () {
      searchResultVirtualFrame = 0;
      renderSearchResultWindow(false);
    });
  }, { passive: true });
}
function searchLoadMoreSentinelHtml() {
  var remaining = Math.max(0, searchMusicRenderState.songs.length - searchMusicRenderState.visibleCount);
  if (!remaining && !searchMusicRenderState.remoteHasMore && !searchMusicRenderState.loadingMore) return '';
  var label = searchMusicRenderState.loadingMore
    ? searchPanelText('search_loading_more')
    : (remaining ? (searchPanelText('search_scroll_remaining_prefix') + remaining + searchPanelText('dash_track_count_suffix')) : searchPanelText('search_scroll_more'));
  return '<div class="search-empty search-load-more" data-search-load-more="1" role="status">' + label + '</div>';
}
function refreshSearchLoadMoreSentinel() {
  disconnectSearchLoadMoreObserver();
  var sentinel = $results && $results.querySelector('[data-search-load-more]');
  if (sentinel) sentinel.remove();
  var html = searchLoadMoreSentinelHtml();
  if (html && $results) $results.insertAdjacentHTML('beforeend', html);
  observeSearchLoadMoreSentinel();
}
function observeSearchLoadMoreSentinel() {
  disconnectSearchLoadMoreObserver();
  var sentinel = $results && $results.querySelector('[data-search-load-more]');
  if (!sentinel || !window.IntersectionObserver) return;
  var expectedKey = searchMusicRenderState.key;
  searchLoadMoreObserver = new IntersectionObserver(function (entries) {
    if (entries.some(function (entry) { return entry.isIntersecting; })) appendNextSearchResults(expectedKey);
  }, { root: $results, rootMargin: '0px 0px 96px 0px', threshold: 0.01 });
  searchLoadMoreObserver.observe(sentinel);
}
async function loadNextMusicSearchPage(expectedKey) {
  if (!expectedKey || expectedKey !== searchMusicRenderState.key || expectedKey !== searchLastResultQuery) return false;
  if (searchMusicRenderState.loadingMore || !searchMusicRenderState.remoteHasMore) return false;
  if (searchMusicRenderState.songs.length >= MUSIC_SEARCH_MAX_RESULTS) {
    searchMusicRenderState.remoteHasMore = false;
    refreshSearchLoadMoreSentinel();
    return false;
  }
  searchMusicRenderState.loadingMore = true;
  refreshSearchLoadMoreSentinel();
  var requestSeq = searchRequestSeq;
  var q = searchMusicRenderState.query;
  var mode = searchMusicRenderState.mode;
  try {
    var page = await fetchMusicSearchResults(q, mode, searchMusicRenderState.providerPages);
    if (requestSeq !== searchRequestSeq || expectedKey !== searchMusicRenderState.key || expectedKey !== searchLastResultQuery || searchMode !== mode || $input.value.trim() !== q) return false;
    var before = searchMusicRenderState.songs.length;
    var merged = mergeUniqueSearchSongPools(searchMusicRenderState.songs, page.songs || []);
    searchMusicRenderState.providerPages = page.providerPages || {};
    searchMusicRenderState.songs = merged;
    playlist = merged;
    searchMusicRenderState.remoteHasMore = !!page.hasMore && merged.length < MUSIC_SEARCH_MAX_RESULTS;
    if (merged.length === before) searchMusicRenderState.remoteHasMore = false;
    searchMusicRenderState.loadingMore = false;
    if (merged.length > before) return appendNextSearchResults(expectedKey);
    refreshSearchLoadMoreSentinel();
    return false;
  } catch (err) {
    console.warn('[SearchLoadMore]', err);
    if (expectedKey === searchMusicRenderState.key) {
      searchMusicRenderState.loadingMore = false;
      searchMusicRenderState.remoteHasMore = false;
      refreshSearchLoadMoreSentinel();
    }
    return false;
  }
}
function appendNextSearchResults(expectedKey) {
  expectedKey = expectedKey || searchMusicRenderState.key;
  if (!expectedKey || expectedKey !== searchMusicRenderState.key || expectedKey !== searchLastResultQuery) return false;
  if (searchMusicRenderState.appending || searchMusicRenderState.loadingMore) return false;
  if (searchMusicRenderState.visibleCount >= searchMusicRenderState.songs.length) {
    if (searchMusicRenderState.remoteHasMore) {
      loadNextMusicSearchPage(expectedKey);
      return true;
    }
    refreshSearchLoadMoreSentinel();
    return false;
  }
  searchMusicRenderState.appending = true;
  disconnectSearchLoadMoreObserver();
  requestAnimationFrame(function () {
    if (expectedKey !== searchMusicRenderState.key || expectedKey !== searchLastResultQuery) {
      searchMusicRenderState.appending = false;
      return;
    }
    var start = searchMusicRenderState.visibleCount;
    var end = Math.min(searchMusicRenderState.songs.length, start + MUSIC_SEARCH_APPEND_BATCH);
    searchMusicRenderState.visibleCount = end;
    searchMusicRenderState.appending = false;
    if (searchResultVirtualActive) {
      // 虚拟化之后不再往 DOM 里插行：只抬高可见上限，再按当前滚动位置重算窗口。
      // Nothing is inserted into the DOM any more; raise the ceiling and re-window in place.
      renderSearchResultWindow(true);
      return;
    }
    var html = '';
    for (var i = start; i < end; i++) html += searchSongResultHtml(searchMusicRenderState.songs[i], i);
    var sentinel = $results.querySelector('[data-search-load-more]');
    if (sentinel) sentinel.insertAdjacentHTML('beforebegin', html);
    else $results.insertAdjacentHTML('beforeend', html);
    syncLikeStatusForSongs(searchMusicRenderState.songs.slice(start, end));
    refreshSearchLoadMoreSentinel();
  });
  return true;
}
function renderSongSearchResults(songs) {
  setSearchHistorySurface(false);
  var plan = pendingSearchProviderPages || {};
  resetSearchMusicRenderState();
  playlist = Array.isArray(songs) ? songs : [];
  searchMusicRenderState.key = plan.key || searchLastResultQuery || searchResultKey($input && $input.value, searchMode);
  searchMusicRenderState.query = plan.query || String($input && $input.value || '').trim();
  searchMusicRenderState.mode = plan.mode || searchMode;
  searchMusicRenderState.providerPages = plan.providerPages || {};
  searchMusicRenderState.remoteHasMore = !!plan.hasMore;
  searchMusicRenderState.songs = playlist;
  searchMusicRenderState.visibleCount = Math.min(playlist.length, MUSIC_SEARCH_INITIAL_VISIBLE);
  searchResultVirtualActive = true;
  searchResultRowStep = SEARCH_RESULT_ROW_STEP;
  searchResultVirtualRange = { start: -1, end: -1, key: '' };
  bindSearchResultVirtualScroll();
  // 先挂 .show：#search-results 的高度来自 .show 规则，没它 clientHeight 为 0，窗口就只算 overscan。
  // Show first: the height comes from the .show rule, without it clientHeight is 0 and the window
  // would collapse to the overscan rows only.
  $results.classList.add('show');
  if ($results.scrollTop) $results.scrollTop = 0;
  renderSearchResultWindow(true);
  // 布局稳定后再按真实视口算一次窗口（首帧 clientHeight 是 0，用的是兜底视口）。
  // Re-window once the layout has settled; the first pass ran on the fallback viewport because
  // clientHeight was still 0.
  var settledKey = searchMusicRenderState.key;
  requestAnimationFrame(function () {
    if (!searchResultVirtualActive || searchMusicRenderState.key !== settledKey) return;
    renderSearchResultWindow(true);
  });
  if (window.gsap) animateListItems($results, '.search-result', { x: 0, y: 6, stagger: 0.012, duration: 0.18, limit: 18 });
}

async function doSearch(q, opts) {
  opts = opts || {};
  q = String(q || '').trim();
  if (!q) {
    if (!renderSearchHistory() && searchMode === 'podcast') loadPodcastHot();
    return;
  }
  if (searchMode === 'podcast') {
    doPodcastSearch(q);
    return;
  }
  var requestSeq = ++searchRequestSeq;
  disconnectSearchLoadMoreObserver();
  setSearchHistorySurface(false);
  var mode = searchMode;
  // 先立刻给个"在搜"的画面：以前这里直接清空等结果，切页签之后区块是空的，
  // 页签也跟着消失，用户除了干等没有别的动作可做。
  // Paint the "searching" state immediately: this used to clear the panel and wait, leaving an
  // empty block and a vanished tab bar with nothing to click.
  setSearchBusy(true);
  if ($results) {
    $results.innerHTML = searchPanelText('search_searching_quote_prefix_html') + escHtml(q) + searchQuoteClose() + '…</div>';
    $results.classList.add('show');
  }
  var painted = 0;
  try {
    var searchData = await fetchMusicSearchResults(q, mode, null, function (partial) {
      if (requestSeq !== searchRequestSeq || searchMode !== mode || $input.value.trim() !== q) return;
      if (!partial.songs.length) return;
      // 用户已经在翻结果了就不再重建列表：那会把滚动位置拽回顶部、动画重放一遍。
      // Once the user has scrolled, stop rebuilding: it would snap the list back to the top.
      if (painted && $results.scrollTop > 0) return;
      painted = partial.songs.length;
      var partialKey = searchResultKey(q, mode);
      searchLastResultQuery = partialKey;
      pendingSearchProviderPages = {
        key: partialKey,
        query: q,
        mode: mode,
        providerPages: partial.providerPages || {},
        hasMore: !!partial.hasMore
      };
      renderSongSearchResults(partial.songs);
    });
    var songs = searchData && Array.isArray(searchData.songs) ? searchData.songs : [];
    if (requestSeq !== searchRequestSeq || searchMode !== mode || $input.value.trim() !== q) return;
    if (!songs.length) {
      resetSearchMusicRenderState();
      playlist = [];
      searchLastResultQuery = '';
      $results.innerHTML = '<div class="search-empty">' + escHtml(searchProviderNotice || searchPanelText('search_no_results')) + '</div>';
      $results.classList.add('show');
      return;
    }
    searchLastResultQuery = searchResultKey(q, mode);
    rememberSearchQuery(q);
    pendingSearchProviderPages = {
      key: searchLastResultQuery,
      query: q,
      mode: mode,
      providerPages: searchData.providerPages || {},
      hasMore: !!searchData.hasMore
    };
    if (painted && songs.length <= painted) {
      // 收尾时没有新平台加入：保留已经画好的那批，只把分页状态补上。
      // Nothing new arrived by the end, so keep what is already on screen and just update paging.
      playlist = songs;
      searchMusicRenderState.songs = songs;
      searchMusicRenderState.providerPages = searchData.providerPages || {};
      searchMusicRenderState.remoteHasMore = !!searchData.hasMore && songs.length < MUSIC_SEARCH_MAX_RESULTS;
      refreshSearchLoadMoreSentinel();
    } else {
      renderSongSearchResults(songs);
    }
    if (opts.autoPlayFirst) playSearchResult(0);
  } catch (err) {
    console.error('Search:', err);
    if (requestSeq === searchRequestSeq) {
      resetSearchMusicRenderState();
      playlist = [];
      searchLastResultQuery = '';
      $results.innerHTML = searchPanelText('search_failed_html');
      $results.classList.add('show');
    }
  } finally {
    // 只有最后一个请求能关掉忙碌态：被后来者顶掉的请求不许把页签收回去。
    // Only the latest request may clear the busy flag; a superseded one must not hide the tabs.
    if (requestSeq === searchRequestSeq) setSearchBusy(false);
  }
}

// ============================================================
//  音频上下文 & 频谱分析

// 搜索占位里的收尾引号：台湾/香港是「」的后半，其余语言是弯引号。
// Closing quote for the "searching for ..." placeholder.
function searchQuoteClose() {
  var i18n = (typeof window !== 'undefined' && window.MineradioI18n) || null;
  return i18n && typeof i18n.quoteClose === 'function' ? i18n.quoteClose() : '\u201D';
}
