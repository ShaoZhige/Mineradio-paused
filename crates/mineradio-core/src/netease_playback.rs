//! 网易云播放链路的**纯函数**：音频魔数判定与播放限制分类。
//!
//! 编排（探针、音质降级、同曲匹配）在 [`crate::netease_song_url`]；这里只放
//! 不碰 IO、可以逐字节断言的部分。
//!
//! ## 为什么魔数判定值得单拎出来
//!
//! 网易云（以及所有平台）经常把「版权不可用」渲染成一个 **HTML 页面** 或 **JSON 错误体**，
//! 而 `fetch` 照样回 200。所以「拿到了 200 + 一堆字节」完全不代表「拿到了音频」。
//! [`audio_probe_magic`] 就是那道闸：认出六种容器格式，认不出就返回空串。

use serde_json::{json, Value};

use crate::server_common::playback_restriction;

/// 探针读取的字节数（`AUDIO_URL_PROBE_BYTES`）。
pub const AUDIO_URL_PROBE_BYTES: usize = 8192;

/// `audioProbeMagic(buffer)`：返回容器格式名，认不出返回空串。
///
/// 六个分支的**顺序是契约**（先短后长、先特例后通用）：
///
/// | 字节 | 判定 |
/// |---|---|
/// | `ID3`（3） | `mp3-id3` |
/// | `fLaC`（4） | `flac` |
/// | `OggS`（4） | `ogg` |
/// | `RIFF` + 偏移 8 的 `WAVE`（12） | `wave` |
/// | 偏移 4 的 `ftyp`（12） | `mp4` |
/// | 前 2048 字节里任一 `0xFF` 且次字节高三位全 1 | `mpeg-frame` |
///
/// 🔴 最后那条是**扫描**不是前缀匹配：有些 mp3 前面带了乱七八糟的垃圾字节，
/// 只能靠帧同步字（`0xFFE0` 掩码）在头部一段里找。
pub fn audio_probe_magic(buffer: &[u8]) -> &'static str {
    if buffer.is_empty() {
        return "";
    }
    if buffer.len() >= 3 && &buffer[0..3] == b"ID3" {
        return "mp3-id3";
    }
    if buffer.len() >= 4 && &buffer[0..4] == b"fLaC" {
        return "flac";
    }
    if buffer.len() >= 4 && &buffer[0..4] == b"OggS" {
        return "ogg";
    }
    if buffer.len() >= 12 && &buffer[0..4] == b"RIFF" && &buffer[8..12] == b"WAVE" {
        return "wave";
    }
    if buffer.len() >= 12 && &buffer[4..8] == b"ftyp" {
        return "mp4";
    }
    // `const scan = Math.min(buffer.length - 1, 2048)`
    //
    // 🔴 是 `length - 1`：`buffer[i + 1]` 要读得到，所以最后一字节不参与扫描。
    let scan = buffer.len().saturating_sub(1).min(2048);
    for index in 0..scan {
        if buffer[index] == 0xFF && (buffer[index + 1] & 0xE0) == 0xE0 {
            return "mpeg-frame";
        }
    }
    ""
}

/// 探针结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProbeResult {
    pub ok: bool,
    pub status: u16,
    pub bytes: usize,
    pub content_type: String,
    pub magic: String,
    /// 失败原因：`timeout` / `network`。成功时为空。
    pub reason: String,
}

impl ProbeResult {
    /// 由一次 HTTP 结果算出 `ok`。
    ///
    /// 四个条件**全都要满足**：
    /// 1. `status` 是 200 或 206
    /// 2. 至少拿到 512 字节（少于这个数连魔数都判不准）
    /// 3. `content-type` 不像文本（防「200 + HTML 错误页」）
    /// 4. 魔数认得出来
    pub fn from_sample(status: u16, sample: &[u8], content_type: &str) -> Self {
        let magic = audio_probe_magic(sample);
        // `/text\/html|application\/(json|xml)|text\/plain/.test(contentType)`
        let looks_text = content_type.contains("text/html")
            || content_type.contains("application/json")
            || content_type.contains("application/xml")
            || content_type.contains("text/plain");
        ProbeResult {
            ok: (status == 200 || status == 206)
                && sample.len() >= 512
                && !looks_text
                && !magic.is_empty(),
            status,
            bytes: sample.len(),
            content_type: content_type.to_string(),
            magic: magic.to_string(),
            reason: String::new(),
        }
    }

