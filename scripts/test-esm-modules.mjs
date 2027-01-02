#!/usr/bin/env node
// ESM 叶子模块（期 2）行为测试 —— 不依赖浏览器，直接 import public/js 下的真实 ESM 文件。
//
// 覆盖：
//   1. core/i18n.js：语言码归一、7 语言词表齐全、t() 插值与回退、setLanguage 后
//      <html lang> / localStorage / 标点切换、onLanguageChange 广播；
//   2. legacy/bridge.js：installLegacyBridges() 把迁移后的模块挂回 classic 侧依赖的
//      window 名、排队 5 个 boot 钩子、幂等；
//   3. 迁移后的模块对外契约：MineradioSleepTimer / MineradioMusicWidget / haloApi /
//      彩蛋纯函数（与迁移前同名同签名）；
//   4. store 收口（期 3a）：store/playback.js 与 store/audio.js 的默认值、patch/subscribe、
//      getter 引用语义，以及 legacy/bridge-state.js 访问器桥（含 classic `var` 赋值走 setter）。
//
// 用法：node --disable-warning=MODULE_TYPELESS_PACKAGE_JSON scripts/test-esm-modules.mjs
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const PUBLIC = path.join(ROOT, 'public');
const LANGS = ['zh_cn', 'zh_tw', 'zh_hk', 'en_us', 'es_es', 'ja_jp', 'ru_ru'];

let passed = 0;
function assert(cond, msg) {
  if (!cond) throw new Error('ASSERT: ' + msg);
  passed += 1;
}
function showValue(value) {
  try { return JSON.stringify(value); } catch { return String(value); }
}
function eq(actual, expected, msg) {
  assert(actual === expected, `${msg}（期望 ${showValue(expected)}，实际 ${showValue(actual)}）`);
}

// ── 最小浏览器环境桩 ──────────────────────────────────────────────────────────
const storage = new Map();
const localeRequests = [];
globalThis.localStorage = {
  getItem(k) { return storage.has(k) ? storage.get(k) : null; },
  setItem(k, v) { storage.set(k, String(v)); },
  removeItem(k) { storage.delete(k); },
};
globalThis.XMLHttpRequest = class FakeXHR {
  open(method, url) { this.url = String(url); this.status = 0; this.responseText = ''; }
  send() {
    localeRequests.push(this.url);
    const m = /locales\/([a-z_]+)\.json/.exec(this.url);
    if (!m) { this.status = 404; if (this.onerror) this.onerror(); return; }
    try {
      this.responseText = fs.readFileSync(path.join(PUBLIC, 'locales', m[1] + '.json'), 'utf8');
      this.status = 200;
    } catch {
      this.status = 404;
    }
    if (this.onload) this.onload();
  }
};
const langListeners = [];
globalThis.document = {
  readyState: 'complete',
  documentElement: { lang: '', style: {} },
  head: { appendChild() {} },
  body: { appendChild() {} },
  querySelectorAll() { return []; },
  querySelector() { return null; },
  getElementById() { return null; },
  addEventListener() {},
  createElement() { return { style: {}, setAttribute() {}, appendChild() {} }; },
};
globalThis.addEventListener = () => {};
globalThis.removeEventListener = () => {};
globalThis.window = globalThis;

const importPublic = (rel) => import(pathToFileURL(path.join(PUBLIC, rel)).href);

// ── 1. core/i18n.js ───────────────────────────────────────────────────────────
const i18nModule = await importPublic('js/core/i18n.js');
const i18n = i18nModule.MineradioI18n;
const { normalizeLang, t } = i18nModule;

const normalizeCases = [
  ['zh-TW', 'zh_tw'], ['zh-Hant', 'zh_tw'], ['zh-HK', 'zh_hk'], ['zh-MO', 'zh_hk'],
  ['zh-CN', 'zh_cn'], ['zh', 'zh_cn'], ['en-US', 'en_us'], ['en', 'en_us'],
  ['es-MX', 'es_es'], ['ja', 'ja_jp'], ['ru-RU', 'ru_ru'], ['fr-FR', 'zh_cn'], ['', 'zh_cn'],
];
for (const [input, expected] of normalizeCases) eq(normalizeLang(input), expected, `normalizeLang(${JSON.stringify(input)})`);
eq(i18n.getSupportedLangs().join(','), LANGS.join(','), 'getSupportedLangs 与 7 份语言包一致');
eq(i18n.langLabel('zh-TW'), '繁體中文（台灣）', 'langLabel 走归一化');

// 7 份词典都能加载且 key 集合一致（缺键回退链依赖它们齐全）。
const zhDict = await i18n.loadLocale('zh_cn');
const zhKeys = Object.keys(zhDict).sort();
assert(zhKeys.length > 3000, `zh_cn 词典应有 3000+ 键，实际 ${zhKeys.length}`);
for (const lang of LANGS) {
  const dict = await i18n.loadLocale(lang);
  const keys = Object.keys(dict).sort();
  eq(keys.length, zhKeys.length, `${lang}.json 键数与 zh_cn 一致`);
  const missing = zhKeys.filter((k) => !(k in dict));
  eq(missing.length, 0, `${lang}.json 无缺键`);
}

// t() 插值 + 缺键返回键名（迁移前语义）。
eq(typeof zhDict.sleep_timer_toast_set, 'string', '夹具键 sleep_timer_toast_set 存在');
eq(
  t('sleep_timer_toast_set', { m: 30 }),
  zhDict.sleep_timer_toast_set.replace('{m}', '30'),
  't() 把 {m} 替换成参数',
);
eq(t('__definitely_missing_key__'), '__definitely_missing_key__', '缺键返回键名本身');

// setLanguage：写 localStorage、更新 <html lang>、广播 (next, previous)、标点随语言走。
i18n.onLanguageChange(function (next, previous) { langListeners.push([next, previous]); });
await i18n.setLanguage('en_us');
eq(i18n.getLanguage(), 'en_us', 'setLanguage 后 getLanguage');
eq(document.documentElement.lang, 'en', 'en_us 对应 BCP47 "en"');
eq(storage.get('mineradio-lang'), 'en_us', 'setLanguage 持久化到 localStorage');
eq(i18n.sentenceEnd(), '.', '英文句末标点');
assert(
  langListeners.some(([next, prev]) => next === 'en_us' && prev === 'zh_cn'),
  'onLanguageChange 广播 (en_us, zh_cn)',
);
const enDict = await i18n.loadLocale('en_us');
eq(t('sleep_timer_toast_set', { m: 45 }), enDict.sleep_timer_toast_set.replace('{m}', '45'), '切英文后 t() 读英文词表');

await i18n.setLanguage('ja_jp');
eq(document.documentElement.lang, 'ja', 'ja_jp 对应 BCP47 "ja"');
eq(i18n.sentenceEnd(), '。', '日文句末标点');

// ── 2. legacy/bridge.js + 迁移后的模块对外契约 ────────────────────────────────
const bridgeModule = await importPublic('js/legacy/bridge.js');
const sleepTimer = await importPublic('js/features/playback/sleep-timer.js');
const musicWidget = await importPublic('js/features/playback/music-widget-sync.js');
const halo = await importPublic('js/features/shell/halo-sync.js');
const easterEgg = await importPublic('js/features/account/easter-egg.js');

assert(typeof bridgeModule.installLegacyBridges === 'function', 'bridge 导出 installLegacyBridges');
bridgeModule.installLegacyBridges();

eq(window.MineradioI18n, i18n, 'bridge 把同一个 i18n 实例挂到 window');
eq(window.__MINERADIO_BRIDGES_INSTALLED__, true, '装桥打标记');
assert(Array.isArray(window.__mineradioBootHooks) && window.__mineradioBootHooks.length === 6, '排队 6 个 boot 钩子（睡眠/悬浮窗/Halo/彩蛋/登录弹窗/商籁歌词）');
assert(window.__mineradioBootHooks.every((fn) => typeof fn === 'function'), 'boot 钩子都是函数');

// classic 侧按裸名读的 window 名。
assert(window.MineradioSleepTimer === sleepTimer.MineradioSleepTimer, 'window.MineradioSleepTimer 指向模块导出');
eq(window.sleepTimerState, sleepTimer.sleepTimerState, 'window.sleepTimerState 与模块同一对象（存档扩展按引用改）');
for (const name of [
  'sleepTimerRestoreState', 'sleepTimerRestoreFromStore', 'sleepTimerStartTimers', 'sleepTimerStopTimers',
  'sleepTimerSavePersisted', 'sleepTimerLoadPersisted', 'sleepTimerClearPersisted', 'sleepTimerUpdateUi',
  'sleepTimerUpdateCountdown', 'sleepTimerStart', 'sleepTimerCancel',
]) {
  eq(typeof window[name], 'function', `window.${name} 已挂出`);
}
assert(window.MineradioMusicWidget === musicWidget.MineradioMusicWidget, 'window.MineradioMusicWidget 指向模块导出');
assert(window.haloSync === halo.haloApi, 'window.haloSync 指向 haloApi');
for (const name of [
  'handleLoginEasterEggTap', 'dismissLoginEasterEggCinematic', 'loginEasterEggAllowsStartupGuide',
  'loginEasterEggEyeMarkup', 'resetLoginEasterEggUiForReplay', 'setLoginEasterEggMode',
  'submitLoginEasterEggWish', 'prepareLoginEasterEggGate', 'requestLoginEasterEggReplayReset',
]) {
  eq(typeof window[name], 'function', `window.${name} 已挂出`);
}
// 登录弹窗（原 08-account/03-login-modal-flows.js → features/account/login-modal/*）：
// 25 个被 index.html 的 data-on-* / classic / ESM 按裸名调用的入口。
for (const name of [
  'showLoginModal', 'closeLoginModal', 'resumeLoginModalAfterGate',
  'confirmCookieExportPrompt', 'dismissCookieExportPrompt',
  'selectLoginProviderNode', 'selectLoginMode', 'startSelectedLoginConnection',
  'updateLoginNodeGraphUi', 'updateLoginProviderUi', 'scheduleLoginWorkflowEdges',
  'refreshAppleMusicLoginStatus', 'recheckAppleMusicSetup', 'openAppleMusicLogin',
  'openProviderWebLogin', 'submitQQCookieLogin', 'toggleQQCookiePanel',
  'openSpotifyWebLogin', 'openSpotifyDeveloperDashboard', 'copySpotifyRedirectUri',
  'copySpotifySetupAuthUrl', 'saveSpotifySetupClientId', 'verifySpotifySetupCallback',
  'runSpotifySetupDiagnostics', 'reopenSpotifySetupAuth',
]) {
  eq(typeof window[name], 'function', `window.${name} 已挂出（登录弹窗）`);
}
eq(window.loginEasterEggState, easterEgg.loginEasterEggState, 'window.loginEasterEggState 与模块同一对象');

const hooksBefore = window.__mineradioBootHooks.length;
bridgeModule.installLegacyBridges();
eq(window.__mineradioBootHooks.length, hooksBefore, 'installLegacyBridges 幂等（不重复排队/覆盖）');

// 睡眠定时纯函数与快照。
const st = sleepTimer.MineradioSleepTimer;
eq(st.formatRemaining(3661), '1:01:01', 'formatRemaining 带小时');
eq(st.formatRemaining(59), '00:59', 'formatRemaining 分:秒补零');
eq(st.getSnapshot().enabled, false, '初始未启用');
eq(st.state, window.sleepTimerState, 'MineradioSleepTimer.state 就是共享状态对象');

// 桌面悬浮窗 payload：默认值 + 读 window.playing。
const widgetPayload = musicWidget.MineradioMusicWidget.buildPayload();
eq(widgetPayload.enabled, false, 'payload.enabled 初始 false');
assert(typeof widgetPayload.title === 'string' && widgetPayload.title.length > 0, 'payload.title 非空');
eq(widgetPayload.playing, false, '无播放态时 payload.playing=false');
window.playing = true;
eq(musicWidget.MineradioMusicWidget.buildPayload().playing, true, 'window.playing=true 时 payload.playing=true');
window.playing = false;

// Halo 桥 API 面。
for (const fn of ['setLyricContext', 'onAudioFrame', 'onVolume', 'onCoverColors']) {
  eq(typeof halo.haloApi[fn], 'function', `haloApi.${fn} 存在`);
}

// 彩蛋纯函数（迁移前 module.exports 的三个成员，现为 ESM 导出）。
eq(easterEgg.LOGIN_EASTER_EGG_WISH_KEY, 'egg_wish_world_peace', '彩蛋许愿词 key 未变');
eq(easterEgg.loginEasterEggLabelEmWidth('ab'), 1.12, '拉丁字母按 .56em 估算');
eq(easterEgg.loginEasterEggLabelEmWidth('和平'), 2, 'CJK 按 1em 估算');
assert(easterEgg.loginEasterEggPhraseEstimateEm('ab') > 0, '整行 em 估算返回正数');

// ── 3b. core/util.js + store/fx.js + features/fx/save-read.js（期 3c，方案 02 Phase 2b）──
const coreUtil = await importPublic('js/core/util.js');
const fxStore = await importPublic('js/store/fx.js');
const fxRead = await importPublic('js/features/fx/save-read.js');

// core/util.js：从 00a-shared-utils.js 搬来的 10 个纯函数
eq(coreUtil.clampRange(5, 0, 1), 1, 'clampRange 上限');
eq(coreUtil.clampRange(-5, 0, 1), 0, 'clampRange 下限');
eq(coreUtil.clamp01(2), 1, 'clamp01 上限');
eq(coreUtil.clamp01(-1), 0, 'clamp01 下限');
eq(coreUtil.normalizeCoverResolution(0), 1, 'normalizeCoverResolution 0 → 1');
eq(coreUtil.normalizeCoverResolution(9), 1.55, 'normalizeCoverResolution 上限 1.55');
eq(coreUtil.layoutNumber('abc', 0.5, 0, 1), 0.5, 'layoutNumber 非数字走 fallback');
eq(coreUtil.layoutInteger(1.6, 0, 0, 10), 2, 'layoutInteger 四舍五入');
eq(coreUtil.coverParticleGridForResolution(1.55), 183, 'coverParticleGridForResolution(1.55)=183');
eq(coreUtil.normalizeHexColor('#abc'), '#aabbcc', 'normalizeHexColor 三位展开');
eq(coreUtil.normalizeHexColor('nope'), '#a9b8c8', 'normalizeHexColor 非法值走默认 fallback');
eq(coreUtil.normalizeHexColor('nope', '#123456'), '#123456', 'normalizeHexColor 非法值走指定 fallback');
const roundTripRgb = coreUtil.hslToRgb.apply(null, Object.values(coreUtil.rgbToHsl(128, 64, 32)));
assert(Math.abs(roundTripRgb.r - 128) <= 1 && Math.abs(roundTripRgb.g - 64) <= 1 && Math.abs(roundTripRgb.b - 32) <= 1, 'rgbToHsl ↔ hslToRgb 往返');
eq(coreUtil.rgbCss({ r: 1, g: 2, b: 3 }), 'rgb(1,2,3)', 'rgbCss 无 alpha');
eq(coreUtil.rgbCss({ r: 1, g: 2, b: 3 }, 0.5), 'rgba(1,2,3,0.5)', 'rgbCss 带 alpha');

// FX_DEFAULTS 快照：scripts/fixtures/fx-defaults.snapshot.json 是迁移前 04-fx-defaults.js 的逐字段导出。
const fxSnapshot = JSON.parse(fs.readFileSync(path.join(ROOT, 'scripts', 'fixtures', 'fx-defaults.snapshot.json'), 'utf8'));
const fxDefaultKeys = Object.keys(fxStore.FX_DEFAULTS).sort();
const fxSorted = {};
for (const k of fxDefaultKeys) fxSorted[k] = fxStore.FX_DEFAULTS[k];
eq(fxDefaultKeys.length, 210, 'FX_DEFAULTS 字段数 = 210');
eq(Object.keys(fxSnapshot).join(','), fxDefaultKeys.join(','), 'FX_DEFAULTS 键集合与快照一致');
eq(JSON.stringify(fxSorted), JSON.stringify(fxSnapshot), 'FX_DEFAULTS 逐字段值与迁移前快照一致（增删默认值请同步 scripts/fixtures/fx-defaults.snapshot.json）');
assert(Object.isFrozen(fxStore.FX_DEFAULTS), 'FX_DEFAULTS 已冻结（classic 只读）');
eq(fxStore.FX_STATE_KEYS.join(','), 'fx', 'FX_STATE_KEYS = [fx]');

// store/fx.js：整对象 state { fx }，初始 null（等 classic 06 调 initStoreFx 装配）。
eq(fxStore.getFxState().fx, null, 'fx store 初始为 null');
eq(fxStore.getFx(), null, 'getFx() 初始为 null');
const freshFx = fxStore.createFxState();
eq(freshFx.fx.preset, 0, 'createFxState 返回默认 preset 0');
assert(freshFx.fx !== fxStore.FX_DEFAULTS, 'createFxState 返回独立副本（不是冻结默认对象本身）');
let fxStateChanges = 0;
const offFxState = fxStore.subscribeFx(() => { fxStateChanges += 1; });
fxStore.setFx({ preset: 2 });
eq(fxStore.getFx().preset, 2, 'setFx 同步替换 state.fx');
eq(fxStore.getFxState().fx.preset, 2, 'getFxState().fx 指向同一对象');
eq(fxStateChanges, 1, 'subscribeFx 收到整体替换通知');
offFxState();
let fxKeyEvents = [];
const offFxKey = fxStore.subscribeFxChanged((obj, key) => fxKeyEvents.push(key + ':' + obj.preset));
fxStore.getFx().bloom = true;
fxStore.emitFxChanged('bloom');
eq(fxKeyEvents.join('|'), 'bloom:2', 'emitFxChanged 通知订阅者（回调拿到 fx 对象与 key）');
offFxKey();
fxStore.emitFxChanged('bloom');
eq(fxKeyEvents.length, 1, '退订后不再收到 emitFxChanged');
const fxAbort = new AbortController();
let fxAbortCount = 0;
fxStore.subscribeFxChanged(() => { fxAbortCount += 1; }, fxAbort.signal);
fxAbort.abort();
fxStore.emitFxChanged('edge');
eq(fxAbortCount, 0, 'subscribeFxChanged 支持 AbortSignal 自动退订');
fxStore.setFx(null);
eq(fxStore.getFx(), null, 'fx 恢复 null');

