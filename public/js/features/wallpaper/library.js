// 壁纸引擎库（目录/项目扫描、列表渲染、项目详情、事件绑定、启动恢复）。
//
// 加载库快照并渲染卡片、视口懒加载与手动根目录、项目详情面板、收藏/隐藏/恢复、导入目录/项目、
// 以及首次懒加载时的入口初始化 initializeWallpaperEngineLibrary()（按上次选中记录直接拉起原生壁纸，
// 同时并行扫描库刷新元数据）。


import { W, WALLPAPER_ENGINE_FAVORITE_STORE_KEY, WALLPAPER_ENGINE_HIDDEN_STORE_KEY, WALLPAPER_ENGINE_RENDER_BATCH } from './state.js';
import { cancelWallpaperEngineFirstFrameWait, cancelWallpaperEngineSwitchTimer, cancelWallpaperEngineVideoRetry, clearWallpaperEngineFreezeFrame, stopWallpaperEngineCaptureStream } from './capture.js';
import { handleWallpaperEngineHostBoundsChange, restartWallpaperEngineAfterHostBoundsChange, stopWallpaperEngineNativeSession, wallpaperEngineDesktopApi, wallpaperEngineUsesDesktopHostLifecycle } from './host-session.js';
import { normalizeWallpaperEngineSelection, saveWallpaperEngineIdSet, saveWallpaperEngineSelection } from './persist.js';
import { cancelWallpaperEnginePointerActivity, queueWallpaperEnginePointerActivity } from './pointer-session.js';
import { initializeWallpaperEngineRotation, rotationText, stopWallpaperEngineRotationTimer, toggleWallpaperEngineRotationItem } from './rotation.js';
import { activateWallpaperEngineItem, applyWallpaperEngineBackground, applyWallpaperEngineVisualSettings, clearWallpaperEngineLayerMedia, normalizeWallpaperEngineProject, requestWallpaperEngineVideoPlayback, updateWallpaperEngineEntryUi, wallpaperEngineLibraryText, wallpaperEngineMediaUrl, wallpaperEngineProjectById, wallpaperEngineProjectLabel } from './visuals.js';

const root = typeof window !== 'undefined' ? window : globalThis;

export function wallpaperEngineFilteredProjects() {
  var search = document.getElementById('wallpaper-engine-search');
  var query = String(search && search.value || '').trim().toLowerCase();
  return W.wallpaperEngineProjects.filter(function (item) {
    if (W.hiddenWallpaperEngineIds.has(item.id)) return false;
    if (!query) return true;
    return (item.title + ' ' + item.projectType + ' ' + item.sourceLabel + ' ' + item.workshopId).toLowerCase().indexOf(query) >= 0;
  }).sort(function (a, b) {
    var activeA = W.wallpaperEngineSelection.active && W.wallpaperEngineSelection.id === a.id ? 1 : 0;
    var activeB = W.wallpaperEngineSelection.active && W.wallpaperEngineSelection.id === b.id ? 1 : 0;
    var favA = W.favoriteWallpaperEngineIds.has(a.id) ? 1 : 0;
    var favB = W.favoriteWallpaperEngineIds.has(b.id) ? 1 : 0;
    return activeB - activeA || favB - favA || Number(b.playable) - Number(a.playable) || Number(b.enginePlayable) - Number(a.enginePlayable) || a.title.localeCompare(b.title, 'zh-CN');
  });
}

export function disconnectWallpaperEnginePreviewObserver() {
  if (W.wallpaperEnginePreviewObserver) W.wallpaperEnginePreviewObserver.disconnect();
  W.wallpaperEnginePreviewObserver = null;
}

export function loadWallpaperEnginePreviewsNearViewport() {
  var grid = document.getElementById('wallpaper-engine-grid');
  var modal = document.getElementById('wallpaper-engine-modal');
  if (!grid || (modal && !modal.classList.contains('show'))) return;
  var viewport = grid.getBoundingClientRect();
  grid.querySelectorAll('img[data-src]').forEach(function (image) {
    var rect = image.getBoundingClientRect();
    var nearby = rect.bottom >= viewport.top - 220 && rect.top <= viewport.bottom + 220;
    if (nearby) {
      if (!image.getAttribute('src')) image.src = image.dataset.src || '';
    } else if (image.dataset.animated === '1') {
      image.removeAttribute('src');
      image.classList.remove('loaded');
    }
  });
}

export function extendWallpaperEngineLibraryNearEnd() {
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid || !grid.querySelector('[data-wallpaper-action="load-more"]')) return;
  var remaining = grid.scrollHeight - grid.scrollTop - grid.clientHeight;
  if (remaining > Math.max(280, grid.clientHeight * 0.7)) return;
  W.wallpaperEngineRenderLimit += WALLPAPER_ENGINE_RENDER_BATCH;
  renderWallpaperEngineLibrary(true);
}

