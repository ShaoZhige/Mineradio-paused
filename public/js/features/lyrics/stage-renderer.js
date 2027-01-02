// 舞台歌词渲染主循环与对外入口（原 02-visual/14-stage-lyrics-rendering.js 的渲染段）。
//
// showStageLine / refreshCurrentLyricStyle / clearStageLyrics / updateStageLyrics3D 与播放恢复栅栏、
// 歌词粒子；对 classic 侧导出 clearStageLyrics、refreshCurrentLyricStyle、updateStageLyrics3D 等。

import { S } from './state.js';
import { finalizeLyricQualitySelectionFrame, invalidateLyricQualityTextures, resetLyricRenderUploadFrameBudget, updateLyricRowLayers } from './row-layers.js';
import { cancelStageLyricResidentBuild, chooseStageLyricPrewarmIndex, clearStageLyricFullTrackWarmup, clearStageLyricSingleLinePrewarmCache, clearStageLyricWarmup, commitStageLyricPersistentPendingTarget, disposeStageLyricPrewarmMesh, ensureStageLyricPlaybackWarmup, initializeStageLyricPersistentTrack, lyricVerticalFloatEnabled, releaseStageLyricRevealHoldsForSuccessor, requestStageLyricDemandPrewarm, requestStageLyricLightweightUpgrade, requestStageLyricWarmup, resetPreparedStageLyricMesh, scheduleStageLyricFullTrackWarmup, scheduleStageLyricPrewarmForIndex, scheduleStageLyricSingleLineBootstrapPrewarm, scheduleStageLyricSingleLineNextPrewarm, shouldDeferStageLyricSyncBuild, stageLyricCurrentCanResumeWithoutWarmup, stageLyricCurrentUsesLightweightTrack, stageLyricMultiLineWarmupLoad, stageLyricNowMs, stageLyricPayloadIsSingleLine, stageLyricPersistentTargetRowsReady, stageLyricPlaybackSeconds, stageLyricProgressPreviewActive, stageLyricShouldHoldOutgoingForReveal, stageLyricTrackRevealReady, stageLyricWarmupPending, takeStageLyricPrewarmMesh, takeStageLyricSingleLinePrewarmMesh, upgradeCurrentStageLyricFromPreparedTrack } from './stage-prewarm.js';
import { buildStageLyricDisplayPayload, buildStageLyricPlaybackPayload, findStageLyricIndexAtTime, getLyricLineProgress, lyricLineHasNativeKaraoke } from './stage-track.js';

const win = typeof window !== 'undefined' ? window : globalThis;

function showStageLine(text, redrawOnly, options) {
  options = options || {};
  win.createLyricsParticles();
  if (!win.stageLyrics.group) return false;
  var payload = win.normalizeStageLyricPayload(text);
  if (!payload) { clearStageLyrics(); return false; }
  var lineStep = win.clampRange(Number(win.stageLyrics.transitionLineStep) || 0, -2, 2);
  var exitDir = lineStep > 0 ? 1 : (lineStep < 0 ? -1 : 0);
  if (!redrawOnly && win.stageLyrics.current && win.setLyricTrackTarget(win.stageLyrics.current, payload)) {
    win.stageLyrics.currentText = payload.text;
    win.stageLyrics.currentDisplayKey = payload.key;
    win.stageLyrics.currentPayload = payload;
    win.stageLyrics.current.userData.enterDirection = lineStep > 0 ? -1 : (lineStep < 0 ? 1 : 0);
    win.stageLyrics.current.userData.lastTrackSwitchAt = win.uniforms && win.uniforms.uTime ? win.uniforms.uTime.value : 0;
    return true;
  }
  if (options.noSyncBuild && shouldDeferStageLyricSyncBuild(payload, redrawOnly)) {
    requestStageLyricDemandPrewarm(payload);
    return false;
  }
  var singleLinePayload = stageLyricPayloadIsSingleLine(payload);
  var mesh = takeStageLyricSingleLinePrewarmMesh(payload) || takeStageLyricPrewarmMesh(payload);
  if (!mesh) {
    var singleLineBoundaryNoSyncBuild = options.noSyncBuild && singleLinePayload && !redrawOnly && win.stageLyrics.current;
    if (singleLineBoundaryNoSyncBuild) {
      requestStageLyricDemandPrewarm(payload);
      return false;
    }
    if (options.noSyncBuild) {
      requestStageLyricDemandPrewarm(payload);
      return false;
    }
    mesh = win.buildLyricMesh(payload);
  }
  if (!redrawOnly && singleLinePayload && typeof win.markRenderInteraction === 'function') {
    win.markRenderInteraction('lyric-swap', 360);
  }
  var outgoingMesh = win.stageLyrics.current;
  var holdOutgoingForReveal = !redrawOnly && stageLyricShouldHoldOutgoingForReveal(outgoingMesh, mesh);
  releaseStageLyricRevealHoldsForSuccessor(outgoingMesh);
  if (redrawOnly && win.stageLyrics.current) {
    win.disposeLyricMesh(win.stageLyrics.current);
    win.stageLyrics.current = null;
  } else if (win.stageLyrics.current) {
    win.stageLyrics.current.userData.state = 'out';
    win.stageLyrics.current.userData.age = 0;
    win.stageLyrics.current.userData.exitDirection = exitDir;
    win.stageLyrics.current.userData.lyricRevealSuccessor = holdOutgoingForReveal ? mesh : null;
    win.stageLyrics.outgoing.push(win.stageLyrics.current);
  }
  win.stageLyrics.currentText = payload.text;
  win.stageLyrics.currentDisplayKey = payload.key;
  win.stageLyrics.currentPayload = payload;
  resetPreparedStageLyricMesh(mesh, payload, lineStep);
  mesh.userData.enterDirection = lineStep > 0 ? -1 : (lineStep < 0 ? 1 : 0);
  if (!redrawOnly) {
    var primeAmount = singleLinePayload ? 0 : (Math.abs(lineStep) > 0 ? 0.34 : 0.24);
    win.primeLyricMeshOpacity(mesh, primeAmount);
  }
  win.stageLyrics.group.add(mesh);
  win.stageLyrics.current = mesh;
  initializeStageLyricPersistentTrack(mesh, payload);
  return true;
}

function refreshCurrentLyricStyle() {
  cancelStageLyricResidentBuild();
  clearStageLyricSingleLinePrewarmCache();
  disposeStageLyricPrewarmMesh();
  if (!win.stageLyrics || !win.stageLyrics.currentText || !win.stageLyrics.current) return;
  var progress = win.stageLyrics.current.userData ? (win.stageLyrics.current.userData.lastLyricProgress || 0) : 0;
  win.stageLyrics.transitionLineStep = 0;
  var redrawPayload = win.stageLyrics.currentPayload || win.stageLyrics.currentText;
  if (win.stageLyrics.currentIdx >= 0 && stageLyricMultiLineWarmupLoad()) {
    redrawPayload = buildStageLyricDisplayPayload(win.stageLyrics.currentIdx, { lightweightTrack: true }) || redrawPayload;
  }
  showStageLine(redrawPayload, true);
  win.updateLyricMeshProgress(win.stageLyrics.current, progress);
  if (win.stageLyrics.current && win.stageLyrics.current.userData) win.stageLyrics.current.userData.age = 0.48;
}

function clearStageLyrics() {
  if (typeof invalidateLyricQualityTextures === 'function') invalidateLyricQualityTextures('clear-stage-lyrics');
  cancelStageLyricResidentBuild();
  clearStageLyricFullTrackWarmup();
  disposeStageLyricPrewarmMesh();
  clearStageLyricSingleLinePrewarmCache();
  clearStageLyricWarmup();
  win.disposeLyricMesh(win.stageLyrics.current);
  win.stageLyrics.current = null;
  win.stageLyrics.currentIdx = -1;
  win.stageLyrics.currentText = '';
  win.stageLyrics.currentDisplayKey = '';
  win.stageLyrics.currentPayload = null;
  win.stageLyrics.renderSignature = '';
  win.stageLyrics.transitionLineStep = 0;
  while (win.stageLyrics.outgoing.length) win.disposeLyricMesh(win.stageLyrics.outgoing.pop());
}

