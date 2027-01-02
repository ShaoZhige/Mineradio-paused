// 收听统计面板（P0-1）：移植自社区二改版 public/js/modules/05-playback/12-listen-stats-panel.js
// 复用 02-listen-stats.js 已记录的本地收听数据（只读，不写入）：
//   - localStorage "mineradio-listen-stats-v1"：history / songs / artists
//   - localStorage "mineradio-listen-rollup-v2"：totalListenMs / sessions / daily（按天聚合，用于周期对比）
// 入口：index.html 静态入口按钮 data-on-click="openListenStatsPanel()"；模块加载时只绑定事件，不自动弹窗。
// 依赖（加载顺序）：00-state/00b-local-readers.js、core/i18n.js（bridge）、05-playback/02-listen-stats.js 之后。
// 所有初始化/事件异常都在本模块内吞掉，避免中断 index-loader 的模块链。
(function (root) {
  'use strict';

  var doc = root && root.document ? root.document : null;

  var LISTEN_STATS_PANEL_KEY = 'mineradio-listen-stats-v1';
  var LISTEN_STATS_PANEL_ROLLUP_KEY = 'mineradio-listen-rollup-v2';
  var listenStatsPanelBound = false;
  var listenStatsPanelOpen = false;
  var listenStatsPanelI18nHooked = false;

  var LISTEN_STATS_SLOT_DEFS = [
    { key: 'dawn', labelKey: 'listen_stats_slot_dawn', labelFallback: '凌晨', start: 0, end: 5 },
    { key: 'morning', labelKey: 'listen_stats_slot_morning', labelFallback: '上午', start: 6, end: 11 },
    { key: 'afternoon', labelKey: 'listen_stats_slot_afternoon', labelFallback: '下午', start: 12, end: 17 },
    { key: 'evening', labelKey: 'listen_stats_slot_evening', labelFallback: '晚上', start: 18, end: 22 },
    { key: 'night', labelKey: 'listen_stats_slot_night', labelFallback: '深夜', start: 23, end: 23 }
  ];

  // 面板文案统一走 i18n；词典缺键时退回内置中文模板。命名沿用 listenStatsText 的 xxxText 约定。
  function listenStatsPanelText(key, fallback, params) {
    if (typeof listenStatsText === 'function') return listenStatsText(key, fallback, params);
    var i18n = root.MineradioI18n || null;
    var text = '';
    if (i18n && typeof i18n.t === 'function') text = i18n.t(key, params) || '';
    if (text && text !== key) return text;
    if (fallback == null) return key;
    var out = String(fallback);
    if (params && typeof params === 'object') {
      Object.keys(params).forEach(function (field) {
        out = out.split('{' + field + '}').join(String(params[field]));
      });
    }
    return out;
  }

  // 纯字符串转义（含引号）：封面 URL 会拼进 src 属性，不依赖基于 innerHTML 的 escHtml。
  function listenStatsPanelEscape(value) {
    return String(value == null ? '' : value)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  var T = listenStatsPanelText;
  var esc = listenStatsPanelEscape;

  function listenStatsPanelState() {
    var state = null;
    try {
      var live = root.listenStatsState;
      if (live && live.songs && typeof live.songs === 'object') state = live;
    } catch (e) { state = null; }
    if (!state) {
      try {
        if (typeof loadListenStatsState === 'function') state = loadListenStatsState();
      } catch (e2) { state = null; }
    }
    if (!state || !state.songs || typeof state.songs !== 'object') {
      try {
        var raw = root.localStorage && root.localStorage.getItem(LISTEN_STATS_PANEL_KEY);
        state = raw ? JSON.parse(raw) : null;
      } catch (e3) { state = null; }
    }
    if (!state || !state.songs || typeof state.songs !== 'object') {
      state = { history: [], songs: {}, artists: {}, updatedAt: 0 };
    }
    return {
      history: Array.isArray(state.history) ? state.history : [],
      songs: state.songs,
      artists: state.artists && typeof state.artists === 'object' ? state.artists : {},
      updatedAt: Number(state.updatedAt) || 0
    };
  }

  function emptyListenStatsPanelRollup() {
    return { version: 2, totalListenMs: 0, sessions: 0, daily: {}, updatedAt: 0 };
  }

  function normalizeListenStatsPanelRollup(data) {
    if (!data || typeof data !== 'object') return emptyListenStatsPanelRollup();
    return {
      version: 2,
      totalListenMs: Math.max(0, Number(data.totalListenMs) || 0),
      sessions: Math.max(0, Number(data.sessions) || 0),
      daily: data.daily && typeof data.daily === 'object' ? data.daily : {},
      updatedAt: Number(data.updatedAt) || 0
    };
  }

  function listenStatsPanelRollup() {
    try {
      if (typeof loadListenRollupV2 === 'function') {
        return normalizeListenStatsPanelRollup(loadListenRollupV2());
      }
    } catch (e) { }
    // 兜底：即使 02-listen-stats.js 的读取函数不可用，也按同一 key / 字段只读解析（缺 daily 视为空）。
    try {
      var raw = root.localStorage && root.localStorage.getItem(LISTEN_STATS_PANEL_ROLLUP_KEY);
      if (raw) return normalizeListenStatsPanelRollup(JSON.parse(raw));
    } catch (e2) { }
    return emptyListenStatsPanelRollup();
  }

  function listenStatsPanelFormatDuration(ms) {
    var totalMinutes = Math.round(Math.max(0, Number(ms) || 0) / 60000);
    if (totalMinutes < 1) {
      return totalMinutes > 0
        ? T('listen_stats_duration_under_minute', '<1 分钟')
        : T('listen_stats_duration_zero', '0 分钟');
    }
    var hours = Math.floor(totalMinutes / 60);
    var minutes = totalMinutes % 60;
    if (hours <= 0) return T('listen_stats_duration_minutes', '{n} 分钟', { n: minutes });
    if (minutes === 0) return T('listen_stats_duration_hours', '{n} 小时', { n: hours });
    return T('listen_stats_duration_hours_minutes', '{h} 小时 {m} 分钟', { h: hours, m: minutes });
  }

  function listenStatsPanelTopSongs(state, limit) {
    var list = [];
    Object.keys(state.songs || {}).forEach(function (key) {
      var song = state.songs[key];
      if (!song) return;
      list.push({
        key: key,
        name: song.name || T('listen_stats_unknown_song', '未知歌曲'),
        artist: song.artist || '',
        plays: Math.max(0, Number(song.plays) || 0),
        listenMs: Math.max(0, Number(song.listenMs) || 0),
        cover: song.cover || '',
        lastPlayedAt: Number(song.lastPlayedAt) || 0
      });
    });
    list.sort(function (a, b) {
      return (b.plays - a.plays) || (b.listenMs - a.listenMs) || (b.lastPlayedAt - a.lastPlayedAt);
    });
    return list.slice(0, limit || 10);
  }

  function listenStatsPanelTopArtists(state, limit) {
    var list = [];
    Object.keys(state.artists || {}).forEach(function (name) {
      var artist = state.artists[name];
      if (!artist) return;
      list.push({
        name: artist.name || name,
        plays: Math.max(0, Number(artist.plays) || 0),
        listenMs: Math.max(0, Number(artist.listenMs) || 0),
        lastPlayedAt: Number(artist.lastPlayedAt) || 0
      });
    });
    list.sort(function (a, b) {
      return (b.plays - a.plays) || (b.listenMs - a.listenMs) || (b.lastPlayedAt - a.lastPlayedAt);
    });
    return list.slice(0, limit || 10);
  }

  // 本周 / 本月 / 年度收听时长（基于 rollup 的 daily 按天聚合）
  function listenStatsPanelPeriodMs(daily) {
    var now = new Date();
    var todayEnd = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 23, 59, 59, 999);
    var dayOfWeek = now.getDay(); // 0 = 周日
    var monday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - ((dayOfWeek + 6) % 7), 0, 0, 0, 0);
    var monthStart = new Date(now.getFullYear(), now.getMonth(), 1);
    var yearStart = new Date(now.getFullYear(), 0, 1);
    var weekMs = 0, monthMs = 0, yearMs = 0;
    Object.keys(daily || {}).forEach(function (key) {
      var match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(key || ''));
      if (!match) return;
      var year = Number(match[1]), month = Number(match[2]), day = Number(match[3]);
      var dayDate = new Date(year, month - 1, day);
      if (isNaN(dayDate.getTime())) return;
      // 拒绝 2026-02-31 这类会被 Date 自动进位的非法日期键
      if (dayDate.getFullYear() !== year || dayDate.getMonth() !== month - 1 || dayDate.getDate() !== day) return;
      var time = dayDate.getTime();
      var listenMs = Math.max(0, Number(daily[key] && daily[key].listenMs) || 0);
      if (time >= monday.getTime() && time <= todayEnd.getTime()) weekMs += listenMs;
      if (time >= monthStart.getTime() && time <= todayEnd.getTime()) monthMs += listenMs;
      if (time >= yearStart.getTime() && time <= todayEnd.getTime()) yearMs += listenMs;
    });
    return { weekMs: weekMs, monthMs: monthMs, yearMs: yearMs };
  }

  // 时段分布（基于 history 记录的播放时刻，按播放次数计数）
  function listenStatsPanelSlots(state) {
    var slots = { dawn: 0, morning: 0, afternoon: 0, evening: 0, night: 0 };
    var total = 0;
    (state.history || []).forEach(function (record) {
      var playedAt = Number(record && record.playedAt);
      if (!playedAt) return;
      var hour = new Date(playedAt).getHours();
      for (var i = 0; i < LISTEN_STATS_SLOT_DEFS.length; i += 1) {
        var def = LISTEN_STATS_SLOT_DEFS[i];
        if (hour >= def.start && hour <= def.end) { slots[def.key] += 1; total += 1; break; }
      }
    });
    return { slots: slots, total: total };
  }

  function listenStatsPanelTotals(state, rollup) {
    var songsMs = 0, songsPlays = 0;
    Object.keys(state.songs || {}).forEach(function (key) {
      var song = state.songs[key];
      if (!song) return;
      songsMs += Math.max(0, Number(song.listenMs) || 0);
      songsPlays += Math.max(0, Number(song.plays) || 0);
    });
    var totalListenMs = Math.max(0, Number(rollup.totalListenMs) || 0) || songsMs;
    var totalPlays = Math.max(0, Number(rollup.sessions) || 0) || songsPlays;
    var totalSongs = Object.keys(state.songs || {}).length;
    var totalArtists = Object.keys(state.artists || {}).length;
    return { totalListenMs: totalListenMs, totalPlays: totalPlays, totalSongs: totalSongs, totalArtists: totalArtists };
  }

  function listenStatsPanelMetricCard(value, label, accent) {
    return '<div class="listen-stats-metric-card' + (accent ? ' is-accent' : '') + '">' +
      '<div class="listen-stats-metric-value">' + esc(value) + '</div>' +
      '<div class="listen-stats-metric-label">' + esc(label) + '</div>' +
      '</div>';
  }

  function listenStatsPanelPeriodBlock(items) {
    var max = 1;
    items.forEach(function (item) { if (item.ms > max) max = item.ms; });
    var html = '';
    items.forEach(function (item) {
      var pct = Math.round((item.ms / max) * 100);
      html += '<div class="listen-stats-period-block">' +
        '<div class="listen-stats-period-label">' + esc(item.label) + '</div>' +
        '<div class="listen-stats-period-value">' + esc(item.value) + '</div>' +
        '<div class="listen-stats-period-track">' +
        '<div class="listen-stats-period-fill" style="width:' + pct + '%"></div>' +
        '</div></div>';
    });
    return '<div class="listen-stats-periods">' + html + '</div>';
  }

  function listenStatsPanelRankList(items, kind) {
    if (!items.length) {
      return '<div class="listen-stats-empty-compact">' +
        esc(T('listen_stats_empty_rank', '暂无记录，播放几首歌后会出现在这里')) + '</div>';
    }
    var html = '';
    items.forEach(function (item, index) {
      var rank = index + 1;
      var rankClass = rank === 1 ? ' is-first' : (rank <= 3 ? ' is-podium' : '');
      var title = item.name;
      var sub = kind === 'song' ? (item.artist || T('listen_stats_unknown_artist', '未知艺人')) : '';
      var cover = '';
      if (kind === 'song' && item.cover) {
        cover = '<img class="listen-stats-rank-cover" src="' + esc(item.cover) + '" alt="" loading="lazy" data-on-error="this.style.visibility=\'hidden\'">';
      } else {
        cover = '<div class="listen-stats-rank-cover" aria-hidden="true"></div>';
      }
      html += '<div class="listen-stats-rank-item">' +
        '<span class="listen-stats-rank-index' + rankClass + '">' + rank + '</span>' +
        cover +
        '<div class="listen-stats-rank-copy">' +
        '<div class="listen-stats-rank-title">' + esc(title) + '</div>' +
        (sub ? '<div class="listen-stats-rank-sub">' + esc(sub) + '</div>' : '') +
        '</div>' +
        '<span class="listen-stats-rank-plays">' + esc(T('listen_stats_plays_count', '{n} 次', { n: item.plays })) + '</span>' +
        '</div>';
    });
    return html;
  }

  function listenStatsPanelSlotRows(slots, total) {
    if (!total) {
      return '<div class="listen-stats-empty-compact">' + esc(T('listen_stats_empty_slots', '暂无记录')) + '</div>';
    }
    var html = '';
    LISTEN_STATS_SLOT_DEFS.forEach(function (def) {
      var count = slots[def.key] || 0;
      var pct = Math.round((count / total) * 100);
      html += '<div class="listen-stats-slot-row">' +
        '<span class="listen-stats-slot-label">' + esc(T(def.labelKey, def.labelFallback)) + '</span>' +
        '<div class="listen-stats-slot-track">' +
        '<div class="listen-stats-slot-fill" style="width:' + pct + '%"></div>' +
        '</div>' +
        '<span class="listen-stats-slot-value">' + esc(T('listen_stats_slot_count', '{count} 次 · {pct}%', { count: count, pct: pct })) + '</span>' +
        '</div>';
    });
    return html;
  }

  function listenStatsPanelSection(title, hint, body) {
    return '<div class="listen-stats-section">' +
      '<div class="listen-stats-section-title">' +
      '<span class="listen-stats-section-bar" aria-hidden="true"></span>' + esc(title) + '</div>' +
      (hint
        ? '<div class="listen-stats-section-hint">' + esc(hint) + '</div>'
        : '<div class="listen-stats-section-spacer"></div>') +
      body +
      '</div>';
  }

  function renderListenStatsPanel() {
    var body = doc && doc.getElementById('listen-stats-body');
    if (!body) return;
    var state = listenStatsPanelState();
    var rollup = listenStatsPanelRollup();
    var totals = listenStatsPanelTotals(state, rollup);
    var period = listenStatsPanelPeriodMs(rollup.daily);
    var slots = listenStatsPanelSlots(state);
    var topSongs = listenStatsPanelTopSongs(state, 10);
    var topArtists = listenStatsPanelTopArtists(state, 10);
    var noData = !totals.totalPlays && !totals.totalListenMs && !topSongs.length;

    var html = '';
    if (noData) {
      html += '<div class="listen-stats-empty">' +
        '<div class="listen-stats-empty-title">' + esc(T('listen_stats_empty_title', '还没有收听记录')) + '</div>' +
        '<div class="listen-stats-empty-desc">' + esc(T('listen_stats_empty_desc', '播放几首歌后，这里会汇总你的总时长、周期对比、最爱歌曲 / 艺人，以及听歌时段分布。')) + '</div>' +
        '</div>';
      body.innerHTML = html;
      return;
    }

    html += '<div class="listen-stats-metrics">' +
      listenStatsPanelMetricCard(listenStatsPanelFormatDuration(totals.totalListenMs), T('listen_stats_metric_total_time', '总收听时长'), true) +
      listenStatsPanelMetricCard(String(totals.totalPlays), T('listen_stats_metric_total_plays', '累计播放次数'), false) +
      listenStatsPanelMetricCard(String(totals.totalSongs), T('listen_stats_metric_total_songs', '记录歌曲数'), false) +
      listenStatsPanelMetricCard(String(totals.totalArtists), T('listen_stats_metric_total_artists', '记录艺人'), false) +
      '</div>';

    html += listenStatsPanelSection(
      T('listen_stats_period_title', '周期对比'),
      T('listen_stats_period_hint', '本周自周一 0 点起计，对比本月与年度累计'),
      listenStatsPanelPeriodBlock([
        { label: T('listen_stats_period_week', '本周'), ms: period.weekMs, value: listenStatsPanelFormatDuration(period.weekMs) },
        { label: T('listen_stats_period_month', '本月'), ms: period.monthMs, value: listenStatsPanelFormatDuration(period.monthMs) },
        { label: T('listen_stats_period_year', '年度'), ms: period.yearMs, value: listenStatsPanelFormatDuration(period.yearMs) }
      ])
    );

    html += listenStatsPanelSection(
      T('listen_stats_slots_title', '听歌时段分布'),
      T('listen_stats_slots_hint', '基于最近记录的播放时刻，按播放次数计数'),
      listenStatsPanelSlotRows(slots.slots, slots.total)
    );

    html += '<div class="listen-stats-ranks">' +
      listenStatsPanelSection(
        T('listen_stats_top_songs_title', '最爱歌曲 · TOP 10'),
        T('listen_stats_top_songs_hint', '按播放次数排序'),
        listenStatsPanelRankList(topSongs, 'song')
      ) +
      listenStatsPanelSection(
        T('listen_stats_top_artists_title', '最爱艺人 · TOP 10'),
        T('listen_stats_top_artists_hint', '按播放次数排序'),
        listenStatsPanelRankList(topArtists, 'artist')
      ) +
      '</div>';

    body.innerHTML = html;
  }

  // 静态 modal 由 index.html 提供；若集成时漏了结构，首次打开时按同一结构补一份（兜底，不替代静态入口）。
  function ensureListenStatsPanelDom() {
    if (!doc || !doc.body) return;
    if (doc.getElementById('listen-stats-mask')) return;
    var wrap = doc.createElement('div');
    wrap.innerHTML =
      '<div id="listen-stats-mask" class="modal-mask" role="dialog" aria-modal="true" aria-hidden="true" aria-labelledby="listen-stats-title">' +
      '<div class="modal listen-stats-modal">' +
      '<div class="listen-stats-head">' +
      '<div class="listen-stats-head-copy">' +
      '<h2 id="listen-stats-title">' + esc(T('listen_stats_title', '收听统计')) + '</h2>' +
      '<div class="listen-stats-subtitle">' + esc(T('listen_stats_subtitle', '本地播放记录 · 数据仅保存在你的设备上')) + '</div>' +
      '</div>' +
      '<button id="listen-stats-close" class="fx-mini-btn ghost listen-stats-close" type="button" aria-label="' + esc(T('listen_stats_close_aria', '关闭收听统计')) + '">×</button>' +
      '</div>' +
      '<div id="listen-stats-body"></div>' +
      '</div>' +
      '</div>';
    var mask = wrap.firstElementChild;
    if (mask) doc.body.appendChild(mask);
  }

  function bindListenStatsPanel() {
    if (!doc || listenStatsPanelBound) return;
    var mask = doc.getElementById('listen-stats-mask');
    if (!mask) return;
    listenStatsPanelBound = true;
    mask.addEventListener('click', function (event) {
      if (event.target === mask) closeListenStatsPanel();
    });
    var closeBtn = doc.getElementById('listen-stats-close');
    if (closeBtn) {
      closeBtn.addEventListener('click', function () { closeListenStatsPanel(); });
    }
    doc.addEventListener('keydown', function (event) {
      if ((event.key === 'Escape' || event.key === 'Esc') && listenStatsPanelOpen) closeListenStatsPanel();
    });
  }

  function openListenStatsPanel() {
    try {
      ensureListenStatsPanelDom();
      bindListenStatsPanel();
      var mask = doc.getElementById('listen-stats-mask');
      if (!mask) return;
      renderListenStatsPanel();
      listenStatsPanelOpen = true;
      mask.classList.add('show');
      mask.setAttribute('aria-hidden', 'false');
    } catch (e) { }
  }

  function closeListenStatsPanel() {
    try {
      var mask = doc.getElementById('listen-stats-mask');
      if (!mask) return;
      listenStatsPanelOpen = false;
      mask.classList.remove('show');
      mask.setAttribute('aria-hidden', 'true');
    } catch (e) { }
  }

  function initListenStatsPanel() {
    try { bindListenStatsPanel(); } catch (e) { }
    try {
      if (listenStatsPanelI18nHooked) return;
      var i18n = root.MineradioI18n;
      if (!i18n || typeof i18n.onLanguageChange !== 'function') return;
      listenStatsPanelI18nHooked = true;
      i18n.onLanguageChange(function () {
        if (!listenStatsPanelOpen) return;
        try { renderListenStatsPanel(); } catch (e) { }
      });
    } catch (e2) { }
  }

  root.openListenStatsPanel = openListenStatsPanel;
  root.closeListenStatsPanel = closeListenStatsPanel;
  root.renderListenStatsPanel = renderListenStatsPanel;
  root.bindListenStatsPanel = bindListenStatsPanel;
  root.listenStatsPanelState = listenStatsPanelState;
  root.listenStatsPanelRollup = listenStatsPanelRollup;
  root.listenStatsPanelFormatDuration = listenStatsPanelFormatDuration;
  root.listenStatsPanelTopSongs = listenStatsPanelTopSongs;
  root.listenStatsPanelTopArtists = listenStatsPanelTopArtists;
  root.listenStatsPanelPeriodMs = listenStatsPanelPeriodMs;
  root.listenStatsPanelSlots = listenStatsPanelSlots;
  root.listenStatsPanelTotals = listenStatsPanelTotals;

  // 自执行初始化：只绑定关闭事件与语言切换重渲染，不自动弹窗。异常不中断模块链。
  try {
    if (doc) {
      if (doc.readyState === 'loading') {
        doc.addEventListener('DOMContentLoaded', initListenStatsPanel);
      } else {
        initListenStatsPanel();
      }
    }
  } catch (e) { }
})(typeof window !== 'undefined' ? window : this);
