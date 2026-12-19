//! `server/dj-analyzer.js` 的编排层：选路径、取流、分块解码、拼装最终结构。
//!
//! 纯计算部分在 [`crate::dj_analyzer`]，这里只做「从 URL 到 beatmap」的那层胶水。
//! 外部依赖（HTTP、MP3 解码器）全部走 trait，理由见 `dj_analyzer` 的模块注释：
//! mpg123 是 WASM，任何 Rust 解码器的输出都不可能逐字节一致，所以这一层不验
//! 「解出来的 PCM 对不对」，只验「同样一串 PCM 喂进来，编排结果对不对」。
//!
//! 与 JS 对齐时踩过的三处：
//!
//! 1. `decodePodcastDjEnergyRange` 允许 206，`analyzePodcastDjStreamFull` 不允许 ——
//!    前者是 Range 请求，后者要求整段 200。
//! 2. Range 路径「无 body」报 `Audio response has no body`，整段路径无 body 却报
//!    `Audio fetch failed: <status>` —— 两处文案不同，别合并。
//! 3. `analyzePodcastDjRangeSamples` 在 HEAD 拿不到 content-length 时**静默回落**到
//!    整段分析，不抛错；HEAD 自己抛异常也被吞掉。

use serde_json::{json, Map, Value};

use crate::dj_analyzer::{
    build_beat_map, build_range_beats, clamp_range, plan_intro_trim, plan_range_windows, BeatMap,
    PcmEnergy,
};
use crate::js::{js_number, js_string, js_truthy};

/// JS 侧的 DEFAULT_UA。宿主可以覆盖（`opts.userAgent`）。
pub const DEFAULT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// 超过这个时长就不走「整段高质量」，直接抽样。
const FULL_STREAM_QUALITY_LIMIT_SEC: f64 = 7200.0;

/// 一个解码块。字段对应 `MPEGDecoder.decode()` 的返回值。
#[derive(Debug, Clone, Default)]
pub struct DecodedAudio {
    pub samples_decoded: usize,
    pub sample_rate: f64,
    pub left: Vec<f64>,
    /// 单声道时为空。
    pub right: Option<Vec<f64>>,
}

/// MP3 解码器。`decode(&[])` 是 JS 里挤尾部残留样本的那次调用。
///
/// `Send` 是给 axum 用的：解码器实例要跨 `await` 活在整个分析过程中，handler 的
/// future 必须 `Send`（symphonia 的 `Decoder` 本身就是 `Send + Sync`）。
pub trait MpegDecoder: Send {
    fn decode(&mut self, chunk: &[u8]) -> Option<DecodedAudio>;
}

/// 每次分析都要新建解码器（JS 里是 `new MPEGDecoder(...)`）。
pub trait DecoderProvider {
    fn open(&self) -> Box<dyn MpegDecoder>;
}

/// 一次 HTTP 取流的结果。
///
/// `chunks` 是响应体的分块，空块由编排层跳过（JS 的 `if (!value || !value.length) continue`）。
#[derive(Debug, Clone, Default)]
pub struct FetchedAudio {
    pub status: u16,
    pub has_body: bool,
    pub chunks: Vec<Vec<u8>>,
}

/// HTTP 侧。HEAD 只为拿 content-length，拿不到就是 `None`。
///
/// 两个方法都显式返回 `impl Future + Send` 而不是写成 `async fn`：axum 0.8 要求
/// handler 的 future `Send`，而泛型函数里 `I::fetch(..).await` 的 `Send` 性无法从
/// `async fn` 的 RPITIT 推出来。写成带 `+ Send` 的返回类型后，实现方少写了那个约束
/// 会直接编译不过（这正是我们要的）。
pub trait AudioIo {
    fn head_content_length(
        &self,
        url: &str,
        user_agent: Option<&str>,
    ) -> impl std::future::Future<Output = Option<f64>> + Send;

    fn fetch(
        &self,
        url: &str,
        user_agent: Option<&str>,
        range: Option<&str>,
    ) -> impl std::future::Future<Output = Result<FetchedAudio, String>> + Send;
}

