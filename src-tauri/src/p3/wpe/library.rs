//! Wallpaper Engine 项目发现、索引、曲库与用户属性分析（从 `p3/wpe.rs` 拆出）。
//!
//! 这里保留原实现的全部行为与数据结构；依赖父模块的通用 helper 与常量。

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use serde_json::{json, Value};

use super::*;

#[derive(Clone)]
pub(super) struct Source {
    pub(super) root: String,
    pub(super) kind: &'static str,
    pub(super) label: &'static str,
    pub(super) direct: bool,
}

pub(super) fn direct_project_directories(container: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(container) else {
        return out;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if fs::metadata(&path)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
            {
                Some(path.to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();
    names.sort();
    for dir in names {
        if is_file(&format!("{dir}\\project.json")) {
            out.push(dir);
        }
    }
    out
}

pub(super) fn scan_skip_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.') || matches!(lower.as_str(), "node_modules" | "cache" | "temp" | "tmp")
}

/// 手动导入目录：自身有 project.json 就当项目；否则在已知容器里找；再否则从 root
/// 起深度 ≤2 的 BFS（`wallpaper-engine-library.js` 的 `manualProjectDirectories`）。
pub(super) fn manual_project_directories(root: &str) -> Vec<String> {
    let normalized = normalize_absolute_path(root);
    if normalized.is_empty() || !is_directory(&normalized) {
        return Vec::new();
    }
    if is_file(&format!("{normalized}\\project.json")) {
        return vec![normalized];
    }
    let mut known = Vec::new();
    for container in known_wallpaper_containers(&normalized) {
        if is_directory(&container) {
            known.extend(direct_project_directories(&container));
        }
    }
    if !known.is_empty() {
        return known;
    }
    let mut output = Vec::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((normalized, 0));
    let mut visited = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if visited >= MAX_MANUAL_SCAN_DIRS {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(String, bool)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = fs::metadata(entry.path())
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
            children.push((name, is_dir));
        }
        // JS 的 MAX_MANUAL_SCAN_DIRS 砍的是“读到的目录项总数”，不是入队次数。
        visited += children.len();
        for (name, is_dir) in children {
            if !is_dir || scan_skip_name(&name) {
                continue;
            }
            let child = format!("{dir}\\{name}");
            if is_file(&format!("{child}\\project.json")) {
                output.push(child);
            } else if depth < 2 {
                queue.push_back((child, depth + 1));
            }
            if visited >= MAX_MANUAL_SCAN_DIRS {
                break;
            }
        }
    }
    output
}

pub(super) fn discover_sources(config: &LibraryConfig) -> Vec<Source> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for root in discover_steam_libraries() {
        for container in known_wallpaper_containers(&root) {
            if !is_directory(&container) {
                continue;
            }
            if !seen.insert(path_key(&container)) {
                continue;
            }
            let workshop = container
                .to_ascii_lowercase()
                .contains("\\workshop\\content");
            sources.push(Source {
                root: container,
                kind: if workshop { "workshop" } else { "local" },
                label: if workshop {
                    "Steam 创意工坊"
                } else {
                    "Wallpaper Engine 本地项目"
                },
                direct: true,
            });
        }
    }
    for root in &config.manual_roots {
        let normalized = normalize_absolute_path(root);
        if normalized.is_empty() || !is_directory(&normalized) {
            continue;
        }
        if !seen.insert(path_key(&normalized)) {
            continue;
        }
        sources.push(Source {
            root: normalized,
            kind: "imported",
            label: "手动导入",
            direct: false,
        });
    }
    sources
}

pub(super) struct ProjectManifest {
    pub(super) value: Value,
    pub(super) file: String,
    pub(super) updated_at: u64,
    pub(super) root_real: String,
}

pub(super) fn read_project_manifest(root: &str) -> Option<ProjectManifest> {
    let root_real = fs::canonicalize(root).ok()?.to_string_lossy().to_string();
    let file = Path::new(&root_real).join("project.json");
    let meta = fs::metadata(&file).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let bytes = fs::read(&file).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = serde_json::from_str(strip_bom(&text)).ok()?;
    if !value.is_object() {
        return None;
    }
    let updated_at = mtime_ms(&meta);
    Some(ProjectManifest {
        value,
        file: file.to_string_lossy().to_string(),
        updated_at,
        root_real,
    })
}