// bridge 挂载：window.fxDefaults / 预设常量 / 纯工具 / 读层函数都已在 classic 注入前就位。
eq(window.fxDefaults, fxStore.FX_DEFAULTS, 'window.fxDefaults === FX_DEFAULTS');
eq(window.MAX_VISUAL_PRESET_INDEX, 13, 'window.MAX_VISUAL_PRESET_INDEX = 13');
eq(window.VISUAL_PRESET_SCHEMA, 'skull-preset-v2', 'window.VISUAL_PRESET_SCHEMA 已暴露');
eq(window.emitFxChanged, fxStore.emitFxChanged, 'window.emitFxChanged 指向 store 导出');
eq(window.initStoreFx, fxRead.initStoreFx, 'window.initStoreFx 指向读层导出');
for (const name of [
  'clamp01', 'rgbToHsl', 'hslToRgb', 'rgbCss', 'clampRange', 'normalizeCoverResolution',
  'layoutNumber', 'layoutInteger', 'coverParticleGridForResolution', 'normalizeHexColor',
]) {
  eq(window[name], coreUtil[name], `window.${name} 指向 core/util.js 导出`);
}
for (const name of [
  'normalizeWallpaperFps', 'wallpaperEngineBorderlessCaptureSupported', 'normalizeForegroundFpsMode',
  'foregroundFixedFpsForMode', 'normalizePerformanceBackgroundMode', 'normalizePerformanceQuality',
  'normalizeLyricTextureClarity', 'coverParticleCountLabel', 'coverTextureSizeForResolution',
  'plainCurrentFxAutosavePayload', 'currentFxAutosaveHasUserVisualState', 'readCurrentFxAutosaveStorageRaw',
  'readCurrentFxAutosaveRaw', 'normalizeSavedLyricDisplayMode', 'normalizeSavedLyricTranslationMode',
  'normalizeSavedLyricMotionStyle', 'normalizeSavedLyricStyle', 'normalizeDesktopLyricsFps',
  'normalizeShelfCameraMode', 'shelfDefaultAngleForCameraMode', 'normalizeShelfPresence',
  'customLyricFontRecordForKey', 'normalizeLyricFontKey', 'normalizeCustomBackgroundImage',
  'normalizeCustomBackgroundMedia',
]) {
  eq(typeof window[name], 'function', `window.${name} 已挂出`);
}

// features/fx/save-read.js：读层归一化（Node 下用最小 window/desktopWindow 桩）。
// 两个存档键常量由 classic 00-core-stores.js 声明，读层在调用时经 window 取（浏览器里 06 求值时已就位）。
globalThis.CURRENT_FX_AUTOSAVE_STORE_KEY = 'mineradio-current-fx-autosave-v1';
globalThis.LYRIC_LAYOUT_STORE_KEY = 'mineradio-lyric-layout-v1';
globalThis.desktopWindow = { systemRelease: '10.0.19045' };
const layoutEmpty = fxRead.readSavedLyricLayout();
const mergedKeys = Object.keys(Object.assign({}, fxStore.FX_DEFAULTS, layoutEmpty)).sort();
eq(mergedKeys.join(','), fxDefaultKeys.join(','), '空存档读取结果不引入新键、也不丢键');
eq(fxRead.readCurrentFxAutosaveRaw().desktopLyricsSchema, 'desktop-lyrics-v3', '空存档回退到打包默认 raw（带 desktopLyricsSchema）');
eq(fxRead.readSavedLyricLayout().wallpaperEngineGlassSampler, false, 'Win10 空存档玻璃采样基线为 false');
globalThis.desktopWindow = { systemRelease: '10.0.22631' };
eq(fxRead.readSavedLyricLayout().wallpaperEngineGlassSampler, true, 'Win11（build 22631）空存档玻璃采样基线为 true');
globalThis.desktopWindow = { systemRelease: '10.0.19045' };

// 旧存档缺键方向：bloom 默认关（=== true）、edge 默认开（!== false）、beatAnalysis 只认 === true。
storage.set('mineradio-current-fx-autosave-v1', JSON.stringify({ preset: 3, bloom: true, lyricWeight: 600, edge: false }));
const layoutLegacy = fxRead.readSavedLyricLayout();
eq(layoutLegacy.preset, 5, 'preset 3 且缺 visualPresetSchema 的旧存档迁移为 5');
eq(layoutLegacy.bloom, true, '旧存档显式 bloom:true 保留');
eq(layoutLegacy.edge, false, '旧存档显式 edge:false 保留');
eq(layoutLegacy.beatAnalysis, false, '旧存档缺 beatAnalysis 时落回关闭');
eq(layoutLegacy.lyricWeight, 600, '旧存档 lyricWeight 生效');
eq(layoutLegacy.shelf, 'side', '旧存档缺 shelf 时落回默认 side');
storage.set('mineradio-current-fx-autosave-v1', JSON.stringify({ preset: 3, visualPresetSchema: 'skull-preset-v2' }));
eq(fxRead.readSavedLyricLayout().preset, 3, '带 visualPresetSchema 的 preset 3 不迁移');

// 自定义歌词字体 key：custom:<id> 只有记录存在时才保留。
globalThis.customLyricFonts = [{ id: 'abc' }];
storage.set('mineradio-current-fx-autosave-v1', JSON.stringify({ lyricFont: 'custom:abc' }));
eq(fxRead.readSavedLyricLayout().lyricFont, 'custom:abc', '已存在的自定义字体 key 保留');
storage.set('mineradio-current-fx-autosave-v1', JSON.stringify({ lyricFont: 'custom:gone' }));
eq(fxRead.readSavedLyricLayout().lyricFont, 'sans', '缺失的自定义字体 key 落回 sans');
globalThis.customLyricFonts = undefined;
eq(fxRead.normalizeLyricFontKey('wenkai'), 'wenkai', '内置字体 key 保留');
eq(fxRead.normalizeLyricFontKey('nonsense'), 'sans', '未知字体 key 落回 sans');

// 其它纯归一化函数（迁移前 05a 对外契约）。
eq(fxRead.normalizeWallpaperFps(25), 24, 'normalizeWallpaperFps(25)=24');
eq(fxRead.normalizeWallpaperFps(0), 30, 'normalizeWallpaperFps(0)=30');
eq(fxRead.normalizeDesktopLyricsFps(91), 120, 'normalizeDesktopLyricsFps(91)=120');
eq(fxRead.normalizeShelfCameraMode('static'), 'static', 'normalizeShelfCameraMode(static)');
eq(fxRead.shelfDefaultAngleForCameraMode('static'), -15, 'shelfDefaultAngleForCameraMode(static)=-15');
eq(fxRead.normalizeShelfPresence('always'), 'always', 'normalizeShelfPresence(always)');
eq(fxRead.normalizePerformanceBackgroundMode('keep'), 'keep', 'normalizePerformanceBackgroundMode(keep)');
eq(fxRead.normalizePerformanceQuality('ultra'), 'ultra', 'normalizePerformanceQuality(ultra)');
eq(fxRead.normalizeForegroundFpsMode('120'), '120', 'normalizeForegroundFpsMode(120)');
eq(fxRead.foregroundFixedFpsForMode('vsync'), 0, 'foregroundFixedFpsForMode(vsync)=0');
eq(fxRead.foregroundFixedFpsForMode('adaptive'), null, 'foregroundFixedFpsForMode(adaptive)=null');
eq(fxRead.normalizeCustomBackgroundMedia('https://x/a.png').type, 'image', 'normalizeCustomBackgroundMedia 图片 URL');
eq(fxRead.normalizeCustomBackgroundMedia('javascript:alert(1)'), null, 'normalizeCustomBackgroundMedia 拒绝非 http/data');
globalThis.runtimeCoverParticleGridBudget = (grid) => grid - 1;
eq(fxRead.coverParticleCountLabel(1.55), '182x182', 'coverParticleCountLabel 走预算扣减后的实际网格');
delete globalThis.runtimeCoverParticleGridBudget;
eq(fxRead.coverParticleCountLabel(1.55), '183x183', '无预算钩子时显示请求网格');

// initStoreFx：装配 store 单例（与 classic 06 里的调用同一条路径）。
storage.delete('mineradio-current-fx-autosave-v1');
const fxInited = fxRead.initStoreFx();
eq(fxStore.getFx(), fxInited, 'initStoreFx 写入 store 单例');
eq(fxInited.preset, 0, 'initStoreFx 默认 preset 0');
eq(fxInited.wallpaperFps, 60, 'initStoreFx 默认 wallpaperFps 60');
eq(fxInited.windowCornerRadius, 20, 'initStoreFx 默认 windowCornerRadius 20');
eq(window.fx, fxInited, 'window.fx 访问器返回 store 当前对象');
const nextFxObj = Object.assign({}, fxInited, { preset: 7 });
window.fx = nextFxObj;
eq(fxStore.getFx(), nextFxObj, 'window.fx 赋值整体替换 store 对象（resetFx 语义）');
eq(fxStore.getFx().preset, 7, '替换后的 preset 生效');
fxStore.setFx(fxInited);

// ── 4. store 收口（期 3a/3b）：playback / audio / account + bridge-state 访问器 ──
const playbackStore = await importPublic('js/store/playback.js');
const audioStore = await importPublic('js/store/audio.js');
const accountStore = await importPublic('js/store/account.js');
const preferencesStore = await importPublic('js/store/preferences.js');
const bridgeState = await importPublic('js/legacy/bridge-state.js');

// 4.1 默认值逐项对照迁移前 00-core-stores.js 的顶层 var 声明。
const pbDefaults = playbackStore.createPlaybackState();
eq(pbDefaults.playlist.length, 0, 'playlist 初始为空数组');
eq(pbDefaults.playQueue.length, 0, 'playQueue 初始为空数组');
eq(pbDefaults.currentIdx, -1, 'currentIdx 初始 -1');
eq(pbDefaults.playing, false, 'playing 初始 false');
eq(pbDefaults.playToggleBusy, false, 'playToggleBusy 初始 false');
eq(pbDefaults.externalPlaybackState, null, 'externalPlaybackState 初始 null');
eq(pbDefaults.volumeTween, null, 'volumeTween 初始 null');
eq(pbDefaults.trackSwitchToken, 0, 'trackSwitchToken 初始 0');
eq(pbDefaults.audioFadeTimer, null, 'audioFadeTimer 初始 null');
eq(pbDefaults.audioElementFadeFrame, 0, 'audioElementFadeFrame 初始 0');
eq(pbDefaults.audioFadeSerial, 0, 'audioFadeSerial 初始 0');
eq(pbDefaults.playbackResumeRecovery.serial, 0, 'playbackResumeRecovery.serial 初始 0');
eq(pbDefaults.playbackResumeRecovery.pending, false, 'playbackResumeRecovery.pending 初始 false');
eq(pbDefaults.playbackResumeRecovery.timerIds.length, 0, 'playbackResumeRecovery.timerIds 初始为空数组');
eq(pbDefaults.albumGaplessState.defaultEnabled, true, 'albumGaplessState.defaultEnabled 初始 true');
eq(pbDefaults.albumGaplessState.handoff, false, 'albumGaplessState.handoff 初始 false');
eq(pbDefaults.queueHydrationState.token, 0, 'queueHydrationState.token 初始 0');
eq(pbDefaults.queueHydrationState.queueRef, null, 'queueHydrationState.queueRef 初始 null');
eq(pbDefaults.queueHydrationState.pausedForBuffer, false, 'queueHydrationState.pausedForBuffer 初始 false');
eq(pbDefaults.builtInPlaylistLoadPromise, null, 'builtInPlaylistLoadPromise 初始 null');
eq(pbDefaults.currentLocalSong, null, 'currentLocalSong 初始 null');
eq(pbDefaults.persistentLocalLibraryTracks.length, 0, 'persistentLocalLibraryTracks 初始为空数组');
eq(pbDefaults.localBeatAnalysis.mode, 'mr', 'localBeatAnalysis.mode 初始 mr');
eq(pbDefaults.localBeatAnalysis.batch, null, 'localBeatAnalysis.batch 初始 null');
eq(pbDefaults.likeStatusToken, 0, 'likeStatusToken 初始 0');
eq(pbDefaults.collectTargetSong, null, 'collectTargetSong 初始 null');
eq(pbDefaults.collectBusy, false, 'collectBusy 初始 false');
eq(typeof pbDefaults.myPodcastItems, 'object', 'myPodcastItems 初始为对象');
eq(playbackStore.PLAYBACK_STATE_KEYS.length, Object.keys(pbDefaults).length, 'PLAYBACK_STATE_KEYS 覆盖全部初始键');
eq(new Set(playbackStore.PLAYBACK_STATE_KEYS).size, playbackStore.PLAYBACK_STATE_KEYS.length, 'PLAYBACK_STATE_KEYS 无重复');

const auDefaults = audioStore.createAudioState();
eq(auDefaults.audio, null, 'audio 初始 null');
eq(auDefaults.audioCtx, null, 'audioCtx 初始 null');
eq(auDefaults.audioReady, false, 'audioReady 初始 false');
eq(auDefaults.uiSfxCtx, null, 'uiSfxCtx 初始 null');
eq(auDefaults.lastShelfSelectSfxAt, 0, 'lastShelfSelectSfxAt 初始 0');
eq(auDefaults.bass, 0, 'bass 初始 0');
eq(auDefaults.lyricSunPeak, 0.55, 'lyricSunPeak 初始 0.55');
eq(auDefaults.bassPeak, 0.12, 'bassPeak 初始 0.12');
eq(auDefaults.midPeak, 0.10, 'midPeak 初始 0.10');
eq(auDefaults.treblePeak, 0.08, 'treblePeak 初始 0.08');
eq(auDefaults.energyPeak, 0.10, 'energyPeak 初始 0.10');
eq(auDefaults.beatOnsetFlag, false, 'beatOnsetFlag 初始 false');
eq(auDefaults.audioFadeEnvelope, 1, 'audioFadeEnvelope 初始 1');
eq(auDefaults.audioOutputDevices.length, 0, 'audioOutputDevices 初始为空数组');
eq(auDefaults.audioOutputDevicesLoaded, false, 'audioOutputDevicesLoaded 初始 false');
eq(auDefaults.audioOutputDeviceChangeBound, false, 'audioOutputDeviceChangeBound 初始 false');
eq(audioStore.AUDIO_STATE_KEYS.length, Object.keys(auDefaults).length, 'AUDIO_STATE_KEYS 覆盖全部初始键');
eq(new Set(audioStore.AUDIO_STATE_KEYS).size, audioStore.AUDIO_STATE_KEYS.length, 'AUDIO_STATE_KEYS 无重复');
const keyOverlap = audioStore.AUDIO_STATE_KEYS.filter((k) => playbackStore.PLAYBACK_STATE_KEYS.includes(k));
eq(keyOverlap.length, 0, 'audio 与 playback 域状态键不重名');

const acDefaults = accountStore.createAccountState();
eq(acDefaults.loginStatus.loggedIn, false, 'loginStatus.loggedIn 初始 false');
eq(acDefaults.loginStatus.vipLabel, '无VIP', 'loginStatus.vipLabel 兜底与词典一致');
eq(acDefaults.qqLoginStatus.provider, 'qq', 'qqLoginStatus.provider 初始 qq');
eq(acDefaults.qqLoginStatus.nickname, 'QQ 音乐', 'qqLoginStatus.nickname 兜底与词典一致');
eq(acDefaults.kugouLoginStatus.provider, 'kugou', 'kugouLoginStatus.provider 初始 kugou');
eq(acDefaults.kugouLoginStatus.nickname, '酷狗音乐', 'kugouLoginStatus.nickname 兜底与词典一致');
eq(acDefaults.kugouLoginStatus.playbackKeyReady, false, 'kugouLoginStatus.playbackKeyReady 初始 false');
eq(acDefaults.qishuiLoginStatus.provider, 'qishui', 'qishuiLoginStatus.provider 初始 qishui');
eq(acDefaults.qishuiLoginStatus.nickname, '汽水音乐', 'qishuiLoginStatus.nickname 兜底与词典一致');
eq(acDefaults.qishuiLoginStatus.playbackMode, 'recommend-match', 'qishuiLoginStatus.playbackMode 初始 recommend-match');
eq(acDefaults.spotifyLoginStatus.nickname, 'Spotify', 'spotifyLoginStatus.nickname 初始 Spotify');
eq(acDefaults.spotifyLoginStatus.oauthMissing.length, 0, 'spotifyLoginStatus.oauthMissing 初始为空数组');
eq(acDefaults.loginProvider, 'netease', 'loginProvider 初始 netease');
eq(acDefaults.activeAccountProvider, 'netease', 'activeAccountProvider 初始 netease');
eq(acDefaults.dualAccountMode, false, 'dualAccountMode 初始 false');
eq(acDefaults.qqLoginStatusLastForcedAt, 0, 'qqLoginStatusLastForcedAt 初始 0');
eq(acDefaults.qqLoginAutoRefreshTimer, null, 'qqLoginAutoRefreshTimer 初始 null');
eq(acDefaults.qrPollTimer, null, 'qrPollTimer 初始 null');
eq(acDefaults.qrKey, null, 'qrKey 初始 null');
eq(acDefaults.loginStatusChecked, false, 'loginStatusChecked 初始 false');
eq(acDefaults.qishuiQrPollGeneration, 0, 'qishuiQrPollGeneration 初始 0');
eq(accountStore.ACCOUNT_STATE_KEYS.length, Object.keys(acDefaults).length, 'ACCOUNT_STATE_KEYS 覆盖全部初始键');
eq(new Set(accountStore.ACCOUNT_STATE_KEYS).size, accountStore.ACCOUNT_STATE_KEYS.length, 'ACCOUNT_STATE_KEYS 无重复');
const accountOverlap = accountStore.ACCOUNT_STATE_KEYS
  .filter((k) => playbackStore.PLAYBACK_STATE_KEYS.includes(k) || audioStore.AUDIO_STATE_KEYS.includes(k));
