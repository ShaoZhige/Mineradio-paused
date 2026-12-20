// ============================================================
//  P1-1 均衡器（10 段 peaking EQ）+ 响度归一化 AGC
//  ------------------------------------------------------------
//  本模块（21）必须排在 05-playback/08-audio-graph-controls.js（08）之后加载。
//  08 只在“运行期”用 typeof 守卫延迟调用这里导出的函数，不在顶层引用这里的任何
//  var/const（08 先于 21 求值，顶层访问会是 undefined / TDZ）。两文件互不依赖加载
//  顺序也能跑（缺 21 时 08 保持 analyser → gainNode 直连），但只有 21 已加载时
//  EQ/AGC 才会真正接入音频图与 UI。
//
//  信号链（主图 initAudio 与 Cuefield B deck 预载图一致）：
//    source ─┬─→ analyser ─→ [10× BiquadFilter(peaking)] ─→ eqAgcGain ─→ gainNode / analysisSinkNode ─→ destination
//            └─→ beatAnalyser（直接取自 source，保持原始信号：节拍 / 频谱 / 视觉都不受 EQ/AGC 影响）
//  analyser 位于 EQ 之前：歌词、频谱、节拍分析读到的都是 EQ 前的原始信号。
//
//  AGC：用 analyser 测得的 EQ 前 RMS 反推增益（目标 -18 dBFS，补偿 ±6 dB，attack 2.0 s，
//  release 3.5 s），只在音频正在播放且输出未被静音/音量归零时调整；暂停、结束、静音、
//  未起播时保持增益不动（切歌时 08 会调用 eqResetAgcForSourceSwitch 复位为 1.0）。
//
//  存储：localStorage['mineradio-eq-settings-v1'] = {gains:[10], preset:'flat'|'pop'|...|'custom', loudness:bool}
//  统一外部入口：applyEqSettings(settings?)（也挂在 window.MineradioEq 上）——
//  存档恢复 / 其它模块改 EQ 都走它：更新运行时全局 → 运行中滤波链 → AGC 节点/loop → 存盘 → UI。
// ============================================================

