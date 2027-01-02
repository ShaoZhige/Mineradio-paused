// 歌词渲染特性入口：装配 features/lyrics/* 并把 classic 侧按裸名调用的入口集中重导出。
//
// 原 classic 文件（02-visual/12-lyrics-row-layers.js、14-stage-lyrics-rendering.js、
// 18-folia-sonnet-lyrics.js）已删除；legacy/bridge.js 从这里取函数挂回 window，并挂：
//   - stageLyricPrewarm / stageLyricTrackCache 两个状态访问器（→ 本模块导出的 lyricState）；
//   - __mineradioLyric*Stats / __sonnetLastError / __mineradioSonnet* 调试钩子；
//   - initSonnetLyrics 走 boot hook（等 classic 模块加载完再启动商籁样式的 rAF 循环）。
export { S as lyricState } from './state.js';
export { beginLyricRowLayerGroupBuild, disposeLyricQualityOwner, finishLyricRowLayerGroupBuild, invalidateLyricQualityTextures, lyricQualityNowMs, makeLyricRowLayerGroup, pruneLyricQualityQueue, releaseLyricRowQuality, setLyricTextureMaterialOpacity, stepLyricRowLayerGroupBuild } from './row-layers.js';
export { clearStaleStageLyricWarmup, ensureStageLyricPersistentTrackRows, invalidateStageLyricPayloadForNewLyrics, requestStageLyricRestoreWarmup, requestStageLyricWarmup, scheduleStageLyricFullTrackWarmup, scheduleStageLyricPrewarm, scheduleStageLyricPrewarmForIndex, scheduleStageLyricRestorePrewarm, scheduleStageLyricSingleLineBootstrapPrewarm, stageLyricCanPreserveSameRender, stageLyricIndexForSeconds, stageLyricMultiLineWarmupLoad, stageLyricPersistentTargetRowsReady, stageLyricProgressSeekVisualReady, stageLyricRenderSignatureForCurrentState, stageLyricRestoreWarmupSeconds, trimStageLyricPersistentTrackRows } from './stage-prewarm.js';
export { getLyricLineProgress, lyricLineTranslationTextAt } from './stage-track.js';
export { clearStageLyrics, markStageLyricsPlaybackResume, refreshCurrentLyricStyle, tickLyricsParticles, updateStageLyrics3D } from './stage-renderer.js';
export { initSonnetLyrics, sonnetTick, sonnetState, sonnetPure } from './sonnet.js';