/// `decodePodcastDjEnergyRange` 的入参。
#[derive(Debug, Clone, Default)]
pub struct RangeDecodeOptions {
    /// JS: `Math.max(0, Number(opts.durationSec) || 0)`
    pub duration_sec: f64,
    pub user_agent: Option<String>,
    /// 已解码时长到这就提前掐断（只用于试听）。
    pub limit_sec: f64,
    /// `Range: bytes=a-b` 的完整头值。
    pub range: Option<String>,
}

/// `decodePodcastDjEnergyRange` 的返回值。
#[derive(Debug, Clone)]
pub struct RangeEnergy {
    pub low_energy: Vec<f64>,
    pub hit_energy: Vec<f64>,
    pub hop_sec: f64,
    pub duration: f64,
    /// 与 JS 同序的 `{chunks, decodedSamples, sampleRate, effectiveSampleRate, frames}`。
    pub decode: Value,
}

/// `analyzePodcastDjStream` / `Intro` 的入参。
#[derive(Debug, Clone, Default)]
pub struct DjOptions {
    pub duration_sec: Option<f64>,
    pub intro_sec: Option<f64>,
    pub user_agent: Option<String>,
    pub prefer_quality_full_stream: bool,
}

impl DjOptions {
    /// 从一个任意 JSON 对象读选项 —— JS 侧 `opts` 就是这个形状，键名与取值都按
    /// `Number()` / `||` / `!!` 的语义解释，不是 `as_f64()` 那种严格解析。
    ///
    /// 注意 `userAgent`：JS 是 `opts.userAgent || DEFAULT_UA`，所以空串会回退到默认值，
    /// 这里用 `filter(js_truthy)` 表达同一件事，`None` 由 [`AudioIo`] 的实现补默认 UA。
    pub fn from_json(opts: &Value) -> Self {
        let get = |key: &str| match opts {
            Value::Object(map) => map.get(key),
            _ => None,
        };
        DjOptions {
            duration_sec: get("durationSec").map(js_number),
            intro_sec: get("introSec").map(js_number),
            user_agent: get("userAgent")
                .filter(|value| js_truthy(value))
                .map(js_string),
            prefer_quality_full_stream: get("preferQualityFullStream")
                .map(js_truthy)
                .unwrap_or(false),
        }
    }

    /// JS 的 `Math.max(0, Number(x) || 0)`：NaN / 缺失都当 0。
    fn duration_hint(&self) -> f64 {
        self.duration_sec
            .filter(|v| v.is_finite())
            .map(|v| v.max(0.0))
            .unwrap_or(0.0)
    }
}

fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn is_ok(status: u16) -> bool {
    (200..=299).contains(&status)
}

/// `createPcmEnergyTap` 的等价流程：取流 → 逐块解码 → 累计能量。
pub async fn decode_energy_range<I, P>(
    io: &I,
    decoders: &P,
    url: &str,
    opts: &RangeDecodeOptions,
) -> Result<RangeEnergy, String>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
{
    let mut decoder = decoders.open();
    let hop_sec = PcmEnergy::hop_for_range(opts.duration_sec);
    let mut tap = PcmEnergy::new(hop_sec);
    let mut chunks = 0usize;

    let fetched = io
        .fetch(url, opts.user_agent.as_deref(), opts.range.as_deref())
        .await?;
    if !is_ok(fetched.status) && fetched.status != 206 {
        return Err(format!("Audio fetch failed: {}", fetched.status));
    }
    if !fetched.has_body {
        return Err("Audio response has no body".to_string());
    }

    for chunk in &fetched.chunks {
        if chunk.is_empty() {
            continue;
        }
        chunks += 1;
        if let Some(d) = decoder.decode(chunk) {
            tap.process_decoded(
                d.samples_decoded,
                d.sample_rate,
                &d.left,
                d.right.as_deref(),
            );
        }
        // `limitSec && effectiveSampleRate && 已解码 >= limitSec`
        if opts.limit_sec != 0.0
            && tap.effective_sample_rate() != 0.0
            && tap.effective_samples as f64 / tap.effective_sample_rate() >= opts.limit_sec
        {
            break;
        }
    }

    // 空块挤尾巴。
    if let Some(d) = decoder.decode(&[]) {
        tap.process_decoded(
            d.samples_decoded,
            d.sample_rate,
            &d.left,
            d.right.as_deref(),
        );
    }
    tap.finish();

    // 先算完依赖 tap 的元数据，再把能量数组 move 出去；避免两条逐帧 f64 数组白白 clone 一次。
    let duration = tap.duration();
    let decode = tap.decode_info(chunks);
    Ok(RangeEnergy {
        low_energy: tap.low_energy,
        hit_energy: tap.hit_energy,
        hop_sec,
        duration,
        decode,
    })
}

