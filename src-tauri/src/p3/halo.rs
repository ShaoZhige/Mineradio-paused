//! halo 桥项（P3）：花再 Halo PixelBar 歌词 / 灯光同步。
//!
//! 唯一真相是 Electron 版：
//!
//! - `desktop/main.js:4889-5014`：15 条 `ipcMain.handle` / `ipcMain.on` 通道与
//!   `isTrustedMainWindowIpc` 守卫；
//! - `desktop/halo-lyric-sync.js`：配置、状态机与 HID 协议拼包（全部纯函数）；
//! - `desktop/preload.js:213-229`：`window.desktopWindow.halo` 的 15 个方法。
//!
//! 本模块做三件事：
//!
//! 1. 用 `#[tauri::command]` 复刻 Electron 的 15 条通道（名字全 snake_case，前端补丁在
//!    `src-tauri/src/bridge/commands_p3_halo.js`）；
//! 2. 逐行移植 `HaloSync` 的配置读写、歌词 / 歌曲 / 播放态 / 音量 / 封面色 / 节拍 /
//!    场景 / 频谱 / 时钟样式的门控状态机；
//! 3. 逐字节移植 HID 拼包（v1 文字包、v2 通用帧、场景 / 频谱 / 时钟 / 氛围灯 / 音量 /
//!    屏色 / 对齐 / 动态滚动），`tests/halo-pixelbar-protocol.test.js` 里冻结的字节向量
//!    在单测里逐条锁死。
//!
//! ## 已知差异（HID 设备 I/O 后置到 P4）
//!
//! `docs/REMANING-PLAN.md` §2.3 已把「Halo PixelBar 的 HID 通道」明确排到 P4-2.3
//! （`hidapi` crate + SetupAPI / HID 枚举，本批不改 `Cargo.toml`，也没有 `hidapi` 依赖）。
//! 因此本模块把所有**设备写入**收在一处 seam：
//!
//! - `HaloState::send_raw()`：真实写入入口。P3 阶段没有可用后端，`connected` 永远为
//!   `false`，于是 `connect()` / `listDevices()` 如实降级（与 JS 在「找不到设备」分支
//!   返回的 `false` / `[]` 同形），其余事件命令返回 `{ok:true, delivered:false,
//!   reason:"HID_UNAVAILABLE"}` 这类带原因的降级结构；
//! - 设置 `MINERADIO_HALO_SIMULATE=1`（或进程内把 `simulated` 置真）时进入 JS 的
//!   模拟模式：`connect()` 返回 `true`，所有包只记录在 `packets` 里不落硬件 —— 用来
//!   联调设置面板与事件门控（Electron 的 `_onRemoteLine` / 子进程路径在 Tauri 无 Node
//!   运行时，不做移植）；
//! - P4 接上真实 HID 后只需在 `send_raw()` 里补设备写入 + 把 `list_devices()` 换成
//!   SetupAPI 枚举，门控与拼包逻辑不动。
//!
//! 另外两点与 Electron 的差异都写进响应 JSON，前端可忽略：
//!
//! - **发送类通道有返回值了**：Electron 的 `ipcRenderer.send` 返回 `undefined`，这里返回
//!   `{ok, delivered, reason}` 供调试；前端 `halo-sync-bridge.js` 忽略返回值，行为不变。
//! - **没有启动自动重连**：`restoreHaloSyncOnStartup()` 依赖真实设备，P3 无设备可连；
//!   `lastDeviceSeen` 仍按 JS 语义在 `connect()` 成功后写盘，P4 的启动钩子直接复用。
//!
//! 前端调用方：`public/js/modules/06-lyrics/halo-sync-bridge.js`（由
//! `public/js/index-loader.js:155` 加载）调用除 `setEnabled` 外的 14 条；`setEnabled` 在
//! 前端没有任何调用方（开关走 `setConfig({enabled})`），但仍按 JS 契约实现。

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use mineradio_native::hid::{self as native_hid, HidDevice};

/// `desktop/main.js:4894` 的 `HALO_CONFIG_FILE`，落在 `<userData>/halo-sync.json`。
const CONFIG_FILE: &str = "halo-sync.json";
/// 设备包长固定 64 字节（`desktop/halo-lyric-sync.js` 的 `PACKET_LENGTH`）。
const PACKET_LENGTH: usize = 64;
/// 文字包最多能塞的 UTF-8 字节（`buildTextPacket` 的 54 字节上限）。
const TEXT_BYTE_CAPACITY: usize = 54;
/// 没有 HID 后端时统一使用的降级原因。
const HID_UNAVAILABLE: &str = "HID_UNAVAILABLE";
/// 模拟模式开关：设了就按 Electron 的「无 HID 设备」分支走（面板联调用）。
const SIMULATE_ENV: &str = "MINERADIO_HALO_SIMULATE";

/// `DEFAULT_CONFIG.defaultColor`，也是屏色包的默认基色 #66AFFF。
const DEFAULT_BASE_COLOR: Rgb = Rgb {
    r: 102,
    g: 175,
    b: 255,
};

/// `SCENE_CATEGORY`：UI 模式 0xEF 02 包的内置场景分类。
fn scene_category(name: &str) -> Option<u8> {
    Some(match name {
        "clock" => 0,
        "game" => 1,
        "work" => 2,
        "reading" => 3,
        "cats" => 4,
        "dogs" => 5,
        "memes" => 6,
        "cyber" => 7,
        "waves" => 8,
        _ => return None,
    })
}

/// `ALIGN`：v2 0xEF 01 包末字节。
fn align_byte(name: &str) -> u8 {
    match name {
        "left" => 0,
        "center" => 1,
        "right" => 2,
        "justify" => 3,
        // `ALIGN[...] != null ? ... : 1`，未知值一律居中。
        _ => 1,
    }
}

/// `AMBIENT_EFFECT`。
const AMBIENT_STATIC: u8 = 3;
const AMBIENT_BREATHING: u8 = 1;
const AMBIENT_TIDE: u8 = 2;
const AMBIENT_FLOW: u8 = 5;

/// `ambientBrightness` -> 亮度字节（`brightMap`，未知值回落 60）。
fn ambient_brightness(name: &str) -> u8 {
    match name {
        "low" => 20,
        "medium" => 40,
        "high" => 60,
        _ => 60,
    }
}

// ===========================================================================
// JS 语义小工具（`||` / `Number()` / `Math.round` / `String.prototype.trim`）
// ===========================================================================

/// JS truthiness：`null` / `false` / `0` / `NaN` / `""` / `undefined` 为假，其余为真。
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map_or(false, |x| x != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `Number(x) || 0`：非数字、`null`、`NaN` 都折成 0。
fn js_number_or_zero(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0),
        Some(Value::Bool(flag)) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `Math.round(x)`（对负数也与 JS 的「向 +∞ 取整」一致）。
fn js_round(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value + 0.5).floor()
}

/// `Number(style) | 0`：先按 JS 的 ToInt32 截断，再保留低 32 位。
fn js_to_int32(value: Option<&Value>) -> i64 {
    let raw = js_number_or_zero(value);
    if !raw.is_finite() {
        return 0;
    }
    let truncated = raw.trunc();
    let modulo = truncated.rem_euclid(4_294_967_296.0);
    let unsigned = modulo as u64;
    let signed = if unsigned >= 2_147_483_648 {
        unsigned as i64 - 4_294_967_296
    } else {
        unsigned as i64
    };
    signed
}

/// JS `String.prototype.trim` 的字符集 = Unicode White_Space + `\uFEFF`。
fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(is_js_whitespace)
}

/// 把 JSON 数字折成 0..=255 的颜色通道（JS `x & 0xFF` 对整数是取模 256）。
fn byte_of(value: Option<&Value>) -> u8 {
    match value {
        Some(Value::Number(number)) => {
            let raw = number.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0);
            (raw.trunc() as i64).rem_euclid(256) as u8
        }
        // `undefined & 0xFF` 在 JS 里是 0。
        _ => 0,
    }
}

// ===========================================================================
// 协议拼包（纯函数，逐字节照抄 desktop/halo-lyric-sync.js）
// ===========================================================================

/// 单通道颜色。`Rgb` 与 JS 的 `{r,g,b}` 同形，但通道按 `& 0xFF` 折过。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    /// `{r,g,b}` 对象 → `Rgb`；非对象返回 `None`（JS 的 `if (!rgb) return`）。
    fn from_value(value: Option<&Value>) -> Option<Self> {
        let object = value?.as_object()?;
        Some(Self {
            r: byte_of(object.get("r")),
            g: byte_of(object.get("g")),
            b: byte_of(object.get("b")),
        })
    }
}

/// v1 文字包校验和：`acc=128; for b: acc += b+2; acc % 256`（只算文本字节）。
fn checksum_v1(text_bytes: &[u8]) -> u8 {
    let mut acc: u32 = 128;
    for byte in text_bytes {
        acc += u32::from(*byte) + 2;
    }
    (acc % 256) as u8
}

/// v2 通用帧校验和：从 `AA` 字节（索引 1）起求和 mod 256。
fn checksum_v2(packet_before_checksum: &[u8]) -> u8 {
    let mut sum: u32 = 0;
    for byte in packet_before_checksum.iter().skip(1) {
        sum += u32::from(*byte);
    }
    (sum % 256) as u8
}

/// 补齐 / 截断到 64 字节（`pad64`）。
fn pad64(buffer: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; PACKET_LENGTH];
    let take = buffer.len().min(PACKET_LENGTH);
    out[..take].copy_from_slice(&buffer[..take]);
    out
}

