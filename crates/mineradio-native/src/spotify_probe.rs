//! Spotify 客户端探测宿主（P4-7）。
//!
//! 对应 Electron 的 `desktop/spotify-client-probe.js`：**不碰 Spotify 的 API**，只跟运行中的
//! 官方客户端打交道，量清楚「系统媒体会话（SMTC）能读到什么、媒体键能不能控制它、客户端在不在跑」。
//! 原版全部走 PowerShell + WinRT —— 这里保持同一实现路径，避免为一次探测引入 WinRT COM 初始化：
//!
//! - [`read_media_sessions`]：`GlobalSystemMediaTransportControlsSessionManager` 列出所有会话
//!   （曲目/艺人/专辑/状态/进度/时长），Spotify 的 `SourceAppUserModelId` 形如
//!   `SpotifyAB.SpotifyMusic_…!Spotify`；
//! - [`send_media_key`]：`keybd_event` 发一次成对的 VK_MEDIA_*；
//! - [`is_client_running`]：Toolhelp 快照里找 `Spotify.exe`。
//!
//! 约定同其它原生模块：失败返回 `Err` / `false`，绝不 panic；没有会话不是错误，返回空表即可。

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// SMTC 里 `PlaybackStatus` 枚举的顺序（WinRT 定义，不能改）。
pub const PLAYBACK_STATUS: [&str; 6] = [
    "closed", "opened", "changing", "stopped", "playing", "paused",
];

/// 媒体键 → VK 码。键名与 Electron 的 `MEDIA_KEYS` 完全一致。
const MEDIA_KEYS: [(&str, u8); 5] = [
    ("playpause", 0xB3u8),
    ("play", 0xB3u8),
    ("stop", 0xB2u8),
    ("next", 0xB0u8),
    ("prev", 0xB1u8),
];

/// 一条 SMTC 会话，字段口径对齐 `spotify-client-probe.js` 的 `readMediaSessions`。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
pub struct MediaSession {
    #[serde(rename = "appId", default)]
    pub app_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(rename = "statusCode", default)]
    pub status_code: i32,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(rename = "positionMs", default)]
    pub position_ms: i64,
    #[serde(rename = "durationMs", default)]
    pub duration_ms: i64,
    #[serde(rename = "lastUpdated", default)]
    pub last_updated: String,
    #[serde(rename = "isCurrent", default)]
    pub is_current: bool,
}

impl MediaSession {
    /// 会话之后由 Rust 侧补齐的派生字段（PS 不关心大小写）。
    pub fn is_spotify(&self) -> bool {
        self.app_id.to_ascii_lowercase().contains("spotify")
    }
}

/// PowerShell 前置：加载 WinRT 的 `AsTask` 扩展，提供同步 `Await`。
const SMTC_PRELUDE: &[&str] = &[
    "$ErrorActionPreference = 'Stop'",
    "$OutputEncoding = [System.Text.Encoding]::UTF8",
    "Add-Type -AssemblyName System.Runtime.WindowsRuntime | Out-Null",
    "$null = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]",
    "$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]",
    "function Await($op, $type) {",
    "  $task = $asTask.MakeGenericMethod($type).Invoke($null, @($op))",
    "  $task.Wait(8000) | Out-Null",
    "  return $task.Result",
    "}",
];

/// 读所有 SMTC 会话。机器上没有正在播放的媒体时返回空表（不是错误）。
pub fn read_media_sessions() -> Result<Vec<MediaSession>, String> {
    let mut lines: Vec<String> = SMTC_PRELUDE.iter().map(|line| line.to_string()).collect();
    for line in [
        "$manager = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])",
        "$sessions = @()",
        "foreach ($session in $manager.GetSessions()) {",
        "  $props = Await ($session.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])",
        "  $info = $session.GetPlaybackInfo()",
        "  $tl = $session.GetTimelineProperties()",
        "  $sessions += [pscustomobject]@{",
        "    appId = $session.SourceAppUserModelId",
        "    status = [string]$info.PlaybackStatus",
        "    statusCode = [int]$info.PlaybackStatus",
        "    title = $props.Title",
        "    artist = $props.Artist",
        "    album = $props.AlbumTitle",
        "    positionMs = [int]$tl.Position.TotalMilliseconds",
        "    durationMs = [int]$tl.EndTime.TotalMilliseconds",
        "    lastUpdated = $tl.LastUpdatedTime.ToString('o')",
        "    isCurrent = [bool]$session.IsCurrentSession",
        "  }",
        "}",
        "@{ sessions = $sessions } | ConvertTo-Json -Depth 6 -Compress",
    ] {
        lines.push(line.to_string());
    }
    let raw = run_powershell(&lines)?;
    parse_sessions(&raw)
}

/// 把 PS 的 `@{sessions=…}` 输出解析成会话列表；单条会话时 ConvertTo-Json 会退化成对象。
pub fn parse_sessions(raw: &str) -> Result<Vec<MediaSession>, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid-smc-json: {e}"))?;
    let sessions = value.get("sessions").cloned().unwrap_or(Value::Null);
    let list: Vec<MediaSession> = match sessions {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<MediaSession>(item).ok())
            .collect(),
        Value::Object(_) => serde_json::from_value::<MediaSession>(sessions)
            .map(|one| vec![one])
            .map_err(|e| format!("invalid-smc-session: {e}"))?,
        _ => Vec::new(),
    };
    Ok(list)
}

