//! 酷狗播放地址（`/api/kugou/song/url`）。
//!
//! 对应 `server/kugou-api.js` 的 `handleKugouSongUrl` 与其五个策略：
//! `kugouPlayViaH5` / `kugouPlayViaWeb` / `kugouPlayViaMobile` /
//! `kugouPlayViaGateway` / 重试的 web。这一刀的重头不在请求本身（请求拼装、
//! 签名、会员权益、播放地址清洗都已在 `kugou_credentials` / `kugou_membership` /
//! `kugou_mapping` / `kugou_login` 里），而在**编排**：
//!
//! * 先按会员权益算 `effectiveQuality`、决定要不要直接回 `vip_required`；
//! * 一首歌的 hash 有多档（标准/HQ/SQ/Res），每档按 h5 → web → mobile → gateway →
//!   web 重试的顺序试，总预算 9 秒、单次 2.5 秒；
//! * 试听（`trial`）不算成功，先留着，等全部试完还没有正式流时才回试听；
//! * 降档的"成功"按会员等级过滤（非会员不接受非标准档，非 SVIP 不接受
//!   `jymaster`/`hires`），被过滤的记一条 `vip_required`；
//! * 所有失败里保留"最有信息量"的那条 restriction（`url_unavailable` 优先级最低）。
//!
//! 进程级缓存（`kugouSongUrlCache` 15 分钟 / 240 条、`kugouVipCache` 的会员探测
//! 结果）放在 [`KugouPlaybackState`]：handler 里 new 一个等于每次请求都空缓存，
//! 会员探测会被每首歌重打一遍。
//!
//! 与 JS 的已知偏差：JS 的 9 秒预算是**墙钟**（`Date.now()` 逐次前进），这里用
//! 调用方传进来的 `now_ms` 算一次、循环里不前进。录制回放（stub 立即返回）两者
//! 等价；真机上只有"连续 5 次请求都接近超时"时才会多打一两次，由 reqwest 的超时
//! 兜底。其它偏差见 `docs/REWRITE-PLAN.md` 对应附录。

use std::sync::Mutex;

use serde_json::{json, Value};

use crate::js::{js_number, js_string, js_trim, js_truthy};
use crate::kugou_credentials::{
    build_request_cookie, cloud_key, extract_auth, pick_play_url, playback_restriction,
    playback_trial, resolve_album_audio_id, sign_key, KugouAuth,
};
use crate::kugou_login::{
    fetch_vip_info, KugouLoginIo, KugouRequest, KUGOU_GATEWAY, KUGOU_GATEWAY_UA, KUGOU_H5_UA,
};
use crate::kugou_mapping::hash_candidates_from_song;
use crate::kugou_membership::{
    attach_playback_status, effective_quality, membership_rights, normalize_quality_preference,
    normalize_vip_payload_v2, playback_cache_scope, playback_params_require_vip,
    quality_from_param, quality_param, vip_cache_key,
};

/// `KUGOU_PLAY_MOBILE`。
pub const KUGOU_PLAY_MOBILE: &str = "https://m.kugou.com/app/i/getSongInfo.php";
/// `KUGOU_PLAY_WEB`。
pub const KUGOU_PLAY_WEB: &str = "https://wwwapi.kugou.com/play/songinfo";
/// `KUGOU_PLAY_WEB_RETRY`。
pub const KUGOU_PLAY_WEB_RETRY: &str = "https://wwwapiretry.kugou.com/play/songinfo";
/// `KUGOU_PLAY_ATTEMPT_MS`。
pub const KUGOU_PLAY_ATTEMPT_MS: f64 = 2500.0;
/// `KUGOU_PLAY_BUDGET_MS`。
pub const KUGOU_PLAY_BUDGET_MS: f64 = 9000.0;
/// 播放地址缓存的容量（`createKugouTtlCache(240, 15 * 60 * 1000)`）。
pub const SONG_URL_CACHE_MAX: usize = 240;
/// 播放地址缓存的 TTL。
pub const SONG_URL_CACHE_TTL_MS: f64 = 15.0 * 60.0 * 1000.0;

const APPID: f64 = 1005.0;
const CLIENTVER: f64 = 20489.0;
const WEB_APPID: f64 = 1014.0;

