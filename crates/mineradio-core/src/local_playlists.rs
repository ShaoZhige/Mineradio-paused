//! 本地歌单（M3U / M3U8 / PLS）的纯解析、路径解析与 M3U 序列化。
//!
//! 移植自二改版 2.1.3 `desktop/local-music-library.js` 的 `parseM3U` / `parsePLS` /
//! `parsePlaylistText` / `serializeM3U` 与 `desktop/main.js` 的 `resolvePlaylistEntryPath` /
//! `decodeLyricBuffer`，并按 4.2.0 方案 §4.8 做以下扩展（逐条有单测）：
//!
//! - 解码顺序：UTF-8 BOM → UTF-16LE/BE BOM → 严格 UTF-8 → GB18030（GBK）回退；
//! - `#EXTINF` 解析时长（整数或小数；负数/缺省按 0 = 未知）与 `Artist - Title` 拆分；
//! - PLS 额外读取 `LengthN` 作为时长，`FileN` / `TitleN` / `LengthN` 按数字下标升序拼装；
//! - `file://` URL（`file:///C:/…`、`file://localhost/C:/…`、percent-encoding）解码成本地路径，
//!   `file://server/share/…` 属于 UNC，与 `\\server\share` 一样计入 skipped；
//! - 路径行支持成对引号（`"C:\a b.mp3"` 或 `'…'`）与逐行 BOM；
//! - 任何 `scheme://`（http / https / rtmp / mms …，单字母盘符 `C://…` 除外）计入 urls；
//! - 非音频扩展名计入 skipped（`NOT_AUDIO`）；UNC / 协议相对路径计入 skipped
//!   （`UNSUPPORTED_PATH`）。
//!
//! 本模块**不做文件 I/O**：读文件、存在性校验、canonicalize、入库/导出写盘都在
//! `src-tauri/src/p3/local_playlists.rs`。输出里的本地路径是**词法归一**的绝对路径
//! （`..` 已折叠、分隔符按当前平台），不保证磁盘上存在。

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// 本地曲库允许入库的扩展名（与 `src-tauri/src/p3/files.rs` 的 `AUDIO_EXTENSIONS` 一致）。
pub const PLAYLIST_AUDIO_EXTENSIONS: [&str; 7] =
    ["mp3", "flac", "wav", "ogg", "m4a", "aac", "opus"];

/// 导出时 `#EXTINF` 显示文本的最大字符数（对齐二改版 `cleanText(..., 500)`）。
pub const MAX_EXPORT_TITLE_CHARS: usize = 500;
/// 导出时路径行的最大字符数（对齐二改版 `cleanText(..., 4000)`）。
pub const MAX_EXPORT_PATH_CHARS: usize = 4000;
/// 诊断字段（skipped.value / missing.path）保留的最大字符数。
pub const MAX_DIAGNOSTIC_CHARS: usize = 1000;

/// 歌单文件格式。`.m3u` 与 `.m3u8` 都按 `M3u` 解析（扩展名标签由调用方保留）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistFormat {
    M3u,
    Pls,
}

impl PlaylistFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaylistFormat::M3u => "m3u",
            PlaylistFormat::Pls => "pls",
        }
    }
}

/// 按扩展名（大小写不敏感）判断歌单格式：`.m3u` / `.m3u8` → `M3u`，`.pls` → `Pls`。
pub fn playlist_format_for_path(path: &str) -> Option<PlaylistFormat> {
    let name = basename_str(path.trim());
    let extension = name
        .rfind('.')
        .filter(|index| *index > 0)
        .map(|index| name[index + 1..].to_ascii_lowercase())?;
    match extension.as_str() {
        "m3u" | "m3u8" => Some(PlaylistFormat::M3u),
        "pls" => Some(PlaylistFormat::Pls),
        _ => None,
    }
}

/// 按扩展名（大小写不敏感）判断是否为本地曲库支持的音频文件。
pub fn is_supported_audio_path(path: &str) -> bool {
    let name = basename_str(path.trim().trim_end_matches(['/', '\\']));
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => {
            let extension = name[index + 1..].to_ascii_lowercase();
            PLAYLIST_AUDIO_EXTENSIONS.contains(&extension.as_str())
        }
        _ => false,
    }
}

/// 取路径最后一段（同时认 `/` 与 `\`，不依赖宿主平台）。
fn basename_str(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

fn clip_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_string()
    } else {
        value.chars().take(limit).collect()
    }
}

// ---------------------------------------------------------------------------
// 文本解码
// ---------------------------------------------------------------------------

/// 解码后的歌单文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPlaylistText {
    pub text: String,
    /// `"utf-8"` / `"utf-16le"` / `"utf-16be"` / `"gb18030"`。
    pub encoding: &'static str,
    pub had_bom: bool,
}

/// 解码歌单字节。顺序：UTF-8 BOM → UTF-16LE BOM → UTF-16BE BOM → 严格 UTF-8 → GB18030。
///
/// 与 Electron 侧 `decodeLyricBuffer` 的语义对齐（utf8/utf16le/utf16be 的 BOM 判定 +
/// gb18030 回退）；GB18030 解码器对任意字节序列都不失败，非法部分落成 U+FFFD。
pub fn decode_playlist_bytes(bytes: &[u8]) -> DecodedPlaylistText {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return DecodedPlaylistText {
            text: String::from_utf8_lossy(&bytes[3..]).into_owned(),
            encoding: "utf-8",
            had_bom: true,
        };
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&bytes[2..]);
        return DecodedPlaylistText {
            text: text.into_owned(),
            encoding: "utf-16le",
            had_bom: true,
        };
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _) = encoding_rs::UTF_16BE.decode_without_bom_handling(&bytes[2..]);
        return DecodedPlaylistText {
            text: text.into_owned(),
            encoding: "utf-16be",
            had_bom: true,
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return DecodedPlaylistText {
            text: text.to_string(),
            encoding: "utf-8",
            had_bom: false,
        };
    }
    let (text, _) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
    DecodedPlaylistText {
        text: text.into_owned(),
        encoding: "gb18030",
        had_bom: false,
    }
}

