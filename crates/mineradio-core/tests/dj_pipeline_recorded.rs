//! 第二刀的回放：`dj_pipeline` 的编排层。
//!
//! 与 `dj_analyzer_recorded.rs` 共用同一份 fixture，只取 `analyzePodcastDjStream` /
//! `analyzePodcastDjIntro` / `analyzePodcastDjRangeSamples` 三类。
//!
//! 解码器与 HTTP 都是桩，但 PCM 不是「录下来的」而是按 spec 重建 —— 录制器用的是一套
//! 纯整数算法（xorshift32 → 取高 16 位），两侧逐样本完全相同，所以从 lowEnergy 往后
//! 的一切（beats / debug / decode 统计）都能拿 1e-9 的相对容差比，不需要放宽。

use mineradio_core::dj_analyzer::BeatMap;
use mineradio_core::dj_pipeline::{
    analyze_intro, analyze_range_samples, analyze_stream, AudioIo, DecodedAudio, DecoderProvider,
    DjOptions, FetchedAudio, MpegDecoder,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/dj-analyzer-cases.jsonl");

/// 与录制器里的 `FIXED_NOW` 同一个值（`analyzedAt` 只进返回值，不参与计算）。
const FIXED_NOW: i64 = 1764144000000;
const TOL: f64 = 1e-9;

const PIPELINE_FNS: [&str; 3] = [
    "analyzePodcastDjStream",
    "analyzePodcastDjIntro",
    "analyzePodcastDjRangeSamples",
];

// ---------- 与录制器逐字对齐的浮点比较 ----------

fn compare(path: &str, expected: &Value, actual: &Value, tol: f64) {
    match (expected, actual) {
        (Value::Object(exp), Value::Object(act)) => {
            let exp_keys: Vec<&String> = exp.keys().collect();
            let act_keys: Vec<&String> = act.keys().collect();
            assert_eq!(exp_keys, act_keys, "{path} 的键集或键序不一致");
            for (key, value) in exp {
                compare(&format!("{path}.{key}"), value, &act[key], tol);
            }
        }
        (Value::Array(exp), Value::Array(act)) => {
            assert_eq!(exp.len(), act.len(), "{path} 长度不一致");
            for (i, (e, a)) in exp.iter().zip(act.iter()).enumerate() {
                compare(&format!("{path}[{i}]"), e, a, tol);
            }
        }
        (Value::Number(exp), Value::Number(act)) => {
            let e = exp.as_f64().expect("数字");
            let a = act.as_f64().expect("数字");
            let scale = e.abs().max(a.abs()).max(1.0);
            let diff = (e - a).abs();
            assert!(
                diff <= tol * scale,
                "{path} 数值差 {diff:e}（期望 {e} 实际 {a}，容差 {:e}）",
                tol * scale
            );
        }
        _ => assert_eq!(expected, actual, "{path} 类型或值不一致"),
    }
}

fn cases() -> Vec<Value> {
    FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("用例不是合法 JSON"))
        .collect()
}

fn label(case: &Value, index: usize) -> String {
    format!(
        "#{} {} — {}",
        index + 1,
        case["fn"].as_str().unwrap_or("?"),
        case["note"].as_str().unwrap_or("")
    )
}

// ---------- PCM 重建 ----------

fn xorshift(mut s: u32) -> u32 {
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    s
}

#[derive(Debug, Clone)]
struct PcmSpec {
    sample_rate: f64,
    channels: usize,
    seed: u32,
    chunk_frames: usize,
    frames: usize,
    /// (everyFrames, lenFrames, gain)
    kick: Option<(usize, usize, f64)>,
}

impl PcmSpec {
    fn from_json(v: &Value) -> Self {
        let kick = v.get("kick").and_then(Value::as_object).map(|k| {
            (
                k["everyFrames"].as_u64().unwrap_or(0) as usize,
                k["lenFrames"].as_u64().unwrap_or(0) as usize,
                k["gain"].as_f64().unwrap_or(1.0),
            )
        });
        Self {
            sample_rate: v["sampleRate"].as_f64().unwrap_or(44100.0),
            channels: v["channels"].as_u64().unwrap_or(1) as usize,
            seed: v["seed"].as_u64().unwrap_or(0) as u32,
            chunk_frames: v["chunkFrames"].as_u64().unwrap_or(4096) as usize,
            frames: v["frames"].as_u64().unwrap_or(0) as usize,
            kick,
        }
    }
}

struct PcmCursor {
    spec: PcmSpec,
    start: usize,
    seed: u32,
}

impl PcmCursor {
    fn new(spec: PcmSpec) -> Self {
        let seed = spec.seed;
        Self {
            spec,
            start: 0,
            seed,
        }
    }

