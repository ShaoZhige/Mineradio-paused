//! `server/server.js` 的**听歌上报**层：provider 归一、歌曲 id 提取、资格校验、
//! journal 键与条目裁剪。
//!
//! 真正往平台提交（`handlePlatformListenReport` 后半段）与磁盘读写
//! （`persistListenSyncJournal`）留给宿主 —— 这里只做判定。
//!
//! ## 五个按 Rust 直觉会写错的地方
//!
//! 1. **`Math.round` 不是 `f64::round`**：`Math.round(-0.5)` 是 `-0`，`round()` 是 `-1`，
//!    用 [`js_round`]。
//! 2. **`Number(x) || 0` 把 `NaN` 和 `0` 都归 0**：`listenMs: 'abc'` 与 `listenMs: 0`
//!    等价，`listenMs: null` 也是 0。
//! 3. **`sessionId.length >= 8` 是 UTF-16 码元数**，`slice(0, 160)` 同理。
//! 4. **`typeof song === 'object'` 对数组也为真**：`song: []` 会被当成空对象往下走，
//!    不是被丢弃。
//! 5. **`eligible` 用 `!!()` 包了一串 `!==` 比较**：`song.type !== 'podcast'` 在
//!    `type` 缺失时是 `true`（`undefined !== 'podcast'`），不是 falsy。
//!
//! 录制见 `scripts/record-update-misc.js`（69 条），回放见
//! `tests/listen_report_recorded.rs`。

use serde_json::{Map, Value};

use crate::js::{field, sha256_hex, text_or_empty};
use crate::js::{js_len, js_round, js_string, js_trim, js_truncate, js_truthy, num};

/// `a.b || a.c || …`
fn chain(source: &Value, keys: &[&str]) -> Option<Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
}

/// `Number(x) || 0`。
fn number_or_zero(value: &Value) -> f64 {
    let parsed = crate::js::js_number(value);
    if parsed.is_finite() && parsed != 0.0 {
        parsed
    } else {
        0.0
    }
}

/// `normalizeListenReportProvider(value)`。
pub fn normalize_listen_report_provider(value: &Value) -> String {
    let lower = js_trim(&text_or_empty(Some(value))).to_lowercase();
    match lower.as_str() {
        "qq" | "kugou" | "qishui" | "spotify" => lower,
        "netease" | "cloud" | "song" => "netease".to_string(),
        _ => String::new(),
    }
}

fn strip_spotify_prefix(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("spotify:track:") {
        text["spotify:track:".len()..].to_string()
    } else {
        text.to_string()
    }
}

/// `listenReportSongId(provider, song)`。
pub fn listen_report_song_id(provider: &Value, song: &Value) -> String {
    let source: &Value = if matches!(song, Value::Object(_) | Value::Array(_)) {
        song
    } else {
        &Value::Null
    };
    let provider = js_string(provider);
    let pick = |keys: &[&str]| -> Option<Value> { chain(source, keys) };
    match provider.as_str() {
        "qq" => text_or_empty(pick(&["qqId", "mid", "mediaMid", "id"]).as_ref()),
        "kugou" => text_or_empty(pick(&["hash", "mixSongId", "providerSongId", "id"]).as_ref()),
        "qishui" => text_or_empty(pick(&["providerSongId", "trackId", "id"]).as_ref()),
        "spotify" => strip_spotify_prefix(&text_or_empty(
            pick(&["spotifyId", "providerSongId", "id"]).as_ref(),
        )),
        _ => text_or_empty(pick(&["id", "providerSongId"]).as_ref()),
    }
}

fn clamp_listen_ms(value: &Value) -> f64 {
    let raw = js_round(number_or_zero(value));
    raw.clamp(0.0, 12.0 * 60.0 * 60.0 * 1000.0)
}

/// `validateListenReport(body)`。
pub fn validate_listen_report(body: &Value) -> Value {
    let source: &Value = if matches!(body, Value::Object(_) | Value::Array(_)) {
        body
    } else {
        &Value::Null
    };
    let song: Value = match field(source, "song") {
        Some(item) if matches!(item, Value::Object(_) | Value::Array(_)) => item.clone(),
        _ => Value::Object(Map::new()),
    };
    let provider_raw = chain(source, &["provider"]).or_else(|| {
        chain(
            &song,
            &[
                "provider",
                "source",
                "sourceKey",
                "type",
                "resolvedPlaybackProvider",
            ],
        )
    });
    let provider = normalize_listen_report_provider(&provider_raw.unwrap_or(Value::Null));
    let song_id = listen_report_song_id(&Value::from(provider.as_str()), &song);
    let session_id = js_truncate(js_trim(&text_or_empty(field(source, "sessionId"))), 160);

    let listen_ms = clamp_listen_ms(field(source, "listenMs").unwrap_or(&Value::Null));
    let duration_ms = clamp_listen_ms(field(source, "durationMs").unwrap_or(&Value::Null));
    let capped_listen_ms = if duration_ms > 0.0 {
        listen_ms.min(duration_ms + 2500.0)
    } else {
        listen_ms
    };
    let required_ms = if duration_ms > 0.0 {
        if duration_ms <= 30000.0 {
            duration_ms * 0.8
        } else {
            30000.0_f64.min(duration_ms * 0.5)
        }
    } else {
        30000.0
    };

    // `song.type !== 'local'` 在缺键时是 `true`。
    let type_text = text_or_empty(field(&song, "type"));
    let source_text = text_or_empty(field(&song, "source"));
    let trial = field(&song, "trial").map(js_truthy).unwrap_or(false);
    let eligible = !provider.is_empty()
        && !song_id.is_empty()
        && js_len(&session_id) >= 8
        && capped_listen_ms >= 5000.0_f64.max(required_ms)
        && type_text != "local"
        && type_text != "podcast"
        && source_text != "podcast"
        && !trial;

    let context = match field(source, "context") {
        Some(item) if matches!(item, Value::Object(_) | Value::Array(_)) => item.clone(),
        _ => Value::Object(Map::new()),
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), Value::String(provider));
    out.insert("song".to_string(), song);
    out.insert("songId".to_string(), Value::String(song_id));
    out.insert("sessionId".to_string(), Value::String(session_id));
    out.insert("listenMs".to_string(), num(capped_listen_ms));
    out.insert("durationMs".to_string(), num(duration_ms));
    out.insert("requiredMs".to_string(), num(required_ms.ceil()));
    out.insert("eligible".to_string(), Value::Bool(eligible));
    out.insert("context".to_string(), context);
    Value::Object(out)
}

