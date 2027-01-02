// 文案统一走 i18n：缺键返回键名（不返回空串），params 同时喂给词典与兜底模板。
// Copy goes through i18n; a missing key returns the key itself rather than an empty string.
function coreStoresText(key, fallback, params) {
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
'use strict';

// ============================================================
//  Global State
// ============================================================
// 音频图 / 分析标量已收口到 ESM store（public/js/store/audio.js），播放/队列状态收口到
// public/js/store/playback.js；classic 侧仍按裸名读写这些名字，由 js/legacy/bridge-state.js
// 在 classic 注入前挂成 window 访问器。迁移前它们就是这里的顶层 var。
// Audio graph / analysis scalars now live in store/audio.js and playback/queue state in
// store/playback.js; classic modules still read/write the bare globals through bridge-state.js.
var FFT_SIZE = 2048;
var frequencyData = new Uint8Array(FFT_SIZE / 2);
var timeDomainData = new Uint8Array(FFT_SIZE);
var BEAT_FFT_SIZE = 2048;
var beatFrequencyData = new Uint8Array(BEAT_FFT_SIZE / 2);
var beatTimeDomainData = new Uint8Array(BEAT_FFT_SIZE);

var lyricsLines = [], lyricsTranslationLines = [], lyricsVisible = false, lyricsHasNativeKaraoke = false, lyricsTimingSource = 'none', lyricsTranslationSource = 'none';
var searchMode = 'song', podcastResults = [], podcastPrograms = [], podcastCurrentRadio = null;
// 各平台登录态（loginStatus / qqLoginStatus / kugouLoginStatus / qishuiLoginStatus /
// spotifyLoginStatus 及其自动刷新定时器、登录态变化标记、当前账号来源、忙碌标志、扫码轮询）
// 已收口到 public/js/store/account.js；classic 侧仍按裸名读写，由 js/legacy/bridge-state.js
// 挂成 window 访问器。迁移前它们就是这里的顶层 var，初始值与兜底文案逐项保持一致。
// Per-provider login state now lives in store/account.js and is exposed through bridge-state.js.
var PLAYBACK_RESUME_STALL_DELAYS = [1600, 3600];
var PLAYBACK_RESUME_LONG_PAUSE_MS = 8 * 60 * 1000;
var PLAYBACK_RESUME_LONG_PAUSE_PROVIDER_MS = { qishui: 3 * 60 * 1000, qq: 8 * 60 * 1000, kugou: 8 * 60 * 1000, netease: 12 * 60 * 1000 };
// AUDIO_FADE_STORE_KEY / MIN / MAX 已下沉到 00a-shared-utils.js：
// readAudioFadePreference() 要在本文件之前执行，常量必须比它更早存在。
var audioFadePreference = readAudioFadePreference();
var AUDIO_FADE_IN_MS = audioFadePreference.fadeInMs;
var AUDIO_FADE_OUT_MS = audioFadePreference.fadeOutMs;
var AUDIO_SILENCE_GAIN = 0.0001;
var CUSTOM_COVER_STORE_KEY = 'mineradio-custom-covers';
var CUSTOM_LYRIC_STORE_KEY = 'mineradio-custom-lyrics-v1';
var CUSTOM_LYRIC_PREF_STORE_KEY = 'mineradio-custom-lyric-prefs-v1';
var CUSTOM_LYRIC_FONT_STORE_KEY = 'mineradio-custom-lyric-fonts-v1';
var CUSTOM_LYRIC_FONT_MAX_COUNT = 6;
var CUSTOM_LYRIC_FONT_MAX_BYTES = 3.6 * 1024 * 1024;
var LYRIC_LAYOUT_STORE_KEY = 'mineradio-lyric-layout-v1';
var CURRENT_FX_AUTOSAVE_STORE_KEY = 'mineradio-current-fx-autosave-v1';
var CURRENT_FX_AUTOSAVE_SCHEMA = 'current-fx-autosave-v2';
// VISUAL_PRESET_SCHEMA / MAX_VISUAL_PRESET_INDEX 已收口到 public/js/store/fx.js（由
// js/legacy/bridge.js 挂回同名全局）；预设编号上限注释见那里：0~8 内置、9~12 premium、13 无尽公路。
var SONIC_PRESET_INDEX = 7;
var SONIC_WORKSHOP_PRESET_INDEX = 8;
// 自绘场景预设的编号必须与各自模块里的 INDEX 一致，故意在这里留第二份：
// 两份同时写错才会一起漂，只写错一份时守卫能抓出来。
var HIGHWAY_PRESET_INDEX = 13;
var PLAYBACK_QUALITY_STORE_KEY = 'mineradio-playback-quality-v1';
var AUDIO_OUTPUT_DEVICE_STORE_KEY = 'mineradio-audio-output-device-v1';
var AUDIO_OUTPUT_MIRROR_STORE_KEY = 'mineradio-audio-output-mirror-v1';
var AUDIO_INPUT_BRIDGE_STORE_KEY = 'mineradio-audio-input-bridge-v1';
var PROVIDER_VIP_AUDIT_STORE_KEY = 'mineradio-provider-vip-audit-v1';
var QQ_PLAYBACK_VIP_EVIDENCE_STORE_KEY = 'mineradio-qq-playback-vip-evidence-v1';
var LOGIN_COOKIE_EXPORT_STORE_KEY = 'mineradio-login-cookie-export-v1';
var PLAYBACK_QUALITY_DEFAULTS = { netease: 'hires', qq: 'lossless', kugou: 'lossless', qishui: 'standard', spotify: 'standard', applemusic: 'standard' };
function playbackQualityOptionTable() {
  return {
  netease: [
    { key: 'jymaster', title: coreStoresText('quality_jymaster', '超清母带'), sub: coreStoresText('quality_sub_svip'), svip: true },
    { key: 'hires', title: coreStoresText('quality_hires', '高清臻音'), sub: coreStoresText('quality_sub_default_detail') },
    { key: 'lossless', title: coreStoresText('quality_lossless_sq'), sub: coreStoresText('quality_sub_flac_first') },
    { key: 'exhigh', title: coreStoresText('quality_exhigh_hq'), sub: '320kbps' },
    { key: 'standard', title: coreStoresText('quality_standard', '标准'), sub: '128kbps' }
  ],
  qq: [
    { key: 'hires', title: 'Hi-Res FLAC', sub: coreStoresText('quality_qq_hires_sub') },
    { key: 'lossless', title: coreStoresText('quality_lossless_flac', '无损 FLAC'), sub: coreStoresText('quality_qq_sq_sub') },
    { key: 'exhigh', title: '320k MP3', sub: coreStoresText('quality_qq_high') },
    { key: 'standard', title: '128k MP3', sub: coreStoresText('quality_sub_compat_first') }
  ],
  kugou: [
    { key: 'hires', title: coreStoresText('quality_kugou_hires'), sub: coreStoresText('quality_kugou_hires_sub') },
    { key: 'lossless', title: coreStoresText('quality_lossless_flac', '无损 FLAC'), sub: coreStoresText('quality_kugou_sq_sub') },
    { key: 'exhigh', title: '320k MP3', sub: coreStoresText('quality_kugou_high') },
    { key: 'standard', title: '128k MP3', sub: coreStoresText('quality_sub_compat_first') }
  ],
  // Apple Music 的音质由 Apple 账号与设备决定，客户端没有可选档位：只给一条说明，
  // 免得界面上出现网易云那 5 档（用户选了什么都不会生效）。
  // Apple Music decides its own quality; the picker only explains that.
  applemusic: [
    { key: 'standard', title: coreStoresText('quality_apple_music_auto', '由 Apple Music 决定'), sub: 'Apple Digital Master' }
  ],
  qishui: [
    { key: 'standard', title: coreStoresText('quality_qishui_match'), sub: coreStoresText('quality_qishui_sub') }
  ],
  spotify: [
    { key: 'standard', title: coreStoresText('quality_spotify_match'), sub: coreStoresText('quality_spotify_sub') }
  ]
  }
}
var UPLOAD_TIP_STORE_KEY = 'mineradio-upload-tip-seen';
var DIY_MODE_STORE_KEY = 'mineradio-diy-player-mode-v1';
var PLAYLIST_PANEL_PIN_STORE_KEY = 'mineradio-playlist-panel-pinned-v1';
var PLAYLIST_PANEL_TAB_STORE_KEY = 'mineradio-playlist-panel-tab-v1';
var USER_CAPSULE_AUTO_HIDE_STORE_KEY = 'mineradio-user-capsule-auto-hide-v1';
var FX_FAB_AUTO_HIDE_STORE_KEY = 'mineradio-fx-fab-auto-hide-v1';
var CONTROLS_AUTO_HIDE_STORE_KEY = 'mineradio-controls-auto-hide-v1';
var FREE_CAMERA_STORE_KEY = 'mineradio-free-camera-v1';
var HOTKEY_SETTINGS_STORE_KEY = 'mineradio-hotkey-settings-v1';
var VISUAL_GUIDE_SEEN_STORE_KEY = 'mineradio-visual-guide-seen-v2';
// 关闭行为默认改为「托盘常驻」。v1 这个键被早期构建在首次启动时把默认值 'exit' 自动写回了
// localStorage（见 02-preferences-ui-modes.js 的 initializeDesktopCloseBehavior），导致升级后
// 原本隐含的托盘行为被锁死成退出。直接升到 v2 丢弃那个被错误持久化的 v1 值，让新默认值生效。
// Close behavior now defaults to tray. The v1 key was auto-persisted with 'exit' by an earlier
// build on first launch, locking the previously-implied tray behavior into a quit. Bumping to v2
// discards that wrongly-persisted value so the new default takes effect.
var CLOSE_BEHAVIOR_STORE_KEY = 'mineradio-close-behavior-v2';
var LAST_PLAYBACK_STORE_KEY = 'mineradio-last-playback-v1';
var STARTUP_AUTOPLAY_STORE_KEY = 'mineradio-startup-autoplay-v1';
var STARTUP_FAST_SKIP_STORE_KEY = 'mineradio-startup-fast-skip-v1';
var STARTUP_RESUME_MODE_STORE_KEY = 'mineradio-startup-resume-mode-v1';
// 当前队列的曲目顺序（queueItemKey 数组）。只记「当前队列」一份，不按歌单/来源分别持久化；
// 歌单打开时仍按歌单原顺序，只有重启恢复上次播放快照时才把这份顺序套回同一个队列。
// The current queue's track-key order, one list only (not per playlist/provider).
var QUEUE_ORDER_STORE_KEY = 'mineradio-queue-order-v1';
var LOCAL_BEATMAP_STORE_KEY = 'mineradio-local-beatmaps-v1';
var LOCAL_BEAT_PREF_STORE_KEY = 'mineradio-local-beatmap-prefs-v1';
var LOCAL_BEAT_COMBOS = ['', 'downbeat', 'push', 'drop', 'rebound', 'accent'];
function hotkeyActionsList() {
  return [
  { key: 'togglePlay', label: coreStoresText('hotkey_play_pause'), category: coreStoresText('hotkey_cat_playback'), local: 'Space', global: 'Ctrl+Alt+Space' },
  { key: 'prevTrack', label: coreStoresText('hotkey_prev_track'), category: coreStoresText('hotkey_cat_playback'), local: 'ArrowLeft', global: 'Ctrl+Alt+ArrowLeft' },
  { key: 'nextTrack', label: coreStoresText('hotkey_next_track'), category: coreStoresText('hotkey_cat_playback'), local: 'ArrowRight', global: 'Ctrl+Alt+ArrowRight' },
  { key: 'volumeUp', label: coreStoresText('hotkey_volume_up'), category: coreStoresText('fx_volume'), local: 'ArrowUp', global: 'Ctrl+Alt+ArrowUp' },
  { key: 'volumeDown', label: coreStoresText('hotkey_volume_down'), category: coreStoresText('fx_volume'), local: 'ArrowDown', global: 'Ctrl+Alt+ArrowDown' },
  { key: 'toggleFullscreen', label: coreStoresText('btn_fullscreen', '全屏'), category: coreStoresText('hotkey_cat_window'), local: 'KeyF', global: 'Ctrl+Alt+KeyF' },
  { key: 'toggleDesktopInteraction', label: coreStoresText('hotkey_toggle_full_desktop'), category: coreStoresText('hotkey_cat_window'), local: '', global: 'Ctrl+Shift+KeyM' },
  { key: 'toggleDesktopLyrics', label: coreStoresText('toggle_desktop_lyrics', '桌面歌词'), category: coreStoresText('hotkey_cat_lyrics'), local: 'Alt+KeyL', global: 'Ctrl+Alt+KeyL' }
  ]
}
var hotkeyCaptureState = null;
var hotkeyGlobalStatus = {};
// diyPlayerMode 已收口到 store/preferences.js（期 3c）：真值由 js/modules/00-state/02-preferences-hydrate.js
// 在 00d-user-prefs-mirror.js 回填镜像之后水合，classic 侧经 bridge-state.js 的 window 访问器按裸名读写。
// diyPlayerMode moved into store/preferences.js and is hydrated right after this file by
// 02-preferences-hydrate.js (after the disk-mirror backfill in 00d-user-prefs-mirror.js).
// 从本地存档读出的用户状态（customCoverMap / customLyricMap / customLyricPrefs /
// customLyricFonts / localBeatMapCache / localBeatMapPrefs / listenStatsState / hotkeySettings）
// 在 00b-local-readers.js 里初始化：那些 reader 曾经散在 05-playback / 02-visual / 03-beat /
// 07-fx，在本文件里直接调用只能靠整包拼接的跨文件函数提升，拆成分文件就会 ReferenceError。
// User state read from local storage is initialised in 00b-local-readers.js: those readers used to
// live in later folders and only worked through cross-file hoisting inside the concatenated bundle.
// playbackQualityPrefs / playbackQuality / audioOutputDeviceId 在 00b-local-readers.js 初始化
// （它们的读取器原本在 05-playback/00，靠跨文件提升才能在这里调用）。
// audioOutputDevices / audioInputDevices / audioOutputDevicesLoaded / audioOutputDeviceChangeBound /
// audioOutputMirrorElements / audioOutputMirrorRuntime / audioOutputMirrorSyncTimer /
// playbackQualityRuntimeCaps 已收口到 store/audio.js（bridge-state.js 暴露访问器）；
// 设备枚举与热插拔监听仍推迟到输出设备界面首次可见（启动时枚举会拉起 Video Capture Service）。
// audioOutputMirrorDeviceIds / audioInputBridgeState 同样在 00b-local-readers.js 初始化。
var coverCropState = null, coverCropBound = false;
var lyricSourceMode = 'original';
var originalLyricsState = { lines: [], hasNativeKaraoke: false, timingSource: 'none', translationLines: [], translationSource: 'none' };
// currentLocalSong / persistentLocalLibraryTracks / localBeatAnalysis / likedSongMap /
// likeBusyMap / likeStatusToken / collectTargetSong / collectBusy 已收口到 store/playback.js。
var uploadTipTimer = null, uploadTipAttempts = 0;
var visualGuideActive = false, visualGuideStep = 0, visualGuideResizeBound = false;
var visualGuideState = { bottomWasVisible: false, searchWasPeek: false, manual: false };
var emptyHomeActive = false;
var homeForcedOpen = false;
var homeSuppressed = false;
var homeDiscoverState = { loading: false, loaded: false, loggedIn: false, mode: 'starter', songs: [], playlists: [], podcasts: [], error: '', updatedAt: 0 };
var homeDiscoverToken = 0;
var homeVisualPresetActive = false;
var homeVisualPrevPreset = 0;
var HOME_LISTEN_STATS_KEY = 'mineradio-listen-stats-v1';
var activeRadioContext = null;
// listenStatsState 在 00b-local-readers.js 初始化（loadListenStatsState 是同一条搬迁链）。
var listenSession = null;
var appPerfMarks = [];