// ---------------------------------------------------------------------------
// 解析结果的数据形状
// ---------------------------------------------------------------------------

/// 一条解析出的本地曲目条目（路径已词法归一为绝对路径；未做存在性校验）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedPlaylistEntry {
    pub path: String,
    pub title: String,
    pub artist: String,
    /// 秒；`0.0` 表示未知（来源缺失、负数或无法解析）。
    pub duration: f64,
}

/// 一条网络地址条目（不下载，仅统计/展示）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedPlaylistUrl {
    pub url: String,
    pub title: String,
    pub artist: String,
    pub duration: f64,
}

/// 被跳过的条目原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistSkipReason {
    /// 本地候选路径的扩展名不在 [`PLAYLIST_AUDIO_EXTENSIONS`] 里（如 `.txt` / `.cue` / `.jpg`）。
    NotAudio,
    /// UNC（`\\server\share`、`//server/share`、`file://server/share`）或无法解析成路径的行。
    UnsupportedPath,
}

impl PlaylistSkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaylistSkipReason::NotAudio => "NOT_AUDIO",
            PlaylistSkipReason::UnsupportedPath => "UNSUPPORTED_PATH",
        }
    }
}

/// 被跳过的条目（保留前 [`MAX_DIAGNOSTIC_CHARS`] 个字符，用于界面提示 / 诊断）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedPlaylistSkip {
    pub value: String,
    pub reason: PlaylistSkipReason,
}

/// 单个歌单文件的解析结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedPlaylist {
    /// `#PLAYLIST:` 头（没有则为空串；不参与 `ok` 判定）。
    pub playlist_name: String,
    /// 本地音频候选条目，保持文件里的出现顺序（不跨文件去重；去重/存在性校验在 p3 层）。
    pub entries: Vec<ParsedPlaylistEntry>,
    /// 网络地址条目。
    pub urls: Vec<ParsedPlaylistUrl>,
    /// 非音频 / UNC 等被跳过的条目（顺序与文件一致）。
    pub skipped: Vec<ParsedPlaylistSkip>,
}

// ---------------------------------------------------------------------------
// 路径解析
// ---------------------------------------------------------------------------

/// 判断 `value` 是否是「scheme://」形式的网络地址；返回小写 scheme。
///
/// `file://` 不算网络地址（返回 `None`，由 [`file_url_to_path`] 处理）；单字母 scheme
/// 视为 Windows 盘符的相对写法（`C://Music/a.mp3` 不是 URL）。
pub fn remote_url_scheme(value: &str) -> Option<String> {
    let text = value.trim();
    let index = text.find("://")?;
    let scheme = &text[..index];
    let bytes = scheme.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    if !bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return None;
    }
    let lower = scheme.to_ascii_lowercase();
    if lower == "file" {
        return None;
    }
    Some(lower)
}

fn is_file_url(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 5 && bytes[..5].eq_ignore_ascii_case(b"file:")
}

fn is_unc_like(value: &str) -> bool {
    value.starts_with("\\\\") || value.starts_with("//")
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// percent-decode（`+` 不转空格）；非法转义原样保留。非 UTF-8 字节按替换字符处理。
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 把 `file:` URL 转成文件系统路径（percent-decode 后返回；不做存在性校验）。
///
/// - `file:///C:/Music/a%20b.mp3` → `C:/Music/a b.mp3`
/// - `file://localhost/C:/Music/a.mp3` → `C:/Music/a.mp3`
/// - `file://server/share/a.mp3` → `//server/share/a.mp3`（UNC 形态，调用方按 skipped 处理）
/// - `file:///home/me/a.mp3` → `/home/me/a.mp3`
/// - 非 `file:` 开头或解不出路径 → `None`。
pub fn file_url_to_path(url: &str) -> Option<String> {
    let text = url.trim();
    if !is_file_url(text) {
        return None;
    }
    let rest = &text[5..];
    let path_part = if let Some(after) = rest.strip_prefix("//") {
        let end = after.find('/').unwrap_or(after.len());
        let authority = &after[..end];
        let tail = &after[end..];
        if authority.is_empty() || authority.eq_ignore_ascii_case("localhost") {
            tail.to_string()
        } else if authority.len() == 2
            && authority.as_bytes()[0].is_ascii_alphabetic()
            && authority.as_bytes()[1] == b':'
        {
            format!("{authority}{tail}")
        } else {
            return Some(format!("//{authority}{tail}"));
        }
    } else {
        rest.to_string()
    };
    let decoded = percent_decode(&path_part);
    if decoded.is_empty() {
        return None;
    }
    // Windows 盘符形态：`/C:/…` → `C:/…`（正向与反斜杠都认）。
    let bytes = decoded.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes[3] == b'/' || bytes[3] == b'\\')
    {
        return Some(decoded[1..].to_string());
    }
    Some(decoded)
}

fn strip_playlist_quotes(value: &str) -> &str {
    let text = value.trim();
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        let first = bytes[0];
        let last = bytes[text.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return text[1..text.len() - 1].trim();
        }
    }
    text
}