function eqControlsText(key, fallback, params) {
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

// ------------------------------------------------------------
//  常量（与二改版 00-core-stores.js / 08 顶部一致）
// ------------------------------------------------------------
var EQ_FREQUENCIES = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
var EQ_BAND_COUNT = EQ_FREQUENCIES.length;
var EQ_GAIN_RANGE_DB = 12;
var EQ_STORE_KEY = 'mineradio-eq-settings-v1';
var EQ_AGC_TARGET_DB = -18;
var EQ_AGC_MAX_COMPENSATION_DB = 6;
var EQ_AGC_ATTACK_SECONDS = 2.0;
var EQ_AGC_RELEASE_SECONDS = 3.5;
var EQ_PRESET_NAMES = ['flat', 'pop', 'rock', 'classical', 'bass', 'vocal'];
var EQ_UI_PRESET_OPTIONS = [
  { id: 'flat', key: 'eq_preset_flat', fallback: '平直' },
  { id: 'pop', key: 'eq_preset_pop', fallback: '流行' },
  { id: 'rock', key: 'eq_preset_rock', fallback: '摇滚' },
  { id: 'classical', key: 'eq_preset_classical', fallback: '古典' },
  { id: 'bass', key: 'eq_preset_bass', fallback: '低音增强' },
  { id: 'vocal', key: 'eq_preset_vocal', fallback: '人声' }
];

// ------------------------------------------------------------
//  状态
// ------------------------------------------------------------
function eqClampDb(value) {
  value = Number(value);
  if (!isFinite(value)) value = 0;
  return Math.max(-EQ_GAIN_RANGE_DB, Math.min(EQ_GAIN_RANGE_DB, value));
}
function defaultEqGains() {
  return [0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
}
function eqPresetCurve(name) {
  switch (name) {
    case 'pop': return [3, 4, 4.5, 3, 1, -1, -2, 1.5, 3, 3.5];          // 流行
    case 'rock': return [5, 4, 3, 1.5, 0, -1, 0, 2, 3.5, 4];             // 摇滚
    case 'classical': return [4, 3, 2, 0.5, -1, -2, -1.5, 0.5, 2, 3];    // 古典
    case 'bass': return [7, 6, 5, 3, 1, 0, 0, 0, 0, 0];                  // 低音增强
    case 'vocal': return [-2, -1.5, 0, 2, 3.5, 4.5, 4, 3, 1.5, 0];       // 人声
    default: return defaultEqGains();                                     // 平直
  }
}
// 偏好读取：自包含实现（不依赖 clampRange 等后加载/其它模块的工具函数），
// 坏 JSON / 缺字段 / 越界值一律回退默认值，不抛错。
function readEqPreference() {
  var settings = { gains: defaultEqGains(), preset: 'flat', loudness: false };
  try {
    var raw = localStorage.getItem(EQ_STORE_KEY);
    if (raw) {
      var parsed = JSON.parse(raw);
      if (parsed && Array.isArray(parsed.gains) && parsed.gains.length === EQ_BAND_COUNT) {
        settings.gains = parsed.gains.map(function (g) {
          return eqClampDb(Number(g) || 0);
        });
      }
      if (parsed && typeof parsed.preset === 'string' && parsed.preset) settings.preset = parsed.preset;
      if (parsed && typeof parsed.loudness === 'boolean') settings.loudness = parsed.loudness;
    }
  } catch (e) { }
  return settings;
}
var eqPreference = readEqPreference();
var eqGains = eqPreference.gains;
var eqPreset = eqPreference.preset;
var eqLoudnessEnabled = eqPreference.loudness;
var eqFilters = [];        // 当前主图/已采纳 B deck 图的 10 段滤波节点
var eqAgcGainNode = null;  // 当前主图的 AGC 增益节点（始终在链中，未启用时增益 = 1）
var eqAgcGain = 1;         // AGC 当前线性增益
var eqAgcFrame = 0;        // AGC 动画帧句柄
var eqAgcLastAt = 0;       // AGC 上次采样时间戳（performance.now 毫秒）
var eqUiRefs = null;       // 动态注入的 EQ 面板 DOM 引用

function saveEqPreference() {
  try {
    localStorage.setItem(EQ_STORE_KEY, JSON.stringify({ gains: eqGains, preset: eqPreset, loudness: eqLoudnessEnabled }));
  } catch (e) { }
}

// ------------------------------------------------------------
//  音频图节点：构建 / 接线 / 断开 / 采纳
// ------------------------------------------------------------
function eqLiveChainReady() {
  if (!Array.isArray(eqFilters) || eqFilters.length !== EQ_BAND_COUNT || !audioCtx || audioCtx.state === 'closed') return false;
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    if (!eqFilters[i] || eqFilters[i].context !== audioCtx) return false;
  }
  return true;
}
// 只创建 10 个 peaking filter 并串成一条链（不接输入/输出），失败时清理已建节点。
function buildEqFilterChain() {
  var filters = [];
  if (!audioCtx || audioCtx.state === 'closed') return filters;
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    try {
      var filter = audioCtx.createBiquadFilter();
      filter.type = 'peaking';
      filter.frequency.value = EQ_FREQUENCIES[i];
      filter.Q.value = 1.1;
      filter.gain.value = eqClampDb(eqGains[i]);
      if (filters.length) filters[filters.length - 1].connect(filter);
      filters.push(filter);
    } catch (e) {
      filters.forEach(function (f) { try { f.disconnect(); } catch (_) { } });
      return [];
    }
  }
  return filters;
}
function applyEqGainsToLiveChain() {
  if (!eqLiveChainReady()) return false;
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    try { eqFilters[i].gain.value = eqClampDb(eqGains[i]); } catch (e) { }
  }
  return true;
}
function ensureEqAgcGainNode() {
  if (eqAgcGainNode && eqAgcGainNode.context === audioCtx) return eqAgcGainNode;
  if (!audioCtx || audioCtx.state === 'closed') return null;
  try {
    eqAgcGainNode = audioCtx.createGain();
    eqAgcGainNode.gain.value = eqLoudnessEnabled ? eqAgcGain : 1;
    return eqAgcGainNode;
  } catch (e) {
    eqAgcGainNode = null;
    return null;
  }
}
// 断开并清空当前主图 EQ 链（含 AGC 节点）。由 08 的 disconnectAudioGraphNodes 调用。
function eqDisconnectChain() {
  if (Array.isArray(eqFilters)) {
    eqFilters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
  }
  eqFilters = [];
  if (eqAgcGainNode) {
    try { eqAgcGainNode.disconnect(); } catch (e) { }
    eqAgcGainNode = null;
  }
  eqAgcLastAt = 0;
}
// 在主图 input（analyser）与 output（gainNode / analysisSinkNode）之间插入 10 段 EQ + AGC。
// 返回 true 表示已接通 EQ 链；返回 false 表示未接线（此时调用方必须自己把 input 直连 output）——
// 本函数不替调用方做直连，避免“失败时又接了一遍”的重复连接歧义。
function applyEqChain(input, output) {
  if (!input || !output || !audioCtx || audioCtx.state === 'closed') return false;
  eqDisconnectChain();
  var filters = [];
  var agcNode = null;
  try {
    filters = buildEqFilterChain();
    if (!Array.isArray(filters) || filters.length !== EQ_BAND_COUNT) {
      if (Array.isArray(filters)) filters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
      return false;
    }
    agcNode = ensureEqAgcGainNode();
    if (!agcNode) {
      filters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
      return false;
    }
    eqFilters = filters;
    try { input.disconnect(); } catch (e) { }
    input.connect(filters[0]);
    filters[filters.length - 1].connect(agcNode);
    agcNode.connect(output);
    return true;
  } catch (err) {
    filters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
    if (agcNode) { try { agcNode.disconnect(); } catch (e) { } }
    eqFilters = [];
    eqAgcGainNode = null;
    eqAgcLastAt = 0;
    console.warn('[EQ] chain wiring failed:', err && (err.message || err));
    return false;
  }
}
// 为独立音频图（Cuefield B deck 预载图）创建一套“待采纳”的 EQ 链节点。
// 只建节点不接线（也不碰全局 eqFilters / eqAgcGainNode —— B deck 与正在播放的 A deck
// 共用同一个 AudioContext，若复用全局 AGC 节点会把两路信号汇进同一增益节点）。
// 调用方接线：input → filters[0] → … → filters[9] → agcGainNode → output。
function createPreparedEqChain() {
  if (!audioCtx || audioCtx.state === 'closed') return null;
  var filters = buildEqFilterChain();
  if (!Array.isArray(filters) || filters.length !== EQ_BAND_COUNT) {
    if (Array.isArray(filters)) filters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
    return null;
  }
  var agcNode = null;
  try {
    agcNode = audioCtx.createGain();
    agcNode.gain.value = eqLoudnessEnabled ? eqAgcGain : 1;
  } catch (e) {
    agcNode = null;
  }
  if (!agcNode) {
    filters.forEach(function (f) { try { f.disconnect(); } catch (e) { } });
    return null;
  }
  return { filters: filters, agcGainNode: agcNode };
}
// 采纳 Cuefield 预载图（preparedGraph 由 18-cuefield 构建）里已经接好的 EQ 链为当前主链。
// 预载图里的节点已按 input(analyser) → eqFilters → agcGainNode → gainNode 接好，无需重接。
// 返回 false 时会把预载图里残留的 EQ/AGC 节点断开并清空引用，调用方随后应调用
// applyEqChain(analyser, gainNode) 回退重建一条新链。
function adoptEqChainFromPreparedGraph(graph) {
  if (!graph || !audioCtx || audioCtx.state === 'closed') return false;
  var filters = Array.isArray(graph.eqFilters) ? graph.eqFilters : [];
  var agcNode = graph.agcGainNode || null;
  var usable = filters.length === EQ_BAND_COUNT && !!agcNode && agcNode.context === audioCtx;
  if (usable) {
    for (var i = 0; i < filters.length; i++) {
      if (!filters[i] || filters[i].context !== audioCtx) { usable = false; break; }
    }
  }
  if (!usable) {
    filters.forEach(function (f) { try { if (f) f.disconnect(); } catch (e) { } });
    if (agcNode) { try { agcNode.disconnect(); } catch (e) { } }
    graph.eqFilters = null;
    graph.agcGainNode = null;
    return false;
  }
  eqFilters = filters;
  eqAgcGainNode = agcNode;
  graph.eqFilters = null;
  graph.agcGainNode = null;
  applyEqGainsToLiveChain();
  try { eqAgcGainNode.gain.value = eqLoudnessEnabled ? eqAgcGain : 1; } catch (e) { }
  eqAgcLastAt = 0;
  if (eqLoudnessEnabled) startEqAgcLoop();
  return true;
}
// 切歌 / 换源时复位 AGC 增益（回到 1.0，避免把上一首的补偿带到下一首开头）。
// 同一专辑的无缝衔接（album-gapless-handoff）保留当前增益，避免可闻的响度阶跃。
function eqResetAgcForSourceSwitch(reason) {
  if (reason === 'album-gapless-handoff') return;
  eqAgcGain = 1;
  eqAgcLastAt = 0;
  if (eqAgcGainNode) {
    try { eqAgcGainNode.gain.value = eqLoudnessEnabled ? eqAgcGain : 1; } catch (e) { }
  }
}