export function scheduleWallpaperEnginePreviewViewportUpdate() {
  if (W.wallpaperEnginePreviewObserver) {
    extendWallpaperEngineLibraryNearEnd();
    return;
  }
  if (W.wallpaperEnginePreviewScrollTimer) return;
  W.wallpaperEnginePreviewScrollTimer = setTimeout(function () {
    W.wallpaperEnginePreviewScrollTimer = 0;
    loadWallpaperEnginePreviewsNearViewport();
    extendWallpaperEngineLibraryNearEnd();
  }, 60);
}

export function observeWallpaperEnginePreviews() {
  disconnectWallpaperEnginePreviewObserver();
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid || typeof IntersectionObserver === 'undefined') {
    if (grid) {
      grid.querySelectorAll('img[data-src]').forEach(function (img) {
        img.onload = function () { img.classList.add('loaded'); };
      });
      loadWallpaperEnginePreviewsNearViewport();
    }
    return;
  }
  W.wallpaperEnginePreviewObserver = new IntersectionObserver(function (entries) {
    entries.forEach(function (entry) {
      var img = entry.target;
      if (entry.isIntersecting) {
        if (!img.getAttribute('src')) img.src = img.dataset.src || '';
      } else if (img.dataset.animated === '1') {
        img.removeAttribute('src');
        img.classList.remove('loaded');
      }
    });
  }, { root: grid, rootMargin: '220px 0px', threshold: 0.01 });
  grid.querySelectorAll('img[data-src]').forEach(function (img) {
    img.onload = function () { img.classList.add('loaded'); };
    W.wallpaperEnginePreviewObserver.observe(img);
  });
  loadWallpaperEnginePreviewsNearViewport();
}

export function renderWallpaperEngineManualRoots() {
  var host = document.getElementById('wallpaper-engine-manual-roots');
  if (!host) return;
  var roots = W.wallpaperEngineLibrarySnapshot && Array.isArray(W.wallpaperEngineLibrarySnapshot.manualRoots)
    ? W.wallpaperEngineLibrarySnapshot.manualRoots : [];
  host.innerHTML = roots.map(function (rootItem) {
    return wallpaperEngineLibraryText('we_manual_dir_chip_prefix') + root.escHtml(rootItem.name || wallpaperEngineLibraryText('we_import_dir')) + '</span>' +
      '<button type="button" data-wallpaper-action="remove-root" data-root-id="' + root.escHtml(rootItem.id || '') + wallpaperEngineLibraryText('we_remove_dir_btn_suffix');
  }).join('');
}

export function renderWallpaperEngineLibrary(preserveRenderLimit) {
  var grid = document.getElementById('wallpaper-engine-grid');
  if (!grid) return;
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal && !modal.classList.contains('show')) {
    disconnectWallpaperEnginePreviewObserver();
    return;
  }
  if (!preserveRenderLimit) W.wallpaperEngineRenderLimit = WALLPAPER_ENGINE_RENDER_BATCH;
  disconnectWallpaperEnginePreviewObserver();
  if (W.wallpaperEngineLibraryBusy) {
    grid.innerHTML = wallpaperEngineLibraryText('we_reading_metadata_html');
    return;
  }
  var items = wallpaperEngineFilteredProjects();
  if (!items.length) {
    grid.innerHTML = '<div class="wallpaper-engine-empty">' + (W.wallpaperEngineProjects.length ? wallpaperEngineLibraryText('we_no_filter_match') : wallpaperEngineLibraryText('we_empty_with_import_html')) + '</div>';
    return;
  }
  var visibleItems = items.slice(0, W.wallpaperEngineRenderLimit);
  grid.innerHTML = visibleItems.map(function (item) {
    var favorite = W.favoriteWallpaperEngineIds.has(item.id);
    var active = W.wallpaperEngineSelection.active && W.wallpaperEngineSelection.id === item.id;
    var inRotation = W.wallpaperEngineRotationSet.has(item.id);
    var preview = item.hasPreview ? wallpaperEngineMediaUrl(item, 'preview') : '';
    return '<article class="wallpaper-engine-card' + (favorite ? ' favorite' : '') + (active ? ' active' : '') + '" tabindex="0" role="button" data-wallpaper-id="' + item.id + '">' +
      (preview ? '<img class="wallpaper-engine-card-preview" data-src="' + root.escHtml(preview) + '" data-animated="' + (item.previewAnimated ? '1' : '0') + '" alt="" loading="lazy" decoding="async">' : '<div class="wallpaper-engine-card-placeholder"></div>') +
      '<button class="wallpaper-engine-card-star' + (favorite ? ' active' : '') + '" type="button" data-wallpaper-action="favorite" data-wallpaper-id="' + item.id + '" title="' + (favorite ? wallpaperEngineLibraryText('we_unstar') : wallpaperEngineLibraryText('we_star_and_pin')) + '">' + (favorite ? '★' : '☆') + '</button>' +
      '<button class="wallpaper-engine-card-rotation' + (inRotation ? ' active' : '') + '" type="button" data-wallpaper-action="rotation" data-wallpaper-id="' + item.id + '" title="' + root.escHtml(inRotation ? rotationText('wallpaper_rotation_remove', '从轮换集合移除') : rotationText('wallpaper_rotation_add', '加入轮换集合')) + '">' + (inRotation ? '✓' : '＋') + '</button>' +
      '<button class="wallpaper-engine-card-settings" type="button" data-wallpaper-action="details" data-wallpaper-id="' + item.id + wallpaperEngineLibraryText('we_settings_btn_suffix') +
      '<button class="wallpaper-engine-card-hide" type="button" data-wallpaper-action="hide" data-wallpaper-id="' + item.id + wallpaperEngineLibraryText('we_hide_btn_suffix') +
      '<div class="wallpaper-engine-card-meta">' + root.escHtml(item.title) + '<small>' + root.escHtml(wallpaperEngineProjectLabel(item)) + '</small></div>' +
      '</article>';
  }).join('') + (visibleItems.length < items.length
    ? wallpaperEngineLibraryText('we_load_more_btn_prefix') + visibleItems.length + ' / ' + items.length + '</button>'
    : '');
  observeWallpaperEnginePreviews();
}