/// CJK 近似宽度：`code > 0x2E80 && code < 0xFFA0` 记 2，其余记 1。
fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            let code = u32::from(ch);
            if code > 0x2E80 && code < 0xFFA0 {
                2
            } else {
                1
            }
        })
        .sum()
}

/// `buildTextPacket` 的截断：显示宽度超过 `max_chars` 或字节数超过 54 时从尾部删。
fn truncate_text(text: &str, max_chars: f64) -> String {
    let mut out = text.to_string();
    while !out.is_empty()
        && (display_width(&out) as f64 > max_chars || out.len() > TEXT_BYTE_CAPACITY)
    {
        out.pop();
    }
    out
}

/// v1 文字包：`2E AA EC E8 颜色 长度LE 文本长度 UTF-8 校验和`。
fn build_text_packet(text: &str, color: u8, max_chars: f64) -> Vec<u8> {
    // JS 是 `Number(maxChars) || 32`：0 / NaN 都折回 32。
    let max_chars = if max_chars.is_nan() || max_chars == 0.0 {
        32.0
    } else {
        max_chars
    };
    let trimmed = truncate_text(text, max_chars);
    let text_bytes = trimmed.as_bytes();
    // 文本长度(1) + 文本(N) + 校验和(1)
    let total_len = 1 + text_bytes.len() + 1;
    let mut packet = Vec::with_capacity(8 + text_bytes.len() + 1);
    packet.extend_from_slice(&[0x2E, 0xAA, 0xEC, 0xE8, color]);
    packet.push((total_len & 0xFF) as u8);
    packet.push(((total_len >> 8) & 0xFF) as u8);
    packet.push((text_bytes.len() & 0xFF) as u8);
    packet.extend_from_slice(text_bytes);
    packet.push(checksum_v1(text_bytes));
    pad64(&packet)
}

/// v2 通用帧：`2E AA ED cmd len-hi len-lo payload 校验和`。
fn build_frame_v2(cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![
        0x2E,
        0xAA,
        0xED,
        cmd,
        ((payload.len() >> 8) & 0xFF) as u8,
        (payload.len() & 0xFF) as u8,
    ];
    packet.extend_from_slice(payload);
    let checksum = checksum_v2(&packet);
    packet.push(checksum);
    pad64(&packet)
}

/// 氛围灯包：cmd 0x6B，payload `13 effect R G B brightness speed`。
fn build_ambient_packet(effect: u8, rgb: Rgb, brightness: u8, speed: u8) -> Vec<u8> {
    build_frame_v2(
        0x6B,
        &[0x13, effect, rgb.r, rgb.g, rgb.b, brightness, speed],
    )
}

/// 音量包：cmd 0x67，payload `target`（0-16）。
fn build_volume_packet(level: u8) -> Vec<u8> {
    build_frame_v2(0x67, &[level])
}

/// 屏色包：cmd 0xEF，payload `03 R G B 00 00 FF FF FF`。
fn build_screen_color_packet(rgb: Rgb) -> Vec<u8> {
    build_frame_v2(
        0xEF,
        &[0x03, rgb.r, rgb.g, rgb.b, 0x00, 0x00, 0xFF, 0xFF, 0xFF],
    )
}

/// 对齐包：cmd 0xEF，payload `01 R G B 00 02 00 align FF`。
fn build_align_packet(align: u8, rgb: Rgb) -> Vec<u8> {
    build_frame_v2(
        0xEF,
        &[0x01, rgb.r, rgb.g, rgb.b, 0x00, 0x02, 0x00, align, 0xFF],
    )
}

/// 动态滚动包：cmd 0xEF，payload `01 R G B 00 02 01 01 FF`（右到左滚动）。
fn build_dynamic_text_packet(rgb: Rgb) -> Vec<u8> {
    build_frame_v2(
        0xEF,
        &[0x01, rgb.r, rgb.g, rgb.b, 0x00, 0x02, 0x01, 0x01, 0xFF],
    )
}

/// UI 场景包：`2E AA EC EF 00 09 02 F0 B4 C8 00 01 <category> FF FF <chk> 00`。
///
/// 颜色固定 `F0 B4 C8`（与官方 TempoHub 一致，改色会让设备复位 0x3E5），
/// 校验和是 `checksumV2`，尾随一个 0x00。
fn build_scene_packet(category: u8) -> Vec<u8> {
    let mut packet = vec![
        0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x02, 0xF0, 0xB4, 0xC8, 0x00, 0x01, category, 0xFF,
        0xFF,
    ];
    let checksum = checksum_v2(&packet);
    packet.push(checksum);
    packet.push(0x00);
    pad64(&packet)
}

/// 频谱样式包：17 字节定长，`style 1..4 -> styleIndex 0..3`，
/// 校验和 `(0x0040 + 8 + styleIndex) & 0xFFFF`（小端）。
fn build_spectrum_packet(style: i64) -> Vec<u8> {
    let style_index = ((style as i32) - 1) & 0xFF;
    let mut packet = vec![
        0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x01, 0xC0, 0xFF, 0xF2, 0x00, 0x01, 0x08,
    ];
    packet.push(style_index as u8);
    packet.push(0xFF);
    let checksum = (0x0040 + 8 + style_index) & 0xFFFF;
    packet.push((checksum & 0xFF) as u8);
    packet.push(((checksum >> 8) & 0xFF) as u8);
    pad64(&packet)
}

/// 时钟 / 图案包：`style 1..11 -> index = style-1`，
/// 校验和 `(0xFFFB + index) & 0xFFFF`（小端），颜色固定 `F0 B4 C8`。
fn build_clock_packet(style: i64) -> Vec<u8> {
    // JS 是 `(Number(style) || 1) - 1`：0 会被 `||` 折成 1。
    let style = if style == 0 { 1 } else { style };
    let index = ((style - 1) & 0xFF) as u8;
    let mut packet = vec![
        0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x01, 0xF0, 0xB4, 0xC8, 0x00, 0x01,
    ];
    packet.push(0x00); // idx_hi：index 只有 8 位，恒 0
    packet.push(index); // idx_lo
    packet.push(0xFF);
    let checksum = (0xFFFB + i32::from(index)) & 0xFFFF;
    packet.push((checksum & 0xFF) as u8);
    packet.push(((checksum >> 8) & 0xFF) as u8);
    pad64(&packet)
}

// ===========================================================================
// 配置（`DEFAULT_CONFIG` / `loadConfig` / `saveConfig`）
// ===========================================================================

/// `DEFAULT_CONFIG`。键顺序与 JS 字面量一致（serde_json 开了 preserve_order，
/// 前端拿到的 `getConfig()` 对象顺序因此与 Electron 版相同）。
fn default_config() -> Map<String, Value> {
    let mut config = Map::new();
    config.insert("enabled".into(), Value::Bool(true));
    config.insert("textColor".into(), json!("white"));
    config.insert("align".into(), json!("center"));
    config.insert("dynamicScroll".into(), Value::Bool(false));
    config.insert("ambientEnabled".into(), Value::Bool(false));
    config.insert("beatReactive".into(), Value::Bool(false));
    config.insert("followCover".into(), Value::Bool(false));
    config.insert("ambientBrightness".into(), json!("high"));
    config.insert("idleScene".into(), json!("none"));
    config.insert("volumeSync".into(), Value::Bool(false));
    config.insert("maxCharsPerLine".into(), json!(32));
    config.insert(
        "defaultColor".into(),
        json!({ "r": DEFAULT_BASE_COLOR.r, "g": DEFAULT_BASE_COLOR.g, "b": DEFAULT_BASE_COLOR.b }),
    );
    config.insert("lastDeviceSeen".into(), Value::Bool(false));
    config
}

/// `loadConfig(configPath)`：文件不存在 / JSON 坏了都回落默认（与 JS 一致），
/// 读到的对象用 `Object.assign({}, DEFAULT_CONFIG, raw)` 覆盖。
fn load_config_file(path: &Path) -> Map<String, Value> {
    let mut config = default_config();
    let Ok(text) = fs::read_to_string(path) else {
        return config;
    };
    let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&text) else {
        return config;
    };
    for (key, value) in saved {
        config.insert(key, value);
    }
    config
}

/// `saveConfig`：`mkdir -p` + `JSON.stringify(cfg, null, 2)`；失败只告警不抛。
fn save_config_file(path: &Path, config: &Map<String, Value>) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(body) = serde_json::to_string_pretty(&Value::Object(config.clone())) {
        let _ = fs::write(path, body);
    }
}

/// `FEATURE_OF`：重新打开某个配置项时清掉对应的「连续失败临时禁用」标记。
fn feature_of(config_key: &str) -> Option<&'static str> {
    Some(match config_key {
        "ambientEnabled" => "ambient",
        "beatReactive" => "ambient",
        "followCover" => "screen",
        "volumeSync" => "volume",
        "idleScene" => "clock",
        _ => return None,
    })
}

/// 毫秒时间戳，与 JS 的 `Date.now()` 同一个基准。
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis() as i64)
        .unwrap_or(0)
}

// ===========================================================================
// 事件结果（发送类通道的调试返回；Electron 侧是 `undefined`）
// ===========================================================================

/// 一条语义事件的处置结果：是否真的写进设备 + 为什么（门控原因）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Outcome {
    delivered: bool,
    reason: &'static str,
}