/// 词法归一：折叠 `.` / `..`、统一分隔符；`..` 不越过根/盘符。
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// 把歌单里的一行路径解析为词法归一的绝对路径。
///
/// 相对路径相对于 `base_directory`（歌单文件所在目录）解析；绝对路径原样归一；
/// 空路径或 `base_directory` 为空时返回 `None`。UNC / `file://` 的判断由调用方先做。
pub fn resolve_entry_path(base_directory: &str, entry: &str) -> Option<String> {
    let raw = strip_playlist_quotes(entry);
    if raw.is_empty() {
        return None;
    }
    let candidate = Path::new(raw);
    let joined: PathBuf = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let base = base_directory.trim();
        if base.is_empty() {
            return None;
        }
        Path::new(base).join(candidate)
    };
    let normalized = normalize_lexical(&joined);
    if normalized.as_os_str().is_empty() {
        return None;
    }
    Some(normalized.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// 解析
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct PendingMeta {
    title: String,
    artist: String,
    duration: f64,
}

/// `Artist - Title` → `(artist, title)`；没有 ` - ` 分隔（或一侧为空）时整段算标题。
fn split_artist_title(display: &str) -> (String, String) {
    let text = display.trim();
    if let Some(index) = text.find(" - ") {
        let artist = text[..index].trim();
        let title = text[index + 3..].trim();
        if !artist.is_empty() && !title.is_empty() {
            return (artist.to_string(), title.to_string());
        }
    }
    (String::new(), text.to_string())
}

/// 去 BOM、trim、去成对引号（对齐二改版 `stripPlaylistQuotes(raw.replace(/\ufeff/g,'').trim())`）。
fn clean_playlist_line(raw: &str) -> String {
    let without_bom = raw.replace('\u{feff}', "");
    strip_playlist_quotes(without_bom.trim()).trim().to_string()
}

/// 解析 `#EXTINF:` 行 → `(时长秒, 显示文本)`。`line` 必须以 `#EXTINF` 开头（大小写不敏感）。
fn parse_extinf(line: &str) -> Option<(f64, String)> {
    if line.len() < 7 || !line.as_bytes()[..7].eq_ignore_ascii_case(b"#EXTINF") {
        return None;
    }
    let rest = line[7..].trim_start();
    let rest = rest.strip_prefix(':')?;
    let (head, tail) = match rest.find(',') {
        Some(index) => (&rest[..index], Some(&rest[index + 1..])),
        None => (rest, None),
    };
    // 时长是逗号前第一个空白分隔 token；其后可能是 `tvg-id="…"` 之类的属性。
    let token = head.split_whitespace().next().unwrap_or("");
    let duration = token
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(0.0);
    let display = tail.unwrap_or("").trim().to_string();
    Some((duration, display))
}

/// 把一条非注释行归入 entries / urls / skipped。
fn push_entry_or_url(
    out: &mut ParsedPlaylist,
    line: &str,
    meta: PendingMeta,
    base_directory: &str,
) {
    if remote_url_scheme(line).is_some() {
        out.urls.push(ParsedPlaylistUrl {
            url: line.to_string(),
            title: meta.title,
            artist: meta.artist,
            duration: meta.duration,
        });
        return;
    }
    let raw_path = if is_file_url(line) {
        match file_url_to_path(line) {
            Some(path) => path,
            None => {
                out.skipped.push(ParsedPlaylistSkip {
                    value: clip_chars(line, MAX_DIAGNOSTIC_CHARS),
                    reason: PlaylistSkipReason::UnsupportedPath,
                });
                return;
            }
        }
    } else {
        line.to_string()
    };
    if raw_path.is_empty() || is_unc_like(&raw_path) {
        out.skipped.push(ParsedPlaylistSkip {
            value: clip_chars(line, MAX_DIAGNOSTIC_CHARS),
            reason: PlaylistSkipReason::UnsupportedPath,
        });
        return;
    }
    let Some(resolved) = resolve_entry_path(base_directory, &raw_path) else {
        out.skipped.push(ParsedPlaylistSkip {
            value: clip_chars(line, MAX_DIAGNOSTIC_CHARS),
            reason: PlaylistSkipReason::UnsupportedPath,
        });
        return;
    };
    if !is_supported_audio_path(&resolved) {
        out.skipped.push(ParsedPlaylistSkip {
            value: clip_chars(line, MAX_DIAGNOSTIC_CHARS),
            reason: PlaylistSkipReason::NotAudio,
        });
        return;
    }
    out.entries.push(ParsedPlaylistEntry {
        path: resolved,
        title: meta.title,
        artist: meta.artist,
        duration: meta.duration,
    });
}

fn parse_m3u(text: &str, base_directory: &str) -> ParsedPlaylist {
    let mut out = ParsedPlaylist::default();
    let mut pending = PendingMeta::default();
    for raw_line in text.split(['\n', '\r']) {
        let line = clean_playlist_line(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let bytes = line.as_bytes();
            if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"#EXTINF") {
                if let Some((duration, display)) = parse_extinf(&line) {
                    let (artist, title) = split_artist_title(&display);
                    pending = PendingMeta {
                        title,
                        artist,
                        duration,
                    };
                }
            } else if bytes.len() >= 10
                && bytes[..10].eq_ignore_ascii_case(b"#PLAYLIST:")
                && out.playlist_name.is_empty()
            {
                out.playlist_name = line[10..].trim().to_string();
            }
            continue;
        }
        let meta = std::mem::take(&mut pending);
        push_entry_or_url(&mut out, &line, meta, base_directory);
    }
    out
}