/// `analyzePodcastDjIntro`：只解前 90~240 秒，出一个 `partial` 标记的 beatmap。
pub async fn analyze_intro<I, P>(
    io: &I,
    decoders: &P,
    url: &str,
    opts: &DjOptions,
    analyzed_at: i64,
) -> Result<BeatMap, String>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
{
    if !is_http_url(url) {
        return Err("Invalid audio url".to_string());
    }
    let requested_duration = opts.duration_hint();
    // JS 是 `Number(opts.introSec) || 180` —— 0 与 NaN 都退回 180，**不是**夹到 90。
    let intro_raw = opts
        .intro_sec
        .filter(|v| v.is_finite() && *v != 0.0)
        .unwrap_or(180.0);
    let intro_sec = clamp_range(intro_raw, 90.0, 240.0);

    let decoded = decode_energy_range(
        io,
        decoders,
        url,
        &RangeDecodeOptions {
            duration_sec: intro_sec,
            user_agent: opts.user_agent.clone(),
            limit_sec: intro_sec + 8.0,
            range: None,
        },
    )
    .await?;

    let RangeEnergy {
        low_energy,
        hit_energy,
        hop_sec,
        duration,
        decode: decode_value,
    } = decoded;
    let trim = plan_intro_trim(low_energy.len(), hop_sec, Some(intro_sec));
    let low = &low_energy[..trim.frame_limit];
    let hit = &hit_energy[..trim.frame_limit];
    let mut map = build_beat_map(low, hit, hop_sec, trim.map_duration, analyzed_at);
    map.retag(trim.map_duration, "podcast-dj-server-intro-offline");

    // JS 的赋值顺序：partial → partialUntilSec → fullDuration → decode，
    // tempoSource 是覆盖已有键（原位不动），debug 也是。
    map.extra.push(("partial".into(), json!(true)));
    map.extra
        .push(("partialUntilSec".into(), json!(trim.map_duration)));
    map.extra
        .push(("fullDuration".into(), json!(requested_duration)));

    // decode 已是自有 Value，直接取走 Map，不再 clone 整个对象。
    let mut decode = match decode_value {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    decode.insert("intro".into(), json!(true));
    decode.insert("requestedDurationSec".into(), json!(requested_duration));
    decode.insert("effectiveDurationSec".into(), json!(duration));
    decode.insert("partialUntilSec".into(), json!(trim.map_duration));
    map.extra.push(("decode".into(), Value::Object(decode)));

    // 正常结果里 debug 已在原位（analyzedAt 之后），只在末尾补两个键；
    // 空结果没有 debug 键，JS 会新建一个并落在最未尾 —— 顺序不同，不能混。
    let debug_existed = map.debug.is_some();
    let mut debug = match map.debug.take() {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    debug.insert("intro".into(), json!(true));
    debug.insert("partialUntilSec".into(), json!(trim.map_duration));
    if debug_existed {
        map.debug = Some(Value::Object(debug));
    } else {
        map.extra.push(("debug".into(), Value::Object(debug)));
    }

    Ok(map)
}

/// `analyzePodcastDjStreamFull`：整段解码（不限时长）。
pub async fn analyze_stream_full<I, P>(
    io: &I,
    decoders: &P,
    url: &str,
    opts: &DjOptions,
    analyzed_at: i64,
) -> Result<BeatMap, String>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
{
    let mut decoder = decoders.open();
    let duration_hint = opts.duration_hint();
    let hop_sec = PcmEnergy::hop_for_full(duration_hint);
    let mut tap = PcmEnergy::new(hop_sec);
    let mut chunks = 0usize;

    let fetched = io.fetch(url, opts.user_agent.as_deref(), None).await?;
    // 注意文案：整段路径无 body 也报 fetch failed，不报 no body。
    if !is_ok(fetched.status) || !fetched.has_body {
        return Err(format!("Audio fetch failed: {}", fetched.status));
    }

    for chunk in &fetched.chunks {
        if chunk.is_empty() {
            continue;
        }
        chunks += 1;
        if let Some(d) = decoder.decode(chunk) {
            tap.process_decoded(
                d.samples_decoded,
                d.sample_rate,
                &d.left,
                d.right.as_deref(),
            );
        }
    }
    if let Some(d) = decoder.decode(&[]) {
        tap.process_decoded(
            d.samples_decoded,
            d.sample_rate,
            &d.left,
            d.right.as_deref(),
        );
    }
    tap.finish();

    let effective_duration = tap.duration();
    let duration = if effective_duration != 0.0 {
        effective_duration
    } else {
        duration_hint
    };
    let mut map = build_beat_map(
        &tap.low_energy,
        &tap.hit_energy,
        hop_sec,
        duration,
        analyzed_at,
    );

    let mut decode = match tap.decode_info(chunks) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    decode.insert("requestedDurationSec".into(), json!(duration_hint));
    decode.insert("effectiveDurationSec".into(), json!(effective_duration));
    decode.insert(
        "fullStreamQuality".into(),
        json!(opts.prefer_quality_full_stream),
    );
    map.extra.push(("decode".into(), Value::Object(decode)));
    Ok(map)
}

/// `analyzePodcastDjRangeSamples`：HEAD 探长度 → 逐窗 Range 解码 → 拼全曲网格。
pub async fn analyze_range_samples<I, P>(
    io: &I,
    decoders: &P,
    url: &str,
    opts: &DjOptions,
    analyzed_at: i64,
) -> Result<BeatMap, String>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
{
    let duration = opts.duration_hint();
    if duration == 0.0 {
        return Err("Long podcast analysis needs duration".to_string());
    }

    let content_length = io
        .head_content_length(url, opts.user_agent.as_deref())
        .await
        .unwrap_or(0.0);
    if content_length == 0.0 {
        // 静默回落：JS 这里没有 catch 之外的任何提示。
        return analyze_stream_full(io, decoders, url, opts, analyzed_at).await;
    }

    let windows = plan_range_windows(duration, content_length);
    let mut sample_maps: Vec<(f64, BeatMap)> = Vec::new();
    let mut total_chunks = 0usize;
    let mut total_decoded = 0u64;

    for w in &windows {
        let decoded = decode_energy_range(
            io,
            decoders,
            url,
            &RangeDecodeOptions {
                duration_sec: w.window_sec,
                user_agent: opts.user_agent.clone(),
                limit_sec: 0.0,
                range: Some(w.range_header()),
            },
        )
        .await?;

        total_chunks += decoded
            .decode
            .get("chunks")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        total_decoded += decoded
            .decode
            .get("decodedSamples")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let map_duration = if decoded.duration != 0.0 {
            decoded.duration
        } else {
            w.window_sec
        };
        let map = build_beat_map(
            &decoded.low_energy,
            &decoded.hit_energy,
            decoded.hop_sec,
            map_duration,
            analyzed_at,
        );
        if map.grid_step.is_some() && map.visual_beat_count >= 8 {
            sample_maps.push((w.approx_offset, map));
        }
    }

    Ok(build_range_beats(
        &sample_maps,
        duration,
        content_length,
        total_chunks,
        total_decoded,
        analyzed_at,
    ))
}

/// `analyzePodcastDjStream`：三档分流。
///
/// - `(3300, 7200]`：先试整段高质量，失败时 `warn` 一句再回落抽样。
/// - `> 7200`：直接抽样。
/// - 其余：整段。
pub async fn analyze_stream<I, P>(
    io: &I,
    decoders: &P,
    url: &str,
    opts: &DjOptions,
    analyzed_at: i64,
    warn: &mut (dyn FnMut(&str) + Send),
) -> Result<BeatMap, String>
where
    I: AudioIo + Sync + ?Sized,
    P: DecoderProvider + Sync + ?Sized,
{
    if !is_http_url(url) {
        return Err("Invalid audio url".to_string());
    }
    let duration_sec = opts.duration_hint();

    if duration_sec > 3300.0 && duration_sec <= FULL_STREAM_QUALITY_LIMIT_SEC {
        let mut quality = opts.clone();
        quality.prefer_quality_full_stream = true;
        match analyze_stream_full(io, decoders, url, &quality, analyzed_at).await {
            Ok(mut map) => {
                let mut debug = match map.debug.take() {
                    Some(Value::Object(m)) => m,
                    _ => Map::new(),
                };
                debug.insert("fullStreamQuality".into(), json!(true));
                debug.insert("requestedDurationSec".into(), json!(duration_sec));
                map.debug = Some(Value::Object(debug));
                Ok(map)
            }
            Err(err) => {
                warn(&format!(
                    "[PodcastDjBeatmap] full-stream quality path failed, falling back to range: {}",
                    err
                ));
                analyze_range_samples(io, decoders, url, opts, analyzed_at).await
            }
        }
    } else if duration_sec > FULL_STREAM_QUALITY_LIMIT_SEC {
        analyze_range_samples(io, decoders, url, opts, analyzed_at).await
    } else {
        analyze_stream_full(io, decoders, url, opts, analyzed_at).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个只会吐固定 PCM 的解码器，用来钉「编排层怎么读解码结果」。
    struct StubDecoder {
        blocks: Vec<Option<DecodedAudio>>,
        cursor: usize,
    }

    impl MpegDecoder for StubDecoder {
        fn decode(&mut self, _chunk: &[u8]) -> Option<DecodedAudio> {
            let out = self.blocks.get(self.cursor).cloned().flatten();
            self.cursor += 1;
            out
        }
    }

    struct StubProvider {
        blocks: Vec<Option<DecodedAudio>>,
    }

    impl DecoderProvider for StubProvider {
        fn open(&self) -> Box<dyn MpegDecoder> {
            Box::new(StubDecoder {
                blocks: self.blocks.clone(),
                cursor: 0,
            })
        }
    }

    struct StubIo {
        head: Option<f64>,
        fetched: FetchedAudio,
    }

    impl AudioIo for StubIo {
        async fn head_content_length(&self, _url: &str, _ua: Option<&str>) -> Option<f64> {
            self.head
        }

        async fn fetch(
            &self,
            _url: &str,
            _ua: Option<&str>,
            _range: Option<&str>,
        ) -> Result<FetchedAudio, String> {
            Ok(self.fetched.clone())
        }
    }

    fn block(n: usize) -> Option<DecodedAudio> {
        Some(DecodedAudio {
            samples_decoded: n,
            sample_rate: 44100.0,
            left: vec![0.5; n],
            right: Some(vec![0.25; n]),
        })
    }

    #[tokio::test]
    async fn range_rejects_non_206_bad_status() {
        let io = StubIo {
            head: None,
            fetched: FetchedAudio {
                status: 404,
                has_body: true,
                chunks: vec![vec![1, 2, 3]],
            },
        };
        let p = StubProvider { blocks: vec![] };
        let err = decode_energy_range(&io, &p, "http://x/a.mp3", &RangeDecodeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err, "Audio fetch failed: 404");
    }

    #[tokio::test]
    async fn range_accepts_206_and_chunks_count_skips_empty() {
        let io = StubIo {
            head: None,
            fetched: FetchedAudio {
                status: 206,
                has_body: true,
                chunks: vec![vec![1], vec![], vec![2, 3]],
            },
        };
        // 两个非空块 + 尾部空块
        let p = StubProvider {
            blocks: vec![block(100), block(100), block(0)],
        };
        let out = decode_energy_range(
            &io,
            &p,
            "http://x/a.mp3",
            &RangeDecodeOptions {
                duration_sec: 10.0,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(out.decode["chunks"], 2);
        assert_eq!(out.decode["decodedSamples"], 200);
    }

    #[tokio::test]
    async fn range_no_body_message_differs_from_full() {
        let io = StubIo {
            head: None,
            fetched: FetchedAudio {
                status: 200,
                has_body: false,
                chunks: vec![],
            },
        };
        let p = StubProvider { blocks: vec![] };
        let err = decode_energy_range(&io, &p, "http://x/a.mp3", &RangeDecodeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err, "Audio response has no body");

        let err = analyze_stream_full(&io, &p, "http://x/a.mp3", &DjOptions::default(), 0)
            .await
            .unwrap_err();
        assert_eq!(err, "Audio fetch failed: 200");
    }

    #[tokio::test]
    async fn head_without_length_falls_back_to_full_stream() {
        let io = StubIo {
            head: None,
            fetched: FetchedAudio {
                status: 200,
                has_body: true,
                chunks: vec![vec![1], vec![2]],
            },
        };
        let p = StubProvider {
            blocks: vec![block(500), block(500), block(0)],
        };
        let map = analyze_range_samples(
            &io,
            &p,
            "http://x/a.mp3",
            &DjOptions {
                duration_sec: Some(99999.0),
                ..Default::default()
            },
            7,
        )
        .await
        .unwrap();
        // 回落到整段：顶层 decode 存在，且不是抽样结构
        assert!(map.extra.iter().any(|(k, _)| k == "decode"));
        assert_eq!(
            map.tempo_source,
            if map.grid_step.is_some() {
                "podcast-dj-server-low-offline"
            } else {
                "podcast-dj-server-empty"
            }
        );
    }

    #[tokio::test]
    async fn range_without_duration_errors_before_any_request() {
        let io = StubIo {
            head: Some(1000.0),
            fetched: FetchedAudio::default(),
        };
        let p = StubProvider { blocks: vec![] };
        let err = analyze_range_samples(&io, &p, "http://x/a.mp3", &DjOptions::default(), 0)
            .await
            .unwrap_err();
        assert_eq!(err, "Long podcast analysis needs duration");
    }

    #[tokio::test]
    async fn empty_chunks_are_not_counted_in_either_path() {
        // 两条路径各有一份 `chunks++`，改一处不影响另一处 —— 所以两边都钉。
        let io = StubIo {
            head: None,
            fetched: FetchedAudio {
                status: 200,
                has_body: true,
                chunks: vec![vec![1], vec![], vec![2]],
            },
        };
        let p = StubProvider {
            blocks: vec![block(10), block(10), block(0)],
        };

        let out = decode_energy_range(
            &io,
            &p,
            "http://x/a.mp3",
            &RangeDecodeOptions {
                duration_sec: 10.0,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(out.decode["chunks"], 2, "range 路径把空块也计了");

        let map = analyze_stream_full(&io, &p, "http://x/a.mp3", &DjOptions::default(), 0)
            .await
            .unwrap();
        let decode = map
            .extra
            .iter()
            .find(|(k, _)| k == "decode")
            .map(|(_, v)| v)
            .expect("整段路径必有 decode");
        assert_eq!(decode["chunks"], 2, "整段路径把空块也计了");
    }

    #[tokio::test]
    async fn quality_path_failure_warns_then_falls_back() {
        struct FailingIo;
        impl AudioIo for FailingIo {
            async fn head_content_length(&self, _u: &str, _a: Option<&str>) -> Option<f64> {
                Some(1000.0)
            }
            async fn fetch(
                &self,
                _u: &str,
                _a: Option<&str>,
                _r: Option<&str>,
            ) -> Result<FetchedAudio, String> {
                Err("boom".into())
            }
        }
        // 第一次 full 失败 → warn → 回落 range，range 也失败（这里只验 warn 与错误透出）
        let p = StubProvider { blocks: vec![] };
        let mut warned = Vec::new();
        let mut w = |s: &str| warned.push(s.to_string());
        let err = analyze_stream(
            &FailingIo,
            &p,
            "http://x/a.mp3",
            &DjOptions {
                duration_sec: Some(5000.0),
                ..Default::default()
            },
            0,
            &mut w,
        )
        .await
        .unwrap_err();
        assert_eq!(err, "boom");
        assert_eq!(warned.len(), 1);
        assert!(warned[0].contains("falling back to range"));
    }
}
