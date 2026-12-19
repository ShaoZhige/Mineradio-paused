//! 节拍图缓存、cuefield 反馈/过渡与 DJ 节拍图。

use super::common::*;
use super::media::ReqwestAudioIo;
use crate::api::send_json;
use crate::AppState;
use axum::http::Method;
use axum::http::StatusCode;
use axum::response::Response;
use mineradio_core::beatmap_cache::beat_cache_root_info;
use mineradio_core::beatmap_cache::beat_cache_status_body;
use mineradio_core::beatmap_cache::beat_map_cache_file_name;
use mineradio_core::beatmap_cache::compact_beat_map_cache_payload;
use mineradio_core::beatmap_cache::node_path_root;
use mineradio_core::beatmap_cache::resolve_beat_cache_dir;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

/// `CUEFIELD_FEEDBACK_FILE` 的推导：`process.env.CUEFIELD_FEEDBACK_FILE` 优先，
/// 否则 `<project_root>/data/cuefield-feedback.jsonl`。
///
/// 与 [`beat_cache_dir`] 同一套：`project_root` 取 `public/` 的父目录，测试里可用
/// `AppState::beat_cache_dir` 之外的路子覆盖（这条没有覆盖点，测试直接传临时路径）。
pub(super) fn cuefield_feedback_file(state: &AppState) -> std::path::PathBuf {
    if let Some(file) = &state.cuefield_feedback_file {
        return file.clone();
    }
    if let Ok(configured) = std::env::var("CUEFIELD_FEEDBACK_FILE") {
        if !configured.is_empty() {
            return std::path::PathBuf::from(configured);
        }
    }
    match crate::configured_data_root() {
        Some(root) => root.join("cuefield-feedback.jsonl"),
        None => {
            let project_root = state
                .public_dir
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            project_root.join("data").join("cuefield-feedback.jsonl")
        }
    }
}

