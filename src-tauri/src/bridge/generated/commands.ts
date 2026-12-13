// 由 scripts/gen-bridge-schema.mjs 从 docs/API-CONTRACT.json 生成，请勿手改。
export const BRIDGE_COMMAND_COUNT = 130;

export type BridgeCommandName =
  | 'activateCustomSource'
  | 'activateWallpaperEngineDwmSurface'
  | 'addBuiltInPlaylistTrack'
  | 'addBuiltInPlaylistTracks'
  | 'appleMusicRequest'
  | 'chooseCacheDirectory'
  | 'chooseWallpaperEngineDirectory'
  | 'chooseWallpaperEngineProjectFile'
  | 'clearKugouMusicLogin'
  | 'clearNeteaseMusicLogin'
  | 'clearQishuiMusicLogin'
  | 'clearQQMusicLogin'
  | 'clearSpotifyMusicLogin'
  | 'close'
  | 'configureGlobalHotkeys'
  | 'configureMemoryReduct'
  | 'copyText'
  | 'createBuiltInPlaylist'
  | 'deactivateCustomSource'
  | 'deleteBuiltInPlaylist'
  | 'disableWindowsGameMode'
  | 'enableWindowsGameMode'
  | 'exitFullscreenWindowed'
  | 'exportJsonFile'
  | 'exportLoginCookie'
  | 'exportPlaylistFile'
  | 'getAppMemoryMetrics'
  | 'getCacheSettings'
  | 'getCloseBehavior'
  | 'getGpuDiagnostics'
  | 'getInstallerLanguage'
  | 'getLoginEasterEggStatus'
  | 'getMemorySnapshot'
  | 'getState'
  | 'getWallpaperEngineProjectDetails'
  | 'getWallpaperEngineRuntimeStatus'
  | 'getWallpaperModeStatus'
  | 'getWindowsGameModeStatus'
  | 'halo.audioFrame'
  | 'halo.clockStyle'
  | 'halo.connect'
  | 'halo.coverColor'
  | 'halo.getConfig'
  | 'halo.listDevices'
  | 'halo.lyric'
  | 'halo.manualHold'
  | 'halo.playState'
  | 'halo.scene'
  | 'halo.setConfig'
  | 'halo.setEnabled'
  | 'halo.song'
  | 'halo.spectrum'
  | 'halo.volume'
  | 'hideWallpaperEngineDwmSurface'
  | 'importCustomSource'
  | 'importJsonFile'
  | 'importLocalMusicFiles'
  | 'importPlaylistFile'
  | 'isDesktop'
  | 'listBuiltInPlaylists'
  | 'listCustomSources'
  | 'listLocalMusicLibrary'
  | 'listWallpaperEngineProjects'
  | 'logEvent'
  | 'minimize'
  | 'onCustomSourceStatus'
  | 'onDesktopControllerHover'
  | 'onDesktopLyricsEnabledState'
  | 'onDesktopLyricsLockState'
  | 'onGlobalHotkey'
  | 'onLocalMusicLibraryChanged'
  | 'onSpotifyOAuthUrl'
  | 'onStateChange'
  | 'onWallpaperEngineHostBoundsChanged'
  | 'onWallpaperModeState'
  | 'openKugouMusicLogin'
  | 'openNeteaseMusicLogin'
  | 'openQQMusicLogin'
  | 'openSpotifyAuthUrl'
  | 'openSpotifyMusicLogin'
  | 'openUpdatePage'
  | 'openWallpaperEngineProjectDetails'
  | 'prepareWallpaperEngineGlassCapture'
  | 'purgeSystemMemory'
  | 'readBuiltInPlaylist'
  | 'readCurrentFxAutosaveSync'
  | 'readLocalMusicLyric'
  | 'readLyricCache'
  | 'readText'
  | 'removeBuiltInPlaylistTrack'
  | 'removeCustomSource'
  | 'removeWallpaperEngineDirectory'
  | 'renameBuiltInPlaylist'
  | 'reorderBuiltInPlaylistTrack'
  | 'replaceCustomSource'
  | 'reportWallpaperEngineCaptureResult'
  | 'reportWallpaperEnginePointerActivity'
  | 'requestDesktopKeyboardFocus'
  | 'requestGestureCameraPermission'
  | 'resetLoginEasterEgg'
  | 'restartApp'
  | 'restore'
  | 'saveCurrentFxAutosave'
  | 'saveCurrentFxAutosaveSync'
  | 'setCacheSettings'
  | 'setCloseBehavior'
  | 'setCustomSourceUpdateAlert'
  | 'setDesktopControllerZone'
  | 'setDesktopIconsVisible'
  | 'setDesktopLyricsEnabled'
  | 'setDesktopSoftwareLocked'
  | 'setLocale'
  | 'setWallpaperMode'
  | 'setWindowCornerRadius'
  | 'startWallpaperEngineScene'
  | 'stopWallpaperEngineScene'
  | 'systemRelease'
  | 'toggleFullscreen'
  | 'toggleMaximize'
  | 'trimAppMemory'
  | 'unlockLoginEasterEgg'
  | 'updateDesktopIconShields'
  | 'updateDesktopLyrics'
  | 'updateDesktopPointerRoute'
  | 'updateWallpaperEngineGlassSurface'
  | 'updateWallpaperEngineVisualSettings'
  | 'updateWallpaperMode'
  | 'verifySpotifyMusicSetup'
  | 'warmupWallpaperEngineRuntime'
  | 'writeLyricCache';

