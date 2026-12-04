//! `server/server.js` 的 **cookie store** 与 `desktop/credential-crypto.js` 的
//! **凭据信封**层。
//!
//! 这一层只有文件路径解析、缓存失效判定与信封的字符串拼装 —— 真正的磁盘读写
//! （`readConfiguredCookieFile` / `writeConfiguredCookieFile`）与加解密
//! （`encryptCredential` / `decryptCredential`，依赖 Electron `safeStorage`）留给宿主。
//! Tauri 侧换掉 safeStorage 之后，信封格式必须逐字节不变，所以格式本身必须在这里钉死。
//!
//! ## 五个按 Rust 直觉会写错的地方
//!
//! 1. **`isEncryptedEnvelope` 的门槛是 `text.length < 24`（UTF-16 码元）**，不是字节数，
//!    也不是 `MAGIC.length`。21 字符的 `MR1…` 是 `false`、24 字符才是 `true`。
//! 2. **`path.dirname('a')` 是 `'.'`**，不是空串；而 `path.join('.', '.credential-key')`
//!    会把 `./` 吃掉，得到 `.credential-key`。这两步都不能用 `Path::parent()` 直接顶替。
//! 3. **`typeof text !== 'string'` 先把数字/对象挡掉**：`decodeKeyBlob(42)` 是 `null`，
//!    而不是把 `42` 当字符串处理。
//! 4. **`decodeKeyBlob` 先 `trim()` 再判断前缀**，所以带首尾空白的信封能解出来。
//! 5. **`decodeKeyBlob` 对空 blob 返回 `null`**（`blob.length ? blob : null`），
//!    但 `MRK1:` 后面接非法 base64 时 `Buffer.from` 给的是空 Buffer，同样归 `null`。
//!
//! 🔴 信封格式是 `MR1` + base64(iv 12B | tag 16B | ciphertext)，主密钥信封是
//! `MRK1:` + base64(DPAPI 密文)。**主密钥必须 base64**：DPAPI 输出是随机字节，
//! 直接当 UTF-8 存会把非法序列替换掉（实测 64B → 113B），读回来永远解不开，
//! 于是下次启动静默换一把新密钥，之前加密的凭证全部报废。
//!
//! 录制见 `scripts/record-credential-store.js`（75 条），回放见
//! `tests/credential_store_recorded.rs`。

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{Map, Value};

use crate::js::{js_len, js_string, js_trim, js_truthy};

/// 凭据信封前缀。
pub const CREDENTIAL_ENVELOPE_MAGIC: &str = "MR1";
/// 主密钥信封前缀。
pub const MASTER_KEY_ENVELOPE_MAGIC: &str = "MRK1:";
/// AES-GCM 的 IV 长度（96 bit）。
pub const CREDENTIAL_IV_BYTES: usize = 12;
/// AES-GCM 的认证标签长度。
pub const CREDENTIAL_TAG_BYTES: usize = 16;
/// AES-256 的密钥长度。
pub const CREDENTIAL_KEY_BYTES: usize = 32;
/// `isEncryptedEnvelope` 的长度门槛（UTF-16 码元）。
const ENVELOPE_MIN_LEN: usize = 24;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

fn text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

fn hex_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    (0..bytes.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap_or_default())
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `isEncryptedEnvelope(text)`。
pub fn is_credential_envelope(text: &Value) -> bool {
    let Value::String(value) = text else {
        return false;
    };
    if js_len(value) < ENVELOPE_MIN_LEN {
        return false;
    }
    value.starts_with(CREDENTIAL_ENVELOPE_MAGIC)
}