export function normalizeWallpaperEngineProjectDetails(details) {
  details = details && typeof details === 'object' ? details : {};
  var id = String(details.id || '').replace(/[^a-f0-9]/gi, '').slice(0, 24);
  if (id.length !== 24) return null;
  var properties = Array.isArray(details.properties) ? details.properties.slice(0, 256).map(function (property) {
    property = property && typeof property === 'object' ? property : {};
    var key = String(property.key || '').replace(/[^a-z0-9_.-]/gi, '').slice(0, 128);
    if (!key) return null;
    var value = property.value;
    if (typeof value !== 'boolean' && typeof value !== 'number' && typeof value !== 'string') value = null;
    if (typeof value === 'string') value = value.replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 512);
    var options = Array.isArray(property.options) ? property.options.slice(0, 64).map(function (option) {
      option = option && typeof option === 'object' ? option : {};
      var optionValue = option.value;
      if (typeof optionValue !== 'boolean' && typeof optionValue !== 'number' && typeof optionValue !== 'string') return null;
      return {
        label: String(option.label || wallpaperEngineLibraryText('we_options')).replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, 160),
        value: optionValue
      };
    }).filter(Boolean) : [];
    return {
      key: key,
      label: String(property.label || key).replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 160) || key,
      type: String(property.type || 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32) || 'unknown',
      value: value,
      options: options,
      audio: property.audio === true,
      autoMuted: property.autoMuted === true
    };
  }).filter(Boolean) : [];
  return {
    id: id,
    title: String(details.title || 'Wallpaper Engine').replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 160) || 'Wallpaper Engine',
    projectType: String(details.projectType || 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32) || 'unknown',
    workshopId: String(details.workshopId || '').replace(/\D/g, '').slice(0, 32),
    propertyCount: Math.max(0, Math.min(256, Number(details.propertyCount) || properties.length)),
    audioPropertyCount: Math.max(0, Math.min(256, Number(details.audioPropertyCount) || 0)),
    mutedAudioPropertyCount: Math.max(0, Math.min(256, Number(details.mutedAudioPropertyCount) || 0)),
    properties: properties
  };
}

export function wallpaperEnginePropertyValueLabel(property) {
  if (property.options && property.options.length) {
    var selected = property.options.find(function (option) { return String(option.value) === String(property.value); });
    if (selected) return selected.label;
  }
  if (typeof property.value === 'boolean') return property.value ? wallpaperEngineLibraryText('feature_state_on', '开启') : wallpaperEngineLibraryText('shelf_off', '关闭');
  if (typeof property.value === 'number') return String(Math.round(property.value * 1000) / 1000);
  if (typeof property.value === 'string' && property.value) return property.value;
  return wallpaperEngineLibraryText('bg_media_unset', '未设置');
}