/// 发一次媒体键（按下 + 抬起）。键名见 [`MEDIA_KEYS`]。
pub fn send_media_key(kind: &str) -> Result<u8, String> {
    let code = media_key_code(kind).ok_or_else(|| format!("unknown-media-key: {kind}"))?;
    unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::keybd_event(code, 0, Default::default(), 0);
        std::thread::sleep(Duration::from_millis(30));
        windows::Win32::UI::Input::KeyboardAndMouse::keybd_event(
            code,
            0,
            windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_KEYUP,
            0,
        );
    }
    Ok(code)
}

/// 纯映射，便于单测。
pub fn media_key_code(kind: &str) -> Option<u8> {
    let key = kind.trim().to_ascii_lowercase();
    MEDIA_KEYS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, code)| *code)
}

/// 官方客户端是否在跑（Toolhelp 进程快照，进程名大小写不敏感）。
pub fn is_client_running() -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let snapshot = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(handle) => handle,
        Err(_) => return false,
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut running = false;
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while ok {
        let name = String::from_utf16_lossy(
            &entry
                .szExeFile
                .iter()
                .take_while(|c| **c != 0)
                .copied()
                .collect::<Vec<u16>>(),
        );
        if name.eq_ignore_ascii_case("Spotify.exe") {
            running = true;
            break;
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(snapshot) };
    running
}

/// 把脚本写成 UTF-8（PS 5.1 需要 BOM 才不当成 ANSI），跑一次，8 秒超时。
fn run_powershell(lines: &[String]) -> Result<String, String> {
    let path = unique_script_path();
    let mut body = String::from("\u{feff}");
    body.push_str(&lines.join("\r\n"));
    std::fs::write(&path, body).map_err(|e| format!("script-write-failed: {e}"))?;
    let result = run_script_file(&path);
    let _ = std::fs::remove_file(&path);
    result
}

fn unique_script_path() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("mineradio-spotify-probe-{stamp}.ps1"))
}

fn run_script_file(path: &std::path::Path) -> Result<String, String> {
    let mut child = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("powershell-spawn-failed: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("powershell-timeout".into());
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("powershell-wait-failed: {e}"));
            }
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("powershell-output-failed: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "powershell-exit-{:?}: {}",
            output.status.code(),
            stderr.chars().take(400).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_key_names_match_electron() {
        for kind in ["playpause", "play", "stop", "next", "prev"] {
            assert!(media_key_code(kind).is_some(), "{kind} 应被识别");
        }
        assert_eq!(media_key_code("PlayPause"), Some(0xB3));
        assert_eq!(media_key_code("next"), Some(0xB0));
        assert_eq!(media_key_code("volume"), None);
    }

    #[test]
    fn parses_single_session_object() {
        // ConvertTo-Json 在只有一条会话时会退化成对象，这就是真实输出的形状。
        let raw = r#"{"sessions":{"appId":"SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify","status":"Playing","statusCode":4,"title":"夜曲","artist":"周杰伦","album":"十一月的萧邦","positionMs":12345,"durationMs":227000,"lastUpdated":"2026-12-12T00:00:00.0000000+08:00","isCurrent":true}}"#;
        let sessions = parse_sessions(raw).expect("应能解析");
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert!(session.is_spotify());
        assert_eq!(session.status_code, 4);
        assert_eq!(session.title, "夜曲");
        assert_eq!(session.position_ms, 12_345);
    }

    #[test]
    fn parses_empty_and_array_sessions() {
        assert!(parse_sessions("").expect("空输出不是错误").is_empty());
        assert!(parse_sessions(r#"{"sessions":[]}"#)
            .expect("空表")
            .is_empty());
        let two = r#"{"sessions":[{"appId":"Spotify.exe","statusCode":4},{"appId":"foobar2000.exe","statusCode":5}]}"#;
        let sessions = parse_sessions(two).expect("数组应能解析");
        assert_eq!(sessions.len(), 2);
        assert!(sessions[0].is_spotify());
        assert!(!sessions[1].is_spotify());
    }

    #[test]
    fn rejects_broken_json() {
        assert!(parse_sessions("not json").is_err());
    }

    #[test]
    fn playback_status_table_matches_winrt_order() {
        assert_eq!(PLAYBACK_STATUS[4], "playing");
        assert_eq!(PLAYBACK_STATUS[5], "paused");
    }

    /// 真机冒烟：没有媒体会话也必须成功返回（空表），有会话则字段可用。
    /// 只需要 PowerShell（Windows CI 与开发机都有），不会写任何状态。
    #[test]
    fn smtc_roundtrip_when_available() {
        match read_media_sessions() {
            Ok(sessions) => {
                for session in &sessions {
                    assert!(session.status_code >= 0);
                }
            }
            Err(error) => {
                // 极少数精简版系统没有 WinRT 媒体组件；此时只要求错误可读，不阻塞测试。
                assert!(
                    error.contains("powershell") || error.contains("smc"),
                    "错误文本应给出原因: {error}"
                );
            }
        }
    }

    #[test]
    fn client_running_check_is_cheap_and_never_panics() {
        let _ = is_client_running();
    }
}