pub(super) fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&ext)
}

pub(super) fn is_video_ext(ext: &str) -> bool {
    VIDEO_EXTENSIONS.contains(&ext)
}

pub(super) fn is_scene_ext(ext: &str) -> bool {
    ext == "pkg" || ext == "pak"
}

/// 场景包扩展名允许集合（`SCENE_PACKAGE_EXTENSIONS`）。
pub(super) fn is_scene_package_path(path: &str) -> bool {
    is_scene_ext(&ext_lower(path))
}

#[derive(Clone, Copy)]
pub(super) enum MediaKind {
    Any,
    Image,
    Package,
}

impl MediaKind {
    fn allows(&self, ext: &str) -> bool {
        match self {
            MediaKind::Image => is_image_ext(ext),
            MediaKind::Any => is_image_ext(ext) || is_video_ext(ext),
            MediaKind::Package => is_scene_ext(ext),
        }
    }
}

/// JS `resolveProjectFile`：禁止绝对路径/盘符/上行，扩展名白名单，realpath 必须仍在项目内。
pub(super) fn resolve_project_file(root: &str, relative: &str, kind: MediaKind) -> String {
    let rel = relative.trim().replace('/', "\\");
    if rel.is_empty() || rel.contains('\0') {
        return String::new();
    }
    let path = Path::new(&rel);
    if path.is_absolute() || rel.contains(':') {
        return String::new();
    }
    let joined = Path::new(root).join(&rel);
    let absolute = match std::path::absolute(&joined) {
        Ok(path) => path,
        Err(_) => return String::new(),
    };
    if !is_path_inside(root, &absolute) {
        return String::new();
    }
    let ext = ext_lower(&absolute.to_string_lossy());
    if !kind.allows(&ext) {
        return String::new();
    }
    if !is_file(&absolute.to_string_lossy()) {
        return String::new();
    }
    if !is_path_inside(root, &absolute) {
        return String::new();
    }
    absolute.to_string_lossy().to_string()
}

pub(super) fn first_project_file(root: &str, candidates: &[String], kind: MediaKind) -> String {
    for candidate in candidates {
        let resolved = resolve_project_file(root, candidate, kind);
        if !resolved.is_empty() {
            return resolved;
        }
    }
    String::new()
}

pub(super) fn is_pkgv(header: &[u8]) -> bool {
    header.len() >= 8
        && &header[..4] == b"PKGV"
        && header[4..8].iter().all(|byte| byte.is_ascii_digit())
}

/// JS `validateScenePackage`：扩展名 + 12 字节头里 `PKGV` + 4 位版本号（偏移 0 或 4）。
pub(super) fn validate_scene_package(path: &str) -> String {
    if !is_file(path) || !is_scene_package_path(path) {
        return String::new();
    }
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err() {
        return String::new();
    }
    if is_pkgv(&header[0..8]) || is_pkgv(&header[4..12]) {
        path.to_string()
    } else {
        String::new()
    }
}

pub(super) fn media_type_of(path: &str) -> &'static str {
    let ext = ext_lower(path);
    if is_video_ext(&ext) {
        "video"
    } else if is_image_ext(&ext) {
        "image"
    } else {
        ""
    }
}

pub(super) fn derive_workshop_id(manifest: &Value, root: &str, source_kind: &str) -> String {
    for key in [
        "workshopid",
        "workshopId",
        "publishedfileid",
        "publishedFileId",
    ] {
        if let Some(value) = manifest.get(key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if is_workshop_id(trimmed) {
                return trimmed.to_string();
            }
        }
    }
    for key in ["workshopurl", "workshopUrl", "url"] {
        if let Some(value) = manifest.get(key).and_then(Value::as_str) {
            if let Some(id) = extract_workshop_id_from_url(value) {
                return id;
            }
        }
    }
    if source_kind == "workshop" {
        let name = file_name(root);
        if is_workshop_id(&name) {
            return name;
        }
    }
    String::new()
}

/// `(?:[?&]id=|\/filedetails\/?)(\d{5,32})` 的简单版。
pub(super) fn extract_workshop_id_from_url(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    for marker in ["/filedetails/", "&id=", "?id="] {
        if let Some(position) = lower.find(marker) {
            let rest = &url[position + marker.len()..];
            let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            if is_workshop_id(&digits) {
                return Some(digits);
            }
        }
    }
    None
}