/// `listenSyncAccountKey(provider, credential)`：`<provider>:<sha256 前 16 位>`。
pub fn listen_sync_account_key(provider: &Value, credential: &Value) -> String {
    let hash = sha256_hex(&text_or_empty(Some(credential)));
    format!("{}:{}", text_or_empty(Some(provider)), &hash[..16])
}

/// `listenSyncJournalKey(provider, credential, sessionId)`。
pub fn listen_sync_journal_key(provider: &Value, credential: &Value, session_id: &Value) -> String {
    format!(
        "{}:{}",
        listen_sync_account_key(provider, credential),
        text_or_empty(Some(session_id))
    )
}

/// `persistListenSyncJournal` 的裁剪：按 `submittedAt` 降序取前 `limit` 条。
///
/// JS 用 `Array#sort`（稳定）+ `Object.fromEntries`，所以同 `submittedAt` 的条目
/// 保持原插入顺序 —— 这里 `sort_by` 也是稳定的。
pub fn prune_listen_sync_journal(entries: &Value, limit: usize) -> Value {
    let Some(map) = entries.as_object() else {
        return Value::Object(Map::new());
    };
    let mut pairs: Vec<(String, Value)> = map
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    pairs.sort_by(|left, right| {
        let a = number_or_zero(field(&left.1, "submittedAt").unwrap_or(&Value::Null));
        let b = number_or_zero(field(&right.1, "submittedAt").unwrap_or(&Value::Null));
        b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
    });
    pairs.truncate(limit);
    let mut out = Map::new();
    for (key, value) in pairs {
        out.insert(key, value);
    }
    Value::Object(out)
}

/// `rememberListenSyncSubmission` 构造的那条 journal 记录。
pub fn build_listen_sync_entry(result: &Value, now_ms: f64) -> Value {
    let mut out = Map::new();
    out.insert(
        "provider".to_string(),
        field(result, "provider").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "songId".to_string(),
        Value::String(text_or_empty(field(result, "songId"))),
    );
    out.insert("submittedAt".to_string(), num(now_ms));
    // `result.accountDurationSync || 'unsupported'`
    let account = text_or_empty(field(result, "accountDurationSync"));
    out.insert(
        "accountDurationSync".to_string(),
        Value::String(if account.is_empty() {
            "unsupported".to_string()
        } else {
            account
        }),
    );
    out.insert(
        "historySynced".to_string(),
        Value::Bool(
            field(result, "historySynced")
                .map(js_truthy)
                .unwrap_or(false),
        ),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn provider_normalization_folds_aliases() {
        assert_eq!(
            normalize_listen_report_provider(&json!(" Cloud ")),
            "netease"
        );
        assert_eq!(normalize_listen_report_provider(&json!("SONG")), "netease");
        assert_eq!(normalize_listen_report_provider(&json!("QQ")), "qq");
        assert_eq!(normalize_listen_report_provider(&json!("lastfm")), "");
    }

    #[test]
    fn spotify_id_strips_track_prefix() {
        assert_eq!(
            listen_report_song_id(&json!("spotify"), &json!({ "id": "spotify:track:abc" })),
            "abc"
        );
    }

    #[test]
    fn short_session_is_not_eligible() {
        let report = validate_listen_report(&json!({
            "provider": "netease",
            "song": { "id": 1 },
            "sessionId": "short",
            "listenMs": 40000,
        }));
        assert_eq!(report["eligible"], json!(false));
        assert_eq!(report["requiredMs"], json!(30000));
    }

    #[test]
    fn duration_caps_listen_ms() {
        let report = validate_listen_report(&json!({
            "provider": "netease",
            "song": { "id": 1 },
            "sessionId": "session-1234567",
            "listenMs": 500000,
            "durationMs": 200000,
        }));
        assert_eq!(report["listenMs"], json!(202500));
    }

    #[test]
    fn journal_key_uses_first_16_hex() {
        let key = listen_sync_account_key(&json!("netease"), &json!("cookie"));
        let hash = sha256_hex("cookie");
        assert_eq!(key, format!("netease:{}", &hash[..16]));
        assert_eq!(key.len(), "netease:".len() + 16);
    }

    #[test]
    fn journal_prune_keeps_newest_and_is_stable() {
        let entries = json!({
            "a": { "submittedAt": 1 },
            "b": { "submittedAt": 3 },
            "c": { "submittedAt": 2 },
            "d": { "submittedAt": 3 },
        });
        let pruned = prune_listen_sync_journal(&entries, 3);
        let keys: Vec<&String> = pruned.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["b", "d", "c"]);
    }
}