// ------------------------------------------------------------
//  AGC（响度归一化）
// ------------------------------------------------------------
function eqAgcMeasuredLevel() {
  if (!analyser) return 0;
  try {
    if (typeof timeDomainData === 'undefined') return 0;
    analyser.getByteTimeDomainData(timeDomainData);
    var sum = 0;
    var n = 0;
    var step = Math.max(1, Math.floor(timeDomainData.length / 128));
    for (var i = 0; i < timeDomainData.length; i += step) {
      var v = (timeDomainData[i] - 128) / 128;
      sum += v * v;
      n++;
    }
    return Math.sqrt(sum / Math.max(1, n));
  } catch (e) {
    return 0;
  }
}
function eqAgcNow(nowMs) {
  if (typeof nowMs === 'number' && isFinite(nowMs)) return nowMs;
  try { return performance.now(); } catch (e) { return Date.now(); }
}
function tickEqAgc(nowMs) {
  if (!eqLoudnessEnabled) { eqAgcFrame = 0; return; }
  var now = eqAgcNow(nowMs);
  var audible = !!(audio && !audio.paused && !audio.ended && audio.src && !audio.muted);
  // 主音量被拉到 0 时 audio 元素并未被静音（08 只把 output gain 写 0），此时不能拉高补偿。
  if (audible && typeof targetVolume === 'number' && targetVolume <= 0.001) audible = false;
  if (audible && eqAgcGainNode && eqAgcGainNode.context === audioCtx && analyser) {
    var level = eqAgcMeasuredLevel();
    var levelDb = level > 0.00001 ? (20 * Math.log10(level)) : -90;
    var deltaDb = Math.max(-EQ_AGC_MAX_COMPENSATION_DB, Math.min(EQ_AGC_MAX_COMPENSATION_DB, EQ_AGC_TARGET_DB - levelDb));
    var targetGain = Math.pow(10, deltaDb / 20);
    var dt = eqAgcLastAt ? Math.min(0.5, Math.max(0.016, (now - eqAgcLastAt) / 1000)) : 0.05;
    // 慢速 attack / release 平滑（一阶低通），避免泵浦效应与爆音
    var coef = 1 - Math.exp(-dt / (targetGain > eqAgcGain ? EQ_AGC_ATTACK_SECONDS : EQ_AGC_RELEASE_SECONDS));
    eqAgcGain += (targetGain - eqAgcGain) * coef;
    if (!isFinite(eqAgcGain) || eqAgcGain <= 0) eqAgcGain = 1;
    try { eqAgcGainNode.gain.value = eqAgcGain; } catch (e) { }
    eqAgcLastAt = now;
  } else {
    eqAgcLastAt = 0;
  }
  if (typeof requestAnimationFrame === 'function') eqAgcFrame = requestAnimationFrame(tickEqAgc);
  else eqAgcFrame = 0;
}
function startEqAgcLoop() {
  if (!eqLoudnessEnabled) return;
  if (typeof requestAnimationFrame !== 'function') return;
  if (eqAgcFrame) { try { cancelAnimationFrame(eqAgcFrame); } catch (e) { } }
  eqAgcLastAt = 0;
  eqAgcFrame = requestAnimationFrame(tickEqAgc);
}
function stopEqAgcLoop() {
  if (eqAgcFrame && typeof cancelAnimationFrame === 'function') {
    try { cancelAnimationFrame(eqAgcFrame); } catch (e) { }
  }
  eqAgcFrame = 0;
  eqAgcLastAt = 0;
}