/// 信封正文切分：`iv` / `tag` / `ct` 的十六进制，长度不足时 `null`。
///
/// `Buffer.from(x, 'base64')` 是宽松解码（忽略非法字符），这里用标准解码；
/// 非法输入在两条路径上都归 `null`，行为一致。
pub fn split_credential_envelope(envelope: &Value) -> Value {
    let Some(text) = envelope.as_str() else {
        return Value::Null;
    };
    let body = text.strip_prefix(CREDENTIAL_ENVELOPE_MAGIC).unwrap_or(text);
    let Ok(blob) = BASE64.decode(body) else {
        return Value::Null;
    };
    if blob.len() < CREDENTIAL_IV_BYTES + CREDENTIAL_TAG_BYTES {
        return Value::Null;
    }
    let mut out = Map::new();
    out.insert(
        "iv".to_string(),
        Value::String(hex_encode(&blob[..CREDENTIAL_IV_BYTES])),
    );
    out.insert(
        "tag".to_string(),
        Value::String(hex_encode(
            &blob[CREDENTIAL_IV_BYTES..CREDENTIAL_IV_BYTES + CREDENTIAL_TAG_BYTES],
        )),
    );
    out.insert(
        "ct".to_string(),
        Value::String(hex_encode(
            &blob[CREDENTIAL_IV_BYTES + CREDENTIAL_TAG_BYTES..],
        )),
    );
    Value::Object(out)
}

/// 信封正文拼装：`MR1` + base64(iv | tag | ct)。三个入参是十六进制字符串。
pub fn join_credential_envelope(iv_hex: &str, tag_hex: &str, ct_hex: &str) -> String {
    let mut blob = hex_decode(iv_hex);
    blob.extend(hex_decode(tag_hex));
    blob.extend(hex_decode(ct_hex));
    format!("{CREDENTIAL_ENVELOPE_MAGIC}{}", BASE64.encode(blob))
}

/// `path.dirname` 的 posix 归一版：`'a'` → `'.'`、`'/a'` → `'/'`、`'/a/b'` → `'/a'`。
fn posix_dirname(text: &str) -> String {
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(index) => trimmed[..index].to_string(),
    }
}