eq(accountOverlap.length, 0, 'account 与其它 store 域状态键不重名');
// 兜底文案必须与 zh_cn 词典逐字一致：词典加载完之前初始值就是这个字符串。
const { readFileSync } = fs;
const zhCn = JSON.parse(readFileSync(path.join(PUBLIC, 'locales', 'zh_cn.json'), 'utf8'));
eq(acDefaults.loginStatus.vipLabel, zhCn.vip_none, 'vipLabel 兜底 === zh_cn.vip_none');
eq(acDefaults.qqLoginStatus.nickname, zhCn.login_qq, 'qqLoginStatus.nickname 兜底 === zh_cn.login_qq');
eq(acDefaults.kugouLoginStatus.nickname, zhCn.provider_kugou, 'kugouLoginStatus.nickname 兜底 === zh_cn.provider_kugou');
eq(acDefaults.qishuiLoginStatus.nickname, zhCn.provider_qishui, 'qishuiLoginStatus.nickname 兜底 === zh_cn.provider_qishui');

// 4.1b account store 的 patch / 订阅与 data 引用语义。
const acState = accountStore.getAccountState();
let acEvents = 0;
const offAccount = accountStore.subscribeAccount((_s, changed) => { acEvents += changed.length; });
accountStore.patchAccount({ loginProvider: 'qq', qqCookieBusy: true });
eq(acState.loginProvider, 'qq', 'patchAccount 同步写入 loginProvider');
eq(accountStore.getAccountState().qqCookieBusy, true, 'patchAccount 同步写入 qqCookieBusy');
eq(acEvents, 2, 'subscribeAccount 收到 2 个变更键');
offAccount();
accountStore.patchAccount({ loginProvider: 'netease', qqCookieBusy: false });
eq(acEvents, 2, '退订后不再收到 account 通知');
accountStore.getAccountState().loginStatus.loggedIn = true;
eq(accountStore.getAccountState().loginStatus.loggedIn, true, 'loginStatus 为同一引用（原地改写生效）');
accountStore.getAccountState().loginStatus.loggedIn = false;

// 4.2 patch 同步生效 + 订阅通知 + 退订（含 AbortSignal）。
const pbState = playbackStore.getPlaybackState();
const changedEvents = [];
const offPatch = playbackStore.subscribePlayback((_s, changed) => changedEvents.push(changed.join(',')));
playbackStore.patchPlayback({ playing: true, trackSwitchToken: 3 });
eq(pbState.playing, true, 'patchPlayback 同步写入 playing');
eq(playbackStore.getPlaybackState().trackSwitchToken, 3, 'patchPlayback 同步写入 trackSwitchToken');
eq(changedEvents.join('|'), 'playing,trackSwitchToken', '订阅者收到本次变更键');
offPatch();
playbackStore.patchPlayback({ playing: false });
eq(changedEvents.length, 1, '退订后不再收到通知');
eq(pbState.playing, false, '恢复 playing=false');

let abortedCalls = 0;
const abortController = new AbortController();
playbackStore.subscribePlayback(() => { abortedCalls += 1; }, abortController.signal);
abortController.abort();
playbackStore.patchPlayback({ trackSwitchToken: 0 });
eq(abortedCalls, 0, 'AbortSignal 中止后自动退订');

let audioEvents = 0;
const offAudio = audioStore.subscribeAudio(() => { audioEvents += 1; });
audioStore.patchAudio({ bass: 0.4 });
eq(audioStore.getAudioState().bass === 0.4, true, 'patchAudio 同步写入 bass');
eq(audioEvents, 1, 'subscribeAudio 收到通知');
offAudio();
audioStore.patchAudio({ bass: 0 });

// 4.3 getter 返回同一引用：原地修改（push / 属性写入）对 classic 侧直接可见。
const queueRef = playbackStore.getPlaybackState().playQueue;
queueRef.push({ id: 'probe' });
eq(playbackStore.getPlaybackState().playQueue.length, 1, 'getter 返回同一数组引用（原地 push 生效）');
queueRef.pop();
eq(playbackStore.getPlaybackState().playQueue.length, 0, '清理探针项');

// 4.4 bridge-state：每个 store 键都暴露；访问器可配置；写访问器进 store。
bridgeState.resetExposedStoreStateForTest();
const sandbox = {};
const exposed = bridgeState.exposeStoreState(sandbox);
for (const key of [
  ...playbackStore.PLAYBACK_STATE_KEYS,
  ...audioStore.AUDIO_STATE_KEYS,
  ...accountStore.ACCOUNT_STATE_KEYS,
  ...fxStore.FX_STATE_KEYS,
  ...preferencesStore.PREFERENCES_STATE_KEYS,
]) {
  assert(exposed.includes(key), `exposeStoreState 暴露了 ${key}`);
}
eq(
  exposed.length,
  playbackStore.PLAYBACK_STATE_KEYS.length
    + audioStore.AUDIO_STATE_KEYS.length
    + accountStore.ACCOUNT_STATE_KEYS.length
    + fxStore.FX_STATE_KEYS.length
    + preferencesStore.PREFERENCES_STATE_KEYS.length,
  '暴露名数 = 五个 store 域键数之和',
);

// 被收口的状态名不得再出现在 classic 顶层声明里（防止两处声明、双份真值）。
const spec = await import(pathToFileURL(path.join(ROOT, 'scripts', 'lib', 'frontend-spec.mjs')).href);
const classicTree = spec.scanPublicTree(ROOT);
const exposedSet = new Set(exposed);
const shadowed = [];
for (const file of classicTree.files.values()) {
  for (const decl of file.declarations) {
    if (exposedSet.has(decl.name)) shadowed.push(`${file.relPath}:${decl.line} ${decl.name}`);
  }
}
eq(shadowed.join(', '), '', 'classic 顶层不得再声明已被 store 收口的状态名');
const playingDesc = Object.getOwnPropertyDescriptor(sandbox, 'playing');
assert(
  playingDesc && typeof playingDesc.get === 'function' && typeof playingDesc.set === 'function' && playingDesc.configurable === true,
  'window.playing 是可配置的访问器',
);
eq(sandbox.playing, false, '访问器默认读到 false');
sandbox.playing = true;
eq(playbackStore.getPlaybackState().playing, true, '写访问器通过 setter 进入 store');
sandbox.playing = false;
eq(sandbox.playQueue, playbackStore.getPlaybackState().playQueue, '访问器返回 store 内的同一数组引用');
sandbox.audio = { probe: true };
eq(audioStore.getAudioState().audio.probe, true, '写访问器 audio 进入 store');
sandbox.audio = null;
// 账号域访问器：读返回同一对象引用、写经 patchAccount 进入 store。
const exposedLogin = sandbox.loginStatus;
sandbox.loginProvider = 'qq';
eq(accountStore.getAccountState().loginProvider, 'qq', '写访问器 loginProvider 经 setter 进入 store');
sandbox.loginProvider = 'netease';
sandbox.loginStatus = { loggedIn: true, probe: 1 };
eq(accountStore.getAccountState().loginStatus.probe, 1, '写访问器 loginStatus 经 setter 进入 store（整对象替换）');
assert(exposedLogin !== sandbox.loginStatus, '整对象替换后读到新对象');
accountStore.patchAccount({ loginStatus: accountStore.createAccountState().loginStatus });
// fx 域访问器：读到 store 当前对象、赋值经 patchFx 整体替换。
const currentFxForTest = fxStore.getFx();
eq(sandbox.fx, currentFxForTest, '访问器 fx 返回 store 当前对象');
const replacedFx = Object.assign({}, currentFxForTest, { preset: 9 });
sandbox.fx = replacedFx;
eq(fxStore.getFx(), replacedFx, '写访问器 fx 经 setter 整体替换 store 对象');
fxStore.setFx(currentFxForTest);
// 偏好域访问器（期 3c）：初值即 PREFERENCE_DEFAULTS，写访问器经 patchPreferences 进 store。
eq(sandbox.diyPlayerMode, false, '偏好访问器 diyPlayerMode 默认 false');
eq(sandbox.closeBehaviorPreference, 'tray', '偏好访问器 closeBehaviorPreference 默认 tray');
sandbox.diyPlayerMode = true;
eq(preferencesStore.getPreferencesState().diyPlayerMode, true, '写访问器 diyPlayerMode 经 setter 进入 store');
sandbox.diyPlayerMode = false;
sandbox.startupResumeModePreference = 'restart';
eq(preferencesStore.getPreferencesState().startupResumeModePreference, 'restart', '写访问器 startupResumeModePreference 进入 store');
sandbox.startupResumeModePreference = 'resume';

// 4.5 classic 的 `var` 重声明 + 赋值语义（方案 02 §6.1 迁移语义校验）：
// 在一个干净沙箱里先挂访问器，再在全局求值 `var playing = false; playing = true;`
// （模拟未迁移 classic 模块残留的 var），断言声明不会覆盖访问器、赋值走 setter。
const vmSandbox = {};
bridgeState.resetExposedStoreStateForTest();
bridgeState.exposeStoreState(vmSandbox);
vm.createContext(vmSandbox);
vm.runInContext(
  'var playing = false; playing = true; var playQueue = playQueue; var audio = null;'
  + ' if (typeof playQueue === "undefined") throw new Error("playQueue missing");',
  vmSandbox,
);
eq(playbackStore.getPlaybackState().playing, true, 'classic var 赋值走访问器 setter');
const vmDesc = Object.getOwnPropertyDescriptor(vmSandbox, 'playing');
assert(vmDesc && typeof vmDesc.get === 'function', 'var 声明不覆盖访问器（仍为 getter/setter）');
playbackStore.patchPlayback({ playing: false });

// 4.6 幂等：重复 expose 不重挂、名册稳定。
bridgeState.resetExposedStoreStateForTest();
const idemTarget = {};
const firstExpose = bridgeState.exposeStoreState(idemTarget);
const secondExpose = bridgeState.exposeStoreState(idemTarget);
eq(firstExpose.length, secondExpose.length, '重复 exposeStoreState 返回同名册');
eq(bridgeState.getExposedStoreKeys().length, firstExpose.length, 'getExposedStoreKeys 与名册一致');
bridgeState.resetExposedStoreStateForTest();

// ── 5. 偏好收口 + core/storage.js（期 3c，方案 02 Phase 2c）────────────────────
const coreStorage = await importPublic('js/core/storage.js');
const preferencesPersistence = await importPublic('js/features/shell/preferences-persistence.js');
const preferencesPanel = await importPublic('js/features/shell/preferences-panel.js');

// 5.1 store/preferences.js：默认值、归一化、patch / 订阅（与迁移前 07 / 00-core 的初值逐项一致）。
const prefDefaults = preferencesStore.createPreferencesState();
eq(prefDefaults.diyPlayerMode, false, 'diyPlayerMode 默认 false');
eq(prefDefaults.closeBehaviorPreference, 'tray', 'closeBehaviorPreference 默认 tray');
eq(prefDefaults.startupResumeModePreference, 'resume', 'startupResumeModePreference 默认 resume');
eq(prefDefaults.startupAutoplayPreference, false, 'startupAutoplayPreference 默认 false');
eq(prefDefaults.startupFastSkipPreference, false, 'startupFastSkipPreference 默认 false');
eq(prefDefaults.userCapsuleAutoHide, false, 'userCapsuleAutoHide 默认 false');
eq(prefDefaults.fxFabAutoHide, false, 'fxFabAutoHide 默认 false');
eq(prefDefaults.playlistPanelPinned, false, 'playlistPanelPinned 默认 false');
eq(prefDefaults.controlsAutoHide, false, 'controlsAutoHide 默认 false');
eq(preferencesStore.PREFERENCES_STATE_KEYS.length, 9, 'PREFERENCES_STATE_KEYS 9 个键');
eq(preferencesStore.PREFERENCES_STATE_KEYS.join(','), Object.keys(prefDefaults).join(','), 'PREFERENCES_STATE_KEYS 与默认对象同序');
assert(Object.isFrozen(preferencesStore.PREFERENCE_DEFAULTS), 'PREFERENCE_DEFAULTS 已冻结');
eq(preferencesStore.normalizeCloseBehavior('tray'), 'tray', 'normalizeCloseBehavior tray');
eq(preferencesStore.normalizeCloseBehavior('exit'), 'exit', 'normalizeCloseBehavior exit');
eq(preferencesStore.normalizeCloseBehavior('bogus'), 'exit', 'normalizeCloseBehavior 非法值 → exit');
eq(preferencesStore.normalizeStartupResumeMode('restart'), 'restart', 'normalizeStartupResumeMode restart');
eq(preferencesStore.normalizeStartupResumeMode('bogus'), 'resume', 'normalizeStartupResumeMode 非法值 → resume');
eq(preferencesStore.normalizePlaylistPanelTab('podcasts'), 'podcasts', 'normalizePlaylistPanelTab podcasts');
eq(preferencesStore.normalizePlaylistPanelTab('playlists'), 'playlists', 'normalizePlaylistPanelTab playlists');
eq(preferencesStore.normalizePlaylistPanelTab(' podcasts '), 'podcasts', 'normalizePlaylistPanelTab 去空白');
eq(preferencesStore.normalizePlaylistPanelTab(''), 'queue', 'normalizePlaylistPanelTab 空串 → queue');

const prefState = preferencesStore.getPreferencesState();
const prefChanged = [];
const offPref = preferencesStore.subscribePreferences((_s, keys) => prefChanged.push(keys.join(',')));
preferencesStore.patchPreferences({ diyPlayerMode: true, fxFabAutoHide: true, unknownKey: 1 });
eq(prefState.diyPlayerMode, true, 'patchPreferences 同步写入 diyPlayerMode');
eq(prefState.fxFabAutoHide, true, 'patchPreferences 同步写入 fxFabAutoHide');
assert(!('unknownKey' in prefState), 'patchPreferences 忽略未知键');
eq(prefChanged.join('|'), 'diyPlayerMode,fxFabAutoHide', 'subscribePreferences 收到已知键变更（忽略未知键）');
offPref();
preferencesStore.patchPreferences({ diyPlayerMode: false, fxFabAutoHide: false });
eq(prefChanged.length, 1, '退订后不再收到偏好通知');
const prefAbort = new AbortController();
let prefAbortCount = 0;
preferencesStore.subscribePreferences(() => { prefAbortCount += 1; }, prefAbort.signal);
prefAbort.abort();
preferencesStore.patchPreferences({ playlistPanelPinned: true });
eq(prefAbortCount, 0, 'subscribePreferences 支持 AbortSignal 自动退订');
preferencesStore.patchPreferences({ playlistPanelPinned: false });

// 5.2 core/storage.js：最小桩上的读/写/删除、JSON、布尔、数字夹取。
const miniStorage = new Map();
globalThis.localStorage = {
  getItem(k) { return miniStorage.has(k) ? miniStorage.get(k) : null; },
  setItem(k, v) { miniStorage.set(k, String(v)); },
  removeItem(k) { miniStorage.delete(k); },
};
eq(coreStorage.readRaw('absent'), null, 'readRaw 缺键返回 null');
eq(coreStorage.writeRaw('k-raw', 42), true, 'writeRaw 成功返回 true');
eq(coreStorage.readRaw('k-raw'), '42', 'writeRaw 按字符串落盘');
eq(coreStorage.removeRaw('k-raw'), true, 'removeRaw 成功返回 true');
eq(coreStorage.readRaw('k-raw'), null, 'removeRaw 后读到 null');
eq(coreStorage.writeJson('k-json', { a: 1, b: [2] }), true, 'writeJson 成功');
eq(coreStorage.readJson('k-json', null).b[0], 2, 'readJson 解析回落');
miniStorage.set('k-bad', '{ broken');
eq(coreStorage.readJson('k-bad', { fallback: true }).fallback, true, '非法 JSON 走 fallback');
miniStorage.set('k-null', 'null');
eq(coreStorage.readJson('k-null', 'fb'), 'fb', 'JSON null 走 fallback');
eq(coreStorage.writeJson('k-cyclic', (() => { const o = {}; o.self = o; return o; })()), false, '循环引用写 JSON 返回 false');
eq(coreStorage.readBoolean('k-bool', true), true, '布尔缺键走 fallback');
coreStorage.writeBoolean('k-bool', false);
eq(coreStorage.readRaw('k-bool'), '0', '写 false 落盘为 "0"');
eq(coreStorage.readBoolean('k-bool', true), false, '读到 "0" 为 false（不受 fallback 影响）');
coreStorage.writeBoolean('k-bool', true);
eq(coreStorage.readBoolean('k-bool', false), true, '读到 "1" 为 true');
miniStorage.set('k-num', '0.25');
eq(coreStorage.readNumber('k-num', 1, 0, 1), 0.25, 'readNumber 读浮点');
miniStorage.set('k-num', '7');
eq(coreStorage.readNumber('k-num', 1, 0, 1), 1, 'readNumber 夹到上限');
miniStorage.set('k-num', '-3');
eq(coreStorage.readNumber('k-num', 1, 0, 1), 0, 'readNumber 夹到下限');
miniStorage.set('k-num', 'abc');
eq(coreStorage.readNumber('k-num', 0.5, 0, 1), 0.5, 'readNumber 非数字走 fallback');