fn parse_pls(text: &str, base_directory: &str) -> ParsedPlaylist {
    let mut out = ParsedPlaylist::default();
    let mut files: BTreeMap<u64, String> = BTreeMap::new();
    let mut titles: BTreeMap<u64, String> = BTreeMap::new();
    let mut lengths: BTreeMap<u64, f64> = BTreeMap::new();
    for raw_line in text.split(['\n', '\r']) {
        let line = clean_playlist_line(raw_line);
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        let Some(equals) = line.find('=') else {
            continue;
        };
        let key = line[..equals].trim().to_ascii_lowercase();
        let value = strip_playlist_quotes(line[equals + 1..].trim());
        if let Some(index_text) = key.strip_prefix("file") {
            if let Ok(index) = index_text.parse::<u64>() {
                if !value.is_empty() {
                    files.insert(index, value.to_string());
                }
            }
        } else if let Some(index_text) = key.strip_prefix("title") {
            if let Ok(index) = index_text.parse::<u64>() {
                titles.insert(index, value.to_string());
            }
        } else if let Some(index_text) = key.strip_prefix("length") {
            if let Ok(index) = index_text.parse::<u64>() {
                let seconds = value.parse::<f64>().unwrap_or(0.0);
                lengths.insert(
                    index,
                    if seconds.is_finite() && seconds > 0.0 {
                        seconds
                    } else {
                        0.0
                    },
                );
            }
        }
    }
    for (index, raw_value) in files {
        let title_text = titles.get(&index).cloned().unwrap_or_default();
        let (artist, title) = split_artist_title(&title_text);
        let duration = lengths.get(&index).copied().unwrap_or(0.0);
        let meta = PendingMeta {
            title,
            artist,
            duration,
        };
        push_entry_or_url(&mut out, &raw_value, meta, base_directory);
    }
    out
}

/// 解析歌单文本（`base_directory` 是歌单文件所在目录，用于解析相对路径）。
pub fn parse_playlist_text(
    text: &str,
    format: PlaylistFormat,
    base_directory: &str,
) -> ParsedPlaylist {
    match format {
        PlaylistFormat::Pls => parse_pls(text, base_directory),
        PlaylistFormat::M3u => parse_m3u(text, base_directory),
    }
}

// ---------------------------------------------------------------------------
// M3U 导出
// ---------------------------------------------------------------------------

/// 导出 M3U 的一条曲目。`path` 为空或为网络地址时不写路径行，退回注释占位（与二改版一致）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct M3uExportEntry {
    pub path: String,
    pub name: String,
    pub artist: String,
    /// 秒；有限且 >= 0 时四舍五入为整数写入 `#EXTINF`，否则写 `-1`。
    pub duration: f64,
}

/// 清洗导出字段：控制字符（\r \n \t 等）折成空格，trim 后按字符数截断。
fn export_field(value: &str, limit: usize) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    clip_chars(cleaned.trim(), limit)
}

fn format_duration(duration: f64) -> String {
    if duration.is_finite() && duration >= 0.0 {
        format!("{}", duration.round() as i64)
    } else {
        "-1".to_string()
    }
}

/// 序列化 M3U 文本（不含 BOM；CRLF 行尾；末行以 CRLF 结束）。
///
/// 行格式（除首行 `#EXTM3U` 外，每条可导出曲目两行）：
/// ```text
/// #EXTINF:<四舍五入秒数或 -1>,<显示文本>
/// <绝对路径>
/// ```
/// 显示文本：`artist` 非空时为 `Artist - Title`（与解析器的拆分规则互逆，便于往返），
/// 否则为 `Title`；`Title` 为空时退回文件名。`path` 为空或是 http(s) 等网络地址的条目
/// 不写路径行，只写 `# <name> - <artist>` 注释占位（对齐二改版 `serializeM3U`）。
pub fn serialize_m3u(entries: &[M3uExportEntry]) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(entries.len() * 2 + 1);
    lines.push("#EXTM3U".to_string());
    for entry in entries {
        let name = export_field(&entry.name, MAX_EXPORT_TITLE_CHARS);
        let artist = export_field(&entry.artist, MAX_EXPORT_TITLE_CHARS);
        let path_value = export_field(&entry.path, MAX_EXPORT_PATH_CHARS);
        if path_value.is_empty() || remote_url_scheme(&path_value).is_some() {
            if !name.is_empty() {
                let mut comment = String::from("# ");
                comment.push_str(&name);
                if !artist.is_empty() {
                    comment.push_str(" - ");
                    comment.push_str(&artist);
                }
                lines.push(comment);
            }
            continue;
        }
        let title_or_file = if name.is_empty() {
            basename_str(&path_value).to_string()
        } else {
            name.clone()
        };
        let display = if artist.is_empty() {
            title_or_file
        } else {
            format!("{artist} - {title_or_file}")
        };
        lines.push(format!(
            "#EXTINF:{},{}",
            format_duration(entry.duration),
            display
        ));
        lines.push(path_value);
    }
    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    text
}

