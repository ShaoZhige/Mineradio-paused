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
var audio = null, audioCtx = null, source = null, audioSourceMedia = null, analyser = null, beatAnalyser = null, gainNode = null, analysisSinkNode = null, audioReady = false;
var uiSfxCtx = null, lastShelfSelectSfxAt = 0;
var FFT_SIZE = 2048;
var frequencyData = new Uint8Array(FFT_SIZE / 2);
var timeDomainData = new Uint8Array(FFT_SIZE);
var BEAT_FFT_SIZE = 2048;
var beatFrequencyData = new Uint8Array(BEAT_FFT_SIZE / 2);
var beatTimeDomainData = new Uint8Array(BEAT_FFT_SIZE);
var bass = 0, mid = 0, treble = 0, audioEnergy = 0, beatPulse = 0, prevEnergy = 0;
var lyricSunEnergy = 0, lyricSunTarget = 0, lyricSunHold = 0, lyricSunAvg = 0, lyricSunPeak = 0.55;
var smoothBass = 0, smoothMid = 0, smoothTreb = 0, smoothEnergy = 0;
var bassPeak = 0.12, midPeak = 0.10, treblePeak = 0.08, energyPeak = 0.10;
var beatOnsetFlag = false;        // beat 上升沿瞬时标志,每帧消费一次
var lastStrongDrop = 0;           // 用于 burst 预设的强 drop 时刻