pub(super) fn safe_project_type(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

// ---------------------------------------------------------------------------
// 索引记录 / 快照
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(super) struct Record {
    pub(super) item: Value,
    pub(super) id: String,
    pub(super) title: String,
    pub(super) project_root: String,
    pub(super) media: String,
    /// 预览图相对绝对路径（与 JS `record.preview` 对齐；协议 `preview` 用它）
    pub(super) preview: String,
    pub(super) mime: &'static str,
    pub(super) scene_package: String,
    pub(super) workshop_id: String,
}

#[derive(Default)]
pub(super) struct LibraryConfig {
    pub(super) manual_roots: Vec<String>,
    pub(super) manual_files: Vec<String>,
}

pub(super) fn library_config_path() -> PathBuf {
    crate::storage::data_root_or_temp().join(CONFIG_FILE)
}

pub(super) fn load_library_config(path: &Path) -> LibraryConfig {
    let Some(text) = read_text_file(&path.to_string_lossy(), 4 * 1024 * 1024) else {
        return LibraryConfig::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return LibraryConfig::default();
    };
    let roots = value
        .get("manualRoots")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_absolute_path)
                .filter(|entry| !entry.is_empty())
                .take(MAX_MANUAL_ROOTS)
                .collect()
        })
        .unwrap_or_default();
    let files = value
        .get("manualProjectFiles")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_absolute_path)
                .filter(|entry| !entry.is_empty())
                .take(MAX_MANUAL_FILES)
                .collect()
        })
        .unwrap_or_default();
    LibraryConfig {
        manual_roots: roots,
        manual_files: files,
    }
}

pub(super) fn save_library_config(path: &Path, config: &LibraryConfig) {
    let value = json!({
        "version": 2,
        "manualRoots": config.manual_roots,
        "manualProjectFiles": config.manual_files,
    });
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temporary = path.with_extension("json.tmp");
    if fs::write(&temporary, text.as_bytes()).is_ok() && fs::rename(&temporary, path).is_ok() {
        return;
    }
    let _ = fs::write(path, text.as_bytes());
    let _ = fs::remove_file(&temporary);
}

pub(super) struct LibraryBook {
    pub(super) records: Vec<Record>,
    pub(super) by_id: HashMap<String, usize>,
    pub(super) snapshot: Value,
    pub(super) scanned_at: Instant,
}

pub(super) struct LibraryStore {
    pub(super) config: LibraryConfig,
    pub(super) snapshot: Option<LibraryBook>,
}

pub(super) static LIBRARY_STORE: OnceLock<Mutex<LibraryStore>> = OnceLock::new();

pub(super) fn library_store() -> &'static Mutex<LibraryStore> {
    LIBRARY_STORE.get_or_init(|| {
        Mutex::new(LibraryStore {
            config: load_library_config(&library_config_path()),
            snapshot: None,
        })
    })
}

pub(super) fn lock_library() -> MutexGuard<'static, LibraryStore> {
    library_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn manual_roots_json(config: &LibraryConfig) -> Vec<Value> {
    config
        .manual_roots
        .iter()
        .map(|root| {
            let name = file_name(root);
            let name = if name.is_empty() {
                if root.is_empty() {
                    "导入目录".to_string()
                } else {
                    root.clone()
                }
            } else {
                name
            };
            json!({ "id": opaque_id(root), "name": name })
        })
        .collect()
}

