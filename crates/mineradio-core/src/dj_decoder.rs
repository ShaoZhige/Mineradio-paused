//! `/api/podcast/dj-beatmap` 的 MP3 解码运行时。
//!
//! `dj_pipeline` 把「取流」与「解码」都抽成了 trait，这里提供解码那一半的生产实现。
//!
//! # 为什么不用 `MediaSourceStream`
//!
//! 第一直觉是把字节追加进一个可增长的 `MediaSource`，然后反复 `FormatReader::next_packet()`
//! —— 实测**不行**：symphonia-core 的 `MediaSourceStream` 一旦读到 EOF 就把 `end of stream`
//! 记在内部，之后 source 再长出新数据它也不读了（300 帧的样本流按 1KB 分块喂只解出 180 帧）。
//!
//! 所以这里自己做帧边界：解析 4 字节帧头算帧长 → 把完整帧交给**同一个** `MpaDecoder`
//! 逐帧 `decode`。复用同一个解码器实例很关键 —— MP3 有 bit reservoir，`main_data_begin`
//! 会引用前几帧的主数据；每帧新建解码器会让每帧的第一 granule 解码成噪声。
//!
//! # 与 JS 的偏差（有意为之）
//!
//! JS 用 `mpg123-decoder`（WASM），换任何 Rust 解码器都不可能逐字节一致 —— `dj_pipeline`
//! 的模块注释已经把这条划掉了：只验编排，不验 PCM。这一层因此只保证「完整帧不丢、
//! 半帧不吞、坏帧跳过」，不保证样本值相同。
//!
//! 能容忍的三种开头：ID3v2 tag（播客流常见）、帧前的垃圾字节、被 Range 切在半帧上的首块。

use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_MP3};
use symphonia::core::formats::Packet;

use crate::dj_pipeline::{DecodedAudio, DecoderProvider, MpegDecoder};

/// 帧头扫不到同步时，最多留这么多字节的尾巴等下一块 —— 再多就是垃圾输入（比如服务器
/// 回了一页 HTML），留着只会越积越大。
const MAX_UNSYNCED_BUFFER: usize = 64 * 1024;

/// `DecoderProvider` 的无状态实现：每次分析新建一个流式解码器。
#[derive(Debug, Default, Clone, Copy)]
pub struct SymphoniaDecoders;

impl DecoderProvider for SymphoniaDecoders {
    fn open(&self) -> Box<dyn MpegDecoder> {
        Box::new(MpaStreamDecoder::new())
    }
}

/// MPEG1/2/2.5 Layer I/II/III 的比特率表（kbps）。
///
/// 顺序是 `[MPEG1-L1, MPEG1-L2, MPEG1-L3, MPEG2-L1, MPEG2-L2/3]`。
const BITRATES: [[u32; 16]; 5] = [
    [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
    ],
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
    ],
    [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ],
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
    ],
    [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ],
];

/// 采样率表：MPEG1 / MPEG2 / MPEG2.5。
const SAMPLE_RATES: [[u32; 3]; 3] = [
    [44100, 48000, 32000],
    [22050, 24000, 16000],
    [11025, 12000, 8000],
];

/// 一个帧头能算出来的东西。只用得上帧长与采样率，但声道数和每帧样本数一起算出来
/// 能让单测直接断言。
#[derive(Debug, Clone, Copy)]
pub struct FrameHeader {
    pub frame_size: usize,
    pub samples: usize,
    pub sample_rate: u32,
    pub channels: usize,
}