// ======================================================================
// 提交层：本地 journal、两条上游的请求构造、`handlePlatformListenReport`
// ======================================================================
//
// 上面那半是「判定」，这半是「提交」。JS 里整条链路在
// `server.js:handlePlatformListenReport` + `persistListenSyncJournal` 里，
// 上游请求构造在 `module/scrobble.js` 与 `server/qishui-api.js`。
//
// 照抄 JS、不能"顺手优化"的地方：
//
// 1. **journal 在进程启动时只读一次**（`let listenSyncJournal = loadListenSyncJournal()`），
//    之后所有增删都在内存里，写盘是整份覆盖（临时文件 + rename）。所以别写"追加一行"。
// 2. **`persistListenSyncJournal` 会按 `submittedAt` 降序裁剪到 600 条并重排文件**，
//    失败只 `console.warn` —— 落盘失败**不能**让上报变 502。
// 3. **重复判定在登录判定之前**：命中 journal 就返回 200 + `duplicate:true`，
//    即使此刻 `.cookie` 已经被清掉；反过来先查登录会让"重复上报"变成 401。
// 4. **`sourceId` 只认十进制数字串**：`report.context.playlistId` 是 `"12abc"` 时
//    JS 的 `/^\d+$/` 不匹配，发出去的是数字 `0`（不是空串）。
// 5. **汽水 URL 的查询串是 `URLSearchParams` 的编码**：空格是 `+`、`/` 是 `%2F`、
//    空值键整个跳过；参数插入顺序就是 URL 里的顺序（录制用例逐字节钉着）。
// 6. **汽水错误码带前缀**：上游 `status_code`/`error_code` 非 0 时，抛出的错误
//    `code` 是 `QISHUI_PC_API_<code>`、`statusCode` 是 `<code>`；`message` 取
//    `status_info.status_msg || message || status_msg || fallback`。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::netease_playlist_edit::{normalize_api_code, normalize_api_message, EditResponse};
use crate::netease_request::{
    build_request, BuiltRequest, NeteaseConfig, RequestOptions, RequestSeeds,
};

/// `scrobble.js` 打的 URI。
pub const SCROBBLE_URI: &str = "/api/feedback/weblog";
/// 汽水「最近播放」的 PC 接口路径。
pub const QISHUI_RECENT_PLAY_PATH: &str = "/luna/pc/me/recently-played-media";
/// `QISHUI_WEB_PC_API_BASE` 的缺省值。
pub const QISHUI_WEB_PC_API_BASE: &str = "https://api.qishui.com";
/// `QISHUI_PC_APP_UA`（汽水 PC 客户端 UA）。
pub const QISHUI_PC_APP_UA: &str = "LunaPC/3.3.0(359450208)";
/// journal 里最多留多少条（`LISTEN_SYNC_JOURNAL_LIMIT`）。
pub const LISTEN_SYNC_JOURNAL_LIMIT: usize = 600;

/// `LISTEN_SYNC_JOURNAL_VERSION`。
const LISTEN_SYNC_JOURNAL_VERSION: i64 = 1;

/// 路由层要回的那条错误：`{ error: err.code || err.message, message: err.message }`。
///
/// `status_code` 只有 `=== 401` 时才改变 HTTP 状态（其余一律 502），照抄
/// `Number(err.statusCode) === 401 ? 401 : 502`。
#[derive(Debug, Clone, PartialEq)]
pub struct RouteError {
    pub message: String,
    pub code: Option<String>,
    pub status_code: Option<f64>,
}

impl RouteError {
    pub fn new(message: impl Into<String>) -> Self {
        RouteError {
            message: message.into(),
            code: None,
            status_code: None,
        }
    }

    pub fn with_code(message: impl Into<String>, code: impl Into<String>) -> Self {
        RouteError {
            message: message.into(),
            code: Some(code.into()),
            status_code: None,
        }
    }

    /// `Number(err.statusCode) === 401 ? 401 : 502`。
    pub fn http_status(&self) -> u16 {
        if self.status_code == Some(401.0) {
            401
        } else {
            502
        }
    }

    /// 路由 catch 分支回给前端的体（字段顺序也是 `JSON.stringify` 的顺序）。
    pub fn body(&self) -> Value {
        let mut out = Map::new();
        out.insert("accepted".to_string(), Value::Bool(false));
        out.insert("platformSubmitted".to_string(), Value::Bool(false));
        out.insert(
            "error".to_string(),
            Value::String(self.code.clone().unwrap_or_else(|| self.message.clone())),
        );
        out.insert("message".to_string(), Value::String(self.message.clone()));
        Value::Object(out)
    }
}