export function renderWallpaperEngineProjectDetails(details, error) {
  var drawer = document.getElementById('wallpaper-engine-details-drawer');
  var title = document.getElementById('wallpaper-engine-details-title');
  var summary = document.getElementById('wallpaper-engine-details-summary');
  var properties = document.getElementById('wallpaper-engine-details-properties');
  var weButton = document.getElementById('wallpaper-engine-details-we');
  var workshopButton = document.getElementById('wallpaper-engine-details-workshop');
  if (!drawer || !title || !summary || !properties) return;
  drawer.classList.add('show');
  drawer.setAttribute('aria-hidden', 'false');
  if (error) {
    title.textContent = wallpaperEngineLibraryText('we_project_settings');
    summary.textContent = error;
    properties.innerHTML = wallpaperEngineLibraryText('we_cannot_read_settings_html');
    if (weButton) weButton.disabled = true;
    if (workshopButton) workshopButton.disabled = true;
    return;
  }
  if (!details) {
    title.textContent = wallpaperEngineLibraryText('we_reading_settings');
    summary.textContent = wallpaperEngineLibraryText('we_metadata_only');
    properties.innerHTML = wallpaperEngineLibraryText('we_reading_html');
    if (weButton) weButton.disabled = true;
    if (workshopButton) workshopButton.disabled = true;
    return;
  }
  title.textContent = details.title;
  summary.textContent = wallpaperEngineLibraryText('we_read_prefix') + details.propertyCount + wallpaperEngineLibraryText('we_settings_detected') + details.audioPropertyCount +
    wallpaperEngineLibraryText('we_audio_controls_count') + details.mutedAudioPropertyCount + wallpaperEngineLibraryText('we_items_count');
  properties.innerHTML = details.properties.length ? details.properties.map(function (property) {
    var badge = property.audio
      ? '<span class="wallpaper-engine-property-badge' + (property.autoMuted ? '' : ' warning') + '">' + (property.autoMuted ? wallpaperEngineLibraryText('we_mute_on_load') : wallpaperEngineLibraryText('we_audio_related')) + '</span>'
      : '';
    return '<div class="wallpaper-engine-property-row">' +
      '<div class="wallpaper-engine-property-copy"><strong>' + root.escHtml(property.label) + '</strong><small>' +
      root.escHtml(property.key + ' · ' + property.type) + '</small></div>' +
      badge + '<span class="wallpaper-engine-property-value">' + root.escHtml(wallpaperEnginePropertyValueLabel(property)) + '</span></div>';
  }).join('') : wallpaperEngineLibraryText('we_no_user_props_html');
  var canOpen = /^\d{5,32}$/.test(details.workshopId);
  if (weButton) weButton.disabled = !canOpen;
  if (workshopButton) workshopButton.disabled = !canOpen;
}

export async function showWallpaperEngineProjectDetails(id) {
  id = String(id || '');
  var api = wallpaperEngineDesktopApi();
  W.wallpaperEngineProjectDetailsId = id;
  renderWallpaperEngineProjectDetails(null, '');
  if (!api || typeof api.getWallpaperEngineProjectDetails !== 'function') {
    renderWallpaperEngineProjectDetails(null, wallpaperEngineLibraryText('we_settings_unsupported'));
    return;
  }
  try {
    var response = await api.getWallpaperEngineProjectDetails(id);
    if (W.wallpaperEngineProjectDetailsId !== id) return;
    if (!response || response.ok === false) throw new Error(response && response.error || wallpaperEngineLibraryText('we_read_failed'));
    var details = normalizeWallpaperEngineProjectDetails(response);
    if (!details) throw new Error(wallpaperEngineLibraryText('we_settings_invalid'));
    renderWallpaperEngineProjectDetails(details, '');
  } catch (error) {
    if (W.wallpaperEngineProjectDetailsId === id) renderWallpaperEngineProjectDetails(null, error.message || wallpaperEngineLibraryText('we_read_failed'));
  }
}

export function closeWallpaperEngineProjectDetails() {
  W.wallpaperEngineProjectDetailsId = '';
  var drawer = document.getElementById('wallpaper-engine-details-drawer');
  if (drawer) {
    drawer.classList.remove('show');
    drawer.setAttribute('aria-hidden', 'true');
  }
}

export async function launchWallpaperEngineProjectDetails(target) {
  var id = W.wallpaperEngineProjectDetailsId;
  var api = wallpaperEngineDesktopApi();
  if (!id || !api || typeof api.openWallpaperEngineProjectDetails !== 'function') return;
  try {
    var response = await api.openWallpaperEngineProjectDetails(id, target === 'workshop' ? 'workshop' : 'we');
    if (!response || response.ok === false) throw new Error(response && response.error || wallpaperEngineLibraryText('we_open_failed'));
    if (response.opened === 'wallpaper-engine') root.showToast(wallpaperEngineLibraryText('we_located_in_we'));
    else if (response.fallback) root.showToast(wallpaperEngineLibraryText('we_opened_workshop_fallback'));
    else root.showToast(wallpaperEngineLibraryText('we_opened_workshop'));
  } catch (error) {
    root.showToast(error.message === 'WALLPAPER_ENGINE_WORKSHOP_DETAILS_UNAVAILABLE'
      ? wallpaperEngineLibraryText('we_no_workshop_id')
      : (error.message || wallpaperEngineLibraryText('we_cannot_open_detail')));
  }
}

export function scheduleWallpaperEngineLibraryRender() {
  clearTimeout(W.wallpaperEngineSearchRenderTimer);
  W.wallpaperEngineSearchRenderTimer = setTimeout(function () {
    W.wallpaperEngineSearchRenderTimer = 0;
    renderWallpaperEngineLibrary();
  }, 90);
}

