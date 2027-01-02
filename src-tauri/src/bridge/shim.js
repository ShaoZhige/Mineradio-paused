// window.desktopWindow 基础桥：130 个桥项（116 个顶层键），未接的方法统一返回
// NOT_IMPLEMENTED，并在 __mineradioBridge.calls 里记账；具体实现由 bridge/commands*.js 覆写。
// P3 逐个替换成 tauri invoke 时，这张记账表就是"还有哪些没搬"的清单。
(function () {
  'use strict';
  // 会话 token 必须在提前 return **之前**写：窗口重载后 `window.desktopWindow` 已存在，
  // shim 主体会跳过，但本地服务每次重启都换了新 token，`__MINERADIO_SESSION__` 要跟着换。
  // 前端 `apiJson` 读这个全局，给写路径请求带 `x-mineradio-session` 头（方案 04 §3.4）。
  window.__MINERADIO_SESSION__ = "__MINERADIO_SESSION_TOKEN__";
  if (window.desktopWindow) return;

  var PORT = __MINERADIO_PORT__;
  var SYSTEM_RELEASE = "__MINERADIO_SYSTEM_RELEASE__";
  var calls = [];
  var pending = {};

  function record(api) {
    var hit = pending[api];
    if (hit) return;
    pending[api] = true;
    calls.push(api);
  }

  function promiseOnce(api) {
    record(api);
    return Promise.resolve({ ok: false, reason: 'NOT_IMPLEMENTED', api: api });
  }

  function sendOnce(api, args) {
    record(api);
    // 单向发送没有返回值；参数丢掉是故意的，P3 接上真实通道时才开始用。
    return undefined;
  }

  function syncOnce(api) {
    record(api);
    return { ok: false, reason: 'NOT_IMPLEMENTED', api: api };
  }

  function subscribe(api, callback) {
    record(api);
    if (typeof callback !== 'function') return function () {};
    // 没有真事件，但要让订阅方拿到一个可调用的退订函数，否则 try/finally 里会炸。
    return function () {};
  }

  var desktopWindow = {
  activateCustomSource: function () { return promiseOnce("activateCustomSource"); },
  activateWallpaperEngineDwmSurface: function () { return promiseOnce("activateWallpaperEngineDwmSurface"); },
  addBuiltInPlaylistTrack: function () { return promiseOnce("addBuiltInPlaylistTrack"); },
  addBuiltInPlaylistTracks: function () { return promiseOnce("addBuiltInPlaylistTracks"); },
  appleMusicRequest: function () { return promiseOnce("appleMusicRequest"); },
  chooseCacheDirectory: function () { return promiseOnce("chooseCacheDirectory"); },
  chooseWallpaperEngineDirectory: function () { return promiseOnce("chooseWallpaperEngineDirectory"); },
  chooseWallpaperEngineProjectFile: function () { return promiseOnce("chooseWallpaperEngineProjectFile"); },
  clearKugouMusicLogin: function () { return promiseOnce("clearKugouMusicLogin"); },
  clearNeteaseMusicLogin: function () { return promiseOnce("clearNeteaseMusicLogin"); },
  clearQQMusicLogin: function () { return promiseOnce("clearQQMusicLogin"); },
  clearQishuiMusicLogin: function () { return promiseOnce("clearQishuiMusicLogin"); },
  clearSpotifyMusicLogin: function () { return promiseOnce("clearSpotifyMusicLogin"); },
  close: function () { return promiseOnce("close"); },
  configureGlobalHotkeys: function () { return promiseOnce("configureGlobalHotkeys"); },
  configureMemoryReduct: function () { return promiseOnce("configureMemoryReduct"); },
  copyText: function () { return promiseOnce("copyText"); },
  createBuiltInPlaylist: function () { return promiseOnce("createBuiltInPlaylist"); },
  deactivateCustomSource: function () { return promiseOnce("deactivateCustomSource"); },
  deleteBuiltInPlaylist: function () { return promiseOnce("deleteBuiltInPlaylist"); },
  disableWindowsGameMode: function () { return promiseOnce("disableWindowsGameMode"); },
  enableWindowsGameMode: function () { return promiseOnce("enableWindowsGameMode"); },
  exitFullscreenWindowed: function () { return promiseOnce("exitFullscreenWindowed"); },
  exportJsonFile: function () { return promiseOnce("exportJsonFile"); },
  exportLoginCookie: function () { return promiseOnce("exportLoginCookie"); },
  exportPlaylistFile: function () { return promiseOnce("exportPlaylistFile"); },
  getAppMemoryMetrics: function () { return promiseOnce("getAppMemoryMetrics"); },
  getCacheSettings: function () { return promiseOnce("getCacheSettings"); },
  getCloseBehavior: function () { return promiseOnce("getCloseBehavior"); },
  getGpuDiagnostics: function () { return promiseOnce("getGpuDiagnostics"); },
  getInstallerLanguage: function () { return promiseOnce("getInstallerLanguage"); },
  getLoginEasterEggStatus: function () { return promiseOnce("getLoginEasterEggStatus"); },
  getMemorySnapshot: function () { return promiseOnce("getMemorySnapshot"); },
  getState: function () { return promiseOnce("getState"); },
  getWallpaperEngineProjectDetails: function () { return promiseOnce("getWallpaperEngineProjectDetails"); },
  getWallpaperEngineRuntimeStatus: function () { return promiseOnce("getWallpaperEngineRuntimeStatus"); },
  getWallpaperModeStatus: function () { return promiseOnce("getWallpaperModeStatus"); },
  getWindowsGameModeStatus: function () { return promiseOnce("getWindowsGameModeStatus"); },
  halo: {
    audioFrame: function () { return sendOnce("halo.audioFrame", arguments); },
    clockStyle: function () { return sendOnce("halo.clockStyle", arguments); },
    connect: function () { return promiseOnce("halo.connect"); },
    coverColor: function () { return sendOnce("halo.coverColor", arguments); },
    getConfig: function () { return promiseOnce("halo.getConfig"); },
    listDevices: function () { return promiseOnce("halo.listDevices"); },
    lyric: function () { return sendOnce("halo.lyric", arguments); },
    manualHold: function () { return sendOnce("halo.manualHold", arguments); },
    playState: function () { return sendOnce("halo.playState", arguments); },
    scene: function () { return sendOnce("halo.scene", arguments); },
    setConfig: function () { return promiseOnce("halo.setConfig"); },
    setEnabled: function () { return promiseOnce("halo.setEnabled"); },
    song: function () { return sendOnce("halo.song", arguments); },
    spectrum: function () { return sendOnce("halo.spectrum", arguments); },
    volume: function () { return sendOnce("halo.volume", arguments); },
  },
  hideWallpaperEngineDwmSurface: function () { return sendOnce("hideWallpaperEngineDwmSurface", arguments); },
  importCustomSource: function () { return promiseOnce("importCustomSource"); },
  importJsonFile: function () { return promiseOnce("importJsonFile"); },
  importLocalMusicFiles: function () { return promiseOnce("importLocalMusicFiles"); },
  importPlaylistFile: function () { return promiseOnce("importPlaylistFile"); },
  isDesktop: true,
  listBuiltInPlaylists: function () { return promiseOnce("listBuiltInPlaylists"); },
  listCustomSources: function () { return promiseOnce("listCustomSources"); },
  listLocalMusicLibrary: function () { return promiseOnce("listLocalMusicLibrary"); },
  listWallpaperEngineProjects: function () { return promiseOnce("listWallpaperEngineProjects"); },
  logEvent: function () { return promiseOnce("logEvent"); },
  minimize: function () { return promiseOnce("minimize"); },
  onCustomSourceStatus: function (callback) { return subscribe("onCustomSourceStatus", callback); },
  onDesktopControllerHover: function (callback) { return subscribe("onDesktopControllerHover", callback); },
  onDesktopLyricsEnabledState: function (callback) { return subscribe("onDesktopLyricsEnabledState", callback); },
  onDesktopLyricsLockState: function (callback) { return subscribe("onDesktopLyricsLockState", callback); },
  onGlobalHotkey: function (callback) { return subscribe("onGlobalHotkey", callback); },
  onLocalMusicLibraryChanged: function (callback) { return subscribe("onLocalMusicLibraryChanged", callback); },
  onSpotifyOAuthUrl: function (callback) { return subscribe("onSpotifyOAuthUrl", callback); },
  onStateChange: function (callback) { return subscribe("onStateChange", callback); },
  onWallpaperEngineHostBoundsChanged: function (callback) { return subscribe("onWallpaperEngineHostBoundsChanged", callback); },
  onWallpaperModeState: function (callback) { return subscribe("onWallpaperModeState", callback); },
  openKugouMusicLogin: function () { return promiseOnce("openKugouMusicLogin"); },
  openNeteaseMusicLogin: function () { return promiseOnce("openNeteaseMusicLogin"); },
  openQQMusicLogin: function () { return promiseOnce("openQQMusicLogin"); },
  openSpotifyAuthUrl: function () { return promiseOnce("openSpotifyAuthUrl"); },
  openSpotifyMusicLogin: function () { return promiseOnce("openSpotifyMusicLogin"); },
  openUpdatePage: function () { return promiseOnce("openUpdatePage"); },
  openWallpaperEngineProjectDetails: function () { return promiseOnce("openWallpaperEngineProjectDetails"); },
  prepareWallpaperEngineGlassCapture: function () { return promiseOnce("prepareWallpaperEngineGlassCapture"); },
  purgeSystemMemory: function () { return promiseOnce("purgeSystemMemory"); },
  readBuiltInPlaylist: function () { return promiseOnce("readBuiltInPlaylist"); },
  readCurrentFxAutosaveSync: function () { return syncOnce("readCurrentFxAutosaveSync"); },
  readLocalMusicLyric: function () { return promiseOnce("readLocalMusicLyric"); },
  readLyricCache: function () { return promiseOnce("readLyricCache"); },
  readText: function () { return promiseOnce("readText"); },
  removeBuiltInPlaylistTrack: function () { return promiseOnce("removeBuiltInPlaylistTrack"); },
  removeCustomSource: function () { return promiseOnce("removeCustomSource"); },
  removeWallpaperEngineDirectory: function () { return promiseOnce("removeWallpaperEngineDirectory"); },
  renameBuiltInPlaylist: function () { return promiseOnce("renameBuiltInPlaylist"); },
  reorderBuiltInPlaylistTrack: function () { return promiseOnce("reorderBuiltInPlaylistTrack"); },
  replaceCustomSource: function () { return promiseOnce("replaceCustomSource"); },
  reportWallpaperEngineCaptureResult: function () { return promiseOnce("reportWallpaperEngineCaptureResult"); },
  reportWallpaperEnginePointerActivity: function () { return sendOnce("reportWallpaperEnginePointerActivity", arguments); },
  requestDesktopKeyboardFocus: function () { return promiseOnce("requestDesktopKeyboardFocus"); },
  requestGestureCameraPermission: function () { return promiseOnce("requestGestureCameraPermission"); },
  resetLoginEasterEgg: function () { return promiseOnce("resetLoginEasterEgg"); },
  restartApp: function () { return promiseOnce("restartApp"); },
  restore: function () { return promiseOnce("restore"); },
  saveCurrentFxAutosave: function () { return promiseOnce("saveCurrentFxAutosave"); },
  saveCurrentFxAutosaveSync: function () { return syncOnce("saveCurrentFxAutosaveSync"); },
  setCacheSettings: function () { return promiseOnce("setCacheSettings"); },
  setCloseBehavior: function () { return promiseOnce("setCloseBehavior"); },
  setCustomSourceUpdateAlert: function () { return promiseOnce("setCustomSourceUpdateAlert"); },
  setDesktopControllerZone: function () { return sendOnce("setDesktopControllerZone", arguments); },
  setDesktopIconsVisible: function () { return promiseOnce("setDesktopIconsVisible"); },
  setDesktopLyricsEnabled: function () { return promiseOnce("setDesktopLyricsEnabled"); },
  setDesktopSoftwareLocked: function () { return promiseOnce("setDesktopSoftwareLocked"); },
  setLocale: function () { return promiseOnce("setLocale"); },
  setWallpaperEngineAudioMuted: function () { return promiseOnce("setWallpaperEngineAudioMuted"); },
  setWallpaperMode: function () { return promiseOnce("setWallpaperMode"); },
  setWindowCornerRadius: function () { return sendOnce("setWindowCornerRadius", arguments); },
  startWallpaperEngineScene: function () { return promiseOnce("startWallpaperEngineScene"); },
  stopWallpaperEngineScene: function () { return promiseOnce("stopWallpaperEngineScene"); },
  systemRelease: SYSTEM_RELEASE,
  toggleFullscreen: function () { return promiseOnce("toggleFullscreen"); },
  toggleMaximize: function () { return promiseOnce("toggleMaximize"); },
  trimAppMemory: function () { return promiseOnce("trimAppMemory"); },
  unlockLoginEasterEgg: function () { return promiseOnce("unlockLoginEasterEgg"); },
  updateDesktopIconShields: function () { return sendOnce("updateDesktopIconShields", arguments); },
  updateDesktopLyrics: function () { return promiseOnce("updateDesktopLyrics"); },
  updateDesktopPointerRoute: function () { return sendOnce("updateDesktopPointerRoute", arguments); },
  updateWallpaperEngineGlassSurface: function () { return sendOnce("updateWallpaperEngineGlassSurface", arguments); },
  updateWallpaperEngineVisualSettings: function () { return sendOnce("updateWallpaperEngineVisualSettings", arguments); },
  updateWallpaperMode: function () { return promiseOnce("updateWallpaperMode"); },
  verifySpotifyMusicSetup: function () { return promiseOnce("verifySpotifyMusicSetup"); },
  warmupWallpaperEngineRuntime: function () { return promiseOnce("warmupWallpaperEngineRuntime"); },
  writeLyricCache: function () { return promiseOnce("writeLyricCache"); },
  };

  Object.defineProperty(window, 'desktopWindow', { value: desktopWindow, writable: false, configurable: false });
  window.__mineradioBridge = {
    port: PORT,
    systemRelease: SYSTEM_RELEASE,
    calls: calls,
    // 便于 P3 对账：还差哪些方法没接
    missing: function () { return calls.slice(); },
  };
})();