/// `listenSyncJournal` 的内存态：`{version:1, entries:{…}}` + 落盘路径。
///
/// [`ListenJournal::open`] 永不失败：文件缺失 / 不是 JSON / 形状不对都退成空表
/// （JS 的 `loadListenSyncJournal` 把三种情况都 catch 成同一个空表）。
#[derive(Debug, Clone)]
pub struct ListenJournal {
    file: PathBuf,
    value: Value,
    /// 已通过重复判定、正在等待平台响应的 journal key。
    ///
    /// 同一个 `&Mutex<ListenJournal>` 上的并发请求若命中同一个 key，后来者会等待
    /// 先到者提交完毕后再按 journal 结果返回 duplicate（或在其失败后重试），
    /// 不会两次并发地 POST 到上游。条目在内存提交时移除；RAII guard 负责在
    /// 提前返回 / 出错 / future 被取消时释放占位。
    pending: std::collections::HashSet<String>,
    /// 串行化「修改内存 journal → 整份落盘 → rename」的写入闸；只在持有 std
    /// `Mutex<ListenJournal>` 之外获取，写盘期间不阻塞读 journal 的短临界区。
    write_gate: Arc<tokio::sync::Mutex<()>>,
}

impl ListenJournal {
    /// 从磁盘读一份（只读一次，之后都改内存）。
    pub fn open(file: impl Into<PathBuf>) -> Self {
        let file = file.into();
        let value = read_journal(&file);
        ListenJournal::with_value(file, value)
    }

    /// 直接给一份已解析的 journal（测试用；`entries` 的形状仍会被归一）。
    pub fn from_value(file: impl Into<PathBuf>, value: Value) -> Self {
        ListenJournal::with_value(file.into(), normalize_journal(value))
    }

    fn with_value(file: PathBuf, value: Value) -> Self {
        ListenJournal {
            file,
            value,
            pending: std::collections::HashSet::new(),
            write_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// `Object.entries(listenSyncJournal.entries || {})`。
    pub fn entries(&self) -> &Value {
        static EMPTY: Value = Value::Null;
        self.value.get("entries").unwrap_or(&EMPTY)
    }

    /// `listenSyncJournal.entries[key]`（不存在是 `None`）。
    pub fn entry(&self, key: &str) -> Option<Value> {
        field(&self.value, "entries")
            .and_then(|entries| entries.get(key))
            .cloned()
    }

    /// `rememberListenSyncSubmission(key, result)`。
    ///
    /// 插入后立刻按 `submittedAt` 降序裁剪到 600 条并整份落盘；**落盘失败只吞掉**
    /// （JS 是 `console.warn`），返回值仅用于测试与日志。
    pub fn remember(&mut self, key: &str, result: &Value, now_ms: f64) -> Result<(), String> {
        self.stage_remember(key, result, now_ms);
        self.persist()
    }

    /// 只改内存中的 journal（插入 + 按 `submittedAt` 裁剪到 600 条），不落盘。
    fn stage_remember(&mut self, key: &str, result: &Value, now_ms: f64) {
        let entry = build_listen_sync_entry(result, now_ms);
        if !self.value.is_object() {
            self.value = empty_journal();
        }
        let root = self
            .value
            .as_object_mut()
            .expect("journal normalized above");
        if !root.get("entries").map(Value::is_object).unwrap_or(false) {
            root.insert("entries".to_string(), Value::Object(Map::new()));
        }
        let entries = root
            .get_mut("entries")
            .and_then(Value::as_object_mut)
            .expect("entries just normalized");
        entries.insert(key.to_string(), entry);
        let pruned =
            prune_listen_sync_journal(&Value::Object(entries.clone()), LISTEN_SYNC_JOURNAL_LIMIT);
        *entries = pruned.as_object().cloned().unwrap_or_default();
    }

    /// `persistListenSyncJournal`：`mkdir -p` → 写临时文件 → rename。
    pub fn persist(&self) -> Result<(), String> {
        persist_value(&self.file, &self.value)
    }
}

/// 每次落盘用不同的临时文件名：即使有绕过写闸的并发 `persist`（例如外部直接
/// 调用公开的 `remember`），也不会争抢同一个 `.tmp-<pid>` 文件互相覆盖/rename。
static PERSIST_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn persist_value(file: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    let sequence = PERSIST_TEMP_SEQUENCE.fetch_add(1, AtomicOrdering::Relaxed);
    let temp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        file.display(),
        std::process::id(),
        sequence
    ));
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    std::fs::write(&temp, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, file).map_err(|error| error.to_string())?;
    Ok(())
}

/// `loadListenSyncJournal()`：读不到 / 解析不了 / 形状不对都是空表。
fn read_journal(file: &Path) -> Value {
    match std::fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => normalize_journal(value),
            Err(_) => empty_journal(),
        },
        Err(_) => empty_journal(),
    }
}

fn empty_journal() -> Value {
    let mut root = Map::new();
    root.insert(
        "version".to_string(),
        Value::from(LISTEN_SYNC_JOURNAL_VERSION),
    );
    root.insert("entries".to_string(), Value::Object(Map::new()));
    Value::Object(root)
}

/// `{version:1, entries: parsed.entries 且必须是对象}`。
fn normalize_journal(value: Value) -> Value {
    let entries = match field(&value, "entries") {
        Some(Value::Object(map)) => Value::Object(map.clone()),
        _ => Value::Object(Map::new()),
    };
    let mut root = Map::new();
    root.insert(
        "version".to_string(),
        Value::from(LISTEN_SYNC_JOURNAL_VERSION),
    );
    root.insert("entries".to_string(), entries);
    Value::Object(root)
}