// 5.3 存储不可用（隐私模式 / 配额满 / 抛 SecurityError）：全部降级为 fallback，不抛异常。
const normalLocalStorage = globalThis.localStorage;
globalThis.localStorage = {
  getItem() { throw new Error('denied'); },
  setItem() { throw new Error('quota'); },
  removeItem() { throw new Error('denied'); },
};
eq(coreStorage.readRaw('k'), null, '读抛错 → null');
eq(coreStorage.writeRaw('k', '1'), false, '写抛错 → false');
eq(coreStorage.removeRaw('k'), false, '删抛错 → false');
eq(coreStorage.readJson('k', { ok: 1 }).ok, 1, '读 JSON 抛错 → fallback');
eq(coreStorage.readBoolean('k', true), true, '读布尔抛错 → fallback');
eq(coreStorage.readNumber('k', 9, 0, 10), 9, '读数字抛错 → fallback');
delete globalThis.localStorage;
eq(coreStorage.readRaw('k'), null, '没有 localStorage 全局 → null');
eq(coreStorage.writeJson('k', { a: 1 }), false, '没有 localStorage 全局 → 写返回 false');
globalThis.localStorage = normalLocalStorage;

// 5.4 preferences-persistence：存储键（classic 00a / 00-core 的同名常量）→ 值 的读写契约。
globalThis.AUDIO_FADE_STORE_KEY = 'mineradio-audio-fade-v1';
globalThis.AUDIO_FADE_MIN_MS = 0;
globalThis.AUDIO_FADE_MAX_MS = 3000;
globalThis.AUDIO_FADE_IN_MS = 460;
globalThis.AUDIO_FADE_OUT_MS = 420;
globalThis.DIY_MODE_STORE_KEY = 'mineradio-diy-player-mode-v1';
globalThis.PLAYLIST_PANEL_TAB_STORE_KEY = 'mineradio-playlist-panel-tab-v1';
globalThis.CLOSE_BEHAVIOR_STORE_KEY = 'mineradio-close-behavior-v2';
globalThis.STARTUP_RESUME_MODE_STORE_KEY = 'mineradio-startup-resume-mode-v1';
globalThis.STARTUP_AUTOPLAY_STORE_KEY = 'mineradio-startup-autoplay-v1';
globalThis.STARTUP_FAST_SKIP_STORE_KEY = 'mineradio-startup-fast-skip-v1';
globalThis.USER_CAPSULE_AUTO_HIDE_STORE_KEY = 'mineradio-user-capsule-auto-hide-v1';
globalThis.FX_FAB_AUTO_HIDE_STORE_KEY = 'mineradio-fx-fab-auto-hide-v1';
globalThis.PLAYLIST_PANEL_PIN_STORE_KEY = 'mineradio-playlist-panel-pinned-v1';
globalThis.CONTROLS_AUTO_HIDE_STORE_KEY = 'mineradio-controls-auto-hide-v1';
for (const key of [
  'mineradio-audio-fade-v1', 'mineradio-diy-player-mode-v1', 'mineradio-playlist-panel-tab-v1',
  'mineradio-close-behavior-v2', 'mineradio-startup-resume-mode-v1', 'mineradio-startup-autoplay-v1',
  'mineradio-startup-fast-skip-v1', 'mineradio-user-capsule-auto-hide-v1', 'mineradio-fx-fab-auto-hide-v1',
  'mineradio-playlist-panel-pinned-v1', 'mineradio-controls-auto-hide-v1', 'apex-player-volume',
]) miniStorage.delete(key);

eq(preferencesPersistence.readSavedVolume(), 1, '音量缺键默认 1.0');
eq(preferencesPersistence.readDiyModePreference(), false, 'DIY 模式缺键默认 false');
eq(preferencesPersistence.readCloseBehaviorPreference(), 'tray', '关闭行为缺键默认 tray');
eq(preferencesPersistence.readStartupResumeModePreference(), 'resume', '启动恢复缺键默认 resume');
eq(preferencesPersistence.readPlaylistPanelTabPreference(), 'queue', '面板页签缺键默认 queue');
eq(preferencesPersistence.readBooleanPreference('k-missing', true), true, '通用布尔缺键走 fallback');
const fadeDefaults = preferencesPersistence.readAudioFadePreference();
eq(fadeDefaults.fadeInMs, 460, '淡入默认 460ms');
eq(fadeDefaults.fadeOutMs, 420, '淡出默认 420ms');
eq(preferencesPersistence.normalizeAudioFadeMs(99999, 0), 3000, 'normalizeAudioFadeMs 夹到上限 3000');
eq(preferencesPersistence.normalizeAudioFadeMs(-5, 0), 0, 'normalizeAudioFadeMs 夹到下限 0');
eq(preferencesPersistence.normalizeAudioFadeMs('x', 460), 460, 'normalizeAudioFadeMs 非数字走 fallback');

miniStorage.set('apex-player-volume', '0.42');
eq(preferencesPersistence.readSavedVolume(), 0.42, '音量读 0.42');
miniStorage.set('apex-player-volume', '2');
eq(preferencesPersistence.readSavedVolume(), 1, '音量上限 1');
miniStorage.set('apex-player-volume', 'abc');
eq(preferencesPersistence.readSavedVolume(), 1, '音量非法值走 1.0');
preferencesPersistence.saveDiyModePreference(true);
eq(coreStorage.readRaw('mineradio-diy-player-mode-v1'), '1', 'saveDiyModePreference(true) 落盘 "1"');
eq(preferencesPersistence.readDiyModePreference(), true, 'DIY 模式读回 true');
preferencesPersistence.saveCloseBehaviorPreference('bogus');
eq(coreStorage.readRaw('mineradio-close-behavior-v2'), 'exit', 'saveCloseBehaviorPreference 归一化后落盘');
eq(preferencesPersistence.readCloseBehaviorPreference(), 'exit', '关闭行为读回 exit');
preferencesPersistence.saveCloseBehaviorPreference('tray');
eq(preferencesPersistence.readCloseBehaviorPreference(), 'tray', '关闭行为读回 tray');
preferencesPersistence.saveStartupResumeModePreference('restart');
eq(preferencesPersistence.readStartupResumeModePreference(), 'restart', '启动恢复方式读回 restart');
preferencesPersistence.saveStartupResumeModePreference('resume');
preferencesPersistence.savePlaylistPanelTabPreference('podcasts');
eq(preferencesPersistence.readPlaylistPanelTabPreference(), 'podcasts', '面板页签读回 podcasts');
preferencesPersistence.savePlaylistPanelTabPreference('bogus');
eq(preferencesPersistence.readPlaylistPanelTabPreference(), 'queue', '面板页签非法值归一化为 queue');
preferencesPersistence.saveBooleanPreference('k-flag', true);
eq(preferencesPersistence.readBooleanPreference('k-flag', false), true, '通用布尔写后读回 true');
preferencesPersistence.saveBooleanPreference('k-flag', false);
eq(preferencesPersistence.readBooleanPreference('k-flag', true), false, '通用布尔写 false 后读回 false');

// 音频淡入淡出：越界值夹取 / 损坏 JSON 走默认 / 写入取 classic 的 AUDIO_FADE_IN_MS/OUT_MS。
miniStorage.set('mineradio-audio-fade-v1', JSON.stringify({ fadeInMs: 99999, fadeOutMs: -10 }));
const clampedFade = preferencesPersistence.readAudioFadePreference();
eq(clampedFade.fadeInMs, 3000, '淡入越界夹到 3000');
eq(clampedFade.fadeOutMs, 0, '淡出越界夹到 0');
miniStorage.set('mineradio-audio-fade-v1', '{ bad json');
eq(preferencesPersistence.readAudioFadePreference().fadeInMs, 460, '淡入损坏 JSON 回默认 460');
preferencesPersistence.saveAudioFadePreference();
const savedFade = JSON.parse(coreStorage.readRaw('mineradio-audio-fade-v1'));
eq(savedFade.fadeInMs, 460, 'saveAudioFadePreference 写入 AUDIO_FADE_IN_MS');
eq(savedFade.fadeOutMs, 420, 'saveAudioFadePreference 写入 AUDIO_FADE_OUT_MS');

// 5.5 hydratePreferencesFromStorage：localStorage → store，返回写入的键值（泵文件 02-preferences-hydrate.js 调它）。
miniStorage.set('mineradio-diy-player-mode-v1', '1');
miniStorage.set('mineradio-close-behavior-v2', 'exit');
miniStorage.set('mineradio-startup-resume-mode-v1', 'restart');
miniStorage.set('mineradio-startup-autoplay-v1', '1');
miniStorage.set('mineradio-startup-fast-skip-v1', '0');
miniStorage.set('mineradio-user-capsule-auto-hide-v1', '1');
miniStorage.set('mineradio-fx-fab-auto-hide-v1', '0');
miniStorage.set('mineradio-playlist-panel-pinned-v1', '1');
miniStorage.set('mineradio-controls-auto-hide-v1', '1');
const hydrated = preferencesPersistence.hydratePreferencesFromStorage();
const hydratedState = preferencesStore.getPreferencesState();
eq(hydratedState.diyPlayerMode, true, '水合 diyPlayerMode');
eq(hydratedState.closeBehaviorPreference, 'exit', '水合 closeBehaviorPreference');
eq(hydratedState.startupResumeModePreference, 'restart', '水合 startupResumeModePreference');
eq(hydratedState.startupAutoplayPreference, true, '水合 startupAutoplayPreference');
eq(hydratedState.startupFastSkipPreference, false, '水合 startupFastSkipPreference');
eq(hydratedState.userCapsuleAutoHide, true, '水合 userCapsuleAutoHide');
eq(hydratedState.fxFabAutoHide, false, '水合 fxFabAutoHide');
eq(hydratedState.playlistPanelPinned, true, '水合 playlistPanelPinned');
eq(hydratedState.controlsAutoHide, true, '水合 controlsAutoHide');
eq(hydrated.diyPlayerMode, true, 'hydrate 返回值含 diyPlayerMode');
eq(Object.keys(hydrated).length, 9, 'hydrate 返回 9 个键');

// 5.6 面板纯函数与 bridge 挂载。
eq(preferencesPanel.preferencesUiModesText('definitely_missing_key', '兜底 {n}', { n: 2 }), '兜底 2', '缺键走兜底模板并插值');
eq(preferencesPanel.preferencesUiModesText('definitely_missing_key', null), 'definitely_missing_key', '缺键且无兜底返回键名');
preferencesStore.patchPreferences({ startupResumeModePreference: 'resume' });
eq(preferencesPanel.startupResumeSecondsFromSnapshot({ currentTime: 12.5 }), 12.5, 'resume 模式保留播放进度');
preferencesStore.patchPreferences({ startupResumeModePreference: 'restart' });
eq(preferencesPanel.startupResumeSecondsFromSnapshot({ currentTime: 12.5 }), 0, 'restart 模式从 0 开始');
preferencesStore.patchPreferences({ startupResumeModePreference: 'resume' });
eq(window.hydratePreferencesFromStorage, preferencesPersistence.hydratePreferencesFromStorage, 'window.hydratePreferencesFromStorage 已挂出');
eq(window.readBooleanPreference, preferencesPersistence.readBooleanPreference, 'window.readBooleanPreference 已挂出');
eq(window.normalizeAudioFadeMs, preferencesPersistence.normalizeAudioFadeMs, 'window.normalizeAudioFadeMs 已挂出');
eq(window.toggleDiyMode, preferencesPanel.toggleDiyMode, 'window.toggleDiyMode 已挂出');
eq(window.toggleStartupAutoplay, preferencesPanel.toggleStartupAutoplay, 'window.toggleStartupAutoplay 已挂出');
eq(window.applyDiyMode, preferencesPanel.applyDiyMode, 'window.applyDiyMode 已挂出');
eq(typeof window.desktopSoftwarePointerIgnored, 'function', 'window.desktopSoftwarePointerIgnored 已挂出');
for (const name of [
  'preferencesUiModesText', 'syncCloseBehaviorUi', 'setCloseBehaviorPreference', 'initializeDesktopCloseBehavior',
  'syncStartupResumeModeUi', 'setStartupResumeModePreference', 'applyStartupAutoplayUi', 'toggleStartupFastSkip',
  'applySpotifyRemotePrefsUi', 'toggleSpotifySwitchSource', 'toggleSpotifyRemoteLaunch', 'applyPreferredSourceUi',
  'setPreferredSourceProvider', 'applyUserCapsuleAutoHideState', 'toggleUserCapsuleAutoHide',
  'updateUserCapsuleAutoHideFromPointer', 'applyFxFabAutoHideState', 'toggleFxFabAutoHide',
  'updateFxFabAutoHideFromPointer', 'syncFullscreenToolsRow', 'layoutFullscreenToolsZone',
  'setupFullscreenToolsLayoutTracking', 'shouldSuppressFullscreenToolsPeek', 'updateFullscreenToolsPeekFromPointer',
  'syncDiyModeButton', 'FULLSCREEN_TOOL_SELECTORS',
]) {
  assert(window[name] !== undefined, `window.${name} 已挂出`);
}
// 5.7 store 复位，避免影响后面其它断言。
preferencesStore.hydratePreferences(preferencesStore.createPreferencesState());

// ── 6. features/fx/{actions,bindings}.js（期 4 / 方案 02 Phase 3 第 1 项）────────
// 原 classic 07-fx/07-bindings-shelf-immersive.js：动作层在 actions、DOM 绑定在 bindings，
// 函数按原名由 bridge 挂回；面板悬停簿记挂成访问器转发到模块状态。
const fxActions = await importPublic('js/features/fx/actions.js');
const fxBindings = await importPublic('js/features/fx/bindings.js');

eq(window.bindFxPanel, fxBindings.bindFxPanel, 'window.bindFxPanel 指向 bindings 导出');
for (const name of [
  'bindingsShelfImmersiveText', 'toggleWallpaperModeFromUi', 'toggleFx', 'closeFxPanelVisual',
  'toggleFxPanel', 'handleFxFabClick', 'resetFx', 'setShelfMode', 'updateShelfControlUi',
  'refreshShelfVisuals', 'setShelfCameraMode', 'setShelfPresence', 'setShelfAccentColor',
  'resetShelfAccentColor', 'syncControlsAutoHideButton', 'setParticleLyricsSilently',
  'updateImmersiveButton', 'closeImmersiveInterference', 'setImmersiveMode', 'toggleImmersiveMode',
  'setCamMode',
]) {
  eq(window[name], fxActions[name], `window.${name} 指向 actions 导出`);
}

// 文本助手：缺键走兜底模板 + 插值；命中词典时与 i18n.t 一致。
eq(fxActions.bindingsShelfImmersiveText('__definitely_missing_key__', '兜底 {n}', { n: 2 }), '兜底 2', '缺键走兜底模板并插值');
eq(fxActions.bindingsShelfImmersiveText('__definitely_missing_key__', null), '__definitely_missing_key__', '缺键且无兜底返回键名');
eq(fxActions.bindingsShelfImmersiveText('bind_beat_analysis_on'), i18n.t('bind_beat_analysis_on'), '命中词典时返回 i18n.t 结果');

// 面板悬停簿记：window 访问器 ↔ 模块内状态双向同步（classic 02-peek-panels-upload.js 按裸名读写）。
const clickClosedDesc = Object.getOwnPropertyDescriptor(window, 'fxPanelClickClosed');
assert(clickClosedDesc && typeof clickClosedDesc.get === 'function' && typeof clickClosedDesc.set === 'function', 'fxPanelClickClosed 是访问器');
eq(fxActions.getFxPanelClickClosed(), false, '初始未抑制悬停重开');
window.fxPanelClickClosed = true;
eq(fxActions.getFxPanelClickClosed(), true, '写窗口访问器进入模块状态');
fxActions.setFxPanelClickClosed(false);
eq(window.fxPanelClickClosed, false, '模块写状态经访问器读回');
window.fxPanelPeekOpenedAt = 4321;
eq(fxActions.getFxPanelPeekOpenedAt(), 4321, 'fxPanelPeekOpenedAt 访问器往返');
fxActions.setFxPanelPeekOpenedAt('abc');
eq(window.fxPanelPeekOpenedAt, 0, 'fxPanelPeekOpenedAt 非数字归零');

// toggleFx：翻转 root.fx（bridge-state 访问器）→ emitFxChanged → 经桩函数保存/提示。
const restoreStubs = [];
function stubGlobal(name, fn) {
  const had = Object.prototype.hasOwnProperty.call(globalThis, name);
  const prev = globalThis[name];
  globalThis[name] = fn;
  restoreStubs.push(() => { if (had) globalThis[name] = prev; else delete globalThis[name]; });
}
const noop = () => {};
stubGlobal('isDevelopmentLockedFx', () => false);
stubGlobal('saveLyricLayout', noop);
stubGlobal('syncFxUniforms', noop);
stubGlobal('showToast', noop);
fxStore.setFx(fxStore.createFxState().fx);
const toggledKeys = [];
const offToggle = fxStore.subscribeFxChanged((obj, key) => toggledKeys.push(key));
fxActions.toggleFx('bloom');
eq(fxStore.getFx().bloom, true, 'toggleFx 把默认关闭的 bloom 翻成 true');
eq(toggledKeys.join(','), 'bloom', 'toggleFx 翻转后发 emitFxChanged(key)');
fxActions.toggleFx('bloom');
eq(fxStore.getFx().bloom, false, '再次 toggleFx 翻回 false');
offToggle();
fxStore.setFx(null);