/// 导出写盘用字节：UTF-8 BOM（EF BB BF）+ [`serialize_m3u`] 文本（CRLF）。
pub fn serialize_m3u_bytes(entries: &[M3uExportEntry]) -> Vec<u8> {
    let text = serialize_m3u(entries);
    let mut bytes = Vec::with_capacity(3 + text.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const BASE: &str = r"C:\Music\lists";
    #[cfg(not(windows))]
    const BASE: &str = "/music/lists";

    #[cfg(windows)]
    fn joined(suffix: &str) -> String {
        format!(r"C:\Music\lists\{suffix}")
    }
    #[cfg(not(windows))]
    fn joined(suffix: &str) -> String {
        format!("/music/lists/{suffix}")
    }

    #[cfg(windows)]
    fn parent_file(name: &str) -> String {
        format!(r"C:\Music\{name}")
    }
    #[cfg(not(windows))]
    fn parent_file(name: &str) -> String {
        format!("/music/{name}")
    }

    #[cfg(windows)]
    fn abs_audio(name: &str) -> String {
        format!(r"C:\Audio\{name}")
    }
    #[cfg(not(windows))]
    fn abs_audio(name: &str) -> String {
        format!("/audio/{name}")
    }

    /// 把用 `/` 写的相对路径转成当前平台的写法（Windows 用 `\`，其余保持 `/`）。
    #[cfg(windows)]
    fn rel(path: &str) -> String {
        path.replace('/', "\\")
    }
    #[cfg(not(windows))]
    fn rel(path: &str) -> String {
        path.to_string()
    }

    fn m3u(text: &str) -> ParsedPlaylist {
        parse_playlist_text(text, PlaylistFormat::M3u, BASE)
    }

    // ---- 解码 ----

    #[test]
    fn decodes_plain_utf8() {
        let decoded = decode_playlist_bytes(b"#EXTM3U\nsong.mp3\n");
        assert_eq!(decoded.encoding, "utf-8");
        assert!(!decoded.had_bom);
        assert_eq!(decoded.text, "#EXTM3U\nsong.mp3\n");
    }

    #[test]
    fn decodes_utf8_with_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("#EXTM3U\r\n晴天.mp3\r\n".as_bytes());
        let decoded = decode_playlist_bytes(&bytes);
        assert_eq!(decoded.encoding, "utf-8");
        assert!(decoded.had_bom);
        assert_eq!(decoded.text, "#EXTM3U\r\n晴天.mp3\r\n");
    }

    #[test]
    fn decodes_utf16le_and_be_with_bom() {
        let text = "#EXTM3U\n晴天.mp3\n";
        let mut le = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_playlist_bytes(&le);
        assert_eq!(decoded.encoding, "utf-16le");
        assert!(decoded.had_bom);
        assert_eq!(decoded.text, text);

        let mut be = vec![0xFE, 0xFF];
        for unit in text.encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        let decoded = decode_playlist_bytes(&be);
        assert_eq!(decoded.encoding, "utf-16be");
        assert!(decoded.had_bom);
        assert_eq!(decoded.text, text);
    }

    #[test]
    fn falls_back_to_gb18030_for_gbk_bytes() {
        let source = "#EXTM3U\n周杰伦 - 晴天.mp3\n";
        let (encoded, _, had_errors) = encoding_rs::GBK.encode(source);
        assert!(!had_errors);
        // 确认这串 GBK 字节不是合法 UTF-8，才会走到回退分支。
        assert!(std::str::from_utf8(&encoded).is_err());
        let decoded = decode_playlist_bytes(&encoded);
        assert_eq!(decoded.encoding, "gb18030");
        assert!(!decoded.had_bom);
        assert_eq!(decoded.text, source);
    }

    // ---- 格式 / 扩展名判定 ----

    #[test]
    fn classifies_playlist_formats_by_extension() {
        assert_eq!(
            playlist_format_for_path(r"C:\a\b.M3U"),
            Some(PlaylistFormat::M3u)
        );
        assert_eq!(
            playlist_format_for_path("d:/x/list.m3u8"),
            Some(PlaylistFormat::M3u)
        );
        assert_eq!(
            playlist_format_for_path("/x/List.PLS"),
            Some(PlaylistFormat::Pls)
        );
        assert_eq!(playlist_format_for_path("/x/list.txt"), None);
        assert_eq!(playlist_format_for_path("/x/m3u"), None);
        assert_eq!(playlist_format_for_path("/x/.m3u"), None);
        assert_eq!(PlaylistFormat::M3u.as_str(), "m3u");
        assert_eq!(PlaylistFormat::Pls.as_str(), "pls");
    }

    #[test]
    fn classifies_supported_audio_extensions() {
        for name in [
            "a.mp3", "a.FLAC", "a.wav", "a.ogg", "a.m4a", "a.aac", "a.opus",
        ] {
            assert!(is_supported_audio_path(name), "{name} 应当受支持");
        }
        for name in ["a.txt", "a.cue", "a.jpg", "a.m3u", "a.mp3.bak", "mp3", "a."] {
            assert!(!is_supported_audio_path(name), "{name} 不应受支持");
        }
        assert!(is_supported_audio_path(r"C:\Music\晴天.MP3"));
        assert!(!is_supported_audio_path(r"C:\Music\cover.png"));
    }

    // ---- URL / 盘符判定 ----

    #[test]
    fn detects_remote_urls_but_not_drive_letters_or_file_urls() {
        assert_eq!(remote_url_scheme("http://a/b.mp3").as_deref(), Some("http"));
        assert_eq!(
            remote_url_scheme("HTTPS://a/b.mp3").as_deref(),
            Some("https")
        );
        assert_eq!(
            remote_url_scheme("rtmp://host/live").as_deref(),
            Some("rtmp")
        );
        assert_eq!(
            remote_url_scheme("mms://host/x.wma").as_deref(),
            Some("mms")
        );
        assert_eq!(remote_url_scheme("file:///C:/a.mp3"), None);
        assert_eq!(remote_url_scheme(r"C://Music/a.mp3"), None, "盘符不是 URL");
        assert_eq!(remote_url_scheme(r"C:\Music\a.mp3"), None);
        assert_eq!(remote_url_scheme("relative/a.mp3"), None);
        assert_eq!(remote_url_scheme("http:/one-slash"), None);
    }

    // ---- M3U ----

    #[test]
    fn parses_m3u_entries_urls_and_skips() {
        let text = [
            "#EXTM3U",
            "#PLAYLIST:我的歌单",
            "#EXTINF:269,周杰伦 - 晴天",
            "晴天.mp3",
            "#EXTINF:12.5,Someone - Song, With Comma",
            r"sub\song two.flac",
            "#EXTINF:-1,Unknown Duration",
            "../parent.wav",
            "http://example.com/stream.mp3",
            "#EXTINF:30,Net Radio - Live",
            "rtmp://example.com/live",
            r"\\server\share\net.mp3",
            "//server/share/net2.mp3",
            "cover.jpg",
            "C:\\Users\\Public\\Music",
        ]
        .join("\r\n");
        let parsed = m3u(&text);
        assert_eq!(parsed.playlist_name, "我的歌单");
        assert_eq!(parsed.entries.len(), 3);

        assert_eq!(parsed.entries[0].path, joined("晴天.mp3"));
        assert_eq!(parsed.entries[0].artist, "周杰伦");
        assert_eq!(parsed.entries[0].title, "晴天");
        assert_eq!(parsed.entries[0].duration, 269.0);

        assert_eq!(parsed.entries[1].path, joined(r"sub\song two.flac"));
        assert_eq!(parsed.entries[1].artist, "Someone");
        assert_eq!(parsed.entries[1].title, "Song, With Comma");
        assert_eq!(parsed.entries[1].duration, 12.5);

        assert_eq!(parsed.entries[2].path, parent_file("parent.wav"));
        assert_eq!(parsed.entries[2].artist, "");
        assert_eq!(parsed.entries[2].title, "Unknown Duration");
        assert_eq!(parsed.entries[2].duration, 0.0);

        assert_eq!(parsed.urls.len(), 2);
        assert_eq!(parsed.urls[0].url, "http://example.com/stream.mp3");
        assert_eq!(parsed.urls[0].title, "");
        assert_eq!(parsed.urls[0].duration, 0.0);
        assert_eq!(parsed.urls[1].url, "rtmp://example.com/live");
        assert_eq!(parsed.urls[1].artist, "Net Radio");
        assert_eq!(parsed.urls[1].title, "Live");
        assert_eq!(parsed.urls[1].duration, 30.0);

        assert_eq!(parsed.skipped.len(), 4);
        let reasons: Vec<&str> = parsed.skipped.iter().map(|s| s.reason.as_str()).collect();
        assert_eq!(
            reasons,
            vec![
                "UNSUPPORTED_PATH",
                "UNSUPPORTED_PATH",
                "NOT_AUDIO",
                "NOT_AUDIO"
            ]
        );
        assert_eq!(parsed.skipped[2].value, "cover.jpg");
        assert_eq!(parsed.skipped[3].value, r"C:\Users\Public\Music");
    }

    #[test]
    fn m3u_supports_quotes_bom_attributes_and_missing_titles() {
        let text = "\u{feff}#EXTM3U\n#EXTINF : 200 tvg-id=\"x\" group-title=\"y\", Plain Title\n\"a b.mp3\"\n'c d.mp3'\n#EXTVLCOPT:network-caching=100\n#EXTINF:7,No Comma Title Is Here\nmid.mp3\n#EXTINF:abc,Bad Duration\nno_duration_token.mp3\n#EXTINF:5\n";
        let parsed = m3u(text);
        assert_eq!(parsed.entries.len(), 4);
        assert_eq!(parsed.entries[0].path, joined("a b.mp3"));
        assert_eq!(parsed.entries[0].title, "Plain Title");
        assert_eq!(parsed.entries[0].artist, "");
        assert_eq!(parsed.entries[0].duration, 200.0);
        assert_eq!(parsed.entries[1].path, joined("c d.mp3"));
        assert_eq!(parsed.entries[1].title, "");
        assert_eq!(parsed.entries[1].duration, 0.0);
        assert_eq!(parsed.entries[2].path, joined("mid.mp3"));
        assert_eq!(parsed.entries[2].title, "No Comma Title Is Here");
        assert_eq!(parsed.entries[2].duration, 7.0);
        assert_eq!(parsed.entries[3].path, joined("no_duration_token.mp3"));
        assert_eq!(parsed.entries[3].title, "Bad Duration");
        assert_eq!(parsed.entries[3].duration, 0.0);
    }

    #[test]
    fn m3u_title_without_spaced_separator_stays_title() {
        let parsed =
            m3u("#EXTINF:9,Rock-n-Roll\nx.mp3\n#EXTINF:9, - \ny.mp3\n#EXTINF:9,A - \nz.mp3\n");
        assert_eq!(parsed.entries[0].title, "Rock-n-Roll");
        assert_eq!(parsed.entries[0].artist, "");
        assert_eq!(parsed.entries[1].artist, "");
        assert_eq!(parsed.entries[1].title, "-");
        assert_eq!(parsed.entries[2].artist, "");
        assert_eq!(parsed.entries[2].title, "A -");
    }

    #[test]
    fn m3u_absolute_paths_are_kept_and_normalized() {
        let entry = abs_audio("song.mp3");
        let text = format!(
            "#EXTM3U\n{}\n{}\n",
            entry,
            joined(&rel("../../Audio/song.mp3"))
        );
        let parsed = m3u(&text);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].path, entry);
        assert_eq!(parsed.entries[1].path, entry);
    }

    // ---- file:// ----

    #[test]
    fn resolves_file_urls_in_m3u() {
        let text = "#EXTM3U\n#EXTINF:10,Artist - Title\nfile:///C:/Music/a%20b.mp3\nfile://localhost/C:/Music/c.mp3\nfile://server/share/net.mp3\n";
        if cfg!(windows) {
            let parsed = m3u(text);
            assert_eq!(parsed.entries.len(), 2);
            assert_eq!(parsed.entries[0].path, r"C:\Music\a b.mp3");
            assert_eq!(parsed.entries[1].path, r"C:\Music\c.mp3");
            assert_eq!(parsed.entries[0].title, "Title");
            assert_eq!(parsed.entries[0].artist, "Artist");
            assert_eq!(parsed.skipped.len(), 1);
            assert_eq!(
                parsed.skipped[0].reason,
                PlaylistSkipReason::UnsupportedPath
            );
        }
    }

    #[test]
    fn file_url_to_path_decodes_local_forms() {
        assert_eq!(
            file_url_to_path("file:///home/me/a%20b.mp3").as_deref(),
            Some("/home/me/a b.mp3")
        );
        assert_eq!(file_url_to_path("not-a-url"), None);
        assert_eq!(file_url_to_path("file://"), None);
        if cfg!(windows) {
            assert_eq!(
                file_url_to_path("file:///C:/%E5%91%A8%E6%9D%B0%E4%BC%A6/%E6%99%B4%E5%A4%A9.mp3")
                    .as_deref(),
                Some(r"C:/周杰伦/晴天.mp3")
            );
            assert_eq!(
                file_url_to_path("file://localhost/D:/x/y.flac").as_deref(),
                Some("D:/x/y.flac")
            );
            assert_eq!(
                file_url_to_path("file://server/share/a.mp3").as_deref(),
                Some("//server/share/a.mp3")
            );
            assert_eq!(
                file_url_to_path("file:C:/a.mp3").as_deref(),
                Some("C:/a.mp3")
            );
            assert_eq!(
                file_url_to_path("file:C:/a+b.mp3").as_deref(),
                Some("C:/a+b.mp3")
            );
            assert_eq!(
                file_url_to_path("file:///C:/bad%ZZ.mp3").as_deref(),
                Some("C:/bad%ZZ.mp3")
            );
        }
    }

    // ---- PLS ----

    #[test]
    fn parses_pls_with_lengths_urls_and_ordering() {
        let text = [
            "[playlist]",
            "NumberOfEntries=4",
            "Version=2",
            "File2=second.mp3",
            "Title2=Artist Two - Second",
            "Length2=123",
            "File1=\"first song.flac\"",
            "Title1=Plain First",
            "Length1=-1",
            "FILE3=http://example.com/a.mp3",
            "title3=Radio - Stream",
            "Length3=45.5",
            "File4=notes.txt",
            "; comment without equals",
            "garbage line",
            "Title10=orphan title",
            "File10=",
        ]
        .join("\r\n");
        let parsed = parse_playlist_text(&text, PlaylistFormat::Pls, BASE);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].path, joined("first song.flac"));
        assert_eq!(parsed.entries[0].title, "Plain First");
        assert_eq!(parsed.entries[0].duration, 0.0);
        assert_eq!(parsed.entries[1].path, joined("second.mp3"));
        assert_eq!(parsed.entries[1].artist, "Artist Two");
        assert_eq!(parsed.entries[1].title, "Second");
        assert_eq!(parsed.entries[1].duration, 123.0);

        assert_eq!(parsed.urls.len(), 1);
        assert_eq!(parsed.urls[0].url, "http://example.com/a.mp3");
        assert_eq!(parsed.urls[0].artist, "Radio");
        assert_eq!(parsed.urls[0].title, "Stream");
        assert_eq!(parsed.urls[0].duration, 45.5);

        assert_eq!(parsed.skipped.len(), 1);
        assert_eq!(parsed.skipped[0].reason, PlaylistSkipReason::NotAudio);
        assert_eq!(parsed.skipped[0].value, "notes.txt");
    }

    #[test]
    fn pls_respects_quotes_unc_and_file_urls() {
        let text =
            "File1='quoted.mp3'\nFile2=\\\\server\\share\\x.mp3\nFile3=file:///C:/Music/z.mp3\n";
        let parsed = parse_playlist_text(text, PlaylistFormat::Pls, BASE);
        if cfg!(windows) {
            assert_eq!(parsed.entries.len(), 2);
            assert_eq!(parsed.entries[0].path, joined("quoted.mp3"));
            assert_eq!(parsed.entries[1].path, r"C:\Music\z.mp3");
        } else {
            assert_eq!(parsed.entries[0].path, joined("quoted.mp3"));
        }
        assert_eq!(parsed.skipped.len(), 1);
        assert_eq!(
            parsed.skipped[0].reason,
            PlaylistSkipReason::UnsupportedPath
        );
    }

    // ---- 路径解析 ----

    #[test]
    fn resolve_entry_path_handles_relative_dotdot_and_empty() {
        assert_eq!(
            resolve_entry_path(BASE, "a.mp3").as_deref(),
            Some(joined("a.mp3").as_str())
        );
        assert_eq!(
            resolve_entry_path(BASE, &rel("sub/../b.mp3")).as_deref(),
            Some(joined("b.mp3").as_str())
        );
        let top = resolve_entry_path(BASE, &rel("../../../../top.mp3")).unwrap();
        assert!(top.ends_with("top.mp3"));
        assert!(!top.contains(".."));
        assert!(resolve_entry_path(BASE, "   ").is_none());
        assert!(resolve_entry_path("", "a.mp3").is_none());
        assert_eq!(
            resolve_entry_path(BASE, "\"quoted.mp3\"").as_deref(),
            Some(joined("quoted.mp3").as_str())
        );
    }

    #[test]
    fn resolve_entry_path_does_not_escape_root() {
        let result = resolve_entry_path(BASE, &rel("../../../../../../../x.mp3")).unwrap();
        assert!(result.ends_with(r"x.mp3") || result.ends_with("/x.mp3"));
        assert!(!result.contains(".."));
    }

    // ---- 导出 ----

    #[test]
    fn serializes_m3u_with_bom_crlf_and_extinf() {
        let entries = vec![
            M3uExportEntry {
                path: abs_audio("晴天.mp3"),
                name: "晴天".to_string(),
                artist: "周杰伦".to_string(),
                duration: 269.6,
            },
            M3uExportEntry {
                path: String::new(),
                name: "在线歌曲".to_string(),
                artist: "某人".to_string(),
                duration: 10.0,
            },
            M3uExportEntry {
                path: "http://example.com/x.mp3".to_string(),
                name: "网络地址".to_string(),
                artist: String::new(),
                duration: 10.0,
            },
            M3uExportEntry {
                path: abs_audio("no_title.mp3"),
                name: "   ".to_string(),
                artist: String::new(),
                duration: f64::NAN,
            },
            M3uExportEntry {
                path: abs_audio("multi\nline.mp3"),
                name: "A\r\nB".to_string(),
                artist: "C\tD".to_string(),
                duration: 0.4,
            },
        ];
        let bytes = serialize_m3u_bytes(&entries);
        assert!(
            bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "必须以 UTF-8 BOM 开头"
        );
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        assert!(text.starts_with("#EXTM3U\r\n"));
        assert!(text.ends_with("\r\n"));
        assert!(
            !text.replace("\r\n", "").contains(['\n', '\r']),
            "只能是 CRLF 行尾"
        );
        let expected = format!(
            "#EXTM3U\r\n#EXTINF:270,周杰伦 - 晴天\r\n{}\r\n# 在线歌曲 - 某人\r\n# 网络地址\r\n#EXTINF:-1,no_title.mp3\r\n{}\r\n#EXTINF:0,C D - A  B\r\n{}\r\n",
            abs_audio("晴天.mp3"),
            abs_audio("no_title.mp3"),
            abs_audio("multi line.mp3")
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn export_round_trips_through_parser() {
        let original = vec![
            M3uExportEntry {
                path: abs_audio("a.mp3"),
                name: "晴天".to_string(),
                artist: "周杰伦".to_string(),
                duration: 269.6,
            },
            M3uExportEntry {
                path: abs_audio("b.flac"),
                name: "Only Title".to_string(),
                artist: String::new(),
                duration: 10.0,
            },
            M3uExportEntry {
                path: abs_audio("c.wav"),
                name: String::new(),
                artist: String::new(),
                duration: f64::NAN,
            },
        ];
        let bytes = serialize_m3u_bytes(&original);
        let decoded = decode_playlist_bytes(&bytes);
        assert_eq!(decoded.encoding, "utf-8");
        assert!(decoded.had_bom);
        assert_eq!(decoded.text, serialize_m3u(&original), "BOM 只出现在字节层");
        let parsed = parse_playlist_text(&decoded.text, PlaylistFormat::M3u, BASE);
        assert_eq!(parsed.entries.len(), 3);
        assert_eq!(parsed.entries[0].path, abs_audio("a.mp3"));
        assert_eq!(parsed.entries[0].artist, "周杰伦");
        assert_eq!(parsed.entries[0].title, "晴天");
        assert_eq!(parsed.entries[0].duration, 270.0);
        assert_eq!(parsed.entries[1].path, abs_audio("b.flac"));
        assert_eq!(parsed.entries[1].artist, "");
        assert_eq!(parsed.entries[1].title, "Only Title");
        assert_eq!(parsed.entries[2].path, abs_audio("c.wav"));
        assert_eq!(parsed.entries[2].artist, "");
        assert_eq!(parsed.entries[2].title, "c.wav");
        assert_eq!(parsed.entries[2].duration, 0.0);
        assert!(parsed.urls.is_empty());
        assert!(parsed.skipped.is_empty());
    }

    #[test]
    fn export_truncates_long_fields_and_handles_empty_input() {
        let long_name = "字".repeat(MAX_EXPORT_TITLE_CHARS + 20);
        let entries = vec![M3uExportEntry {
            path: abs_audio("long.mp3"),
            name: long_name,
            artist: String::new(),
            duration: -5.0,
        }];
        let text = serialize_m3u(&entries);
        let extinf = text.lines().nth(1).unwrap();
        assert!(extinf.starts_with("#EXTINF:-1,"));
        assert_eq!(
            extinf.chars().count(),
            "#EXTINF:-1,".chars().count() + MAX_EXPORT_TITLE_CHARS
        );
        assert_eq!(serialize_m3u(&[]), "#EXTM3U\r\n");
        assert_eq!(
            serialize_m3u_bytes(&[]),
            b"\xEF\xBB\xBF#EXTM3U\r\n".to_vec()
        );
    }
}