/// `scrobble({ id, sourceid, time, cookie, timestamp })` 的请求构造。
///
/// `logs` 是 `JSON.stringify([...])` 的**字符串**；`sourceId` 保持调用方给的形状
/// （数字 `0` 或数字串），`time` 至少 1 秒。
pub fn build_scrobble_request(
    id: &str,
    source_id: &Value,
    time: f64,
    cookie: &str,
    seeds: &RequestSeeds,
    config: &NeteaseConfig,
) -> BuiltRequest {
    let data = json_obj(&[("logs", scrobble_logs(id, source_id, time))]);
    build_request(
        SCROBBLE_URI,
        &data,
        &RequestOptions {
            crypto: "weapi".to_string(),
            cookie: Value::String(cookie.to_string()),
            ..Default::default()
        },
        seeds,
        config,
    )
}

/// `scrobble` 里 `logs` 字段的 `JSON.stringify([...])` 字符串（未加密）。
///
/// 单独抽出来是为了让测试能跨语言比对字段顺序与数字形态 —— 真实请求体是 weapi
/// 密文，解不出来。
pub fn scrobble_logs(id: &str, source_id: &Value, time: f64) -> Value {
    let log = json_obj(&[
        ("action", Value::String("play".to_string())),
        (
            "json",
            json_obj(&[
                ("download", Value::from(0)),
                ("end", Value::String("playend".to_string())),
                ("id", Value::String(id.to_string())),
                ("sourceId", source_id.clone()),
                ("time", num(time)),
                ("type", Value::String("song".to_string())),
                ("wifi", Value::from(0)),
                ("source", Value::String("list".to_string())),
                ("mainsite", Value::from(1)),
                ("content", Value::String(String::new())),
            ]),
        ),
    ]);
    Value::String(crate::js::js_stringify(&Value::Array(vec![log])))
}

/// 一次汽水请求的「已拼好」形态，宿主照发即可。
#[derive(Debug, Clone, PartialEq)]
pub struct QishuiReportRequest {
    pub url: String,
    /// 按 JS 对象插入顺序排好的 header（录制回放逐项比对）。
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub timeout_ms: u64,
}

/// 汽水请求失败（对应 JS 抛出的带 `code` / `statusCode` 的 Error）。
#[derive(Debug, Clone, PartialEq)]
pub struct QishuiRequestError {
    pub message: String,
    pub code: Option<String>,
    pub status_code: Option<f64>,
}

impl QishuiRequestError {
    fn into_route(self) -> RouteError {
        RouteError {
            message: self.message,
            code: self.code,
            status_code: self.status_code,
        }
    }
}

/// `handleQishuiReportRecentlyPlayed(trackId, cookieText)` 的请求构造。
///
/// `base` 是 `QISHUI_WEB_PC_API_BASE`（末尾斜杠会被去掉）；`now_ms` 是 `Date.now()`，
/// 它同时喂给四个参数（`device_id` / `iid` / `fp`），所以这里必须显式传入。
pub fn build_qishui_recent_play_request(
    track_id: &Value,
    cookie_text: &str,
    base: &str,
    now_ms: f64,
) -> Result<QishuiReportRequest, QishuiRequestError> {
    let id = js_trim(&js_string(track_id)).to_string();
    if id.is_empty() {
        return Err(QishuiRequestError {
            message: "Missing Qishui track id".to_string(),
            code: None,
            status_code: None,
        });
    }
    // `normalizeQishuiCookieInput` 就是 `normalizeCookieHeader`（`qishui-api.js:375`）。
    let cookie = mineradio_http::cookies::normalize_cookie_header(
        &mineradio_http::cookies::CookieInput::text(cookie_text),
    );
    if !crate::qishui_status::cookie_has_login(&cookie) {
        return Err(QishuiRequestError {
            message: "QISHUI_COOKIE_REQUIRED".to_string(),
            code: Some("QISHUI_COOKIE_REQUIRED".to_string()),
            status_code: None,
        });
    }

    // `qishuiPcAppParams`：`Object.assign` 的插入顺序就是 URL 里的顺序，
    // 空串参数会被 `urlWithParams` 整个跳过。
    let now = js_string(&num(now_ms));
    let iid = js_string(&num(now_ms + 1.0));
    let params: Vec<(&str, String)> = vec![
        ("aid", "386088".to_string()),
        ("app_name", "luna_pc".to_string()),
        ("region", "cn".to_string()),
        ("geo_region", "cn".to_string()),
        ("os_region", "cn".to_string()),
        ("sim_region", String::new()),
        ("device_id", now.clone()),
        ("cdid", String::new()),
        ("iid", iid),
        ("version_name", "3.3.0".to_string()),
        ("version_code", "30030000".to_string()),
        ("channel", "official".to_string()),
        ("build_mode", "master".to_string()),
        ("network_carrier", String::new()),
        ("ac", "wifi".to_string()),
        ("tz_name", "Asia/Shanghai".to_string()),
        ("resolution", String::new()),
        ("device_platform", "windows".to_string()),
        ("device_type", "Windows".to_string()),
        ("os_version", "Windows 11".to_string()),
        ("fp", now),
    ];
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in &params {
        // `value == null || value === ''` 跳过。
        if value.is_empty() {
            continue;
        }
        serializer.append_pair(key, value);
    }
    let query = serializer.finish();
    let base = base.trim_end_matches('/');
    let url = format!("{base}{QISHUI_RECENT_PLAY_PATH}?{query}");

    // `JSON.stringify({ media: [{ type: 'track', id }] })`。
    let payload = json_obj(&[(
        "media",
        Value::Array(vec![json_obj(&[
            ("type", Value::String("track".to_string())),
            ("id", Value::String(id)),
        ])]),
    )]);
    let body = crate::js::js_stringify(&payload);

    // `Object.assign(qishuiWebHeaders(cookie, { sessionOnly: true, pcApp: true }), …)`
    // —— 头顺序在录制用例里是逐项比对的。
    let mut headers: Vec<(String, String)> = vec![
        (
            "Accept".to_string(),
            "application/json,text/plain,*/*".to_string(),
        ),
        (
            "Content-Type".to_string(),
            "application/json; charset=utf-8".to_string(),
        ),
        ("User-Agent".to_string(), QISHUI_PC_APP_UA.to_string()),
        (
            "x-luna-background-type".to_string(),
            "foreground".to_string(),
        ),
        ("x-luna-is-background-req".to_string(), "0".to_string()),
        ("x-luna-is-local-user".to_string(), "1".to_string()),
    ];
    let session_cookie = qishui_session_cookie_header(&cookie);
    if !session_cookie.is_empty() {
        headers.push(("Cookie".to_string(), session_cookie));
    }
    headers.push(("Content-Length".to_string(), body.len().to_string()));
    headers.push(("Referer".to_string(), "https://www.qishui.com/".to_string()));

    Ok(QishuiReportRequest {
        url,
        headers,
        body,
        timeout_ms: 6500,
    })
}