/// 解析 4 字节帧头。非法返回 `None`（调用方按「不同步」处理，前移一字节重扫）。
pub fn parse_frame_header(bytes: &[u8]) -> Option<FrameHeader> {
    if bytes.len() < 4 || bytes[0] != 0xFF || (bytes[1] & 0xE0) != 0xE0 {
        return None;
    }
    // 0 = MPEG2.5、1 = 保留、2 = MPEG2、3 = MPEG1
    let version = (bytes[1] >> 3) & 0x03;
    // 1 = Layer III、2 = Layer II、3 = Layer I、0 = 保留
    let layer = (bytes[1] >> 1) & 0x03;
    if version == 1 || layer == 0 {
        return None;
    }
    let bitrate_index = (bytes[2] >> 4) as usize;
    let rate_index = ((bytes[2] >> 2) & 0x03) as usize;
    let padding = ((bytes[2] >> 1) & 0x01) as usize;
    // 0 = free bitrate（帧长不可推算）、15 = 非法；采样率索引 3 也是保留值。
    if bitrate_index == 0 || bitrate_index == 15 || rate_index == 3 {
        return None;
    }

    let bitrate_row = match (version, layer) {
        (3, 3) => 0,
        (3, 2) => 1,
        (3, 1) => 2,
        (_, 3) => 3,
        (_, _) => 4,
    };
    let bitrate = BITRATES[bitrate_row][bitrate_index] as usize * 1000;
    let rate_row = match version {
        3 => 0,
        2 => 1,
        _ => 2,
    };
    let sample_rate = SAMPLE_RATES[rate_row][rate_index];

    let samples = match layer {
        3 => 384,
        2 => 1152,
        _ => {
            if version == 3 {
                1152
            } else {
                576
            }
        }
    };
    // Layer I 按 4 字节槽对齐，另外两种是 144/72 系数。
    let frame_size = if layer == 3 {
        (12 * bitrate / sample_rate as usize + padding) * 4
    } else if version == 3 {
        144 * bitrate / sample_rate as usize + padding
    } else {
        72 * bitrate / sample_rate as usize + padding
    };
    if frame_size <= 4 {
        return None;
    }
    let channels = if (bytes[3] >> 6) == 3 { 1 } else { 2 };

    Some(FrameHeader {
        frame_size,
        samples,
        sample_rate,
        channels,
    })
}

/// ID3v2 头的总长度（含头与可选 footer）。不是 ID3v2 返回 `None`。
///
/// 长度是 syncsafe 的：4 个字节各只用低 7 位。`size` 不含 10 字节头，
/// 也不含 footer —— 有 footer 时（flag bit 4）总长再加 10。
fn id3v2_length(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return None;
    }
    let size = ((bytes[6] as usize & 0x7F) << 21)
        | ((bytes[7] as usize & 0x7F) << 14)
        | ((bytes[8] as usize & 0x7F) << 7)
        | (bytes[9] as usize & 0x7F);
    let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + size + footer)
}

/// 切帧结果：完整帧的字节区间，以及「可以安全丢掉的字节数」。
struct Split<'a> {
    frames: Vec<&'a [u8]>,
    consumed: usize,
}

/// 从 `data` 里切出所有完整帧。
///
/// - 首帧必须「下一帧也解析得出来且采样率相同」才认，避免把帧体里的伪同步当帧头；
///   一旦同步上，后面就按帧长顺序推进（与 JS 侧解码器的容错度接近）。
/// - 尾部不完整的帧不进 `frames`，也不算进 `consumed` —— 等下一块数据补齐。
fn split_frames(data: &[u8], trust_first: bool) -> Split<'_> {
    let mut frames = Vec::new();
    let mut pos = 0usize;
    // 跨块复用一个解码器时，第一帧不需要再校验 —— 上次已经同步过了。否则一块数据
    // 末尾正好停在「完整帧 + 半帧」上会永远校验不过，pending 就再也前进不了。
    let mut synced = trust_first;
    while pos + 4 <= data.len() {
        let Some(header) = parse_frame_header(&data[pos..]) else {
            pos += 1;
            continue;
        };
        if pos + header.frame_size > data.len() {
            break;
        }
        if !synced {
            let next = pos + header.frame_size;
            if next + 4 > data.len() {
                // 首帧本身完整，但还不够校验下一帧 —— 先等数据，别急着认。
                break;
            }
            match parse_frame_header(&data[next..]) {
                Some(following) if following.sample_rate == header.sample_rate => {}
                _ => {
                    pos += 1;
                    continue;
                }
            }
            synced = true;
        }
        frames.push(&data[pos..pos + header.frame_size]);
        pos += header.frame_size;
    }
    Split {
        frames,
        consumed: pos,
    }
}

/// 流式 MP3 解码器。`decode` 的语义与 JS 的 `MPEGDecoder.decode(chunk)` 一致：
/// 喂一块字节，吐这一块里能解出来的所有 PCM。
pub struct MpaStreamDecoder {
    decoder: Box<dyn Decoder>,
    /// 还没消费的尾巴：可能是 ID3 头、半帧、或者正在等待同步的垃圾。
    pending: Vec<u8>,
    /// 帧时间戳的累计值（`Packet` 要求带上，计算能量时用不到）。
    timestamp: u64,
    /// 已经成功同步过至少一帧。为真时后续块不再做「首帧要校验下一帧」。
    synced: bool,
}