function stageLyricUsesSingleLineSwap(mesh) {
  if (!mesh || !mesh.userData) return false;
  var data = mesh.userData.lyric || {};
  var payload = mesh.userData.payload || null;
  var mode = win.normalizeLyricDisplayMode(data.displayMode || (payload && payload.mode) || (win.fx && win.fx.lyricDisplayMode));
  return mode === 'single' && !data.usesTrack;
}

function updateStageLyrics3D(dt) {
  if (!win.stageLyrics.group) return;
  if (!win.fx.particleLyrics && !win.stageLyrics.current && (!win.stageLyrics.outgoing || !win.stageLyrics.outgoing.length)) return;
  resetLyricRenderUploadFrameBudget(true);
  if (!isFinite(win.stageLyrics.highBloom)) win.stageLyrics.highBloom = 0;
  if (!isFinite(win.stageLyrics.beatGlow)) win.stageLyrics.beatGlow = 0;
  if (!isFinite(win.stageLyrics.glowFollowX)) win.stageLyrics.glowFollowX = 0;
  if (!isFinite(win.stageLyrics.glowFollowY)) win.stageLyrics.glowFollowY = 0;
  if (!isFinite(win.stageLyrics.glowFollowRoll)) win.stageLyrics.glowFollowRoll = 0;
  var t = win.uniforms.uTime.value;
  var lyricMotion = win.lyricMotionProfile();
  var previewMotionLock = stageLyricProgressPreviewActive();
  var verticalFloatOn = !previewMotionLock && lyricVerticalFloatEnabled();
  var lyricFloatAmp = verticalFloatOn ? (lyricMotion.floatAmp || 1) : 0;
  var lyricGlowStrength = win.fx.lyricGlow ? Math.min(0.85, Math.max(0, win.fx.lyricGlowStrength)) : 0;
  var glowDrive = Math.min(1.7, Math.max(0, lyricGlowStrength / 0.50));
  var glowBreath = lyricGlowStrength > 0 ? (0.5 + 0.5 * Math.sin(t * 1.05)) : 0;
  var musicBloom = Math.max(win.lyricSunEnergy, win.beatPulse * 0.10);
  var beatGlowRaw = win.fx.lyricGlowBeat && lyricGlowStrength > 0
    ? Math.max(win.beatPulse * 1.22, win.beatCam.punch * 0.86 + win.beatCam.radiusKick * 1.85)
    : 0;
  win.stageLyrics.beatGlow += (beatGlowRaw - win.stageLyrics.beatGlow) * (beatGlowRaw > win.stageLyrics.beatGlow ? 0.32 : 0.10);
  if (!isFinite(win.stageLyrics.beatGlow)) win.stageLyrics.beatGlow = 0;
  var skullLyricPreset = !!(win.fx && win.fx.preset === win.SKULL_PRESET_INDEX);
  var sonicLyricPreset = !!(typeof win.SONIC_PRESET_INDEX !== 'undefined' && win.fx && win.fx.preset === win.SONIC_PRESET_INDEX);
  var solarBloom = lyricGlowStrength > 0 ? (0.18 + glowBreath * 0.16 + musicBloom * 0.90 + win.stageLyrics.beatGlow * 1.18 + Math.sin(t * 0.37 + 1.2) * 0.035) * glowDrive : 0;
  if (skullLyricPreset && lyricGlowStrength > 0) {
    solarBloom = (0.035 + glowBreath * 0.030 + musicBloom * 0.11 + Math.pow(Math.max(0, win.stageLyrics.beatGlow), 1.26) * 1.45 + Math.pow(Math.max(0, win.skullBeatFlash || 0), 1.08) * 1.18) * glowDrive;
  }
  solarBloom = Math.max(0, Math.min(1.45, solarBloom));
  win.stageLyrics.highBloom += (solarBloom - win.stageLyrics.highBloom) * (solarBloom > win.stageLyrics.highBloom ? (skullLyricPreset ? 0.22 : 0.075) : (skullLyricPreset ? 0.070 : 0.050));
  if (!isFinite(win.stageLyrics.highBloom)) win.stageLyrics.highBloom = 0;
  win.updateLyricStarRiver(dt);
  var followDrive = win.fx.lyricGlowBeat && lyricGlowStrength > 0 ? Math.min(1.35, win.stageLyrics.beatGlow) : 0;
  var followXTarget = followDrive * (win.beatCam.thetaKick * 34 + win.beatCam.rollKick * 8);
  var followYTarget = followDrive * (win.beatCam.phiKick * 42 - win.beatCam.radiusKick * 0.48);
  var followRollTarget = followDrive * (win.beatCam.rollKick * 22 + win.beatCam.thetaKick * 10);
  win.stageLyrics.glowFollowX += (followXTarget - win.stageLyrics.glowFollowX) * 0.26;
  win.stageLyrics.glowFollowY += (followYTarget - win.stageLyrics.glowFollowY) * 0.24;
  win.stageLyrics.glowFollowRoll += (followRollTarget - win.stageLyrics.glowFollowRoll) * 0.22;
  win.stageLyrics.glowFollowX *= 0.92;
  win.stageLyrics.glowFollowY *= 0.92;
  win.stageLyrics.glowFollowRoll *= 0.90;
  var layoutScale = win.clampRange(Number(win.fx.lyricScale) || 1, 0.35, 1.65);
  var layoutX = win.clampRange(Number(win.fx.lyricOffsetX) || 0, -4.0, 4.0);
  var layoutY = win.clampRange(Number(win.fx.lyricOffsetY) || 0, -2.4, 2.7);
  var layoutZ = win.clampRange(Number(win.fx.lyricOffsetZ) || 0, -3.2, 3.2);
  var layoutTiltX = win.clampRange(Number(win.fx.lyricTiltX) || 0, -84, 84);
  var layoutTiltY = win.clampRange(Number(win.fx.lyricTiltY) || 0, -84, 84);
  var skullMouthLyrics = !!(win.camera && win.fx && win.fx.preset === win.SKULL_PRESET_INDEX && win.skullParticleGroup && win.skullParticleGroup.visible);
  var shelfDetailOpen = !!(win.shelfManager && win.shelfManager.hasOpenContent && win.shelfManager.hasOpenContent());
  var skullShelfDetailOpen = !!(win.fx && win.fx.preset === win.SKULL_PRESET_INDEX && shelfDetailOpen);
  var normalShelfDetailOpen = !!(shelfDetailOpen && !skullShelfDetailOpen);
  var multiLayerLyricsActive = win.normalizeLyricDisplayMode(win.fx && win.fx.lyricDisplayMode) !== 'single' || win.normalizeLyricTranslationMode(win.fx && win.fx.lyricTranslationMode) !== 'off';
  var stageLyricRenderBase = shelfDetailOpen ? 24 : 260;
  win.stageLyrics.group.renderOrder = stageLyricRenderBase;
  var shelfDetailLyricProfile = shelfDetailOpen ? {
    opacity: skullShelfDetailOpen ? 0.30 : 0.38,
    readability: skullShelfDetailOpen ? 0.20 : 0.26,
    bloom: skullShelfDetailOpen ? 0.20 : 0.24,
    glowCap: skullShelfDetailOpen ? 0.050 : 0.070,
    outgoing: skullShelfDetailOpen ? 0.34 : 0.42,
    easeDown: 0.34
  } : {
    opacity: 0.96,
    readability: 0.86,
    bloom: 1,
    glowCap: 1.0,
    outgoing: 1,
    easeDown: 0.16
  };
  var shelfLyricAvoid = win.shouldAvoidStageLyricsForShelf();
  var wallpaperLyricLock = win.shouldUseWallpaperLyricCameraLock();
  var wallpaperShelfLyrics = wallpaperLyricLock && win.shouldDimWallpaperForShelf();
  if (wallpaperLyricLock) {
    layoutScale *= wallpaperShelfLyrics ? 0.60 : 0.84;
    layoutX = win.clampRange(layoutX + (wallpaperShelfLyrics ? -1.34 : 0), -4.0, 4.0);
    layoutY = win.clampRange(layoutY + (wallpaperShelfLyrics ? -0.04 : 0.08), -2.4, 2.7);
    layoutZ = win.clampRange(layoutZ + (wallpaperShelfLyrics ? 1.02 : 1.15), -3.2, 3.2);
  } else if (!skullMouthLyrics && shelfLyricAvoid && win.fx.lyricCameraLock) {
    layoutScale *= 0.72;
    layoutX = win.clampRange(layoutX - 1.36, -4.0, 4.0);
    layoutY = win.clampRange(layoutY + 0.06, -2.4, 2.7);
    layoutZ = win.clampRange(layoutZ + 0.72, -3.2, 3.2);
  } else if (!skullMouthLyrics && win.shouldOffsetLyricsForShelfDetail()) {
    layoutScale *= normalShelfDetailOpen ? 0.56 : 0.70;
    layoutX = win.clampRange(layoutX - (normalShelfDetailOpen ? 1.78 : 1.58), -4.0, 4.0);
    layoutY = win.clampRange(layoutY + (normalShelfDetailOpen ? 0.18 : 0.08), -2.4, 2.7);
    layoutZ = win.clampRange(layoutZ + 0.84, -3.2, 3.2);
  }
  if (skullMouthLyrics) {
    layoutScale *= skullShelfDetailOpen ? 0.52 : (shelfLyricAvoid ? 0.58 : 0.66);
    if (shelfLyricAvoid && !skullShelfDetailOpen) {
      layoutX = win.clampRange(layoutX - 0.36, -4.0, 4.0);
      layoutY = win.clampRange(layoutY + 0.02, -2.4, 2.7);
      layoutZ = win.clampRange(layoutZ + 0.18, -3.2, 3.2);
    }
  }
  if (sonicLyricPreset && !win.fx.lyricCameraLock && !wallpaperLyricLock && !skullMouthLyrics) {
    layoutY = win.clampRange(layoutY - 0.34, -2.4, 2.7);
    layoutZ = win.clampRange(layoutZ + 0.16, -3.2, 3.2);
  }
  var lockBaseDistance = wallpaperShelfLyrics ? 5.58 : 4.85;
  var lockDistance = lockBaseDistance + layoutZ;
  var cameraLockedLyrics = (win.fx.lyricCameraLock || wallpaperLyricLock) && win.camera;
  var skullLyricEdgeGuard = !!(win.fx && win.fx.preset === win.SKULL_PRESET_INDEX && (win.orbit.centerLocked || win.orbit.recentering));
  var lockFit = (cameraLockedLyrics || skullLyricEdgeGuard || skullMouthLyrics) ? win.lyricCameraLockFit(layoutScale, layoutX, layoutY, skullMouthLyrics ? Math.max(2.2, 4.4 + layoutZ) : lockDistance) : 1;
  if (skullMouthLyrics) lockFit = Math.min(lockFit, 1.12);
  if (!isFinite(win.stageLyrics.lockFitScale)) win.stageLyrics.lockFitScale = 1;
  win.stageLyrics.lockFitScale += (lockFit - win.stageLyrics.lockFitScale) * (lockFit < win.stageLyrics.lockFitScale ? 0.18 : 0.10);
  win.stageLyrics.group.scale.setScalar(layoutScale * win.stageLyrics.lockFitScale);
  if (skullMouthLyrics) {
    win.stageLyrics.snapCameraLockFrames = 0;
    win.skullParticleGroup.updateMatrixWorld(true);
    win.skullLyricMouthTarget.copy(win.skullLyricMouthLocal).applyMatrix4(win.skullParticleGroup.matrixWorld);
    win.skullParticleGroup.getWorldQuaternion(win.skullLyricMouthQuat);
    win.skullLyricMouthForward.set(0, 0, 1).applyQuaternion(win.skullLyricMouthQuat);
    win.skullLyricMouthTarget.addScaledVector(win.skullLyricMouthForward, 0.020);
    win.skullLyricReadableQuat.copy(win.skullLyricMouthQuat);
    win.setStageLyricViewBasisFromCameraOrQuaternion(win.skullLyricMouthQuat);
    win.lyricLayoutTarget.copy(win.skullLyricMouthTarget);
    win.applyStageLyricLayoutOffset(win.lyricLayoutTarget, layoutX, layoutY, layoutZ);
    win.stageLyricTargetQuaternion(win.skullLyricReadableQuat, layoutTiltX, layoutTiltY);
    win.stageLyrics.group.userData = win.stageLyrics.group.userData || {};
    if (!win.stageLyrics.group.userData.skullMouthLocked) {
      win.stageLyrics.group.position.copy(win.lyricLayoutTarget);
      win.stageLyrics.group.quaternion.copy(win.lyricTargetQuat);
      win.stageLyrics.group.userData.skullMouthLocked = true;
    } else {
      win.stageLyrics.group.position.lerp(win.lyricLayoutTarget, 0.26);
      win.stageLyrics.group.quaternion.slerp(win.lyricTargetQuat, 0.30);
    }
  } else if (cameraLockedLyrics) {
    if (win.stageLyrics.group.userData) win.stageLyrics.group.userData.skullMouthLocked = false;
    win.setStageLyricViewBasisFromCameraOrQuaternion(null);
    win.lyricLayoutBase.copy(win.camera.position).addScaledVector(win.lyricCameraDir, lockBaseDistance);
    win.lyricCameraTarget.copy(win.lyricLayoutBase);
    win.applyStageLyricLayoutOffset(win.lyricCameraTarget, layoutX, layoutY, layoutZ);
    win.stageLyricTargetQuaternion(win.camera.quaternion, layoutTiltX, layoutTiltY);
    if (win.stageLyrics.snapCameraLockFrames > 0) {
      win.stageLyrics.group.position.copy(win.lyricCameraTarget);
      win.stageLyrics.group.quaternion.copy(win.lyricTargetQuat);
      if (win.stageLyrics.snapCameraLockFrames > 0) win.stageLyrics.snapCameraLockFrames -= 1;
    } else {
      var lockPosEase = wallpaperLyricLock ? (wallpaperShelfLyrics ? 0.42 : 0.34) : 0.24;
      var lockQuatEase = wallpaperLyricLock ? (wallpaperShelfLyrics ? 0.44 : 0.36) : 0.22;
      win.stageLyrics.group.position.lerp(win.lyricCameraTarget, lockPosEase);
      win.stageLyrics.group.quaternion.slerp(win.lyricTargetQuat, lockQuatEase);
    }
  } else {
    if (win.stageLyrics.group.userData) win.stageLyrics.group.userData.skullMouthLocked = false;
    win.stageLyrics.snapCameraLockFrames = 0;
    if (win.particles) {
      win.particles.updateMatrixWorld(true);
      win.particles.getWorldPosition(win.lyricCoverWorldPos);
      win.particles.getWorldQuaternion(win.lyricCoverWorldQuat);
    } else {
      win.lyricCoverWorldPos.set(0, 0, 0);
      win.lyricCoverWorldQuat.identity();
    }
    win.setStageLyricViewBasisFromCameraOrQuaternion(win.lyricCoverWorldQuat);
    win.lyricLayoutBase.copy(win.lyricCoverWorldPos);
    win.lyricLayoutTarget.copy(win.lyricLayoutBase);
    win.applyStageLyricLayoutOffset(win.lyricLayoutTarget, layoutX, layoutY, layoutZ);
    win.stageLyrics.group.position.copy(win.lyricLayoutTarget);
    win.stageLyricTargetQuaternion(win.lyricCoverWorldQuat, layoutTiltX, layoutTiltY);
    win.stageLyrics.group.quaternion.copy(win.lyricTargetQuat);
  }
  function tickMesh(mesh, isCurrent) {
    if (!mesh) return false;
    var holdingForLyricReveal = false;
    if (!isCurrent && mesh.userData && mesh.userData.lyricRevealSuccessor) {
      var revealSuccessor = mesh.userData.lyricRevealSuccessor;
      if (win.stageLyrics.current !== revealSuccessor || !revealSuccessor.parent || stageLyricTrackRevealReady(revealSuccessor)) {
        mesh.userData.lyricRevealSuccessor = null;
        mesh.userData.age = 0;
      } else {
        holdingForLyricReveal = true;
        mesh.userData.age = 0;
      }
    }
    if (!holdingForLyricReveal) mesh.userData.age += dt;
    var a = Math.min(1, mesh.userData.age / (isCurrent ? lyricMotion.enter : lyricMotion.exit));
    a = a * a * (3 - 2 * a);
    var data = mesh.userData.lyric || {};
    if (previewMotionLock) {
      if (!mesh.userData.progressPreviewMotionLocked) {
        mesh.userData.progressPreviewHoldX = Number(mesh.position.x) || 0;
        mesh.userData.progressPreviewHoldY = Number(mesh.position.y) || 0;
        mesh.userData.progressPreviewHoldZ = Number(mesh.position.z) || 0;
        mesh.userData.progressPreviewHoldScale = Number(mesh.scale.x) || 1;
        mesh.userData.progressPreviewHoldRotationZ = Number(mesh.rotation.z) || 0;
        mesh.userData.progressPreviewMotionLocked = true;
      }
      mesh.userData.progressPreviewMotionBlend = 0;
    } else {
      if (mesh.userData.progressPreviewMotionLocked) {
        mesh.userData.progressPreviewMotionLocked = false;
        mesh.userData.progressPreviewMotionBlend = 0;
      }
      if (isFinite(Number(mesh.userData.progressPreviewMotionBlend)) && Number(mesh.userData.progressPreviewMotionBlend) < 1) {
        mesh.userData.progressPreviewMotionBlend = Math.min(1, Number(mesh.userData.progressPreviewMotionBlend) + dt / 0.32);
      } else {
        mesh.userData.progressPreviewMotionBlend = 1;
      }
    }
    var previewMotionBlend = previewMotionLock ? 0 : win.clampRange(Number(mesh.userData.progressPreviewMotionBlend), 0, 1);
    if (isCurrent && data.trackPersistent && data.trackPendingPayload && stageLyricPersistentTargetRowsReady(mesh, data.trackPendingPayload.trackIndex)) {
      commitStageLyricPersistentPendingTarget(mesh);
    }
    var lineStepWorld = win.clampRange(Number(data.lineWorldStep) || lyricMotion.slide, 0.20, 0.94);
    var singleLineSwap = stageLyricUsesSingleLineSwap(mesh);
    var style = mesh.userData.motionStyle || lyricMotion.style;
    var seed = mesh.userData.floatSeed || 0;
    var glitchAmount = !previewMotionLock && style === 'glitch' ? win.clampRange(Number(lyricMotion.glitch) || 0, 0, 1.5) : 0;
    var glitchSlice = style === 'glitch' ? win.clampRange(Number(lyricMotion.glitchSlice) || 0, 0, 1.4) : 0;
    var glitchRate = style === 'glitch' ? win.clampRange(Number(lyricMotion.glitchRate) || 1, 0.45, 2.2) : 1;
    var glitchJitter = style === 'glitch' ? win.clampRange(Number(lyricMotion.glitchJitter) || 0, 0, 1.8) : 0;
    var glitchCameraDrive = 0;
    var glitchPulse = 0;
    if (glitchAmount > 0) {
      var beatShake = win.clampRange(Math.abs(win.beatCam.rollKick) * 1.5 + Math.abs(win.beatCam.thetaKick) * 0.8 + Math.abs(win.beatCam.radiusKick) * 1.25 + win.beatCam.punch * 1.05, 0, 1.35);
      var rawBeatDrive = win.clampRange(Math.max(win.beatPulse * 1.12, win.stageLyrics.beatGlow * 0.86, beatShake) * (0.86 + win.clampRange(Number(win.fx && win.fx.cinemaShake) || 0, 0, 1.8) * 0.10), 0, 1.55);
      var beatFollowDrive = lyricMotion.glitchCameraBind ? rawBeatDrive : 0;
      var rhythmGate = lyricMotion.glitchCameraBind ? win.clampRange((beatFollowDrive - 0.14) / 0.58, 0, 1) : 1;
      glitchCameraDrive = beatFollowDrive;
      if (!isFinite(mesh.userData.glitchNextAt) || mesh.userData.glitchNextAt <= 0) {
        mesh.userData.glitchNextAt = t + (0.09 + Math.random() * 0.34) / (0.62 + glitchRate * 0.42);
      }
      if (lyricMotion.glitchCameraBind && beatFollowDrive > 0.22 && t - (mesh.userData.glitchLastBeatAt || -10) > 0.055) {
        mesh.userData.glitchBurst = Math.max(mesh.userData.glitchBurst || 0, beatFollowDrive * rhythmGate * (0.52 + glitchJitter * 0.18 + Math.random() * 0.58));
        mesh.userData.glitchHold = Math.max(mesh.userData.glitchHold || 0, (0.014 + Math.random() * 0.060) * (0.75 + glitchJitter * 0.20));
        mesh.userData.glitchSeed = Math.random() * 997;
        mesh.userData.glitchLastBeatAt = t;
        mesh.userData.glitchNextAt = Math.min(mesh.userData.glitchNextAt, t + (0.055 + Math.random() * 0.16));
      }
      if (t >= mesh.userData.glitchNextAt) {
        if (!lyricMotion.glitchCameraBind || beatFollowDrive > 0.30) {
          var randomBurst = 0.12 + Math.pow(Math.random(), 0.52) * (lyricMotion.glitchCameraBind ? 0.48 : 0.66);
          randomBurst *= lyricMotion.glitchCameraBind ? rhythmGate : 1;
          mesh.userData.glitchBurst = Math.max(mesh.userData.glitchBurst || 0, randomBurst);
          mesh.userData.glitchHold = Math.max(mesh.userData.glitchHold || 0, (0.010 + Math.random() * 0.076) * (0.80 + glitchJitter * 0.18));
          mesh.userData.glitchSeed = Math.random() * 997;
        }
        mesh.userData.glitchNextAt = t + (lyricMotion.glitchCameraBind ? (0.14 + Math.random() * 0.55) : (0.075 + Math.random() * 0.52)) / (0.58 + glitchRate * 0.46);
      }
      mesh.userData.glitchHold = Math.max(0, (mesh.userData.glitchHold || 0) - dt);
      var decay = mesh.userData.glitchHold > 0 ? Math.pow(0.22, dt) : Math.pow(0.018, dt);
      mesh.userData.glitchBurst = Math.max(0, (mesh.userData.glitchBurst || 0) * decay);
      glitchPulse = win.clampRange(((mesh.userData.glitchBurst || 0) * rhythmGate + beatFollowDrive * (0.16 + glitchJitter * 0.045)) * glitchAmount, 0, 1.95);
    }
    if (data.textMat && data.textMat.uniforms) {
      if (data.textMat.uniforms.uGlitchBurst) data.textMat.uniforms.uGlitchBurst.value = glitchPulse;
      if (data.textMat.uniforms.uGlitchSeed) data.textMat.uniforms.uGlitchSeed.value = mesh.userData.glitchSeed || seed || 0;
    }
    var glitchJitterSeed = mesh.userData.glitchSeed || seed;
    var jitterScale = 0.50 + glitchJitter * 0.62;
    var textJitterX = glitchPulse ? Math.sin(t * (61.0 + glitchRate * 26.0) + glitchJitterSeed) * (0.011 + glitchSlice * 0.023) * (0.65 + glitchPulse * 0.55) * jitterScale : 0;
    var textJitterY = glitchPulse ? Math.cos(t * (37.0 + glitchRate * 15.0) + glitchJitterSeed * 1.7) * (0.003 + glitchSlice * 0.005) * (0.55 + glitchPulse * 0.45) * jitterScale : 0;
    var shownProgress = mesh.userData.shownLyricProgress || 0;
    if (isCurrent && data.textMat && data.textMat.uniforms && data.textMat.uniforms.uProgress) {
      var targetProgress = win.clampRange(Number(mesh.userData.targetLyricProgress) || 0, 0, 1);
      shownProgress = win.clampRange(Number(data.textMat.uniforms.uProgress.value) || 0, 0, 1);
      if (mesh.userData.nativeKaraokeProgress) {
        shownProgress = targetProgress;
      } else {
        var progressDiff = targetProgress - shownProgress;
        var progressEase = Math.abs(progressDiff) > 0.42 ? Math.max(0.52, lyricMotion.progressEase * 1.55) : lyricMotion.progressEase;
        if (mesh.userData.age < 0.16) progressEase = Math.max(progressEase, 0.28);
        shownProgress = win.clampRange(shownProgress + progressDiff * progressEase, 0, 1);
      }
      data.textMat.uniforms.uProgress.value = shownProgress;
      mesh.userData.shownLyricProgress = shownProgress;
    }
    var followMix = isCurrent ? 1.0 : 0.64;
    var glowX = win.stageLyrics.glowFollowX * followMix;
    var glowY = win.stageLyrics.glowFollowY * followMix;
    var glowRoll = win.stageLyrics.glowFollowRoll * followMix;
    if (data.textMesh) {
      data.textMesh.position.x += (textJitterX - data.textMesh.position.x) * (glitchPulse ? 0.74 : 0.22);
      data.textMesh.position.y += (textJitterY - data.textMesh.position.y) * (glitchPulse ? 0.74 : 0.22);
    }
    if (data.readability) {
      data.readability.position.x += (textJitterX * 0.46 - data.readability.position.x) * (glitchPulse ? 0.58 : 0.18);
      data.readability.position.y += (textJitterY * 0.40 - data.readability.position.y) * (glitchPulse ? 0.58 : 0.18);
    }
    if (data.context) {
      data.context.position.x += (textJitterX * 0.28 - data.context.position.x) * (glitchPulse ? 0.44 : 0.12);
    }
    if (data.glow) {
      var glowFollowX = data.glowFrameLocked ? 0.045 : 0.14;
      var glowFollowY = data.glowFrameLocked ? 0.040 : 0.12;
      data.glow.visible = !data.suppressStaticGlow;
      if (!data.suppressStaticGlow) {
        data.glow.position.set(glowX * glowFollowX + textJitterX * 0.32, glowY * glowFollowY + textJitterY * 0.36, -0.006);
        data.glow.rotation.z = glowRoll * 0.30;
      }
    }
    if (data.sun) {
      data.sun.visible = !data.suppressStaticGlow;
      if (!data.suppressStaticGlow) {
        data.sun.position.set(glowX * 0.42, 0.02 + glowY * 0.34, -0.035);
        data.sun.rotation.z = glowRoll * 0.36;
      }
    }
    if (data.sparks) {
      data.sparks.position.set(glowX * 0.24, glowY * 0.22, 0.010);
      data.sparks.rotation.z = glowRoll * 0.22;
    }
    var opacity = 0;
    if (isCurrent) {
      var shelfDetailLyricDim = shelfDetailLyricProfile.bloom;
      var lyricOpacityTarget = shelfDetailLyricProfile.opacity;
      if (!isFinite(Number(data.globalOpacity))) data.globalOpacity = data.textMat && data.textMat.uniforms && data.textMat.uniforms.uOpacity ? Number(data.textMat.uniforms.uOpacity.value) || 0 : 0;
      var currentOpacity = data.globalOpacity;
      var opacityEase = shelfDetailOpen && currentOpacity > lyricOpacityTarget ? shelfDetailLyricProfile.easeDown : 0.16;
      opacity = win.clampRange(currentOpacity + (lyricOpacityTarget - currentOpacity) * opacityEase, 0, 1);
      data.globalOpacity = opacity;
      if (data.textMat) data.textMat.uniforms.uOpacity.value = opacity;
      if (data.readabilityMat) {
        var readabilityTarget = opacity * shelfDetailLyricProfile.readability;
        var readabilityEase = shelfDetailOpen && data.readabilityMat.opacity > readabilityTarget ? 0.28 : 0.16;
        data.readabilityMat.opacity += (readabilityTarget - data.readabilityMat.opacity) * readabilityEase;
      }
      var contextIntro = win.clampRange((mesh.userData.age - 0.04) / 0.48, 0, 1);
      contextIntro = contextIntro * contextIntro * (3 - 2 * contextIntro);
      if (data.contextMat) {
        var contextTarget = opacity * shelfDetailLyricProfile.readability * win.clampRange(0.74 + win.lyricContextOpacityValue() * 0.24, 0.78, 0.98) * contextIntro;
        data.contextMat.opacity += (contextTarget - data.contextMat.opacity) * (contextTarget > data.contextMat.opacity ? 0.11 : 0.075);
        if (data.context) {
          data.context.userData = data.context.userData || {};
          if (previewMotionLock) {
            if (!data.context.userData.progressPreviewMotionLocked) {
              data.context.userData.progressPreviewHoldY = Number(data.context.position.y) || 0;
              data.context.userData.progressPreviewHoldScale = Number(data.context.scale.x) || 1;
              data.context.userData.progressPreviewMotionLocked = true;
            }
            data.context.position.y = data.context.userData.progressPreviewHoldY;
            data.context.scale.setScalar(data.context.userData.progressPreviewHoldScale);
          } else {
            data.context.userData.progressPreviewMotionLocked = false;
            var contextY = ((0.5 - shownProgress) * lyricMotion.contextDrift + (style === 'float' && verticalFloatOn ? Math.sin(t * 0.84 + seed) * 0.016 : 0)) * previewMotionBlend + (mesh.userData.enterDirection || 0) * (1 - a) * lineStepWorld * 0.12;
            var contextScale = 1.0 + (verticalFloatOn ? Math.sin(t * 0.72 + seed) * (style === 'float' ? 0.014 : (style === 'smooth' ? 0.002 : 0.005)) * previewMotionBlend : 0);
            data.context.position.y += (contextY - data.context.position.y) * 0.11;
            data.context.scale.setScalar(previewMotionBlend < 1 ? data.context.scale.x + (contextScale - data.context.scale.x) * 0.06 : contextScale);
          }
        }
      }
      var solar = win.stageLyrics.highBloom * shelfDetailLyricDim;
      var lyricBeatGlow = win.fx.lyricGlowBeat ? win.stageLyrics.beatGlow : 0;
      var currentLineGlow = lyricGlowStrength > 0
        ? Math.min(shelfDetailLyricProfile.glowCap * 1.05, (0.10 + solar * 0.40 + lyricBeatGlow * 0.24 * shelfDetailLyricDim + win.beatPulse * 0.08) * Math.min(2.4, glowDrive) * (lyricMotion.glowLift || 1))
        : 0;
      updateLyricRowLayers(data, {
        opacity: opacity,
        readability: shelfDetailLyricProfile.readability,
        contextIntro: contextIntro,
        shownProgress: shownProgress,
        contextDrift: lyricMotion.contextDrift + Math.abs(lineStepWorld) * 0.030,
        style: style,
        time: t,
        seed: seed,
        jitterX: textJitterX,
        jitterY: textJitterY,
        glitchPulse: glitchPulse,
        targetIndex: data.trackTargetIndex,
        targetLineIndex: data.trackTargetLineIndex,
        targetVirtualIndex: data.trackTargetVirtualIndex,
        rowGlow: currentLineGlow,
        rowGlowBeat: lyricBeatGlow,
        renderBase: stageLyricRenderBase,
        qualityRootPriority: isCurrent ? 0 : 1000,
        deltaTime: dt,
        previewMotionLock: previewMotionLock,
        motionBlend: previewMotionBlend,
        ease: contextIntro < 0.98 ? 0.19 : 0.135
      });
      if (data.textMat && data.textMat.uniforms.uSolar) {
        var solarTarget = win.stageLyrics.highBloom * shelfDetailLyricDim;
        var solarEase = shelfDetailOpen && data.textMat.uniforms.uSolar.value > solarTarget ? 0.26 : 0.12;
        data.textMat.uniforms.uSolar.value += (solarTarget - data.textMat.uniforms.uSolar.value) * solarEase;
      }
      solar = win.stageLyrics.highBloom * shelfDetailLyricDim;
      var warmth = Math.max(0, Math.min(1, solar * 1.10));
      if (data.glowMat) {
        var glowTarget = lyricGlowStrength > 0 ? Math.min(shelfDetailLyricProfile.glowCap, (0.075 + solar * 0.34 + win.stageLyrics.beatGlow * 0.16 * shelfDetailLyricDim) * Math.min(3.0, glowDrive) * (lyricMotion.glowLift || 1)) : 0;
        if (data.suppressStaticGlow) glowTarget = 0;
        data.glowMat.opacity += (glowTarget - data.glowMat.opacity) * (glowTarget > data.glowMat.opacity ? 0.095 : (shelfDetailOpen ? 0.20 : 0.055));
        data.glowMat.color.copy(win.lyricStageGlowThreeColor(win.stageLyrics.palette, '#9cffdf', 0.36)).lerp(win.lyricSunHotColor, warmth);
      }
      if (data.sparkMat) {
        var sparkTarget = lyricGlowStrength > 0 && win.fx.lyricGlowParticles && !shelfDetailOpen ? Math.min(0.42, (0.10 + solar * 0.14 + win.stageLyrics.beatGlow * 0.10) * Math.min(1.6, glowDrive)) : 0;
        var sparkOpacity = win.getLyricSparkOpacity(data);
        sparkOpacity += (sparkTarget - sparkOpacity) * (sparkTarget > sparkOpacity ? 0.13 : (shelfDetailOpen ? 0.22 : 0.075));
        win.setLyricSparkOpacity(data, sparkOpacity);
        var sparkSizeTarget = win.fx.lyricGlowParticles && !shelfDetailOpen ? (0.050 + solar * 0.016 + win.stageLyrics.beatGlow * 0.026 + win.bass * 0.008) : 0.035;
        win.setLyricSparkSize(data, win.getLyricSparkSize(data) + (sparkSizeTarget - win.getLyricSparkSize(data)) * 0.12);
        var sparkColor = win.lyricSunHotColor.clone().lerp(win.lyricSunColor, 0.22 + solar * 0.18);
        win.setLyricSparkColor(data, sparkColor);
      }
      if (data.sunMat) {
        var sunTarget = lyricGlowStrength > 0 && !shelfDetailOpen ? Math.min(0.88, (Math.pow(Math.min(1.35, solar), 1.08) * 0.28 + win.stageLyrics.beatGlow * 0.20) * Math.min(2.4, glowDrive) * (style === 'shine' ? 1.18 : 1)) : 0;
        if (data.suppressStaticGlow) sunTarget = 0;
        data.sunMat.opacity += (sunTarget - data.sunMat.opacity) * (shelfDetailOpen ? 0.18 : 0.055);
        data.sunMat.color.copy(win.lyricSunColor).lerp(win.lyricSunHotColor, solar * 0.55);
      }
      if (data.sun) {
        var sunPulse = solar;
        var beatScale = win.fx.lyricGlowBeat ? win.stageLyrics.beatGlow * 0.24 : 0;
        data.sun.scale.set(0.82 + sunPulse * 0.36 + beatScale + Math.sin(t * 1.6) * sunPulse * 0.018, 0.60 + sunPulse * 0.34 + beatScale * 0.72 + Math.cos(t * 1.25) * sunPulse * 0.020, 1);
        data.sun.rotation.z += Math.sin(t * 0.32 + seed) * 0.010 * sunPulse;
      }
      var breathe = (Math.sin(t * 0.92 + seed) * 0.050 + Math.sin(t * 0.41 + seed * 0.7) * 0.028) * lyricFloatAmp * previewMotionBlend;
      if (previewMotionLock) {
        mesh.position.set(
          Number(mesh.userData.progressPreviewHoldX) || 0,
          Number(mesh.userData.progressPreviewHoldY) || 0,
          Number(mesh.userData.progressPreviewHoldZ) || 0
        );
        mesh.scale.setScalar(Number(mesh.userData.progressPreviewHoldScale) || 1);
        mesh.rotation.z = Number(mesh.userData.progressPreviewHoldRotationZ) || 0;
      } else if (skullMouthLyrics) {
        var mouthMeshY = -0.070 + (Math.sin(t * 0.50 + seed) * 0.018 + Math.sin(t * 1.12 + seed) * 0.006) * previewMotionBlend;
        var mouthMeshZ = 0.018 + Math.cos(t * 0.46 + seed) * 0.007 * previewMotionBlend;
        var mouthMeshScale = 1.08 + a * 0.040 + breathe * 0.12 + win.bass * 0.024 + win.beatPulse * 0.014;
        if (!mesh.userData.skullMouthMeshLocked) {
          mesh.position.set(0, mouthMeshY, mouthMeshZ);
          mesh.userData.skullMouthMeshLocked = true;
        } else {
          mesh.position.x += (0 - mesh.position.x) * 0.18;
          mesh.position.y += (mouthMeshY - mesh.position.y) * 0.16;
          mesh.position.z += (mouthMeshZ - mesh.position.z) * 0.18;
        }
        mesh.scale.setScalar(previewMotionBlend < 1 ? mesh.scale.x + (mouthMeshScale - mesh.scale.x) * 0.06 : mouthMeshScale);
        var mouthRotationTarget = (Math.sin(t * 0.30 + seed) * 0.010 + textJitterX * 0.20 + glitchCameraDrive * glitchAmount * 0.012) * previewMotionBlend;
        mesh.rotation.z = previewMotionBlend < 1 ? mesh.rotation.z + (mouthRotationTarget - mesh.rotation.z) * 0.18 : mouthRotationTarget;
      } else {
        mesh.userData.skullMouthMeshLocked = false;
        var rootScaleTarget = 0.96 + a * 0.055 + breathe + win.bass * 0.038 + win.beatPulse * 0.014;
        mesh.scale.setScalar(previewMotionBlend < 1 ? mesh.scale.x + (rootScaleTarget - mesh.scale.x) * 0.06 : rootScaleTarget);
        if (singleLineSwap) {
          mesh.position.y += ((0.18 + (verticalFloatOn ? (Math.sin(t * 0.55 + seed) * 0.055 + Math.sin(t * 1.35 + seed) * 0.014) * previewMotionBlend : 0)) - mesh.position.y) * 0.075;
          mesh.position.z += ((1.48 + (verticalFloatOn ? Math.cos(t * 0.48 + seed) * 0.080 * previewMotionBlend : 0)) - mesh.position.z) * 0.080;
        } else {
          var enterDir = mesh.userData.enterDirection || 0;
          var enterOffsetY = enterDir * lineStepWorld * (1 - a);
          var progressLift = -shownProgress * 0.026;
          mesh.position.y += ((0.20 + enterOffsetY + progressLift + (verticalFloatOn ? (Math.sin(t * 0.55 + seed) * 0.046 + Math.sin(t * 1.35 + seed) * 0.012) * previewMotionBlend : 0)) - mesh.position.y) * (enterDir ? 0.115 : 0.080);
          mesh.position.z += ((1.48 - Math.abs(enterDir) * 0.045 * (1 - a) + (verticalFloatOn ? Math.cos(t * 0.48 + seed) * 0.070 * previewMotionBlend : 0)) - mesh.position.z) * 0.090;
        }
        var rootRotationTarget = (Math.sin(t * 0.34 + seed) * (style === 'smooth' ? 0.006 : (style === 'float' ? 0.026 : 0.018)) + textJitterX * 0.18 + glitchCameraDrive * glitchAmount * 0.014) * previewMotionBlend;
        mesh.rotation.z = previewMotionBlend < 1 ? mesh.rotation.z + (rootRotationTarget - mesh.rotation.z) * 0.18 : rootRotationTarget;
      }
      if (data.sparks && data.sparkMat) data.sparks.visible = win.fx.lyricGlowParticles || win.getLyricSparkOpacity(data) > 0.015;
      if (data.sparks && data.basePositions) {
        var pos = data.sparks.geometry.attributes.position;
        var arr = pos.array, base = data.basePositions;
        data.sparks.rotation.z += ((win.fx.lyricGlowParticles ? 0.0009 : 0.00025) + win.stageLyrics.beatGlow * 0.0007) * (dt * 60);
        data.sparks.rotation.x = Math.sin(t * 0.12 + seed) * 0.012;
        for (var si = 0; si < arr.length / 3; si++) {
          var s = si * 12.989 + seed;
          var particleBeat = win.fx.lyricGlowParticles ? win.stageLyrics.beatGlow : 0;
          var dustBreath = win.fx.lyricGlowParticles ? (0.62 + 0.38 * Math.sin(t * (0.32 + (si % 7) * 0.025) + s)) : 0.18;
          var drift = win.fx.lyricGlowParticles ? 1 : 0.30;
          arr[si * 3] = base[si * 3] + Math.sin(t * (0.18 + (si % 5) * 0.025) + s) * (0.045 + win.bass * 0.030 + particleBeat * 0.052) * drift + Math.cos(t * 0.11 + s) * 0.018 * dustBreath;
          arr[si * 3 + 1] = base[si * 3 + 1] + Math.cos(t * (0.16 + (si % 6) * 0.024) + s) * (0.042 + win.mid * 0.026 + particleBeat * 0.046) * drift + Math.sin(t * 0.13 + s) * 0.016 * dustBreath;
          arr[si * 3 + 2] = base[si * 3 + 2] + Math.sin(t * (0.24 + (si % 4) * 0.035) + s) * (0.036 + particleBeat * 0.028) * drift;
        }
        pos.needsUpdate = true;
      }
      return true;
    }
    opacity = holdingForLyricReveal
      ? win.clampRange(Number(data.globalOpacity) || shelfDetailLyricProfile.opacity, 0, 1)
      : (1 - a) * 0.72 * shelfDetailLyricProfile.outgoing;
    if (data.textMat) data.textMat.uniforms.uOpacity.value = opacity;
    if (data.readabilityMat) data.readabilityMat.opacity = opacity * (shelfDetailOpen ? shelfDetailLyricProfile.readability : 0.58);
    if (data.contextMat) data.contextMat.opacity = opacity * (shelfDetailOpen ? shelfDetailLyricProfile.readability * 0.72 : win.clampRange(0.46 + win.lyricContextOpacityValue() * 0.26, 0.54, 0.76));
    updateLyricRowLayers(data, {
      opacity: opacity,
      readability: shelfDetailOpen ? shelfDetailLyricProfile.readability : 0.58,
      contextIntro: 1,
      shownProgress: shownProgress,
      contextDrift: lyricMotion.contextDrift * 0.42,
      style: style,
      time: t,
      seed: seed,
      jitterX: textJitterX,
      jitterY: textJitterY,
      glitchPulse: glitchPulse,
      targetIndex: data.trackTargetIndex,
      renderBase: stageLyricRenderBase,
      qualityRootPriority: isCurrent ? 0 : 1000,
      deltaTime: dt,
      previewMotionLock: previewMotionLock,
      motionBlend: previewMotionBlend,
      ease: 0.22
    });
    if (data.textMat && data.textMat.uniforms.uSolar) data.textMat.uniforms.uSolar.value *= shelfDetailOpen ? 0.72 : 0.86;
    if (data.glowMat) data.glowMat.opacity = (!data.suppressStaticGlow && lyricGlowStrength > 0) ? (shelfDetailOpen ? Math.min(shelfDetailLyricProfile.glowCap * 0.40, opacity * 0.05 * lyricGlowStrength) : opacity * 0.08 * lyricGlowStrength) : 0;
    if (data.sparkMat) {
      var outgoingSpark = lyricGlowStrength > 0 && win.fx.lyricGlowParticles && !shelfDetailOpen ? Math.max(opacity * 0.24 * lyricGlowStrength, (1 - a) * 0.18 * lyricGlowStrength) : 0;
      win.setLyricSparkOpacity(data, outgoingSpark);
      win.setLyricSparkSize(data, 0.046 + (1 - a) * 0.020);
    }
    if (data.sunMat) data.sunMat.opacity = (!data.suppressStaticGlow && lyricGlowStrength > 0 && !shelfDetailOpen) ? opacity * 0.08 * lyricGlowStrength : 0;
    if (previewMotionLock) {
      mesh.position.set(
        Number(mesh.userData.progressPreviewHoldX) || 0,
        Number(mesh.userData.progressPreviewHoldY) || 0,
        Number(mesh.userData.progressPreviewHoldZ) || 0
      );
      mesh.scale.setScalar(Number(mesh.userData.progressPreviewHoldScale) || 1);
      mesh.rotation.z = Number(mesh.userData.progressPreviewHoldRotationZ) || 0;
      return true;
    }
    if (holdingForLyricReveal) return true;
    if (singleLineSwap) {
      mesh.position.z -= dt * 0.26;
      mesh.position.y += dt * 0.08;
      mesh.scale.setScalar(0.98 - a * 0.06);
      return a < 1;
    }
    if (!isFinite(mesh.userData.exitStartY)) mesh.userData.exitStartY = mesh.position.y;
    if (!isFinite(mesh.userData.exitStartZ)) mesh.userData.exitStartZ = mesh.position.z;
    var exitDir = mesh.userData.exitDirection || 0;
    mesh.position.y += ((mesh.userData.exitStartY + exitDir * lineStepWorld * 1.02 * a + 0.050 * a) - mesh.position.y) * (lyricMotion.style === 'quick' ? 0.24 : 0.18);
    mesh.position.z += ((mesh.userData.exitStartZ - 0.24 * a) - mesh.position.z) * 0.16;
    mesh.scale.setScalar(0.98 - a * 0.06);
    return a < 1;
  }
  tickMesh(win.stageLyrics.current, true);
  for (var i = win.stageLyrics.outgoing.length - 1; i >= 0; i--) {
    if (!tickMesh(win.stageLyrics.outgoing[i], false)) {
      win.disposeLyricMesh(win.stageLyrics.outgoing[i]);
      win.stageLyrics.outgoing.splice(i, 1);
    }
  }
  if (typeof finalizeLyricQualitySelectionFrame === 'function') finalizeLyricQualitySelectionFrame();
}