// ------------------------------------------------------------
//  EQ 状态修改（UI 与外部调用共用）
// ------------------------------------------------------------
function showEqToast(text) {
  if (!text) return;
  if (typeof showToast === 'function') {
    try { showToast(text); } catch (e) { }
  }
}
function setEqBandGain(index, db) {
  index = Number(index) | 0;
  if (index < 0 || index >= EQ_BAND_COUNT) return;
  eqGains[index] = eqClampDb(Number(db) || 0);
  if (eqLiveChainReady()) {
    try { eqFilters[index].gain.value = eqGains[index]; } catch (e) { }
  }
  if (eqPreset !== 'custom') eqPreset = 'custom';
  saveEqPreference();
  updateEqUi();
}
function applyEqPreset(name) {
  if (EQ_PRESET_NAMES.indexOf(name) < 0) name = 'flat';
  eqGains = eqPresetCurve(name).slice();
  eqPreset = name;
  applyEqGainsToLiveChain();
  saveEqPreference();
  updateEqUi();
}
function resetEqAll() {
  eqGains = defaultEqGains();
  eqPreset = 'flat';
  applyEqGainsToLiveChain();
  saveEqPreference();
  updateEqUi();
}
// 内部：把当前全局 eqGains/eqPreset/eqLoudnessEnabled 落到运行中的滤波链、AGC 节点与 loop。
function applyEqRuntimeState() {
  applyEqGainsToLiveChain();
  if (eqLoudnessEnabled) {
    if (!eqAgcGainNode) ensureEqAgcGainNode();
    if (eqAgcGainNode) {
      try { eqAgcGainNode.gain.value = eqAgcGain; } catch (e) { }
    }
    startEqAgcLoop();
  } else {
    eqAgcGain = 1;
    if (eqAgcGainNode) {
      try { eqAgcGainNode.gain.value = 1; } catch (e) { }
    }
    stopEqAgcLoop();
  }
}
function setEqLoudnessEnabled(on) {
  var next = !!on;
  eqLoudnessEnabled = next;
  applyEqRuntimeState();
  saveEqPreference();
  updateEqUi();
}
// 统一外部入口（存档恢复 / 其它模块）：
//   applyEqSettings()            → 重新读 localStorage（readEqPreference）并整体应用
//   applyEqSettings(settings)    → 用给定 {gains, preset, loudness} 应用（缺省/非法值回退默认）
// 负责：运行时全局 → 运行中滤波链 → AGC 节点与 loop 启停 → 存盘 → UI 刷新。恒返回 true。
function applyEqSettings(settings) {
  var next = settings;
  if (next == null) next = readEqPreference();
  if (typeof next !== 'object') next = {};
  var gains = defaultEqGains();
  if (Array.isArray(next.gains) && next.gains.length === EQ_BAND_COUNT) {
    gains = next.gains.map(function (g) { return eqClampDb(Number(g) || 0); });
  }
  var preset = 'custom';
  if (typeof next.preset === 'string' && next.preset) preset = next.preset;
  else {
    var allZero = true;
    for (var i = 0; i < gains.length; i++) {
      if (Math.abs(gains[i]) > 0.001) { allZero = false; break; }
    }
    preset = allZero ? 'flat' : 'custom';
  }
  eqGains = gains;
  eqPreset = preset;
  eqLoudnessEnabled = next.loudness === undefined ? false : !!next.loudness;
  applyEqRuntimeState();
  saveEqPreference();
  updateEqUi();
  return true;
}