// bindFxPanel：全部监听走同一个 AbortSignal；重复绑定先 abort 旧监听，dispose 解绑。
stubGlobal('liftFxFloatingPopups', noop);
stubGlobal('relabelFxPanelControls', noop);
stubGlobal('organizeFxPanel', noop);
stubGlobal('bindHotkeySettings', noop);
stubGlobal('bindCloseBehaviorControls', noop);
stubGlobal('bindStartupResumeModeControls', noop);
stubGlobal('bindAudioOutputControls', noop);
stubGlobal('buildPresetGrid', noop);
stubGlobal('renderUserFxArchives', noop);
stubGlobal('buildLyricColorControls', noop);
stubGlobal('bindColorLabPicker', noop);
stubGlobal('bindColorLabRows', noop);
stubGlobal('updateFxInputs', noop);
stubGlobal('initFxConsoleSearchAndHistory', noop);
stubGlobal('ensureFxSliderResetButton', noop);
const recordedListeners = [];
const fakeSlider = {
  value: '0.5',
  parentElement: { querySelector: () => null },
  addEventListener(type, fn, opts) { recordedListeners.push({ type, fn, opts }); },
};
const origGetElementById = document.getElementById;
document.getElementById = (id) => (id === 'fx-intensity' ? fakeSlider : null);
const handles = [];
const bind1 = fxBindings.bindFxPanel();
assert(bind1 && typeof bind1.dispose === 'function', 'bindFxPanel 返回 { dispose }');
const firstSignal = recordedListeners[0] && recordedListeners[0].opts && recordedListeners[0].opts.signal;
assert(firstSignal && typeof firstSignal.aborted === 'boolean', '监听带 AbortSignal');
const bind2 = fxBindings.bindFxPanel();
eq(firstSignal.aborted, true, '重复 bindFxPanel 先 abort 上一轮监听');
const secondSignal = recordedListeners[recordedListeners.length - 1].opts.signal;
assert(secondSignal !== firstSignal && secondSignal.aborted === false, '新一轮监听用新的控制器');
assert(recordedListeners.every((l) => l.opts && l.opts.signal), '所有 addEventListener 都带 signal');
bind2.dispose();
eq(secondSignal.aborted, true, 'dispose 后最新信号已 abort');
document.getElementById = origGetElementById;
for (const restore of restoreStubs.reverse()) restore();

// ── 7. features/wallpaper/*（期 5 / 方案 02 Phase 3 第 2 项）────────────────────
// 原 classic 07-fx/03-wallpaper-engine-library.js（3488 行）拆成 9 个 ESM 模块，懒加载入口
// index.js 由 runtime-lazy.js 以 <script type="module"> 注入。这里只 import 不依赖 DOM 的
// state / persist 与各模块的导出面；入口 index.js 顶层会初始化库（需要 DOM），不在单测范围内。
const wpState = await importPublic('js/features/wallpaper/state.js');
const wpPersist = await importPublic('js/features/wallpaper/persist.js');
const wpLibrary = await importPublic('js/features/wallpaper/library.js');
const wpVisuals = await importPublic('js/features/wallpaper/visuals.js');
const wpCapture = await importPublic('js/features/wallpaper/capture.js');
const wpRotation = await importPublic('js/features/wallpaper/rotation.js');
const wpPointer = await importPublic('js/features/wallpaper/pointer-session.js');
const wpHost = await importPublic('js/features/wallpaper/host-session.js');

eq(Object.keys(wpState.W).length, 58, 'W 收口 58 个原顶层可变 var');
eq(wpState.W.wallpaperEngineProjects.length, 0, 'W 默认 projects 空数组');
eq(wpState.W.wallpaperEngineSelection, null, 'W 默认 selection 为 null（由 initWallpaperState 装配）');
eq(wpState.WALLPAPER_ENGINE_SELECTION_STORE_KEY, 'mineradio-wallpaper-engine-selection-v1', '存储键常量逐字保留');
eq(wpState.W.wallpaperEngineRotationSet instanceof Set, true, 'W 默认 rotationSet 为 Set');
eq(wpState.WALLPAPER_ENGINE_ROTATION_DEFAULT_INTERVAL_MINUTES, 15, '轮换默认间隔常量');
eq(wpState.WALLPAPER_ENGINE_LEGACY_DEFAULT_SCALE, 1.08, '旧默认缩放常量');

const wallIdA = 'aaaaaaaaaaaaaaaaaaaaaaaa';
const wallIdB = 'bbbbbbbbbbbbbbbbbbbbbbbb';
const normActive = wpPersist.normalizeWallpaperEngineSelection({ active: true, id: wallIdA, kind: 'engine', title: 'A' });
eq(normActive.active, true, '24 位 hex + active 归一为 active');
eq(normActive.kind, 'engine', 'kind 保留 engine');
const normBad = wpPersist.normalizeWallpaperEngineSelection({ active: true, id: 'abc-123', visualScale: 9, visualOpacity: -2, visualPositionX: 8, mediaType: 'x' });
eq(normBad.active, false, 'id 不足 24 位 hex 时 active 归 false');
eq(normBad.id, 'abc123', 'id 只保留 hex 字符');
eq(normBad.visualScale, 1.6, 'visualScale 上限 1.6');
eq(normBad.visualOpacity, 0.15, 'visualOpacity 下限 0.15');
eq(normBad.visualPositionX, 0.5, 'visualPositionX 上限 0.5');
eq(normBad.kind, 'preview', 'kind 缺省回退 preview');
eq(normBad.mediaType, 'image', 'mediaType 非 video 归 image');

// 旧默认缩放 1.08 只迁移一次；迁移标记写入后不再改动用户值。
globalThis.localStorage.removeItem('mineradio-wallpaper-engine-selection-v1');
globalThis.localStorage.removeItem('mineradio.wallpaperEngine.scaleUnzoomMigrated.v1');
const migratedOnce = wpPersist.migrateWallpaperEngineLegacyDefaultScale({ visualScale: 1.08, id: wallIdA });
eq(migratedOnce.visualScale, 1, '停在 1.08 的旧记录迁移到 1');
eq(globalThis.localStorage.getItem('mineradio.wallpaperEngine.scaleUnzoomMigrated.v1'), '1', '迁移标记已写入');
const migratedTwice = wpPersist.migrateWallpaperEngineLegacyDefaultScale({ visualScale: 1.08 });
eq(migratedTwice.visualScale, 1.08, '迁移只跑一次');
eq(wpPersist.migrateWallpaperEngineLegacyDefaultScale({ visualScale: 1.3 }).visualScale, 1.3, '非旧默认值保持不动');

// initWallpaperState：按拆分前顶层顺序把 localStorage 值装配进 W。
globalThis.localStorage.setItem('mineradio-wallpaper-engine-hidden-v1', JSON.stringify([wallIdA, 'not-an-id']));
globalThis.localStorage.setItem('mineradio-wallpaper-engine-favorites-v1', JSON.stringify([wallIdB]));
globalThis.localStorage.setItem('mineradio-wallpaper-engine-selection-v1', JSON.stringify({ active: true, id: wallIdA, kind: 'engine', title: 'A', visualScale: 1 }));
globalThis.localStorage.setItem('mineradio-we-rotation-set-v1', JSON.stringify([wallIdB]));
globalThis.localStorage.setItem('mineradio-we-rotation-config-v1', JSON.stringify({ enabled: true, intervalMinutes: 999 }));
globalThis.localStorage.setItem('mineradio-wallpaper-engine-audio-muted-v1', JSON.stringify({ [wallIdA]: false }));
wpPersist.initWallpaperState();
eq(wpState.W.wallpaperEngineSelection.id, wallIdA, 'initWallpaperState 装配选中壁纸');
eq(wpState.W.wallpaperEngineSelection.active, true, '选中壁纸 active 保留');
eq(wpState.W.hiddenWallpaperEngineIds.size, 1, '隐藏集合过滤非法 id');
eq(wpState.W.hiddenWallpaperEngineIds.has(wallIdA), true, '隐藏集合含合法 id');
eq(wpState.W.favoriteWallpaperEngineIds.has(wallIdB), true, '收藏集合装配');
eq(wpState.W.wallpaperEngineRotationSet.has(wallIdB), true, '轮换集合装配');
eq(wpState.W.wallpaperEngineRotationConfig.enabled, true, '轮换配置装配 enabled');
eq(wpState.W.wallpaperEngineRotationConfig.intervalMinutes, 240, '轮换间隔钳制上限 240');
eq(wpPersist.wallpaperEngineAudioMutedForId(wallIdA), false, '按壁纸静音偏好：显式 false 可出声');
eq(wpPersist.wallpaperEngineAudioMutedForId(wallIdB), true, '按壁纸静音偏好：缺省静音');
globalThis.localStorage.removeItem('mineradio-we-rotation-config-v1');
const defaultRotationConfig = wpPersist.readWallpaperEngineRotationConfig();
eq(defaultRotationConfig.enabled, false, '缺失轮换配置时 enabled 默认 false');
eq(defaultRotationConfig.intervalMinutes, 15, '缺失轮换配置时用默认间隔 15 分钟');

// 拆分后各模块导出面与原全局函数同名同签名。
eq(typeof wpLibrary.openWallpaperEngineLibrary, 'function', 'library 导出 openWallpaperEngineLibrary');
eq(typeof wpLibrary.initializeWallpaperEngineLibrary, 'function', 'library 导出 initializeWallpaperEngineLibrary');
eq(typeof wpVisuals.resetWallpaperEngineCaptureRenderFallback, 'function', 'visuals 导出回退标记重置入口');
eq(typeof wpCapture.openWallpaperEngineCaptureStream, 'function', 'capture 导出 openWallpaperEngineCaptureStream');
eq(typeof wpRotation.restartWallpaperEngineRotationTimer, 'function', 'rotation 导出 restartWallpaperEngineRotationTimer');
eq(typeof wpHost.toggleWallpaperEngineAudioMuted, 'function', 'host-session 导出 toggleWallpaperEngineAudioMuted');
eq(typeof wpPointer.queueWallpaperEnginePointerActivity, 'function', 'pointer-session 导出 queueWallpaperEnginePointerActivity');
wpState.W.wallpaperEngineCaptureRenderFallback = true;
wpVisuals.resetWallpaperEngineCaptureRenderFallback();
eq(wpState.W.wallpaperEngineCaptureRenderFallback, false, 'resetWallpaperEngineCaptureRenderFallback 清零回退标记');
// 入口 index.js 挂出的 3 个重施/玻璃采样函数 + 2 个共享状态访问器（classic / features/fx/actions.js 按裸名用）。
eq(typeof wpVisuals.applyWallpaperEngineBackground, 'function', 'visuals 导出 applyWallpaperEngineBackground');
eq(typeof wpCapture.stopWallpaperEngineGlassCaptureStream, 'function', 'capture 导出 stopWallpaperEngineGlassCaptureStream');
eq(typeof wpCapture.scheduleWallpaperEngineGlassSamplerCapture, 'function', 'capture 导出 scheduleWallpaperEngineGlassSamplerCapture');
const wpIndexSource = readFileSync(path.join(PUBLIC, 'js', 'features', 'wallpaper', 'index.js'), 'utf8');
for (const name of ['applyWallpaperEngineBackground', 'stopWallpaperEngineGlassCaptureStream', 'scheduleWallpaperEngineGlassSamplerCapture']) {
  assert(wpIndexSource.includes(`window.${name} = `), `wallpaper/index.js 挂 window.${name}`);
}
for (const name of ['wallpaperEngineCaptureMode', 'wallpaperEngineLayerToken']) {
  assert(wpIndexSource.includes(`Object.defineProperty(window, '${name}'`), `wallpaper/index.js 挂 window.${name} 访问器`);
}

// ── 8. features/desktop-overlay/*（期 6 / 方案 02 Phase 3 第 3 项）──────────────────
// 原 classic 10-shell/04-desktop-overlay-fullscreen.js（2150 行 / 87 函数 / 23 顶层 var）拆成
// 9 个 ESM 模块；这里覆盖共享状态默认值、纯函数与两类控制器的生命周期（AbortController + dispose）。
const doState = await importPublic('js/features/desktop-overlay/state.js');
const doIconShield = await importPublic('js/features/desktop-overlay/icon-shield.js');
const doDock = await importPublic('js/features/desktop-overlay/dock.js');
const doPointer = await importPublic('js/features/desktop-overlay/pointer-idle.js');
const doModeControls = await importPublic('js/features/desktop-overlay/mode-controls.js');
const doLyrics = await importPublic('js/features/desktop-overlay/lyrics-sync.js');
const doWallpaperSync = await importPublic('js/features/desktop-overlay/wallpaper-sync.js');
const doFullscreen = await importPublic('js/features/desktop-overlay/fullscreen.js');
const desktopOverlay = await importPublic('js/features/desktop-overlay/index.js');

// 8.1 共享状态 S：21 个原顶层可变 var 收口 + 两条常量保留原名
eq(Object.keys(doState.S).length, 21, 'S 收口 21 个原顶层可变 var');
eq(doState.S.desktopWallpaperRuntimeState.supported, true, '桌面壁纸运行时状态默认 supported');
eq(doState.S.desktopWallpaperRuntimeState.active, false, '桌面壁纸运行时状态默认 inactive');
eq(doState.S.desktopFullscreenActive, false, 'desktopFullscreenActive 默认 false');
eq(Object.keys(doState.S.desktopWindowState).length, 0, 'desktopWindowState 默认空对象');
eq(doState.S.desktopModeControlDockState.open, false, 'dock 默认关闭');
eq(doState.S.desktopPointerRouteReporter.overControls, false, '指针转发表默认不在控制器上');
eq(doState.S.desktopIconShieldReporter.observedElements.length, 0, '图标排除区观察列表默认空');
eq(doState.DESKTOP_ICON_SHIELD_TARGETS.length, 35, 'DESKTOP_ICON_SHIELD_TARGETS 35 项');
eq(doState.DESKTOP_ICON_SHIELD_SELECTOR.startsWith('#bottom-bar,#search-area,#top-right'), true, '选择器由 targets 派生');
eq(doState.DESKTOP_ICON_SHIELD_SELECTOR.split(',').length, 35, '选择器与 targets 一一对应');

// 8.2 文案 / 宿主桥取值 / 纯函数
eq(doState.desktopOverlayFullscreenText('__definitely_missing_key__', '兜底 {n}', { n: 2 }), '兜底 2', '缺键走兜底模板并插值');
eq(doState.desktopOverlayFullscreenText('__definitely_missing_key__'), '__definitely_missing_key__', '缺键且无兜底时返回键名');
const prevDesktopI18n = window.MineradioI18n;
window.MineradioI18n = i18n;
eq(doState.desktopOverlayFullscreenText('bind_beat_analysis_on'), i18n.t('bind_beat_analysis_on'), '命中词典时用 i18n 文案');
window.MineradioI18n = prevDesktopI18n;

const vsDesktopWindowBefore = Object.prototype.hasOwnProperty.call(window, 'desktopWindow') ? window.desktopWindow : undefined;
delete window.desktopWindow;
eq(doState.getDesktopWindowApi(), null, '没有 desktopWindow 时返回 null');
window.desktopWindow = { isDesktop: false };
eq(doState.getDesktopWindowApi(), null, '非桌面窗口返回 null');
const fakeDesktopApi = { isDesktop: true };
window.desktopWindow = fakeDesktopApi;
eq(doState.getDesktopWindowApi(), fakeDesktopApi, '桌面窗口返回 window.desktopWindow');
if (vsDesktopWindowBefore === undefined) delete window.desktopWindow;
else window.desktopWindow = vsDesktopWindowBefore;
eq(doFullscreen.initDesktopWindowShell(), null, '非桌面模式下 initDesktopWindowShell 直接返回 null');

eq(doLyrics.normalizeDesktopLyricText('  a   b\n c '), 'a b c', 'normalizeDesktopLyricText 折叠空白并 trim');
eq(doLyrics.normalizeDesktopLyricText(null), '', 'normalizeDesktopLyricText 空输入得空串');
eq(doLyrics.desktopOverlayColorValue('rgba(1, 2, 3, 0.5)', '#fff'), 'rgba(1, 2, 3, 0.5)', 'rgba() 原样保留');
eq(doLyrics.desktopOverlayColorValue('not-a-color', '#9cffdf'), '#9cffdf', '非法颜色回退 fallback');
eq(doPointer.desktopPointInClientRect(5, 5, { left: 0, right: 10, top: 0, bottom: 10 }), true, '矩形内命中');
eq(doPointer.desktopPointInClientRect(10, 5, { left: 0, right: 10, top: 0, bottom: 10 }), false, '右边界不算命中');
eq(doPointer.desktopPointInClientRect(5, 5, null), false, '空矩形返回 false');
eq(doIconShield.desktopIconsAreVisible({}), true, '未声明 desktopIconsVisible 视为可见');
eq(doIconShield.desktopIconsAreVisible({ desktopIconsVisible: false }), false, 'desktopIconsVisible=false 视为隐藏');
eq(doIconShield.desktopUsesLayeredExplorerColorkey({ iconLayerMode: 'explorer-layered-colorkey' }), true, 'explorer-layered-colorkey 判定');
eq(doIconShield.desktopUsesLayeredExplorerColorkey({}), false, '其它模式不算 layered colorkey');

