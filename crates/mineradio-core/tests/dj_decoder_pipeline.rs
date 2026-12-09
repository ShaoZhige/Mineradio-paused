//! `dj_decoder` + `dj_pipeline` 的端到端：真解码器、真编排、假 HTTP。
//!
//! `dj_pipeline_recorded.rs` 用的是「按 spec 吐固定 PCM」的桩解码器，验的是编排；
//! 这一条反过来 —— 桩 HTTP、**真** symphonia 解码器，验的是「解码器接进编排之后
//! 每个统计字段还说得通」。两者缺一不可：只验编排会让解码器永远不被调用，
//! 只验解码器则不知道 `decode.chunks` / `decodedSamples` 这些字段有没有错位。

use std::sync::Mutex;

use mineradio_core::dj_decoder::SymphoniaDecoders;
use mineradio_core::dj_pipeline::{
    analyze_intro, analyze_stream, AudioIo, DjOptions, FetchedAudio, DEFAULT_UA,
};
use serde_json::Value;

/// MPEG1 Layer III / 128 kbps / 44.1 kHz / stereo 的静音帧（body 全 0）。
fn silence_frame() -> Vec<u8> {
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x00];
    frame.extend(std::iter::repeat_n(0u8, 413));
    frame
}

/// 造 `seconds` 秒的静音 mp3（每帧 1152 样本 / 44100 Hz）。
fn silence_mp3(seconds: f64) -> Vec<u8> {
    let frames = (seconds * 44_100.0 / 1152.0).ceil() as usize;
    let mut out = Vec::with_capacity(frames * 417);
    for _ in 0..frames {
        out.extend_from_slice(&silence_frame());
    }
    out
}

struct StubIo {
    body: Vec<u8>,
    head_length: Option<f64>,
    /// 记录每次 GET 的 Range，用来断言 intro 路径**没有**发 Range 请求。
    ranges: Mutex<Vec<Option<String>>>,
}

impl StubIo {
    fn new(body: Vec<u8>, head_length: Option<f64>) -> Self {
        Self {
            body,
            head_length,
            ranges: Mutex::new(Vec::new()),
        }
    }
}

impl AudioIo for StubIo {
    async fn head_content_length(&self, _url: &str, user_agent: Option<&str>) -> Option<f64> {
        assert_eq!(user_agent, Some(DEFAULT_UA), "HEAD 也要带 UA");
        self.head_length
    }

    async fn fetch(
        &self,
        _url: &str,
        user_agent: Option<&str>,
        range: Option<&str>,
    ) -> Result<FetchedAudio, String> {
        assert_eq!(user_agent, Some(DEFAULT_UA), "GET 也要带 UA");
        self.ranges.lock().unwrap().push(range.map(str::to_string));
        Ok(FetchedAudio {
            status: 200,
            has_body: true,
            chunks: self
                .body
                .chunks(8192)
                .map(|chunk| chunk.to_vec())
                .collect::<Vec<_>>(),
        })
    }
}

#[tokio::test]
async fn stream_analysis_decodes_every_sample_with_the_real_decoder() {
    let seconds = 12.0;
    let body = silence_mp3(seconds);
    let frames = (seconds * 44_100.0 / 1152.0).ceil() as usize;
    let io = StubIo::new(body, None);

    let opts = DjOptions {
        duration_sec: Some(seconds),
        intro_sec: None,
        user_agent: Some(DEFAULT_UA.to_string()),
        prefer_quality_full_stream: false,
    };
    // 12 秒 ≤ 3300 秒，直接走整段路径。
    let map = analyze_stream(
        &io,
        &SymphoniaDecoders,
        "http://example.com/a.mp3",
        &opts,
        1_700_000_000_000,
        &mut |_| {},
    )
    .await
    .expect("静音流也要能跑完");

    let json = map.to_json();
    let decode = decode_of(&json);
    assert_eq!(
        decode["decodedSamples"],
        Value::from((frames * 1152) as u64),
        "解出的样本总数必须等于帧数 × 1152"
    );
    // 这两个是浮点统计量，别用整数 JSON 比（`44100.0` 与 `44100` 在 serde_json 里不相等）。
    // `sampleRate` 是原始采样率；`effectiveSampleRate` 是**降采样后**的（默认每 4 个取一个）。
    assert_eq!(decode["sampleRate"].as_f64(), Some(44_100.0));
    assert_eq!(decode["effectiveSampleRate"].as_f64(), Some(44_100.0 / 4.0));
    // 125 KB 的流按 8 KB 切块 → 16 块。
    assert!(
        decode["chunks"].as_u64().unwrap_or(0) >= 15,
        "chunks 应当反映分块数：{decode}"
    );
    // 能量帧数 = 已解码时长 / hop（整段路径的 hop 是 0.01 秒），允许最后不足一跳的余量。
    let energy_frames = decode["frames"].as_u64().unwrap_or(0) as f64;
    let expected_frames = (frames * 1152) as f64 / 44_100.0 / 0.01;
    assert!(
        // hop 是离散推进的，每跳累积一点余量；差 3~4 帧是正常量级，差一倍才是错位。
        (energy_frames - expected_frames).abs() <= 6.0,
        "能量帧数应当约等于 {expected_frames}，实际 {energy_frames}"
    );
    assert_eq!(decode["requestedDurationSec"].as_f64(), Some(seconds));
    assert_eq!(
        decode["fullStreamQuality"],
        Value::from(false),
        "没有要求高质量就不该打这个标"
    );
}

#[tokio::test]
async fn intro_analysis_only_reads_the_requested_prefix() {
    // intro 会被 clamp 到 [90, 240]；给 100 秒音频 + intro=100。
    let body = silence_mp3(100.0);
    let io = StubIo::new(body, None);

    let opts = DjOptions {
        duration_sec: Some(300.0),
        intro_sec: Some(100.0),
        user_agent: Some(DEFAULT_UA.to_string()),
        prefer_quality_full_stream: false,
    };
    let map = analyze_intro(
        &io,
        &SymphoniaDecoders,
        "http://example.com/a.mp3",
        &opts,
        1_700_000_000_000,
    )
    .await
    .expect("intro 路径也要能跑完");

    let json = map.to_json();
    assert_eq!(json["partial"], Value::from(true));
    assert_eq!(
        json["fullDuration"],
        Value::from(300.0),
        "fullDuration 是**请求**的时长，不是实际解出来的"
    );
    let partial_until = json["partialUntilSec"].as_f64().unwrap_or(0.0);
    assert!(
        (99.0..=100.5).contains(&partial_until),
        "partialUntilSec 应当落在 intro 附近，实际 {partial_until}"
    );
    assert_eq!(
        json["tempoSource"],
        Value::from("podcast-dj-server-intro-offline")
    );

    // intro 路径不设 Range，也不做 HEAD。
    let ranges = io.ranges.lock().unwrap().clone();
    assert_eq!(ranges.len(), 1);
    assert!(ranges[0].is_none(), "intro 路径的 GET 不带 Range");

    // `limitSec = intro + 8`：100 秒的流会被提前掐断，不可能解满 100 秒。
    let decode = decode_of(&json);
    let effective = decode["effectiveDurationSec"].as_f64().unwrap_or(0.0);
    assert!(
        effective <= 100.5,
        "limitSec 应当把解码掐在 intro+8 之内，实际 {effective}"
    );
}

/// `map` 里的解码统计既可能在 `decode` 键（整段路径），也可能被 `extra` 追加 —— 统一取。
fn decode_of(json: &Value) -> &Value {
    json.get("decode").unwrap_or(&Value::Null)
}