    /// 传输层失败：`{ ok: false, status: 0, reason: 'timeout' | 'network' }`
    pub fn network_failure(reason: &str) -> Self {
        ProbeResult {
            ok: false,
            status: 0,
            bytes: 0,
            content_type: String::new(),
            magic: String::new(),
            reason: reason.to_string(),
        }
    }
}

/// `classifyNeteasePlaybackRestriction(lastData, loginInfo)`：把「拿不到地址」翻译成
/// 带动作建议的限制对象。
///
/// 判定顺序是契约（从「最该先解决的」到「最笼统的」）：
///
/// ```text
/// !loggedIn            → login_required      / login
/// freeTrial            → trial_only          / upgrade
/// fee === 1 && vipReady→ copyright_unavailable / switch_source
/// fee === 1            → vip_required        / upgrade
/// fee === 4            → paid_required       / purchase
/// fee === 8            → copyright_unavailable / switch_source
/// code ∈ {404, 403}    → copyright_unavailable / switch_source
/// 其余                  → url_unavailable      / switch_source | login
/// ```
pub fn classify_netease_playback_restriction(last_data: &Value, login_info: &Value) -> Value {
    let flag =
        |key: &str| crate::js::js_truthy(&login_info.get(key).cloned().unwrap_or(Value::Null));
    let logged_in = flag("loggedIn");
    // `loginInfo.isVip || loginInfo.isSvip || vipLevel === 'vip' || vipLevel === 'svip' || Number(vipType) > 0`
    let vip_level = login_info
        .get("vipLevel")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let vip_type = login_info
        .get("vipType")
        .map(crate::js::js_number)
        .unwrap_or(0.0);
    let vip_ready = flag("isVip")
        || flag("isSvip")
        || vip_level == "vip"
        || vip_level == "svip"
        || vip_type > 0.0;

    let number = |key: &str| {
        last_data
            .get(key)
            .map(crate::js::js_number)
            .filter(|value| !value.is_nan())
            .unwrap_or(0.0)
    };
    let fee = number("fee");
    let code = number("code");
    let has_free_trial = crate::js::js_truthy(
        &last_data
            .get("freeTrialInfo")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let extra = || json!({ "code": last_data.get("code").cloned().unwrap_or(Value::Null), "fee": last_data.get("fee").cloned().unwrap_or(Value::Null) });

    if !logged_in {
        return playback_restriction(
            "netease",
            "login_required",
            "网易云需要登录后尝试获取完整播放地址",
            "login",
            &extra(),
        );
    }
    if has_free_trial {
        return playback_restriction(
            "netease",
            "trial_only",
            "网易云仅返回试听片段，完整播放需要会员或购买",
            "upgrade",
            &extra(),
        );
    }
    if fee == 1.0 {
        if vip_ready {
            return playback_restriction(
                "netease",
                "copyright_unavailable",
                "当前会员状态下仍未取得可播放地址，已尝试在网易云内匹配同一录音版本",
                "switch_source",
                &extra(),
            );
        }
        return playback_restriction(
            "netease",
            "vip_required",
            "网易云歌曲需要 VIP 权限，当前无法获取完整播放地址",
            "upgrade",
            &extra(),
        );
    }
    if fee == 4.0 {
        return playback_restriction(
            "netease",
            "paid_required",
            "网易云歌曲需要单曲、专辑购买或更高权限",
            "purchase",
            &extra(),
        );
    }
    if fee == 8.0 {
        return playback_restriction(
            "netease",
            "copyright_unavailable",
            "当前网易云版本没有返回完整音源，已尝试匹配站内同一录音版本",
            "switch_source",
            &extra(),
        );
    }
    if code == 404.0 || code == 403.0 {
        return playback_restriction(
            "netease",
            "copyright_unavailable",
            "网易云版权暂不可播，换源或稍后重试会更稳",
            "switch_source",
            &extra(),
        );
    }
    playback_restriction(
        "netease",
        "url_unavailable",
        "网易云没有返回可播放地址，可能是版权、会员或地区限制",
        if logged_in { "switch_source" } else { "login" },
        &extra(),
    )
}

/// `NETEASE_QUALITY_CANDIDATES`：音质从高到低。
///
/// 🔴 `jymaster`（超清母带）标了 `svip` —— 非 SVIP 会被
/// [`crate::server_common::quality_candidates_from`] 之后的 `.filter` 滤掉。
/// 少这个标记就会向非会员请求母带，拿回一堆空 url。
pub const NETEASE_QUALITY_CANDIDATES: [(&str, i64, &str, bool); 5] = [
    ("jymaster", 1_999_000, "超清母带", true),
    ("hires", 1_999_000, "高清臻音", false),
    ("lossless", 1_411_000, "无损", false),
    ("exhigh", 999_000, "极高", false),
    ("standard", 128_000, "标准", false),
];

/// 把 [`NETEASE_QUALITY_CANDIDATES`] 转成 JS 那种对象数组（`qualityCandidatesFrom` 的入参）。
pub fn quality_candidates_json() -> Value {
    Value::Array(
        NETEASE_QUALITY_CANDIDATES
            .iter()
            .map(|(level, br, label, svip)| {
                json!({ "level": level, "br": br, "label": label, "svip": svip })
            })
            .collect(),
    )
}

/// `qualityCandidatesFrom(requested, CANDIDATES).filter(q => !q.svip || svipReady)`
pub fn netease_quality_candidates(requested: &str, svip_ready: bool) -> Vec<Value> {
    let all = crate::server_common::quality_candidates_from(
        &Value::String(requested.to_string()),
        &quality_candidates_json(),
    );
    all.into_iter()
        .filter(|candidate| {
            let svip = crate::js::js_truthy(&candidate.get("svip").cloned().unwrap_or(Value::Null));
            !svip || svip_ready
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_recognises_every_container() {
        assert_eq!(audio_probe_magic(b"ID3\x04\x00\x00"), "mp3-id3");
        assert_eq!(audio_probe_magic(b"fLaC\x00\x00\x00"), "flac");
        assert_eq!(audio_probe_magic(b"OggS\x00\x00\x00\x00"), "ogg");
        assert_eq!(audio_probe_magic(b"RIFF\x00\x00\x00\x00WAVEfmt "), "wave");
        assert_eq!(
            audio_probe_magic(b"\x00\x00\x00\x20ftypM4A \x00\x00"),
            "mp4"
        );
        // 帧同步字：0xFF 后跟高位全 1
        let mut frame = vec![0u8; 64];
        frame[10] = 0xFF;
        frame[11] = 0xFB;
        assert_eq!(audio_probe_magic(&frame), "mpeg-frame");
    }

    #[test]
    fn magic_rejects_html_and_short_garbage() {
        assert_eq!(audio_probe_magic(b""), "");
        assert_eq!(audio_probe_magic(b"<!DOCTYPE html><html>"), "");
        assert_eq!(audio_probe_magic(&[0x00; 1024]), "");
        // 前缀不够长
        assert_eq!(audio_probe_magic(b"ID"), "");
        assert_eq!(audio_probe_magic(b"RIFF"), "");
        assert_eq!(audio_probe_magic(b"fLa"), "");
    }

    /// `RIFF` 但偏移 8 不是 `WAVE` → 不是 wave；若没有帧同步字则空。
    #[test]
    fn riff_without_wave_is_not_wave() {
        assert_eq!(audio_probe_magic(b"RIFF\x00\x00\x00\x00AVI "), "");
    }

    /// 帧同步扫描的上界是 `min(len - 1, 2048)`，`i < scan`。
    ///
    /// 所以 `i = 2047` **仍会被扫到**（2047 < 2048），`i = 2048` 不会。
    /// 这是个差一位很容易写错的边界，专门钉一条。
    #[test]
    fn frame_scan_boundary_is_exactly_2048() {
        // i = 2047 在界内 → 命中
        let mut inside = vec![0u8; 3000];
        inside[2047] = 0xFF;
        inside[2048] = 0xE0;
        assert_eq!(audio_probe_magic(&inside), "mpeg-frame", "i=2047 在界内");

        // i = 2048 越过 scan 上界 → 不命中
        let mut outside = vec![0u8; 3000];
        outside[2048] = 0xFF;
        outside[2049] = 0xE0;
        assert_eq!(audio_probe_magic(&outside), "", "i=2048 越界");

        // 短 buffer 时上界由 len-1 决定：最后一字节不参与扫描
        let mut tail = vec![0u8; 100];
        tail[99] = 0xFF;
        assert_eq!(
            audio_probe_magic(&tail),
            "",
            "最后一字节的 0xFF 没有次字节，不该命中"
        );
    }

    #[test]
    fn probe_requires_512_bytes_and_audio_magic() {
        // 511 字节的合法 mp3 头 → 仍不合格
        let mut short = vec![0u8; 511];
        short[0..3].copy_from_slice(b"ID3");
        assert!(!ProbeResult::from_sample(200, &short, "audio/mpeg").ok);

        // 512 字节 → 合格
        let mut enough = vec![0u8; 512];
        enough[0..3].copy_from_slice(b"ID3");
        assert!(ProbeResult::from_sample(200, &enough, "audio/mpeg").ok);
        // 206 也是合格状态
        assert!(ProbeResult::from_sample(206, &enough, "audio/mpeg").ok);
        // 200 但 content-type 是 html → 不合格
        assert!(!ProbeResult::from_sample(200, &enough, "text/html; charset=utf-8").ok);
        // 200 但认不出魔数 → 不合格
        assert!(!ProbeResult::from_sample(200, &vec![0u8; 1024], "audio/mpeg").ok);
    }

    #[test]
    fn probe_reports_magic_and_bytes() {
        let mut sample = vec![0u8; 600];
        sample[0..4].copy_from_slice(b"fLaC");
        let result = ProbeResult::from_sample(200, &sample, "audio/flac");
        assert_eq!(result.magic, "flac");
        assert_eq!(result.bytes, 600);
        assert_eq!(result.status, 200);
    }

    #[test]
    fn restriction_orders_checks_from_specific_to_generic() {
        // 未登录最优先 —— 哪怕 fee 是 VIP 也先说登录
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 1 }),
            &json!({ "loggedIn": false }),
        );
        assert_eq!(out["category"], "login_required");
        assert_eq!(out["action"], "login");

        // 有 freeTrialInfo → trial_only（优先于 fee）
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 1, "freeTrialInfo": { "start": 0 } }),
            &json!({ "loggedIn": true }),
        );
        assert_eq!(out["category"], "trial_only");

        // fee=1 + 非 VIP → vip_required
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 1 }),
            &json!({ "loggedIn": true, "vipLevel": "none" }),
        );
        assert_eq!(out["category"], "vip_required");
        assert_eq!(out["action"], "upgrade");

        // fee=1 + VIP → copyright_unavailable（会员也拿不到）
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 1 }),
            &json!({ "loggedIn": true, "vipLevel": "vip" }),
        );
        assert_eq!(out["category"], "copyright_unavailable");
        assert_eq!(out["action"], "switch_source");

        // fee=4 → paid_required
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 4 }),
            &json!({ "loggedIn": true }),
        );
        assert_eq!(out["category"], "paid_required");
        assert_eq!(out["action"], "purchase");

        // fee=8 → copyright_unavailable
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 8 }),
            &json!({ "loggedIn": true }),
        );
        assert_eq!(out["category"], "copyright_unavailable");

        // code 404 / 403 → copyright_unavailable
        for code in [404, 403] {
            let out = classify_netease_playback_restriction(
                &json!({ "code": code }),
                &json!({ "loggedIn": true }),
            );
            assert_eq!(out["category"], "copyright_unavailable", "code {code}");
        }

        // 其余 → url_unavailable
        let out = classify_netease_playback_restriction(&json!({}), &json!({ "loggedIn": true }));
        assert_eq!(out["category"], "url_unavailable");
        assert_eq!(out["action"], "switch_source");
    }

    /// `vipType > 0` 也算会员（有些应答只给数字）。
    #[test]
    fn vip_type_number_counts_as_vip() {
        let out = classify_netease_playback_restriction(
            &json!({ "fee": 1 }),
            &json!({ "loggedIn": true, "vipType": 11 }),
        );
        assert_eq!(
            out["category"], "copyright_unavailable",
            "vipType>0 视为会员"
        );
    }

    /// 显式要 `jymaster` 时：非 SVIP 拿不到，SVIP 拿得到。
    ///
    /// 注意「空音质」的默认档是 `hires`（见 `normalize_quality_preference`），
    /// 所以只有**显式请求** `jymaster` 才会把母带排到第一位。
    #[test]
    fn jymaster_is_filtered_without_svip() {
        let without = netease_quality_candidates("jymaster", false);
        assert!(
            without
                .iter()
                .all(|item| item["level"].as_str() != Some("jymaster")),
            "非 SVIP 不该拿到母带"
        );
        let with = netease_quality_candidates("jymaster", true);
        assert_eq!(
            with.first().and_then(|item| item["level"].as_str()),
            Some("jymaster"),
            "显式要母带 + SVIP → 第一条就是母带"
        );
    }

    /// 空音质默认走 `hires`，母带直接被跳过（不依赖 svip 过滤）。
    #[test]
    fn empty_quality_defaults_to_hires() {
        let with = netease_quality_candidates("", true);
        assert_eq!(
            with.first().and_then(|item| item["level"].as_str()),
            Some("hires"),
            "空音质的默认档是 hires"
        );
        assert!(
            with.iter()
                .all(|item| item["level"].as_str() != Some("jymaster")),
            "从 hires 起取，母带在它前面，不该出现"
        );
    }
}