// 8.3 控制器生命周期：监听全部带 signal；重复 init 先 abort 上一轮；dispose 退订 api 回调并清计时器
const recordedDoListeners = [];
function makeFakeDesktopEl(id) {
  return {
    id,
    style: {},
    classList: { toggle() { return false; }, add() {}, remove() {}, contains() { return false; } },
    setAttribute() {},
    removeAttribute() {},
    focus() {},
    contains() { return false; },
    querySelectorAll() { return []; },
    addEventListener(type, fn, opts) { recordedDoListeners.push({ id, type, fn, opts }); },
  };
}
const origDoGetElementById = document.getElementById;
const origDoBody = document.body;
const fakeDesktopEls = new Map();
for (const id of ['desktop-mode-control-dock', 'desktop-mode-control-handle', 'desktop-mode-control-panel', 'desktop-software-lock-toggle', 'desktop-icons-visible-toggle', 'desktop-mode-exit-btn']) {
  fakeDesktopEls.set(id, makeFakeDesktopEl(id));
}
const fakeBodyClasses = new Set();
document.body = {
  children: [],
  appendChild() {},
  contains() { return false; },
  classList: {
    toggle(cls, on) {
      const want = on === undefined ? !fakeBodyClasses.has(cls) : !!on;
      if (want) fakeBodyClasses.add(cls); else fakeBodyClasses.delete(cls);
      return want;
    },
    add(cls) { fakeBodyClasses.add(cls); },
    remove(cls) { fakeBodyClasses.delete(cls); },
    contains(cls) { return fakeBodyClasses.has(cls); },
  },
};
document.getElementById = (id) => (fakeDesktopEls.has(id) ? fakeDesktopEls.get(id) : null);
const origDoDocAdd = document.addEventListener;
const origDoWinAdd = window.addEventListener;
document.addEventListener = (type, fn, opts) => recordedDoListeners.push({ id: '#document', type, fn, opts });
window.addEventListener = (type, fn, opts) => recordedDoListeners.push({ id: '#window', type, fn, opts });

let doHoverRegistered = 0;
let doHoverUnsubscribed = 0;
const fakeControlsApi = {
  onDesktopControllerHover() {
    doHoverRegistered += 1;
    return () => { doHoverUnsubscribed += 1; };
  },
};
const doControls1 = doModeControls.initDesktopModeControls(fakeControlsApi);
eq(!!doControls1 && typeof doControls1.dispose === 'function', true, 'initDesktopModeControls 返回 { dispose }');
eq(recordedDoListeners.length, 18, '控制器绑定 18 个 DOM 监听');
eq(recordedDoListeners.every((l) => l.opts && l.opts.signal && typeof l.opts.signal.aborted === 'boolean'), true, '18 个监听都带 signal');
const doFirstSignal = recordedDoListeners[0].opts.signal;
eq(doFirstSignal.aborted, false, '第一轮控制器未 abort');
eq(recordedDoListeners.filter((l) => l.type === 'pointerdown' && l.opts.capture === true).length, 1, 'pointerdown 保留 capture + signal');
eq(recordedDoListeners.filter((l) => l.type === 'mousemove' && l.opts.passive === true).length, 1, 'mousemove 保留 passive + signal');
eq(doHoverRegistered, 1, 'api.onDesktopControllerHover 注册一次');

recordedDoListeners.length = 0;
const doControls2 = doModeControls.initDesktopModeControls(fakeControlsApi);
eq(doFirstSignal.aborted, true, '重复 init 先 abort 上一轮控制器');
eq(recordedDoListeners.length, 18, '第二次 init 重新挂 18 个监听');
const doSecondSignal = recordedDoListeners[0].opts.signal;
eq(doSecondSignal.aborted, false, '第二轮控制器生效');
eq(doHoverRegistered, 2, 'api.onDesktopControllerHover 每轮各注册一次');

doControls2.dispose();
eq(doSecondSignal.aborted, true, 'dispose 后 controller aborted');
eq(doHoverUnsubscribed, 2, 'dispose 退订 api 回调（两轮各一次）');
eq(doState.S.desktopPointerRouteReporter.timer, 0, 'dispose 清掉挂起中的指针上报计时器');

fakeDesktopEls.delete('desktop-mode-control-dock');
eq(doModeControls.initDesktopModeControls(fakeControlsApi), null, '缺少 dock 元素时返回 null');
fakeDesktopEls.set('desktop-mode-control-dock', makeFakeDesktopEl('desktop-mode-control-dock'));

// 8.4 图标排除区上报器：观察器 / 心跳在 dispose 里收掉
eq(doIconShield.initDesktopIconShieldReporter(null), null, 'initDesktopIconShieldReporter(null) 返回 null');
eq(doIconShield.initDesktopIconShieldReporter({}), null, 'api 缺 updateDesktopIconShields 时返回 null');
const doIconShieldHandle = doIconShield.initDesktopIconShieldReporter({ updateDesktopIconShields() {} });
eq(!!doIconShieldHandle && typeof doIconShieldHandle.dispose === 'function', true, 'initDesktopIconShieldReporter 返回 { dispose }');
assert(doState.S.desktopIconShieldReporter.shelfTimer !== 0, '上报器启动 250ms 心跳');
assert(doState.S.desktopIconShieldReporter.timer !== 0, '上报器排队了一次 100ms 上报');
doIconShieldHandle.dispose();
eq(doState.S.desktopIconShieldReporter.shelfTimer, 0, 'dispose 清掉心跳定时器');
eq(doState.S.desktopIconShieldReporter.timer, 0, 'dispose 清掉排队中的上报');
eq(doState.S.desktopIconShieldReporter.observedElements.length, 0, 'dispose 清空观察列表');

// 8.5 入口：initDesktopOverlay 起 320ms 心跳 + 外壳初始化；dispose 停心跳（否则 Node 进程不会退出）
const doOverlayHandle = desktopOverlay.initDesktopOverlay();
eq(!!doOverlayHandle && typeof doOverlayHandle.dispose === 'function', true, 'initDesktopOverlay 返回 { dispose }');
eq(typeof desktopOverlay.syncDesktopOverlayState, 'function', '入口导出 syncDesktopOverlayState');
desktopOverlay.disposeDesktopOverlay();
desktopOverlay.disposeDesktopOverlay();

eq(desktopOverlay.getDesktopWindowApi, doState.getDesktopWindowApi, '入口重导出 getDesktopWindowApi');
eq(desktopOverlay.toggleFullscreen, doFullscreen.toggleFullscreen, '入口重导出 toggleFullscreen');
eq(desktopOverlay.applyWallpaperModeState, doWallpaperSync.applyWallpaperModeState, '入口重导出 applyWallpaperModeState');
eq(desktopOverlay.desktopWallpaperErrorLabel, doWallpaperSync.desktopWallpaperErrorLabel, '入口重导出 desktopWallpaperErrorLabel');
eq(desktopOverlay.currentDesktopSongMeta, doLyrics.currentDesktopSongMeta, '入口重导出 currentDesktopSongMeta');
eq(desktopOverlay.currentDesktopLyricSnapshot, doLyrics.currentDesktopLyricSnapshot, '入口重导出 currentDesktopLyricSnapshot');
eq(desktopOverlay.syncDesktopOverlayState === desktopOverlay.syncDesktopOverlayState, true, 'syncDesktopOverlayState 是函数');
eq(typeof doDock.updateDesktopModeControl, 'function', 'dock 导出 updateDesktopModeControl');
eq(typeof doPointer.flushDesktopPointerRouteReport, 'function', 'pointer-idle 导出 flushDesktopPointerRouteReport');

document.getElementById = origDoGetElementById;
document.addEventListener = origDoDocAdd;
window.addEventListener = origDoWinAdd;
document.body = origDoBody;

// ── 9. 登录弹窗拆分（Phase 3 第 4 项）+ ui/focus-trap.js ───────────────────────
// 9.1 focus-trap：可聚焦过滤、Tab 循环、Esc 回调与输入框豁免、focusin 拉回、release 归还焦点
const focusTrap = await importPublic('js/ui/focus-trap.js');
assert(focusTrap.FOCUSABLE_SELECTOR.includes('button:not([disabled])'), 'FOCUSABLE_SELECTOR 含 enabled button');
assert(focusTrap.FOCUSABLE_SELECTOR.includes('input:not([disabled]):not([type="hidden"])'), 'FOCUSABLE_SELECTOR 排除 disabled/hidden input');
assert(focusTrap.FOCUSABLE_SELECTOR.includes('[tabindex]:not([tabindex="-1"])'), 'FOCUSABLE_SELECTOR 排除 tabindex=-1');

function makeTrapEl(id, opts) {
  opts = opts || {};
  const el = {
    id,
    tagName: opts.tagName || 'BUTTON',
    hidden: !!opts.hidden,
    disabled: !!opts.disabled,
    attrs: opts.attrs || {},
    isContentEditable: !!opts.isContentEditable,
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attrs, name) ? this.attrs[name] : null; },
    closest(selector) {
      if (opts.inInert && selector === '[inert]') return { tagName: 'DIV' };
      if (opts.ariaHidden && selector === '[aria-hidden="true"]') return { tagName: 'DIV' };
      if (opts.contentEditableHost && selector === '[contenteditable="true"]') return opts.contentEditableHost;
      return null;
    },
    getClientRects() { return opts.noRects ? [] : [{ width: 10, height: 10 }]; },
    focus() { fakeDoc.activeElement = el; return true; },
  };
  return el;
}

const trapNodes = new Set();
const fakeDoc = {
  activeElement: null,
  listeners: [],
  addEventListener(type, fn, capture) { this.listeners.push({ type, fn, capture: !!capture }); },
  removeEventListener(type, fn, capture) {
    const idx = this.listeners.findIndex((l) => l.type === type && l.fn === fn && l.capture === !!capture);
    if (idx >= 0) this.listeners.splice(idx, 1);
  },
  contains(node) { return trapNodes.has(node); },
};
const trapTrigger = makeTrapEl('trigger');
const trapOutside = makeTrapEl('outside');
const trapItems = [makeTrapEl('a'), makeTrapEl('b'), makeTrapEl('c')];
const trapHidden = makeTrapEl('hidden', { hidden: true });
const trapDisabled = makeTrapEl('disabled', { disabled: true });
const trapAria = makeTrapEl('aria', { ariaHidden: true });
const trapInert = makeTrapEl('inert-el', { inInert: true });
const trapNoLayout = makeTrapEl('nolayout', { noRects: true });
const trapContainer = {
  id: 'modal',
  ownerDocument: fakeDoc,
  hidden: false,
  querySelectorAll() { return [trapItems[0], trapItems[1], trapItems[2], trapHidden, trapDisabled, trapAria, trapInert, trapNoLayout]; },
  contains(node) { return node === trapContainer || trapItems.indexOf(node) >= 0; },
  focus() { fakeDoc.activeElement = trapContainer; return true; },
};
for (const node of [trapTrigger, trapOutside, trapContainer, ...trapItems, trapHidden, trapDisabled, trapAria, trapInert, trapNoLayout]) trapNodes.add(node);

eq(focusTrap.getFocusableElements(trapContainer).map((el) => el.id).join(','), 'a,b,c', 'getFocusableElements 过滤 hidden/disabled/aria-hidden/inert/无布局');
eq(focusTrap.getFocusableElements(null).length, 0, 'getFocusableElements(null) 返回空数组');

fakeDoc.activeElement = trapTrigger;
let escapeCalls = 0;
const trap = focusTrap.trapFocus(trapContainer, {
  initialFocus: trapItems[1],
  onEscape() { escapeCalls += 1; },
});
eq(trap.released, false, 'trapFocus 初始未释放');
eq(fakeDoc.activeElement, trapItems[1], 'trapFocus 初始焦点落在 initialFocus');
eq(trap.containsFocus(), true, 'containsFocus 包含当前焦点');
eq(fakeDoc.listeners.length, 2, 'trapFocus 在 document 上挂 keydown + focusin 两个监听');
const keydownFn = fakeDoc.listeners.find((l) => l.type === 'keydown' && l.capture === false).fn;
const focusinFn = fakeDoc.listeners.find((l) => l.type === 'focusin' && l.capture === true).fn;

function fireKey(key, target, extra) {
  let prevented = false;
  const evt = Object.assign({ key, target, shiftKey: false, altKey: false, ctrlKey: false, metaKey: false, isComposing: false, defaultPrevented: false, preventDefault() { prevented = true; } }, extra || {});
  keydownFn(evt);
  return prevented;
}
assert(fireKey('Tab', trapItems[1]) === true, 'Tab 被 trapFocus preventDefault');
eq(fakeDoc.activeElement, trapItems[2], 'Tab 前进到下一项');
fireKey('Tab', trapItems[2]);
eq(fakeDoc.activeElement, trapItems[0], 'Tab 在最后一项回卷到第一项');
fireKey('Tab', trapItems[0], { shiftKey: true });
eq(fakeDoc.activeElement, trapItems[2], 'Shift+Tab 在第一项回卷到最后一项');
fakeDoc.activeElement = trapOutside;
fireKey('Tab', trapOutside);
eq(fakeDoc.activeElement, trapItems[0], '焦点在容器外时 Tab 拉回首个可聚焦项');

eq(fireKey('Escape', trapContainer), true, 'Esc 被 preventDefault');
eq(escapeCalls, 1, 'Esc 触发 onEscape');
fireKey('Escape', makeTrapEl('input-el', { tagName: 'INPUT' }));
eq(escapeCalls, 1, '输入框内 Esc 不触发 onEscape');
fireKey('Escape', makeTrapEl('ce-el', { tagName: 'DIV', isContentEditable: true }));
eq(escapeCalls, 1, 'contenteditable 内 Esc 不触发 onEscape');
fireKey('Escape', trapContainer, { ctrlKey: true });
eq(escapeCalls, 1, '带修饰键的 Esc 不触发 onEscape');
fireKey('Escape', trapContainer, { isComposing: true });
eq(escapeCalls, 1, '输入法组合中的 Esc 不触发 onEscape');
fireKey('Escape', trapContainer);
eq(escapeCalls, 2, '普通 Esc 再次触发 onEscape');
eq(fireKey('a', trapContainer), false, '非 Tab/Esc 按键不拦截');

// focusin 拉回：焦点跑到容器外时回到初始焦点；已在容器内则不动
fakeDoc.activeElement = trapOutside;
focusinFn({ target: trapOutside });
eq(fakeDoc.activeElement, trapItems[1], 'focusin 落在容器外时拉回 initialFocus');
fakeDoc.activeElement = trapItems[2];
focusinFn({ target: trapItems[2] });
eq(fakeDoc.activeElement, trapItems[2], 'focusin 在容器内不打扰');

// release：解绑监听、归还触发元素
trap.release();
eq(trap.released, true, 'release 后 released=true');
eq(fakeDoc.listeners.length, 0, 'release 移除两个监听');
eq(fakeDoc.activeElement, trapTrigger, 'release 把焦点归还打开前的元素');
trap.release();
eq(fakeDoc.listeners.length, 0, 'release 幂等');
trap.focusInitial();
eq(fakeDoc.activeElement, trapTrigger, 'release 后 focusInitial 不再抢焦点');

// 无可见可聚焦项：焦点落在容器本身，Tab 被拦住
const emptyContainer = {
  id: 'empty-modal',
  ownerDocument: fakeDoc,
  querySelectorAll() { return [trapHidden, trapInert]; },
  contains(node) { return node === emptyContainer || node === trapHidden; },
  focus() { fakeDoc.activeElement = emptyContainer; return true; },
};
trapNodes.add(emptyContainer);
fakeDoc.activeElement = trapTrigger;
const emptyTrap = focusTrap.trapFocus(emptyContainer, {});
eq(fakeDoc.activeElement, emptyContainer, '无可聚焦子项时焦点落在容器本身');
const emptyKeydown = fakeDoc.listeners.find((l) => l.type === 'keydown' && l.capture === false).fn;
let emptyPrevented = false;
emptyKeydown({ key: 'Tab', target: emptyContainer, shiftKey: false, preventDefault() { emptyPrevented = true; } });
eq(emptyPrevented, true, '无可聚焦子项时 Tab 仍被拦截');
emptyKeydown({ key: 'Escape', target: emptyContainer, preventDefault() {} });
eq(fakeDoc.activeElement, emptyContainer, '未传 onEscape 时 Esc 不报错');
emptyTrap.release();
eq(fakeDoc.activeElement, trapTrigger, '空容器 release 也归还焦点');

// 触发元素已不在文档：release 不把焦点丢给已删除节点
const detachedTrigger = makeTrapEl('detached');
fakeDoc.activeElement = detachedTrigger;
const trapDetached = focusTrap.trapFocus(trapContainer, { initialFocus: trapItems[0] });
eq(fakeDoc.activeElement, trapItems[0], '打开前元素已不在文档时仍先聚焦 initialFocus');
trapDetached.release();
eq(fakeDoc.activeElement, trapItems[0], '打开前元素不在文档时不强行归还焦点');

// 成员缺失时返回惰性句柄
const nullTrap = focusTrap.trapFocus(null, {});
eq(nullTrap.released, true, 'trapFocus(null) 直接返回已释放句柄');
eq(nullTrap.focusInitial(), false, 'trapFocus(null).focusInitial() 返回 false');
eq(nullTrap.containsFocus(), false, 'trapFocus(null).containsFocus() 返回 false');
nullTrap.release();

// 9.2 state.js：常量 / S 初值 / 纯函数 / patchAccount 写 store
const lmState = await importPublic('js/features/account/login-modal/state.js');
const lmIndex = await importPublic('js/features/account/login-modal/index.js');
const lmModal = await importPublic('js/features/account/login-modal/modal.js');
const lmQr = await importPublic('js/features/account/login-modal/qr.js');
const lmGraph = await importPublic('js/features/account/login-modal/workflow-graph.js');

eq(lmState.LOGIN_WORKFLOW_CONNECTION_STORE_KEY, 'mineradio-login-workflow-connections-v1', '工作流连接表存储键未变');
eq(lmState.SPOTIFY_REDIRECT_URI, 'http://127.0.0.1:5588/login', 'Spotify 回调地址未变');
eq(lmState.APPLE_MUSIC_STATUS_TTL_MS, 5 * 60 * 1000, 'Apple Music 状态 TTL 5 分钟');
eq(lmState.S.loginRefreshRequestSeq, 0, 'S.loginRefreshRequestSeq 初值 0');
eq(lmState.S.spotifySetupCallbackReady, false, 'S.spotifySetupCallbackReady 初值 false');
eq(lmState.S.appleMusicLoginBusy, false, 'S.appleMusicLoginBusy 初值 false');
eq(lmState.S.appleMusicSetupStages.runtime, false, 'S.appleMusicSetupStages 三步初始 false');
eq(lmState.S.loginWorkflowProviderKeys, null, '工作流平台清单懒加载（初值 null）');
assert(Array.isArray(lmState.S.loginWorkflowEdgeRenderTimers), 'S.loginWorkflowEdgeRenderTimers 初值为数组');
eq(lmState.S.spotifySetupAuthUrl, '', 'S.spotifySetupAuthUrl 初值空串');

