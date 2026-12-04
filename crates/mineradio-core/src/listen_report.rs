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
use sha2::{Digest, Sha256};

use crate::js::{js_len, js_round, js_string, js_trim, js_truncate, js_truthy, num};

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

fn text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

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

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
