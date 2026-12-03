//! `qq_common` 的回放测试：264 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-qq-common.js` 生成。录制器不 require `server.js`
//! （顶层会读凭据触发 safeStorage 覆盖），用 `scripts/lib/extract-source-function.js`
//! 切片；切片函数引用的模块级 `qqCookie` 与 `qq-vip-api` 导出由 preamble 补齐。
//!
//! `Date.now` 在录制时固定成 `1700000000000`，Rust 侧把同一个数当参数传。

use mineradio_core::qq_common::*;
use serde_json::Value;

const FIXED_NOW: f64 = 1_700_000_000_000.0;

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/qq-common-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn arg_str(args: &[Value], index: usize) -> &str {
    arg(args, index).as_str().unwrap_or("")
}

fn arg_bool(args: &[Value], index: usize) -> bool {
    arg(args, index).as_bool().unwrap_or(false)
}

fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn hex_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    (0..bytes.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap_or_default())
        .collect()
}

#[test]
fn recorded_qq_common_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "parse-cookie" => parse_cookie_string(arg(&args, 0)),
            "serialize-cookie" => Value::String(serialize_cookie_object(arg(&args, 0))),
            "normalize-uin" => Value::String(normalize_qq_uin(arg(&args, 0))),
            "cookie-uin" => Value::String(qq_cookie_uin(arg(&args, 0))),
            "cookie-playback-key" => Value::String(qq_cookie_playback_key(arg(&args, 0))),
            "cookie-music-key" => Value::String(qq_cookie_music_key(arg(&args, 0))),
            "decode-cookie-value" => Value::String(decode_qq_cookie_value(arg(&args, 0))),
            "cookie-nickname" => Value::String(qq_cookie_nickname(arg(&args, 0), arg(&args, 1))),
            "cookie-avatar" => Value::String(qq_cookie_avatar(arg(&args, 0), arg(&args, 1))),
            "normalize-cookie-input" => Value::String(normalize_qq_cookie_input(arg(&args, 0))),
            "qq-restriction" => classify_qq_restriction(arg(&args, 0), arg(&args, 1)),
            "truthy-hint" => Value::Bool(truthy_qq_playback_hint(arg(&args, 0))),
            "qq-member-hints" => Value::Bool(qq_playback_member_hints(arg(&args, 0))),
            "audio-magic" => {
                Value::String(audio_probe_magic(&hex_decode(arg_str(&args, 0))).to_string())
            }
            "is-liked-playlist" => Value::Bool(is_qq_liked_playlist_id(arg(&args, 0))),
            "is-favorite-playlist" => Value::Bool(is_qq_favorite_playlist(arg(&args, 0))),
            "is-qzone-playlist" => Value::Bool(is_qzone_background_playlist(arg(&args, 0))),
            "map-qq-playlist" => map_qq_playlist(arg(&args, 0), arg_str(&args, 1)),
            "album-cover" => Value::String(qq_album_cover(arg(&args, 0), arg(&args, 1))),
            "singer-avatar" => Value::String(qq_singer_avatar(arg(&args, 0), arg(&args, 1))),
            "map-qq-artists" => Value::Array(map_qq_artists(arg(&args, 0))),
            "map-qq-smart-song" => map_qq_smart_song(arg(&args, 0)),
            "map-qq-track" => map_qq_track(arg(&args, 0), arg(&args, 1)),
            "map-qq-playlist-track" => map_qq_playlist_track(arg(&args, 0)),
            "map-qq-comment" => map_qq_comment(arg(&args, 0)),
            "vip-sync-state" => with_qq_vip_sync_state(arg(&args, 0), arg_bool(&args, 1)),
            "vip-sync-state-no-probe" => with_qq_vip_sync_state(arg(&args, 0), arg_bool(&args, 1)),
            "merge-vip-status" => {
                merge_qq_vip_status(arg(&args, 0), arg(&args, 1), arg_str(&args, 2), FIXED_NOW)
            }
            "normalize-qq-profile" | "normalize-qq-profile-cookie" => normalize_qq_profile(
                arg(&args, 0),
                arg(&args, 1),
                arg_bool(&args, 2),
                FIXED_NOW as i64,
            ),
            "qq-search-sign" => Value::String(qq_search_sign(arg_str(&args, 0))),
            "normalize-qq-song-id" => js_num(normalize_qq_song_id(arg(&args, 0))),
            "decode-html-entities" => Value::String(decode_html_entities(arg(&args, 0))),
            "decode-qq-lyric" => Value::String(decode_qq_lyric_text(arg(&args, 0))),
            "first-populated" => mineradio_core::js::first_populated_object(arg(&args, 0)),
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 266, "用例条数应与录制时一致");
}