impl Outcome {
    fn gate(reason: &'static str) -> Self {
        Self {
            delivered: false,
            reason,
        }
    }

    fn delivered(reason: &'static str) -> Self {
        Self {
            delivered: true,
            reason,
        }
    }

    fn from_write(ok: bool, success: &'static str, failure: &'static str) -> Self {
        if ok {
            Self::delivered(success)
        } else {
            Self::gate(failure)
        }
    }

    fn to_value(self) -> Value {
        json!({
            "ok": true,
            "delivered": self.delivered,
            "reason": self.reason,
        })
    }
}

// ===========================================================================
// 状态机（对照 `desktop/halo-lyric-sync.js` 的 class HaloSync）
// ===========================================================================

/// Halo 同步状态。Tauri 没有常驻主进程，用一张全局 `Mutex` 顶替
/// Electron 的 `haloSyncInstance` 单例。
struct HaloState {
    /// `<userData>/halo-sync.json`；`None` 表示不可写（测试 / 没有 APPDATA）。
    config_path: Option<PathBuf>,
    config: Map<String, Value>,
    connected: bool,
    /// 真实打开的 HID 设备（P4）：没有设备时 `None`，模拟模式也不建。
    device: Option<HidDevice>,
    /// 设备路径：写失败时按 JS 的语义重开一次。
    device_path: Option<String>,
    /// 模拟模式：没有 HID 后端时让门控可联调（见模块文档）。
    simulated: bool,
    playing: bool,
    last_line: Option<String>,
    song_text_until: i64,
    last_ambient_at: i64,
    feature_fails: HashMap<&'static str, u32>,
    feature_disabled: HashMap<&'static str, bool>,
    base_color: Rgb,
    manual_hold: bool,
    last_screen: Option<Rgb>,
    /// 模拟模式下的发包记录（P3 单测 / 面板联调都靠它验证「该发什么包」）。
    packets: Vec<Vec<u8>>,
}

impl HaloState {
    fn new(config_path: Option<PathBuf>) -> Self {
        let config = match config_path.as_deref() {
            Some(path) => load_config_file(path),
            None => default_config(),
        };
        let base_color = Rgb::from_value(config.get("defaultColor")).unwrap_or(DEFAULT_BASE_COLOR);
        Self {
            config_path,
            config,
            connected: false,
            device: None,
            device_path: None,
            simulated: std::env::var_os(SIMULATE_ENV).is_some(),
            playing: false,
            last_line: None,
            song_text_until: 0,
            last_ambient_at: 0,
            feature_fails: HashMap::new(),
            feature_disabled: HashMap::new(),
            base_color,
            manual_hold: false,
            last_screen: None,
            packets: Vec::new(),
        }
    }

    fn config_bool(&self, key: &str) -> bool {
        self.config.get(key).map_or(false, js_truthy)
    }

    fn config_str(&self, key: &str) -> &str {
        match self.config.get(key) {
            Some(Value::String(text)) => text,
            _ => "",
        }
    }

    /// `this.config.maxCharsPerLine || 32`。
    fn max_chars_per_line(&self) -> f64 {
        let raw = match self.config.get("maxCharsPerLine") {
            Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
            _ => 0.0,
        };
        if !raw.is_finite() || raw == 0.0 {
            32.0
        } else {
            raw
        }
    }

    fn save_config(&self) {
        if let Some(path) = self.config_path.as_deref() {
            save_config_file(path, &self.config);
        }
    }

    /// `getConfig()`：`Object.assign({}, this.config)`。
    fn get_config(&self) -> Value {
        Value::Object(self.config.clone())
    }

    /// `setConfig(patch)`：合并 → 落盘 → 重新打开特性时清安全禁用标记 →
    /// 跟随封面时立刻刷一次屏色 → 返回整份配置。
    fn set_config(&mut self, patch: &Map<String, Value>) -> Value {
        for (key, value) in patch {
            self.config.insert(key.clone(), value.clone());
        }
        self.save_config();
        for (key, value) in patch {
            if let Some(feature) = feature_of(key) {
                if js_truthy(value) {
                    self.feature_disabled.insert(feature, false);
                }
            }
        }
        if self.config_bool("followCover") {
            self.apply_screen_color();
        }
        self.get_config()
    }

    /// `setEnabled(enabled)`：写配置 → 开就 `connect()`，关就 `disconnect()`，
    /// 返回落盘后的 `config.enabled`（JS 返回 `!!enabled`）。
    fn set_enabled(&mut self, enabled: bool) -> bool {
        self.config.insert("enabled".into(), Value::Bool(enabled));
        self.save_config();
        if enabled {
            self.connect();
        } else {
            self.disconnect();
        }
        self.config_bool("enabled")
    }

    /// `listDevices()`：SetupAPI 枚举 HID 接口，只报本音箱（VID 0x2D99 / PID 0xA106）。
    /// 与 JS 一样，枚举不到就返回空表 —— 不伪造设备。
    fn list_devices(&mut self) -> Vec<Value> {
        native_hid::list_devices()
            .into_iter()
            .filter(|device| device.is_halo())
            .map(|device| device.to_json())
            .collect()
    }

    /// `connect()`：模拟模式按 JS 的无设备分支返回 `true` 并记 `lastDeviceSeen`；
    /// 否则用 SetupAPI 找设备、`CreateFileW` 打开，成功后再刷一次屏色。
    fn connect(&mut self) -> bool {
        if !self.config_bool("enabled") {
            return false;
        }
        if self.connected {
            return true;
        }
        if self.simulated {
            self.connected = true;
            self.mark_device_seen();
            return true;
        }
        let info = match native_hid::find_halo_device() {
            Some(info) => info,
            None => return false,
        };
        match HidDevice::open(&info.path) {
            Ok(device) => {
                self.device = Some(device);
                self.device_path = Some(info.path);
                self.connected = true;
                self.mark_device_seen();
                self.apply_screen_color();
                true
            }
            Err(_) => false,
        }
    }

    /// `_markDeviceSeen()`：只有真的连上过设备才在下次启动自动连（P4 启动钩子用）。
    fn mark_device_seen(&mut self) {
        if self.config_bool("lastDeviceSeen") {
            return;
        }
        self.config
            .insert("lastDeviceSeen".into(), Value::Bool(true));
        self.save_config();
    }

    /// `disconnect()`：关掉真实设备并清连接态（`HidDevice` 的 Drop 会 CloseHandle）。
    fn disconnect(&mut self) {
        self.device = None;
        self.device_path = None;
        self.connected = false;
    }

    /// 设备写入 seam。P3 阶段没有 HID 后端：
    ///
    /// - 未连接：`false`（与 JS `if (!this.connected) return false` 一致）；
    /// - 模拟模式：只记录进 `packets` 并视为成功（与 JS `if (this.simulated)` 一致）；
    /// - 其余情况：`false`，等 P4 在这里补 `hidapi` 写入。
    fn send_raw(&mut self, packet: &[u8]) -> bool {
        if !self.connected {
            return false;
        }
        if self.simulated {
            self.packets.push(packet.to_vec());
            return true;
        }
        if self.write_device(packet) {
            return true;
        }
        // JS 的 `_send` 在写异常时会重开设备再写一次；成功就保持连接，失败才断开。
        if self.reopen_device() && self.write_device(packet) {
            return true;
        }
        self.connected = false;
        false
    }

    /// 往当前设备写一帧；没有设备时等价于失败。
    fn write_device(&mut self, packet: &[u8]) -> bool {
        match self.device.as_ref() {
            Some(device) => device.write(packet).is_ok(),
            None => false,
        }
    }

    /// 按上次记录的路径重开设备（对应 JS 的 `_reopenLocal()`）。
    fn reopen_device(&mut self) -> bool {
        let path = match self.device_path.clone() {
            Some(path) => path,
            None => return false,
        };
        match HidDevice::open(&path) {
            Ok(device) => {
                self.device = Some(device);
                true
            }
            Err(_) => {
                self.device = None;
                false
            }
        }
    }

    /// `_recordSend(feature, packet)`：非文字特性被临时禁用时直接跳过（也不算失败）。
    fn send_packet(&mut self, feature: &'static str, packet: Vec<u8>) -> bool {
        if feature != "text" && self.feature_disabled.get(feature).copied().unwrap_or(false) {
            return false;
        }
        let ok = self.send_raw(&packet);
        if ok {
            self.feature_ok(feature);
        } else {
            self.feature_fail(feature);
        }
        ok
    }

    /// `_featureFail`：非文字特性连续 3 次写失败就临时禁用（保住文字通道）。
    fn feature_fail(&mut self, feature: &'static str) {
        if feature == "text" {
            return;
        }
        if self.feature_disabled.get(feature).copied().unwrap_or(false) {
            return;
        }
        let fails = self.feature_fails.entry(feature).or_insert(0);
        *fails += 1;
        if *fails >= 3 {
            self.feature_disabled.insert(feature, true);
        }
    }

    /// `_featureOk`：成功一次就把失败计数减 1（不会减到负）。
    fn feature_ok(&mut self, feature: &'static str) {
        if let Some(fails) = self.feature_fails.get_mut(feature) {
            if *fails > 0 {
                *fails -= 1;
            }
        }
    }

    fn send_text(&mut self, text: &str) -> bool {
        // 该设备文字只接受白色字节(0)；非零颜色会触发固件复位 0x3E5。
        let packet = build_text_packet(text, 0, self.max_chars_per_line());
        self.send_packet("text", packet)
    }