pub(super) fn index_project(
    root: &str,
    source: &Source,
    scene_package_override: &str,
) -> Option<Record> {
    let manifest = read_project_manifest(root)?;
    let project_root = manifest.root_real.clone();
    let declared_file = value_str(&manifest.value, "file");
    let direct_ext = ext_lower(&declared_file);
    let declared_type = manifest
        .value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let mut project_type = if !declared_type.is_empty() {
        declared_type.clone()
    } else if is_scene_ext(&direct_ext) {
        "scene".to_string()
    } else {
        String::new()
    };
    let inferred_media = if is_video_ext(&direct_ext) {
        "video"
    } else if is_image_ext(&direct_ext) {
        "image"
    } else {
        ""
    };
    let allow_direct_media = project_type == "video"
        || project_type == "image"
        || (project_type.is_empty() && !inferred_media.is_empty());
    let mut media = String::new();
    if allow_direct_media {
        media = first_project_file(
            &project_root,
            std::slice::from_ref(&declared_file),
            MediaKind::Any,
        );
    }
    let mut scene_package = String::new();
    if !allow_direct_media {
        let mut candidates = Vec::new();
        if !scene_package_override.trim().is_empty() {
            let relative_override = Path::new(scene_package_override)
                .strip_prefix(Path::new(&project_root))
                .map(|rest| rest.to_string_lossy().to_string())
                .unwrap_or_else(|_| scene_package_override.to_string());
            candidates.push(relative_override);
        }
        if is_scene_ext(&direct_ext) {
            candidates.push(declared_file.clone());
        }
        candidates.push("scene.pkg".to_string());
        candidates.push("scene.pak".to_string());
        for candidate in candidates {
            let resolved = resolve_project_file(&project_root, &candidate, MediaKind::Package);
            if resolved.is_empty() {
                continue;
            }
            let validated = validate_scene_package(&resolved);
            if !validated.is_empty() {
                scene_package = validated;
                break;
            }
        }
        if !scene_package.is_empty() && project_type != "scene" {
            project_type = "scene".to_string();
        }
    }
    let preview = first_project_file(
        &project_root,
        &[
            "preview".to_string(),
            "cover".to_string(),
            "poster".to_string(),
            "preview.jpg".to_string(),
            "preview.jpeg".to_string(),
            "preview.png".to_string(),
            "preview.webp".to_string(),
            "preview.gif".to_string(),
            "cover.jpg".to_string(),
            "cover.png".to_string(),
            "cover.webp".to_string(),
            "cover.gif".to_string(),
        ],
        MediaKind::Image,
    );
    if media.is_empty() && preview.is_empty() && scene_package.is_empty() {
        return None;
    }
    let analysis = if project_type == "scene" {
        analyze_scene_properties(&manifest.value)
    } else {
        PropertyAnalysis::default()
    };
    let workshop_id = derive_workshop_id(&manifest.value, &project_root, source.kind);
    let title = sanitize_text(
        manifest.value.get("title").and_then(Value::as_str),
        &file_name(&project_root),
    );
    let media_type = media_type_of(&media);
    let media_animated = ext_lower(&media) == "gif";
    let preview_animated = ext_lower(&preview) == "gif";
    let playable = !media.is_empty();
    let engine_playable = !scene_package.is_empty();
    let native_video_playable = media_type == "video" && declared_type == "video";
    let preview_only = !playable && !engine_playable;
    let id = opaque_id(&project_root);
    let safety_mode = if playable {
        "direct-media"
    } else if engine_playable {
        "native-engine"
    } else {
        "preview-only"
    };
    let item = json!({
        "id": id,
        "title": title,
        "projectType": match project_type.as_str() {
            "scene" => "scene",
            "video" => "video",
            "image" => "image",
            _ if !media_type.is_empty() => media_type,
            _ => "unknown",
        },
        "mediaType": media_type,
        "mediaAnimated": media_animated,
        "playable": playable,
        "enginePlayable": engine_playable,
        "nativeVideoPlayable": native_video_playable,
        "previewOnly": preview_only,
        "hasPreview": !preview.is_empty(),
        "previewAnimated": preview_animated,
        "source": source.kind,
        "sourceLabel": source.label,
        "workshopId": workshop_id,
        "propertyCount": analysis.property_count,
        "audioPropertyCount": analysis.audio_count,
        "mutedAudioPropertyCount": analysis.muted_count,
        "updatedAt": manifest.updated_at,
        "safetyMode": safety_mode,
    });
    Some(Record {
        item,
        id,
        title,
        project_root,
        media,
        preview,
        mime: media_type,
        scene_package,
        workshop_id,
    })
}