/// `path.join(dir, name)` 在「dir 是 `.` 或绝对/相对路径」两种情形下的结果。
fn posix_join(dir: &str, name: &str) -> String {
    if dir == "." || dir.is_empty() {
        return name.to_string();
    }
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// `defaultKeyPathFor(credentialFile)`：同目录下的 `.credential-key`。
///
/// 反斜杠先归一成 `/` —— 录制机器是 Windows，回放不该依赖分隔符。
pub fn default_credential_key_path(credential_file: &Value) -> String {
    let raw = text_or_empty(Some(credential_file));
    let normalized = raw.replace('\\', "/");
    let base = if normalized.is_empty() {
        ".".to_string()
    } else {
        normalized
    };
    posix_join(&posix_dirname(&base), ".credential-key")
}

/// `encodeKeyBlob(buffer)`：`MRK1:` + base64。
pub fn encode_master_key_envelope(blob_hex: &str) -> String {
    format!(
        "{MASTER_KEY_ENVELOPE_MAGIC}{}",
        BASE64.encode(hex_decode(blob_hex))
    )
}

/// `decodeKeyBlob(text)`：十六进制，或 `null`。
pub fn decode_master_key_envelope(text: &Value) -> Value {
    let Value::String(value) = text else {
        return Value::Null;
    };
    let trimmed = js_trim(value);
    let Some(body) = trimmed.strip_prefix(MASTER_KEY_ENVELOPE_MAGIC) else {
        return Value::Null;
    };
    match BASE64.decode(body) {
        Ok(blob) if !blob.is_empty() => Value::String(hex_encode(&blob)),
        _ => Value::Null,
    }
}

/// `process.env[KEY] || default`。
pub fn resolve_cookie_file(env: &Value, env_key: &str, default_path: &str) -> String {
    let from_env = text_or_empty(field(env, env_key));
    if from_env.is_empty() {
        default_path.to_string()
    } else {
        from_env
    }
}

/// `refreshConfiguredCookieStore(store, force)` 的判定与结果。
///
/// 返回 `{ value, file, refreshed }` —— `refreshed` 为真表示这一轮真的重读了文件。
pub fn refresh_cookie_store(
    cached_file: &Value,
    cached_value: &Value,
    next_file: &Value,
    force: bool,
    read_value: &Value,
) -> Value {
    let next_file_text = text_or_empty(Some(next_file));
    let cached_file_text = text_or_empty(Some(cached_file));
    let refreshed = force || cached_file_text != next_file_text;
    let value = if refreshed {
        read_value.clone()
    } else {
        cached_value.clone()
    };
    let mut out = Map::new();
    out.insert("value".to_string(), value);
    out.insert("file".to_string(), Value::String(next_file_text));
    out.insert("refreshed".to_string(), Value::Bool(refreshed));
    Value::Object(out)
}

/// `saveConfiguredCookieStore(store, value)`：先字符串化，再写盘。
///
/// 返回 `{ value, file, writes }`；`writes` 是宿主记录到的写入（一次）。
pub fn save_cookie_store(cached_file: &Value, next_file: &Value, value: &Value) -> Value {
    let stored = text_or_empty(Some(value));
    let _ = cached_file;
    let mut write = Map::new();
    write.insert("file".to_string(), next_file.clone());
    write.insert("value".to_string(), Value::String(stored.clone()));
    let mut out = Map::new();
    out.insert("value".to_string(), Value::String(stored));
    out.insert("file".to_string(), next_file.clone());
    out.insert(
        "writes".to_string(),
        Value::Array(vec![Value::Object(write)]),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn envelope_needs_24_code_units() {
        assert!(!is_credential_envelope(&json!("MR1")));
        assert!(!is_credential_envelope(&json!(format!(
            "MR1{}",
            "A".repeat(20)
        ))));
        assert!(is_credential_envelope(&json!(format!(
            "MR1{}",
            "A".repeat(21)
        ))));
    }

    #[test]
    fn envelope_round_trip() {
        let iv = "010101010101010101010101";
        let tag = "02020202020202020202020202020202";
        let ct = "0303030303030303";
        let envelope = join_credential_envelope(iv, tag, ct);
        let split = split_credential_envelope(&json!(envelope));
        assert_eq!(split["iv"], json!(iv));
        assert_eq!(split["tag"], json!(tag));
        assert_eq!(split["ct"], json!(ct));
    }

    #[test]
    fn key_path_matches_js_dirname_semantics() {
        assert_eq!(
            default_credential_key_path(&json!("/a/b/.cookie")),
            "/a/b/.credential-key"
        );
        assert_eq!(
            default_credential_key_path(&json!("cookie.txt")),
            ".credential-key"
        );
        assert_eq!(
            default_credential_key_path(&json!("/a")),
            "/.credential-key"
        );
        assert_eq!(default_credential_key_path(&json!("")), ".credential-key");
    }

    #[test]
    fn key_blob_round_trip() {
        let hex = "0707070707070707070707070707070707070707070707070707070707070707";
        let envelope = encode_master_key_envelope(hex);
        assert_eq!(decode_master_key_envelope(&json!(envelope)), json!(hex));
        assert_eq!(decode_master_key_envelope(&json!("MRK1:")), Value::Null);
        assert_eq!(decode_master_key_envelope(&json!(42)), Value::Null);
    }

    #[test]
    fn refresh_only_rereads_when_file_changes_or_forced() {
        let same = refresh_cookie_store(
            &json!("/a"),
            &json!("old"),
            &json!("/a"),
            false,
            &json!("new"),
        );
        assert_eq!(same["refreshed"], json!(false));
        assert_eq!(same["value"], json!("old"));
        let changed = refresh_cookie_store(
            &json!("/a"),
            &json!("old"),
            &json!("/b"),
            false,
            &json!("new"),
        );
        assert_eq!(changed["refreshed"], json!(true));
        assert_eq!(changed["value"], json!("new"));
        let forced = refresh_cookie_store(
            &json!("/a"),
            &json!("old"),
            &json!("/a"),
            true,
            &json!("new"),
        );
        assert_eq!(forced["value"], json!("new"));
    }
}