/// `qishuiSessionCookieHeader(cookieText)`：未登录会话键时用 `sessionid` 兜底。
fn qishui_session_cookie_header(normalized: &str) -> String {
    if crate::qishui_status::cookie_has_login(normalized) {
        return normalized.to_string();
    }
    // `qishuiCookieObject`：按 `;` 切、首个 `=` 切键值，后者覆盖前者。
    let mut map: Vec<(String, String)> = Vec::new();
    for part in normalized.split(';') {
        let Some(index) = part.find('=') else {
            continue;
        };
        if index == 0 {
            continue;
        }
        let key = part[..index].trim().to_string();
        let value = part[index + 1..].trim().to_string();
        if key.is_empty() {
            continue;
        }
        match map.iter_mut().find(|(existing, _)| *existing == key) {
            Some(slot) => slot.1 = value,
            None => map.push((key, value)),
        }
    }
    let pick = |key: &str| -> String {
        map.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    let sessionid = if !pick("sessionid").is_empty() {
        pick("sessionid")
    } else {
        pick("sessionid_ss")
    };
    if sessionid.is_empty() {
        normalized.to_string()
    } else {
        format!("sessionid={sessionid};")
    }
}

/// `qishuiPcStatusError(payload, fallback)`：非 0 的 `status_code` / `error_code`。
pub fn qishui_status_error(payload: &Value, fallback: &str) -> Option<QishuiRequestError> {
    if !payload.is_object() {
        return None;
    }
    let raw = match payload.get("status_code") {
        Some(Value::Null) | None => payload.get("error_code").cloned(),
        Some(value) => Some(value.clone()),
    };
    let code = raw.map(|value| crate::js::js_number(&value)).unwrap_or(0.0);
    if !code.is_finite() || code == 0.0 {
        return None;
    }
    let status_info = payload
        .get("status_info")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or(Value::Null);
    let message = [
        status_info.get("status_msg"),
        payload.get("message"),
        payload.get("status_msg"),
    ]
    .into_iter()
    .flatten()
    .map(js_string)
    .map(|text| js_trim(&text).to_string())
    .find(|text| !text.is_empty())
    .unwrap_or_else(|| {
        if fallback.is_empty() {
            "QISHUI_PC_API_ERROR".to_string()
        } else {
            fallback.to_string()
        }
    });
    let message = if message.is_empty() {
        "QISHUI_PC_API_ERROR".to_string()
    } else {
        message
    };
    let code_text = js_string(&num(code));
    Some(QishuiRequestError {
        message,
        code: Some(format!("QISHUI_PC_API_{code_text}")),
        status_code: Some(code),
    })
}

fn json_obj(pairs: &[(&str, Value)]) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value.clone());
    }
    Value::Object(map)
}

/// 提交层依赖的出网原语。
///
/// `netease_login` 在 journal 命中之后才会被调用 —— 顺序本身就是语义
/// （见模块头注释第 3 条）。
#[allow(async_fn_in_trait)]
pub trait ListenReportIo {
    fn seeds(&self) -> RequestSeeds;
    fn config(&self) -> NeteaseConfig;
    /// `getLoginInfo()`：入参是归一化后的网易云 cookie（JS 那边读模块级 `userCookie`）。
    async fn netease_login(&self, cookie: &str) -> Result<Value, String>;
    /// `scrobble(...)` 走到 `request.js` 的那一次请求。
    async fn netease(&self, built: &BuiltRequest) -> Result<EditResponse, String>;
    /// 汽水 PC 写接口。
    async fn qishui(&self, request: &QishuiReportRequest) -> Result<Value, QishuiRequestError>;
}