export interface BridgeCommand {
  name: BridgeCommandName;
  kind: 'invoke' | 'promise' | 'send' | 'sync' | 'on' | 'value';
  channels: string[];
}

export const BRIDGE_COMMANDS: readonly BridgeCommand[] = [
  { name: 'activateCustomSource', kind: 'invoke', channels: ["invoke:mineradio-custom-source-activate"] },
  { name: 'activateWallpaperEngineDwmSurface', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-activate-dwm-surface"] },
  { name: 'addBuiltInPlaylistTrack', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-add-track"] },
  { name: 'addBuiltInPlaylistTracks', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-add-tracks"] },
  { name: 'appleMusicRequest', kind: 'invoke', channels: ["invoke:apple-music-request"] },
  { name: 'chooseCacheDirectory', kind: 'invoke', channels: ["invoke:mineradio-cache-choose-directory"] },
  { name: 'chooseWallpaperEngineDirectory', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-choose-directory"] },
  { name: 'chooseWallpaperEngineProjectFile', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-choose-project-file"] },
  { name: 'clearKugouMusicLogin', kind: 'invoke', channels: ["invoke:kugou-music-clear-login"] },
  { name: 'clearNeteaseMusicLogin', kind: 'invoke', channels: ["invoke:netease-music-clear-login"] },
  { name: 'clearQishuiMusicLogin', kind: 'invoke', channels: ["invoke:qishui-music-clear-login"] },
  { name: 'clearQQMusicLogin', kind: 'invoke', channels: ["invoke:qq-music-clear-login"] },
  { name: 'clearSpotifyMusicLogin', kind: 'invoke', channels: ["invoke:spotify-music-clear-login"] },
  { name: 'close', kind: 'invoke', channels: ["invoke:desktop-window-close"] },
  { name: 'configureGlobalHotkeys', kind: 'invoke', channels: ["invoke:mineradio-hotkeys-configure-global"] },
  { name: 'configureMemoryReduct', kind: 'invoke', channels: ["invoke:mineradio-memory-configure-auto"] },
  { name: 'copyText', kind: 'clipboard', channels: [] },
  { name: 'createBuiltInPlaylist', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-create"] },
  { name: 'deactivateCustomSource', kind: 'invoke', channels: ["invoke:mineradio-custom-source-deactivate"] },
  { name: 'deleteBuiltInPlaylist', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-delete"] },
  { name: 'disableWindowsGameMode', kind: 'invoke', channels: ["invoke:minerado-windows-game-mode-disable"] },
  { name: 'enableWindowsGameMode', kind: 'invoke', channels: ["invoke:minerado-windows-game-mode-enable"] },
  { name: 'exitFullscreenWindowed', kind: 'invoke', channels: ["invoke:desktop-window-exit-fullscreen-windowed"] },
  { name: 'exportJsonFile', kind: 'invoke', channels: ["invoke:mineradio-export-json-file"] },
  { name: 'exportLoginCookie', kind: 'invoke', channels: ["invoke:mineradio-export-login-cookie"] },
  { name: 'exportPlaylistFile', kind: 'invoke', channels: ["invoke:mineradio-playlist-export-file"] },
  { name: 'getAppMemoryMetrics', kind: 'invoke', channels: ["invoke:mineradio-app-memory-metrics"] },
  { name: 'getCacheSettings', kind: 'invoke', channels: ["invoke:mineradio-cache-get-settings"] },
  { name: 'getCloseBehavior', kind: 'invoke', channels: ["invoke:desktop-window-get-close-behavior"] },
  { name: 'getGpuDiagnostics', kind: 'invoke', channels: ["invoke:mineradio-get-gpu-diagnostics"] },
  { name: 'getInstallerLanguage', kind: 'invoke', channels: ["invoke:mineradio-installer-language"] },
  { name: 'getLoginEasterEggStatus', kind: 'invoke', channels: ["invoke:mineradio-login-easter-egg-status"] },
  { name: 'getMemorySnapshot', kind: 'invoke', channels: ["invoke:mineradio-memory-get-snapshot"] },
  { name: 'getState', kind: 'invoke', channels: ["invoke:desktop-window-get-state"] },
  { name: 'getWallpaperEngineProjectDetails', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-project-details"] },
  { name: 'getWallpaperEngineRuntimeStatus', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-runtime-status"] },
  { name: 'getWallpaperModeStatus', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-get-status"] },
  { name: 'getWindowsGameModeStatus', kind: 'invoke', channels: ["invoke:minerado-windows-game-mode-status"] },
  { name: 'halo.audioFrame', kind: 'send', channels: ["send:halo-sync-audio-frame"] },
  { name: 'halo.clockStyle', kind: 'send', channels: ["send:halo-sync-clock-style"] },
  { name: 'halo.connect', kind: 'invoke', channels: ["invoke:halo-sync-connect"] },
  { name: 'halo.coverColor', kind: 'send', channels: ["send:halo-sync-cover-color"] },
  { name: 'halo.getConfig', kind: 'invoke', channels: ["invoke:halo-sync-get-config"] },
  { name: 'halo.listDevices', kind: 'invoke', channels: ["invoke:halo-sync-list-devices"] },
  { name: 'halo.lyric', kind: 'send', channels: ["send:halo-sync-lyric"] },
  { name: 'halo.manualHold', kind: 'send', channels: ["send:halo-sync-manual-hold"] },
  { name: 'halo.playState', kind: 'send', channels: ["send:halo-sync-play-state"] },
  { name: 'halo.scene', kind: 'send', channels: ["send:halo-sync-scene"] },
  { name: 'halo.setConfig', kind: 'invoke', channels: ["invoke:halo-sync-set-config"] },
  { name: 'halo.setEnabled', kind: 'invoke', channels: ["invoke:halo-sync-set-enabled"] },
  { name: 'halo.song', kind: 'send', channels: ["send:halo-sync-song"] },
  { name: 'halo.spectrum', kind: 'send', channels: ["send:halo-sync-spectrum"] },
  { name: 'halo.volume', kind: 'send', channels: ["send:halo-sync-volume"] },
  { name: 'hideWallpaperEngineDwmSurface', kind: 'send', channels: ["send:mineradio-wallpaper-engine-hide-dwm-surface"] },
  { name: 'importCustomSource', kind: 'invoke', channels: ["invoke:mineradio-custom-source-import"] },
  { name: 'importJsonFile', kind: 'invoke', channels: ["invoke:mineradio-import-json-file"] },
  { name: 'importLocalMusicFiles', kind: 'invoke', channels: ["invoke:mineradio-local-library-authorize","invoke:mineradio-local-library-import"] },
  { name: 'importPlaylistFile', kind: 'invoke', channels: ["invoke:mineradio-playlist-import-file"] },
  { name: 'isDesktop', kind: 'value', channels: [] },
  { name: 'listBuiltInPlaylists', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlists-list"] },
  { name: 'listCustomSources', kind: 'invoke', channels: ["invoke:mineradio-custom-source-list"] },
  { name: 'listLocalMusicLibrary', kind: 'invoke', channels: ["invoke:mineradio-local-library-list"] },
  { name: 'listWallpaperEngineProjects', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-list"] },
  { name: 'logEvent', kind: 'invoke', channels: ["invoke:mineradio-log"] },
  { name: 'minimize', kind: 'invoke', channels: ["invoke:desktop-window-minimize"] },
  { name: 'onCustomSourceStatus', kind: 'event', channels: ["on:mineradio-custom-source-status"] },
  { name: 'onDesktopControllerHover', kind: 'event', channels: ["on:mineradio-full-desktop-controller-hover"] },
  { name: 'onDesktopLyricsEnabledState', kind: 'event', channels: ["on:mineradio-desktop-lyrics-enabled-state"] },
  { name: 'onDesktopLyricsLockState', kind: 'event', channels: ["on:mineradio-desktop-lyrics-lock-state"] },
  { name: 'onGlobalHotkey', kind: 'event', channels: ["on:mineradio-global-hotkey"] },
  { name: 'onLocalMusicLibraryChanged', kind: 'event', channels: ["on:mineradio-local-library-changed"] },
  { name: 'onSpotifyOAuthUrl', kind: 'event', channels: ["on:spotify-music-oauth-url"] },
  { name: 'onStateChange', kind: 'event', channels: ["on:desktop-window-state"] },
  { name: 'onWallpaperEngineHostBoundsChanged', kind: 'event', channels: ["on:mineradio-wallpaper-engine-host-bounds-changed"] },
  { name: 'onWallpaperModeState', kind: 'event', channels: ["on:mineradio-wallpaper-runtime-state"] },
  { name: 'openKugouMusicLogin', kind: 'invoke', channels: ["invoke:kugou-music-open-login"] },
  { name: 'openNeteaseMusicLogin', kind: 'invoke', channels: ["invoke:netease-music-open-login"] },
  { name: 'openQQMusicLogin', kind: 'invoke', channels: ["invoke:qq-music-open-login"] },
  { name: 'openSpotifyAuthUrl', kind: 'invoke', channels: ["invoke:spotify-music-open-auth-url"] },
  { name: 'openSpotifyMusicLogin', kind: 'invoke', channels: ["invoke:spotify-music-open-login"] },
  { name: 'openUpdatePage', kind: 'invoke', channels: ["invoke:mineradio-open-update-page"] },
  { name: 'openWallpaperEngineProjectDetails', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-open-project-details"] },
  { name: 'prepareWallpaperEngineGlassCapture', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-prepare-glass-capture"] },
  { name: 'purgeSystemMemory', kind: 'invoke', channels: ["invoke:mineradio-memory-purge-system"] },
  { name: 'readBuiltInPlaylist', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-page"] },
  { name: 'readCurrentFxAutosaveSync', kind: 'sendSync', channels: ["sendSync:mineradio-current-fx-autosave-read-sync"] },
  { name: 'readLocalMusicLyric', kind: 'invoke', channels: ["invoke:mineradio-local-library-lyric"] },
  { name: 'readLyricCache', kind: 'invoke', channels: ["invoke:mineradio-cache-read-lyric"] },
  { name: 'readText', kind: 'clipboard', channels: [] },
  { name: 'removeBuiltInPlaylistTrack', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-remove-track"] },
  { name: 'removeCustomSource', kind: 'invoke', channels: ["invoke:mineradio-custom-source-remove"] },
  { name: 'removeWallpaperEngineDirectory', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-remove-directory"] },
  { name: 'renameBuiltInPlaylist', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-rename"] },
  { name: 'reorderBuiltInPlaylistTrack', kind: 'invoke', channels: ["invoke:mineradio-built-in-playlist-reorder-track"] },
  { name: 'replaceCustomSource', kind: 'invoke', channels: ["invoke:mineradio-custom-source-replace"] },
  { name: 'reportWallpaperEngineCaptureResult', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-capture-result"] },
  { name: 'reportWallpaperEnginePointerActivity', kind: 'send', channels: ["send:mineradio-wallpaper-engine-pointer-activity"] },
  { name: 'requestDesktopKeyboardFocus', kind: 'invoke', channels: ["invoke:mineradio-full-desktop-request-keyboard-focus"] },
  { name: 'requestGestureCameraPermission', kind: 'invoke', channels: ["invoke:mineradio-gesture-camera-request-permission"] },
  { name: 'resetLoginEasterEgg', kind: 'invoke', channels: ["invoke:mineradio-login-easter-egg-reset"] },
  { name: 'restartApp', kind: 'invoke', channels: ["invoke:mineradio-restart-app"] },
  { name: 'restore', kind: 'invoke', channels: ["invoke:desktop-window-restore"] },
  { name: 'saveCurrentFxAutosave', kind: 'invoke', channels: ["invoke:mineradio-current-fx-autosave-save"] },
  { name: 'saveCurrentFxAutosaveSync', kind: 'sendSync', channels: ["sendSync:mineradio-current-fx-autosave-save-sync"] },
  { name: 'setCacheSettings', kind: 'invoke', channels: ["invoke:mineradio-cache-set-settings"] },
  { name: 'setCloseBehavior', kind: 'invoke', channels: ["invoke:desktop-window-set-close-behavior"] },
  { name: 'setCustomSourceUpdateAlert', kind: 'invoke', channels: ["invoke:mineradio-custom-source-set-update-alert"] },
  { name: 'setDesktopControllerZone', kind: 'send', channels: ["send:mineradio-full-desktop-controller-zone"] },
  { name: 'setDesktopIconsVisible', kind: 'invoke', channels: ["invoke:mineradio-full-desktop-set-icons-visible"] },
  { name: 'setDesktopLyricsEnabled', kind: 'invoke', channels: ["invoke:mineradio-desktop-lyrics-set-enabled"] },
  { name: 'setDesktopSoftwareLocked', kind: 'invoke', channels: ["invoke:mineradio-full-desktop-set-software-lock"] },
  { name: 'setLocale', kind: 'invoke', channels: ["invoke:mineradio-set-locale"] },
  { name: 'setWallpaperMode', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-set-enabled"] },
  { name: 'setWindowCornerRadius', kind: 'send', channels: ["send:mineradio-window-corner-radius"] },
  { name: 'startWallpaperEngineScene', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-start-scene"] },
  { name: 'stopWallpaperEngineScene', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-stop-scene"] },
  { name: 'systemRelease', kind: 'value', channels: [] },
  { name: 'toggleFullscreen', kind: 'invoke', channels: ["invoke:desktop-window-toggle-fullscreen"] },
  { name: 'toggleMaximize', kind: 'invoke', channels: ["invoke:desktop-window-toggle-maximize"] },
  { name: 'trimAppMemory', kind: 'invoke', channels: ["invoke:mineradio-memory-trim-app"] },
  { name: 'unlockLoginEasterEgg', kind: 'invoke', channels: ["invoke:mineradio-login-easter-egg-unlock"] },
  { name: 'updateDesktopIconShields', kind: 'send', channels: ["send:mineradio-full-desktop-icon-shields"] },
  { name: 'updateDesktopLyrics', kind: 'invoke', channels: ["invoke:mineradio-desktop-lyrics-update"] },
  { name: 'updateDesktopPointerRoute', kind: 'send', channels: ["send:mineradio-full-desktop-pointer-route"] },
  { name: 'updateWallpaperEngineGlassSurface', kind: 'send', channels: ["send:mineradio-wallpaper-engine-glass-surface"] },
  { name: 'updateWallpaperEngineVisualSettings', kind: 'send', channels: ["send:mineradio-wallpaper-engine-visual-settings"] },
  { name: 'updateWallpaperMode', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-update"] },
  { name: 'verifySpotifyMusicSetup', kind: 'invoke', channels: ["invoke:spotify-music-verify-setup"] },
  { name: 'warmupWallpaperEngineRuntime', kind: 'invoke', channels: ["invoke:mineradio-wallpaper-engine-warmup"] },
  { name: 'writeLyricCache', kind: 'invoke', channels: ["invoke:mineradio-cache-write-lyric"] },
];