impl MpaStreamDecoder {
    pub fn new() -> Self {
        let mut params = symphonia::core::codecs::CodecParameters::new();
        params.codec = CODEC_TYPE_MP3;
        // `make` 只会构造解码器，不会因为缺 sampling rate 之类失败（MPA 全从码流里读）。
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .expect("symphonia 的 MPA 解码器恒可用（feature = \"mp3\"）");
        Self {
            decoder,
            pending: Vec::new(),
            timestamp: 0,
            synced: false,
        }
    }

    /// 把 `pending` 里能解的都解掉。`None` = 这一块还没凑出完整帧。
    fn pump(&mut self) -> Option<DecodedAudio> {
        // ID3v2：标签不完整就等下一块；完整就整个跳过。
        if !self.pending.is_empty() {
            if let Some(total) = id3v2_length(&self.pending) {
                if self.pending.len() < total {
                    return None;
                }
                self.pending.drain(..total);
            } else if self.pending.len() < 3 && b"ID3".starts_with(&self.pending) {
                // 开头像 ID3 但头还没收全 —— 等。
                return None;
            }
        }

        let split = split_frames(&self.pending, self.synced);
        let consumed = split.consumed;
        if !split.frames.is_empty() {
            self.synced = true;
        }

        let mut left: Vec<f64> = Vec::new();
        let mut right: Vec<f64> = Vec::new();
        let mut sample_rate = 0.0f64;
        let mut samples = 0usize;
        let mut stereo = false;

        for frame in &split.frames {
            let packet = Packet::new_from_boxed_slice(
                0,
                self.timestamp,
                1152,
                frame.to_vec().into_boxed_slice(),
            );
            // 坏帧（截断、编码错误）直接跳过：JS 的 mpg123 也是解不出就返回空。
            let Ok(buffer) = self.decoder.decode(&packet) else {
                continue;
            };
            self.timestamp += buffer.frames() as u64;
            sample_rate = buffer.spec().rate as f64;
            let channels = buffer.spec().channels.count();
            stereo = channels >= 2;
            samples += buffer.frames();
            append_channel(&buffer, 0, &mut left);
            if stereo {
                append_channel(&buffer, 1, &mut right);
            }
        }

        // 坏帧也要推进，否则同一段垃圾会被反复解析。
        self.pending.drain(..consumed);

        if samples == 0 {
            // 一直同步不上（比如上游回了一页 HTML）：留住尾巴，别让 buffer 无限涨。
            if consumed == 0 && self.pending.len() > MAX_UNSYNCED_BUFFER {
                let keep = self.pending.split_off(self.pending.len() - 2048);
                self.pending = keep;
            }
            return None;
        }

        Some(DecodedAudio {
            samples_decoded: samples,
            sample_rate,
            left,
            right: if stereo { Some(right) } else { None },
        })
    }
}

impl Default for MpaStreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl MpegDecoder for MpaStreamDecoder {
    fn decode(&mut self, chunk: &[u8]) -> Option<DecodedAudio> {
        self.pending.extend_from_slice(chunk);
        self.pump()
    }
}