    fn next_block(&mut self) -> Option<DecodedAudio> {
        if self.start >= self.spec.frames || self.spec.chunk_frames == 0 {
            return None;
        }
        let count = self.spec.chunk_frames.min(self.spec.frames - self.start);
        let gain = self.spec.kick.map(|k| k.2).unwrap_or(1.0);
        let mut left = vec![0.0f64; count];
        let mut right = if self.spec.channels == 2 {
            Some(vec![0.0f64; count])
        } else {
            None
        };

        for i in 0..count {
            let abs = self.start + i;
            let loud = match self.spec.kick {
                Some((every, len, _)) if every > 0 => abs % every < len,
                _ => false,
            };
            self.seed = xorshift(self.seed);
            let mut v = (i64::from(self.seed >> 16) - 32768) as f64 / 32768.0;
            if loud {
                v *= gain;
            }
            left[i] = v.clamp(-1.0, 1.0);
            if let Some(r) = right.as_mut() {
                self.seed = xorshift(self.seed);
                let mut w = (i64::from(self.seed >> 16) - 32768) as f64 / 32768.0;
                if loud {
                    w *= gain;
                }
                r[i] = w.clamp(-1.0, 1.0);
            }
        }
        self.start += count;
        Some(DecodedAudio {
            samples_decoded: count,
            sample_rate: self.spec.sample_rate,
            left,
            right,
        })
    }
}

// ---------- 桩 ----------

struct StubDecoder {
    cursor: PcmCursor,
}

impl MpegDecoder for StubDecoder {
    fn decode(&mut self, chunk: &[u8]) -> Option<DecodedAudio> {
        if chunk.is_empty() {
            // 「挤尾部残留样本」那次调用，桩里没有残留。
            return None;
        }
        self.cursor.next_block()
    }
}

struct StubProvider {
    spec: PcmSpec,
}

impl DecoderProvider for StubProvider {
    fn open(&self) -> Box<dyn MpegDecoder> {
        Box::new(StubDecoder {
            cursor: PcmCursor::new(self.spec.clone()),
        })
    }
}

struct StubIo {
    head_fails: bool,
    content_length: Option<f64>,
    chunk_count: usize,
    chunk_bytes: usize,
    empty_at: Option<usize>,
    get_status: u16,
    fail_first_get: bool,
    fail_status: u16,
    no_body: bool,
    gets: std::sync::atomic::AtomicUsize,
    // `AudioIo` 现在要求 `Sync`（axum 的 handler future 必须 Send），
    // 于是记录调用只能走 Mutex，不能用 Cell / RefCell。
    calls: std::sync::Mutex<Vec<Value>>,
}