eq(lmState.normalizeLoginProviderKey('spotify'), 'spotify', 'normalizeLoginProviderKey 保留 spotify');
eq(lmState.normalizeLoginProviderKey('applemusic'), 'applemusic', 'normalizeLoginProviderKey 保留 applemusic');
eq(lmState.normalizeLoginProviderKey('qq'), 'qq', 'normalizeLoginProviderKey 保留 qq');
eq(lmState.normalizeLoginProviderKey('kugou'), 'kugou', 'normalizeLoginProviderKey 保留 kugou');
eq(lmState.normalizeLoginProviderKey('qishui'), 'qishui', 'normalizeLoginProviderKey 保留 qishui');
eq(lmState.normalizeLoginProviderKey('bogus'), 'netease', '未知平台落到 netease');
eq(lmState.loginProviderSupportsCookieMode('netease'), true, 'netease 支持手工 Cookie');
eq(lmState.loginProviderSupportsCookieMode('qq'), true, 'qq 支持手工 Cookie');
eq(lmState.loginProviderSupportsCookieMode('spotify'), false, 'spotify 不支持手工 Cookie');
eq(lmState.loginProviderSupportsCookieMode('qishui'), false, 'qishui 不支持手工 Cookie');
eq(lmState.loginProviderSupportsCookieMode('applemusic'), false, 'applemusic 不支持手工 Cookie');
eq(lmState.loginProviderOfficialModeText('spotify').title, 'OAuth', 'Spotify 官方模式标题 OAuth');
eq(lmState.loginProviderOfficialModeText('qishui').sub.length > 0, true, '汽水官方模式有副标题');
eq(lmState.loginText('__login_missing_key__', '兜底 {n}', { n: 2 }), '兜底 2', 'loginText 缺键走兜底并替换占位符');
eq(lmState.loginText('__login_missing_key__'), '__login_missing_key__', 'loginText 缺键无兜底时返回键名');

eq(lmState.isLoginRefreshCurrent('qq', 0), false, 'provider 与当前不符时刷新请求不视为当前');
accountStore.patchAccount({ loginProvider: 'qq' });
eq(window.loginProvider, 'qq', 'bridge 的 account 访问器读到 patchAccount 写入的 loginProvider');
lmState.S.loginRefreshRequestSeq = 3;
eq(lmState.isLoginRefreshCurrent('qq', 3), true, 'provider 与请求序号都匹配才算当前');
eq(lmState.isLoginRefreshCurrent('qq', 2), false, '请求序号过期不算当前');
accountStore.patchAccount({ loginProvider: 'netease' });
lmState.S.loginRefreshRequestSeq = 0;

// 手工 Cookie 面板开关：写入走 patchAccount（store/account.js），不再直接写 window
lmState.setManualCookieOpenForProvider('qq', true);
eq(accountStore.getAccountState().qqManualCookieOpen, true, 'setManualCookieOpenForProvider 写 store（qq）');
lmState.setManualCookieOpenForProvider('netease', true);
eq(accountStore.getAccountState().neteaseManualCookieOpen, true, 'setManualCookieOpenForProvider 写 store（netease）');
lmState.setManualCookieOpenForProvider('kugou', true);
eq(accountStore.getAccountState().kugouManualCookieOpen, true, 'setManualCookieOpenForProvider 写 store（kugou）');
lmState.setManualCookieOpenForProvider('qishui', true);
eq(accountStore.getAccountState().qishuiManualCookieOpen, false, 'qishui 永不打开手工 Cookie 面板');
lmState.setManualCookieOpenForProvider('qq', false);
eq(accountStore.getAccountState().qqManualCookieOpen, false, 'setManualCookieOpenForProvider(false) 关闭面板');
accountStore.patchAccount({ qqManualCookieOpen: true });
eq(lmState.isManualCookieOpenForProvider('qq'), true, 'isManualCookieOpenForProvider 读当前状态');
eq(lmState.isManualCookieOpenForProvider('qishui'), false, 'qishui 手工面板恒为关闭');
accountStore.patchAccount({ qqManualCookieOpen: false });

// 工作流平台清单：没有 classic 注册表时为空数组，取一次后缓存
eq(typeof window.providerRegistryKeysWith, 'undefined', '测试环境无 classic 注册表函数');
eq(lmState.loginWorkflowProviders().length, 0, '无注册表时工作流平台清单为空数组');
eq(lmState.loginWorkflowProviders(), lmState.S.loginWorkflowProviderKeys, '工作流平台清单缓存到 S');

// 9.3 index.js 装配：重导出与各模块同一引用 + initLoginModal 幂等
eq(lmIndex.loginModalState, lmState.S, '入口导出 loginModalState 即 state.js 的 S');
eq(lmIndex.showLoginModal, lmModal.showLoginModal, '入口重导出 showLoginModal');
eq(lmIndex.closeLoginModal, lmModal.closeLoginModal, '入口重导出 closeLoginModal');
eq(lmIndex.resumeLoginModalAfterGate, lmModal.resumeLoginModalAfterGate, '入口重导出 resumeLoginModalAfterGate');
eq(lmIndex.refreshQr, lmQr.refreshQr, '入口重导出 refreshQr');
eq(lmIndex.scheduleLoginWorkflowEdges, lmGraph.scheduleLoginWorkflowEdges, '入口重导出 scheduleLoginWorkflowEdges');
eq(typeof lmIndex.initLoginModal, 'function', '入口导出 initLoginModal');
eq(typeof lmIndex.ensureLoginModalFocusTrap, 'function', '入口导出 ensureLoginModalFocusTrap');
eq(typeof lmIndex.updateLoginProviderUi, 'function', '入口重导出 updateLoginProviderUi');
eq(typeof lmIndex.openSpotifyWebLogin, 'function', '入口重导出 openSpotifyWebLogin');

// initLoginModal：挂 Spotify 授权地址推送 + 语言切换重绘（幂等，只注册一次）
let oauthUrlHandler = null;
let oauthRegistrations = 0;
window.desktopWindow = {
  onSpotifyOAuthUrl(fn) { oauthRegistrations += 1; oauthUrlHandler = fn; },
};
let langRegistrationsBefore = 0;
const origI18nOnLang = window.MineradioI18n.onLanguageChange;
window.MineradioI18n.onLanguageChange = function (fn) { langRegistrationsBefore += 1; return origI18nOnLang.call(this, fn); };
lmIndex.initLoginModal();
eq(oauthRegistrations, 1, 'initLoginModal 注册 onSpotifyOAuthUrl 一次');
eq(langRegistrationsBefore, 1, 'initLoginModal 注册一次语言切换监听');
eq(typeof oauthUrlHandler, 'function', 'onSpotifyOAuthUrl 收到回调');
oauthUrlHandler('https://example.test/auth');
eq(lmState.S.spotifySetupAuthUrl, 'https://example.test/auth', 'onSpotifyOAuthUrl 回调写入 S.spotifySetupAuthUrl');
lmIndex.initLoginModal();
eq(oauthRegistrations, 1, 'initLoginModal 幂等（不重复注册）');
eq(langRegistrationsBefore, 1, 'initLoginModal 幂等（语言监听不重复）');
window.MineradioI18n.onLanguageChange = origI18nOnLang;
delete window.desktopWindow;

// 9.4 接线文本断言：bridge 挂回 25 个名字、index.html aria-modal、原 classic 文件已删除
const bridgeSource = fs.readFileSync(path.join(PUBLIC, 'js/legacy/bridge.js'), 'utf8');
for (const name of [
  'showLoginModal', 'closeLoginModal', 'resumeLoginModalAfterGate',
  'confirmCookieExportPrompt', 'dismissCookieExportPrompt',
  'selectLoginProviderNode', 'selectLoginMode', 'startSelectedLoginConnection',
  'updateLoginNodeGraphUi', 'updateLoginProviderUi', 'scheduleLoginWorkflowEdges',
  'refreshAppleMusicLoginStatus', 'recheckAppleMusicSetup', 'openAppleMusicLogin',
  'openProviderWebLogin', 'submitQQCookieLogin', 'toggleQQCookiePanel',
  'openSpotifyWebLogin', 'openSpotifyDeveloperDashboard', 'copySpotifyRedirectUri',
  'copySpotifySetupAuthUrl', 'saveSpotifySetupClientId', 'verifySpotifySetupCallback',
  'runSpotifySetupDiagnostics', 'reopenSpotifySetupAuth',
]) {
  assert(bridgeSource.includes(`window.${name} = loginModal.${name};`), `bridge.js 挂回 window.${name}`);
}
assert(bridgeSource.includes("import * as loginModal from '../features/account/login-modal/index.js';"), 'bridge.js import 登录弹窗入口');
assert(bridgeSource.includes('queueBootHook(loginModal.initLoginModal)'), 'bridge.js 把 initLoginModal 排进 boot hook');

const loginModalHtml = fs.readFileSync(path.join(PUBLIC, 'index.html'), 'utf8');
assert(loginModalHtml.includes('<div id="login-modal" class="modal-mask" role="dialog" aria-modal="true" aria-labelledby="login-modal-title">'), '#login-modal 带 role=dialog / aria-modal / aria-labelledby');
assert(loginModalHtml.includes('<div class="modal dual-login-modal" tabindex="-1">'), '登录弹窗面板可编程聚焦（tabindex=-1）');
assert(!fs.existsSync(path.join(PUBLIC, 'js/modules/08-account/03-login-modal-flows.js')), '原 classic 03-login-modal-flows.js 已删除');
const loaderSource = fs.readFileSync(path.join(PUBLIC, 'js/index-loader.js'), 'utf8');
assert(!loaderSource.includes("'js/modules/08-account/03-login-modal-flows.js'"), 'index-loader.js 不再登记 03-login-modal-flows.js');
assert(loaderSource.includes('features/account/login-modal/*'), 'index-loader.js 注释说明登录弹窗已迁 ESM');

// 9.5 焦点陷阱接入 modal.js：open / gate 恢复 / close 三处都接线
assert(lmModal.ensureLoginModalFocusTrap && lmModal.releaseLoginModalFocusTrap, 'modal 导出焦点陷阱收放函数');
assert(fs.readFileSync(path.join(PUBLIC, 'js/features/account/login-modal/modal.js'), 'utf8').includes('activateLoginModalFocusTrap(modal);'), 'showLoginModal 打开时激活焦点陷阱');
assert(fs.readFileSync(path.join(PUBLIC, 'js/features/account/login-modal/modal.js'), 'utf8').includes('releaseLoginModalFocusTrap();'), 'closeLoginModal 关闭时释放焦点陷阱');

// ── 10. 歌词渲染拆分（Phase 3 第 5 项）：features/lyrics/* ──────────────────────
const lyricsIndex = await importPublic('js/features/lyrics/index.js');
const lyricsStateMod = await importPublic('js/features/lyrics/state.js');
const lyricsTrack = await importPublic('js/features/lyrics/stage-track.js');
const lyricsPrewarm = await importPublic('js/features/lyrics/stage-prewarm.js');
const lyricsRowLayers = await importPublic('js/features/lyrics/row-layers.js');
const lyricsSonnet = await importPublic('js/features/lyrics/sonnet.js');

// 10.1 bridge 挂回 35 个函数 + 两个状态访问器 + 调试钩子 + 第 6 个 boot 钩子
const LYRICS_BRIDGE_NAMES = [
  'beginLyricRowLayerGroupBuild', 'clearStageLyrics', 'clearStaleStageLyricWarmup',
  'disposeLyricQualityOwner', 'ensureStageLyricPersistentTrackRows', 'finishLyricRowLayerGroupBuild',
  'getLyricLineProgress', 'invalidateLyricQualityTextures', 'invalidateStageLyricPayloadForNewLyrics',
  'lyricLineTranslationTextAt', 'lyricQualityNowMs', 'makeLyricRowLayerGroup',
  'markStageLyricsPlaybackResume', 'pruneLyricQualityQueue', 'refreshCurrentLyricStyle',
  'releaseLyricRowQuality', 'requestStageLyricRestoreWarmup', 'requestStageLyricWarmup',
  'scheduleStageLyricFullTrackWarmup', 'scheduleStageLyricPrewarm', 'scheduleStageLyricPrewarmForIndex',
  'scheduleStageLyricRestorePrewarm', 'scheduleStageLyricSingleLineBootstrapPrewarm',
  'setLyricTextureMaterialOpacity', 'stageLyricCanPreserveSameRender', 'stageLyricIndexForSeconds',
  'stageLyricMultiLineWarmupLoad', 'stageLyricPersistentTargetRowsReady', 'stageLyricProgressSeekVisualReady',
  'stageLyricRenderSignatureForCurrentState', 'stageLyricRestoreWarmupSeconds', 'stepLyricRowLayerGroupBuild',
  'tickLyricsParticles', 'trimStageLyricPersistentTrackRows', 'updateStageLyrics3D',
];
for (const name of LYRICS_BRIDGE_NAMES) {
  eq(typeof lyricsIndex[name], 'function', `lyrics 入口导出 ${name}`);
  eq(window[name], lyricsIndex[name], `window.${name} 指向 lyrics.${name}`);
  assert(bridgeSource.includes(`window.${name} = lyrics.${name};`), `bridge.js 挂回 window.${name}`);
}
assert(bridgeSource.includes("import * as lyrics from '../features/lyrics/index.js';"), 'bridge.js import 歌词渲染入口');
assert(bridgeSource.includes('queueBootHook(lyrics.initSonnetLyrics)'), 'bridge.js 把 initSonnetLyrics 排进 boot hook');
assert(bridgeSource.includes('Object.defineProperty(window, key, {'), 'bridge.js 用访问器转发 stageLyricPrewarm / stageLyricTrackCache');
eq(lyricsIndex.lyricState, lyricsStateMod.S, 'lyricState 即 state.js 的 S');
eq(window.stageLyricPrewarm, lyricsStateMod.S.stageLyricPrewarm, 'window.stageLyricPrewarm 转发到 S.stageLyricPrewarm');
const savedTrackCache = lyricsStateMod.S.stageLyricTrackCache;
const probeTrackCache = { key: 'probe', entries: null, lineMap: null, start: 0, end: 42 };
window.stageLyricTrackCache = probeTrackCache;
eq(lyricsStateMod.S.stageLyricTrackCache, probeTrackCache, '写 window.stageLyricTrackCache 落到 S');
window.stageLyricTrackCache = savedTrackCache;
eq(lyricsStateMod.S.stageLyricTrackCache, savedTrackCache, '还原 stageLyricTrackCache');

for (const [field, hook] of [
  ['lyricQualityStats', '__mineradioLyricQualityStats'],
  ['lyricUploadBudgetStats', '__mineradioLyricUploadBudgetStats'],
  ['lyricBuildStats', '__mineradioLyricBuildStats'],
  ['lyricResidentStats', '__mineradioLyricResidentStats'],
  ['sonnetLastError', '__sonnetLastError'],
]) {
  const desc = Object.getOwnPropertyDescriptor(window, hook);
  assert(desc && typeof desc.get === 'function', `window.${hook} 是访问器`);
  eq(desc.set, undefined, `window.${hook} 只读（无 setter）`);
  eq(window[hook], lyricsStateMod.S[field], `window.${hook} 读 S.${field}`);
}
eq(window.__mineradioLyricQualityStats, null, '__mineradioLyricQualityStats 初值 null');
eq(window.__sonnetLastError, '', '__sonnetLastError 初值空串');
eq(window.__mineradioSonnetTick, lyricsSonnet.sonnetTick, '__mineradioSonnetTick 指向 sonnetTick');
eq(window.__mineradioSonnetState, lyricsSonnet.sonnetState, '__mineradioSonnetState 指向 sonnetState');
assert(!('__mineradioSonnetPure' in window), '未开 __MINERADIO_TEST__ 时不挂 __mineradioSonnetPure');

// 10.2 state.js：27 个原顶层 var 收拢到 S + 5 个调试字段
for (const key of [
  'lyricReadabilityLightColor', 'lyricReadabilityDarkColor', 'lyricReadabilityMixColor',
  'lyricViewportFitLeft', 'lyricViewportFitRight', 'lyricRenderUploadFrameBudget', 'lyricQualityState',
  'stageLyricPrewarm', 'stageLyricSingleLinePrewarm', 'stageLyricWarmup', 'stageLyricRestoreWarmup',
  'stageLyricFullTrackWarmupTimer', 'stageLyricFullTrackWarmupTargetAt', 'stageLyricFullTrackWarmupIdle',
  'stageLyricPlaybackWarmupLastAt', 'stageLyricPlaybackWarmupLastIndex', 'stageLyricResumeWarmupLastAt',
  'stageLyricResumeWarmupLastIndex', 'stageLyricResumeUpgradeDeferUntil', 'stageLyricLightweightUpgradeLastAt',
  'stageLyricTextLoadCache', 'stageLyricTrackSwitchBootstrapUntil', 'stageLyricResidentBuild',
  'stageLyricResidentDemand', 'stageLyricTrackGeneration', 'lyricKaraokeMeasureCanvas', 'stageLyricTrackCache',
  'lyricQualityStats', 'lyricUploadBudgetStats', 'lyricBuildStats', 'lyricResidentStats', 'sonnetLastError',
]) {
  assert(key in lyricsStateMod.S, `S 含状态键 ${key}`);
}
eq(Object.keys(lyricsStateMod.S).length, 32, 'S 共 32 个键（27 状态 + 5 调试字段）');
eq(lyricsStateMod.S.lyricViewportFitLeft, null, '无 THREE 时 lyricViewportFitLeft 为 null');
eq(lyricsStateMod.S.lyricQualityState.generation, 1, 'lyricQualityState.generation 初值 1');
eq(lyricsStateMod.S.stageLyricSingleLinePrewarm.max, 10, 'stageLyricSingleLinePrewarm.max 初值 10');
eq(lyricsStateMod.S.stageLyricResidentDemand.targetIndex, -1, 'stageLyricResidentDemand.targetIndex 初值 -1');
eq(lyricsStateMod.S.stageLyricPlaybackWarmupLastIndex, -1, 'stageLyricPlaybackWarmupLastIndex 初值 -1');