    /// `sendAmbient`：氛围灯连发 3 次（真实设备间隔 ~30ms；模拟模式不睡）。
    fn send_ambient(&mut self, effect: u8, rgb: Rgb, brightness: u8, speed: u8) -> bool {
        if !self.config_bool("ambientEnabled") {
            return false;
        }
        let speed = speed.clamp(1, 10);
        let packet = build_ambient_packet(effect, rgb, brightness, speed);
        let mut ok = true;
        for index in 0..3 {
            let sent = self.send_packet("ambient", packet.clone());
            ok = sent && ok;
            if index < 2 && !self.simulated {
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
        ok
    }

    /// `sendVolume(level0to16)`。
    fn send_volume(&mut self, level0to16: f64) -> bool {
        if !self.config_bool("volumeSync") {
            return false;
        }
        let level = js_round(level0to16).clamp(0.0, 16.0) as u8;
        self.send_packet("volume", build_volume_packet(level))
    }

    /// `_applyScreenColor`：屏色包 + 对齐包（或动态滚动包）。
    fn apply_screen_color(&mut self) -> bool {
        let rgb = self.base_color;
        let ok = self.send_packet("screen", build_screen_color_packet(rgb));
        let align_packet = if self.config_bool("dynamicScroll") {
            build_dynamic_text_packet(rgb)
        } else {
            build_align_packet(align_byte(self.config_str("align")), rgb)
        };
        // 与 JS 一致：这一包走 `_send`，不参与特性失败计数。
        self.send_raw(&align_packet);
        ok
    }

    fn send_scene(&mut self, category_name: &str) -> bool {
        let category = scene_category(category_name).unwrap_or(0);
        let packet = build_scene_packet(category);
        self.send_packet("scene", packet)
    }

    fn send_clock(&mut self) -> bool {
        let packet = build_clock_packet(1);
        self.send_packet("clock", packet)
    }

    /// `setManualHold(on)`：退出保持且处于暂停时，按配置恢复时钟显示。
    fn set_manual_hold(&mut self, on: bool) {
        self.manual_hold = on;
        if !self.manual_hold && !self.playing {
            let idle = self.config_str("idleScene");
            if !idle.is_empty() && idle != "none" {
                self.send_clock();
            }
        }
    }

    /// `sendTheme(name)`：场景是「发一条命令」，会进入手动保持。
    fn send_theme(&mut self, name: &str) -> bool {
        if !self.config_bool("enabled") || !self.connected {
            return false;
        }
        if scene_category(name).is_none() {
            return false;
        }
        self.manual_hold = true;
        self.send_scene(name)
    }

    /// `sendSpectrum(style)`：style 只接受 1..4，会进入手动保持。
    fn send_spectrum(&mut self, style: i64) -> bool {
        if !self.config_bool("enabled") || !self.connected {
            return false;
        }
        if !(1..=4).contains(&style) {
            return false;
        }
        self.manual_hold = true;
        let packet = build_spectrum_packet(style);
        self.send_packet("spectrum", packet)
    }

    /// `sendClockStyle(style)`：style 只接受 1..11，会进入手动保持。
    fn send_clock_style(&mut self, style: i64) -> bool {
        if !self.config_bool("enabled") || !self.connected {
            return false;
        }
        if !(1..=11).contains(&style) {
            return false;
        }
        self.manual_hold = true;
        let packet = build_clock_packet(style);
        self.send_packet("clock", packet)
    }

    // ---- 事件入口（desktop/main.js 的 ipcMain.on 直接转到这里）----

    fn on_lyric(&mut self, text: &str) -> Outcome {
        if self.manual_hold {
            return Outcome::gate("MANUAL_HOLD");
        }
        if !self.config_bool("enabled") {
            return Outcome::gate("DISABLED");
        }
        if !self.playing {
            return Outcome::gate("NOT_PLAYING");
        }
        if now_ms() < self.song_text_until {
            return Outcome::gate("SONG_BANNER");
        }
        let trimmed = trim_js(text);
        if trimmed.is_empty() {
            return Outcome::gate("EMPTY_LINE");
        }
        if self.last_line.as_deref() == Some(trimmed) {
            return Outcome::gate("DUPLICATE_LINE");
        }
        self.last_line = Some(trimmed.to_string());
        Outcome::from_write(self.send_text(trimmed), "DELIVERED", "WRITE_FAILED")
    }

    fn on_song(&mut self, name: Option<&str>, artist: Option<&str>) -> Outcome {
        if self.manual_hold {
            return Outcome::gate("MANUAL_HOLD");
        }
        if !self.config_bool("enabled") {
            return Outcome::gate("DISABLED");
        }
        let name = name.filter(|text| !text.is_empty()).unwrap_or("未知");
        let artist = artist.unwrap_or("");
        let info = format!("🎵 {name} - {artist}");
        let info = trim_end_js(&info).to_string();
        self.song_text_until = now_ms() + 3000;
        self.last_line = None;
        Outcome::from_write(self.send_text(&info), "DELIVERED", "WRITE_FAILED")
    }

    fn on_play_state(&mut self, playing: bool) -> Outcome {
        if !self.config_bool("enabled") {
            return Outcome::gate("DISABLED");
        }
        self.playing = playing;
        if playing {
            self.last_line = None;
            return Outcome::gate("PLAYING");
        }
        let idle = self.config_str("idleScene");
        if !self.manual_hold && !idle.is_empty() && idle != "none" {
            return Outcome::from_write(self.send_clock(), "DELIVERED", "WRITE_FAILED");
        }
        Outcome::gate("IDLE_KEEP")
    }

    fn on_volume01(&mut self, value: f64) -> Outcome {
        if self.manual_hold {
            return Outcome::gate("MANUAL_HOLD");
        }
        if !self.config_bool("enabled") || !self.config_bool("volumeSync") {
            return Outcome::gate("DISABLED");
        }
        let scaled = if value.is_finite() { value } else { 0.0 } * 16.0;
        Outcome::from_write(self.send_volume(scaled), "DELIVERED", "WRITE_FAILED")
    }

    fn on_cover_color(&mut self, rgb: Option<Rgb>) -> Outcome {
        if self.manual_hold {
            return Outcome::gate("MANUAL_HOLD");
        }
        let Some(rgb) = rgb else {
            return Outcome::gate("NO_COLOR");
        };
        // 相近色不去重重发，降低 0xEF 屏色包频率，避免设备被刷爆而复位。
        if let Some(last) = self.last_screen {
            if (i32::from(last.r) - i32::from(rgb.r)).abs() < 6
                && (i32::from(last.g) - i32::from(rgb.g)).abs() < 6
                && (i32::from(last.b) - i32::from(rgb.b)).abs() < 6
            {
                return Outcome::gate("SIMILAR_COLOR");
            }
        }
        self.last_screen = Some(rgb);
        self.base_color = rgb;
        if self.config_bool("followCover") {
            Outcome::from_write(self.apply_screen_color(), "DELIVERED", "WRITE_FAILED")
        } else {
            Outcome::gate("FOLLOW_COVER_OFF")
        }
    }

    fn on_audio_frame(&mut self, energy: f64, beat: f64, _brightness: f64) -> Outcome {
        if self.manual_hold {
            return Outcome::gate("MANUAL_HOLD");
        }
        if !self.config_bool("enabled")
            || !self.config_bool("beatReactive")
            || !self.config_bool("ambientEnabled")
        {
            return Outcome::gate("DISABLED");
        }
        if !self.playing {
            return Outcome::gate("NOT_PLAYING");
        }
        let now = now_ms();
        if now - self.last_ambient_at < 120 {
            return Outcome::gate("THROTTLED");
        }
        self.last_ambient_at = now;
        let energy = clamp01(energy);
        let beat = clamp01(beat);
        // 能量 -> 亮度/速度；强拍 -> 切换更明显的特效。
        let brightness = ambient_brightness(self.config_str("ambientBrightness"));
        let speed = js_round(2.0 + energy * 6.0 + beat * 2.0).clamp(1.0, 10.0) as u8;
        let effect = if beat > 0.6 {
            AMBIENT_FLOW
        } else if energy > 0.5 {
            AMBIENT_BREATHING
        } else {
            AMBIENT_TIDE
        };
        let rgb = self.energy_color(energy, beat);
        Outcome::from_write(
            self.send_ambient(effect, rgb, brightness, speed),
            "DELIVERED",
            "WRITE_FAILED",
        )
    }

    /// 用能量/亮度把封面色往冷暖偏移，制造律动。
    fn energy_color(&self, energy: f64, beat: f64) -> Rgb {
        let lift = js_round(energy * 60.0);
        let base = self.base_color;
        Rgb {
            r: (f64::from(base.r) + lift).min(255.0) as u8,
            g: (f64::from(base.g) + js_round(lift * 0.5)).min(255.0) as u8,
            b: (f64::from(base.b) + js_round(beat * 40.0)).min(255.0) as u8,
        }
    }
}

fn clamp01(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

// ===========================================================================
// 全局单例（对应 Electron 主进程的 haloSyncInstance）
// ===========================================================================

static HALO_STATE: OnceLock<Mutex<HaloState>> = OnceLock::new();

/// `<userData>/halo-sync.json`，与 Electron 的 `haloConfigPath()` 同一个文件。
fn halo_config_path() -> Option<PathBuf> {
    crate::locate_user_data_dir().map(|dir| dir.join(CONFIG_FILE))
}

fn halo_state() -> &'static Mutex<HaloState> {
    HALO_STATE.get_or_init(|| Mutex::new(HaloState::new(halo_config_path())))
}

/// 取全局状态执行一次操作；锁中毒就沿用内部值（单条命令 panic 不该让整条桥永久不可用）。
fn with_state<T>(update: impl FnOnce(&mut HaloState) -> T) -> T {
    let mut guard = match halo_state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    update(&mut guard)
}

// ---- 返回结构（与 Electron 的 `{ok, ...}` 同形）----

fn ok_config(config: Value) -> Value {
    json!({ "ok": true, "config": config })
}

fn ok_enabled(enabled: bool) -> Value {
    json!({ "ok": true, "enabled": enabled })
}

fn ok_connect(connected: bool, reason: &str) -> Value {
    json!({ "ok": true, "connected": connected, "reason": reason })
}

fn ok_devices(devices: Vec<Value>, connected: bool, reason: &str) -> Value {
    json!({ "ok": true, "devices": devices, "connected": connected, "reason": reason })
}

fn connect_reason(state: &HaloState, connected: bool) -> &'static str {
    if connected {
        "CONNECTED"
    } else if !state.config_bool("enabled") {
        "DISABLED"
    } else {
        HID_UNAVAILABLE
    }
}

// ===========================================================================
// #[tauri::command] 入口（15 条，channel 名见每条注释）
// ===========================================================================

/// channel: halo-sync-get-config
#[tauri::command]
pub fn halo_sync_get_config() -> Value {
    ok_config(with_state(|state| state.get_config()))
}

/// channel: halo-sync-set-config（JS `Object.assign({}, config, patch || {})`）
#[tauri::command]
pub fn halo_sync_set_config(patch: Option<Value>) -> Value {
    let patch = match patch {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    ok_config(with_state(|state| state.set_config(&patch)))
}

/// channel: halo-sync-set-enabled
#[tauri::command]
pub fn halo_sync_set_enabled(enabled: bool) -> Value {
    ok_enabled(with_state(|state| state.set_enabled(enabled)))
}

/// channel: halo-sync-list-devices（P3 无 HID 后端，devices 恒空、connected 如实）
#[tauri::command]
pub fn halo_sync_list_devices() -> Value {
    let (devices, connected, reason) = with_state(|state| {
        let devices = state.list_devices();
        let connected = state.connected;
        (devices, connected, connect_reason(state, connected))
    });
    ok_devices(devices, connected, reason)
}

/// channel: halo-sync-connect
#[tauri::command]
pub fn halo_sync_connect() -> Value {
    let (connected, reason) = with_state(|state| {
        let connected = state.connect();
        let reason = connect_reason(state, connected);
        (connected, reason)
    });
    ok_connect(connected, reason)
}

/// channel: halo-sync-lyric（前端 `String(text == null ? '' : text)`）
#[tauri::command]
pub fn halo_sync_lyric(text: Option<String>) -> Value {
    with_state(|state| state.on_lyric(text.as_deref().unwrap_or("")).to_value())
}

/// channel: halo-sync-audio-frame（energy / beat / brightness 原始数字）
#[tauri::command]
pub fn halo_sync_audio_frame(
    energy: Option<Value>,
    beat: Option<Value>,
    brightness: Option<Value>,
) -> Value {
    let energy = js_number_or_zero(energy.as_ref());
    let beat = js_number_or_zero(beat.as_ref());
    let brightness = js_number_or_zero(brightness.as_ref());
    with_state(|state| state.on_audio_frame(energy, beat, brightness).to_value())
}

/// channel: halo-sync-volume（音量 0..1，Rust 侧按 `* 16` 折成设备档位）
#[tauri::command]
pub fn halo_sync_volume(value: Option<Value>) -> Value {
    let value = js_number_or_zero(value.as_ref());
    with_state(|state| state.on_volume01(value).to_value())
}

/// channel: halo-sync-play-state
#[tauri::command]
pub fn halo_sync_play_state(playing: bool) -> Value {
    with_state(|state| state.on_play_state(playing).to_value())
}

/// channel: halo-sync-song（preload 里 name / artist 是原始值，可能缺失）
#[tauri::command]
pub fn halo_sync_song(name: Option<String>, artist: Option<String>) -> Value {
    with_state(|state| state.on_song(name.as_deref(), artist.as_deref()).to_value())
}

/// channel: halo-sync-cover-color（`{r,g,b}`；非对象按 JS 的 `if (!rgb) return`）
#[tauri::command]
pub fn halo_sync_cover_color(rgb: Option<Value>) -> Value {
    let rgb = Rgb::from_value(rgb.as_ref());
    with_state(|state| state.on_cover_color(rgb).to_value())
}

/// channel: halo-sync-scene（场景名，未知场景静默忽略）
#[tauri::command]
pub fn halo_sync_scene(name: Option<String>) -> Value {
    let name = name.unwrap_or_default();
    with_state(|state| {
        Outcome::from_write(state.send_theme(&name), "DELIVERED", "NOT_APPLICABLE").to_value()
    })
}

/// channel: halo-sync-spectrum（样式 1..4，非整数按 JS 的 `Number(style) | 0` 处理）
#[tauri::command]
pub fn halo_sync_spectrum(style: Option<Value>) -> Value {
    let style = js_to_int32(style.as_ref());
    with_state(|state| {
        Outcome::from_write(state.send_spectrum(style), "DELIVERED", "NOT_APPLICABLE").to_value()
    })
}

/// channel: halo-sync-clock-style（样式 1..11，会进入手动保持）
#[tauri::command]
pub fn halo_sync_clock_style(style: Option<Value>) -> Value {
    let style = js_to_int32(style.as_ref());
    with_state(|state| {
        Outcome::from_write(state.send_clock_style(style), "DELIVERED", "NOT_APPLICABLE").to_value()
    })
}

/// channel: halo-sync-manual-hold（`on === true`）
#[tauri::command]
pub fn halo_sync_manual_hold(on: bool) -> Value {
    with_state(|state| {
        state.set_manual_hold(on);
        json!({ "ok": true, "manualHold": state.manual_hold })
    })
}

// ===========================================================================
// 单测
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 模拟模式 + 已连接的状态：单测里替代真实设备。
    fn simulated_state() -> HaloState {
        let mut state = HaloState::new(None);
        state.simulated = true;
        assert!(state.connect(), "模拟模式应能连上");
        state.packets.clear();
        state
    }

    /// 打开某个特性并进入「正在播放」，跳过一串门控。
    fn playing_state() -> HaloState {
        let mut state = simulated_state();
        state.config.insert("enabled".into(), Value::Bool(true));
        state.on_play_state(true);
        state
    }

    fn text_of_packet(packet: &[u8]) -> String {
        let length = packet[7] as usize;
        String::from_utf8(packet[8..8 + length].to_vec()).expect("文本包不是 UTF-8")
    }

    fn checksum_at(packet: &[u8], before_len: usize) -> u8 {
        checksum_v2(&packet[..before_len])
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut dir = std::env::temp_dir();
            dir.push(format!(
                "mineradio-halo-test-{}-{tag}-{}",
                std::process::id(),
                now_ms()
            ));
            fs::create_dir_all(&dir).expect("建临时目录失败");
            Self(dir)
        }

        fn config_file(&self) -> PathBuf {
            self.0.join(CONFIG_FILE)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // ---- 协议拼包 ----

    #[test]
    fn text_packet_matches_electron_recording() {
        let packet = build_text_packet("Hi", 0, 32.0);
        assert_eq!(packet.len(), PACKET_LENGTH);
        assert_eq!(
            &packet[..11],
            &[0x2E, 0xAA, 0xEC, 0xE8, 0x00, 0x04, 0x00, 0x02, 0x48, 0x69, 0x35]
        );
        assert_eq!(text_of_packet(&packet), "Hi");
    }

    #[test]
    fn checksum_v1_known_values() {
        assert_eq!(checksum_v1(b""), 128);
        assert_eq!(checksum_v1(b"Hi"), 0x35);
    }

    #[test]
    fn frame_v2_matches_electron_recording() {
        let packet = build_frame_v2(0x67, &[5]);
        assert_eq!(packet.len(), PACKET_LENGTH);
        assert_eq!(
            &packet[..8],
            &[0x2E, 0xAA, 0xED, 0x67, 0x00, 0x01, 0x05, 0x04]
        );
        assert_eq!(checksum_at(&packet, 7), 0x04);
    }

    #[test]
    fn scene_packet_matches_electron_recording() {
        let packet = build_scene_packet(0);
        assert_eq!(packet.len(), PACKET_LENGTH);
        assert_eq!(
            &packet[..18],
            &[
                0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x02, 0xF0, 0xB4, 0xC8, 0x00, 0x01, 0x00, 0xFF,
                0xFF, 0xFB, 0x00, 0x00
            ]
        );
        assert_eq!(checksum_at(&packet, 15), 0xFB);
        assert_eq!(packet[15], 0xFB);
        assert_eq!(packet[16], 0x00);
    }

    #[test]
    fn spectrum_packet_matches_electron_recording() {
        let packet = build_spectrum_packet(1);
        assert_eq!(packet.len(), PACKET_LENGTH);
        assert_eq!(
            &packet[..17],
            &[
                0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x01, 0xC0, 0xFF, 0xF2, 0x00, 0x01, 0x08, 0x00,
                0xFF, 0x48, 0x00
            ]
        );
        assert_eq!(packet[13], 0); // styleIndex = style - 1
        assert_eq!(packet[14], 0xFF);
    }

    #[test]
    fn clock_packet_matches_electron_recording() {
        let packet = build_clock_packet(1);
        assert_eq!(packet.len(), PACKET_LENGTH);
        assert_eq!(
            &packet[..17],
            &[
                0x2E, 0xAA, 0xEC, 0xEF, 0x00, 0x09, 0x01, 0xF0, 0xB4, 0xC8, 0x00, 0x01, 0x00, 0x00,
                0xFF, 0xFB, 0xFF
            ]
        );
        assert_eq!(packet[12], 0x00); // idx_hi
        assert_eq!(packet[13], 0x00); // idx_lo = style - 1
    }

    #[test]
    fn checksum_v2_known_value() {
        assert_eq!(
            checksum_v2(&[0x2E, 0xAA, 0xED, 0x67, 0x00, 0x01, 0x05]),
            0x04
        );
    }

    #[test]
    fn display_width_counts_cjk_as_two() {
        assert_eq!(display_width("晴天abc"), 7);
        assert_eq!(display_width(""), 0);
    }

    #[test]
    fn text_truncation_respects_width_and_byte_capacity() {
        let long_cjk = "一二三四五六七八九十".repeat(6);
        let truncated = truncate_text(&long_cjk, 32.0);
        assert!(!truncated.is_empty());
        assert!(display_width(&truncated) <= 32);
        assert!(truncated.len() <= TEXT_BYTE_CAPACITY);

        let long_ascii = "a".repeat(100);
        let truncated = truncate_text(&long_ascii, 200.0);
        assert_eq!(truncated.len(), TEXT_BYTE_CAPACITY);
        assert_eq!(truncated, "a".repeat(TEXT_BYTE_CAPACITY));

        let narrow = truncate_text("abcdef", 3.0);
        assert_eq!(display_width(&narrow), 3);
        assert_eq!(narrow, "abc");
    }

    #[test]
    fn ambient_volume_and_screen_packets_are_well_formed() {
        let rgb = Rgb {
            r: 10,
            g: 20,
            b: 30,
        };

        let ambient = build_ambient_packet(AMBIENT_FLOW, rgb, 40, 7);
        assert_eq!(ambient[3], 0x6B);
        assert_eq!(&ambient[6..13], &[0x13, AMBIENT_FLOW, 10, 20, 30, 40, 7]);
        assert_eq!(ambient[13], checksum_v2(&ambient[..13]));

        let volume = build_volume_packet(16);
        assert_eq!(volume[6], 16);
        assert_eq!(volume[7], checksum_v2(&volume[..7]));

        let screen = build_screen_color_packet(rgb);
        assert_eq!(screen[3], 0xEF);
        assert_eq!(
            &screen[6..15],
            &[0x03, 10, 20, 30, 0x00, 0x00, 0xFF, 0xFF, 0xFF]
        );
        assert_eq!(screen[15], checksum_v2(&screen[..15]));

        let align = build_align_packet(2, rgb);
        assert_eq!(
            &align[6..15],
            &[0x01, 10, 20, 30, 0x00, 0x02, 0x00, 2, 0xFF]
        );

        let dynamic = build_dynamic_text_packet(rgb);
        assert_eq!(
            &dynamic[6..15],
            &[0x01, 10, 20, 30, 0x00, 0x02, 0x01, 0x01, 0xFF]
        );
    }

    #[test]
    fn pad64_always_truncates_or_pads() {
        assert_eq!(pad64(&[1, 2, 3]).len(), PACKET_LENGTH);
        assert_eq!(&pad64(&[1, 2, 3])[..3], &[1, 2, 3]);
        let long: Vec<u8> = (0..100).map(|x| x as u8).collect();
        let padded = pad64(&long);
        assert_eq!(padded.len(), PACKET_LENGTH);
        assert_eq!(padded, long[..PACKET_LENGTH]);
    }

    #[test]
    fn align_and_scene_tables_match_js() {
        assert_eq!(
            [
                align_byte("left"),
                align_byte("center"),
                align_byte("right"),
                align_byte("justify")
            ],
            [0, 1, 2, 3]
        );
        assert_eq!(align_byte("unknown"), 1);
        for (name, category) in [
            ("clock", 0),
            ("game", 1),
            ("work", 2),
            ("reading", 3),
            ("cats", 4),
            ("dogs", 5),
            ("memes", 6),
            ("cyber", 7),
            ("waves", 8),
        ] {
            assert_eq!(scene_category(name), Some(category), "场景 {name}");
        }
        assert_eq!(scene_category("none"), None);
        assert_eq!(ambient_brightness("low"), 20);
        assert_eq!(ambient_brightness("medium"), 40);
        assert_eq!(ambient_brightness("high"), 60);
        assert_eq!(ambient_brightness("nope"), 60);
    }

    #[test]
    fn spectrum_and_clock_indices_stay_in_range() {
        assert_eq!(build_spectrum_packet(4)[13], 3);
        assert_eq!(build_spectrum_packet(2)[13], 1);
        assert_eq!(build_clock_packet(11)[13], 10);
        assert_eq!(build_clock_packet(1)[13], 0);
        // 校验和随 index 线性移动
        let first = build_clock_packet(1);
        let last = build_clock_packet(11);
        assert_eq!(first[15], 0xFB);
        assert_eq!(last[15], 0x05); // 0xFFFB + 10 = 0x10005 -> lo 05
        assert_eq!(last[16], 0x00);
    }

    // ---- JS 语义小工具 ----

    #[test]
    fn js_truthy_matches_javascript() {
        assert!(!js_truthy(&Value::Null));
        assert!(!js_truthy(&json!(false)));
        assert!(!js_truthy(&json!(0)));
        assert!(!js_truthy(&json!("")));
        assert!(js_truthy(&json!("false")));
        assert!(js_truthy(&json!(1)));
        assert!(js_truthy(&json!({})));
        assert!(js_truthy(&json!([])));
    }

    #[test]
    fn js_number_semantics() {
        assert_eq!(js_number_or_zero(Some(&json!("0.5"))), 0.5);
        assert_eq!(js_number_or_zero(Some(&json!(null))), 0.0);
        assert_eq!(js_number_or_zero(Some(&json!("nope"))), 0.0);
        assert_eq!(js_number_or_zero(Some(&json!(true))), 1.0);
        assert_eq!(js_round(0.5), 1.0);
        assert_eq!(js_round(-0.5), 0.0);
        assert_eq!(js_to_int32(Some(&json!(4.9))), 4);
        assert_eq!(js_to_int32(Some(&json!(-1.2))), -1);
        assert_eq!(js_to_int32(Some(&json!("3"))), 3);
        assert_eq!(js_to_int32(None), 0);
    }

    #[test]
    fn trim_js_handles_bom_and_ideographic_space() {
        assert_eq!(trim_js("\u{feff}晴天\u{3000}"), "晴天");
        assert_eq!(trim_end_js("🎵 a - b  "), "🎵 a - b");
    }

    #[test]
    fn byte_of_matches_bitwise_and() {
        assert_eq!(byte_of(Some(&json!(0))), 0);
        assert_eq!(byte_of(Some(&json!(255))), 255);
        assert_eq!(byte_of(Some(&json!(256))), 0);
        assert_eq!(byte_of(Some(&json!(-1))), 255);
        assert_eq!(byte_of(None), 0);
    }

    // ---- 配置 ----

    #[test]
    fn default_config_matches_js_default_config() {
        let config = default_config();
        assert_eq!(config.len(), 13);
        assert_eq!(config.get("enabled"), Some(&json!(true)));
        assert_eq!(config.get("textColor"), Some(&json!("white")));
        assert_eq!(config.get("align"), Some(&json!("center")));
        assert_eq!(config.get("dynamicScroll"), Some(&json!(false)));
        assert_eq!(config.get("ambientEnabled"), Some(&json!(false)));
        assert_eq!(config.get("beatReactive"), Some(&json!(false)));
        assert_eq!(config.get("followCover"), Some(&json!(false)));
        assert_eq!(config.get("ambientBrightness"), Some(&json!("high")));
        assert_eq!(config.get("idleScene"), Some(&json!("none")));
        assert_eq!(config.get("volumeSync"), Some(&json!(false)));
        assert_eq!(config.get("maxCharsPerLine"), Some(&json!(32)));
        assert_eq!(
            config.get("defaultColor"),
            Some(&json!({"r":102,"g":175,"b":255}))
        );
        assert_eq!(config.get("lastDeviceSeen"), Some(&json!(false)));
        // 键顺序必须与 JS 字面量一致（preserve_order 下前端能看到）。
        let keys: Vec<&str> = config.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "enabled",
                "textColor",
                "align",
                "dynamicScroll",
                "ambientEnabled",
                "beatReactive",
                "followCover",
                "ambientBrightness",
                "idleScene",
                "volumeSync",
                "maxCharsPerLine",
                "defaultColor",
                "lastDeviceSeen",
            ]
        );
    }