// ------------------------------------------------------------
//  均衡器面板 UI（动态注入，不改 14-player-controls.js / index.html）
//  按钮：#eq-btn 插在左侧歌单面板头部图标行 #playlist-panel .queue-head-act（图钉/随机右侧，
//        二改版也是把均衡器放左侧面板而非底栏；底栏在 1280 窗口放不下 9 个模式按钮）；
//        旧布局（无左面板时）退回 #controls .control-cluster.modes；
//  面板：#eq-popover 挂 document.body（fixed 定位，脱离底栏的层叠/裁剪/backdrop-filter 上下文）。
// ------------------------------------------------------------
function eqFreqLabel(hz) {
  return hz >= 1000 ? (hz / 1000) + 'k' : String(hz);
}
function eqDbLabel(db) {
  var v = Math.round((Number(db) || 0) * 10) / 10;
  if (Math.abs(v) < 0.05) v = 0;
  return (v > 0 ? '+' : '') + v + ' dB';
}
function eqIsEngaged() {
  if (eqLoudnessEnabled) return true;
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    if (Math.abs(Number(eqGains[i]) || 0) > 0.001) return true;
  }
  return false;
}
function buildEqualizerDom() {
  var wrap = document.createElement('div');
  wrap.id = 'eq-control';
  wrap.className = 'eq-control';
  var btn = document.createElement('button');
  btn.type = 'button';
  btn.id = 'eq-btn';
  btn.className = 'ctrl-btn eq-btn';
  btn.title = eqControlsText('eq_btn_title', '均衡器 / 响度归一化');
  btn.setAttribute('aria-label', eqControlsText('eq_aria_label', '均衡器'));
  btn.setAttribute('aria-haspopup', 'dialog');
  btn.setAttribute('aria-expanded', 'false');
  btn.setAttribute('aria-controls', 'eq-popover');
  btn.innerHTML = '<svg width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24" aria-hidden="true">'
    + '<path d="M5 5v14"/><path d="M12 5v14"/><path d="M19 5v14"/>'
    + '<circle cx="5" cy="8" r="2"/><circle cx="12" cy="16" r="2"/><circle cx="19" cy="11" r="2"/></svg>';

  var pop = document.createElement('div');
  pop.id = 'eq-popover';
  pop.className = 'eq-popover';
  pop.setAttribute('role', 'dialog');
  pop.setAttribute('aria-label', eqControlsText('eq_title', '均衡器'));
  pop.setAttribute('aria-hidden', 'true');
  pop.addEventListener('click', function (e) { e.stopPropagation(); });

  var head = document.createElement('div');
  head.className = 'eq-head';
  var title = document.createElement('span');
  title.className = 'eq-title';
  title.textContent = eqControlsText('eq_title', '均衡器');
  var presetGroup = document.createElement('div');
  presetGroup.id = 'eq-preset-buttons';
  presetGroup.className = 'eq-preset-group';
  presetGroup.setAttribute('role', 'group');
  presetGroup.setAttribute('aria-label', eqControlsText('eq_preset_group', 'EQ 预设'));
  var presetButtons = [];
  EQ_UI_PRESET_OPTIONS.forEach(function (p) {
    var b = document.createElement('button');
    b.type = 'button';
    b.className = 'eq-preset-btn';
    b.setAttribute('data-preset', p.id);
    var label = eqControlsText(p.key, p.fallback);
    b.textContent = label;
    b.title = eqControlsText('eq_preset_title', 'EQ 预设：{name}', { name: label });
    b.setAttribute('aria-pressed', 'false');
    presetGroup.appendChild(b);
    presetButtons.push(b);
  });
  var customChip = document.createElement('span');
  customChip.id = 'eq-preset-custom';
  customChip.className = 'eq-preset-chip';
  customChip.setAttribute('data-preset', 'custom');
  customChip.textContent = eqControlsText('eq_preset_custom', '自定义');
  customChip.hidden = true;
  presetGroup.appendChild(customChip);
  var resetBtn = document.createElement('button');
  resetBtn.type = 'button';
  resetBtn.id = 'eq-reset-btn';
  resetBtn.className = 'eq-mini-btn eq-reset-btn';
  resetBtn.textContent = eqControlsText('eq_reset', '复位');
  resetBtn.title = eqControlsText('eq_reset_title', '一键复位（全部归零）');
  head.appendChild(title);
  head.appendChild(presetGroup);
  head.appendChild(resetBtn);
  pop.appendChild(head);

  // 10 段滑杆（常显，不做折叠；步进 0.5 dB 以便与含 .5 的预设曲线完全对齐）
  var bands = document.createElement('div');
  bands.id = 'eq-bands';
  bands.className = 'eq-bands';
  var sliders = [];
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    var row = document.createElement('div');
    row.className = 'eq-band-row';
    var label = document.createElement('label');
    label.className = 'eq-band-freq';
    label.textContent = eqFreqLabel(EQ_FREQUENCIES[i]) + 'Hz';
    label.title = EQ_FREQUENCIES[i] + ' Hz';
    var sliderId = 'eq-band-' + i;
    label.setAttribute('for', sliderId);
    var slider = document.createElement('input');
    slider.type = 'range';
    slider.id = sliderId;
    slider.className = 'eq-band-slider';
    slider.min = String(-EQ_GAIN_RANGE_DB);
    slider.max = String(EQ_GAIN_RANGE_DB);
    slider.step = '0.5';
    slider.value = String(eqGains[i]);
    slider.setAttribute('aria-label', eqControlsText('eq_band_aria', '{hz}Hz 增益', { hz: EQ_FREQUENCIES[i] }));
    slider.dataset.index = String(i);
    var value = document.createElement('span');
    value.className = 'eq-band-value';
    value.textContent = eqDbLabel(eqGains[i]);
    row.appendChild(label);
    row.appendChild(slider);
    row.appendChild(value);
    bands.appendChild(row);
    sliders.push(slider);
  }
  pop.appendChild(bands);

  // 响度归一化开关
  var loudRow = document.createElement('div');
  loudRow.className = 'eq-loud-row';
  var loudLabel = document.createElement('label');
  loudLabel.className = 'eq-loud-label';
  loudLabel.setAttribute('for', 'eq-loudness-toggle');
  var loudCheck = document.createElement('input');
  loudCheck.type = 'checkbox';
  loudCheck.id = 'eq-loudness-toggle';
  loudCheck.checked = !!eqLoudnessEnabled;
  loudLabel.appendChild(loudCheck);
  var loudText = document.createElement('span');
  loudText.className = 'eq-loud-text';
  loudText.textContent = eqControlsText('eq_loudness', '响度归一化');
  loudLabel.appendChild(loudText);
  var loudHint = document.createElement('span');
  loudHint.id = 'eq-agc-hint';
  loudHint.className = 'eq-agc-hint';
  loudHint.textContent = eqControlsText('eq_agc_hint', '目标 -18dBFS · 补偿 ±6dB');
  loudRow.appendChild(loudLabel);
  loudRow.appendChild(loudHint);
  pop.appendChild(loudRow);

  wrap.appendChild(btn);
  return { wrap: wrap, btn: btn, pop: pop, presetButtons: presetButtons, customChip: customChip, resetBtn: resetBtn, sliders: sliders, loudCheck: loudCheck };
}
function isEqPanelOpen() {
  var w = document.getElementById('eq-control');
  return !!(w && w.classList.contains('open'));
}
// 面板 fixed 定位：按钮在左侧歌单面板头部时贴着面板右侧打开（不盖住队列列表）；
// 否则退回旧规则——按钮正上方居中、不够高翻到下方，水平夹在视口内。
function positionEqPopover() {
  var btn = (eqUiRefs && eqUiRefs.btn) || document.getElementById('eq-btn');
  var pop = (eqUiRefs && eqUiRefs.pop) || document.getElementById('eq-popover');
  if (!btn || !pop) return;
  var rect = btn.getBoundingClientRect();
  pop.style.display = 'block';
  pop.style.visibility = 'hidden';
  var pw = pop.offsetWidth || 320;
  var ph = pop.offsetHeight || 380;
  var vw = window.innerWidth || document.documentElement.clientWidth || 1280;
  var vh = window.innerHeight || document.documentElement.clientHeight || 720;
  var gap = 10;
  var panel = btn.closest ? btn.closest('#playlist-panel') : null;
  var panelRect = panel ? panel.getBoundingClientRect() : null;
  var beside = !!(panelRect && panelRect.width > 0 && panelRect.right > 0
    && panelRect.right + gap + pw <= vw - 8);
  var left, top;
  if (beside) {
    left = Math.round(panelRect.right + gap);
    top = Math.round(rect.top - 8);
    if (top + ph > vh - 8) top = Math.max(8, vh - ph - 8);
  } else {
    left = Math.round(rect.left + rect.width / 2 - pw / 2);
    left = Math.max(8, Math.min(left, Math.max(8, vw - pw - 8)));
    top = Math.round(rect.top - ph - gap);
    if (top < 8) {
      top = Math.round(rect.bottom + gap);
      if (top + ph > vh - 8) top = Math.max(8, vh - ph - 8);
    }
  }
  pop.style.left = left + 'px';
  pop.style.top = top + 'px';
  pop.style.visibility = '';
}
function openEqPopover() {
  var ui = eqUiRefs;
  if (!ui || !ui.wrap || !ui.pop) return;
  // 与音量面板互斥：先收音量浮层（handoff-closing 只隐藏一瞬，不会残留 open 状态）
  if (typeof closeVolumePanel === 'function') { try { closeVolumePanel(true); } catch (e) { } }
  ui.wrap.classList.add('open');
  ui.btn.setAttribute('aria-expanded', 'true');
  ui.pop.setAttribute('aria-hidden', 'false');
  positionEqPopover();
  updateEqUi();
}
function closeEqPopover() {
  var wrap = document.getElementById('eq-control');
  if (wrap) wrap.classList.remove('open');
  var btn = document.getElementById('eq-btn');
  if (btn) btn.setAttribute('aria-expanded', 'false');
  var pop = document.getElementById('eq-popover');
  if (pop) {
    pop.style.display = 'none';
    pop.style.visibility = '';
    pop.setAttribute('aria-hidden', 'true');
  }
}
function toggleEqualizerPanel(e) {
  if (e) e.stopPropagation();
  var wrap = document.getElementById('eq-control');
  if (!wrap) return;
  if (!wrap.classList.contains('open')) openEqPopover();
  else closeEqPopover();
}
function updateEqUi() {
  var sliders = document.querySelectorAll('#eq-bands input[type="range"]');
  var values = document.querySelectorAll('#eq-bands .eq-band-value');
  for (var i = 0; i < EQ_BAND_COUNT; i++) {
    if (sliders[i] && Math.abs(parseFloat(sliders[i].value) - eqGains[i]) > 0.001) sliders[i].value = eqGains[i];
    if (values[i]) values[i].textContent = eqDbLabel(eqGains[i]);
  }
  var btns = document.querySelectorAll('#eq-preset-buttons .eq-preset-btn');
  var activePreset = EQ_PRESET_NAMES.indexOf(eqPreset) >= 0 ? eqPreset : 'custom';
  for (var bi = 0; bi < btns.length; bi++) {
    var isActive = btns[bi].getAttribute('data-preset') === activePreset;
    btns[bi].classList.toggle('active', isActive);
    btns[bi].setAttribute('aria-pressed', isActive ? 'true' : 'false');
  }
  var chip = document.getElementById('eq-preset-custom');
  if (chip) chip.hidden = activePreset !== 'custom';
  var loud = document.getElementById('eq-loudness-toggle');
  if (loud && loud.checked !== !!eqLoudnessEnabled) loud.checked = !!eqLoudnessEnabled;
  var btn = document.getElementById('eq-btn');
  if (btn) btn.classList.toggle('eq-active', eqIsEngaged());
}
// 语言切换后刷新注入 DOM 的文案（i18n 缺 key 时退回内置中文兜底）。
function applyEqUiTranslations() {
  var btn = document.getElementById('eq-btn');
  if (btn) {
    btn.title = eqControlsText('eq_btn_title', '均衡器 / 响度归一化');
    btn.setAttribute('aria-label', eqControlsText('eq_aria_label', '均衡器'));
  }
  var pop = document.getElementById('eq-popover');
  if (pop) pop.setAttribute('aria-label', eqControlsText('eq_title', '均衡器'));
  var title = pop && pop.querySelector('.eq-title');
  if (title) title.textContent = eqControlsText('eq_title', '均衡器');
  var group = pop && pop.querySelector('.eq-preset-group');
  if (group) group.setAttribute('aria-label', eqControlsText('eq_preset_group', 'EQ 预设'));
  var presetBtns = pop ? pop.querySelectorAll('.eq-preset-btn') : [];
  for (var bi = 0; bi < presetBtns.length; bi++) {
    var pid = presetBtns[bi].getAttribute('data-preset');
    var opt = null;
    for (var oi = 0; oi < EQ_UI_PRESET_OPTIONS.length; oi++) {
      if (EQ_UI_PRESET_OPTIONS[oi].id === pid) { opt = EQ_UI_PRESET_OPTIONS[oi]; break; }
    }
    if (!opt) continue;
    var plabel = eqControlsText(opt.key, opt.fallback);
    presetBtns[bi].textContent = plabel;
    presetBtns[bi].title = eqControlsText('eq_preset_title', 'EQ 预设：{name}', { name: plabel });
  }
  var chip = document.getElementById('eq-preset-custom');
  if (chip) chip.textContent = eqControlsText('eq_preset_custom', '自定义');
  var reset = document.getElementById('eq-reset-btn');
  if (reset) {
    reset.textContent = eqControlsText('eq_reset', '复位');
    reset.title = eqControlsText('eq_reset_title', '一键复位（全部归零）');
  }
  var loudText = pop && pop.querySelector('.eq-loud-text');
  if (loudText) loudText.textContent = eqControlsText('eq_loudness', '响度归一化');
  var hint = document.getElementById('eq-agc-hint');
  if (hint) hint.textContent = eqControlsText('eq_agc_hint', '目标 -18dBFS · 补偿 ±6dB');
  var sliders = pop ? pop.querySelectorAll('.eq-band-slider') : [];
  for (var si = 0; si < sliders.length && si < EQ_BAND_COUNT; si++) {
    sliders[si].setAttribute('aria-label', eqControlsText('eq_band_aria', '{hz}Hz 增益', { hz: EQ_FREQUENCIES[si] }));
    sliders[si].title = eqFreqLabel(EQ_FREQUENCIES[si]) + 'Hz';
  }
}
function initEqualizerUi() {
  if (document.getElementById('eq-control')) {
    if (!eqUiRefs) eqUiRefs = { wrap: document.getElementById('eq-control'), btn: document.getElementById('eq-btn'), pop: document.getElementById('eq-popover') };
    applyEqUiTranslations();
    updateEqUi();
    return;
  }
  var headAct = document.querySelector('#playlist-panel .queue-head-act');
  var modesCluster = document.querySelector('#controls .control-cluster.modes');
  if (!headAct && !modesCluster) return;
  var ui = buildEqualizerDom();
  eqUiRefs = ui;
  if (headAct) headAct.appendChild(ui.wrap);
  else modesCluster.appendChild(ui.wrap);
  document.body.appendChild(ui.pop);

  ui.btn.addEventListener('click', function (e) { toggleEqualizerPanel(e); });
  ui.sliders.forEach(function (slider) {
    slider.addEventListener('input', function () {
      var idx = Number(slider.dataset.index) | 0;
      setEqBandGain(idx, Number(slider.value));
    });
    slider.addEventListener('change', function () {
      var idx = Number(slider.dataset.index) | 0;
      showEqToast(eqControlsText('eq_band_toast', 'EQ {band}：{value}', { band: eqFreqLabel(EQ_FREQUENCIES[idx]) + 'Hz', value: eqDbLabel(eqGains[idx]) }));
    });
  });
  ui.presetButtons.forEach(function (b) {
    b.addEventListener('click', function () { applyEqPreset(b.getAttribute('data-preset')); });
  });
  ui.resetBtn.addEventListener('click', function () {
    resetEqAll();
    showEqToast(eqControlsText('eq_reset_done', '均衡器已复位'));
  });
  ui.loudCheck.addEventListener('change', function () {
    setEqLoudnessEnabled(ui.loudCheck.checked);
    showEqToast(ui.loudCheck.checked ? eqControlsText('eq_loudness_on', '响度归一化已开启') : eqControlsText('eq_loudness_off', '响度归一化已关闭'));
  });
  ui.pop.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') { e.stopPropagation(); closeEqPopover(); try { ui.btn.focus(); } catch (err) { } }
  });
  // 与音量面板互斥：鼠标移到音量控件上（08 的 hover 会自动展开音量浮层）时收起 EQ 浮层
  var volumeControl = document.getElementById('volume-control');
  if (volumeControl && !volumeControl._eqVolumeHoverBound) {
    volumeControl._eqVolumeHoverBound = true;
    volumeControl.addEventListener('mouseenter', function () { if (isEqPanelOpen()) closeEqPopover(); });
  }
  window.addEventListener('resize', function () { if (isEqPanelOpen()) positionEqPopover(); });
  // 底部控制条自动隐藏只识别 #bottom-bar / mini-queue / handle 上的指针；EQ 浮层挂在 body 上，
  // 指针移进浮层调滑杆时会被判成“离开控制条”。这里（注册晚于 04/02 的全局 mousemove，后执行）
  // 把底栏继续保持可见，避免调 EQ 时底栏消失。
  window.addEventListener('mousemove', function (e) {
    if (!isEqPanelOpen() || !ui.pop || !ui.pop.contains(e.target)) return;
    if (typeof revealBottomControls === 'function') revealBottomControls(900);
  }, { passive: true });
  document.addEventListener('click', function (e) {
    var wrap = document.getElementById('eq-control');
    var pop = document.getElementById('eq-popover');
    if (!wrap || !pop) return;
    if (!wrap.contains(e.target) && !pop.contains(e.target)) closeEqPopover();
  });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && isEqPanelOpen()) closeEqPopover();
  });
  if (typeof window !== 'undefined' && window.MineradioI18n && typeof window.MineradioI18n.onLanguageChange === 'function') {
    window.MineradioI18n.onLanguageChange(function () {
      applyEqUiTranslations();
      updateEqUi();
    });
  }
  applyEqUiTranslations();
  updateEqUi();
  if (eqLoudnessEnabled) startEqAgcLoop();
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', initEqualizerUi);
  else initEqualizerUi();
}