export function updateWallpaperEngineLibraryStatus(snapshot, error) {
  var status = document.getElementById('wallpaper-engine-library-status');
  if (!status) return;
  status.classList.toggle('loading', W.wallpaperEngineLibraryBusy);
  if (W.wallpaperEngineLibraryBusy) {
    status.textContent = wallpaperEngineLibraryText('we_recognizing');
  } else if (error) {
    status.textContent = wallpaperEngineLibraryText('we_recognize_failed_prefix') + error;
  } else if (snapshot) {
    var runtimeText = snapshot.runtime && snapshot.runtime.available === false ? wallpaperEngineLibraryText('we_no_engine_body') : '';
    status.textContent = wallpaperEngineLibraryText('we_recognized_prefix') + (snapshot.count || 0) + wallpaperEngineLibraryText('we_project_count_prefix') + (snapshot.dynamicCount || 0) + wallpaperEngineLibraryText('we_media_dynamic_count') +
      (snapshot.enginePlayableCount || 0) + wallpaperEngineLibraryText('we_scene_native_count') + (snapshot.previewOnlyCount || 0) + wallpaperEngineLibraryText('we_safe_preview_count') + (snapshot.elapsedMs || 0) + 'ms' + runtimeText;
  } else {
    status.textContent = wallpaperEngineLibraryText('we_waiting_recognize');
  }
}

export function consumeWallpaperEngineSnapshot(snapshot) {
  W.wallpaperEngineLibrarySnapshot = snapshot || null;
  W.wallpaperEngineMediaToken = /^[a-f0-9]{48}$/i.test(String(snapshot && snapshot.mediaToken || ''))
    ? String(snapshot.mediaToken).toLowerCase() : '';
  W.wallpaperEngineProjects = snapshot && Array.isArray(snapshot.projects)
    ? snapshot.projects.map(normalizeWallpaperEngineProject).filter(Boolean)
    : [];
  renderWallpaperEngineManualRoots();
  updateWallpaperEngineLibraryStatus(snapshot, '');
  renderWallpaperEngineLibrary();
  if (W.wallpaperEngineSelection.active) {
    var selected = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
    if (selected) {
      W.wallpaperEngineSelection = normalizeWallpaperEngineSelection(Object.assign({}, W.wallpaperEngineSelection, {
        title: selected.title,
        kind: W.wallpaperEngineSelection.kind === 'engine' && !selected.enginePlayable ? (selected.playable ? 'media' : 'preview') : W.wallpaperEngineSelection.kind,
        mediaType: W.wallpaperEngineSelection.kind === 'engine' && selected.enginePlayable ? 'video' : (W.wallpaperEngineSelection.kind === 'media' ? selected.mediaType : 'image'),
        mediaAnimated: selected.mediaAnimated,
        projectType: selected.projectType,
        hasPreview: selected.hasPreview,
        previewAnimated: selected.previewAnimated,
        updatedAt: selected.updatedAt
      }));
      saveWallpaperEngineSelection();
    }
  }
}

export async function loadWallpaperEngineLibrary(force, showNotice) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.listWallpaperEngineProjects !== 'function') {
    updateWallpaperEngineLibraryStatus(null, wallpaperEngineLibraryText('we_desktop_only_recognize'));
    if (showNotice) root.showToast(wallpaperEngineLibraryText('we_local_recognize_unsupported'));
    return [];
  }
  if (W.wallpaperEngineLibraryBusy) return W.wallpaperEngineProjects;
  W.wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.listWallpaperEngineProjects({ force: force === true });
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_scan_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    if (showNotice) root.showToast(snapshot.count ? (wallpaperEngineLibraryText('we_recognized_prefix') + snapshot.count + wallpaperEngineLibraryText('we_project_count_suffix')) : wallpaperEngineLibraryText('we_no_projects'));
    return W.wallpaperEngineProjects;
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_scan_failed');
    W.wallpaperEngineProjects = [];
    W.wallpaperEngineLibrarySnapshot = null;
    W.wallpaperEngineMediaToken = '';
    if (showNotice) root.showToast(wallpaperEngineLibraryText('we_recognize_failed'));
    return [];
  } finally {
    W.wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(W.wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

// 打开面板就开始预热：引擎冷启要 3.8~5.3 秒、控制宿主约 1 秒，而用户在这张面板上挑壁纸
// 通常远不止这个时间。延迟 1.2 秒再发，是为了区分「真的在挑」和「顺手点开又关掉」——
// 后者不该因此拉起一个后台引擎。
// Warm on open: an engine cold start is 3.8~5.3 s and the control host ~1 s, while picking a
// wallpaper takes longer than that. The 1.2 s delay separates "actually browsing" from
// "opened and closed it by accident", which must not spawn a background engine.
export function scheduleWallpaperEngineWarmup() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.warmupWallpaperEngineRuntime !== 'function') return;
  clearTimeout(W.wallpaperEngineWarmupTimer);
  W.wallpaperEngineWarmupTimer = setTimeout(function () {
    W.wallpaperEngineWarmupTimer = 0;
    var modal = document.getElementById('wallpaper-engine-modal');
    if (!modal || !modal.classList.contains('show')) return;
    Promise.resolve(api.warmupWallpaperEngineRuntime({
      engine: 'launch',
      silentWindows: root.fx.wallpaperEngineSilentWindows !== false,
    })).catch(function () { });
  }, 1200);
}

export async function openWallpaperEngineLibrary() {
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal) modal.classList.add('show');
  scheduleWallpaperEngineWarmup();
  if (!W.wallpaperEngineLibrarySnapshot) await loadWallpaperEngineLibrary(false, false);
  else renderWallpaperEngineLibrary();
}