impl StubIo {
    fn from_json(spec: &Value) -> Self {
        Self {
            head_fails: spec["headFails"].as_bool().unwrap_or(false),
            content_length: spec.get("contentLength").and_then(Value::as_f64),
            chunk_count: spec["chunkCount"].as_u64().unwrap_or(0) as usize,
            chunk_bytes: spec["chunkBytes"].as_u64().unwrap_or(16) as usize,
            empty_at: spec
                .get("emptyAt")
                .and_then(Value::as_u64)
                .map(|v| v as usize),
            get_status: spec["getStatus"].as_u64().unwrap_or(200) as u16,
            fail_first_get: spec["failFirstGet"].as_bool().unwrap_or(false),
            fail_status: spec["failStatus"].as_u64().unwrap_or(500) as u16,
            no_body: spec["noBody"].as_bool().unwrap_or(false),
            gets: std::sync::atomic::AtomicUsize::new(0),
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn push_call(&self, method: &str, range: Option<&str>) {
        self.calls.lock().unwrap().push(serde_json::json!({
            "method": method,
            "range": range,
        }));
    }

    fn body_chunks(&self) -> Vec<Vec<u8>> {
        (0..self.chunk_count)
            .map(|i| {
                if self.empty_at == Some(i) {
                    Vec::new()
                } else {
                    // 内容不参与计算（桩解码器只看长度是否为零）。
                    (0..self.chunk_bytes)
                        .map(|k| ((i + k) & 0xff) as u8)
                        .collect()
                }
            })
            .collect()
    }
}

impl AudioIo for StubIo {
    async fn head_content_length(&self, _url: &str, _user_agent: Option<&str>) -> Option<f64> {
        self.push_call("HEAD", None);
        if self.head_fails {
            // JS 里 HEAD 抛异常会被 catch 吞掉 → contentLength 归 0。
            return None;
        }
        self.content_length
    }

    async fn fetch(
        &self,
        _url: &str,
        _user_agent: Option<&str>,
        range: Option<&str>,
    ) -> Result<FetchedAudio, String> {
        self.push_call("GET", range);
        let gets = self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let status = if self.fail_first_get && gets == 1 {
            self.fail_status
        } else {
            self.get_status
        };
        Ok(FetchedAudio {
            status,
            has_body: !self.no_body,
            chunks: if self.no_body {
                Vec::new()
            } else {
                self.body_chunks()
            },
        })
    }
}

// ---------- 用例 ----------

fn options_from(v: &Value) -> DjOptions {
    DjOptions {
        duration_sec: v.get("durationSec").and_then(Value::as_f64),
        intro_sec: v.get("introSec").and_then(Value::as_f64),
        user_agent: v
            .get("userAgent")
            .and_then(Value::as_str)
            .map(str::to_string),
        prefer_quality_full_stream: v
            .get("preferQualityFullStream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

#[tokio::test]
async fn pipeline_cases_match_js() {
    let mut seen = 0usize;

    for (index, case) in cases().iter().enumerate() {
        let fn_name = case["fn"].as_str().unwrap_or("");
        if !PIPELINE_FNS.contains(&fn_name) {
            continue;
        }
        seen += 1;
        let tag = label(case, index);

        let io = StubIo::from_json(&case["io"]);
        let provider = StubProvider {
            spec: PcmSpec::from_json(&case["pcm"]),
        };
        let opts = options_from(&case["opts"]);
        let url = case["url"].as_str().unwrap_or("");

        let mut warnings: Vec<String> = Vec::new();
        let result: Result<BeatMap, String> = match fn_name {
            "analyzePodcastDjStream" => {
                let mut warn = |s: &str| warnings.push(s.to_string());
                analyze_stream(&io, &provider, url, &opts, FIXED_NOW, &mut warn).await
            }
            "analyzePodcastDjIntro" => analyze_intro(&io, &provider, url, &opts, FIXED_NOW).await,
            _ => analyze_range_samples(&io, &provider, url, &opts, FIXED_NOW).await,
        };

        // 请求序列是这组用例最想钉的东西：三档分流与回落全在这里体现。
        let expected_calls = case["calls"].clone();
        compare(
            &format!("{tag} :: calls"),
            &expected_calls,
            &Value::Array(io.calls.lock().unwrap().clone()),
            TOL,
        );

        let expected_warnings = case["warnings"].clone();
        compare(
            &format!("{tag} :: warnings"),
            &expected_warnings,
            &serde_json::json!(warnings),
            TOL,
        );

        if let Some(expected_err) = case.get("error").and_then(Value::as_str) {
            let err = result.expect_err("JS 抛错了，Rust 却成功了");
            assert_eq!(err, expected_err, "{tag} 的错误文案不一致");
            continue;
        }

        let map = result.unwrap_or_else(|e| panic!("{tag} Rust 报错：{e}"));
        compare(
            &format!("{tag} :: result"),
            &case["result"],
            &map.to_json(),
            TOL,
        );
    }

    assert_eq!(seen, 15, "fixture 里的编排用例数量变了？");
}

/// 录制覆盖不到的分支：`limitSec` 提前掐断。
///
/// 要真跑出来得喂 98 秒音频，fixture 里放不下，所以用桩直接数块数：
/// 每块 1 秒（44100 样本 @44.1k，step=4 → 11025 有效/秒），limitSec=2.5 应在第 3 块后停。
#[tokio::test]
async fn limit_sec_breaks_after_enough_audio() {
    struct OneSecondDecoder;

    impl MpegDecoder for OneSecondDecoder {
        fn decode(&mut self, chunk: &[u8]) -> Option<DecodedAudio> {
            if chunk.is_empty() {
                return None;
            }
            Some(DecodedAudio {
                samples_decoded: 44100,
                sample_rate: 44100.0,
                left: vec![0.5; 44100],
                right: None,
            })
        }
    }

    struct OneSecondProvider;

    impl DecoderProvider for OneSecondProvider {
        fn open(&self) -> Box<dyn MpegDecoder> {
            Box::new(OneSecondDecoder)
        }
    }

    let io = StubIo {
        head_fails: false,
        content_length: None,
        chunk_count: 10,
        chunk_bytes: 8,
        empty_at: None,
        get_status: 200,
        fail_first_get: false,
        fail_status: 500,
        no_body: false,
        gets: std::sync::atomic::AtomicUsize::new(0),
        calls: std::sync::Mutex::new(Vec::new()),
    };

    let out = mineradio_core::dj_pipeline::decode_energy_range(
        &io,
        &OneSecondProvider,
        "http://x/a.mp3",
        &mineradio_core::dj_pipeline::RangeDecodeOptions {
            duration_sec: 600.0,
            user_agent: None,
            limit_sec: 2.5,
            range: None,
        },
    )
    .await
    .unwrap();

    // 3 块 = 3 秒 ≥ 2.5，第 4 块不再解。
    assert_eq!(out.decode["chunks"], 3);
    assert_eq!(out.decode["decodedSamples"], 3 * 44100);
}