function retireCurrentStageLyricForIdle() {
  if (win.stageLyrics.current) {
    win.stageLyrics.current.userData.state = 'out';
    win.stageLyrics.current.userData.age = 0;
    win.stageLyrics.outgoing.push(win.stageLyrics.current);
    win.stageLyrics.current = null;
    win.stageLyrics.currentIdx = -1;
    win.stageLyrics.currentText = '';
    win.stageLyrics.currentDisplayKey = '';
    win.stageLyrics.currentPayload = null;
  }
}

function resetStageLyricResumeFrameGates() {
  var now = stageLyricNowMs();
  if (typeof win.resetFrameGate === 'function' && typeof win.mainFrameGates !== 'undefined' && win.mainFrameGates) {
    win.resetFrameGate(win.mainFrameGates.lyricsParticles, now);
    win.resetFrameGate(win.mainFrameGates.stageLyrics, now);
  }
}

function markStageLyricsPlaybackResume(reason) {
  reason = reason || 'playback-resume';
  S.stageLyricTrackSwitchBootstrapUntil = 0;
  if (win.stageLyrics.current && win.stageLyrics.current.userData) {
    win.stageLyrics.current.userData.state = 'in';
    win.stageLyrics.current.userData.age = Math.max(Number(win.stageLyrics.current.userData.age) || 0, 0.18);
  }
  win.stageLyrics.lastPlaybackResumeReason = reason;
  var canResumeWithoutWarmup = stageLyricCurrentCanResumeWithoutWarmup();
  var currentIsLightweight = stageLyricCurrentUsesLightweightTrack();
  var now = stageLyricNowMs();
  var idx = win.stageLyrics && win.stageLyrics.currentIdx >= 0 ? win.stageLyrics.currentIdx : chooseStageLyricPrewarmIndex();
  var repeatedResume = idx >= 0 && idx === S.stageLyricResumeWarmupLastIndex && now - S.stageLyricResumeWarmupLastAt < 760;
  S.stageLyricResumeWarmupLastAt = now;
  S.stageLyricResumeWarmupLastIndex = idx;
  if (canResumeWithoutWarmup) {
    resetStageLyricResumeFrameGates();
    return;
  }
  if (currentIsLightweight) {
    S.stageLyricResumeUpgradeDeferUntil = Math.max(Number(S.stageLyricResumeUpgradeDeferUntil) || 0, now + 520);
    if (!repeatedResume) requestStageLyricLightweightUpgrade(reason, 520);
  } else if (!repeatedResume) {
    ensureStageLyricPlaybackWarmup(reason, 96);
  }
  scheduleStageLyricSingleLineBootstrapPrewarm(reason || 'playback-resume', 24);
  resetStageLyricResumeFrameGates();
}