export function closeWallpaperEngineLibrary() {
  clearTimeout(W.wallpaperEngineWarmupTimer);
  W.wallpaperEngineWarmupTimer = 0;
  closeWallpaperEngineProjectDetails();
  var modal = document.getElementById('wallpaper-engine-modal');
  if (modal) modal.classList.remove('show');
  clearTimeout(W.wallpaperEngineSearchRenderTimer);
  W.wallpaperEngineSearchRenderTimer = 0;
  clearTimeout(W.wallpaperEnginePreviewScrollTimer);
  W.wallpaperEnginePreviewScrollTimer = 0;
  disconnectWallpaperEnginePreviewObserver();
  document.querySelectorAll('#wallpaper-engine-grid img[data-animated="1"]').forEach(function (image) {
    image.removeAttribute('src');
    image.classList.remove('loaded');
  });
}

export async function refreshWallpaperEngineLibrary() {
  await loadWallpaperEngineLibrary(true, true);
}

export async function chooseWallpaperEngineDirectory() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.chooseWallpaperEngineDirectory !== 'function') {
    root.showToast(wallpaperEngineLibraryText('we_dir_import_unsupported'));
    return;
  }
  if (W.wallpaperEngineLibraryBusy) return;
  W.wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.chooseWallpaperEngineDirectory();
    if (snapshot && snapshot.canceled) return;
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_import_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    root.showToast(wallpaperEngineLibraryText('we_dir_indexed_prefix') + (snapshot.count || 0) + wallpaperEngineLibraryText('we_projects_count'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_import_failed');
    root.showToast(e.message || wallpaperEngineLibraryText('we_dir_import_failed'));
  } finally {
    W.wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(W.wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

export async function chooseWallpaperEngineProjectFile() {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.chooseWallpaperEngineProjectFile !== 'function') {
    root.showToast(wallpaperEngineLibraryText('we_scene_import_unsupported'));
    return;
  }
  if (W.wallpaperEngineLibraryBusy) return;
  W.wallpaperEngineLibraryBusy = true;
  var failure = '';
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  try {
    var snapshot = await api.chooseWallpaperEngineProjectFile();
    if (snapshot && snapshot.canceled) return;
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_import_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    root.showToast(wallpaperEngineLibraryText('we_project_indexed'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_project_import_failed');
    root.showToast(failure);
  } finally {
    W.wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(W.wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

export async function removeWallpaperEngineDirectory(rootId) {
  var api = wallpaperEngineDesktopApi();
  if (!api || typeof api.removeWallpaperEngineDirectory !== 'function') return;
  if (W.wallpaperEngineLibraryBusy) return;
  W.wallpaperEngineLibraryBusy = true;
  updateWallpaperEngineLibraryStatus(null, '');
  renderWallpaperEngineLibrary();
  var failure = '';
  try {
    var snapshot = await api.removeWallpaperEngineDirectory(rootId);
    if (!snapshot || snapshot.ok === false) throw new Error(snapshot && snapshot.error || wallpaperEngineLibraryText('we_remove_failed'));
    consumeWallpaperEngineSnapshot(snapshot);
    root.showToast(wallpaperEngineLibraryText('we_removed_manual_dir'));
  } catch (e) {
    failure = e.message || wallpaperEngineLibraryText('we_dir_remove_failed');
    root.showToast(e.message || wallpaperEngineLibraryText('we_dir_remove_failed'));
  } finally {
    W.wallpaperEngineLibraryBusy = false;
    updateWallpaperEngineLibraryStatus(W.wallpaperEngineLibrarySnapshot, failure);
    renderWallpaperEngineLibrary();
  }
}

export function toggleFavoriteWallpaperEngineItem(id) {
  id = String(id || '');
  if (W.favoriteWallpaperEngineIds.has(id)) W.favoriteWallpaperEngineIds.delete(id);
  else W.favoriteWallpaperEngineIds.add(id);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_FAVORITE_STORE_KEY, W.favoriteWallpaperEngineIds);
  renderWallpaperEngineLibrary();
}

export function hideWallpaperEngineItem(id) {
  id = String(id || '');
  W.hiddenWallpaperEngineIds.add(id);
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY, W.hiddenWallpaperEngineIds);
  renderWallpaperEngineLibrary();
}

export function restoreHiddenWallpaperEngineItems() {
  if (!W.hiddenWallpaperEngineIds.size) {
    root.showToast(wallpaperEngineLibraryText('we_no_hidden'));
    return;
  }
  W.hiddenWallpaperEngineIds.clear();
  saveWallpaperEngineIdSet(WALLPAPER_ENGINE_HIDDEN_STORE_KEY, W.hiddenWallpaperEngineIds);
  renderWallpaperEngineLibrary();
  root.showToast(wallpaperEngineLibraryText('we_restored_all_hidden'));
}

export function bindWallpaperEngineLibraryEvents() {
  var desktopApi = wallpaperEngineDesktopApi();
  if (!W.wallpaperEngineHostBoundsUnsubscribe && desktopApi && typeof desktopApi.onWallpaperEngineHostBoundsChanged === 'function') {
    W.wallpaperEngineHostBoundsUnsubscribe = desktopApi.onWallpaperEngineHostBoundsChanged(function (payload) {
      handleWallpaperEngineHostBoundsChange(payload || {});
    });
  }
  var grid = document.getElementById('wallpaper-engine-grid');
  if (grid && !grid._wallpaperEngineBound) {
    grid._wallpaperEngineBound = true;
    grid.addEventListener('scroll', scheduleWallpaperEnginePreviewViewportUpdate, { passive: true });
    grid.addEventListener('click', function (event) {
      var action = event.target && event.target.closest ? event.target.closest('[data-wallpaper-action]') : null;
      if (action) {
        event.preventDefault();
        event.stopPropagation();
        var actionName = action.getAttribute('data-wallpaper-action');
        var id = action.getAttribute('data-wallpaper-id');
        if (actionName === 'favorite') toggleFavoriteWallpaperEngineItem(id);
        else if (actionName === 'rotation') toggleWallpaperEngineRotationItem(id);
        else if (actionName === 'hide') hideWallpaperEngineItem(id);
        else if (actionName === 'details') showWallpaperEngineProjectDetails(id);
        else if (actionName === 'load-more') {
          W.wallpaperEngineRenderLimit += WALLPAPER_ENGINE_RENDER_BATCH;
          renderWallpaperEngineLibrary(true);
        }
        return;
      }
      var card = event.target && event.target.closest ? event.target.closest('[data-wallpaper-id]') : null;
      if (card) activateWallpaperEngineItem(card.getAttribute('data-wallpaper-id'));
    });
    grid.addEventListener('keydown', function (event) {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.target && event.target.closest && event.target.closest('[data-wallpaper-action]')) return;
      var card = event.target && event.target.closest ? event.target.closest('.wallpaper-engine-card[data-wallpaper-id]') : null;
      if (!card || event.target !== card) return;
      event.preventDefault();
      activateWallpaperEngineItem(card.getAttribute('data-wallpaper-id'));
    });
  }
  var roots = document.getElementById('wallpaper-engine-manual-roots');
  if (roots && !roots._wallpaperEngineBound) {
    roots._wallpaperEngineBound = true;
    roots.addEventListener('click', function (event) {
      var button = event.target && event.target.closest ? event.target.closest('[data-wallpaper-action="remove-root"]') : null;
      if (button) removeWallpaperEngineDirectory(button.getAttribute('data-root-id'));
    });
  }
  if (!document._wallpaperEngineKeyBound) {
    document._wallpaperEngineKeyBound = true;
    document.addEventListener('pointermove', queueWallpaperEnginePointerActivity, { passive: true, capture: true });
    document.addEventListener('mousemove', queueWallpaperEnginePointerActivity, { passive: true, capture: true });
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape') {
        var drawer = document.getElementById('wallpaper-engine-details-drawer');
        if (drawer && drawer.classList.contains('show')) closeWallpaperEngineProjectDetails();
        else closeWallpaperEngineLibrary();
      }
    });
    document.addEventListener('visibilitychange', function () {
      var video = document.getElementById('wallpaper-engine-video');
      if (!W.wallpaperEngineSelection.active) return;
      var item = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
      if (W.wallpaperEngineSelection.kind === 'engine') {
        if (W.wallpaperEngineDesktopPreviewActive) return;
        if (wallpaperEngineUsesDesktopHostLifecycle()) {
          if (!document.hidden && item && W.wallpaperEngineHostBoundsPreparing) {
            W.wallpaperEngineHostBoundsPreparing = false;
            restartWallpaperEngineAfterHostBoundsChange();
          }
          return;
        }
        if (document.hidden) {
          // 最小化时主进程保留原生表面，这里拆台会把它停掉。跳过本次拆台，等恢复时由
          // 'resident' 阶段重新认领。
          if (W.wallpaperEngineHostResidentHold) {
            W.wallpaperEngineHostResidentHold = false;
            return;
          }
          var hiddenSessionId = String(W.wallpaperEngineNativeSessionId || '');
          window.__mineradioPrepareWallpaperEngineHostBoundsChange(hiddenSessionId, 'document-hidden');
          // 传具体会话 id 而不是省略参数：省略会退化成 all=true，主进程就无法把这次拆台与
          // 最小化保留现场区分开（见主进程的 stop-scene 保留分支）。
          stopWallpaperEngineNativeSession(hiddenSessionId);
        } else {
          // 窗口重新可见：hold 标记必须清掉，否则它会粘到下一次真正的最小化上。
          W.wallpaperEngineHostResidentHold = false;
          if (item && W.wallpaperEngineHostBoundsPreparing) {
            W.wallpaperEngineHostBoundsPreparing = false;
            restartWallpaperEngineAfterHostBoundsChange();
          }
        }
        return;
      }
      if (W.wallpaperEngineSelection.mediaType === 'video') {
        if (!video) return;
        if (document.hidden) {
          cancelWallpaperEngineVideoRetry();
          try { video.pause(); } catch (e) { }
        } else if (document.body.classList.contains('wallpaper-engine-active')) {
          var token = W.wallpaperEngineLayerToken;
          requestWallpaperEngineVideoPlayback(video, item, 'media', token, false, 0);
        }
        return;
      }
      var animatedImage = W.wallpaperEngineSelection.kind === 'preview'
        ? W.wallpaperEngineSelection.previewAnimated : W.wallpaperEngineSelection.mediaAnimated;
      if (!animatedImage || !item) return;
      if (document.hidden) {
        ++W.wallpaperEngineLayerToken;
        clearWallpaperEngineLayerMedia(0);
      } else {
        applyWallpaperEngineBackground(item, true);
      }
    });
    window.addEventListener('pagehide', function () {
      if (typeof W.wallpaperEngineHostBoundsUnsubscribe === 'function') {
        try { W.wallpaperEngineHostBoundsUnsubscribe(); } catch (e) { }
        W.wallpaperEngineHostBoundsUnsubscribe = null;
      }
      cancelWallpaperEngineSwitchTimer();
      cancelWallpaperEngineVideoRetry();
      cancelWallpaperEngineFirstFrameWait();
      cancelWallpaperEnginePointerActivity();
      stopWallpaperEngineRotationTimer();
      ++W.wallpaperEngineLayerToken;
      stopWallpaperEngineCaptureStream();
      clearWallpaperEngineFreezeFrame(true);
    });
  }
}

// 冷启动恢复用的最小条目：保存的选中记录本身就够拉起原生壁纸——Rust 侧有「上一张壁纸」
// 缓存时不需要先完成库扫描；扫描回来后只用真实条目刷新标题/元数据，不重复启动。
// Minimal item for a cold restore: the saved selection alone is enough to start the native
// wallpaper (Rust reuses its last-wallpaper cache without a library scan); the scan afterwards
// only refreshes metadata and never starts the engine twice.
export function wallpaperEngineSelectionRestoreItem(selection) {
  // 只对「引擎场景」做免扫描首启：Rust 侧 last-wallpaper 缓存按 id 还原完整目标；
  // 直接媒体/预览依赖扫描后的 URL 元数据，仍走扫描完成后的原路径。
  // Only engine scenes can start from the cached target by id; direct media and previews need
  // URL metadata from the scan, so they keep the original after-scan path.
  if (!selection || !selection.id || selection.kind !== 'engine') return null;
  var known = wallpaperEngineProjectById(selection.id);
  if (known) return known;
  var projectType = selection.projectType || 'scene';
  var mediaType = selection.mediaType === 'video' || selection.mediaType === 'image'
    ? selection.mediaType
    : 'video';
  return normalizeWallpaperEngineProject({
    id: selection.id,
    title: selection.title || '',
    projectType: projectType,
    mediaType: mediaType,
    mediaAnimated: selection.mediaAnimated === true,
    playable: false,
    enginePlayable: projectType === 'scene',
    nativeVideoPlayable: mediaType === 'video',
    hasPreview: selection.hasPreview === true,
    previewAnimated: selection.previewAnimated === true,
    updatedAt: selection.updatedAt || 0
  });
}

export function initializeWallpaperEngineLibrary() {
  bindWallpaperEngineLibraryEvents();
  applyWallpaperEngineVisualSettings(false);
  updateWallpaperEngineEntryUi();
  try { initializeWallpaperEngineRotation(); } catch (error) { }
  if (!W.wallpaperEngineSelection.active) return;
  var restoredId = W.wallpaperEngineSelection.id;
  // 先用记住的选择直接拉起（命中缓存时不等库扫描）；扫描与启动并行，扫描回来只刷新元数据；
  // 只有首次没能拉起（缓存未命中、库也还没就绪，或首次启动返回失败）时才用扫描结果补一次。
  // Start straight from the remembered selection (a cache hit does not wait for the scan); the
  // scan runs in parallel and only refreshes metadata; retry once with scanned metadata only when
  // the first attempt did not start anything.
  var firstAttemptStarted = false;
  var restoreItem = wallpaperEngineSelectionRestoreItem(W.wallpaperEngineSelection);
  if (restoreItem) firstAttemptStarted = applyWallpaperEngineBackground(restoreItem, true) === true;
  setTimeout(function () {
    loadWallpaperEngineLibrary(false, false).then(function () {
      var item = wallpaperEngineProjectById(W.wallpaperEngineSelection.id);
      if (!W.wallpaperEngineSelection.active || W.wallpaperEngineSelection.id !== restoredId) return;
      if (!item) {
        W.wallpaperEngineRuntimeError = wallpaperEngineLibraryText('we_project_offline');
        updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_offline_showing_original'));
        return;
      }
      if (firstAttemptStarted) {
        updateWallpaperEngineEntryUi();
        return;
      }
      if (applyWallpaperEngineBackground(item, true) === false) {
        W.wallpaperEngineRuntimeError = wallpaperEngineLibraryText('we_project_offline');
        updateWallpaperEngineEntryUi(wallpaperEngineLibraryText('we_offline_showing_original'));
      }
    });
  }, 120);
}
