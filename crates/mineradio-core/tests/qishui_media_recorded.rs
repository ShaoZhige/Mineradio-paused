//! `qishui_media` 的回放测试：189 条用例逐条与真实 JS 比对。
//!
//! fixture 由 `scripts/record-qishui-media.js` 生成。判等一律用 `serde_json::Value`，
//! 所以键序、数字形态（`215` vs `215.0`）、`null` 与缺键都能区分开。
//!
//! 歌词缓存是这一刀唯一的外部状态：用例把"映射时顺手写进缓存的那份 payload"
//! 也录了下来（`scripts` 里通过 `__probe.readLyricCache` 读取），这里用
//! [`RecordingLyrics`] 收到的内容逐条对照。

use std::collections::HashMap;

use mineradio_core::qishui_media::*;
use serde_json::Value;

struct RecordingLyrics {
    entries: HashMap<String, Value>,
}

impl RecordingLyrics {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn get(&self, id: &str) -> Option<&Value> {
        self.entries.get(id)
    }
}

impl LyricCacheSink for RecordingLyrics {
    fn put(&mut self, id: &str, payload: Value) {
        // JS 的 `Map.set` 是覆盖语义，后写的胜。
        self.entries.insert(id.to_string(), payload);
    }
}

fn cases() -> Vec<Value> {
    let raw = include_str!("fixtures/qishui-media-cases.jsonl");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture 每行都是合法 JSON"))
        .collect()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

/// `num()` 的测试侧等价物：整数值给整数，避免 `12.0` 与 `12` 判不等。
fn js_num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn opts_flag(args: &[Value], index: usize, key: &str) -> bool {
    let opts = arg(args, index);
    opts.as_object()
        .and_then(|map| map.get(key))
        .map(mineradio_core::js::js_truthy)
        .unwrap_or(false)
}

fn assert_cache(sink: &RecordingLyrics, id: &str, expected: &Value, note: &str) {
    let actual = sink.get(id);
    if expected.is_null() {
        assert!(
            actual.is_none(),
            "[{note}] 不该写缓存，实际写了：{actual:?}"
        );
        return;
    }
    let actual = actual.unwrap_or_else(|| panic!("[{note}] 应该写缓存，实际没有"));
    assert_eq!(actual, expected, "[{note}] 缓存 payload 不一致");
}

#[test]
fn recorded_qishui_media_matches_js() {
    let mut total = 0;
    for case in cases() {
        let kind = case["kind"].as_str().expect("kind");
        let note = case["note"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected = &case["expected"];

        let actual: Value = match kind {
            "extract-media-list" => extract_media_list(arg(&args, 0)),
            "artists" => artists(
                arg(&args, 0),
                arg(&args, 1),
                arg(&args, 2),
                arg(&args, 3),
                arg(&args, 4),
            ),
            "lyric-payload" => {
                let mut sink = RecordingLyrics::new();
                let payload = lyric_payload(
                    arg(&args, 0),
                    arg(&args, 1),
                    arg(&args, 2),
                    arg(&args, 3).as_str().unwrap_or(""),
                    &mut sink,
                    1_780_315_200_000.0,
                );
                assert_eq!(&payload, &expected["payload"], "[{note}] 返回值不一致");
                assert_cache(
                    &sink,
                    arg(&args, 3).as_str().unwrap_or(""),
                    &expected["cache"],
                    note,
                );
                payload
            }
            "cache-lyric" => {
                let source = arg(&args, 3).as_str().unwrap_or("");
                let payload = cache_lyric(
                    arg(&args, 0),
                    arg(&args, 1),
                    arg(&args, 2),
                    source,
                    1_780_315_200_000.0,
                );
                match payload {
                    Some(payload) => {
                        assert_eq!(&payload, expected, "[{note}] 缓存 payload 不一致");
                        payload
                    }
                    None => {
                        assert!(expected.is_null(), "[{note}] 应该返回 payload");
                        Value::Null
                    }
                }
            }
            "map-media" => {
                let mut sink = RecordingLyrics::new();
                let song = map_media(
                    arg(&args, 0),
                    arg(&args, 1).as_f64().unwrap_or(0.0) as usize,
                    arg(&args, 2).as_str().unwrap_or(""),
                    opts_flag(&args, 3, "directPlayable"),
                    &mut sink,
                    1_780_315_200_000.0,
                );
                match song {
                    Some(song) => {
                        assert_eq!(&song, &expected["song"], "[{note}] 映射结果不一致");
                        let id = song["id"].as_str().unwrap_or("").to_string();
                        assert_cache(&sink, &id, &expected["cache"], note);
                        song
                    }
                    None => {
                        assert!(expected["song"].is_null(), "[{note}] 不该返回 null");
                        Value::Null
                    }
                }
            }
            "dedupe-songs" => dedupe_songs(arg(&args, 0)),
            "map-media-list" => {
                let mut sink = RecordingLyrics::new();
                let songs = map_media_list(
                    arg(&args, 0),
                    arg(&args, 1).as_str().unwrap_or(""),
                    opts_flag(&args, 2, "directPlayable"),
                    &mut sink,
                    1_780_315_200_000.0,
                );
                assert_eq!(&songs, &expected["songs"], "[{note}] 列表不一致");
                for entry in expected["caches"].as_array().cloned().unwrap_or_default() {
                    let id = entry["id"].as_str().unwrap_or("");
                    assert_cache(&sink, id, &entry["cache"], note);
                }
                songs
            }
            "playlist-like-name" => Value::Bool(playlist_like_name(arg(&args, 0))),
            "playlist-primary-like-name" => Value::Bool(playlist_primary_like_name(arg(&args, 0))),
            "playlist-id" => Value::String(playlist_id_from_item(arg(&args, 0))),
            "playlist-name" => Value::String(playlist_name_from_item(arg(&args, 0))),
            "playlist-cover" => Value::String(playlist_cover_from_item(arg(&args, 0))),
            "playlist-count" => js_num(playlist_track_count_from_item(arg(&args, 0))),
            "playlist-cards" => extract_playlist_cards(arg(&args, 0)),
            "virtual-playlist" => build_virtual_playlist(
                arg(&args, 0).as_str().unwrap_or(""),
                arg(&args, 1).as_str().unwrap_or(""),
                arg(&args, 2),
                arg(&args, 3),
            ),
            "feed-playlist" => build_feed_playlist(arg(&args, 0)),
            "public-item" => {
                let mut sink = RecordingLyrics::new();
                let song = map_public_item(
                    arg(&args, 0),
                    arg(&args, 1).as_f64().unwrap_or(0.0) as usize,
                    arg(&args, 2).as_str().unwrap_or(""),
                    &mut sink,
                    1_780_315_200_000.0,
                );
                match song {
                    Some(song) => {
                        assert_eq!(&song, &expected["song"], "[{note}] 映射结果不一致");
                        let id = song["id"].as_str().unwrap_or("").to_string();
                        assert_cache(&sink, &id, &expected["cache"], note);
                        song
                    }
                    None => {
                        assert!(expected["song"].is_null(), "[{note}] 不该返回 null");
                        Value::Null
                    }
                }
            }
            "search-comparable" => Value::String(search_comparable(arg(&args, 0))),
            "public-score" => js_num(public_search_score(arg(&args, 0), arg(&args, 1))),
            "rank-public" => rank_public_songs(arg(&args, 0), arg(&args, 1), arg(&args, 2)),
            "pc-search-items" => extract_pc_search_items(arg(&args, 0)),
            "collection-ids" => collection_ids(arg(&args, 0)),
            "write-enabled" => Value::Bool(write_enabled(arg(&args, 0))),
            "comment-list" => extract_comment_list(arg(&args, 0)),
            "map-comment" => map_comment(arg(&args, 0)),
            "lyric-text-node" => Value::String(lyric_text_from_node(arg(&args, 0))),
            "extract-lyrics" => extract_lyrics(arg(&args, 0)),
            "primary-track" => primary_track_from_v2(arg(&args, 0)),
            "track-player" => track_player_from_v2(arg(&args, 0), arg(&args, 1)),
            "collect-streams" => collect_track_v2_streams(arg(&args, 0)),
            "seo-vip-signal" => seo_vip_only_signal(arg(&args, 0)),
            "url-with-auth" => Value::String(url_with_auth(arg(&args, 0), arg(&args, 1))),
            "vip-client-hint" => vip_client_hint(arg(&args, 0)),
            "seo-result" => seo_playback_result(arg(&args, 0), arg(&args, 1)),
            "restriction" => {
                let extra = arg(&args, 3);
                restriction(
                    arg(&args, 0).as_str().unwrap_or(""),
                    arg(&args, 1).as_str().unwrap_or(""),
                    arg(&args, 2).as_str().unwrap_or(""),
                    if extra.is_null() { None } else { Some(extra) },
                )
            }
            "unknown-membership" => unknown_membership(arg(&args, 0)),
            other => panic!("未知的 kind：{other}"),
        };

        if !matches!(
            kind,
            "lyric-payload" | "cache-lyric" | "map-media" | "map-media-list" | "public-item"
        ) {
            assert_eq!(&actual, expected, "[{kind}/{note}] 结果不一致");
        }
        total += 1;
    }
    assert_eq!(total, 189, "用例条数变了，确认是不是录制器少跑了一段");
}
