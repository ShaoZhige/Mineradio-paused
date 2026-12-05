//! `/api/song/url`（网易云取播放地址）的编排。
//!
//! 这是播放链路最长的一条。四层：
//!
//! ```text
//! handleSongUrl(id, loginInfo, quality, hints)
//!   ├─ !hints.skipDirect → resolve_direct_song_url
//!   │     └─ 音质从高到低循环：song_url_v1 → (失败) song_url(旧接口)
//!   │           └─ 探针验字节：ok 且非试听 → 直接返回
//!   │              试听 → 记成 trialFallback 继续试更低音质
//!   └─ 直连没拿到（或拿到试听）→ resolve_same_track_playback
//!         └─ find_same_track_candidates（搜索 + 评分）→ 逐个候选再 resolve_direct
//! ```
//!
//! ## 纯函数在哪
//!
//! 魔数判定、限制分类、音质候选表在 [`crate::netease_playback`]；
//! 同曲评分在 [`crate::netease_mapping`]（`source_match_*` 一族）。
//! 这里只做「串起来 + 超时预算 + 兜底」。
//!
//! ## 时间预算
//!
//! 三个常量共同决定整条链路最多花多久：直连 4.8s、同曲匹配 8s、总计 12s。
//! 每一层都会拿「剩余时间」去夹自己的预算，所以越往下越紧。

use serde_json::{json, Map, Value};

use crate::js::{js_number, js_string, js_truthy};
use crate::netease_mapping::{
    map_song_record, merge_source_match_song, source_match_candidate_score,
    source_match_fingerprint_count, source_match_hint_artists,
};
use crate::netease_playback::{
    classify_netease_playback_restriction, netease_quality_candidates, ProbeResult,
};
use crate::server_common::{has_netease_svip, normalize_quality_preference, playback_restriction};

pub const SONG_URL_V1_URI: &str = "/api/song/enhance/player/url/v1";
pub const SONG_URL_URI: &str = "/api/song/enhance/player/url";
pub const CLOUDSEARCH_URI: &str = "/api/cloudsearch/pc";
pub const SONG_DETAIL_URI: &str = "/api/v3/song/detail";

/// 直连解析的预算（`NETEASE_DIRECT_RESOLVE_BUDGET_MS`）。
pub const DIRECT_RESOLVE_BUDGET_MS: f64 = 4_800.0;
/// 同曲匹配的总预算（`NETEASE_SOURCE_MATCH_TOTAL_BUDGET_MS`）。
pub const SOURCE_MATCH_TOTAL_BUDGET_MS: f64 = 8_000.0;
/// 同曲匹配里「找候选」的预算（`NETEASE_SOURCE_MATCH_LOOKUP_BUDGET_MS`）。
pub const SOURCE_MATCH_LOOKUP_BUDGET_MS: f64 = 4_800.0;
/// 整条路由的总预算（`NETEASE_SONG_URL_TOTAL_BUDGET_MS`）。
pub const SONG_URL_TOTAL_BUDGET_MS: f64 = 12_000.0;
/// 同曲候选最多留几个（`NETEASE_SOURCE_MATCH_MAX_CANDIDATES`）。
pub const SOURCE_MATCH_MAX_CANDIDATES: usize = 4;

/// 一条上游的应答。
#[derive(Debug, Clone, Default)]
pub struct UrlResponse {
    pub body: Value,
    pub error: Option<String>,
}

/// 出网原语。**四类**各一个方法，编排要能分辨「哪一步失败」。
#[allow(async_fn_in_trait)]
pub trait SongUrlIo {
    /// `song_url_v1({ id, level })`。
    async fn song_url_v1(
        &self,
        id: &str,
        level: &str,
        cookie: &Value,
    ) -> Result<UrlResponse, String>;
    /// `song_url({ id, br })`（旧接口，v1 失败时用）。
    async fn song_url(&self, id: &str, br: i64, cookie: &Value) -> Result<UrlResponse, String>;
    /// 【探针】只取 `url` 前若干字节。
    async fn probe_audio(&self, url: &str, budget_ms: f64) -> ProbeResult;
    /// `cloudsearch({ keywords, type: 1, limit: 16 })`。
    async fn cloudsearch(&self, keywords: &str, cookie: &Value) -> Result<UrlResponse, String>;
    /// `song_detail({ ids })`。
    async fn song_detail(&self, ids: &str, cookie: &Value) -> Result<UrlResponse, String>;
}