/// `handlePlatformListenReport(body)`：整条上报编排。
///
/// `journal` 是**进程级共享**的那一份；锁只在同步段短暂持有，绝不跨 `await`。
/// `netease_cookie` / `qishui_cookie` 是已落盘的原文（空串 = 没登录）。
pub async fn handle_platform_listen_report<I: ListenReportIo>(
    io: &I,
    journal: &Mutex<ListenJournal>,
    netease_cookie: &str,
    qishui_cookie: &str,
    body: &Value,
    now_ms: f64,
) -> Result<Value, RouteError> {
    let report = validate_listen_report(body);

    let mut base = Map::new();
    base.insert("provider".to_string(), {
        let provider = text_or_empty(field(&report, "provider"));
        if provider.is_empty() {
            Value::String("unknown".to_string())
        } else {
            Value::String(provider)
        }
    });
    base.insert(
        "songId".to_string(),
        field(&report, "songId").cloned().unwrap_or(Value::Null),
    );
    base.insert(
        "sessionId".to_string(),
        field(&report, "sessionId").cloned().unwrap_or(Value::Null),
    );
    base.insert(
        "listenMs".to_string(),
        field(&report, "listenMs").cloned().unwrap_or(Value::Null),
    );
    base.insert(
        "durationMs".to_string(),
        field(&report, "durationMs").cloned().unwrap_or(Value::Null),
    );
    base.insert(
        "eligible".to_string(),
        field(&report, "eligible").cloned().unwrap_or(Value::Null),
    );
    base.insert("localRecorded".to_string(), Value::Bool(true));
    base.insert("platformSubmitted".to_string(), Value::Bool(false));
    base.insert("historySynced".to_string(), Value::Bool(false));
    base.insert(
        "accountDurationSync".to_string(),
        Value::String("unsupported".to_string()),
    );

    if !field(&report, "eligible").map(js_truthy).unwrap_or(false) {
        base.insert("accepted".to_string(), Value::Bool(false));
        base.insert(
            "reason".to_string(),
            Value::String("LISTEN_REPORT_NOT_ELIGIBLE".to_string()),
        );
        base.insert(
            "requiredMs".to_string(),
            field(&report, "requiredMs").cloned().unwrap_or(Value::Null),
        );
        return Ok(Value::Object(base));
    }

    let provider = text_or_empty(field(&report, "provider"));
    // JS 的 `userCookie` / `qishuiCookie` 在进程启动时就归一化过
    // （`normalizeCookieHeader(c) || rawCookieFallback(c)`），journal 的哈希
    // 是对归一化后的串做的 —— 这里保持一致。
    let netease_cookie_owned = normalized_credential(netease_cookie);
    let qishui_cookie_owned = normalized_credential(qishui_cookie);
    let netease_cookie = netease_cookie_owned.as_str();
    let qishui_cookie = qishui_cookie_owned.as_str();
    let credential = match provider.as_str() {
        "netease" => netease_cookie,
        "qishui" => qishui_cookie,
        _ => "",
    };
    let journal_key = listen_sync_journal_key(
        &Value::String(provider.clone()),
        &Value::String(credential.to_string()),
        field(&report, "sessionId").unwrap_or(&Value::Null),
    );

    // 重复判定在登录判定之前，且命中后**不再落盘**。
    //
    // 并发语义：单线程 JS 里「查 journal → 等上游 → 写 journal」是原子的；Rust 版
    // 在等上游期间不能一直持有 `std::sync::Mutex`，所以先用 `pending` 占位：
    // 同 key 的后来者等先到者结束，再按已提交的 journal 返回 duplicate；先到者
    // 失败/被取消时释放占位，后来者可以正常重试，不会并发重复提交。
    let previous = loop {
        // `guard` 严格限制在不含 await 的内层块里，保证 future 的 Send 性。
        let wait_for_pending = {
            let mut guard = journal
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(previous) = guard.entry(&journal_key) {
                break Some(previous);
            }
            if guard.pending.contains(&journal_key) {
                true
            } else {
                guard.pending.insert(journal_key.clone());
                false
            }
        };
        if wait_for_pending {
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        }
        break None;
    };
    if let Some(previous) = previous {
        merge_into(&mut base, &previous);
        base.insert("accepted".to_string(), Value::Bool(true));
        base.insert("duplicate".to_string(), Value::Bool(true));
        base.insert("platformSubmitted".to_string(), Value::Bool(true));
        return Ok(Value::Object(base));
    }
    // 持有占位直到本函数退出：任何提前 return、`?` 错误或 future 取消都会释放。
    let _reservation = PendingReservation {
        journal,
        key: journal_key.clone(),
    };

    if provider == "netease" {
        let info = io
            .netease_login(netease_cookie)
            .await
            .map_err(|message| RouteError {
                message,
                code: None,
                status_code: Some(502.0),
            })?;
        if !field(&info, "loggedIn").map(js_truthy).unwrap_or(false) || netease_cookie.is_empty() {
            base.insert("accepted".to_string(), Value::Bool(true));
            base.insert(
                "reason".to_string(),
                Value::String("NETEASE_LOGIN_REQUIRED".to_string()),
            );
            return Ok(Value::Object(base));
        }
        let context = field(&report, "context").cloned().unwrap_or(Value::Null);
        let raw_source = ["playlistId", "id", "sourceId"]
            .iter()
            .find_map(|key| {
                field(&context, key)
                    .filter(|value| js_truthy(value))
                    .cloned()
            })
            .unwrap_or_else(|| Value::from(0));
        // `String(rawSourceId || '')` 之后只认 `/^\d+$/`。
        let raw_text = if js_truthy(&raw_source) {
            js_string(&raw_source)
        } else {
            String::new()
        };
        let source_id: Value =
            if !raw_text.is_empty() && raw_text.chars().all(|ch| ch.is_ascii_digit()) {
                Value::String(raw_text)
            } else {
                Value::from(0)
            };
        let listen_ms = number_or_zero(field(&report, "listenMs").unwrap_or(&Value::Null));
        let time = (listen_ms / 1000.0).floor().max(1.0);
        let song_id = js_string(field(&report, "songId").unwrap_or(&Value::Null));
        let built = build_scrobble_request(
            &song_id,
            &source_id,
            time,
            netease_cookie,
            &io.seeds(),
            &io.config(),
        );
        let response = io.netease(&built).await.map_err(|message| RouteError {
            message,
            code: None,
            status_code: Some(502.0),
        })?;
        let answer = json_obj(&[
            ("status", Value::from(response.status)),
            ("body", response.body.clone()),
        ]);
        let code = normalize_api_code(&answer);
        if code != 200.0 {
            let raw_message = normalize_api_message(&answer);
            let message = js_string(&raw_message);
            let message = if message.is_empty() {
                "NETEASE_SCROBBLE_FAILED".to_string()
            } else {
                message
            };
            return Err(RouteError {
                message,
                code: Some("NETEASE_SCROBBLE_FAILED".to_string()),
                status_code: Some(code),
            });
        }
        base.insert("accepted".to_string(), Value::Bool(true));
        base.insert("platformSubmitted".to_string(), Value::Bool(true));
        base.insert(
            "accountDurationSync".to_string(),
            Value::String("submitted_unverified".to_string()),
        );
        base.insert("platformCode".to_string(), num(code));
        let submitted = Value::Object(base);
        commit_submission(journal, &journal_key, &submitted, now_ms).await;
        return Ok(submitted);
    }

    if provider == "qishui" {
        if !crate::qishui_status::cookie_has_login(qishui_cookie) {
            base.insert("accepted".to_string(), Value::Bool(true));
            base.insert(
                "reason".to_string(),
                Value::String("QISHUI_LOGIN_REQUIRED".to_string()),
            );
            return Ok(Value::Object(base));
        }
        let song_id = field(&report, "songId").cloned().unwrap_or(Value::Null);
        let base_url = std::env::var("QISHUI_WEB_PC_API_BASE")
            .ok()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| QISHUI_WEB_PC_API_BASE.to_string());
        let request = build_qishui_recent_play_request(&song_id, qishui_cookie, &base_url, now_ms)
            .map_err(QishuiRequestError::into_route)?;
        io.qishui(&request)
            .await
            .map_err(QishuiRequestError::into_route)?;
        base.insert("accepted".to_string(), Value::Bool(true));
        base.insert("platformSubmitted".to_string(), Value::Bool(true));
        base.insert("historySynced".to_string(), Value::Bool(true));
        base.insert(
            "accountDurationSync".to_string(),
            Value::String("unsupported".to_string()),
        );
        base.insert(
            "note".to_string(),
            Value::String(
                "Qishui accepted a recent-play item, but its PC endpoint carries no listening duration."
                    .to_string(),
            ),
        );
        let submitted = Value::Object(base);
        commit_submission(journal, &journal_key, &submitted, now_ms).await;
        return Ok(submitted);
    }

    base.insert("accepted".to_string(), Value::Bool(true));
    base.insert(
        "reason".to_string(),
        Value::String("PLATFORM_DURATION_WRITE_UNAVAILABLE".to_string()),
    );
    Ok(Value::Object(base))
}