// 10.3 纯函数：逐行进度、行号查找、同帧复用判定、商籁程序编译
eq(typeof lyricsRowLayers.lyricQualityNowMs(), 'number', 'lyricQualityNowMs 返回数字');
eq(lyricsIndex.getLyricLineProgress(null, null, 1), 0, '空行进度为 0');
const plainLine = { t: 10, duration: 4, text: 'hello world' };
const nextPlain = { t: 14 };
const plainStart = lyricsIndex.getLyricLineProgress(plainLine, nextPlain, 10);
const plainMid = lyricsIndex.getLyricLineProgress(plainLine, nextPlain, 12);
const plainEnd = lyricsIndex.getLyricLineProgress(plainLine, nextPlain, 14);
assert(plainStart >= 0 && plainStart < 0.001, `非卡拉 OK 行起点进度≈0（实际 ${plainStart}）`);
assert(plainMid > plainStart && plainMid < 1, `非卡拉 OK 行中途进度在 (0,1)（实际 ${plainMid}）`);
eq(plainEnd, 1, '非卡拉 OK 行到下一行时间进度为 1');
eq(lyricsIndex.getLyricLineProgress(plainLine, nextPlain, 99), 1, '非卡拉 OK 行超出结束时间仍为 1');

const savedMeasureCanvas = lyricsStateMod.S.lyricKaraokeMeasureCanvas;
const savedFontKeyFn = window.normalizeLyricFontKey;
const savedFontWeightFn = window.lyricFontWeightValue;
const savedMeasureFn = window.lyricMeasureTextAtSize;
const savedClampRangeFn = window.clampRange;
lyricsStateMod.S.lyricKaraokeMeasureCanvas = { getContext() { return {}; } };
window.normalizeLyricFontKey = (font) => String(font || '');
window.lyricFontWeightValue = () => 700;
window.lyricMeasureTextAtSize = (ctx, text) => String(text || '').length * 10;
window.clampRange = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
const karaokeLine = { t: 0, text: 'abcd', charCount: 4, words: [{ t: 0, d: 1, c0: 0, c1: 4 }] };
assert(lyricsTrack.lyricLineHasNativeKaraoke(karaokeLine), 'lyricLineHasNativeKaraoke 识别逐词行');
assert(!lyricsTrack.lyricLineHasNativeKaraoke(plainLine), 'lyricLineHasNativeKaraoke 对无 words 行为 false');
eq(lyricsIndex.getLyricLineProgress(karaokeLine, null, 0), 0, '逐词行 now=0 进度 0');
eq(lyricsIndex.getLyricLineProgress(karaokeLine, null, 0.5), 0.5, '逐词行 now=0.5（d=1）进度 0.5');
eq(lyricsIndex.getLyricLineProgress(karaokeLine, null, 2), 1, '逐词行唱完进度 1');
lyricsStateMod.S.lyricKaraokeMeasureCanvas = savedMeasureCanvas;
if (savedFontKeyFn === undefined) delete window.normalizeLyricFontKey; else window.normalizeLyricFontKey = savedFontKeyFn;
if (savedFontWeightFn === undefined) delete window.lyricFontWeightValue; else window.lyricFontWeightValue = savedFontWeightFn;
if (savedMeasureFn === undefined) delete window.lyricMeasureTextAtSize; else window.lyricMeasureTextAtSize = savedMeasureFn;
if (savedClampRangeFn === undefined) delete window.clampRange; else window.clampRange = savedClampRangeFn;

const savedLyricsLines = window.lyricsLines;
window.lyricsLines = [{ t: 0 }, { t: 5 }, { t: 10 }];
eq(lyricsTrack.findStageLyricIndexAtTime(-1), -1, '早于首行返回 -1');
eq(lyricsTrack.findStageLyricIndexAtTime(0), 0, 't=0 命中第 0 行');
eq(lyricsTrack.findStageLyricIndexAtTime(4.9), 0, 't=4.9（+0.05 偏移不足 5）仍第 0 行');
eq(lyricsTrack.findStageLyricIndexAtTime(5), 1, 't=5 命中第 1 行');
eq(lyricsTrack.findStageLyricIndexAtTime(12), 2, '超出末行返回最后一行');
eq(lyricsIndex.stageLyricIndexForSeconds(5), 1, 'stageLyricIndexForSeconds(5) → 1');
eq(lyricsIndex.stageLyricIndexForSeconds(-100), 0, 'stageLyricIndexForSeconds 早于首行夹到 0');
window.lyricsLines = [];
eq(lyricsIndex.stageLyricIndexForSeconds(5), -1, '空歌词返回 -1');
if (savedLyricsLines === undefined) delete window.lyricsLines; else window.lyricsLines = savedLyricsLines;

const savedStageLyrics = window.stageLyrics;
window.stageLyrics = { renderSignature: 'sig-a', current: null, currentPayload: null, currentDisplayKey: '' };
assert(lyricsIndex.stageLyricCanPreserveSameRender('') === false, '空签名不复用渲染');
assert(lyricsIndex.stageLyricCanPreserveSameRender('sig-a') === false, '签名相同但无当帧对象不复用');
window.stageLyrics.current = { id: 1 };
assert(lyricsIndex.stageLyricCanPreserveSameRender('sig-a') === true, '签名相同且有当帧对象可复用');
assert(lyricsIndex.stageLyricCanPreserveSameRender('sig-b') === false, '签名不同不复用');
if (savedStageLyrics === undefined) delete window.stageLyrics; else window.stageLyrics = savedStageLyrics;

const sp = lyricsIndex.sonnetPure;
eq(sp.SHOT_KINDS.length, 4, '商籁 4 种镜头版式');
eq(sp.TRANSITIONS.length, 3, '商籁 3 种转场');
eq(sp.SAFE.join(','), '0.16,0.84,0.16,0.76', '商籁安全区与 Folia 一致');
eq(sp.hashUnit(0.25), sp.hashUnit(0.25), 'hashUnit 确定性');
assert(sp.hashUnit(0.25) >= 0 && sp.hashUnit(0.25) < 1, 'hashUnit 落在 [0,1)');
assert(sp.hashUnit(0.25) !== sp.hashUnit(0.75), 'hashUnit 不同输入不同输出');
eq(sp.seedFrom('hello'), sp.seedFrom('hello'), 'seedFrom 确定性');
assert(sp.seedFrom('hello') !== sp.seedFrom('hellp'), 'seedFrom 输入敏感');
eq(sp.segmentWords('').length, 0, 'segmentWords 空串返回空数组');
eq(sp.segmentWords('hello world').join('|'), 'hello world', '无分词器时整句作为一段');
const sonnetInput = [{ t: 0, text: 'hello world' }, { t: 5, text: 'second line' }];
const sonnetProgram = sp.compileProgram(sonnetInput, 0.3);
assert(sonnetProgram.shots.length >= 1, 'compileProgram 产出至少一个镜头');
eq(sonnetProgram.shots[0].units.length > 0, true, '镜头含版面单元');
eq(JSON.stringify(sp.compileProgram(sonnetInput, 0.3)), JSON.stringify(sonnetProgram), 'compileProgram 同输入同输出');
const ss = lyricsIndex.sonnetState();
eq(ss.shown, false, 'sonnetState 初始未显示');
eq(ss.shots, 0, 'sonnetState 初始无镜头');
eq(ss.words, 0, 'sonnetState 初始无词节点');
eq(ss.glyphs, 0, 'sonnetState 初始无字形');
assert('shotIndex' in ss && 'kind' in ss && 'focus' in ss && 'tracking' in ss, 'sonnetState 字段齐全');

// 10.4 源码文本断言：原 3 个 classic 文件已删除、loader 不再登记、入口/状态导出齐全
for (const rel of [
  'js/modules/02-visual/12-lyrics-row-layers.js',
  'js/modules/02-visual/14-stage-lyrics-rendering.js',
  'js/modules/02-visual/18-folia-sonnet-lyrics.js',
]) {
  assert(!fs.existsSync(path.join(PUBLIC, rel)), `原 classic ${path.basename(rel)} 已删除`);
  assert(!loaderSource.includes(`'${rel}'`), `index-loader.js 不再登记 ${path.basename(rel)}`);
}
assert(loaderSource.includes('features/lyrics/row-layers.js'), 'index-loader.js 注释说明歌词行层已迁 ESM');
assert(loaderSource.includes('features/lyrics/sonnet.js'), 'index-loader.js 注释说明商籁已迁 ESM');
assert(loaderSource.includes('features/lyrics/stage-{prewarm,track,renderer}.js'), 'index-loader.js 注释说明舞台歌词已拆分');
const lyricsIndexSource = fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/index.js'), 'utf8');
assert(lyricsIndexSource.includes("export { S as lyricState } from './state.js';"), 'index.js 导出 lyricState');
assert(fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/state.js'), 'utf8').includes('export const S = {'), 'state.js 导出 S');
assert(fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/sonnet.js'), 'utf8').includes('export function initSonnetLyrics()'), 'sonnet.js 导出 initSonnetLyrics');
assert(!fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/stage-prewarm.js'), 'utf8').includes('window.__mineradioLyricBuildStats'), 'stage-prewarm.js 不再直接写 window.__mineradioLyricBuildStats');
assert(!fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/sonnet.js'), 'utf8').includes('window.__sonnetLastError ='), 'sonnet.js 不再直接写 window.__sonnetLastError');
const sonnetSource = fs.readFileSync(path.join(PUBLIC, 'js/features/lyrics/sonnet.js'), 'utf8');
assert(!sonnetSource.includes('window.__mineradioSonnetTick ='), 'sonnet.js 不再自己挂 __mineradioSonnetTick');

// ── 11. 平台回退拆分（Phase 3 第 6 项）：features/playback/provider-fallback.js ──
const pf = await importPublic('js/features/playback/provider-fallback.js');

// 11.1 bridge 挂回 28 个函数 + 3 个状态访问器
const PF_BRIDGE_NAMES = [
  'playbackRestrictionNotice', 'qishuiVipClientHintText', 'bindQishuiSignatureAuthorizeButton',
  'retryQQPlaybackWithCompatibleQuality', 'closeSourceFallbackNotice', 'showSourceFallbackNotice',
  'artistNameParts', 'isSameTitleArtist', 'sourceFallbackRecoveryContentKey',
  'sourceFallbackRecoveryFromOptions', 'sourceFallbackRecoveryIdentityActive',
  'sourceFallbackRecoveryCanContinue', 'completeSourceFallbackRecovery',
  'beginSourceFallbackPlaybackInvocation', 'ensureSourceFallbackRecovery',
  'sourceFallbackRecoveryFailureOptions', 'settleExpiredSourceFallbackPlayback',
  'awaitSourceFallbackBudget', 'preferredSourceLookupOrder', 'resolvePreferredSourceSong',
  'searchAlternatePlatformSong', 'settleSourceFallbackTerminal', 'markQueueItemPlaybackFailed',
  'nextUnblockedQueueIndex', 'isQueueItemRecentlyPlaybackFailed', 'skipFailedQueueItem',
  'tryAutoPlaybackFallback', 'handlePlaybackUnavailable',
];
for (const name of PF_BRIDGE_NAMES) {
  eq(typeof pf[name], 'function', `provider-fallback 导出 ${name}`);
  eq(window[name], pf[name], `window.${name} 指向 provider-fallback.${name}`);
  assert(bridgeSource.includes(`window.${name} = providerFallback.${name};`), `bridge.js 挂回 window.${name}（平台回退）`);
}
assert(bridgeSource.includes("import * as providerFallback from '../features/playback/provider-fallback.js';"), 'bridge.js import 平台回退入口');
eq(Object.keys(pf).length, 29, 'provider-fallback 导出 29 项（28 函数 + pfState）');
for (const key of ['firstPlayDone', 'activeSourceFallbackRecovery']) {
  const desc = Object.getOwnPropertyDescriptor(window, key);
  assert(desc && typeof desc.get === 'function' && typeof desc.set === 'function', `window.${key} 是读写访问器`);
  eq(window[key], pf.pfState[key], `window.${key} 读 pfState.${key}`);
}
const savedFirstPlayDone = pf.pfState.firstPlayDone;
window.firstPlayDone = true;
eq(pf.pfState.firstPlayDone, true, '写 window.firstPlayDone 落到 pfState（classic 13 写）');
window.firstPlayDone = savedFirstPlayDone;
const savedRecoveryRef = pf.pfState.activeSourceFallbackRecovery;
const recoveryProbe = { id: 'probe' };
window.activeSourceFallbackRecovery = recoveryProbe;
eq(pf.pfState.activeSourceFallbackRecovery, recoveryProbe, '写 window.activeSourceFallbackRecovery 落到 pfState');
window.activeSourceFallbackRecovery = savedRecoveryRef;
const budgetDesc = Object.getOwnPropertyDescriptor(window, 'sourceFallbackBudgetTimeoutResult');
assert(budgetDesc && typeof budgetDesc.get === 'function', 'window.sourceFallbackBudgetTimeoutResult 是访问器');
eq(budgetDesc.set, undefined, 'sourceFallbackBudgetTimeoutResult 只读（哨兵对象恒等）');
eq(window.sourceFallbackBudgetTimeoutResult, pf.pfState.sourceFallbackBudgetTimeoutResult, '哨兵对象与 pfState 同一引用');
eq(pf.pfState.firstPlayDone, false, 'pfState.firstPlayDone 初值 false');
eq(pf.pfState.activeSourceFallbackRecovery, null, 'pfState.activeSourceFallbackRecovery 初值 null');
assert(pf.pfState.sourceFallbackBudgetTimeoutResult && typeof pf.pfState.sourceFallbackBudgetTimeoutResult === 'object', 'pfState.sourceFallbackBudgetTimeoutResult 为哨兵对象');

// 11.2 纯函数：艺人拆分、同名判定、恢复选项取值与身份判定
eq(JSON.stringify(pf.artistNameParts({ artist: 'A / B ft. C' })), JSON.stringify(['a', 'b', 'c']), 'artistNameParts 按 / 与 ft. 拆艺人');
assert(pf.isSameTitleArtist({ name: 'Hello', artist: 'Adele' }, { name: 'hello', artist: 'Adele' }), 'isSameTitleArtist 忽略大小写匹配');
assert(!pf.isSameTitleArtist({ name: 'Hello', artist: 'Adele' }, { name: 'Hello', artist: 'Someone' }), 'isSameTitleArtist 艺人不同不匹配');
assert(!pf.isSameTitleArtist({ name: 'Hello', artist: 'Adele' }, { name: 'Other', artist: 'Adele' }), 'isSameTitleArtist 曲名不同不匹配');
eq(pf.sourceFallbackRecoveryFromOptions(null), null, 'sourceFallbackRecoveryFromOptions(null) → null');
const recoveryOptProbe = { id: 'r1' };
eq(pf.sourceFallbackRecoveryFromOptions({ sourceFallbackRecovery: recoveryOptProbe }), recoveryOptProbe, '优先取 opts.sourceFallbackRecovery');
eq(pf.sourceFallbackRecoveryFromOptions({ playbackOpts: { sourceFallbackRecovery: recoveryOptProbe } }), recoveryOptProbe, '回退取 opts.playbackOpts.sourceFallbackRecovery');
assert(!pf.sourceFallbackRecoveryIdentityActive(recoveryOptProbe), '身份判定：非当前活动恢复为 false');
assert(!pf.sourceFallbackRecoveryIdentityActive(null), '身份判定：null 为 false');

// 11.3 源码/接线文本断言：原 classic 文件已删、loader 不再登记、store 写入改走 patchPlayback、直连清单懒算
assert(!fs.existsSync(path.join(PUBLIC, 'js/modules/05-playback/11-provider-fallback.js')), '原 classic 11-provider-fallback.js 已删除');
assert(!loaderSource.includes("'js/modules/05-playback/11-provider-fallback.js'"), 'index-loader.js 不再登记 11-provider-fallback.js');
assert(loaderSource.includes('features/playback/provider-fallback.js'), 'index-loader.js 注释说明平台回退已迁 ESM');
const pfSource = fs.readFileSync(path.join(PUBLIC, 'js/features/playback/provider-fallback.js'), 'utf8');
assert(pfSource.includes('export const pfState = {'), 'provider-fallback 导出 pfState');
assert(pfSource.includes("import { getPlaybackState, patchPlayback } from '../../store/playback.js';"), '播放域 store 键写入走 patchPlayback');
assert(!/\bplaying\s*=\s*false/.test(pfSource), '不再直接写全局 playing');
assert(!/\bplayToggleBusy\s*=/.test(pfSource), '不再直接写全局 playToggleBusy');
assert(!/audioFadeSerial\+\+/.test(pfSource), '不再直接自增全局 audioFadeSerial');
assert(pfSource.includes('function sourceFallbackDirectProviders()'), '直连换源清单改为懒算');
assert(!pfSource.includes('win.win.'), '无重复 win 前缀');
const guardsSource = fs.readFileSync(path.join(ROOT, 'scripts/test-js-guards.mjs'), 'utf8');
assert(guardsSource.includes('features/playback/provider-fallback.js'), 'test-js-guards 改为直接 import ESM 模块');
assert(!guardsSource.includes('vm.runInContext'), 'test-js-guards 不再做正则切片 + vm');

console.log(`esm-modules: ${passed} assertions passed`);