    #[test]
    fn load_config_merges_saved_values_over_defaults() {
        let temp = TempDir::new("load");
        fs::write(
            temp.config_file(),
            r#"{"enabled":false,"volumeSync":true,"maxCharsPerLine":12}"#,
        )
        .expect("写配置失败");
        let config = load_config_file(&temp.config_file());
        assert_eq!(config.get("enabled"), Some(&json!(false)));
        assert_eq!(config.get("volumeSync"), Some(&json!(true)));
        assert_eq!(config.get("maxCharsPerLine"), Some(&json!(12)));
        // 缺的键仍取默认值
        assert_eq!(config.get("ambientEnabled"), Some(&json!(false)));
        assert_eq!(config.len(), 13);
    }

    #[test]
    fn load_config_falls_back_on_missing_or_broken_file() {
        let missing = load_config_file(Path::new("不存在的/halo-sync.json"));
        assert_eq!(missing.get("enabled"), Some(&json!(true)));

        let temp = TempDir::new("broken");
        fs::write(temp.config_file(), "{not json").expect("写坏 JSON 失败");
        let broken = load_config_file(&temp.config_file());
        assert_eq!(broken.len(), 13);
        assert_eq!(broken.get("align"), Some(&json!("center")));
    }

    #[test]
    fn save_config_writes_pretty_json_round_trip() {
        let temp = TempDir::new("save");
        let mut config = default_config();
        config.insert("idleScene".into(), json!("clock"));
        save_config_file(&temp.config_file(), &config);
        let text = fs::read_to_string(temp.config_file()).expect("配置文件没写出来");
        assert!(
            text.contains("\n  \"enabled\": true"),
            "不是 2 空格缩进: {text}"
        );
        let reloaded = load_config_file(&temp.config_file());
        assert_eq!(reloaded.get("idleScene"), Some(&json!("clock")));
        assert_eq!(reloaded, config);
    }