/// `normalizeCookieHeader(c) || rawCookieFallback(c)`（JS 启动时对两个 cookie 都这么做）。
fn normalized_credential(text: &str) -> String {
    let input = mineradio_http::cookies::CookieInput::text(text);
    let normalized = mineradio_http::cookies::normalize_cookie_header(&input);
    if normalized.is_empty() {
        mineradio_http::cookies::raw_cookie_fallback(&input)
    } else {
        normalized
    }
}

/// `Object.assign(target, source)`（源里的 `null` 也照覆盖 —— 与 JS 一致）。
fn merge_into(target: &mut Map<String, Value>, source: &Value) {
    let Some(source) = source.as_object() else {
        return;
    };
    for (key, value) in source {
        target.insert(key.clone(), value.clone());
    }
}

/// 一次进行中的上报占位；离开作用域时释放 pending key（幂等）。
struct PendingReservation<'a> {
    journal: &'a Mutex<ListenJournal>,
    key: String,
}

impl Drop for PendingReservation<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .journal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.pending.remove(&self.key);
    }
}

/// `rememberListenSyncSubmission`：落盘失败只吞掉，**不影响**上报结果。
///
/// 与旧实现不同，这里不把整份 journal 的写盘放在 `std::sync::Mutex` 临界区里：
/// 先拿写闸（串行化并发 rename）、在短临界区内提交内存并拍快照，再在锁外写盘。
/// 失败语义仍是 `let _ = ...`（内存条目已提交，落盘失败不影响响应）。
async fn commit_submission(journal: &Mutex<ListenJournal>, key: &str, result: &Value, now_ms: f64) {
    let write_gate = {
        let guard = journal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard.write_gate)
    };
    let _gate_guard = write_gate.lock().await;
    let (file, value) = {
        let mut guard = journal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 先提交内存并撤销 pending，让等待中的重复请求马上能看到已提交条目；
        // 写盘顺序由 write_gate 保证（后提交者必须等前一次 rename 完成）。
        guard.pending.remove(key);
        guard.stage_remember(key, result, now_ms);
        (guard.file.clone(), guard.value.clone())
    };
    let _ = persist_value(&file, &value);
}