/// `createKugouTtlCache` 的最小版：按插入顺序淘汰，读写都顺手清过期项。
pub struct TtlCache {
    max: usize,
    ttl_ms: f64,
    items: Mutex<Vec<(String, f64, Value)>>,
}

impl TtlCache {
    pub fn new(max: usize, ttl_ms: f64) -> Self {
        Self {
            max,
            ttl_ms,
            items: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, key: &str, now_ms: f64) -> Option<Value> {
        let mut items = self.items.lock().unwrap();
        items.retain(|(_, expires_at, _)| *expires_at > now_ms);
        items
            .iter()
            .find(|(existing, _, _)| existing == key)
            .map(|(_, _, value)| value.clone())
    }

    pub fn set(&self, key: &str, value: Value, now_ms: f64) {
        let mut items = self.items.lock().unwrap();
        items.retain(|(_, expires_at, _)| *expires_at > now_ms);
        if items.len() >= self.max {
            items.remove(0);
        }
        items.push((key.to_string(), now_ms + self.ttl_ms, value));
    }

    pub fn clear(&self) {
        self.items.lock().unwrap().clear();
    }
}

/// 播放路由的进程级状态：URL 缓存 + 会员探测缓存。
pub struct KugouPlaybackState {
    url_cache: TtlCache,
    vip: Mutex<Vec<(String, f64, Value)>>,
}

impl Default for KugouPlaybackState {
    fn default() -> Self {
        Self::new()
    }
}

impl KugouPlaybackState {
    pub fn new() -> Self {
        Self {
            url_cache: TtlCache::new(SONG_URL_CACHE_MAX, SONG_URL_CACHE_TTL_MS),
            vip: Mutex::new(Vec::new()),
        }
    }

    /// 登出/换号时清掉（JS 的 `clearKugouPlaybackCaches` 等价物）。
    pub fn clear(&self) {
        self.url_cache.clear();
        self.vip.lock().unwrap().clear();
    }