/// `/api/cuefield/feedback`：切歌过渡的本地反馈。GET 读统计、POST 追加，其余 405。
///
/// 判定全在 [`mineradio_core::cuefield_feedback`] 里（274 条回放钉着），这里只做文件 IO。
/// 反馈只落在本机，不出网、不碰凭据。
///
/// ## 与 JS 的一处已知偏差
///
/// `pair` / `transition` 收到显式 `null` 时 JS 抛 V8 的 `TypeError`（文本随版本变），
/// 这里回稳定的 `CUEFIELD_NULL_ARGUMENT`。行为（拒绝 null）一致，只有消息文本不同。
fn cuefield_feedback_blocking(state: &AppState, method: &Method, body: Option<&[u8]>) -> Response {
    let file = cuefield_feedback_file(state);
    match *method {
        Method::GET => match mineradio_core::cuefield_feedback::read_feedback_stats(&file) {
            Ok(stats) => send_json(json!({ "ok": true, "stats": stats }), StatusCode::OK),
            Err(error) => send_json(
                json!({
                    "ok": false,
                    // JS 是 `err.message || 'CUEFIELD_FEEDBACK_READ_FAILED'`。
                    "error": if error.is_empty() { "CUEFIELD_FEEDBACK_READ_FAILED" } else { &error },
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        },
        Method::POST => {
            // JS 的 `readRequestBody` 失败会走 catch；这里解析失败同样回 400。
            let Some(bytes) = body else {
                return send_json(
                    json!({ "ok": false, "error": "CUEFIELD_FEEDBACK_SAVE_FAILED" }),
                    StatusCode::BAD_REQUEST,
                );
            };
            let input: Value = match serde_json::from_slice(bytes) {
                Ok(value) => value,
                Err(_) => {
                    return send_json(
                        json!({ "ok": false, "error": "CUEFIELD_FEEDBACK_SAVE_FAILED" }),
                        StatusCode::BAD_REQUEST,
                    )
                }
            };
            // `now = new Date()` —— 毫秒时间戳由宿主给。
            let now_millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as i64)
                .unwrap_or(0);
            match mineradio_core::cuefield_feedback::append_feedback_to_file(
                &file, &input, now_millis,
            ) {
                Ok(record) => send_json(json!({ "ok": true, "record": record }), StatusCode::OK),
                // JS 是 `err.code || err.message || 'CUEFIELD_FEEDBACK_SAVE_FAILED'`；
                // 我们的 `Err` 就是 message（rating 非法 / null 参数）。
                Err(error) => send_json(
                    json!({ "ok": false, "error": error }),
                    StatusCode::BAD_REQUEST,
                ),
            }
        }
        _ => send_json(
            json!({ "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    }
}

/// `readBeatMapCache(key)` 的宿主实现：读 beat 缓存目录里的 `<label>-<hash>.json`。
///
/// JS 在 `JSON.parse` 失败时抛错（路由 400）；这里把坏文件当 miss。差异只在"缓存文件
/// 损坏"这一种情况：JS 回 `CUEFIELD_TRANSITION_FAILED`（V8 的 SyntaxError 文本），
/// 我们回 `BEATMAP_CACHE_MISS:<key>`。
pub(super) struct FileBeatMapCache {
    dir: String,
}

impl mineradio_core::cuefield::mineradio_bridge::BeatMapCache for FileBeatMapCache {
    fn read(&self, key: &str) -> Option<Value> {
        let file_name = beat_map_cache_file_name(&Value::String(key.to_string()))?;
        let text = std::fs::read_to_string(std::path::Path::new(&self.dir).join(file_name)).ok()?;
        let raw: Value = serde_json::from_str(&text).ok()?;
        // `return raw && raw.map ? raw : null;`
        raw.get("map").is_some().then_some(raw)
    }
}

/// `/api/cuefield/transition`：`server.js` 的过渡编排入口（只 POST）。
///
/// 参数 clamp 在路由层（与 JS 逐字对齐）：`exitBias` 假值→`late`、
/// `maxEntryTime` 按 `Number(x) || 32` 再夹到 [8,32]、`recentRecipes` 只留最后两条、
/// 两个开关要求严格 `=== true`。缓存经 [`FileBeatMapCache`] 注入，编排本身不碰磁盘。
fn cuefield_transition_blocking(state: &AppState, body: Option<&[u8]>) -> Response {
    use mineradio_core::cuefield::mineradio_bridge::plan_cuefield_transition_from_cache;
    use mineradio_core::js::{js_number, js_string, js_truthy};

    let body: Value = body
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_else(|| json!({}));
    let mut args = Map::new();
    // JS 的 `body.fromKey` 等在 JSON 里可能是显式 null；原样带过去，缺失就不放键。
    for key in [
        "fromKey",
        "toKey",
        "fromLrc",
        "toLrc",
        "minimumListenUntil",
        "boundaryEvidence",
        "tailEvidence",
    ] {
        if let Some(value) = body.get(key) {
            args.insert(key.to_string(), value.clone());
        }
    }
    // `body.exitBias || 'late'`
    let exit_bias = match body.get("exitBias") {
        Some(value) if js_truthy(value) => js_string(value),
        _ => "late".to_string(),
    };
    args.insert("exitBias".to_string(), Value::String(exit_bias));
    // `Math.max(8, Math.min(32, Number(body.maxEntryTime) || 32))`
    let max_entry_time = match body.get("maxEntryTime") {
        Some(value) => {
            let number = js_number(value);
            if number.is_finite() && number != 0.0 {
                number
            } else {
                32.0
            }
        }
        None => 32.0,
    };
    args.insert(
        "maxEntryTime".to_string(),
        json!(max_entry_time.clamp(8.0, 32.0)),
    );
    // `Array.isArray(...) ? body.recentRecipes.slice(-2) : []`
    let recipes = body
        .get("recentRecipes")
        .and_then(Value::as_array)
        .map(|items| items[items.len().saturating_sub(2)..].to_vec())
        .unwrap_or_default();
    args.insert("recentRecipes".to_string(), Value::Array(recipes));
    for key in ["forceRegenerate", "enableLiveEndCrossfadeFallback"] {
        args.insert(
            key.to_string(),
            Value::Bool(body.get(key).and_then(Value::as_bool) == Some(true)),
        );
    }

    let platform = path_platform();
    let cache = FileBeatMapCache {
        dir: beat_cache_dir(state, platform),
    };
    match plan_cuefield_transition_from_cache(&cache, &Value::Object(args)) {
        Ok(plan) => send_json(plan, StatusCode::OK),
        // JS 是 `err.code || err.message || 'CUEFIELD_TRANSITION_FAILED'`。
        // 我们的 `Err` 是 message；`BEATMAP_CACHE_MISS:<key>` 的 code 取前缀。
        Err(error) => {
            let code = if error.starts_with("BEATMAP_CACHE_MISS") {
                "BEATMAP_CACHE_MISS".to_string()
            } else {
                error
            };
            send_json(
                json!({ "ok": false, "error": code }),
                StatusCode::BAD_REQUEST,
            )
        }
    }
}

/// `/api/beatmap/cache`：本地分析结果缓存。GET 取、POST 存，其余方法 405。
///
/// 判定全在 [`mineradio_core::beatmap_cache`] 里（`path.parse` / `path.resolve` /
/// `beatCacheRootInfo` 共 59 条双平台回放），这里只做目录 IO。
///
/// ## 与 JS 的一处已知偏差
///
/// 缓存文件不是合法 JSON 时，JS 把 `JSON.parse` 的 `SyntaxError.message` 原样塞进
/// `reason`（文本随 V8 版本变），这里统一给 `BEAT_CACHE_READ_FAILED`。前端只把它当诊断
/// 字符串用，不影响命中判定。
fn beatmap_cache_blocking(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let platform = path_platform();
    let dir = beat_cache_dir(state, platform);
    let root = node_path_root(&dir, platform);
    let info = beat_cache_root_info(&dir, platform, std::path::Path::new(&root).exists());
    let dir_text = info
        .get("dir")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    match *method {
        Method::GET => {
            let key = query_str(query, "key").to_string();
            // `safeBeatMapCacheFile` 先判 key：非法就直接当"没命中"，连目录都不碰。
            let Some(file_name) = beat_map_cache_file_name(&Value::String(key.clone())) else {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            };
            if let Err(reason) = ensure_beat_cache_dir(&info) {
                return beat_cache_failed(&key, reason, &dir_text, true);
            }
            let file = std::path::Path::new(&dir_text).join(&file_name);
            if !file.exists() {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            }
            let entry = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let Some(entry) = entry else {
                return beat_cache_failed(&key, "BEAT_CACHE_READ_FAILED", &dir_text, true);
            };
            // `raw && raw.map ? raw : null`
            let map = entry.get("map").cloned().unwrap_or(Value::Null);
            if !mineradio_core::js::js_truthy(&map) {
                return send_json(
                    json!({ "ok": true, "hit": false, "key": key }),
                    StatusCode::OK,
                );
            }
            // `entry.key || key`、`entry.meta || {}`、`entry.savedAt || 0`
            let entry_key = entry.get("key").cloned().unwrap_or(Value::Null);
            let out_key = if mineradio_core::js::js_truthy(&entry_key) {
                entry_key
            } else {
                Value::String(key)
            };
            let meta = entry
                .get("meta")
                .cloned()
                .filter(mineradio_core::js::js_truthy)
                .unwrap_or_else(|| json!({}));
            let saved_at = entry
                .get("savedAt")
                .cloned()
                .filter(mineradio_core::js::js_truthy)
                .unwrap_or_else(|| json!(0));
            send_json(
                json!({
                    "ok": true,
                    "hit": true,
                    "key": out_key,
                    "map": map,
                    "meta": meta,
                    "savedAt": saved_at,
                }),
                StatusCode::OK,
            )
        }
        Method::POST => {
            let parsed = body.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
            let Some(body_value) = parsed else {
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            };
            let payload = compact_beat_map_cache_payload(&body_value, now_ms());
            if payload.is_null() {
                return send_json(
                    json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_PAYLOAD" }),
                    StatusCode::OK,
                );
            }
            let key_value = payload.get("key").cloned().unwrap_or(Value::Null);
            let Some(file_name) = beat_map_cache_file_name(&key_value) else {
                return send_json(
                    json!({ "ok": false, "error": "INVALID_BEATMAP_CACHE_KEY" }),
                    StatusCode::OK,
                );
            };
            if let Err(reason) = ensure_beat_cache_dir(&info) {
                return beat_cache_failed("", reason, &dir_text, false);
            }
            let directory = std::path::Path::new(&dir_text);
            let file = directory.join(&file_name);
            // JS 是 `writeFileSync(tmp)` + `renameSync(tmp, file)`：先写全再原子替换，
            // 半截文件不会出现在命中路径上。
            let tmp = directory.join(format!("{file_name}.tmp"));
            let text = serde_json::to_string(&payload).unwrap_or_default();
            if std::fs::write(&tmp, text).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            }
            if std::fs::rename(&tmp, &file).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return beat_cache_failed("", "BEAT_CACHE_WRITE_FAILED", &dir_text, false);
            }
            send_json(
                json!({
                    "ok": true,
                    "key": payload.get("key").cloned().unwrap_or(Value::Null),
                    "savedAt": payload.get("savedAt").cloned().unwrap_or(Value::Null),
                    "dir": dir_text,
                }),
                StatusCode::OK,
            )
        }
        _ => send_json(
            json!({ "ok": false, "error": "METHOD_NOT_ALLOWED" }),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    }
}

/// `/api/beatmap/cache/status`：缓存是否启用 + 落在哪个盘。
///
/// 映射在 [`mineradio_core::beatmap_cache::beat_cache_status_body`]（20 条回放钉着），
/// 这里只补宿主 IO：目录推导与"根目录是否真的存在"。
///
/// 与 JS 一致：**没有方法守卫** —— 任何方法都回 200（路由表里 `guard: None`）。
/// 与上面的 `beatmap_cache` 一样各自算一次 `beat_cache_dir` + `beat_cache_root_info`：
/// 抽公共 helper 只省两行，多一层间接反而不值。
fn beatmap_cache_status_blocking(state: &AppState) -> Response {
    let platform = path_platform();
    let dir = beat_cache_dir(state, platform);
    let root = node_path_root(&dir, platform);
    let info = beat_cache_root_info(&dir, platform, std::path::Path::new(&root).exists());
    send_json(beat_cache_status_body(&info), StatusCode::OK)
}

/// 缓存不可用时的应答。GET 多带 `hit`/`key`，POST 不带 —— 与 JS 两个 catch 分支逐字对齐。
pub(super) fn beat_cache_failed(key: &str, reason: &str, dir: &str, with_hit: bool) -> Response {
    let mut body = Map::new();
    body.insert("ok".to_string(), Value::Bool(false));
    if with_hit {
        body.insert("hit".to_string(), Value::Bool(false));
    }
    body.insert("enabled".to_string(), Value::Bool(false));
    body.insert("mode".to_string(), Value::String("memory-only".to_string()));
    if with_hit {
        body.insert("key".to_string(), Value::String(key.to_string()));
    }
    body.insert("reason".to_string(), Value::String(reason.to_string()));
    body.insert("dir".to_string(), Value::String(dir.to_string()));
    send_json(Value::Object(body), StatusCode::OK)
}

/// `ensureBeatMapCacheDir()`：先判盘符，再判根可用，最后建目录。
///
/// 返回 `Err` 时给的是 JS 侧的 `err.code`（前端拿它区分"在 C 盘"与"盘不在"）。
pub(super) fn ensure_beat_cache_dir(info: &Value) -> Result<(), &'static str> {
    let allowed = info
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let available = info
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !allowed {
        return Err("BEAT_CACHE_ON_C_DRIVE_DISABLED");
    }
    if !available {
        return Err("BEAT_CACHE_DRIVE_UNAVAILABLE");
    }
    let dir = info.get("dir").and_then(Value::as_str).unwrap_or("");
    std::fs::create_dir_all(dir).map_err(|_| "BEAT_CACHE_DIR_CREATE_FAILED")?;
    Ok(())
}

/// 缓存目录：测试注入 > `MINERADIO_BEAT_CACHE_DIR` > `<data>/cache/beatmaps` >
/// `<项目根>/userdata/cache/beatmaps`（裸跑/测试的历史布局）。
///
/// 宿主没设 data root 时行为与老版本逐字节一致。注意"C 盘不缓存"的判定不在这里：
/// data root 装在 C: 时默认目录也在 C:，前端仍会按 `BEAT_CACHE_ON_C_DRIVE_DISABLED`
/// 拒绝使用（与 Electron 版装 C: 时一致），用户可另选 D-Z 盘目录。
pub(super) fn beat_cache_dir(state: &AppState, platform: &str) -> String {
    let cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(dir) = &state.beat_cache_dir {
        return resolve_beat_cache_dir(Some(&dir.to_string_lossy()), "", &cwd, platform);
    }
    if let Ok(configured) = std::env::var("MINERADIO_BEAT_CACHE_DIR") {
        if !configured.trim().is_empty() {
            return resolve_beat_cache_dir(Some(&configured), "", &cwd, platform);
        }
    }
    if let Some(root) = crate::configured_data_root() {
        let dir = root.join("cache").join("beatmaps");
        return resolve_beat_cache_dir(Some(&dir.to_string_lossy()), "", &cwd, platform);
    }
    let project_root = state
        .public_dir
        .parent()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    resolve_beat_cache_dir(None, &project_root, &cwd, platform)
}

/// Node 的 `path` 语义按运行平台选；fixture 里 platform 是显式字段，这里才需要判断。
pub(super) fn path_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else {
        "posix"
    }
}

/// `/api/podcast/dj-beatmap`：给一段播客音频算服务器端 beatmap。
///
/// 参数全从 query 来（`url` / `duration` / `intro`），**不需要登录**。`intro > 0` 走
/// 「只解前 90~240 秒」的 partial 路径，否则走三档分流的整段路径。
pub(super) async fn podcast_dj_beatmap(state: &AppState, query: &Map<String, Value>) -> Response {
    use mineradio_core::dj_decoder::SymphoniaDecoders;
    use mineradio_core::dj_pipeline::{analyze_intro, analyze_stream, DjOptions, DEFAULT_UA};

    let audio_url = query.get("url").and_then(Value::as_str).unwrap_or("");
    let lower = audio_url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return send_json(
            json!({ "error": "Invalid audio url" }),
            StatusCode::BAD_REQUEST,
        );
    }

    let Some(client) = state.http.as_deref() else {
        return send_json(
            json!({ "ok": false, "error": "TLS backend unavailable" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };

    let duration = query_number(query, "duration");
    let intro = query_number(query, "intro");
    let opts = DjOptions {
        duration_sec: Some(duration),
        intro_sec: Some(intro),
        // JS 传的是 `server.js` 的 `UA`（与 `DEFAULT_UA` 逐字相同）。
        user_agent: Some(DEFAULT_UA.to_string()),
        prefer_quality_full_stream: false,
    };

    let analyzed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0);

    let io = ReqwestAudioIo { client };
    let decoders = SymphoniaDecoders;
    let result = if intro > 0.0 {
        analyze_intro(&io, &decoders, audio_url, &opts, analyzed_at).await
    } else {
        // JS 是 `console.warn`：「整段高质量」失败回落抽样的那一条。
        let mut warn = |message: &str| eprintln!("{message}");
        analyze_stream(&io, &decoders, audio_url, &opts, analyzed_at, &mut warn).await
    };

    match result {
        Ok(map) => send_json(json!({ "ok": true, "map": map.to_json() }), StatusCode::OK),
        Err(error) => send_json(
            json!({ "ok": false, "error": error }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// 把同步文件 I/O 挪到 blocking 线程池（P3 性能项）。
///
/// `beatmap_cache` 的 GET/POST 会同步读写最多 ~8 MiB 的缓存文件，`cuefield_transition`
/// 也会同步读节拍图缓存；直接在 async worker 里跑会把运行时线程占住整个磁盘 I/O 期间。
/// 这里在进入 `spawn_blocking` 前把借用参数转成 owned（查询串很小；请求体最多 8 MiB，
/// 仅 POST 时复制一次），同步实现本身完全不变，返回的 JSON/状态码逐字节一致。
/// blocking 任务 panic（正常不可能）时回 `INTERNAL_ERROR` 500，而不是让请求悬空。
async fn run_blocking<F>(work: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(response) => response,
        Err(_) => send_json(
            json!({ "ok": false, "error": "INTERNAL_ERROR" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

pub(super) async fn cuefield_feedback(
    state: &AppState,
    method: &Method,
    body: Option<&[u8]>,
) -> Response {
    let state = state.clone();
    let method = method.clone();
    let body = body.map(|bytes| bytes.to_vec());
    run_blocking(move || cuefield_feedback_blocking(&state, &method, body.as_deref())).await
}

pub(super) async fn cuefield_transition(state: &AppState, body: Option<&[u8]>) -> Response {
    let state = state.clone();
    let body = body.map(|bytes| bytes.to_vec());
    run_blocking(move || cuefield_transition_blocking(&state, body.as_deref())).await
}

pub(super) async fn beatmap_cache(
    state: &AppState,
    method: &Method,
    query: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Response {
    let state = state.clone();
    let method = method.clone();
    let query = query.clone();
    let body = body.map(|bytes| bytes.to_vec());
    run_blocking(move || beatmap_cache_blocking(&state, &method, &query, body.as_deref())).await
}

pub(super) async fn beatmap_cache_status(state: &AppState) -> Response {
    let state = state.clone();
    run_blocking(move || beatmap_cache_status_blocking(&state)).await
}
