// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function playlistPanelText(key, fallback, params) {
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
function animateListItems(container, selector, opts) {
  if (!container || !window.gsap) return;
  opts = opts || {};
  var items = Array.prototype.slice.call(container.querySelectorAll(selector));
  if (!items.length) return;
  var limit = opts.limit || 18;
  var targets = items.slice(0, limit);
  window.gsap.killTweensOf(targets);
  window.gsap.fromTo(targets, {
    autoAlpha: 0,
    y: opts.y == null ? 8 : opts.y,
    x: opts.x == null ? -6 : opts.x
  }, {
    autoAlpha: 1,
    y: 0,
    x: 0,
    duration: opts.duration || 0.22,
    stagger: opts.stagger || 0.012,
    ease: opts.ease || 'power2.out',
    force3D: true,
    overwrite: true
  });
}
// 头部卡片固定，列表在 #playlist-panel-body 里单独滚动：以前直接拿面板当滚动容器的调用，
// 统一从这里取节点，面板自身不再滚动。
function playlistPanelScrollEl() {
  return document.getElementById('playlist-panel-body') || document.getElementById('playlist-panel');
}
function smoothScrollToItem(scroller, item, opts) {
  if (!scroller || !item) return;
  opts = opts || {};
  // offsetTop 是相对 offsetParent 的，滚动容器换成内层 body 后会被算进头部卡片的高度；
  // 改用两者矩形之差，滚动容器换到哪里都成立。
  var itemTop = item.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
  var target = itemTop - Math.max(0, (scroller.clientHeight - item.offsetHeight) * (opts.align == null ? 0.42 : opts.align));
  target = Math.max(0, Math.min(target, Math.max(0, scroller.scrollHeight - scroller.clientHeight)));
  if (window.gsap) {
    if (typeof scroller.__syncSmoothWheelTarget === 'function') scroller.__syncSmoothWheelTarget(target);
    window.gsap.killTweensOf(scroller);
    window.gsap.to(scroller, { scrollTop: target, duration: opts.duration || 0.30, ease: opts.ease || 'power2.out', overwrite: true });
  } else if (scroller.scrollTo) {
    scroller.scrollTo({ top: target, behavior: 'smooth' });
  } else {
    scroller.scrollTop = target;
  }
}
function bindSmoothWheelScroll(scroller) {
  if (!scroller || scroller.__smoothWheelBound) return;
  scroller.__smoothWheelBound = true;
  var targetTop = scroller.scrollTop;
  var tween = null;
  scroller.__syncSmoothWheelTarget = function (top) {
    if (tween) {
      tween.kill();
      tween = null;
    }
    targetTop = isFinite(top) ? top : scroller.scrollTop;
  };
  scroller.addEventListener('wheel', function (e) {
    if (!window.gsap || e.ctrlKey) return;
    var max = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    if (max <= 0 || Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
    var delta = e.deltaY;
    if (e.deltaMode === 1) delta *= 18;
    else if (e.deltaMode === 2) delta *= scroller.clientHeight;
    var current = tween ? targetTop : scroller.scrollTop;
    var next = Math.max(0, Math.min(max, current + delta));
    if (next === current && ((delta < 0 && scroller.scrollTop <= 0) || (delta > 0 && scroller.scrollTop >= max - 1))) {
      targetTop = scroller.scrollTop;
      return;
    }
    e.preventDefault();
    targetTop = next;
    if (tween) tween.kill();
    tween = window.gsap.to(scroller, {
      scrollTop: targetTop,
      duration: 0.24,
      ease: 'power2.out',
      overwrite: true,
      onComplete: function () {
        tween = null;
        targetTop = scroller.scrollTop;
      }
    });
  }, { passive: false });
  scroller.addEventListener('scroll', function () {
    if (!tween) targetTop = scroller.scrollTop;
  }, { passive: true });
}
function bindSmoothQueueScrolling() {
  if (smoothWheelScrollBound) return;
  smoothWheelScrollBound = true;
  [
    'mini-queue-list',
    'search-results',
    'fx-panel',
    'playlist-panel-body',
    'track-detail-body'
  ].forEach(function (id) {
    bindSmoothWheelScroll(document.getElementById(id));
  });
}
function animateVisiblePanelList(listEl, selector, scroller, activeSelector, opts) {
  if (!listEl) return;
  opts = opts || {};
  requestAnimationFrame(function () {
    animateListItems(listEl, selector, { x: -8, y: 6, stagger: 0.01, duration: 0.20, limit: 16 });
    var active = activeSelector ? listEl.querySelector(activeSelector) : null;
    if (active && scroller && opts.scrollActive !== false) smoothScrollToItem(scroller, active, { duration: 0.32 });
  });
}
function miniQueueSkeleton() {
  return '<div class="mini-queue-skeleton"></div><div class="mini-queue-skeleton"></div><div class="mini-queue-skeleton"></div>';
}
function queueHydrationExpectedTotal() {
  var loaded = playQueue && playQueue.length || 0;
  if (!queueHydrationState || queueHydrationState.queueRef !== playQueue) return loaded;
  if (!queueHydrationState.active && !queueHydrationState.loading && !queueHydrationState.error) return loaded;
  return Math.max(loaded, Number(queueHydrationState.total) || 0);
}
function queueHydrationFooterHtml(compact) {
  if (!queueHydrationState || queueHydrationState.queueRef !== playQueue) return '';
  var loaded = playQueue.length;
  var total = queueHydrationExpectedTotal();
  if (!queueHydrationState.active && !queueHydrationState.error && (!total || loaded >= total)) return '';
  var label = queueHydrationState.error
    ? (playlistPanelText('pshell_interrupted_prepared') + loaded + (total ? '/' + total : ''))
    : (queueHydrationState.loading
      ? (playlistPanelText('pshell_loading_next') + loaded + (total ? '/' + total : ''))
      : (playlistPanelText('pshell_prepared') + loaded + (total ? '/' + total : '') + playlistPanelText('pshell_continue_hint')));
  var retry = queueHydrationState.error
    ? playlistPanelText('pshell_retry_btn')
    : (queueHydrationState.active && !queueHydrationState.loading
      ? playlistPanelText('pshell_load_more_btn')
      : '');
  return '<div class="queue-hydration-status' + (compact ? ' compact' : '') + '">' +
    '<span class="queue-hydration-spinner' + (queueHydrationState.loading ? ' spinning' : '') + '"></span>' +
    '<span>' + label + '</span>' + retry + '</div>';
}
function togglePlaylistPanel(force) {
  var el = document.getElementById('playlist-panel');
  if (force === false) el.classList.remove('show');
  else if (force === true) el.classList.add('show');
  else el.classList.toggle('show');
  if (el.classList.contains('show')) {
    markPlaylistPanelMotion(el, playlistPanelMotionMs('open'));
    var runPlaylistOpenAnimation = shouldAnimatePlaylistPanelOpen(el);
    scheduleUiWarmTask(function () {
      flushDeferredQueuePanel('playlist-panel-open');
      preparePlaylistPanelTabOnOpen(el);
      if (runPlaylistOpenAnimation) animatePlaylistPanelCurrentTab(el, { scrollActive: false });
    }, 180);
  }
}
function closePlaylistPanelSoft(reason) {
  var panel = document.getElementById('playlist-panel');
  if (!panel || playlistPanelPinned) return false;
  if (!panel.classList.contains('peek') && !panel.classList.contains('show')) return false;
  if (peekTimers.pl) { clearTimeout(peekTimers.pl); peekTimers.pl = null; }
  if (typeof resetSecondaryPlaylistEdgeGuard === 'function') resetSecondaryPlaylistEdgeGuard();
  panel.classList.add('playlist-panel-closing');
  panel.classList.remove('peek', 'show');
  markPlaylistPanelMotion(panel, playlistPanelMotionMs('close'));
  setTimeout(function () { panel.classList.remove('playlist-panel-closing'); }, playlistPanelMotionMs('close') + 80);
  return true;
}
function applyPlaylistPanelPinState(openPanel) {
  var panel = document.getElementById('playlist-panel');
  var btn = document.getElementById('playlist-pin-btn');
  if (panel) {
    panel.classList.toggle('pinned', !!playlistPanelPinned);
    if (playlistPanelPinned || openPanel) {
      panel.dataset.preserveTabOnOpen = '1';
      setPeek(panel, true, 'pl');
    }
  }
  if (btn) {
    btn.classList.toggle('active', !!playlistPanelPinned);
    btn.title = playlistPanelPinned ? playlistPanelText('pshell_unpin') : playlistPanelText('btn_pin_queue', '常开歌单');
  }
}
function setPlaylistPanelPinned(on, silent) {
  playlistPanelPinned = !!on;
  saveBooleanPreference(PLAYLIST_PANEL_PIN_STORE_KEY, playlistPanelPinned);
  applyPlaylistPanelPinState(playlistPanelPinned);
  if (!silent) showToast(playlistPanelPinned ? playlistPanelText('pshell_pinned') : playlistPanelText('pshell_autohide_restored'));
}
function togglePlaylistPanelPinned() {
  setPlaylistPanelPinned(!playlistPanelPinned);
}
function scrollPlaylistPanelToCurrent() {
  var panel = document.getElementById('playlist-panel');
  var scroller = playlistPanelScrollEl();
  var list = document.getElementById('queue-list');
  if (!panel || !scroller || !list || queueViewTab !== 'queue') return;
  var now = performance.now();
  if (panel.__lastCurrentScrollAt && now - panel.__lastCurrentScrollAt < 650) return;
  panel.__lastCurrentScrollAt = now;
  requestAnimationFrame(function () {
    renderQueuePanel({ animate: false, scrollCurrent: true });
    smoothScrollToItem(scroller, list.querySelector('.queue-item.now'), { duration: 0.28, align: 0.34 });
  });
}
function animatePlaylistPanelCurrentTab(panel, opts) {
  opts = opts || {};
  panel = panel || document.getElementById('playlist-panel');
  var scroller = playlistPanelScrollEl();
  if (queueViewTab === 'queue') {
    animateVisiblePanelList(document.getElementById('queue-list'), '.queue-item', scroller, '.queue-item.now', { scrollActive: opts.scrollActive !== false });
  } else if (queueViewTab === 'playlists') {
    animateVisiblePanelList(document.getElementById('pl-list'), '.pl-card', scroller);
  } else {
    animateVisiblePanelList(document.getElementById('podcast-list'), '.pl-card', scroller);
  }
}
function preparePlaylistPanelTabOnOpen(panel) {
  var preserve = !!(panel && panel.dataset && panel.dataset.preserveTabOnOpen === '1');
  if (preserve && panel.dataset) {
    delete panel.dataset.preserveTabOnOpen;
  } else if (!playQueue.length && queueViewTab === 'queue') {
    switchPlaylistTab('playlists', { save: false, animate: false, refresh: false });
  }
  if (queueViewTab === 'queue') scrollPlaylistPanelToCurrent();
  else if (queueViewTab === 'playlists' || queueViewTab === 'podcasts') refreshUserPlaylists();
}
function switchPlaylistTab(tab, opts) {
  opts = opts || {};
  // 换分栏时多选所依附的列表已经不在眼前，留着勾选只会让人误以为它还在生效。
  // Switching tabs hides the list the selection belonged to; keeping it would look like it still applies.
  if (typeof playlistMultiExit === 'function') playlistMultiExit();
  // 排序菜单属于「当前队列」页签；切到歌单/播客时收起，避免浮层留在新列表上方。
  if (typeof closeQueueSortMenu === 'function') closeQueueSortMenu(false);
  tab = normalizePlaylistPanelTab(tab);
  queueViewTab = tab;
  if (opts.save !== false) savePlaylistPanelTabPreference(tab);
  var queueTab = document.getElementById('tab-queue');
  var playlistTab = document.getElementById('tab-pl');
  if (queueTab) queueTab.classList.toggle('active', tab === 'queue');
  if (playlistTab) playlistTab.classList.toggle('active', tab === 'playlists');
  var podcastTab = document.getElementById('tab-podcast');
  if (podcastTab) podcastTab.classList.toggle('active', tab === 'podcasts');
  var queuePane = document.getElementById('queue-pane');
  var playlistPane = document.getElementById('pl-pane');
  if (queuePane) queuePane.style.display = tab === 'queue' ? '' : 'none';
  if (playlistPane) playlistPane.style.display = tab === 'playlists' ? '' : 'none';
  var podcastPane = document.getElementById('podcast-pane');
  if (podcastPane) podcastPane.style.display = tab === 'podcasts' ? '' : 'none';
  // 工具条也在滚动区外面，不跟着 pane 一起切；它只显示当前页签那一块。
  var toolbars = {
    queue: document.getElementById('queue-toolbar'),
    playlists: document.getElementById('pl-toolbar'),
    podcasts: document.getElementById('podcast-toolbar')
  };
  Object.keys(toolbars).forEach(function (key) {
    if (toolbars[key]) toolbars[key].style.display = key === tab ? '' : 'none';
  });
  // 搜索行和工具条一样挂在滚动区外面，不会跟着 pane 的 display 一起切，得自己收。
  var queueSearchRow = document.getElementById('queue-search');
  if (queueSearchRow) queueSearchRow.style.display = tab === 'queue' ? '' : 'none';
  var plSearchRow = document.getElementById('pl-search');
  if (plSearchRow) plSearchRow.style.display = tab === 'playlists' ? '' : 'none';
  var podcastSearchRow = document.getElementById('podcast-search');
  if (podcastSearchRow) podcastSearchRow.style.display = tab === 'podcasts' ? '' : 'none';
  // 三个页签各有自己的搜索框（常驻 DOM，只是切显隐），切页签时把输入值与清除按钮的
  // has-value 状态同步一次，避免隐藏期间被程序改过值后显隐/内容对不上。
  var queueSearchInput = document.getElementById('queue-search-input');
  if (queueSearchInput && typeof syncQueueSearchInputs === 'function') syncQueueSearchInputs(null, queueSearchInput.value);
  var plSearchInput = document.getElementById('pl-search-input');
  if (plSearchInput) togglePanelSearchClearState('pl-search', plSearchInput.value.trim());
  var podcastSearchInput = document.getElementById('podcast-search-input');
  if (podcastSearchInput && typeof syncPodcastSearchInputs === 'function') syncPodcastSearchInputs(null, podcastSearchInput.value);
  // 平台切换器只属于「我的歌单」页签：它挂在 sticky 区里，不会被上面那几行 display 一起切掉，
  // 所以离开这个页签时要自己收起来。
  // The provider switcher belongs to the playlists tab; it sits in the sticky block, which the
  // display toggles above do not cover, so it has to be hidden on its own.
  if (typeof renderPlaylistProviderTabs === 'function') renderPlaylistProviderTabs(null);
  // 播客面板有自己的平台切换器；refresh:false 不会走 refreshUserPlaylists，切换器会停在上一次
  // 的平台列表上，所以这里单独重画一次。
  if (tab === 'podcasts' && opts.refresh === false
    && typeof renderMyPodcastCollections === 'function') {
    renderMyPodcastCollections({ animate: false });
  }
  if ((tab === 'playlists' || tab === 'podcasts') && opts.refresh !== false) refreshUserPlaylists();
  if (opts.animate !== false) animatePlaylistPanelCurrentTab(document.getElementById('playlist-panel'));
  // 队列信息条：切到队列页签时刷新并重启 10s 计时，切走时把计时停掉。
  if (typeof refreshQueueSummaryBar === 'function') refreshQueueSummaryBar();
}
function setMiniQueueOpen(open) {
  miniQueueOpen = !!open;
  var pop = document.getElementById('mini-queue-popover');
  var btn = document.getElementById('mini-queue-btn');
  if (pop) pop.classList.toggle('show', miniQueueOpen);
  if (btn) btn.classList.toggle('active', miniQueueOpen);
  if (miniQueueOpen) {
    var seq = ++miniQueueRenderSeq;
    requestAnimationFrame(function () {
      if (seq !== miniQueueRenderSeq || !miniQueueOpen) return;
      renderMiniQueuePanel({ animate: true, scrollCurrent: true });
    });
    revealBottomControls(1300);
  }
}
function toggleMiniQueue(e) {
  if (e) { e.preventDefault(); e.stopPropagation(); }
  setMiniQueueOpen(!miniQueueOpen);
}
function closeMiniQueue() {
  setMiniQueueOpen(false);
}
function openPlaylistPanelTab(tab, preserve) {
  tab = normalizePlaylistPanelTab(tab);
  var panel = document.getElementById('playlist-panel');
  if (panel && panel.dataset && preserve !== false) panel.dataset.preserveTabOnOpen = '1';
  switchPlaylistTab(tab);
  setPeek(panel, true, 'pl');
}
function renderMiniQueuePanel(opts) {
  opts = opts || {};
  var $list = document.getElementById('mini-queue-list');
  var $count = document.getElementById('mini-queue-count');
  if (!$list || !$count) return;
  var total = playQueue.length;
  var expectedTotal = queueHydrationExpectedTotal();
  var indexMap = queueSearchIndices();
  var shown = indexMap ? indexMap.length : total;
  if (total && indexMap) {
    // 搜索时写成「匹配 / 总数」，与 hydration 的「已载入 / 总数」是同一读法。
    $count.textContent = shown + '/' + total + playlistPanelText('dash_track_count_suffix');
  } else {
    $count.textContent = total ? ((expectedTotal > total ? (total + '/' + expectedTotal) : total) + playlistPanelText('dash_track_count_suffix') + (currentIdx >= 0 ? playlistPanelText('pshell_now_playing') + (currentIdx + 1) : '')) : playlistPanelText('home_0_tracks');
  }
  if (!miniQueueOpen && !opts.animate && !opts.scrollCurrent) return;
  if (!total) {
    $list.innerHTML = '<div class="mini-queue-empty">' + escHtml(playlistPanelText('queue_empty', '队列为空，先搜索或打开歌单')) + '</div>';
    return;
  }
  if (!shown) {
    $list.innerHTML = '<div class="mini-queue-empty">' + escHtml(playlistPanelText('pl_search_no_match', '没有匹配的歌曲')) + '</div>';
    return;
  }
  var scrollIndex = -1;
  if (opts.scrollCurrent && currentIdx >= 0) {
    scrollIndex = indexMap ? indexMap.indexOf(currentIdx) : currentIdx;
  }
  var windowInfo = queuePanelVirtualWindow($list, $list, shown, true, scrollIndex);
  var visibleSongs = [];
  for (var vi = windowInfo.start; vi < windowInfo.end; vi++) {
    visibleSongs.push(playQueue[indexMap ? indexMap[vi] : vi]);
  }
  $list.innerHTML = queueVirtualSpacerHtml(windowInfo.top) + visibleSongs.map(function (song, localIndex) {
    var i = indexMap ? indexMap[windowInfo.start + localIndex] : windowInfo.start + localIndex;
    var thumb = songCoverSrc(song, 60);
    var imgTag = thumb ? '<img src="' + thumb + '" alt="" loading="lazy" decoding="async" data-on-error="this.style.opacity=0.2">' : '<div class="mini-queue-cover"></div>';
    return '<div class="mini-queue-item' + (i === currentIdx ? ' now' : '') + '" data-queue-index="' + i + '" data-on-click="if(window.__mineradioSuppressReorderClick)return;playQueueAt(' + i + ')">' +
      imgTag +
      '<div class="mini-queue-info"><div class="mini-queue-name">' + escHtml(song.name) + '</div><div class="mini-queue-sub">' + escHtml(song.artist || '') + '</div></div>' +
      '<button class="mini-queue-remove mini-queue-next" data-on-click="event.stopPropagation();queueIndexNext(' + i + ')" title="' + escHtml(playlistPanelText('next_play', '下一首播放')) + playlistPanelText('pshell_down_button') +
      '<button class="mini-queue-remove" data-on-click="event.stopPropagation();removeFromQueue(' + i + ')" title="' + escHtml(playlistPanelText('remove', '移除')) + '">×</button>' +
      '</div>';
  }).join('') + queueVirtualSpacerHtml(windowInfo.bottom) + (indexMap ? '' : queueHydrationFooterHtml(true));
  if (opts.animate || opts.scrollCurrent) {
    requestAnimationFrame(function () {
      if (opts.animate) animateListItems($list, '.mini-queue-item', { x: 0, y: 6, stagger: 0.01, duration: 0.20, limit: 16 });
      if (opts.scrollCurrent) smoothScrollToItem($list, $list.querySelector('.mini-queue-item.now'), { duration: 0.30, align: 0.42 });
    });
  }
}
var panelReorderState = { timer: 0, active: false, pointerId: null, suppressClickUntil: 0 };
var reorderLongPressMs = 520;
var reorderMoveCancelPx = 9;
function clearPanelReorderClasses() {
  document.body.classList.remove('panel-reordering');
  Array.prototype.forEach.call(document.querySelectorAll('.reorder-pressing,.is-reordering,.is-reordering-list'), function (node) {
    node.classList.remove('reorder-pressing', 'is-reordering', 'is-reordering-list');
  });
}
function markPanelReorderSuppressed(ms) {
  panelReorderState.suppressClickUntil = performance.now() + (ms || 420);
  window.__mineradioSuppressReorderClick = true;
  setTimeout(function () {
    if (performance.now() >= panelReorderState.suppressClickUntil) window.__mineradioSuppressReorderClick = false;
  }, ms || 420);
}
function panelReorderClickSuppressed() {
  return performance.now() < (panelReorderState.suppressClickUntil || 0);
}
function cancelPanelReorder(markSuppress) {
  if (panelReorderState.timer) clearTimeout(panelReorderState.timer);
  if (markSuppress && panelReorderState.active && panelReorderState.kind === 'queue' && typeof saveLastPlaybackSnapshot === 'function') {
    saveLastPlaybackSnapshot(true, 'queue-reorder-final');
  }
  if (markSuppress && panelReorderState.active) markPanelReorderSuppressed(520);
  clearPanelReorderClasses();
  panelReorderState.timer = 0;
  panelReorderState.active = false;
  panelReorderState.pointerId = null;
}
function panelReorderBlockedTarget(target) {
  return !!(target && target.closest && target.closest('button,a,input,textarea,select,[data-pl-page],[data-pl-provider],[data-pl-detail-play],[data-pl-detail-artist],[data-pl-detail-row],.pl-inline-detail'));
}
function panelReorderHitFromTarget(target) {
  if (!target || !target.closest || panelReorderBlockedTarget(target)) return null;
  // 多选态下长按拖动与「点行切换勾选」会互相打架，直接停用拖拽排序。
  // Multi-select and long-press reorder fight over the same gesture, so reorder is off while selecting.
  if (typeof playlistMultiState !== 'undefined' && playlistMultiState && playlistMultiState.active) return null;
  var queueItem = target.closest('.queue-item[data-queue-index],.mini-queue-item[data-queue-index]');
  if (queueItem) {
    var queueRoot = queueItem.closest('#queue-list,#mini-queue-list');
    if (!queueRoot) return null;
    var queueIndex = Number(queueItem.getAttribute('data-queue-index'));
    if (!isFinite(queueIndex)) return null;
    return { kind: 'queue', item: queueItem, rootId: queueRoot.id, index: queueIndex, provider: '' };
  }
  var card = target.closest('.pl-card[data-playlist-index]');
  if (card && card.closest('#pl-list')) {
    var playlistIndex = Number(card.getAttribute('data-playlist-index'));
    if (!isFinite(playlistIndex) || playlistIndex < 0) return null;
    return {
      kind: 'playlist',
      item: card,
      rootId: 'pl-list',
      index: playlistIndex,
      provider: card.getAttribute('data-playlist-provider') || ''
    };
  }
  return null;
}
function panelReorderHitAtPoint(x, y, state) {
  var el = document.elementFromPoint(x, y);
  var hit = panelReorderHitFromTarget(el);
  if (!hit || !state || hit.kind !== state.kind || hit.rootId !== state.rootId) return null;
  if (state.kind === 'playlist' && state.provider && hit.provider !== state.provider) return null;
  return hit;
}
function markPanelReorderItem(state) {
  if (!state || !state.rootId) return;
  requestAnimationFrame(function () {
    var root = document.getElementById(state.rootId);
    if (!root) return;
    root.classList.add('is-reordering-list');
    var attr = state.kind === 'playlist' ? 'data-playlist-index' : 'data-queue-index';
    var item = root.querySelector('[' + attr + '="' + state.currentIndex + '"]');
    if (item) item.classList.add('is-reordering');
  });
}
function bindLongPressPanelReorder() {
  if (document.__mineradioPanelReorderBound) return;
  document.__mineradioPanelReorderBound = true;
  document.addEventListener('click', function (e) {
    if (!panelReorderClickSuppressed()) return;
    if (!e.target || !e.target.closest || !e.target.closest('#queue-list,#mini-queue-list,#pl-list')) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
  document.addEventListener('pointerdown', function (e) {
    if (e.button != null && e.button !== 0) return;
    var hit = panelReorderHitFromTarget(e.target);
    if (!hit) return;
    cancelPanelReorder(false);
    panelReorderState = {
      timer: 0,
      active: false,
      pointerId: e.pointerId,
      kind: hit.kind,
      rootId: hit.rootId,
      provider: hit.provider,
      startX: e.clientX,
      startY: e.clientY,
      currentIndex: hit.index,
      suppressClickUntil: panelReorderState.suppressClickUntil || 0
    };
    hit.item.classList.add('reorder-pressing');
    panelReorderState.timer = setTimeout(function () {
      if (panelReorderState.pointerId !== e.pointerId) return;
      panelReorderState.active = true;
      document.body.classList.add('panel-reordering');
      markPanelReorderItem(panelReorderState);
      if (typeof markRenderInteraction === 'function') markRenderInteraction('panel-reorder', 900);
    }, reorderLongPressMs);
  }, true);
  document.addEventListener('pointermove', function (e) {
    if (panelReorderState.pointerId == null || e.pointerId !== panelReorderState.pointerId) return;
    var dx = e.clientX - panelReorderState.startX;
    var dy = e.clientY - panelReorderState.startY;
    if (!panelReorderState.active) {
      if (Math.sqrt(dx * dx + dy * dy) > reorderMoveCancelPx) cancelPanelReorder(false);
      return;
    }
    e.preventDefault();
    e.stopImmediatePropagation();
    if (typeof markRenderInteraction === 'function') markRenderInteraction('panel-reorder', 900);
    var hit = panelReorderHitAtPoint(e.clientX, e.clientY, panelReorderState);
    if (!hit || hit.index === panelReorderState.currentIndex) return;
    var moved = panelReorderState.kind === 'queue'
      ? (typeof moveQueueIndex === 'function' && moveQueueIndex(panelReorderState.currentIndex, hit.index, { rebuildShelf: true, renderPanel: true, persistSnapshot: false }))
      : (typeof moveUserPlaylistIndex === 'function' && moveUserPlaylistIndex(panelReorderState.currentIndex, hit.index, { rebuildShelf: true, renderPanel: true }));
    if (!moved) return;
    panelReorderState.currentIndex = hit.index;
    clearPanelReorderClasses();
    document.body.classList.add('panel-reordering');
    markPanelReorderItem(panelReorderState);
  }, { capture: true, passive: false });
  document.addEventListener('pointerup', function (e) {
    if (panelReorderState.pointerId == null || e.pointerId !== panelReorderState.pointerId) return;
    cancelPanelReorder(true);
  }, true);
  document.addEventListener('pointercancel', function (e) {
    if (panelReorderState.pointerId == null || e.pointerId !== panelReorderState.pointerId) return;
    cancelPanelReorder(false);
  }, true);
}
document.addEventListener('click', function (e) {
  if (miniQueueOpen && !(e.target && e.target.closest && e.target.closest('#bottom-bar'))) closeMiniQueue();
});
bindSmoothQueueScrolling();
// 这两个 helper 在后面的模块里（02-playlist-detail / 08-account）：整包拼接靠跨文件提升本来就
// 能调到，分文件注入时此刻还不存在，于是推到 boot 阶段再绑——绑的是滚动懒渲染与弹窗背景关闭，
// 早一帧晚一帧没有区别。
// These helpers live in later modules. Concatenation hoists them into reach; under split they do not
// exist yet, so they are bound at boot — they only wire lazy scrolling and backdrop closing, where
// one frame makes no difference.
if (typeof bindPlaylistPanelLazyRender === 'function') bindPlaylistPanelLazyRender();
else if (typeof window.__mineradioDefer === 'function') window.__mineradioDefer(function () { bindPlaylistPanelLazyRender(); });
bindLongPressPanelReorder();
if (typeof bindModalBackdropClose === 'function') bindModalBackdropClose();
else if (typeof window.__mineradioDefer === 'function') window.__mineradioDefer(function () { bindModalBackdropClose(); });
// ---- 面板搜索 -------------------------------------------------------------
// 队列有两处入口（左栏「当前队列」与底部迷你队列），看的是同一个 playQueue，所以共用
// 同一个过滤词；各搜各的只会让人以为两个队列的内容不一样。
// 过滤只作用在「显示」上：列表里取的仍是 playQueue 的真实下标，最终写回
// data-queue-index 的也是真实下标，播放 / 删除 / 拖动排序全部照旧。
var queueSearchQuery = '';
var playlistSearchQuery = '';
var podcastSearchQuery = '';

function normalizePanelSearch(value) {
  return String(value == null ? '' : value).trim().toLowerCase();
}

function panelSearchHit(text, query) {
  if (!query) return true;
  return String(text == null ? '' : text).toLowerCase().indexOf(query) >= 0;
}

// 返回 null 表示不过滤 —— 调用方据此走原来的整份渲染路径。
function queueSearchIndices() {
  if (!queueSearchQuery) return null;
  var out = [];
  for (var i = 0; i < playQueue.length; i++) {
    var song = playQueue[i];
    if (panelSearchHit(song && song.name, queueSearchQuery)
      || panelSearchHit(song && song.artist, queueSearchQuery)
      || panelSearchHit(song && song.album, queueSearchQuery)) out.push(i);
  }
  return out;
}

function togglePanelSearchClearState(id, hasValue) {
  var box = document.getElementById(id);
  if (box) box.classList.toggle('has-value', !!hasValue);
}

// 左栏与迷你弹层是两个输入框、一个状态：回填时跳过正在输入的那个，否则光标会跳。
function syncQueueSearchInputs(sourceEl, rawValue) {
  var nodes = document.querySelectorAll('[data-queue-search]');
  for (var i = 0; i < nodes.length; i++) {
    if (nodes[i] === sourceEl) continue;
    if (nodes[i].value !== rawValue) nodes[i].value = rawValue;
  }
  togglePanelSearchClearState('queue-search', rawValue.trim());
}

function setQueueSearch(value, sourceEl) {
  var raw = String(value == null ? '' : value);
  var next = normalizePanelSearch(raw);
  syncQueueSearchInputs(sourceEl, raw);
  if (next === queueSearchQuery) return;
  queueSearchQuery = next;
  var scroller = playlistPanelScrollEl();
  if (scroller) scroller.scrollTop = 0;
  // 行数变了，上一帧排的虚拟窗口已经作废，别让 rAF 里的旧窗口把新列表盖回去。
  queuePanelVirtualState.raf = 0;
  renderQueuePanel({ animate: false, scrollCurrent: false });
  renderMiniQueuePanel({ animate: false, scrollCurrent: false });
}

function setPlaylistSearch(value, sourceEl) {
  var raw = String(value == null ? '' : value);
  var next = normalizePanelSearch(raw);
  var input = document.getElementById('pl-search-input');
  if (input && input !== sourceEl && input.value !== raw) input.value = raw;
  togglePanelSearchClearState('pl-search', raw.trim());
  if (next === playlistSearchQuery) return;
  playlistSearchQuery = next;
  var scroller = playlistPanelScrollEl();
  if (scroller) scroller.scrollTop = 0;
  if (typeof renderUserPlaylistsList === 'function') renderUserPlaylistsList({ animate: false });
}

// 播客搜索只有一个输入框，沿用队列那套「输入框常驻 + 清除按钮 has-value」的同步方式。
function syncPodcastSearchInputs(sourceEl, rawValue) {
  var nodes = document.querySelectorAll('[data-podcast-search]');
  for (var i = 0; i < nodes.length; i++) {
    if (nodes[i] === sourceEl) continue;
    if (nodes[i].value !== rawValue) nodes[i].value = rawValue;
  }
  togglePanelSearchClearState('podcast-search', rawValue.trim());
}

function setPodcastSearch(value, sourceEl) {
  var raw = String(value == null ? '' : value);
  var next = normalizePanelSearch(raw);
  syncPodcastSearchInputs(sourceEl, raw);
  if (next === podcastSearchQuery) return;
  podcastSearchQuery = next;
  var scroller = playlistPanelScrollEl();
  if (scroller) scroller.scrollTop = 0;
  // 只重画本地列表，不重新请求：过滤发生在 renderMyPodcastCollections 内。
  if (typeof renderMyPodcastCollections === 'function') renderMyPodcastCollections({ animate: false });
}

// ============================================================
//  队列增强（P0-3）：页签小结 / 排序菜单 / 播放时刷新
// ============================================================
// 页签小结与排序按钮是静态 HTML（#playlist-panel-tools 内，顺序为 动作行 → 小结 → 搜索框 → 列表）：
// 小结只保留一段 meta 细字，按 queueViewTab 切内容（队列：共 N 首 · 总时长；歌单：共 N 个歌单；
// 播客：共 N 个播客），并由 refreshQueueSummaryBar() 挪到当前页签的动作行与搜索框之间；
// 排序按钮点开的是挂到 body 的毛玻璃菜单 #queue-sort-menu
// （默认 / 标题 / 歌手 / 时长 / 随机；默认即恢复歌单原始顺序，随机即打乱当前队列），选中后走 sortQueueBy。
// 样式在 public/css/queue-extras.css。
var QUEUE_SUMMARY_REFRESH_MS = 10000;
var queueSummaryTimerId = 0;
var queueSummaryPlaybackEventsBound = false;
var queueSummaryVisibilityObserverBound = false;
var QUEUE_SORT_OPTIONS = [
  { mode: 'default', key: 'queue_sort_default', fallback: '默认' },
  { mode: 'title', key: 'queue_sort_title', fallback: '标题' },
  { mode: 'artist', key: 'queue_sort_artist', fallback: '歌手' },
  { mode: 'duration', key: 'queue_sort_duration', fallback: '时长' },
  { mode: 'random', key: 'queue_sort_random', fallback: '随机' }
];
var queueSortMenuEl = null;
var queueSortMenuOpen = false;
var queueSortMenuListenersBound = false;

function queueSummaryFormatDuration(ms) {
  var totalSec = Math.round(Math.max(0, Number(ms) || 0) / 1000);
  var h = Math.floor(totalSec / 3600);
  var m = Math.floor((totalSec % 3600) / 60);
  if (h > 0) {
    if (m > 0) return playlistPanelText('queue_summary_duration_hm', '{h} 小时 {m} 分', { h: h, m: m });
    return playlistPanelText('queue_summary_duration_h', '{h} 小时', { h: h });
  }
  return playlistPanelText('queue_summary_duration_m', '{m} 分钟', { m: m });
}
function queueSummaryStats() {
  var stats = { totalMs: 0, known: 0, count: Array.isArray(playQueue) ? playQueue.length : 0 };
  if (!Array.isArray(playQueue)) return stats;
  for (var i = 0; i < playQueue.length; i++) {
    var ms = typeof queueSortDurationMs === 'function' ? queueSortDurationMs(playQueue[i]) : 0;
    if (ms > 0) {
      stats.known += 1;
      stats.totalMs += ms;
    }
  }
  return stats;
}
function isQueuePaneVisibleForSummary() {
  var panel = document.getElementById('playlist-panel');
  var pane = document.getElementById('queue-pane');
  if (!panel || !pane) return false;
  if (pane.style.display === 'none') return false;
  if (typeof queueViewTab !== 'undefined' && queueViewTab !== 'queue') return false;
  return panel.classList.contains('show') || panel.classList.contains('peek') || panel.classList.contains('pinned');
}
// 方案书要求面板收起时把 10s 定时器停掉：只在信息条真正可见时才排下一次 setTimeout，
// 任何一次 refresh（渲染、切页签、播放事件）都会重建排程；收起后到点自然停住，重开再续上。
function scheduleQueueSummaryRefresh() {
  if (queueSummaryTimerId) clearTimeout(queueSummaryTimerId);
  queueSummaryTimerId = 0;
  if (!Array.isArray(playQueue) || !playQueue.length) return;
  if (!isQueuePaneVisibleForSummary()) return;
  queueSummaryTimerId = setTimeout(function () {
    queueSummaryTimerId = 0;
    if (isQueuePaneVisibleForSummary()) refreshQueueSummaryBar();
  }, QUEUE_SUMMARY_REFRESH_MS);
}
function normalizeQueueSortMode(mode) {
  var m = String(mode || '');
  if (m === 'default') return 'default';
  for (var i = 0; i < QUEUE_SORT_OPTIONS.length; i++) {
    if (QUEUE_SORT_OPTIONS[i].mode === m) return m;
  }
  // 空/未知（含队列从未排过序时 queueSortMode 的 ''）一律视为「默认」状态。
  return 'default';
}
function queueSortModeText(mode) {
  mode = normalizeQueueSortMode(mode);
  for (var i = 0; i < QUEUE_SORT_OPTIONS.length; i++) {
    if (QUEUE_SORT_OPTIONS[i].mode === mode) {
      return playlistPanelText(QUEUE_SORT_OPTIONS[i].key, QUEUE_SORT_OPTIONS[i].fallback);
    }
  }
  return playlistPanelText('queue_sort_default', '默认');
}
function ensureQueueSortMenu() {
  if (queueSortMenuEl && queueSortMenuEl.isConnected) return queueSortMenuEl;
  var existing = document.getElementById('queue-sort-menu');
  if (existing) {
    queueSortMenuEl = existing;
    return queueSortMenuEl;
  }
  if (!document.body) return null;
  var menu = document.createElement('div');
  menu.id = 'queue-sort-menu';
  menu.className = 'queue-sort-menu';
  menu.setAttribute('role', 'listbox');
  menu.hidden = true;
  menu.innerHTML = QUEUE_SORT_OPTIONS.map(function (opt) {
    return '<button type="button" class="queue-sort-item" role="option" data-queue-sort-mode="' + opt.mode + '" aria-selected="false">'
      + '<span class="queue-sort-dot" aria-hidden="true"></span>'
      + '<span class="queue-sort-item-label"></span></button>';
  }).join('');
  menu.addEventListener('click', function (ev) {
    var item = ev.target && ev.target.closest ? ev.target.closest('[data-queue-sort-mode]') : null;
    if (!item) return;
    if (ev.preventDefault) ev.preventDefault();
    if (ev.stopPropagation) ev.stopPropagation();
    chooseQueueSortMode(item.getAttribute('data-queue-sort-mode'));
  });
  menu.addEventListener('keydown', function (ev) {
    if (!ev) return;
    if (ev.key === 'Escape') {
      if (ev.preventDefault) ev.preventDefault();
      closeQueueSortMenu(true);
      return;
    }
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      if (ev.preventDefault) ev.preventDefault();
      var items = Array.prototype.slice.call(menu.querySelectorAll('[data-queue-sort-mode]'));
      if (!items.length) return;
      var idx = items.indexOf(document.activeElement);
      var nextIdx = ev.key === 'ArrowDown' ? (idx + 1) % items.length : (idx <= 0 ? items.length - 1 : idx - 1);
      items[nextIdx].focus();
    }
  });
  document.body.appendChild(menu);
  queueSortMenuEl = menu;
  return menu;
}
function refreshQueueSortMenuLabels() {
  var menu = ensureQueueSortMenu();
  if (!menu) return;
  var activeMode = normalizeQueueSortMode(typeof queueSortMode === 'string' ? queueSortMode : '');
  menu.setAttribute('aria-label', playlistPanelText('queue_sort_label', '排序'));
  Array.prototype.forEach.call(menu.querySelectorAll('[data-queue-sort-mode]'), function (item) {
    var mode = item.getAttribute('data-queue-sort-mode');
    var label = item.querySelector('.queue-sort-item-label');
    if (label) label.textContent = queueSortModeText(mode);
    var isActive = mode === activeMode;
    item.classList.toggle('active', isActive);
    item.setAttribute('aria-selected', isActive ? 'true' : 'false');
  });
}
function positionQueueSortMenu() {
  var menu = queueSortMenuEl;
  var btn = document.getElementById('queue-sort-btn');
  if (!menu || !btn) return;
  var rect = btn.getBoundingClientRect();
  var vw = window.innerWidth || document.documentElement.clientWidth || 0;
  var vh = window.innerHeight || document.documentElement.clientHeight || 0;
  menu.style.left = '0px';
  menu.style.top = '0px';
  var mw = menu.offsetWidth || 132;
  var mh = menu.offsetHeight || 150;
  // 右对齐到排序按钮，菜单不超出面板右缘太多；视口边距 8px。
  var left = Math.round(rect.right - mw);
  if (left < 8) left = 8;
  if (vw && left + mw > vw - 8) left = Math.max(8, vw - 8 - mw);
  var top = Math.round(rect.bottom + 6);
  if (top + mh > vh - 8) {
    var above = Math.round(rect.top - 6 - mh);
    top = above >= 8 ? above : Math.max(8, vh - 8 - mh);
  }
  menu.style.left = left + 'px';
  menu.style.top = top + 'px';
}
function closeQueueSortMenu(restoreFocus) {
  if (queueSortMenuEl) queueSortMenuEl.hidden = true;
  queueSortMenuOpen = false;
  var btn = document.getElementById('queue-sort-btn');
  if (btn) btn.setAttribute('aria-expanded', 'false');
  if (restoreFocus && btn && typeof btn.focus === 'function') btn.focus();
}
function bindQueueSortMenuGlobalListeners() {
  if (queueSortMenuListenersBound) return;
  queueSortMenuListenersBound = true;
  // 点菜单外/点按钮本身（按钮自己的 click 会 switch open/close）都收起；捕获阶段先于按钮 click。
  document.addEventListener('pointerdown', function (ev) {
    if (!queueSortMenuOpen) return;
    var target = ev.target;
    if (queueSortMenuEl && target && (target === queueSortMenuEl || (queueSortMenuEl.contains && queueSortMenuEl.contains(target)))) return;
    var btn = document.getElementById('queue-sort-btn');
    if (btn && target && (target === btn || (btn.contains && btn.contains(target)))) return;
    closeQueueSortMenu(false);
  }, true);
  document.addEventListener('keydown', function (ev) {
    if (!queueSortMenuOpen || !ev) return;
    if (ev.key === 'Escape') {
      if (ev.preventDefault) ev.preventDefault();
      closeQueueSortMenu(true);
    }
  });
  window.addEventListener('resize', function () {
    if (queueSortMenuOpen) positionQueueSortMenu();
  });
  // 面板列表滚动/窗口滚动时菜单会与按钮脱节：捕获阶段收到滚动直接收起（按钮在 sticky 区不动）。
  document.addEventListener('scroll', function (ev) {
    if (!queueSortMenuOpen) return;
    var t = ev.target;
    if (queueSortMenuEl && t && (t === queueSortMenuEl || (queueSortMenuEl.contains && queueSortMenuEl.contains(t)))) return;
    closeQueueSortMenu(false);
  }, true);
}
function openQueueSortMenu(focusFirst) {
  var menu = ensureQueueSortMenu();
  if (!menu) return;
  refreshQueueSortMenuLabels();
  menu.hidden = false;
  queueSortMenuOpen = true;
  var btn = document.getElementById('queue-sort-btn');
  if (btn) btn.setAttribute('aria-expanded', 'true');
  positionQueueSortMenu();
  bindQueueSortMenuGlobalListeners();
  if (focusFirst) {
    var item = menu.querySelector('.queue-sort-item.active') || menu.querySelector('.queue-sort-item');
    if (item && typeof item.focus === 'function') item.focus();
  }
}
function toggleQueueSortMenu(ev) {
  if (ev && ev.preventDefault) ev.preventDefault();
  if (ev && ev.stopPropagation) ev.stopPropagation();
  if (queueSortMenuOpen) closeQueueSortMenu(false);
  else openQueueSortMenu(false);
}
// 选排序模式 -> sortQueueBy（它自己会刷新按钮与 toast，并落盘排序模式）；队列不足两首时 sortQueueBy
// 提前返回，这里再同步一次按钮状态，不让按钮显示一个没生效的选项。
function chooseQueueSortMode(mode) {
  closeQueueSortMenu(false);
  mode = normalizeQueueSortMode(mode);
  if (typeof sortQueueBy !== 'function') {
    updateQueueSortToolbarActive();
    return;
  }
  sortQueueBy(mode);
  updateQueueSortToolbarActive();
}
function updateQueueSortToolbarActive() {
  var btn = document.getElementById('queue-sort-btn');
  var label = document.getElementById('queue-sort-btn-label');
  var mode = normalizeQueueSortMode(typeof queueSortMode === 'string' ? queueSortMode : '');
  if (btn) {
    // 只有真的按标题/歌手/时长/随机排过序才高亮；默认状态不高亮。
    btn.classList.toggle('active', mode !== 'default');
    if (!queueSortMenuOpen) btn.setAttribute('aria-expanded', 'false');
  }
  if (label) {
    label.setAttribute('data-i18n', 'queue_sort_' + mode);
    label.textContent = queueSortModeText(mode);
  }
  refreshQueueSortMenuLabels();
}
function refreshQueueSummaryBar() {
  var bar = document.getElementById('queue-summary-bar');
  if (!bar) return;
  var meta = document.getElementById('queue-summary-meta');
  if (!meta) return;
  // 小结挂在 #playlist-panel-tools 里（不随 pane 切显隐），所以按当前页签自己换内容并换位置：
  // 队列页签显示队列统计；歌单/播客页签显示对应列表的总数（不随搜索过滤变化）。
  // 位置统一是「动作行 → 小结 → 搜索框 → 列表」：把共享的 #queue-summary-bar 插到当前页签
  // 搜索框之前，也就是对应动作行之后。switchPlaylistTab 末尾会调用本函数，
  // renderUserPlaylistsList / renderMyPodcastCollections 完成时也会调用。
  var tab = (typeof queueViewTab === 'undefined') ? 'queue' : queueViewTab;
  var onQueueTab = tab === 'queue';
  var onPlaylistsTab = tab === 'playlists';
  var onPodcastsTab = tab === 'podcasts';
  if (!onQueueTab && !onPlaylistsTab && !onPodcastsTab) {
    bar.style.display = 'none';
    bar.setAttribute('aria-hidden', 'true');
    scheduleQueueSummaryRefresh();
    return;
  }
  var summarySearchRow = document.getElementById(
    onQueueTab ? 'queue-search' : (onPlaylistsTab ? 'pl-search' : 'podcast-search')
  );
  if (summarySearchRow && summarySearchRow.parentNode) {
    if (bar.parentNode !== summarySearchRow.parentNode || bar.nextElementSibling !== summarySearchRow) {
      summarySearchRow.parentNode.insertBefore(bar, summarySearchRow);
    }
  }
  if (onQueueTab && (!Array.isArray(playQueue) || !playQueue.length)) {
    bar.style.display = 'none';
    bar.setAttribute('aria-hidden', 'true');
    scheduleQueueSummaryRefresh();
    return;
  }
  bar.style.display = '';
  bar.removeAttribute('aria-hidden');
  if (!onQueueTab) {
    var count = 0;
    var summaryKey = 'queue_summary_playlists';
    var summaryFallback = '共 {count} 个歌单';
    if (onPlaylistsTab) {
      // 总数取当前平台桶里的全部歌单（与列表同口径，但不吃搜索过滤）。
      if (typeof playlistPanelProviderBuckets === 'function' && typeof resolvePlaylistPanelActiveProvider === 'function') {
        var buckets = playlistPanelProviderBuckets();
        var available = typeof playlistPanelAvailableProviders === 'function' ? playlistPanelAvailableProviders(buckets) : [];
        var activeProvider = resolvePlaylistPanelActiveProvider(buckets, available);
        count = (buckets[activeProvider] || []).length;
      } else if (typeof playlistPanelBuildVirtualEntries === 'function') {
        var cache = playlistPanelBuildVirtualEntries();
        var entries = (cache && cache.entries) || [];
        for (var ei = 0; ei < entries.length; ei++) {
          if (entries[ei] && entries[ei].type === 'card') count += 1;
        }
      } else if (typeof userPlaylists !== 'undefined' && Array.isArray(userPlaylists)) {
        count = userPlaylists.length;
      }
    } else {
      summaryKey = 'queue_summary_podcasts';
      summaryFallback = '共 {count} 个播客';
      if (typeof myPodcastCollections !== 'undefined' && Array.isArray(myPodcastCollections)) {
        count = myPodcastCollections.length;
      }
    }
    meta.textContent = playlistPanelText(summaryKey, summaryFallback, { count: count });
    meta.title = '';
    scheduleQueueSummaryRefresh();
    return;
  }
  var stats = queueSummaryStats();
  meta.textContent = playlistPanelText('queue_summary_meta', '共 {count} 首 · 总时长 {duration}', {
    count: stats.count,
    duration: queueSummaryFormatDuration(stats.totalMs)
  });
  meta.title = stats.known < stats.count
    ? playlistPanelText('queue_summary_meta_partial_title', '已计入 {known} 首的已知时长，其余按 0 计', { known: stats.known })
    : playlistPanelText('queue_summary_meta_title', '队列歌曲总时长');
  scheduleQueueSummaryRefresh();
}
function queueSummaryOnPlaybackEvent() {
  if (isQueuePaneVisibleForSummary()) refreshQueueSummaryBar();
}
function bindQueueSummaryPlaybackEvents() {
  if (queueSummaryPlaybackEventsBound) return;
  queueSummaryPlaybackEventsBound = true;
  ['play', 'pause', 'ended', 'seeked', 'loadedmetadata', 'durationchange'].forEach(function (name) {
    // 媒体事件不冒泡，但捕获阶段仍会经过 document，所以不用改动播放器模块。
    document.addEventListener(name, queueSummaryOnPlaybackEvent, true);
  });
  document.addEventListener('visibilitychange', function () {
    if (!document.hidden && isQueuePaneVisibleForSummary()) refreshQueueSummaryBar();
  });
  window.addEventListener('focus', queueSummaryOnPlaybackEvent);
}
// 面板可能通过钉住/悬停 peek 直接加 class 打开（不一定会重新渲染队列列表），
// 所以额外盯住 #playlist-panel 的 class 与 #queue-pane 的 style：一变得可见就刷新并重启 10s 计时，
// 一收起就把计时清掉 —— 不依赖其它模块在开关面板时记得通知这里。
function bindQueueSummaryVisibilityObserver() {
  if (queueSummaryVisibilityObserverBound) return;
  if (typeof MutationObserver !== 'function') return;
  var panel = document.getElementById('playlist-panel');
  var pane = document.getElementById('queue-pane');
  if (!panel || !pane) return;
  queueSummaryVisibilityObserverBound = true;
  var observer = new MutationObserver(function () {
    if (isQueuePaneVisibleForSummary()) {
      refreshQueueSummaryBar();
    } else if (queueSummaryTimerId) {
      clearTimeout(queueSummaryTimerId);
      queueSummaryTimerId = 0;
    }
    if (!isQueuePaneVisibleForSummary() && typeof closeQueueSortMenu === 'function') {
      closeQueueSortMenu(false);
    }
  });
  observer.observe(panel, { attributes: true, attributeFilter: ['class', 'style'] });
  observer.observe(pane, { attributes: true, attributeFilter: ['style', 'class'] });
}
function ensureQueueExtrasUi() {
  updateQueueSortToolbarActive();
  refreshQueueSummaryBar();
  bindQueueSummaryPlaybackEvents();
  bindQueueSummaryVisibilityObserver();
}
if (document.getElementById('queue-list')) ensureQueueExtrasUi();
else document.addEventListener('DOMContentLoaded', ensureQueueExtrasUi);
// 语言切换后：排序按钮上的模式名、菜单项、页签小结都要按新语言重画（其它静态文案由 i18n scan 负责）。
if (typeof window !== 'undefined' && window.MineradioI18n && typeof window.MineradioI18n.onLanguageChange === 'function') {
  window.MineradioI18n.onLanguageChange(function () {
    updateQueueSortToolbarActive();
    refreshQueueSummaryBar();
  });
}

function renderQueuePanel(opts) {
  opts = opts || {};
  ensureQueueExtrasUi();
  var $ql = document.getElementById('queue-list');
  var seq = ++queueRenderSeq;
  if (!playQueue.length) {
    $ql.innerHTML = playlistPanelText('pshell_empty_html');
    renderMiniQueuePanel();
    var panel = document.getElementById('playlist-panel');
    if (panel && (panel.classList.contains('show') || panel.classList.contains('peek')) && queueViewTab === 'queue') switchPlaylistTab('playlists', { save: false });
    return;
  }
  var indexMap = queueSearchIndices();
  var total = indexMap ? indexMap.length : playQueue.length;
  if (!total) {
    $ql.innerHTML = '<div class="queue-empty">' + escHtml(playlistPanelText('pl_search_no_match', '没有匹配的歌曲')) + '</div>';
    renderMiniQueuePanel({ animate: false, scrollCurrent: false });
    return;
  }
  var panelScroller = playlistPanelScrollEl();
  // scrollCurrent 传的是「第几行」；过滤后当前曲目在列表里的位置要重新换算。
  var scrollIndex = -1;
  if (opts.scrollCurrent && currentIdx >= 0) {
    scrollIndex = indexMap ? indexMap.indexOf(currentIdx) : currentIdx;
  }
  var windowInfo = queuePanelVirtualWindow($ql, panelScroller, total, false, scrollIndex);
  var visibleSongs = [];
  for (var vi = windowInfo.start; vi < windowInfo.end; vi++) {
    visibleSongs.push(playQueue[indexMap ? indexMap[vi] : vi]);
  }
  // 多选态下每行前面插一个勾选框；勾选态由下标决定，虚拟滚动的行重建后仍能对上。
  // In multi-select a checkbox is prefixed to each row; its state comes from the row index, so a
  // rebuilt (virtualised) row still shows the right tick.
  var msQueueActive = typeof playlistMultiActiveFor === 'function' && playlistMultiActiveFor('queue');
  $ql.innerHTML = queueVirtualSpacerHtml(windowInfo.top) + visibleSongs.map(function (song, localIndex) {
    var i = indexMap ? indexMap[windowInfo.start + localIndex] : windowInfo.start + localIndex;
    var thumb = songCoverSrc(song, 60);
    var imgTag = thumb ? '<img src="' + thumb + '" alt="" loading="lazy" decoding="async" data-on-error="this.style.opacity=0.2">' : '<div style="width:38px;height:38px;border-radius:6px;background:rgba(255,255,255,.06);flex-shrink:0"></div>';
    var msCheck = msQueueActive && typeof playlistMultiCheckboxHtml === 'function' ? playlistMultiCheckboxHtml(i) : '';
    var msClass = msQueueActive && typeof playlistMultiRowClass === 'function' ? playlistMultiRowClass(i) : '';
    return '<div class="queue-item' + (i === currentIdx ? ' now' : '') + msClass + '" data-queue-index="' + i + '" data-on-click="if(window.__mineradioSuppressReorderClick)return;playQueueAt(' + i + ')">' +
      msCheck + imgTag +
      '<div class="qi-info"><div class="qi-name">' + escHtml(song.name) + '</div><div class="qi-sub"><button class="queue-artist-link" type="button" data-on-click="event.stopPropagation();openQueueArtist(' + i + ')">' + escHtml(song.artist || playlistPanelText('track_unknown_artist')) + '</button></div></div>' +
      '<div class="qi-act">' +
      '<button class="' + (isSongLiked(song) ? 'liked' : '') + '" data-on-click="event.stopPropagation();toggleLikeQueueIndex(' + i + ')" title="' + (isSongLiked(song) ? playlistPanelText('track_unheart') : playlistPanelText('track_heart_like')) + '">' + heartIconSvg() + '</button>' +
      '<button class="queue-next" data-on-click="event.stopPropagation();queueIndexNext(' + i + ')" title="' + escHtml(playlistPanelText('next_play', '下一首播放')) + playlistPanelText('pshell_down_button') +
      '<button data-on-click="event.stopPropagation();collectQueueIndex(' + i + playlistPanelText('pshell_collect_title_suffix') + playlistPlusIconSvg() + '</button>' +
      '<button data-on-click="event.stopPropagation();removeFromQueue(' + i + ')" title="' + escHtml(playlistPanelText('remove', '移除')) + '">×</button>' +
      '</div>' +
      '</div>';
  }).join('') + queueVirtualSpacerHtml(windowInfo.bottom) + (indexMap ? '' : queueHydrationFooterHtml(false));
  if (opts.animate && seq === queueRenderSeq) animateVisiblePanelList($ql, '.queue-item', playlistPanelScrollEl(), '.queue-item.now');
  renderMiniQueuePanel({ scrollCurrent: opts.scrollCurrent !== false && miniQueueOpen });
}
function playlistCatalogProviderArray(provider) {
  if (provider === 'netease') return neteasePlaylists;
  if (provider === 'qq') return qqPlaylists;
  if (provider === 'kugou') return kugouPlaylists;
  if (provider === 'qishui') return qishuiPlaylists;
  if (provider === 'spotify') return spotifyPlaylists;
  if (provider === 'applemusic') return appleMusicPlaylists;
  return [];
}
function setPlaylistCatalogProviderArray(provider, rows) {
  rows = Array.isArray(rows) ? rows : [];
  if (provider === 'netease') neteasePlaylists = rows;
  else if (provider === 'qq') qqPlaylists = rows;
  else if (provider === 'kugou') kugouPlaylists = rows;
  else if (provider === 'qishui') qishuiPlaylists = rows;
  else if (provider === 'spotify') spotifyPlaylists = rows;
  else if (provider === 'applemusic') appleMusicPlaylists = rows;
}
function playlistCatalogProviderLoggedIn(provider) {
  if (provider === 'netease') return !!loginStatus.loggedIn;
  if (provider === 'qq') return !!qqLoginStatus.loggedIn;
  if (provider === 'kugou') return !!kugouLoginStatus.loggedIn;
  if (provider === 'qishui') return !!qishuiLoginStatus.loggedIn;
  if (provider === 'spotify') return !!spotifyLoginStatus.loggedIn;
  if (provider === 'applemusic') return typeof appleMusicLoginStatus !== 'undefined' && !!appleMusicLoginStatus.loggedIn;
  return false;
}
function playlistCatalogPageUrl(provider, offset, limit) {
  offset = Math.max(0, Number(offset) || 0);
  limit = Math.max(1, Number(limit) || PLAYLIST_CATALOG_FIRST_PAGE_SIZE);
  if (provider === 'netease') return '/api/user/playlists?paged=1&limit=' + limit + '&offset=' + offset;
  if (provider === 'spotify') return '/api/spotify/user/playlists?limit=' + Math.min(500, limit) + '&offset=' + offset;
  if (provider === 'applemusic') return '/api/apple-music/playlists?limit=' + Math.min(100, limit) + '&offset=' + offset;
  if (provider === 'qq') return '/api/qq/user/playlists';
  if (provider === 'kugou') return '/api/kugou/user/playlists';
  if (provider === 'qishui') return '/api/qishui/user/playlists';
  return '';
}
function mergePlaylistCatalogRows(existing, incoming, provider) {
  var seen = Object.create(null);
  var out = [];
  (existing || []).concat(incoming || []).forEach(function (pl) {
    if (!pl) return;
    pl.provider = provider;
    pl.source = provider;
    var key = String(pl.id || '');
    if (!key || seen[key]) return;
    seen[key] = true;
    out.push(pl);
  });
  return out;
}
function rebuildUserPlaylistsFromCatalog(opts) {
  opts = opts || {};
  // 本地曲库以虚拟歌单插在最前（#462）；本地库为空时它返回 null，不占位置。
  // The local library rides along as one virtual playlist; it returns null when the library is empty.
  var merged = builtInPlaylists.concat(neteasePlaylists, qqPlaylists, kugouPlaylists, qishuiPlaylists, spotifyPlaylists, appleMusicPlaylists);
  userPlaylists = typeof withLocalLibraryPlaylist === 'function' ? withLocalLibraryPlaylist(merged) : merged;
  if (typeof applyUserPlaylistOrder === 'function') applyUserPlaylistOrder();
  playlistCatalogRevision += 1;
  renderUserPlaylistsList({ animate: !!opts.animate, reset: !!opts.reset, preserveScroll: opts.preserveScroll !== false });
  if (emptyHomeActive) renderHomeDiscover();
  scheduleShelfRebuild(opts.reason || 'playlist-catalog-page', true);
}
async function loadPlaylistCatalogProviderPage(provider, reason) {
  var root = playlistCatalogSyncState;
  var state = root.providers && root.providers[provider];
  if (!state || state.loading || !state.hasMore || !playlistCatalogProviderLoggedIn(provider)) return false;
  var token = root.token;
  var first = state.nextOffset === 0 && !state.loaded;
  var limit = first ? PLAYLIST_CATALOG_FIRST_PAGE_SIZE : PLAYLIST_CATALOG_BACKGROUND_PAGE_SIZE;
  var requestOffset = state.nextOffset;
  var url = playlistCatalogPageUrl(provider, requestOffset, limit);
  if (!url) return false;
  state.loading = true;
  try {
    var r = await apiJson(url, { timeoutMs: 15000 });
    if (playlistCatalogSyncState.token !== token) return false;
    var incoming = (r && r.playlists || []).map(function (pl) { pl.provider = provider; pl.source = provider; return pl; });
    if (r && r.error && !incoming.length) {
      // 上游的「登录已过期」和「这一次没取到」必须分开：前者重试也没用，只能引导重新登录。
      // 酷狗把 token 过期报成 status 0 + error_code 20017/20018，服务端会翻成 authExpired。
      // An upstream "session expired" is not a transient miss: retrying is pointless and the
      // only fix is signing in again. KuGou reports it as status 0 + error_code 20017/20018,
      // which the server turns into authExpired.
      var pageError = new Error(r.message || r.error);
      pageError.authExpired = !!r.authExpired;
      throw pageError;
    }
    var current = first ? [] : playlistCatalogProviderArray(provider);
    var merged = mergePlaylistCatalogRows(current, incoming, provider);
    setPlaylistCatalogProviderArray(provider, merged);
    state.loaded = merged.length;
    state.total = Math.max(state.loaded, Number(r && r.total) || 0);
    state.nextOffset = r && r.nextOffset != null ? Math.max(0, Number(r.nextOffset) || 0) : (requestOffset + incoming.length);
    var supportsPaging = provider === 'netease' || provider === 'spotify' || provider === 'applemusic';
    state.hasMore = supportsPaging ? !!(r && r.hasMore) : false;
    if (state.total && state.nextOffset >= state.total) state.hasMore = false;
    if (!incoming.length) state.hasMore = false;
    state.error = (r && r.error) || '';
    state.authExpired = false;
    rebuildUserPlaylistsFromCatalog({ animate: first && isPlaylistPanelVisibleForRender(), reset: first, preserveScroll: !first, reason: reason || 'playlist-catalog-page' });
    refreshPlaylistCatalogErrorState();
    // Apple 的卡片没有 trackCount 属性，列表先出来，计数随后单独一批补（不阻塞、不排队）。
    if (provider === 'applemusic') scheduleAppleMusicTrackCountFill();
    return incoming.length > 0;
  } catch (e) {
    if (playlistCatalogSyncState.token !== token) return false;
    console.warn('[PlaylistCatalogPage]', provider, e);
    if (typeof logEvent === 'function') {
      logEvent('playlist', 'catalog-page-failed', {
        provider: provider, message: String((e && e.message) || e || '').slice(0, 240),
      }, 'warn');
    }
    state.error = e && e.message || 'PLAYLIST_CATALOG_PAGE_FAILED';
    state.authExpired = !!(e && e.authExpired);
    state.hasMore = false;
    // 一条都没取到的平台（首屏失败）不占常驻状态行，只给一次短提示：
    // 手上有行的平台失败才是真的「部分失败」，那种情况下面会常驻并给重试。
    // A platform with zero rows keeps no permanent row — one short notice is enough. Only a
    // failure on top of already-loaded rows is a real "partial load", and that one is sticky.
    if (!Number(state.loaded)) playlistCatalogSyncState.noticeUntil = Date.now() + PLAYLIST_CATALOG_NOTICE_MS;
    refreshPlaylistCatalogErrorState();
    if (userPlaylists.length) renderUserPlaylistsList({ preserveScroll: true });
    return false;
  } finally {
    if (playlistCatalogSyncState.token === token) state.loading = false;
  }
}
// 状态行里的错误是**派生**的，不再「一次失败记一辈子」。
// 每次有新页码回来就重算一遍，任何平台恢复正常都会让提示自动消失 —— 之前那个
// `playlistCatalogSyncState.error` 只在强制刷新时重置，于是后台某一页超时之后，
// 哪怕所有歌单都加载完了，「部分歌单载入失败」也一直挂在列表底部。
// The error row is DERIVED, never remembered: it is recomputed on every page result, so a
// platform that recovers clears it by itself. The old `playlistCatalogSyncState.error` was
// only reset on a forced refresh, which is why one timed-out background page left
// "部分歌单载入失败" pinned under a fully loaded list forever.
// 歌单卡片上的「N 首」：列表响应里不带，Apple 需要单独读一次 `playlistTrackCount`。
// 🔴 这件事绝不能跟列表请求一起做 —— companion 是串行的，计数一慢就会把下一次打开歌单堵死。
// 这里只在列表渲染完之后、**一次一批**地补，并且全局只允许一个在飞。
// Track counts are filled after the list is on screen, one batch at a time, never in the list call.
var appleMusicCountFillBusy = false;
var appleMusicCountFillTimer = 0;
function scheduleAppleMusicTrackCountFill() {
  // 列表刚出来时通道还在忙别的：等一会儿再问，而且只问一小批（companion 是串行的，
  // 计数会直接拖慢随后打开歌单/播放）。
  if (appleMusicCountFillTimer) clearTimeout(appleMusicCountFillTimer);
  appleMusicCountFillTimer = setTimeout(runAppleMusicTrackCountFill, 2000);
}
function runAppleMusicTrackCountFill() {
  appleMusicCountFillTimer = 0;
  if (appleMusicCountFillBusy || playlistCatalogSyncState.loading) return;
  var rows = (appleMusicPlaylists || []).filter(function (pl) {
    return pl && /^p\.[A-Za-z0-9._-]{1,198}$/.test(String(pl.id || '')) && !(Number(pl.trackCount) > 0);
  }).slice(0, 4);
  if (!rows.length) return;
  var ids = rows.map(function (pl) { return pl.id; }).join(',');
  var token = playlistCatalogSyncState.token;
  appleMusicCountFillBusy = true;
  apiJson('/api/apple-music/playlist/counts?ids=' + encodeURIComponent(ids), { timeoutMs: 6000 })
    .then(function (r) {
      appleMusicCountFillBusy = false;
      if (!r || !r.counts || playlistCatalogSyncState.token !== token) return;
      var changed = 0;
      (appleMusicPlaylists || []).forEach(function (pl) {
        var next = pl && r.counts[pl.id];
        if (Number.isSafeInteger(next) && next >= 0 && Number(pl.trackCount) !== next) {
          pl.trackCount = next;
          changed += 1;
        }
      });
      if (!changed) return;
      playlistCatalogRevision += 1;
      renderUserPlaylistsList({ preserveScroll: true });
    })
    .catch(function () { appleMusicCountFillBusy = false; });
}
function refreshPlaylistCatalogErrorState() {
  var root = playlistCatalogSyncState;
  if (!root) return;
  var providers = root.providers || {};
  var failed = Object.keys(providers).filter(function (key) {
    var state = providers[key];
    return !!(state && state.enabled && state.error);
  });
  root.failedProviders = failed;
  root.authExpiredProviders = failed.filter(function (key) {
    return !!(providers[key] && providers[key].authExpired);
  });
  root.error = failed.length ? String(providers[failed[0]].error || 'PLAYLIST_CATALOG_PAGE_FAILED') : '';
  if (!failed.length) root.noticeUntil = 0;
  schedulePlaylistCatalogNoticeRepaint();
}
function schedulePlaylistCatalogNoticeRepaint() {
  var root = playlistCatalogSyncState;
  if (!root || root.noticeTimer) return;
  var left = Number(root.noticeUntil || 0) - Date.now();
  if (left <= 0) return;
  root.noticeTimer = setTimeout(function () {
    root.noticeTimer = 0;
    if (playlistCatalogSyncState !== root) return;
    if (Number(root.noticeUntil || 0) > Date.now()) { schedulePlaylistCatalogNoticeRepaint(); return; }
    if (typeof queueViewTab !== 'undefined' && queueViewTab !== 'playlists') return;
    if (userPlaylists.length) renderUserPlaylistsList({ preserveScroll: true });
  }, left + 60);
  // 浏览器里 setTimeout 返回数字；Node（测试沙箱）返回 Timeout 对象，unref 掉免得把进程吊住。
  // Browsers return a number; Node returns a Timeout — unref it so tests do not linger.
  if (root.noticeTimer && typeof root.noticeTimer.unref === 'function') root.noticeTimer.unref();
}
// 只有真的丢数据才算「部分失败」：失败平台手上已经有行（分页中途断掉），
// 或者所有登录平台一起失败（一条都没拿到）。首屏就 0 行的单个平台失败不丢任何
// 已显示的内容 —— 那种情况只在上面弹一次短提示。
// "Partial" is reserved for real loss: the failed platform already had rows, or every
// logged-in platform failed at once. A single platform failing with zero rows loses nothing
// that was already on screen, which is exactly what the short notice covers.
function playlistCatalogDataMissing() {
  var root = playlistCatalogSyncState || {};
  var providers = root.providers || {};
  var failed = root.failedProviders || [];
  if (!failed.length) return false;
  if (failed.some(function (key) { return Number(providers[key] && providers[key].loaded) > 0; })) return true;
  var enabled = Object.keys(providers).filter(function (key) { return providers[key] && providers[key].enabled; });
  var served = enabled.filter(function (key) { return !providers[key].error && Number(providers[key].loaded) > 0; });
  return enabled.length > 0 && !served.length;
}
// 「重试」/「重新登录」按钮的落地：把失败平台重新标成待取，再走一遍分页调度。
// 已经成功的平台不动，所以重试不会把整张列表刷白。
// The retry affordance re-marks only the failed platforms and restarts the paging chain;
// platforms that already succeeded are untouched, so nothing on screen blanks out.
function retryPlaylistCatalogProviders() {
  var root = playlistCatalogSyncState;
  if (!root || !root.providers) return false;
  var retried = 0;
  Object.keys(root.providers).forEach(function (key) {
    var state = root.providers[key];
    if (!state || !state.error || !playlistCatalogProviderLoggedIn(key)) return;
    state.error = '';
    state.authExpired = false;
    state.hasMore = true;
    state.loading = false;
    retried += 1;
  });
  if (!retried) return false;
  root.error = '';
  root.failedProviders = [];
  root.authExpiredProviders = [];
  root.noticeUntil = 0;
  root.loading = true;
  renderUserPlaylistsList({ preserveScroll: true });
  requestNextPlaylistCatalogPage('retry');
  return true;
}
function playlistCatalogHasPendingPages() {
  var providers = playlistCatalogSyncState.providers || {};
  return Object.keys(providers).some(function (key) { return providers[key] && (providers[key].loading || providers[key].hasMore); });
}
// 歌单目录的**预取优先级**（不是完整清单）：只声明"谁该先预取"，集合永远以注册表为准。
// 之所以保留这个顺序而不是直接用注册表顺序：网易云最常用、Spotify 次之，是有意的取舍。
// The playlist-catalogue prefetch PRIORITY (not the full list): it only says who goes first; the set
// always comes from the registry. The ordering is kept because preferring netease then Spotify is a
// deliberate trade-off rather than a registry concern.
var PLAYLIST_CATALOG_PREFETCH_PRIORITY = ['netease', 'spotify', 'applemusic'];

function requestNextPlaylistCatalogPage(reason) {
  var root = playlistCatalogSyncState;
  if (!root || !root.providers) return false;
  // 预取的**优先级**是有意排序的（网易云在前、Spotify 次之），所以这里保留顺序；
  // 但**集合**以注册表为准：注册表里新增的登录平台会自动补到末尾，不会出现"加了源却永远不被预取"。
  // The prefetch PRIORITY is a deliberate ordering (netease first, then Spotify), so the order stays
  // here; the SET comes from the registry, which appends any newly registered login platform so a
  // new source can never end up permanently un-prefetched.
  var order = PLAYLIST_CATALOG_PREFETCH_PRIORITY.slice();
  providerRegistryKeysWith('login').forEach(function (provider) {
    if (order.indexOf(provider) < 0) order.push(provider);
  });
  var provider = order.find(function (key) {
    var state = root.providers[key];
    return state && state.hasMore && !state.loading;
  });
  if (!provider) {
    root.loading = playlistCatalogHasPendingPages();
    return false;
  }
  loadPlaylistCatalogProviderPage(provider, reason || 'background').finally(function () {
    if (playlistCatalogSyncState !== root || !playlistCatalogHasPendingPages()) {
      root.loading = false;
      if (userPlaylists.length) renderUserPlaylistsList({ preserveScroll: true });
      return;
    }
    if (root.timer) clearTimeout(root.timer);
    root.timer = setTimeout(function () {
      root.timer = 0;
      requestNextPlaylistCatalogPage('background');
    }, 180);
  });
  return true;
}
async function refreshUserPlaylists(force) {
  if (typeof refreshBuiltInPlaylists === 'function') await refreshBuiltInPlaylists(!!force);
  // Apple Music's session lives in the companion, not in a cookie the renderer
  // can read. Probe it before deciding whether the Apple playlist tab exists;
  // once logged in the status stays true, so this only hits the bridge until
  // the first successful answer.
  // 🔴 打开歌单栏**不**会去拉起 Apple 的 companion：以前这里是"只要不是登着就探一次"，
  // 于是从没链接过 Apple 的人每次点歌单栏都要付一次 WebView2 启动（十几秒 + 几百兆）。
  // 现在只在"缓存说登着、但还没验证过"时才补验一次；未登录一律不碰，等用户在登录界面里
  // 主动点检测（那里会 force）。
  // Never spawn the Apple companion just because the shelf opened: only verify a cached
  // "signed in" once, and leave signed-out users completely alone.
  if (typeof refreshAppleMusicLoginStatus === 'function'
      && typeof appleMusicLoginStatus !== 'undefined' && appleMusicLoginStatus
      && appleMusicLoginStatus.loggedIn && appleMusicLoginStatus.fromCache) {
    Promise.resolve().then(function () { return refreshAppleMusicLoginStatus(); }).then(function (status) {
      if (status && status.loggedIn && typeof refreshUserPlaylists === 'function') {
        refreshUserPlaylists(true);
      }
    }).catch(function () { });
  }
  if (!loginStatus.loggedIn && !qqLoginStatus.loggedIn && !kugouLoginStatus.loggedIn && !qishuiLoginStatus.loggedIn && !spotifyLoginStatus.loggedIn && !(typeof appleMusicLoginStatus !== 'undefined' && appleMusicLoginStatus.loggedIn)) {
    resetPlaylistPanelRenderLimit();
    userPlaylists = withLocalLibraryPlaylist(builtInPlaylists);
    playlistCatalogRevision += 1;
    renderUserPlaylistsList({ animate: isPlaylistPanelVisibleForRender(), preserveScroll: true });
    var podcastListLoggedOut = document.getElementById('podcast-list');
    if (podcastListLoggedOut) podcastListLoggedOut.innerHTML = '<div style="text-align:center;padding:14px 0;color:rgba(255,255,255,.28);font-size:11.5px">' + escHtml(playlistPanelText('login_show_podcasts', '登录后显示我的播客')) + '</div>';
    // 一个平台都没登录时播客切换器要整行收起，只留上面那句提示。
    if (typeof renderPodcastProviderTabs === 'function') renderPodcastProviderTabs();
    return;
  }
  var catalogNeedsNewProvider = playlistCatalogSyncState.loading && providerRegistryKeysWith('login').some(function (provider) {
    var state = playlistCatalogSyncState.providers && playlistCatalogSyncState.providers[provider];
    return playlistCatalogProviderLoggedIn(provider) && (!state || !state.enabled);
  });
  if (playlistCatalogSyncState.loading && !catalogNeedsNewProvider && (!force || Date.now() - Number(playlistCatalogSyncState.startedAt || 0) < 1200)) {
    if (userPlaylists.length) renderUserPlaylistsList({ animate: isPlaylistPanelVisibleForRender(), preserveScroll: true });
    return;
  }
  if (!force && (userPlaylists.length || myPodcastCollections.length)) {
    var cachedAnimate = isPlaylistPanelVisibleForRender();
    renderUserPlaylistsList({ animate: cachedAnimate, preserveScroll: true });
    renderMyPodcastCollections({ animate: cachedAnimate });
    return;
  }
  var $pl = document.getElementById('pl-list');
  if ($pl) {
    $pl.innerHTML = miniQueueSkeleton();
    if (window.gsap) animateListItems($pl, '.mini-queue-skeleton', { x: 0, y: 6, stagger: 0.018, duration: 0.18, limit: 3 });
  }
  var $pod = document.getElementById('podcast-list');
  if ($pod) $pod.innerHTML = miniQueueSkeleton();
  if (playlistCatalogSyncState.timer) clearTimeout(playlistCatalogSyncState.timer);
  var token = playlistCatalogSyncState.token + 1;
  playlistCatalogSyncState = {
    token: token, loading: true, timer: 0, providers: {}, error: '', startedAt: Date.now(),
    failedProviders: [], authExpiredProviders: [], noticeUntil: 0, noticeTimer: 0
  };
  providerRegistryKeysWith('login').forEach(function (provider) {
    if (force && playlistCatalogProviderLoggedIn(provider)) setPlaylistCatalogProviderArray(provider, []);
    playlistCatalogSyncState.providers[provider] = {
      enabled: playlistCatalogProviderLoggedIn(provider),
      loaded: playlistCatalogProviderArray(provider).length,
      total: playlistCatalogProviderArray(provider).length,
      nextOffset: 0,
      hasMore: playlistCatalogProviderLoggedIn(provider),
      loading: false,
      error: '',
      authExpired: false
    };
  });
  if (force) {
    userPlaylists = withLocalLibraryPlaylist(builtInPlaylists);
    playlistCatalogRevision += 1;
  }
  var firstPageTasks = Object.keys(playlistCatalogSyncState.providers).filter(playlistCatalogProviderLoggedIn).map(function (provider) {
    return loadPlaylistCatalogProviderPage(provider, 'first-page');
  });
  var podcastTask = loginStatus.loggedIn
    ? apiJson('/api/podcast/my', { timeoutMs: 12000 }).then(function (r) {
      if (playlistCatalogSyncState.token !== token) return;
      myPodcastCollections = r && r.collections || [];
      renderMyPodcastCollections({ animate: isPlaylistPanelVisibleForRender() });
    }).catch(function (e) { console.warn('[PodcastCatalog]', e); })
    : Promise.resolve();
  await Promise.allSettled(firstPageTasks.concat([podcastTask]));
  if (playlistCatalogSyncState.token !== token) return;
  playlistCatalogSyncState.loading = playlistCatalogHasPendingPages();
  if (userPlaylists.length) renderUserPlaylistsList({ animate: isPlaylistPanelVisibleForRender(), preserveScroll: true });
  if (playlistCatalogSyncState.loading) requestNextPlaylistCatalogPage('after-first-pages');
}