    /// `fetchKugouVipInfo(cookie, auth)`：带 TTL 的会员探测。
    async fn vip_probe<I: KugouLoginIo>(
        &self,
        io: &I,
        cookie: &str,
        auth: &KugouAuth,
        now_ms: f64,
    ) -> Value {
        let key = vip_cache_key(auth);
        {
            let mut items = self.vip.lock().unwrap();
            items.retain(|(_, expires_at, _)| *expires_at > now_ms);
            if let Some((_, _, value)) = items.iter().find(|(existing, _, _)| *existing == key) {
                return value.clone();
            }
        }
        // 会员探测要写「已验证会员」历史；锁只在这一段持有（与 login 路由一致）。
        let mut history = crate::kugou_login::shared_history().lock().await;
        let value = fetch_vip_info(io, cookie, auth, now_ms, &mut *history).await;
        drop(history);
        let ttl = vip_ttl(&value, auth, now_ms);
        let mut items = self.vip.lock().unwrap();
        items.retain(|(_, expires_at, _)| *expires_at > now_ms);
        items.push((key, now_ms + ttl, value.clone()));
        value
    }
}

/// `kugouVipCache` 的 TTL 规则：stale-until 优先，其次未知 10 秒，会员 5 分钟、非会员 1 分钟。
fn vip_ttl(value: &Value, auth: &KugouAuth, now_ms: f64) -> f64 {
    let stale_until = js_number(
        &value
            .get("__kugouMembershipStaleUntil")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if stale_until > 0.0 {
        return (stale_until - now_ms).clamp(1000.0, 30_000.0);
    }
    if js_truthy(
        &value
            .get("__kugouMembershipUnknown")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        return 10_000.0;
    }
    let parsed = normalize_vip_payload_v2(value, &json!({ "userid": auth.userid }), now_ms);
    if parsed.get("isVip") == Some(&Value::Bool(true)) {
        5.0 * 60.0 * 1000.0
    } else {
        60.0 * 1000.0
    }
}

fn with_query(url: &str, params: &Value) -> String {
    let Ok(mut parsed) = url::Url::parse(url) else {
        return url.to_string();
    };
    if let Value::Object(map) = params {
        let mut pairs = parsed.query_pairs_mut();
        for (key, value) in map {
            pairs.append_pair(key, &js_string(value));
        }
    }
    parsed.to_string()
}

fn json_bool(value: &Value, key: &str) -> bool {
    value.get(key) == Some(&Value::Bool(true))
}

fn text(value: &Value) -> String {
    if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

/// 一次策略尝试的结果。
enum Attempt {
    /// 接口对这个身份不可用（h5/gateway 对游客直接不发请求）。
    Skipped,
    /// 成功播放在线地址。
    Played(Value),
    /// 上游明确拒绝（交给 `rememberRestriction`）。
    Restricted(Value),
}

/// 编排入口。返回值与 JS 的 `handleKugouSongUrl` 一样：永远是一份可直接回给前端的
/// payload（错误都在 payload 里），调用方不需要再兜底。
pub async fn handle_kugou_song_url<I: KugouLoginIo>(
    io: &I,
    params: &Value,
    cookie: &str,
    now_ms: f64,
    state: &KugouPlaybackState,
) -> Value {
    let hash = js_trim(&text(&first_truthy(params, &["hash", "fileHash", "id"]))).to_string();
    let album_id = js_trim(&text(&first_truthy(params, &["albumId", "album_id"]))).to_string();
    let album_audio_id = resolve_album_audio_id(params);
    let requested_quality =
        normalize_quality_preference(&params.get("quality").cloned().unwrap_or(Value::Null));
    if hash.is_empty() {
        return json!({
            "provider": "kugou",
            "url": "",
            "playable": false,
            "error": "MISSING_HASH",
            "message": "缺少酷狗歌曲 hash",
        });
    }

    let auth = extract_auth(&Value::String(cookie.to_string()));
    let vip_probe = if auth.playback_ready {
        state.vip_probe(io, cookie, &auth, now_ms).await
    } else {
        Value::Null
    };
    let fallback = json!({ "userid": auth.userid });
    let membership = normalize_vip_payload_v2(&vip_probe, &fallback, now_ms);

    // `rightsMembership`：会员载荷 + 播放能力两枚开关。
    let mut rights_membership = membership.clone();
    if let Value::Object(map) = &mut rights_membership {
        map.insert("playbackReady".into(), Value::Bool(auth.playback_ready));
        map.insert("playbackKeyReady".into(), Value::Bool(auth.playback_ready));
    }
    let rights = membership_rights(&rights_membership, now_ms);
    let can_attempt_member =
        json_bool(&rights, "canPlayVipTracks") || json_bool(&rights, "canPlayMusicPackageTracks");

    let mut playback_membership = membership.clone();
    if let Value::Object(map) = &mut playback_membership {
        map.insert("isVip".into(), Value::Bool(can_attempt_member));
        map.insert(
            "isSvip".into(),
            Value::Bool(json_bool(&rights, "canPlaySvipTracks")),
        );
        map.insert(
            "vipLevel".into(),
            Value::String(
                if json_bool(&rights, "canPlaySvipTracks") {
                    "svip"
                } else if json_bool(&rights, "canPlayVipTracks") {
                    "vip"
                } else {
                    "none"
                }
                .to_string(),
            ),
        );
    }

    let member_track = playback_params_require_vip(params);
    if member_track && !can_attempt_member {
        let membership_pending = auth.playback_ready
            && (membership.get("membershipKnown") != Some(&Value::Bool(true))
                || membership.get("membershipVerified") != Some(&Value::Bool(true))
                || json_bool(&membership, "membershipStale"));
        let category = if membership_pending {
            "membership_unknown"
        } else if auth.playback_ready {
            "vip_required"
        } else {
            "login_required"
        };
        let message = if membership_pending {
            "酷狗会员权益暂未完成同步，请稍后重试或重新登录"
        } else if auth.playback_ready {
            "该酷狗歌曲需要有效会员或已购买权限"
        } else {
            "该酷狗歌曲需要先登录并验证播放权益"
        };
        let payload = json!({
            "provider": "kugou",
            "url": "",
            "playable": false,
            "reason": category,
            "message": message,
            "restriction": { "category": category, "message": message },
            "requestedQuality": requested_quality,
            "hash": hash,
        });
        return attach_playback_status(
            &payload,
            &Value::String(cookie.to_string()),
            Some(&auth),
            Some(&membership),
            now_ms,
        );
    }

    let effective = effective_quality(
        &Value::String(requested_quality.clone()),
        &rights_membership,
        now_ms,
    );
    let cache_key = format!(
        "{}:{}:{}:{}:{}",
        playback_cache_scope(&auth, &rights_membership, now_ms),
        hash.to_lowercase(),
        album_id,
        js_string(&json!(album_audio_id)),
        effective,
    );
    if let Some(cached) = state.url_cache.get(&cache_key, now_ms) {
        return attach_playback_status(
            &cached,
            &Value::String(cookie.to_string()),
            Some(&auth),
            Some(&membership),
            now_ms,
        );
    }

    let mut candidates = hash_candidates_from_song(
        &json!({
            "FileHash": hash,
            "HQFileHash": first_truthy(params, &["hqHash", "hq_hash"]),
            "SQFileHash": first_truthy(params, &["sqHash", "sq_hash"]),
            "ResFileHash": first_truthy(params, &["resHash", "res_hash"]),
        }),
        &Value::String(effective.clone()),
    );
    if candidates.is_empty() {
        candidates.push(json!({ "hash": hash, "level": "standard", "label": "标准" }));
    }

    let mut last_restriction: Option<Value> = None;
    let mut trial_candidate: Option<Value> = None;
    let deadline = now_ms + KUGOU_PLAY_BUDGET_MS;

    for item in &candidates {
        let item_hash = text(&item.get("hash").cloned().unwrap_or(Value::Null));
        let item_level = text(&item.get("level").cloned().unwrap_or(Value::Null));
        let item_label = text(&item.get("label").cloned().unwrap_or(Value::Null));
        for kind in ATTEMPT_ORDER {
            let remaining = deadline - now_ms;
            if remaining < 250.0 {
                break;
            }
            let timeout = KUGOU_PLAY_ATTEMPT_MS.min(remaining);
            let attempt = run_attempt(
                *kind,
                io,
                &auth,
                cookie,
                &item_hash,
                &album_id,
                album_audio_id,
                &playback_membership,
                &effective,
                &requested_quality,
                timeout,
                now_ms,
            )
            .await;
            match attempt {
                Err(_) => remember_restriction(
                    &mut last_restriction,
                    &json!({
                        "restricted": true,
                        "category": "url_unavailable",
                        "message": "酷狗播放接口暂时不可用，请稍后重试",
                    }),
                ),
                Ok(Attempt::Skipped) | Ok(Attempt::Restricted(_)) => {
                    if let Ok(Attempt::Restricted(value)) = attempt {
                        remember_restriction(&mut last_restriction, &value);
                    }
                }
                Ok(Attempt::Played(played)) => {
                    let url = text(&played.get("url").cloned().unwrap_or(Value::Null));
                    let trial = js_truthy(&played.get("trial").cloned().unwrap_or(Value::Null));
                    let level = if js_truthy(&played.get("level").cloned().unwrap_or(Value::Null)) {
                        played.get("level").cloned().unwrap_or(Value::Null)
                    } else {
                        Value::String(item_level.clone())
                    };
                    let quality =
                        if js_truthy(&played.get("quality").cloned().unwrap_or(Value::Null)) {
                            played.get("quality").cloned().unwrap_or(Value::Null)
                        } else {
                            Value::String(item_label.clone())
                        };
                    let payload = json!({
                        "provider": "kugou",
                        "url": url,
                        "playable": true,
                        "trial": trial,
                        "level": level,
                        "quality": quality,
                        "requestedQuality": requested_quality,
                        "hash": item_hash,
                        "playbackSource": played.get("source").cloned().unwrap_or(Value::Null),
                        "__candidate": item,
                    });
                    if trial {
                        if trial_candidate.is_none() {
                            trial_candidate = Some(payload);
                        }
                        continue;
                    }
                    if let Some(accepted) = remember_song_url(
                        &payload,
                        &requested_quality,
                        &effective,
                        &rights,
                        cookie,
                        &auth,
                        &membership,
                        now_ms,
                        &cache_key,
                        state,
                    ) {
                        return accepted;
                    }
                    remember_restriction(
                        &mut last_restriction,
                        &json!({
                            "restricted": true,
                            "category": "vip_required",
                            "message": "当前酷狗账号没有该音质的播放权限",
                        }),
                    );
                }
            }
        }
        if now_ms >= deadline {
            break;
        }
    }

    if let Some(trial) = trial_candidate {
        if let Some(accepted) = remember_song_url(
            &trial,
            &requested_quality,
            &effective,
            &rights,
            cookie,
            &auth,
            &membership,
            now_ms,
            &cache_key,
            state,
        ) {
            return accepted;
        }
    }

    let restriction = last_restriction.unwrap_or(json!({
        "category": "url_unavailable",
        "message": "酷狗暂未返回播放地址，请稍后重试",
    }));
    let payload = json!({
        "provider": "kugou",
        "url": "",
        "playable": false,
        "reason": restriction.get("category").cloned().unwrap_or(Value::Null),
        "message": restriction.get("message").cloned().unwrap_or(Value::Null),
        "restriction": {
            "category": restriction.get("category").cloned().unwrap_or(Value::Null),
            "message": restriction.get("message").cloned().unwrap_or(Value::Null),
        },
        "requestedQuality": requested_quality,
        "effectiveQuality": effective,
        "qualityDowngraded": requested_quality != effective,
        "hash": hash,
    });
    attach_playback_status(
        &payload,
        &Value::String(cookie.to_string()),
        Some(&auth),
        Some(&membership),
        now_ms,
    )
}

const ATTEMPT_ORDER: &[Strategy] = &[
    Strategy::H5,
    Strategy::Web,
    Strategy::Mobile,
    Strategy::Gateway,
    Strategy::WebRetry,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strategy {
    H5,
    Web,
    Mobile,
    Gateway,
    WebRetry,
}

/// `rememberRestriction`：`url_unavailable` 优先级最低——只有还没有任何一条时才记。
fn remember_restriction(last: &mut Option<Value>, value: &Value) {
    if !js_truthy(&value.get("restricted").cloned().unwrap_or(Value::Null)) {
        return;
    }
    let category = text(&value.get("category").cloned().unwrap_or(Value::Null));
    let replace = match last {
        None => true,
        Some(_) => category != "url_unavailable",
    };
    if replace {
        *last = Some(value.clone());
    }
}

/// `rememberKugouSongUrl`：按会员档位过滤降档成功，写缓存并附加播放状态。
#[allow(clippy::too_many_arguments)]
fn remember_song_url(
    payload: &Value,
    requested_quality: &str,
    effective: &str,
    rights: &Value,
    cookie: &str,
    auth: &KugouAuth,
    membership: &Value,
    now_ms: f64,
    cache_key: &str,
    state: &KugouPlaybackState,
) -> Option<Value> {
    let url = text(&payload.get("url").cloned().unwrap_or(Value::Null));
    if url.is_empty() {
        return None;
    }
    let candidate = payload.get("__candidate").cloned().unwrap_or(Value::Null);
    let level = if js_truthy(&payload.get("level").cloned().unwrap_or(Value::Null)) {
        payload.get("level").cloned().unwrap_or(Value::Null)
    } else {
        candidate.get("level").cloned().unwrap_or(Value::Null)
    };
    let resolved_level = normalize_quality_preference(&if js_truthy(&level) {
        level
    } else {
        Value::String("standard".to_string())
    });
    if !json_bool(rights, "canPlayVipTracks") && resolved_level != "standard" {
        return None;
    }
    if json_bool(rights, "canPlayVipTracks")
        && !json_bool(rights, "canPlaySvipTracks")
        && (resolved_level == "jymaster" || resolved_level == "hires")
    {
        return None;
    }

    let mut out = match payload {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    out.insert(
        "requestedQuality".into(),
        Value::String(requested_quality.to_string()),
    );
    out.insert(
        "effectiveQuality".into(),
        Value::String(effective.to_string()),
    );
    out.insert(
        "qualityDowngraded".into(),
        Value::Bool(requested_quality != resolved_level),
    );
    out.remove("__candidate");
    let payload = Value::Object(out);
    state.url_cache.set(cache_key, payload.clone(), now_ms);
    Some(attach_playback_status(
        &payload,
        &Value::String(cookie.to_string()),
        Some(auth),
        Some(membership),
        now_ms,
    ))
}

/// `firstTruthy(obj, keys)`：按顺序取第一个 JS 真值。
fn first_truthy(value: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(item) = value.get(*key) {
            if js_truthy(item) {
                return item.clone();
            }
        }
    }
    Value::Null
}

#[allow(clippy::too_many_arguments)]
async fn run_attempt<I: KugouLoginIo>(
    strategy: Strategy,
    io: &I,
    auth: &KugouAuth,
    cookie: &str,
    hash: &str,
    album_id: &str,
    album_audio_id: f64,
    membership: &Value,
    requested_quality: &str,
    _requested_quality_string: &str,
    timeout_ms: f64,
    now_ms: f64,
) -> Result<Attempt, ()> {
    let request = match strategy {
        Strategy::H5 => match h5_play_request(
            auth,
            cookie,
            hash,
            album_id,
            album_audio_id,
            membership,
            requested_quality,
            timeout_ms,
            now_ms,
        ) {
            Some(request) => request,
            None => return Ok(Attempt::Skipped),
        },
        Strategy::Web | Strategy::WebRetry => web_play_request(
            auth,
            cookie,
            hash,
            album_id,
            album_audio_id,
            timeout_ms,
            now_ms,
            strategy == Strategy::WebRetry,
        ),
        Strategy::Mobile => {
            mobile_play_request(auth, cookie, hash, album_id, membership, timeout_ms)
        }
        Strategy::Gateway => match gateway_play_request(
            auth,
            cookie,
            hash,
            album_id,
            album_audio_id,
            membership,
            requested_quality,
            timeout_ms,
            now_ms,
        ) {
            Some(request) => request,
            None => return Ok(Attempt::Skipped),
        },
    };

    let payload = io.request_json(&request).await.map_err(|_| ())?;
    let url = pick_play_url(&payload);
    if js_number(&payload.get("status").cloned().unwrap_or(Value::Null)) != 1.0 || url.is_empty() {
        return Ok(Attempt::Restricted(playback_restriction(
            &payload,
            Some(&auth.to_value()),
        )));
    }
    let data = payload.get("data").cloned().unwrap_or(json!({}));
    let quality = match strategy {
        Strategy::H5 | Strategy::Gateway => {
            let param = quality_param(&Value::String(requested_quality.to_string()));
            let level = quality_from_param(&param, &Value::String(requested_quality.to_string()));
            json!({
                "url": url,
                "level": level,
                "quality": level,
                "trial": playback_trial(&payload),
                "source": if strategy == Strategy::H5 { "h5" } else { "gateway" },
            })
        }
        Strategy::Web | Strategy::WebRetry => {
            let bitrate = js_number(&data.get("bitrate").cloned().unwrap_or(Value::Null));
            let kbps = if bitrate >= 10000.0 {
                bitrate / 1000.0
            } else {
                bitrate
            };
            let level = if kbps >= 900.0 {
                "lossless"
            } else if kbps >= 300.0 {
                "exhigh"
            } else {
                "standard"
            };
            let quality = data
                .get("quality")
                .cloned()
                .filter(js_truthy)
                .unwrap_or_else(|| Value::String(level.to_string()));
            json!({
                "url": url,
                "level": level,
                "quality": quality,
                "trial": playback_trial(&payload),
                "source": "web",
            })
        }
        Strategy::Mobile => json!({
            "url": url,
            "level": "standard",
            "quality": "标准",
            "trial": playback_trial(&payload),
            "source": "mobile",
        }),
    };
    Ok(Attempt::Played(quality))
}

#[allow(clippy::too_many_arguments)]
fn h5_play_request(
    auth: &KugouAuth,
    cookie: &str,
    hash: &str,
    album_id: &str,
    album_audio_id: f64,
    membership: &Value,
    requested_quality: &str,
    timeout_ms: f64,
    now_ms: f64,
) -> Option<KugouRequest> {
    if !auth.playback_ready {
        return None;
    }
    let quality = quality_param(&Value::String(requested_quality.to_string()));
    let file_hash = hash.to_lowercase();
    let mut params = crate::kugou_mapping::build_h5_params(
        Some(auth),
        &json!({
            "album_id": number_value(album_id),
            "area_code": 1,
            "hash": file_hash,
            "ssa_flag": "is_fromtrack",
            "version": 11430,
            "quality": quality,
            "album_audio_id": album_audio_id,
            "behavior": "play",
            "pid": 2,
            "cmd": 26,
            "pidversion": 3001,
            "IsFreePart": if json_bool(membership, "isVip") { 0 } else { 1 },
            "cdnBackup": 1,
            "module": "",
        }),
        now_ms,
        0.0,
    );
    if let Value::Object(map) = &mut params {
        map.insert(
            "key".into(),
            Value::String(sign_key(
                &Value::String(file_hash.clone()),
                &Value::String(auth.mid.clone()),
                &Value::String(auth.userid.clone()),
                Some(&crate::js::num(WEB_APPID)),
            )),
        );
    }
    let signature = crate::kugou_credentials::signature_h5_params(&params, None);
    if let Value::Object(map) = &mut params {
        map.insert("signature".into(), Value::String(signature));
    }
    let url = with_query(&format!("{KUGOU_GATEWAY}/v5/url"), &params);
    Some(KugouRequest {
        url,
        method: "GET".into(),
        headers: vec![
            ("Referer".into(), "https://www.kugou.com/".into()),
            ("User-Agent".into(), KUGOU_H5_UA.into()),
            ("x-router".into(), "trackercdn.kugou.com".into()),
            (
                "Cookie".into(),
                build_request_cookie(&Value::String(cookie.into())),
            ),
        ],
        body: None,
        timeout_ms: Some(timeout_ms as u64),
    })
}

#[allow(clippy::too_many_arguments)]
fn web_play_request(
    auth: &KugouAuth,
    cookie: &str,
    hash: &str,
    album_id: &str,
    album_audio_id: f64,
    timeout_ms: f64,
    now_ms: f64,
    retry: bool,
) -> KugouRequest {
    let mut params = crate::kugou_mapping::build_h5_params(
        Some(auth),
        &json!({
            "uuid": auth.mid,
            "platid": 4,
            "hash": hash,
            "album_id": if album_id.is_empty() { "0" } else { album_id },
        }),
        now_ms,
        0.0,
    );
    if album_audio_id > 0.0 {
        if let Value::Object(map) = &mut params {
            map.insert("album_audio_id".into(), number_value_f64(album_audio_id));
        }
    }
    let signature = crate::kugou_credentials::signature_h5_params(&params, None);
    if let Value::Object(map) = &mut params {
        map.insert("signature".into(), Value::String(signature));
    }
    let base = if retry {
        KUGOU_PLAY_WEB_RETRY
    } else {
        KUGOU_PLAY_WEB
    };
    KugouRequest {
        url: with_query(base, &params),
        method: "GET".into(),
        headers: vec![
            ("Referer".into(), "https://www.kugou.com/".into()),
            ("User-Agent".into(), KUGOU_H5_UA.into()),
            (
                "Cookie".into(),
                build_request_cookie(&Value::String(cookie.into())),
            ),
        ],
        body: None,
        timeout_ms: Some(timeout_ms as u64),
    }
}

#[allow(clippy::too_many_arguments)]
fn mobile_play_request(
    auth: &KugouAuth,
    cookie: &str,
    hash: &str,
    album_id: &str,
    membership: &Value,
    timeout_ms: f64,
) -> KugouRequest {
    let mut params = json!({
        "cmd": "playInfo",
        "hash": hash,
        "key": cloud_key(&Value::String(hash.to_string())),
        "album_id": if album_id.is_empty() { "0" } else { album_id },
        "pid": "1",
        "forceDown": "0",
        "vip": if json_bool(membership, "isVip") { "1" } else { "65530" },
    });
    if let Value::Object(map) = &mut params {
        if !auth.userid.is_empty() {
            map.insert("userid".into(), Value::String(auth.userid.clone()));
        }
        if !auth.token.is_empty() {
            map.insert("token".into(), Value::String(auth.token.clone()));
        }
    }
    KugouRequest {
        url: with_query(KUGOU_PLAY_MOBILE, &params),
        method: "GET".into(),
        headers: vec![
            ("Referer".into(), "https://m.kugou.com/".into()),
            ("User-Agent".into(), KUGOU_H5_UA.into()),
            (
                "Cookie".into(),
                build_request_cookie(&Value::String(cookie.into())),
            ),
        ],
        body: None,
        timeout_ms: Some(timeout_ms as u64),
    }
}

#[allow(clippy::too_many_arguments)]
fn gateway_play_request(
    auth: &KugouAuth,
    cookie: &str,
    hash: &str,
    album_id: &str,
    album_audio_id: f64,
    membership: &Value,
    requested_quality: &str,
    timeout_ms: f64,
    now_ms: f64,
) -> Option<KugouRequest> {
    if !auth.playback_ready {
        return None;
    }
    let quality = quality_param(&Value::String(requested_quality.to_string()));
    let clienttime = (now_ms / 1000.0).floor();
    let file_hash = hash.to_lowercase();
    let mut params = json!({
        "dfid": if auth.dfid.is_empty() { "-" } else { auth.dfid.as_str() },
        "mid": auth.mid,
        "uuid": "-",
        "appid": APPID,
        "clientver": CLIENTVER,
        "clienttime": clienttime,
        "token": auth.token,
        "userid": auth.userid,
        "album_id": number_value(album_id),
        "area_code": 1,
        "hash": file_hash,
        "ssa_flag": "is_fromtrack",
        "version": 11430,
        "quality": quality,
        "album_audio_id": album_audio_id,
        "behavior": "play",
        "pid": 2,
        "cmd": 26,
        "pidversion": 3001,
        "IsFreePart": if json_bool(membership, "isVip") { 0 } else { 1 },
        "cdnBackup": 1,
        "module": "",
    });
    if let Value::Object(map) = &mut params {
        map.insert(
            "key".into(),
            Value::String(sign_key(
                &Value::String(file_hash),
                &Value::String(auth.mid.clone()),
                &Value::String(auth.userid.clone()),
                Some(&crate::js::num(APPID)),
            )),
        );
    }
    Some(KugouRequest {
        url: with_query(&format!("{KUGOU_GATEWAY}/v5/url"), &params),
        method: "GET".into(),
        headers: vec![
            ("Referer".into(), "https://www.kugou.com/".into()),
            ("User-Agent".into(), KUGOU_GATEWAY_UA.into()),
            (
                "dfid".into(),
                if auth.dfid.is_empty() {
                    "-".into()
                } else {
                    auth.dfid.clone()
                },
            ),
            ("mid".into(), auth.mid.clone()),
            ("clienttime".into(), js_string(&json!(clienttime))),
            ("x-router".into(), "trackercdn.kugou.com".into()),
            (
                "Cookie".into(),
                build_request_cookie(&Value::String(cookie.into())),
            ),
        ],
        body: None,
        timeout_ms: Some(timeout_ms as u64),
    })
}

fn number_value(album_id: &str) -> Value {
    if album_id.is_empty() {
        return Value::from(0);
    }
    match album_id.parse::<i64>() {
        Ok(value) => Value::from(value),
        Err(_) => Value::from(0),
    }
}

fn number_value_f64(value: f64) -> Value {
    if value.fract() == 0.0 {
        Value::from(value as i64)
    } else {
        json!(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restriction_prefers_any_category_over_url_unavailable() {
        let mut last = None;
        remember_restriction(
            &mut last,
            &json!({ "restricted": true, "category": "url_unavailable", "message": "a" }),
        );
        remember_restriction(
            &mut last,
            &json!({ "restricted": true, "category": "vip_required", "message": "b" }),
        );
        remember_restriction(
            &mut last,
            &json!({ "restricted": true, "category": "url_unavailable", "message": "c" }),
        );
        assert_eq!(last.unwrap()["category"], "vip_required");
    }

    #[test]
    fn non_vip_membership_rejects_high_quality_success() {
        let state = KugouPlaybackState::new();
        let auth = extract_auth(&json!("userid=1; token=t; mid=m"));
        let rights = json!({ "canPlayVipTracks": false, "canPlaySvipTracks": false });
        let payload = json!({
            "provider": "kugou", "url": "https://x/y.mp3", "level": "lossless",
            "__candidate": { "level": "lossless" },
        });
        let out = remember_song_url(
            &payload,
            "lossless",
            "standard",
            &rights,
            "userid=1; token=t; mid=m",
            &auth,
            &json!({ "isVip": false }),
            1.0,
            "k",
            &state,
        );
        assert!(out.is_none());
    }

    #[test]
    fn vip_ttl_unknown_and_vip_branches() {
        let auth = extract_auth(&json!("userid=1; token=t; mid=m"));
        assert_eq!(
            vip_ttl(&json!({ "__kugouMembershipUnknown": true }), &auth, 1000.0),
            10_000.0
        );
        assert_eq!(
            vip_ttl(
                &json!({ "__kugouMembershipStaleUntil": 5000 }),
                &auth,
                1000.0
            ),
            4000.0
        );
        assert_eq!(vip_ttl(&json!({}), &auth, 1000.0), 60_000.0);
    }
}
