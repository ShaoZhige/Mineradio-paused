//! `kugou_mapping` 的回放测试。
//!
//! fixture 由 `scripts/record-kugou-mapping.js` 生成：源码写进临时文件、末尾追加
//! `module.exports.__probe = {…}` 再 `require` —— 录的是真实源码路径。
//!
//! 表头里除了 `fixedNow` 还有 `fixedRandom`：`createKugouMid` 的 `mid` 兜底会读
//! `Math.random()`，不钉住的话 md5 每次都不一样。

use std::fs;
use std::path::PathBuf;

use mineradio_core::js::js_stringify;
use mineradio_core::kugou_credentials::extract_auth;
use mineradio_core::kugou_mapping::{
    audio_referer, build_gateway_params, build_h5_params, build_song_resource,
    decode_lyric_content, extract_gateway_playlist_lists, extract_guess_song_list,
    favorite_list_id_from_item, hash_candidates_from_song, is_favorite_playlist_name,
    is_primary_favorite_playlist_name, map_artists, map_playlist_item, map_playlist_track,
    map_search_item, normalize_web_role_info_payload, pick_favorite_playlist,
    pick_profile_from_lists, playlist_display_name, profile_cache_key,
    unknown_web_membership_payload,
};
use serde_json::{json, Value};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("kugou-mapping-cases.jsonl")
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

#[test]
fn replayed_cases_match_the_recorded_js_output() {
    let raw = fs::read_to_string(fixture_path())
        .expect("读不到 fixture，先跑 npm run kugoumapping:record");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(lines.len() > 1, "fixture 至少要有表头 + 一条用例");

    let head: Value = serde_json::from_str(lines[0]).expect("表头不是合法 JSON");
    assert_eq!(head["shape"], "kugou-mapping/1");
    let now_ms = head["fixedNow"].as_f64().expect("表头缺 fixedNow");
    let random = head["fixedRandom"].as_f64().expect("表头缺 fixedRandom");

    let mut seen = 0usize;
    for line in &lines[1..] {
        let case: Value = serde_json::from_str(line).expect("用例不是合法 JSON");
        let kind = case["kind"].as_str().expect("用例要有 kind");
        let note = case["note"].as_str().unwrap_or("");
        let args: Vec<Value> = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let tag = format!("{kind} / {note}");

        // 对象与数字一律走 `js_stringify`：键序与 `1.0` → `1` 都在这层归一。
        let same = |actual: Value| {
            assert_eq!(
                js_stringify(&actual),
                js_stringify(expected),
                "{tag}: 结果不一致"
            );
        };

        match kind {
            "h5-params" => {
                let auth = extract_auth(&arg(&args, 0));
                same(build_h5_params(Some(&auth), &arg(&args, 1), now_ms, random));
            }
            "gateway-params" => {
                let auth = extract_auth(&arg(&args, 0));
                same(build_gateway_params(
                    Some(&auth),
                    &arg(&args, 1),
                    now_ms,
                    random,
                ));
            }
            "artists" => same(Value::Array(map_artists(&arg(&args, 0)))),
            "search-item" => same(map_search_item(&arg(&args, 0))),
            "playlist-item" => same(map_playlist_item(&arg(&args, 0))),
            "playlist-track" => same(map_playlist_track(&arg(&args, 0))),
            "hash-candidates" => same(Value::Array(hash_candidates_from_song(
                &arg(&args, 0),
                &arg(&args, 1),
            ))),
            "lyric" => same(Value::String(decode_lyric_content(&arg(&args, 0)))),
            "unknown-payload" => same(unknown_web_membership_payload()),
            "web-role" => {
                let auth = extract_auth(&arg(&args, 1));
                same(normalize_web_role_info_payload(&arg(&args, 0), Some(&auth)));
            }
            "profile-key" => {
                let auth = extract_auth(&arg(&args, 0));
                same(Value::String(profile_cache_key(&auth)));
            }
            "profile-pick" => {
                let auth = extract_auth(&arg(&args, 1));
                same(pick_profile_from_lists(&arg(&args, 0), &auth));
            }
            "audio-referer" => same(Value::String(audio_referer(&arg(&args, 0)))),
            "playlist-lists" => same(extract_gateway_playlist_lists(&arg(&args, 0))),
            "favorite-name" => {
                let name = arg(&args, 0);
                same(json!({
                    "loose": is_favorite_playlist_name(&name),
                    "primary": is_primary_favorite_playlist_name(&name),
                }));
            }
            "display-name" => same(Value::String(playlist_display_name(&arg(&args, 0)))),
            "favorite-pick" => same(pick_favorite_playlist(&arg(&args, 0))),
            "favorite-list-id" => same(Value::String(favorite_list_id_from_item(&arg(&args, 0)))),
            "song-resource" => same(build_song_resource(&arg(&args, 0))),
            "guess-list" => same(extract_guess_song_list(&arg(&args, 0))),
            other => panic!("未知的用例类型：{other}"),
        }
        seen += 1;
    }

    assert!(seen >= 150, "只回放了 {seen} 条，fixture 好像被截断了");
}
