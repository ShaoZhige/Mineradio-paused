//! `netease_mapping` 的回放测试：265 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-netease-mapping.js` 生成。录制器**不 require server.js**
//! （顶层会读凭据并触发 safeStorage 覆盖），而是用
//! `scripts/lib/extract-source-function.js` 按函数名切片。
//!
//! 唯一的一处刻意偏离：`mapArtists('abc')` 在原实现里抛
//! `String.prototype.map is not a function`，fixture 记成 `{"ok":false}`；
//! Rust 侧不崩、返回空表（这是修好而不是改坏：上游偶尔给字符串，原版会 500）。

use mineradio_core::netease_mapping::*;
use serde_json::{json, Value};

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/netease-mapping-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn artists_value(artists: &[SourceArtist]) -> Value {
    Value::Array(artists.iter().map(SourceArtist::to_value).collect())
}

fn profiles_value(profiles: &[MediaProfile]) -> Value {
    Value::Array(
        profiles
            .iter()
            .map(|profile| {
                json!({
                    "br": js_num(profile.br),
                    "size": js_num(profile.size),
                    "duration": js_num(profile.duration),
                    "sr": js_num(profile.sr),
                })
            })
            .collect(),
    )
}

#[test]
fn recorded_netease_mapping_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        // `mapArtists` 的退化入参：原实现抛异常，我们返回空表。
        if kind == "map-artists" {
            let threw = expected.get("ok").and_then(Value::as_bool) == Some(false);
            let actual = Value::Array(map_artists(arg(&args, 0)));
            if threw {
                assert_eq!(
                    actual,
                    json!([]),
                    "[map-artists / {note}] 原实现会抛，我们应安全返回空表"
                );
            } else {
                assert_eq!(
                    json!({ "ok": true, "value": actual }),
                    *expected,
                    "[map-artists / {note}] 结果不一致"
                );
            }
            total += 1;
            continue;
        }

        let actual: Value = match kind {
            "restriction" => classify_netease_restriction(arg(&args, 0), arg(&args, 1)),
            "map-song" => map_song_record(arg(&args, 0)),
            "map-playlist" => map_discover_playlist(arg(&args, 0), arg(&args, 1)),
            "map-daily" => Value::Array(map_daily_recommendation_songs(arg(&args, 0))),
            "map-pl-meta" => map_netease_playlist_meta(arg(&args, 0), arg(&args, 1)),
            "match-text" => Value::String(source_match_text(arg(&args, 0))),
            "match-duration" => js_num(source_match_duration_ms(arg(&args, 0))),
            "match-artists" => artists_value(&source_match_artists(arg(&args, 0))),
            "match-versions" => Value::Array(
                source_match_version_tokens(arg(&args, 0))
                    .into_iter()
                    .map(|token| Value::String(token.to_string()))
                    .collect(),
            ),
            "match-profiles" => profiles_value(&source_match_media_profiles(arg(&args, 0))),
            "match-fingerprint" => {
                Value::from(source_match_fingerprint_count(arg(&args, 0), arg(&args, 1)) as i64)
            }
            "match-artist-set" => Value::Bool(source_match_artist_set_equal(
                &source_match_artists(arg(&args, 0)),
                &source_match_artists(arg(&args, 1)),
            )),
            "match-score" => js_num(source_match_candidate_score(arg(&args, 0), arg(&args, 1))),
            "match-cache-key" => {
                Value::String(source_match_cache_key(arg(&args, 0), arg(&args, 1)))
            }
            "match-hint-artists" => artists_value(&source_match_hint_artists(arg(&args, 0))),
            "merge-match-song" => {
                merge_source_match_song(arg(&args, 0), arg(&args, 1), arg(&args, 2))
            }
            "unique-songs" => Value::Array(unique_songs_by_key(arg(&args, 0))),
            "merge-playlists" => {
                let mut target = Vec::new();
                let mut seen = std::collections::HashSet::new();
                merge_unique_playlists(&mut target, arg(&args, 0), &mut seen);
                Value::Array(target)
            }
            "raw-track-key" => {
                let fallback = arg(&args, 1).as_str().unwrap_or("");
                Value::String(raw_track_key(arg(&args, 0), fallback))
            }
            "merge-tracks" => {
                let mut target = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let added = merge_unique_tracks(&mut target, arg(&args, 0), &mut seen);
                json!({ "added": added, "target": target })
            }
            "lyric-node-text" => {
                let key = arg(&args, 1).as_str().unwrap_or("lrc");
                Value::String(lyric_node_text(arg(&args, 0), key))
            }
            "lyric-flags" => {
                let body = arg(&args, 0);
                json!({
                    "primary": lyric_body_has_primary(body),
                    "translation": lyric_body_has_translation(body),
                    "cacheable": should_cache_lyric_body(body),
                })
            }
            "merge-lyric" => merge_lyric_bodies(arg(&args, 0), arg(&args, 1)),
            "lyric-payload" => {
                let source = arg(&args, 1).as_str().unwrap_or("");
                lyric_payload_from_body(arg(&args, 0), source)
            }
            other => panic!("未知的用例类型：{other}"),
        };

        assert_eq!(&actual, expected, "[{kind} / {note}] 结果不一致");
        total += 1;
    }
    assert_eq!(total, 270, "用例条数应与录制时一致");
}
