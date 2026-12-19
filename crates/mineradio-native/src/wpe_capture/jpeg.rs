//! JPEG 编码与尺寸解析（纯 Rust `jpeg-encoder`，无系统依赖）。
//!
//! 把抓帧线程得到的 RGB 缓冲压成 JPEG（4:2:0 色度抽样），并提供只读 SOF 尺寸解析用于诊断/单测。

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

/// JPEG quality 默认值（worker 默认 70；40..=95 之外会被夹取）。
pub const DEFAULT_QUALITY: u8 = 70;
/// JPEG quality 下限。
pub const MIN_QUALITY: u8 = 40;
/// JPEG quality 上限。
pub const MAX_QUALITY: u8 = 95;

/// 用纯 Rust `jpeg-encoder` 把 RGB（3 字节/像素）编码成 JPEG。
///
/// - `quality` 为 0 或 >100 时夹到 1..=100（正常入口已夹到 40..=95）；
/// - `width/height` 为 0、超过 `u16` 上限、或 `rgb.len() < width*height*3` 时返回 `Err`（不 panic）；
/// - 编码成功时输出以 SOI `FF D8` 开头、EOI `FF D9` 结尾（单测校验）。
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let w = u16::try_from(width).map_err(|_| format!("JPEG 宽度 {width} 超出 u16 上限"))?;
    let h = u16::try_from(height).map_err(|_| format!("JPEG 高度 {height} 超出 u16 上限"))?;
    if w == 0 || h == 0 {
        return Err(format!("JPEG 尺寸无效：{width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| format!("JPEG 像素数溢出：{width}x{height}"))?;
    if rgb.len() < expected {
        return Err(format!(
            "RGB 数据不足：需要 {expected} 字节（{width}x{height}x3），实际 {} 字节",
            rgb.len()
        ));
    }
    let quality = quality.clamp(1, 100);
    // 预留输出容量，避免编码过程中多次 realloc + memcpy（只影响容量，字节完全不变）。
    // 1280x800 的 q70 4:2:0 输出约 80–100KB；expected/24 ≈ 128KB。上限 4MB 防止超大帧过度预留。
    let reserve = (expected / 24).clamp(4 * 1024, 4 * 1024 * 1024);
    let mut out = Vec::with_capacity(reserve);
    let mut encoder = Encoder::new(&mut out, quality);
    // 4:2:0 色度抽样：抓帧是 1280x800 的实时视频流，4:4:4 的纯 Rust 编码约 65ms/帧，
    // 4:2:0 能砍掉一半以上编码耗时，观感与 Electron worker 的 GDI+ JPEG(q70) 一致。
    encoder.set_sampling_factor(SamplingFactor::R_4_2_0);
    encoder
        .encode(&rgb[..expected], w, h, ColorType::Rgb)
        .map_err(|e| format!("jpeg-encoder 编码失败：{e}"))?;
    Ok(out)
}

/// 从 JPEG 字节里解析 SOF 段的 `(宽, 高)`；不是合法 JPEG 或找不到 SOF 时返回 `None`。
///
/// 只用于诊断/单测（验证编码结果尺寸、真机帧尺寸），不做完整解码。
pub fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < jpeg.len() {
        if jpeg[i] != 0xFF {
            return None;
        }
        let mut marker = jpeg[i + 1];
        i += 2;
        // 跳过 0xFF 填充字节（规范允许标记前有任意个 0xFF）。
        while marker == 0xFF {
            if i >= jpeg.len() {
                return None;
            }
            marker = jpeg[i];
            i += 1;
        }
        match marker {
            // 无长度字段的独立标记：SOI / TEM / RST0..7。
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            // EOI 或 SOS 先到：扫描数据之前没找到 SOF。
            0xD9 | 0xDA => return None,
            _ => {}
        }
        if i + 2 > jpeg.len() {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([jpeg[i], jpeg[i + 1]]));
        if len < 2 || i + len > jpeg.len() {
            return None;
        }
        // SOF0..SOF3 / SOF5..SOF7 / SOF9..SOF11 / SOF13..SOF15（排除 DHT C4、JPG C8、DAC CC）。
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof {
            if len < 7 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([jpeg[i + 3], jpeg[i + 4]]));
            let width = u32::from(u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]));
            return Some((width, height));
        }
        // 其它带长度字段的段：跳过（DQT/DHT/APPn/COM/DRI...）。
        i += len;
    }
    None
}