/// 把一个声道摊成 `f64`。symphonia 的 `AudioBufferRef` 是 planar，
/// `chan(i)` 拿到的是第 i 声道的整段。
fn append_channel(buffer: &AudioBufferRef, channel: usize, out: &mut Vec<f64>) {
    match buffer {
        AudioBufferRef::F32(buf) => out.extend(buf.chan(channel).iter().map(|v| *v as f64)),
        AudioBufferRef::F64(buf) => out.extend_from_slice(buf.chan(channel)),
        AudioBufferRef::S16(buf) => {
            out.extend(buf.chan(channel).iter().map(|v| *v as f64 / 32768.0))
        }
        AudioBufferRef::S24(buf) => out.extend(
            buf.chan(channel)
                .iter()
                .map(|v| v.inner() as f64 / 8_388_608.0),
        ),
        AudioBufferRef::S32(buf) => out.extend(
            buf.chan(channel)
                .iter()
                .map(|v| *v as f64 / 2_147_483_648.0),
        ),
        AudioBufferRef::U8(buf) => out.extend(
            buf.chan(channel)
                .iter()
                .map(|v| (*v as f64 - 128.0) / 128.0),
        ),
        // MPA 解码器只会吐 F32；其余分支是 `AudioBufferRef` 的完整匹配要求。
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MPEG1 Layer III / 128 kbps / 44.1 kHz / stereo 的静音帧：
    /// body 全 0 意味着 `part2_3_length = 0`，每个 granule 没有主数据。
    fn silence_frame(channels_byte: u8) -> Vec<u8> {
        let mut frame = vec![0xFF, 0xFB, 0x90, channels_byte];
        frame.extend(std::iter::repeat_n(0u8, 413));
        frame
    }

    fn silence_mp3(frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..frames {
            out.extend_from_slice(&silence_frame(0x00));
        }
        out
    }

    #[test]
    fn frame_header_math_matches_the_standard_tables() {
        let header = parse_frame_header(&[0xFF, 0xFB, 0x90, 0x00]).expect("合法帧头");
        assert_eq!(header.sample_rate, 44_100);
        assert_eq!(header.samples, 1152);
        assert_eq!(header.channels, 2);
        // 144 * 128000 / 44100 = 417.9…，padding = 0 → 417
        assert_eq!(header.frame_size, 417);

        // padding 位（bit 1）加一：418
        let padded = parse_frame_header(&[0xFF, 0xFB, 0x92, 0x00]).expect("合法帧头");
        assert_eq!(padded.frame_size, 418);

        // 单声道（channel_mode = 11）
        let mono = parse_frame_header(&[0xFF, 0xFB, 0x90, 0xC0]).expect("合法帧头");
        assert_eq!(mono.channels, 1);

        // MPEG2 Layer III 22050 Hz：帧长走 72 系数，每帧 576 样本。
        // 0xF3 = sync + MPEG2 + Layer III + 无 CRC；0x30 = bitrate index 3
        // （MPEG2 的表里是 24 kbps）+ 22050 + 无 padding
        let mpeg2 = parse_frame_header(&[0xFF, 0xF3, 0x30, 0x00]).expect("合法帧头");
        assert_eq!(mpeg2.sample_rate, 22_050);
        assert_eq!(mpeg2.samples, 576);
        assert_eq!(mpeg2.frame_size, 72 * 24_000 / 22_050);
    }

    #[test]
    fn illegal_headers_are_rejected() {
        // 没有同步
        assert!(parse_frame_header(&[0x00, 0xFB, 0x90, 0x00]).is_none());
        // layer = 00（保留）
        assert!(parse_frame_header(&[0xFF, 0xF9, 0x90, 0x00]).is_none());
        // version = 01（保留）
        assert!(parse_frame_header(&[0xFF, 0xEB, 0x90, 0x00]).is_none());
        // bitrate index 15（非法）
        assert!(parse_frame_header(&[0xFF, 0xFB, 0xF0, 0x00]).is_none());
        // bitrate index 0（free bitrate，帧长不可推算）
        assert!(parse_frame_header(&[0xFF, 0xFB, 0x00, 0x00]).is_none());
        // 采样率索引 3（保留）
        assert!(parse_frame_header(&[0xFF, 0xFB, 0x9C, 0x00]).is_none());
        // 不足 4 字节
        assert!(parse_frame_header(&[0xFF, 0xFB]).is_none());
    }

    #[test]
    fn id3v2_length_is_syncsafe_and_counts_the_footer() {
        // 10 字节头 + 0 字节标签
        let mut head = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        assert_eq!(id3v2_length(&head), Some(10));
        // size = 0x00_00_02_01 → 257，syncsafe 编码后是 0x00 0x00 0x02 0x01
        head[6..10].copy_from_slice(&[0x00, 0x00, 0x02, 0x01]);
        assert_eq!(id3v2_length(&head), Some(10 + 257));
        // footer 标志（bit 4）再加 10
        head[5] = 0x10;
        assert_eq!(id3v2_length(&head), Some(10 + 257 + 10));
        // 不是 ID3
        assert_eq!(id3v2_length(b"ID4\x04\x00\x00\x00\x00\x00\x00"), None);
        assert_eq!(id3v2_length(&head[..5]), None);
    }

    #[test]
    fn split_skips_junk_before_the_first_frame() {
        let mut data = b"\x00\x01junk".to_vec();
        for _ in 0..3 {
            data.extend_from_slice(&silence_frame(0x00));
        }
        let split = split_frames(&data, false);
        assert_eq!(split.frames.len(), 3);
        assert_eq!(split.consumed, data.len());
    }

    #[test]
    fn split_holds_back_a_partial_tail() {
        let mut data = Vec::new();
        for _ in 0..2 {
            data.extend_from_slice(&silence_frame(0x00));
        }
        // 第三帧只给了半个 body
        let third = silence_frame(0x00);
        data.extend_from_slice(&third[..200]);

        let split = split_frames(&data, false);
        assert_eq!(split.frames.len(), 2);
        assert_eq!(split.consumed, 417 * 2);
    }

    #[test]
    fn split_waits_for_the_second_header_before_trusting_the_first() {
        // 只有一帧的数据不足以校验下一帧头 —— 不认。
        let data = silence_frame(0x00);
        let split = split_frames(&data, false);
        assert!(split.frames.is_empty());
        assert_eq!(split.consumed, 0);
    }

    #[test]
    fn whole_stream_decodes_every_frame() {
        let bytes = silence_mp3(10);
        let mut decoder = MpaStreamDecoder::new();
        let decoded = decoder.decode(&bytes).expect("应当解出样本");
        assert_eq!(decoded.samples_decoded, 10 * 1152);
        assert_eq!(decoded.sample_rate, 44_100.0);
        assert_eq!(decoded.left.len(), 10 * 1152);
        assert_eq!(
            decoded.right.as_ref().map(Vec::len),
            Some(10 * 1152),
            "stereo 流要吐右声道"
        );
    }

    /// 分块喂与一次性喂必须得到同样的样本总数 —— 这条是「半帧不吞」的核心证据。
    #[test]
    fn chunked_decoding_matches_single_shot() {
        let bytes = silence_mp3(40);

        let mut one = MpaStreamDecoder::new();
        let total_once = one.decode(&bytes).map(|d| d.samples_decoded).unwrap_or(0);

        let mut many = MpaStreamDecoder::new();
        let mut total_chunked = 0;
        for chunk in bytes.chunks(97) {
            if let Some(decoded) = many.decode(chunk) {
                assert_eq!(
                    decoded.left.len(),
                    decoded.samples_decoded,
                    "左右声道长度必须与本批样本数一致"
                );
                total_chunked += decoded.samples_decoded;
            }
        }
        assert_eq!(total_chunked, total_once);
        assert_eq!(total_once, 40 * 1152);
    }

    #[test]
    fn id3v2_tag_is_skipped() {
        let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x0a".to_vec();
        bytes.extend(std::iter::repeat_n(0u8, 10));
        bytes.extend_from_slice(&silence_mp3(5));

        let mut decoder = MpaStreamDecoder::new();
        let decoded = decoder.decode(&bytes).expect("应当解出样本");
        assert_eq!(decoded.samples_decoded, 5 * 1152);
    }

    #[test]
    fn mono_stream_has_no_right_channel() {
        let mut bytes = Vec::new();
        for _ in 0..4 {
            bytes.extend_from_slice(&silence_frame(0xC0));
        }
        let mut decoder = MpaStreamDecoder::new();
        let decoded = decoder.decode(&bytes).expect("应当解出样本");
        assert_eq!(decoded.samples_decoded, 4 * 1152);
        assert!(decoded.right.is_none());
    }

    #[test]
    fn garbage_never_grows_the_buffer_forever() {
        let mut decoder = MpaStreamDecoder::new();
        for _ in 0..40 {
            assert!(decoder.decode(&vec![0x7Au8; 4096]).is_none());
        }
        assert!(
            decoder.pending.len() <= MAX_UNSYNCED_BUFFER,
            "同步不上时 buffer 必须被截断，实际 {}",
            decoder.pending.len()
        );
    }

    #[test]
    fn half_frames_are_released_once_completed() {
        let frame = silence_frame(0x00);
        let mut decoder = MpaStreamDecoder::new();
        // 两帧 + 第三帧的前 100 字节
        let mut first = Vec::new();
        first.extend_from_slice(&frame);
        first.extend_from_slice(&frame);
        first.extend_from_slice(&frame[..100]);
        let a = decoder.decode(&first).expect("前两帧应当解出");
        assert_eq!(a.samples_decoded, 2 * 1152);

        // 补上第三帧剩下的部分
        let b = decoder.decode(&frame[100..]).expect("补齐后应当解出");
        assert_eq!(b.samples_decoded, 1152);
    }
}