function tickLyricsParticles() {
  if (!win.fx.particleLyrics) {
    if (win.stageLyrics.current || win.stageLyrics.currentText || (win.stageLyrics.outgoing && win.stageLyrics.outgoing.length)) clearStageLyrics();
    return;
  }
  var previewingSeek = stageLyricProgressPreviewActive();
  var holdLyricsOnPause = !win.fx || win.fx.lyricPauseHold !== false;
  // 外部播放（Apple Music / Spotify）时，主页面的 audio 元素没有 src、paused 恒 true。
  // 以前这里直接读 audio 的状态，导致 AM 在默认（3D）歌词样式下永远走 retire 分支 ——
  // 只有特殊样式（folia classic/sonnet）能吃上词。播放态统一走 playbackIsPlayingNow()。
  // External playback has no local <audio> source, so the old audio-based gate retired the 3D
  // lyrics for Apple Music entirely; only the folia styles worked.
  var externalAudio = typeof win.playbackUsesExternalAudio === 'function' && win.playbackUsesExternalAudio();
  var isPlayingNow = typeof win.playbackIsPlayingNow === 'function'
    ? win.playbackIsPlayingNow()
    : !!(win.audio && !win.audio.paused && !win.audio.ended);
  var pausedWithTrack = !!(holdLyricsOnPause && win.lyricsLines && win.lyricsLines.length
    && (externalAudio ? !isPlayingNow : (win.audio && win.audio.src && win.audio.paused && !win.audio.ended)));
  if (!win.lyricsLines.length || (!externalAudio && (!win.audio || win.audio.ended))) {
    retireCurrentStageLyricForIdle();
    return;
  }
  if (!isPlayingNow && !previewingSeek) {
    if (pausedWithTrack) {
      if (win.stageLyrics.current && win.stageLyrics.current.userData) {
        win.stageLyrics.current.userData.state = 'in';
        win.stageLyrics.current.userData.age = Math.max(Number(win.stageLyrics.current.userData.age) || 0, 0.18);
      }
      return;
    }
    retireCurrentStageLyricForIdle();
    return;
  }
  var t = stageLyricPlaybackSeconds();
  var lyricT = typeof win.getAdjustedLyricPlaybackTime === 'function' ? win.getAdjustedLyricPlaybackTime(t) : t;
  var newIdx = findStageLyricIndexAtTime(lyricT);
  if (newIdx < 0) {
    var introText = win.currentLyricFallbackText();
    if (!introText) {
      clearStageLyrics();
      return;
    }
    if (win.stageLyrics.currentIdx !== -2 || win.stageLyrics.currentText !== introText) {
      win.stageLyrics.currentIdx = -2;
      win.stageLyrics.transitionLineStep = 0;
      if (previewingSeek && win.stageLyrics.current) {
        if (win.lyricsLines && win.lyricsLines.length) {
          requestStageLyricWarmup('intro-first-line', 100);
          scheduleStageLyricPrewarmForIndex(0, 'intro-first-line', 24);
        }
        return;
      }
      showStageLine(introText);
      if (win.lyricsLines && win.lyricsLines.length) {
        requestStageLyricWarmup('intro-first-line', 140);
        scheduleStageLyricPrewarmForIndex(0, 'intro-first-line', 24);
        if (typeof scheduleStageLyricFullTrackWarmup === 'function') scheduleStageLyricFullTrackWarmup('track-ready', 180);
      }
    }
    if (win.stageLyrics.current) {
      var firstLine = win.lyricsLines[0];
      var introEnd = firstLine && firstLine.t > 0 ? firstLine.t : Math.min((win.audio && win.audio.duration) || 4.8, 4.8);
      var introLine = { t: 0, text: introText, duration: Math.max(0.8, introEnd), charCount: Math.max(1, introText.length), fallback: true };
      win.updateLyricMeshProgress(win.stageLyrics.current, getLyricLineProgress(introLine, null, lyricT));
    }
    return;
  }
  if ((win.stageLyrics.currentIdx < 0 || !win.stageLyrics.current) && stageLyricWarmupPending()) {
    return;
  }
  var displayPayload = null;
  if (newIdx === win.stageLyrics.currentIdx && win.stageLyrics.current && win.stageLyrics.currentPayload) {
    displayPayload = win.stageLyrics.currentPayload;
    upgradeCurrentStageLyricFromPreparedTrack('same-line-upgrade');
  } else {
    displayPayload = buildStageLyricPlaybackPayload(newIdx);
  }
  if (!displayPayload) {
    clearStageLyrics();
    return;
  }
  var displayedNewLine = false;
  if (newIdx !== win.stageLyrics.currentIdx || win.stageLyrics.currentDisplayKey !== displayPayload.key) {
    win.stageLyrics.transitionLineStep = win.stageLyrics.currentIdx >= 0 && newIdx >= 0
      ? win.clampRange(newIdx - win.stageLyrics.currentIdx, -2, 2)
      : 0;
    var displayed = showStageLine(displayPayload, false, { noSyncBuild: true });
    if (!displayed && displayPayload && !displayPayload.trackLightweight && stageLyricMultiLineWarmupLoad()) {
      requestStageLyricDemandPrewarm(displayPayload);
      var lightweightFallback = buildStageLyricDisplayPayload(newIdx, { lightweightTrack: true });
      if (lightweightFallback) {
        displayed = showStageLine(lightweightFallback, false, { noSyncBuild: true });
        if (displayed) {
          displayPayload = lightweightFallback;
          if (typeof scheduleStageLyricFullTrackWarmup === 'function') scheduleStageLyricFullTrackWarmup('lightweight-upgrade', 96);
        }
      }
    }
    if (!displayed) {
      requestStageLyricDemandPrewarm(displayPayload);
      return;
    }
    if (displayPayload.trackLightweight && typeof scheduleStageLyricFullTrackWarmup === 'function') {
      scheduleStageLyricFullTrackWarmup('lightweight-upgrade', 96);
    }
    win.stageLyrics.currentIdx = newIdx;
    displayedNewLine = true;
  }
  if (win.stageLyrics.current) {
    var curLine = win.lyricsLines[newIdx] || { t: lyricT };
    var nextLine = win.lyricsLines[newIdx + 1];
    var progress = getLyricLineProgress(curLine, nextLine, lyricT);
    win.updateLyricMeshProgress(win.stageLyrics.current, progress, { nativeKaraoke: lyricLineHasNativeKaraoke(curLine) });
    if (stageLyricPayloadIsSingleLine(displayPayload) && (displayedNewLine || progress > 0.35)) {
      scheduleStageLyricSingleLineNextPrewarm(newIdx, lyricT, displayedNewLine ? 'single-line-next' : 'single-line-tail');
    }
  }
}

export { clearStageLyrics, markStageLyricsPlaybackResume, refreshCurrentLyricStyle, resetStageLyricResumeFrameGates, retireCurrentStageLyricForIdle, showStageLine, stageLyricUsesSingleLineSwap, tickLyricsParticles, updateStageLyrics3D };