pub(super) fn scan_library(config: &LibraryConfig) -> LibraryBook {
    let started = Instant::now();
    let sources = discover_sources(config);
    let mut package_by_root: HashMap<String, String> = HashMap::new();
    for file in &config.manual_files {
        let parent = parent_dir(file);
        if !parent.is_empty() {
            package_by_root.insert(path_key(&parent), file.clone());
        }
    }
    let mut records: Vec<Record> = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    for source in &sources {
        let directories = if source.direct {
            direct_project_directories(&source.root)
        } else {
            manual_project_directories(&source.root)
        };
        for directory in directories {
            if !seen_dirs.insert(path_key(&directory)) {
                continue;
            }
            let override_package = package_by_root
                .get(&path_key(&directory))
                .cloned()
                .unwrap_or_default();
            if let Some(record) = index_project(&directory, source, &override_package) {
                if !records.iter().any(|existing| existing.id == record.id) {
                    records.push(record);
                }
            }
        }
    }
    records.sort_by(|left, right| {
        let left_playable = left
            .item
            .get("playable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let right_playable = right
            .item
            .get("playable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let left_engine = left
            .item
            .get("enginePlayable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let right_engine = right
            .item
            .get("enginePlayable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        right_playable
            .cmp(&left_playable)
            .then_with(|| right_engine.cmp(&left_engine))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });
    let mut by_id = HashMap::new();
    let mut projects = Vec::new();
    for (index, record) in records.iter().enumerate() {
        by_id.insert(record.id.clone(), index);
        projects.push(record.item.clone());
    }
    let dynamic_count = records
        .iter()
        .filter(|record| {
            record.item.get("playable").and_then(Value::as_bool) == Some(true)
                && record.mime == "video"
        })
        .count();
    let engine_playable_count = records
        .iter()
        .filter(|record| record.item.get("enginePlayable").and_then(Value::as_bool) == Some(true))
        .count();
    let preview_only_count = records
        .iter()
        .filter(|record| record.item.get("previewOnly").and_then(Value::as_bool) == Some(true))
        .count();
    let media_token = random_hex(24);
    let snapshot = json!({
        "ok": true,
        "projects": projects,
        "count": records.len(),
        "dynamicCount": dynamic_count,
        "enginePlayableCount": engine_playable_count,
        "previewOnlyCount": preview_only_count,
        "sourceCount": sources.len(),
        "manualRoots": manual_roots_json(config),
        "scannedAt": now_ms_u64(),
        "elapsedMs": started.elapsed().as_millis() as u64,
        "mediaToken": media_token,
    });
    LibraryBook {
        records,
        by_id,
        snapshot,
        scanned_at: Instant::now(),
    }
}

pub(super) fn ensure_snapshot(force: bool) -> Value {
    if !force {
        let store = lock_library();
        if let Some(book) = &store.snapshot {
            if book.scanned_at.elapsed() < CACHE_TTL {
                return book.snapshot.clone();
            }
        }
    }
    let config = {
        let store = lock_library();
        LibraryConfig {
            manual_roots: store.config.manual_roots.clone(),
            manual_files: store.config.manual_files.clone(),
        }
    };
    let book = scan_library(&config);
    let snapshot = book.snapshot.clone();
    let mut store = lock_library();
    store.snapshot = Some(book);
    snapshot
}

pub(super) fn find_record(id: &str) -> Option<Record> {
    let _ = ensure_snapshot(false);
    let store = lock_library();
    store
        .snapshot
        .as_ref()
        .and_then(|book| book.by_id.get(id).map(|index| book.records[*index].clone()))
}

pub(super) fn list_projects_json(force: bool) -> Value {
    let snapshot = ensure_snapshot(force);
    if snapshot.get("ok").and_then(Value::as_bool) != Some(true) {
        return snapshot;
    }
    let mut result = snapshot;
    result["runtime"] = runtime_probe_json();
    result
}

pub(super) fn project_details_json(id: &str) -> Value {
    if !is_opaque_id(id) {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_ID_INVALID" });
    }
    let Some(record) = find_record(id) else {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_NOT_FOUND" });
    };
    let Some(manifest) = read_project_manifest(&record.project_root) else {
        return json!({ "ok": false, "error": "WALLPAPER_PROJECT_MANIFEST_INVALID" });
    };
    let analysis = analyze_scene_properties(&manifest.value);
    let project_type = safe_project_type(
        manifest
            .value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    json!({
        "ok": true,
        "id": id,
        "title": record.title,
        "projectType": project_type,
        "workshopId": record.workshop_id,
        "propertyCount": analysis.property_count,
        "audioPropertyCount": analysis.audio_count,
        "mutedAudioPropertyCount": analysis.muted_count,
        "properties": analysis.properties,
    })
}