    #[test]
    fn max_chars_per_line_falls_back_like_js_or() {
        let mut state = HaloState::new(None);
        assert_eq!(state.max_chars_per_line(), 32.0);
        state.config.insert("maxCharsPerLine".into(), json!(0));
        assert_eq!(state.max_chars_per_line(), 32.0);
        state.config.insert("maxCharsPerLine".into(), json!(12));
        assert_eq!(state.max_chars_per_line(), 12.0);
    }

    #[test]
    fn set_config_merges_persists_and_clears_feature_disable() {
        let temp = TempDir::new("set-config");
        let mut state = HaloState::new(Some(temp.config_file()));
        let mut patch = Map::new();
        patch.insert("volumeSync".into(), json!(true));
        let config = state.set_config(&patch);
        assert_eq!(config.get("volumeSync"), Some(&json!(true)));
        // 落盘了
        let saved = load_config_file(&temp.config_file());
        assert_eq!(saved.get("volumeSync"), Some(&json!(true)));

        // 音量连续失败 3 次被禁用，重新打开配置项后解除
        state.connected = false;
        for _ in 0..3 {
            state.send_volume(1.0);
        }
        assert_eq!(state.feature_disabled.get("volume"), Some(&true));
        let mut patch = Map::new();
        patch.insert("volumeSync".into(), json!(true));
        state.set_config(&patch);
        assert_eq!(state.feature_disabled.get("volume"), Some(&false));
    }