// ------------------------------------------------------------
//  命名空间（供存档扩展 / 调试 / 其它模块使用；顶层全局函数同样可用）
// ------------------------------------------------------------
if (typeof window !== 'undefined') {
  window.MineradioEq = {
    EQ_FREQUENCIES: EQ_FREQUENCIES,
    EQ_GAIN_RANGE_DB: EQ_GAIN_RANGE_DB,
    EQ_STORE_KEY: EQ_STORE_KEY,
    EQ_AGC_TARGET_DB: EQ_AGC_TARGET_DB,
    EQ_AGC_MAX_COMPENSATION_DB: EQ_AGC_MAX_COMPENSATION_DB,
    defaultEqGains: defaultEqGains,
    eqPresetCurve: eqPresetCurve,
    readEqPreference: readEqPreference,
    saveEqPreference: saveEqPreference,
    applyEqGainsToLiveChain: applyEqGainsToLiveChain,
    applyEqPreset: applyEqPreset,
    resetEqAll: resetEqAll,
    setEqBandGain: setEqBandGain,
    setEqLoudnessEnabled: setEqLoudnessEnabled,
    applyEqSettings: applyEqSettings,
    startEqAgcLoop: startEqAgcLoop,
    stopEqAgcLoop: stopEqAgcLoop,
    tickEqAgc: tickEqAgc,
    updateEqUi: updateEqUi,
    initEqualizerUi: initEqualizerUi,
    isEqPanelOpen: isEqPanelOpen,
    openEqPopover: openEqPopover,
    closeEqPopover: closeEqPopover
  };
}