var lyricsLines = [], lyricsTranslationLines = [], lyricsVisible = false, lyricsHasNativeKaraoke = false, lyricsTimingSource = 'none', lyricsTranslationSource = 'none';
var playlist = [], playQueue = [], currentIdx = -1, playing = false, playToggleBusy = false;
// Apple Music 由 WebView2 companion 播放，音频不在本页；这里保存一份可读的镜像状态，
// 让进度条、播放键、MediaSession 和歌词都能像本地 audio 一样读时间和播放状态。
// Apple Music plays in the WebView2 companion, outside this page; this mirror lets the progress
// bar, play button, MediaSession and lyrics read time/state like a local audio element.
var externalPlaybackState = null;
var searchMode = 'song', podcastResults = [], podcastPrograms = [], podcastCurrentRadio = null;
// 这三处的兜底是**刻意写的**：本模块在解析期求值，而词典是异步 fetch 的，那时缺键会返回键名本身。
// 没有兜底的话，初值会被固化成 vip_none / provider_kugou / provider_qishui 这种裸键名。
// 兜底必须与词典同键的值逐字一致（tests/i18n-accessor-contract.test.js 会校验）。
// The explicit fallbacks below are deliberate: this module is evaluated during parse while the
// dictionary is still being fetched, and a missing key returns the key itself. The fallback must
// match the dictionary verbatim for the same key — i18n-accessor-contract.test.js enforces that.
var loginStatus = { loggedIn: false, vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, vipLabel: coreStoresText('vip_none', '无VIP') };
var qqLoginStatus = { provider: 'qq', loggedIn: false, preview: false, nickname: coreStoresText('login_qq', 'QQ 音乐'), userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false };
var kugouLoginStatus = { provider: 'kugou', loggedIn: false, preview: false, nickname: coreStoresText('provider_kugou', '酷狗音乐'), userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false };
var qishuiLoginStatus = { provider: 'qishui', loggedIn: false, configured: false, preview: false, nickname: coreStoresText('provider_qishui', '汽水音乐'), userId: '', avatar: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false, playbackMode: 'recommend-match' };
var qqLoginAutoRefreshTimer = null;
var qqLoginStatusLastForcedAt = 0;
var kugouLoginAutoRefreshTimer = null;
var qishuiLoginAutoRefreshTimer = null;
var spotifyLoginStatus = { provider: 'spotify', loggedIn: false, configured: false, oauthConfigured: false, oauthMissing: [], preview: false, nickname: 'Spotify', userId: '', avatar: '', product: '', vipType: 0, vipLevel: 'none', isVip: false, isSvip: false, playbackKeyReady: false, playbackMode: 'recommend-match' };
var spotifyLoginAutoRefreshTimer = null;
var qqLoginWasLoggedIn = false;
var kugouLoginWasLoggedIn = false;
var qishuiLoginWasLoggedIn = false;
var spotifyLoginWasLoggedIn = false;
var loginProvider = 'netease';
var activeAccountProvider = 'netease';
var dualAccountMode = false;
var qqCookieBusy = false;
var kugouCookieBusy = false;
var qishuiTokenBusy = false;
var qishuiOAuthBusy = false;
var spotifyConfigBusy = false;
var spotifyOAuthBusy = false;
var neteaseWebLoginBusy = false;
var qqWebLoginBusy = false;
var kugouWebLoginBusy = false;
var neteaseManualCookieOpen = false;
var qqManualCookieOpen = false;
var kugouManualCookieOpen = false;
var qishuiManualCookieOpen = false;
var loginStatusChecked = false, loginStatusCheckFailed = false;
var qrPollTimer = null, qrKey = null;
var qishuiQrPollBusy = false, qishuiQrPollGeneration = 0;
var volumeTween = null, trackSwitchToken = 0;
var audioFadeTimer = null, audioElementFadeFrame = 0, audioFadeSerial = 0;
var playbackResumeRecovery = { serial: 0, pending: false, lastAttemptAt: 0, lastReason: '', pausedAt: 0, pausedSongKey: '', pausedSrc: '', pausedPosition: 0, timerIds: [] };
var albumGaplessState = { enabled: false, defaultEnabled: true, albumKey: '', disabledAlbumKey: '', context: null, preload: null, serial: 0, monitorTimer: 0, handoff: false };
var PLAYBACK_RESUME_STALL_DELAYS = [1600, 3600];
var PLAYBACK_RESUME_LONG_PAUSE_MS = 8 * 60 * 1000;
var PLAYBACK_RESUME_LONG_PAUSE_PROVIDER_MS = { qishui: 3 * 60 * 1000, qq: 8 * 60 * 1000, kugou: 8 * 60 * 1000, netease: 12 * 60 * 1000 };
// AUDIO_FADE_STORE_KEY / MIN / MAX 已下沉到 00a-shared-utils.js：
// readAudioFadePreference() 要在本文件之前执行，常量必须比它更早存在。
var audioFadePreference = readAudioFadePreference();
var AUDIO_FADE_IN_MS = audioFadePreference.fadeInMs;
var AUDIO_FADE_OUT_MS = audioFadePreference.fadeOutMs;
var AUDIO_SILENCE_GAIN = 0.0001;
var audioFadeEnvelope = 1;
var userPlaylists = [], builtInPlaylists = [], neteasePlaylists = [], qqPlaylists = [], kugouPlaylists = [], qishuiPlaylists = [], spotifyPlaylists = [], appleMusicPlaylists = [], myPodcastCollections = [], myPodcastItems = {}, playlistCoverCache = {};
var builtInPlaylistLoadPromise = null;
var queueHydrationState = {
  token: 0,
  active: false,
  loading: false,
  provider: '',
  playlistId: '',
  sourceId: '',
  title: '',
  total: 0,
  nextOffset: 0,
  hasMore: false,
  loaded: 0,
  error: '',
  promise: null,
  timer: 0,
  queueRef: null,
  warmPagesRemaining: 0,
  pausedForBuffer: false
};
var CUSTOM_COVER_STORE_KEY = 'mineradio-custom-covers';
var CUSTOM_LYRIC_STORE_KEY = 'mineradio-custom-lyrics-v1';
var CUSTOM_LYRIC_PREF_STORE_KEY = 'mineradio-custom-lyric-prefs-v1';
var CUSTOM_LYRIC_FONT_STORE_KEY = 'mineradio-custom-lyric-fonts-v1';
var CUSTOM_LYRIC_FONT_MAX_COUNT = 6;
var CUSTOM_LYRIC_FONT_MAX_BYTES = 3.6 * 1024 * 1024;
var LYRIC_LAYOUT_STORE_KEY = 'mineradio-lyric-layout-v1';
var CURRENT_FX_AUTOSAVE_STORE_KEY = 'mineradio-current-fx-autosave-v1';
var CURRENT_FX_AUTOSAVE_SCHEMA = 'current-fx-autosave-v2';
var VISUAL_PRESET_SCHEMA = 'skull-preset-v2';
// 预设编号上限：0~8 为内置画面，9~12 为 premium 视觉，13=无尽公路。
// 改这个值前先确认 presetMeta 与 presetIcons 同步，否则存档里的 preset 会被夹到错的档位。
var MAX_VISUAL_PRESET_INDEX = 13;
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
var diyPlayerMode = readDiyModePreference();
// 从本地存档读出的用户状态（customCoverMap / customLyricMap / customLyricPrefs /
// customLyricFonts / localBeatMapCache / localBeatMapPrefs / listenStatsState / hotkeySettings）
// 在 00b-local-readers.js 里初始化：那些 reader 曾经散在 05-playback / 02-visual / 03-beat /
// 07-fx，在本文件里直接调用只能靠整包拼接的跨文件函数提升，拆成分文件就会 ReferenceError。
// User state read from local storage is initialised in 00b-local-readers.js: those readers used to
// live in later folders and only worked through cross-file hoisting inside the concatenated bundle.
// playbackQualityPrefs / playbackQuality / audioOutputDeviceId 在 00b-local-readers.js 初始化
// （它们的读取器原本在 05-playback/00，靠跨文件提升才能在这里调用）。
var audioOutputDevices = [];
var audioInputDevices = [];
// 设备枚举与热插拔监听都推迟到输出设备界面首次可见（启动时枚举会拉起 Video Capture Service）。
// Device enumeration and the hot-plug listener both wait for the output-device UI's first
// reveal; enumerating at boot spawns the Video Capture Service.
var audioOutputDevicesLoaded = false;
var audioOutputDeviceChangeBound = false;
// audioOutputMirrorDeviceIds / audioInputBridgeState 同样在 00b-local-readers.js 初始化。
var audioOutputMirrorElements = {};
var audioOutputMirrorRuntime = {};
var audioOutputMirrorSyncTimer = 0;
var playbackQualityRuntimeCaps = {};
var coverCropState = null, coverCropBound = false;
var currentLocalSong = null;
var persistentLocalLibraryTracks = [];
var lyricSourceMode = 'original';
var originalLyricsState = { lines: [], hasNativeKaraoke: false, timingSource: 'none', translationLines: [], translationSource: 'none' };
// batch 非空表示「队列内批量分析」正在跑；它和单曲分析共用 active/token 两个通道，
// 所以取消、切歌、Esc 这些现成守卫对整批同样有效。
// A non-null batch means the queue-wide run is in flight. It shares `active`/`token` with the
// single-track flow, so cancel, track switch and Esc already apply to the whole batch.
var localBeatAnalysis = { song: null, audioUrl: '', mode: 'mr', active: false, token: 0, batch: null };
var likedSongMap = {}, likeBusyMap = {}, likeStatusToken = 0;
var collectTargetSong = null, collectBusy = false;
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