    // ---- 连接 / 设备 ----

    #[test]
    fn connect_fails_when_disabled_or_without_hid_backend() {
        let mut state = HaloState::new(None);
        // 默认 enabled=true，但没有 HID 后端（屏蔽环境变量模拟模式，保证确定性）
        state.simulated = false;
        assert!(!state.connect());
        assert!(!state.connected);
        let mut patch = Map::new();
        patch.insert("enabled".into(), json!(false));
        state.set_config(&patch);
        assert!(!state.connect());
    }

    #[test]
    fn simulated_connect_marks_device_seen() {
        let temp = TempDir::new("seen");
        let mut state = HaloState::new(Some(temp.config_file()));
        state.simulated = true;
        assert!(state.connect());
        assert!(state.connected);
        assert!(state.connect(), "重复 connect 仍返回 true");
        let saved = load_config_file(&temp.config_file());
        assert_eq!(saved.get("lastDeviceSeen"), Some(&json!(true)));
    }

    #[test]
    fn list_devices_is_empty_without_hid_backend() {
        let mut state = HaloState::new(None);
        assert!(state.list_devices().is_empty());
    }

    #[test]
    fn set_enabled_toggles_connection_and_persists() {
        let temp = TempDir::new("toggle");
        let mut state = HaloState::new(Some(temp.config_file()));
        state.simulated = true;
        assert!(state.set_enabled(true));
        assert!(state.connected);
        assert!(!state.set_enabled(false));
        assert!(!state.connected);
        assert_eq!(
            load_config_file(&temp.config_file()).get("enabled"),
            Some(&json!(false))
        );
    }

    // ---- 事件门控 ----

    #[test]
    fn lyric_requires_enabled_and_playing() {
        let mut state = simulated_state();
        // 还没播放
        assert_eq!(state.on_lyric("第一句"), Outcome::gate("NOT_PLAYING"));
        assert!(state.packets.is_empty());

        state.on_play_state(true);
        let outcome = state.on_lyric("第一句");
        assert_eq!(outcome, Outcome::delivered("DELIVERED"));
        assert_eq!(text_of_packet(&state.packets[0]), "第一句");

        // 同一行不重发
        assert_eq!(state.on_lyric("第一句"), Outcome::gate("DUPLICATE_LINE"));
        assert_eq!(state.packets.len(), 1);

        // 空行忽略
        assert_eq!(state.on_lyric("   "), Outcome::gate("EMPTY_LINE"));

        // 暂停后不再推歌词
        state.on_play_state(false);
        assert_eq!(state.on_lyric("第二句"), Outcome::gate("NOT_PLAYING"));
    }

    #[test]
    fn lyric_disabled_and_manual_hold_gates() {
        let mut state = playing_state();
        let mut patch = Map::new();
        patch.insert("enabled".into(), json!(false));
        state.set_config(&patch);
        assert_eq!(state.on_lyric("x"), Outcome::gate("DISABLED"));

        let mut state = playing_state();
        state.set_manual_hold(true);
        assert_eq!(state.on_lyric("x"), Outcome::gate("MANUAL_HOLD"));
        assert_eq!(state.on_volume01(0.5), Outcome::gate("MANUAL_HOLD"));
        assert_eq!(
            state.on_audio_frame(0.8, 0.8, 0.0),
            Outcome::gate("MANUAL_HOLD")
        );
        assert_eq!(
            state.on_cover_color(Some(DEFAULT_BASE_COLOR)),
            Outcome::gate("MANUAL_HOLD")
        );
    }

    #[test]
    fn song_shows_banner_then_lyrics_are_suppressed() {
        let mut state = playing_state();
        let outcome = state.on_song(Some("晴天"), Some("周杰伦"));
        assert_eq!(outcome, Outcome::delivered("DELIVERED"));
        assert_eq!(text_of_packet(&state.packets[0]), "🎵 晴天 - 周杰伦");
        assert!(state.song_text_until > now_ms());
        assert_eq!(state.last_line, None);
        assert_eq!(state.on_lyric("歌词"), Outcome::gate("SONG_BANNER"));

        // 横幅过期后恢复
        state.song_text_until = 0;
        assert!(state.on_lyric("歌词").delivered);
    }

    #[test]
    fn song_banner_trims_trailing_space_and_defaults_name() {
        let mut state = playing_state();
        state.on_song(None, None);
        assert_eq!(text_of_packet(&state.packets[0]), "🎵 未知 -");

        state.packets.clear();
        state.last_line = None;
        state.song_text_until = 0;
        state.on_song(Some(""), Some(""));
        assert_eq!(text_of_packet(&state.packets[0]), "🎵 未知 -");
    }

    #[test]
    fn play_state_handles_idle_clock_and_last_line_reset() {
        let mut state = simulated_state();
        state.on_play_state(true);
        state.on_lyric("a");
        assert_eq!(state.packets.len(), 1);

        // 暂停且 idleScene=none：不发时钟包
        let outcome = state.on_play_state(false);
        assert_eq!(outcome, Outcome::gate("IDLE_KEEP"));
        assert_eq!(state.packets.len(), 1);

        // idleScene=clock：暂停时补一帧时钟界面
        let mut patch = Map::new();
        patch.insert("idleScene".into(), json!("clock"));
        state.set_config(&patch);
        let outcome = state.on_play_state(false);
        assert_eq!(outcome, Outcome::delivered("DELIVERED"));
        assert_eq!(state.packets.last().unwrap()[3], 0xEF);
        // JS 只在 playing=true 时清 lastLine，暂停分支保留
        assert_eq!(state.last_line.as_deref(), Some("a"));
    }

    #[test]
    fn volume_sync_scales_to_device_range() {
        let mut state = playing_state();
        // volumeSync 默认关
        assert_eq!(state.on_volume01(0.5), Outcome::gate("DISABLED"));
        let mut patch = Map::new();
        patch.insert("volumeSync".into(), json!(true));
        state.set_config(&patch);

        assert_eq!(state.on_volume01(0.5), Outcome::delivered("DELIVERED"));
        assert_eq!(state.packets[0][6], 8, "0.5 * 16 = 8");

        state.on_volume01(2.0);
        assert_eq!(state.packets[1][6], 16, "档位上限 16");

        state.on_volume01(f64::NAN);
        assert_eq!(state.packets[2][6], 0, "NaN 折成 0");
    }

