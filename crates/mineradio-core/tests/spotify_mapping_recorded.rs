//! `spotify_mapping` 的回放测试：195 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-spotify-mapping.js` 生成（源码写进 `server/` 下的
//! 临时文件再 require，因为顶部有相对路径依赖）。判等一律用 `serde_json::Value`，
//! 所以键序、数字形态（`401` vs `401.0`）、`null` 与缺键都能区分开。
//!
//! 两处需要测试侧补偿：
//!
//! - `port` / `statusCode` 这类数字，JS 写出来是整数，Rust 侧 `num()` 已对齐；
//!   但仍有个别直接塞 `f64` 的地方，用 [`js_num`] 兜底。
//! - `mapPartnerSong` / `dedupeSpotifySongs` 对**非数组**入参会抛异常，源码不防御；
//!   录制器已跳过这类用例（宿主不会传），Rust 侧按空数组处理。

use mineradio_core::spotify_mapping::*;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/spotify-mapping-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        // 第一行是表头（`shape` / `generatedBy`），没有 `kind`。
        .filter(|case: &Value| case.get("kind").is_some())
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

/// 整数值给整数，避免 `12.0` 与 `12` 判不等。
fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// `Option<Value>` → JSON：`None` 在 JS 侧是 `null`。
fn opt(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

#[test]
fn recorded_spotify_mapping_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "normalize-text" => Value::String(normalize_text(arg(&args, 0))),
            "unique-list" => Value::Array(
                unique_list(arg(&args, 0))
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
            "normalize-scopes" => Value::Array(
                normalize_scopes(arg(&args, 0))
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
            "client-id-valid" => Value::Bool(client_id_looks_valid(arg(&args, 0))),
            "redirect-uri" => {
                inspect_redirect_uri(arg(&args, 0), arg(&args, 1).as_str().unwrap_or(""))
            }
            "file-config" => {
                normalize_file_config(arg(&args, 0), arg(&args, 1).as_str().unwrap_or(""))
            }
            "spotify-url" => Value::String(spotify_url(
                arg(&args, 0).as_str().unwrap_or(""),
                arg(&args, 1),
            )),
            "token-headers" => {
                token_headers(arg(&args, 0), arg(&args, 1).as_bool().unwrap_or(false))
            }
            "retry-after-ms" => js_num(retry_after_ms(arg(&args, 0))),
            "error-details" => error_details(arg(&args, 0)),
            "image" => Value::String(spotify_image(arg(&args, 0))),
            "partner-song" => opt(map_partner_song(
                arg(&args, 0),
                arg(&args, 1).as_f64().unwrap_or(0.0),
                arg(&args, 2).as_str().unwrap_or(""),
            )),
            "partner-playlist" => opt(map_partner_playlist(arg(&args, 0), arg(&args, 1))),
            "partner-account" => partner_account_as_profile(arg(&args, 0)),
            "web-track" => opt(map_spotify_track(
                arg(&args, 0),
                arg(&args, 1).as_f64().unwrap_or(0.0),
                arg(&args, 2).as_str().unwrap_or(""),
            )),
            "dedupe" => dedupe_songs(arg(&args, 0)),
            "profile" => normalize_profile(arg(&args, 0)),
            "web-playlist" => opt(map_spotify_playlist(arg(&args, 0), arg(&args, 1))),
            "counts-missing" => Value::Bool(playlist_counts_missing(arg(&args, 0))),
            "apply-counts" => {
                let (playlists, filled) = apply_playlist_track_counts(arg(&args, 0), arg(&args, 1));
                serde_json::json!({ "filled": js_num(filled), "playlists": playlists })
            }
            "library-uri" => Value::String(library_uri(arg(&args, 0), arg(&args, 1))),
            "lrc-timestamp" => Value::String(lrc_timestamp(arg(&args, 0))),
            "wait-label" => Value::String(wait_label(arg(&args, 0))),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 195, "用例条数应与录制时一致");
}