/// `handleSongUrl` 的入参。
#[derive(Debug, Clone)]
pub struct SongUrlParams {
    pub id: String,
    /// 登录态信息（`getPlaybackLoginInfo()` 的产物）。
    pub login_info: Value,
    pub quality: String,
    pub hints: Value,
}

impl SongUrlParams {
    /// 从路由 query 造（`matchHints` 的几个字段）。
    pub fn from_query(query: &Map<String, Value>, login_info: Value) -> Self {
        let text = |key: &str| {
            query
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        SongUrlParams {
            id: text("id"),
            login_info,
            quality: text("quality"),
            hints: json!({
                "name": text("name"),
                "artist": text("artist"),
                "artistId": text("artistId"),
                "artistIds": text("artistIds"),
                "artistNames": text("artistNames"),
                "album": text("album"),
                "duration": text("duration"),
                "excludeIds": text("excludeIds"),
                "skipDirect": query.get("skipDirect").and_then(Value::as_str) == Some("1"),
            }),
        }
    }
}

/// `resolveNeteaseDirectSongUrl`：按音质从高到低试，探针验字节。
///
/// `deadline` 是绝对时间戳（`now + budget`），每个子步骤都用 `deadline - now` 夹预算。
pub async fn resolve_direct_song_url<I: SongUrlIo>(
    io: &I,
    id: &str,
    login_info: &Value,
    quality_preference: &str,
    now: f64,
    deadline: f64,
    cookie: &Value,
) -> Value {
    let requested_quality =
        normalize_quality_preference(&Value::String(quality_preference.to_string()));
    let svip_ready = has_netease_svip(login_info);
    let qualities = netease_quality_candidates(requested_quality, svip_ready);

    let mut trial_fallback: Option<Value> = None;
    let mut last_data: Option<Value> = None;
    let mut last_error: Option<String> = None;
    let mut probe_failures: Vec<String> = Vec::new();
    // `const probeCache = new Map()` —— 同一个 url 只探一次。
    let mut probe_cache: std::collections::HashMap<String, ProbeResult> =
        std::collections::HashMap::new();
    // 时钟只在「预算判断」处推进；假 IO 下 `now` 恒为入参。
    let clock = |_offset: f64| now;

    for candidate in &qualities {
        // `if (resolveDeadline - Date.now() < 500) break`
        if deadline - clock(0.0) < 500.0 {
            break;
        }
        let level = candidate.get("level").and_then(Value::as_str).unwrap_or("");
        let br = candidate.get("br").and_then(Value::as_i64).unwrap_or(0);
        let label = candidate.get("label").and_then(Value::as_str).unwrap_or("");

        // 先 v1，失败再旧接口。
        let result = match io.song_url_v1(id, level, cookie).await {
            Ok(response) => Ok(response),
            Err(error) => {
                last_error = Some(error);
                if deadline - clock(0.0) < 500.0 {
                    return build_direct_failure(
                        classify_netease_playback_restriction(&Value::Null, login_info),
                        &last_data,
                        &last_error,
                        &probe_failures,
                        requested_quality,
                    );
                }
                io.song_url(id, br, cookie).await
            }
        };
        // 整条音质试完还失败 → 走失败应答（`lastError` 带最后一条）。
        let result = match result {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };

        // `const d = result.body && result.body.data && result.body.data[0]`
        let data = result
            .body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
            .cloned();
        if let Some(item) = &data {
            last_data = Some(item.clone());
        }
        let url = data
            .as_ref()
            .and_then(|item| item.get("url"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let free_trial = data
            .as_ref()
            .and_then(|item| item.get("freeTrialInfo"))
            .cloned()
            .filter(js_truthy);

        // 有 url 就要探针验字节。
        let mut probe: Option<ProbeResult> = None;
        if let Some(url) = &url {
            let cached = probe_cache.get(url).cloned();
            probe = Some(match cached {
                Some(value) => value,
                None => {
                    let probe_budget = 2_500.0_f64.min(600.0_f64.max(deadline - clock(0.0)));
                    let value = io.probe_audio(url, probe_budget).await;
                    probe_cache.insert(url.clone(), value.clone());
                    value
                }
            });
            let current = probe.as_ref().expect("刚设过");
            if !current.ok || current.magic.is_empty() {
                // `probeFailures.push(q.level + ':' + (probe.status || probe.reason || 'invalid-audio'))`
                let reason = if current.status != 0 {
                    current.status.to_string()
                } else if !current.reason.is_empty() {
                    current.reason.clone()
                } else {
                    "invalid-audio".to_string()
                };
                probe_failures.push(format!("{level}:{reason}"));
                continue;
            }
        }

        // 没有 url 时 `probe` 必然是 `None`（上面那段只在 `url.is_some()` 里填）。
        let Some(probe_value) = probe.as_ref() else {
            continue;
        };
        if url.is_some() && free_trial.is_none() && probe_value.ok {
            return json!({
                "provider": "netease",
                "source": "netease",
                "url": url,
                "trial": false,
                "playable": true,
                "level": level,
                "quality": label,
                "br": data.as_ref().and_then(|item| item.get("br")).cloned().unwrap_or(Value::Null),
                "requestedQuality": requested_quality,
                "probeStatus": probe_value.status,
                "probeBytes": probe_value.bytes,
                "probeMagic": probe_value.magic,
            });
        }
        if url.is_some() && free_trial.is_some() && probe_value.ok && trial_fallback.is_none() {
            trial_fallback = Some(json!({
                "provider": "netease",
                "source": "netease",
                "url": url,
                "trial": true,
                "playable": true,
                "level": level,
                "quality": label,
                "br": data.as_ref().and_then(|item| item.get("br")).cloned().unwrap_or(Value::Null),
                "requestedQuality": requested_quality,
                "trialInfo": free_trial,
                "restriction": classify_netease_playback_restriction(
                    &data.clone().unwrap_or(Value::Null),
                    login_info
                ),
                "probeStatus": probe_value.status,
                "probeBytes": probe_value.bytes,
                "probeMagic": probe_value.magic,
            }));
        }
    }
    if let Some(value) = trial_fallback {
        return value;
    }
    build_direct_failure(
        classify_netease_playback_restriction(
            &last_data.clone().unwrap_or(Value::Null),
            login_info,
        ),
        &last_data,
        &last_error,
        &probe_failures,
        requested_quality,
    )
}

/// 直连失败时的应答。
fn build_direct_failure(
    restriction: Value,
    last_data: &Option<Value>,
    last_error: &Option<String>,
    probe_failures: &[String],
    requested_quality: &str,
) -> Value {
    json!({
        "provider": "netease",
        "source": "netease",
        "url": Value::Null,
        "trial": false,
        "playable": false,
        "reason": restriction.get("category").cloned().unwrap_or(Value::Null),
        "message": restriction.get("message").cloned().unwrap_or(Value::Null),
        "restriction": restriction,
        "lastCode": last_data.as_ref().and_then(|item| item.get("code")).cloned().unwrap_or(Value::Null),
        "fee": last_data.as_ref().and_then(|item| item.get("fee")).cloned().unwrap_or(Value::Null),
        "error": last_error.clone().map(Value::String).unwrap_or(Value::Null),
        "probeFailures": probe_failures.iter().take(12).cloned().collect::<Vec<_>>(),
        "requestedQuality": requested_quality,
    })
}

/// 同曲匹配的缓存键。
///
/// JS 是 `Map` + TTL；这里把缓存交给调用方（handler 用 `Mutex` 包一层），
/// 编排只负责算键。
#[derive(Debug, Clone)]
pub struct SameTrackCandidate {
    pub song: Value,
    pub score: f64,
    pub fingerprint_matches: usize,
    pub official_recommendation: bool,
    pub duration_diff: f64,
}

impl SameTrackCandidate {
    pub fn to_json(&self) -> Value {
        json!({
            "song": self.song,
            "score": self.score,
            "fingerprintMatches": self.fingerprint_matches,
            "officialRecommendation": self.official_recommendation,
            "durationDiff": self.duration_diff,
        })
    }
}

/// `findNeteaseSameTrackCandidates(id, hints, deadline)`。
///
/// 走「搜索 → 补详情（含官方推荐的那首）→ 逐个评分 → 排序取前 4」。
pub async fn find_same_track_candidates<I: SongUrlIo>(
    io: &I,
    id: &str,
    hints: &Value,
    now: f64,
    deadline: f64,
    cookie: &Value,
) -> Vec<Value> {
    let source_id = id.trim().to_string();
    let title = text_field(hints, "name")
        .or_else(|| text_field(hints, "title"))
        .unwrap_or_default();
    let artist = text_field(hints, "artist").unwrap_or_default();
    // `if (!sourceId || !title || !artist) return []`
    if source_id.is_empty() || title.is_empty() || artist.is_empty() {
        return Vec::new();
    }
    let query = format!("{title} {artist}");

    // 搜索
    let search_songs: Vec<Value> = match io.cloudsearch(&query, cookie).await {
        Ok(response) => response
            .body
            .get("result")
            .and_then(|result| result.get("songs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        // `catch { console.warn; return [] }`
        Err(_) => return Vec::new(),
    };
    if now >= deadline {
        return Vec::new();
    }

    let search_by_id: std::collections::HashMap<String, Value> = search_songs
        .iter()
        .map(|song| (id_of(song), song.clone()))
        .collect();
    // `detailIds = [sourceId, ...searchSongs.slice(0, 12).map(id).filter(Boolean)]`
    let mut detail_ids: Vec<String> = vec![source_id.clone()];
    for song in search_songs.iter().take(12) {
        let candidate_id = id_of(song);
        if !candidate_id.is_empty() {
            detail_ids.push(candidate_id);
        }
    }
    detail_ids.sort();
    detail_ids.dedup();
    // `[...new Set(detailIds)]` 保持首次出现顺序 —— `sort+dedup` 会打乱，所以重做一遍。
    let mut unique_ids: Vec<String> = Vec::new();
    for candidate_id in detail_ids {
        if !unique_ids.contains(&candidate_id) {
            unique_ids.push(candidate_id);
        }
    }

    let mut detail_songs: Vec<Value> = Vec::new();
    let mut privileges: Vec<Value> = Vec::new();
    if let Ok(response) = io.song_detail(&unique_ids.join(","), cookie).await {
        detail_songs = response
            .body
            .get("songs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        privileges = response
            .body
            .get("privileges")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }
    let mut privilege_by_id: std::collections::HashMap<String, Value> = privileges
        .iter()
        .map(|item| (id_of(item), item.clone()))
        .collect();
    let mut detail_by_id: std::collections::HashMap<String, Value> = detail_songs
        .iter()
        .map(|song| (id_of(song), song.clone()))
        .collect();

    let source_detail = detail_by_id
        .get(&source_id)
        .cloned()
        .or_else(|| search_by_id.get(&source_id).cloned())
        .unwrap_or(Value::Null);
    // `sourceDetail.noCopyrightRcmd.songId`
    let official_id = source_detail
        .get("noCopyrightRcmd")
        .and_then(|item| item.get("songId"))
        .map(js_string)
        .unwrap_or_default();

    if !official_id.is_empty()
        && !detail_by_id.contains_key(&official_id)
        && !search_by_id.contains_key(&official_id)
        && deadline - now >= 500.0
    {
        if let Ok(response) = io.song_detail(&official_id, cookie).await {
            for song in response
                .body
                .get("songs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                detail_by_id.insert(id_of(&song), song);
            }
            for item in response
                .body
                .get("privileges")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                privilege_by_id.insert(id_of(&item), item);
            }
        }
    }

    // `source = mergeNeteaseSourceMatchSong(detailById[sourceId], searchById[sourceId], { ...hints, id, name, artist })`
    let mut source_hints = if hints.is_object() {
        hints.clone()
    } else {
        Value::Object(Map::new())
    };
    if let Value::Object(map) = &mut source_hints {
        map.insert("id".to_string(), Value::String(source_id.clone()));
        map.insert("name".to_string(), Value::String(title.clone()));
        map.insert("artist".to_string(), Value::String(artist.clone()));
    }
    let source = merge_source_match_song(
        &detail_by_id.get(&source_id).cloned().unwrap_or(Value::Null),
        &search_by_id.get(&source_id).cloned().unwrap_or(Value::Null),
        &source_hints,
    );

    // 候选种子：搜索结果 + （官方推荐不在里面就插到最前）
    let mut seeds: Vec<Value> = search_songs.clone();
    if !official_id.is_empty() && !seeds.iter().any(|song| id_of(song) == official_id) {
        let seed = detail_by_id.get(&official_id).cloned().unwrap_or_else(|| {
            let artists = source_match_hint_artists(hints);
            json!({
                "id": official_id,
                "name": title,
                "ar": artists.iter().map(|item| json!({ "id": item.id, "name": item.name })).collect::<Vec<_>>(),
                "dt": crate::netease_mapping::source_match_duration_ms(
                    hints.get("duration").unwrap_or(&Value::Null)
                ),
            })
        });
        seeds.insert(0, seed);
    }

    let mut ranked: Vec<SameTrackCandidate> = Vec::new();
    for search_song in &seeds {
        let candidate_id = id_of(search_song);
        if candidate_id.is_empty() || candidate_id == source_id {
            continue;
        }
        let candidate = merge_source_match_song(
            &detail_by_id
                .get(&candidate_id)
                .cloned()
                .unwrap_or(Value::Null),
            search_song,
            &Value::Null,
        );
        // `candidate.__privilege = privilegeById[candidateId] || searchSong.privilege || {}`
        let privilege = privilege_by_id
            .get(&candidate_id)
            .cloned()
            .or_else(|| search_song.get("privilege").cloned())
            .unwrap_or_else(|| Value::Object(Map::new()));
        let is_official = !official_id.is_empty() && candidate_id == official_id;

        let score = source_match_candidate_score(&source, &candidate);
        // `if (score < 0) return`
        if score < 0.0 {
            continue;
        }
        let _ = privilege;
        ranked.push(SameTrackCandidate {
            fingerprint_matches: source_match_fingerprint_count(&source, &candidate),
            official_recommendation: is_official,
            duration_diff: (crate::netease_mapping::source_match_duration_ms(
                source
                    .get("dt")
                    .unwrap_or_else(|| source.get("duration").unwrap_or(&Value::Null)),
            ) - crate::netease_mapping::source_match_duration_ms(
                candidate
                    .get("dt")
                    .unwrap_or_else(|| candidate.get("duration").unwrap_or(&Value::Null)),
            ))
            .abs(),
            song: map_song_record(&candidate),
            score,
        });
    }
    // `ranked.sort((a, b) => b.score - a.score || a.durationDiff - b.durationDiff || Number(b.song.popularity) - Number(a.song.popularity))`
    ranked.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                left.duration_diff
                    .partial_cmp(&right.duration_diff)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then({
                let left_pop = left.song.get("popularity").map(js_number).unwrap_or(0.0);
                let right_pop = right.song.get("popularity").map(js_number).unwrap_or(0.0);
                right_pop
                    .partial_cmp(&left_pop)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    ranked
        .iter()
        .take(SOURCE_MATCH_MAX_CANDIDATES)
        .map(SameTrackCandidate::to_json)
        .collect()
}

/// `resolveNeteaseSameTrackPlayback`：遍历候选，逐个再解析直连。
///
/// 参数多是有原因的（每一个都对应 JS 的一个入参），分组会掩盖真实形状 ——
/// 所以允许它。
#[allow(clippy::too_many_arguments)]
pub async fn resolve_same_track_playback<I: SongUrlIo>(
    io: &I,
    id: &str,
    login_info: &Value,
    quality_preference: &str,
    hints: &Value,
    now: f64,
    request_deadline: f64,
    cookie: &Value,
    candidates: &[Value],
) -> Option<Value> {
    let own_deadline = now + SOURCE_MATCH_TOTAL_BUDGET_MS;
    let deadline = if request_deadline > 0.0 {
        own_deadline.min(request_deadline)
    } else {
        own_deadline
    };
    // `excludedIds`：从 `hints.excludeIds` 逗号分割
    let mut excluded: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(text) = hints.get("excludeIds").and_then(Value::as_str) {
        for item in text.split(',') {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                excluded.insert(trimmed.to_string());
            }
        }
    }
    let mut attempted: Vec<String> = excluded.iter().cloned().collect();

    for candidate in candidates {
        let candidate_id = candidate.get("song").map(id_of).unwrap_or_default();
        if candidate_id.is_empty() || excluded.contains(&candidate_id) {
            continue;
        }
        attempted.push(candidate_id.clone());
        // `if (remainingMs < 800) break`
        if deadline - now < 800.0 {
            break;
        }
        let playback = resolve_direct_song_url(
            io,
            &candidate_id,
            login_info,
            quality_preference,
            now,
            deadline.min(now + DIRECT_RESOLVE_BUDGET_MS),
            cookie,
        )
        .await;
        let has_url = playback.get("url").map(js_truthy).unwrap_or(false);
        let trial = playback.get("trial").map(js_truthy).unwrap_or(false);
        if !has_url || trial {
            continue;
        }
        return Some(json!({
            "candidate": candidate,
            "playback": playback,
            "triedIds": attempted,
        }));
    }
    let _ = id;
    None
}

/// `handleSongUrl(id, loginInfo, qualityPreference, matchHints)`。
pub async fn handle_song_url<I: SongUrlIo>(
    io: &I,
    params: &SongUrlParams,
    now: f64,
    cookie: &Value,
) -> Value {
    let hints = &params.hints;
    let request_deadline = now + SONG_URL_TOTAL_BUDGET_MS;
    let skip_direct = hints.get("skipDirect").map(js_truthy).unwrap_or(false);

    let direct = if !skip_direct {
        resolve_direct_song_url(
            io,
            &params.id,
            &params.login_info,
            &params.quality,
            now,
            request_deadline.min(now + DIRECT_RESOLVE_BUDGET_MS + 300.0),
            cookie,
        )
        .await
    } else {
        // `skipDirect` → 直接给「站点内同曲版本」的占位结果。
        let restriction = playback_restriction(
            "netease",
            "url_unavailable",
            "正在继续尝试网易云站内的其它同曲版本",
            "retry",
            &json!({ "code": "NETEASE_DIRECT_SKIPPED_AFTER_MATCH_FAILURE" }),
        );
        json!({
            "provider": "netease",
            "source": "netease",
            "url": Value::Null,
            "trial": false,
            "playable": false,
            "reason": restriction.get("category").cloned().unwrap_or(Value::Null),
            "message": restriction.get("message").cloned().unwrap_or(Value::Null),
            "restriction": restriction,
            "error": "NETEASE_DIRECT_SKIPPED_AFTER_MATCH_FAILURE",
        })
    };

    // `if (direct && direct.url && !direct.trial) return direct`
    let direct_has_url = direct.get("url").map(js_truthy).unwrap_or(false);
    let direct_trial = direct.get("trial").map(js_truthy).unwrap_or(false);
    if direct_has_url && !direct_trial {
        return direct;
    }

    let title = text_field(hints, "name")
        .or_else(|| text_field(hints, "title"))
        .unwrap_or_default();
    let artist = text_field(hints, "artist").unwrap_or_default();
    let source_match_attempted = !title.trim().is_empty() && !artist.trim().is_empty();

    let lookup_deadline = now + SOURCE_MATCH_LOOKUP_BUDGET_MS;
    let candidates =
        find_same_track_candidates(io, &params.id, hints, now, lookup_deadline, cookie).await;
    let matched = resolve_same_track_playback(
        io,
        &params.id,
        &params.login_info,
        &params.quality,
        hints,
        now,
        request_deadline,
        cookie,
        &candidates,
    )
    .await;

    let Some(matched) = matched else {
        let mut out = if direct.is_object() {
            direct
        } else {
            Value::Object(Map::new())
        };
        if let Value::Object(map) = &mut out {
            map.insert(
                "sourceMatchAttempted".to_string(),
                Value::Bool(source_match_attempted),
            );
        }
        return out;
    };

    let candidate = matched.get("candidate").cloned().unwrap_or(Value::Null);
    let playback = matched.get("playback").cloned().unwrap_or(Value::Null);
    let fingerprint_matches = candidate
        .get("fingerprintMatches")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let official = candidate
        .get("officialRecommendation")
        .map(js_truthy)
        .unwrap_or(false);
    let match_kind = if fingerprint_matches > 0 {
        "netease_same_recording"
    } else if official {
        "netease_official_alternate"
    } else {
        "netease_same_track_metadata"
    };
    let resolved_id = candidate.get("song").map(id_of).unwrap_or_default();

    let mut out = if let Value::Object(map) = playback {
        map
    } else {
        Map::new()
    };
    out.insert("provider".to_string(), Value::String("netease".to_string()));
    out.insert(
        "source".to_string(),
        Value::String("netease-same-track".to_string()),
    );
    out.insert("sourceMatch".to_string(), Value::Bool(true));
    out.insert(
        "matchKind".to_string(),
        Value::String(match_kind.to_string()),
    );
    out.insert(
        "matchedFromId".to_string(),
        Value::String(params.id.clone()),
    );
    out.insert(
        "requestedSongId".to_string(),
        Value::String(params.id.clone()),
    );
    out.insert(
        "resolvedNeteaseId".to_string(),
        Value::String(resolved_id.clone()),
    );
    out.insert("resolvedSongId".to_string(), Value::String(resolved_id));
    out.insert(
        "matchedSong".to_string(),
        candidate.get("song").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "matchScore".to_string(),
        Value::from(candidate.get("score").map(js_number).unwrap_or(0.0).round() as i64),
    );
    out.insert(
        "fingerprintMatches".to_string(),
        Value::from(fingerprint_matches),
    );
    out.insert(
        "sourceMatchTriedIds".to_string(),
        matched
            .get("triedIds")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    let original = direct.get("restriction").cloned().unwrap_or(Value::Null);
    out.insert(
        "originalRestriction".to_string(),
        if js_truthy(&original) {
            original
        } else {
            Value::Null
        },
    );
    Value::Object(out)
}

/// 取一个字符串字段。
fn text_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// `String(item && item.id || '')`
fn id_of(value: &Value) -> String {
    if !js_truthy(value) {
        return String::new();
    }
    value
        .get("id")
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_constants_are_literal() {
        // 字面量断言：常量被改动时测试必须红。
        assert_eq!(DIRECT_RESOLVE_BUDGET_MS, 4_800.0);
        assert_eq!(SOURCE_MATCH_TOTAL_BUDGET_MS, 8_000.0);
        assert_eq!(SOURCE_MATCH_LOOKUP_BUDGET_MS, 4_800.0);
        assert_eq!(SONG_URL_TOTAL_BUDGET_MS, 12_000.0);
        assert_eq!(SOURCE_MATCH_MAX_CANDIDATES, 4);
    }

    #[test]
    fn id_of_handles_null_and_missing() {
        assert_eq!(id_of(&json!({ "id": 5 })), "5");
        assert_eq!(id_of(&json!({ "id": "abc" })), "abc");
        assert_eq!(id_of(&json!({})), "");
        assert_eq!(id_of(&Value::Null), "");
        // `0` 是 falsy —— JS 的 `item.id || ''` 会给空串
        assert_eq!(id_of(&json!({ "id": 0 })), "");
    }

    #[test]
    fn from_query_reads_skip_direct_only_as_string_one() {
        let mut query = Map::new();
        query.insert("id".to_string(), json!("1"));
        query.insert("skipDirect".to_string(), json!("1"));
        let params = SongUrlParams::from_query(&query, Value::Null);
        assert_eq!(params.hints["skipDirect"], true);

        query.insert("skipDirect".to_string(), json!("true"));
        let params = SongUrlParams::from_query(&query, Value::Null);
        assert_eq!(params.hints["skipDirect"], false, "只有 '1' 才算");
    }

    #[test]
    fn text_field_trims_and_rejects_empty() {
        assert_eq!(
            text_field(&json!({ "name": " x " }), "name"),
            Some("x".into())
        );
        assert_eq!(text_field(&json!({ "name": "   " }), "name"), None);
        assert_eq!(text_field(&json!({}), "name"), None);
    }
}