    #[test]
    fn cover_color_dedupes_close_colors_and_follows_cover() {
        let mut state = playing_state();
        let first = Rgb {
            r: 100,
            g: 100,
            b: 100,
        };
        // followCover 关闭：只更新基色，不发包
        assert_eq!(
            state.on_cover_color(Some(first)),
            Outcome::gate("FOLLOW_COVER_OFF")
        );
        assert!(state.packets.is_empty());
        assert_eq!(state.base_color, first);

        // 相近色（每通道差 < 6）不去重发
        let close = Rgb {
            r: 104,
            g: 96,
            b: 101,
        };
        assert_eq!(
            state.on_cover_color(Some(close)),
            Outcome::gate("SIMILAR_COLOR")
        );

        let mut patch = Map::new();
        patch.insert("followCover".into(), json!(true));
        state.set_config(&patch);
        // set_config 里 followCover 变真会立刻刷一次屏色（2 包：屏色 + 对齐）
        assert_eq!(state.packets.len(), 2);
        assert_eq!(state.packets[0][3], 0xEF);

        // 差异够大 -> 再发一次屏色 + 对齐
        state.packets.clear();
        let far = Rgb {
            r: 200,
            g: 10,
            b: 10,
        };
        assert_eq!(
            state.on_cover_color(Some(far)),
            Outcome::delivered("DELIVERED")
        );
        assert_eq!(state.packets.len(), 2);
        assert_eq!(state.base_color, far);
    }

    #[test]
    fn audio_frame_selects_effect_and_throttles() {
        let mut state = playing_state();
        // 默认 beatReactive/ambientEnabled 都关
        assert_eq!(
            state.on_audio_frame(0.9, 0.9, 0.0),
            Outcome::gate("DISABLED")
        );
        let mut patch = Map::new();
        patch.insert("beatReactive".into(), json!(true));
        patch.insert("ambientEnabled".into(), json!(true));
        patch.insert("ambientBrightness".into(), json!("medium"));
        state.set_config(&patch);

        // 暂停时不发
        state.on_play_state(false);
        assert_eq!(
            state.on_audio_frame(0.9, 0.9, 0.0),
            Outcome::gate("NOT_PLAYING")
        );
        state.on_play_state(true);

        // 强拍 -> flow(5)，亮度 medium=40；一次事件连发 3 包
        let outcome = state.on_audio_frame(0.9, 0.9, 0.0);
        assert_eq!(outcome, Outcome::delivered("DELIVERED"));
        assert_eq!(state.packets.len(), 3);
        assert!(state.packets.iter().all(|packet| packet[7] == AMBIENT_FLOW));
        assert!(state.packets.iter().all(|packet| packet[11] == 40));
        assert!(state
            .packets
            .iter()
            .all(|packet| (1..=10).contains(&packet[12])));

        // 120ms 内再次来帧 -> 节流
        assert_eq!(
            state.on_audio_frame(0.9, 0.9, 0.0),
            Outcome::gate("THROTTLED")
        );

        // 中等能量 -> breathing(1)；低能量 -> tide(2)
        state.last_ambient_at = 0;
        state.packets.clear();
        state.on_audio_frame(0.6, 0.0, 0.0);
        assert_eq!(state.packets[0][7], AMBIENT_BREATHING);
        state.last_ambient_at = 0;
        state.packets.clear();
        state.on_audio_frame(0.2, 0.0, 0.0);
        assert_eq!(state.packets[0][7], AMBIENT_TIDE);
    }

    #[test]
    fn energy_color_offsets_base_color() {
        let state = simulated_state();
        let color = state.energy_color(0.5, 0.0);
        assert_eq!(
            color,
            Rgb {
                r: 132,
                g: 190,
                b: 255
            }
        );
        let saturated = state.energy_color(1.0, 1.0);
        assert_eq!(
            saturated,
            Rgb {
                r: 162,
                g: 175 + 30,
                b: 255
            }
        );
    }

    #[test]
    fn scene_spectrum_and_clock_require_connection_and_valid_styles() {
        let mut state = HaloState::new(None);
        assert!(!state.send_theme("cats"));
        assert!(!state.send_spectrum(1));
        assert!(!state.send_clock_style(1));

        let mut state = simulated_state();
        // 未知场景忽略
        assert!(!state.send_theme("nope"));
        // 合法场景 -> 场景包 + 进入手动保持
        assert!(state.send_theme("cats"));
        assert_eq!(state.packets[0][12], 4);
        assert!(state.manual_hold);

        state.manual_hold = false;
        state.packets.clear();
        assert!(state.send_spectrum(1));
        assert_eq!(state.packets[0][13], 0);
        assert!(state.manual_hold);
        assert!(!state.send_spectrum(0));
        assert!(!state.send_spectrum(5));

        state.manual_hold = false;
        state.packets.clear();
        assert!(state.send_clock_style(11));
        assert_eq!(state.packets[0][13], 10);
        assert!(!state.send_clock_style(0));
        assert!(!state.send_clock_style(12));
    }

    #[test]
    fn manual_hold_release_restores_idle_clock() {
        let mut state = playing_state();
        let mut patch = Map::new();
        patch.insert("idleScene".into(), json!("clock"));
        state.set_config(&patch);
        state.on_play_state(false);
        state.packets.clear();

        state.set_manual_hold(true);
        assert!(state.manual_hold);
        state.set_manual_hold(false);
        assert!(!state.manual_hold);
        assert_eq!(state.packets.len(), 1, "退出保持且暂停时应补一帧时钟");
        assert_eq!(state.packets[0][3], 0xEF);
    }

    #[test]
    fn text_feature_is_never_disabled_by_failures() {
        let mut state = HaloState::new(None);
        state.connected = false;
        for _ in 0..3 {
            state.send_packet("text", build_text_packet("x", 0, 32.0));
        }
        assert_eq!(state.feature_disabled.get("text"), None);
        assert_eq!(state.feature_fails.get("text"), None);
    }

    #[test]
    fn feature_failure_disables_after_three_and_set_config_reenables() {
        let mut state = HaloState::new(None);
        state.connected = false;
        for _ in 0..3 {
            state.send_packet("volume", build_volume_packet(1));
        }
        assert_eq!(state.feature_disabled.get("volume"), Some(&true));
        // 被禁用后不再尝试写（不再累计失败）
        state.send_packet("volume", build_volume_packet(1));
        assert_eq!(state.feature_fails.get("volume"), Some(&3));

        let mut patch = Map::new();
        patch.insert("volumeSync".into(), json!(true));
        state.set_config(&patch);
        assert_eq!(state.feature_disabled.get("volume"), Some(&false));
        // JS 的 _featureFail 不重置 fail 计数，setConfig 只清 disabled 标记：
        // 重新启用后的第一次失败就把 3 累加到 4，立即再次禁用（照抄该怪癖）。
        state.send_packet("volume", build_volume_packet(1));
        assert_eq!(state.feature_fails.get("volume"), Some(&4));
        assert_eq!(state.feature_disabled.get("volume"), Some(&true));
    }

    #[test]
    fn feature_ok_decrements_failure_count() {
        let mut state = HaloState::new(None);
        state.connected = false;
        state.send_packet(
            "ambient",
            build_ambient_packet(1, DEFAULT_BASE_COLOR, 40, 5),
        );
        state.send_packet(
            "ambient",
            build_ambient_packet(1, DEFAULT_BASE_COLOR, 40, 5),
        );
        assert_eq!(state.feature_fails.get("ambient"), Some(&2));
        state.connected = true;
        state.simulated = true;
        state.send_packet(
            "ambient",
            build_ambient_packet(1, DEFAULT_BASE_COLOR, 40, 5),
        );
        assert_eq!(state.feature_fails.get("ambient"), Some(&1));
    }

    // ---- 返回结构（与 Electron 的 {ok,...} 同形）----

    #[test]
    fn invoke_response_shapes_match_electron() {
        let config = ok_config(json!({"enabled": true}));
        assert_eq!(config, json!({"ok": true, "config": {"enabled": true}}));

        assert_eq!(ok_enabled(true), json!({"ok": true, "enabled": true}));

        assert_eq!(
            ok_connect(false, HID_UNAVAILABLE),
            json!({"ok": true, "connected": false, "reason": "HID_UNAVAILABLE"})
        );

        assert_eq!(
            ok_devices(Vec::new(), false, HID_UNAVAILABLE),
            json!({"ok": true, "devices": [], "connected": false, "reason": "HID_UNAVAILABLE"})
        );
    }

    #[test]
    fn event_outcome_json_shape() {
        let delivered = Outcome::delivered("DELIVERED").to_value();
        assert_eq!(delivered["ok"], json!(true));
        assert_eq!(delivered["delivered"], json!(true));
        assert_eq!(delivered["reason"], json!("DELIVERED"));

        let gated = Outcome::gate("NOT_PLAYING").to_value();
        assert_eq!(gated["delivered"], json!(false));
        assert_eq!(gated["reason"], json!("NOT_PLAYING"));
    }

    #[test]
    fn connect_reason_reports_disabled_before_hid_unavailable() {
        let mut state = HaloState::new(None);
        assert_eq!(connect_reason(&state, false), HID_UNAVAILABLE);
        let mut patch = Map::new();
        patch.insert("enabled".into(), json!(false));
        state.set_config(&patch);
        assert_eq!(connect_reason(&state, false), "DISABLED");
        assert_eq!(connect_reason(&state, true), "CONNECTED");
    }

    #[test]
    fn get_config_returns_a_copy_not_a_reference() {
        let mut state = HaloState::new(None);
        let snapshot = state.get_config();
        let mut patch = Map::new();
        patch.insert("align".into(), json!("left"));
        state.set_config(&patch);
        assert_eq!(snapshot.get("align"), Some(&json!("center")));
        assert_eq!(state.get_config().get("align"), Some(&json!("left")));
    }
}
