//! WASAPI 进程级静音。
//!
//! Wallpaper Engine 的三种壁纸（scene / web / video）音频路径并不一致：scene 包里的音频对象很少
//! 能用 `applyProperties` 的 `volume=0` 压住（Electron 自己也是先改 `scene.pkg` 里的
//! `scene.json`，再补一次属性下发）。为了做到「所有类型默认静音」，这里直接在 Windows 音频
//! 会话层把壁纸进程树（`wallpaper64.exe` / 其子进程）的会话全部 mute：
//!
//! - 枚举 render 设备 → `IAudioSessionManager2` → `IAudioSessionControl2::GetProcessId`
//!   → 命中目标进程树时 `ISimpleAudioVolume::SetMute(true)`；
//! - 进程树用 Toolhelp 快照算（壁纸引擎自己会再起子进程，例如 chromium 的音频线程宿主）。
//!
//! mute 是 per-session 的：壁纸新起音频会话时旧的 mute 不继承，所以调用方需要按秒重申，
//! 直到壁纸会话结束。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::Interface;

/// 壁纸进程族 PID 快照的缓存时长。
///
/// 静音巡逻在启动阶段每 20ms 调一次 `mute_wallpaper_audio`，稳态每 5s 重申一次；Toolhelp 全进程
/// 快照不必每次调用都建：200ms 内的重复调用复用最近一次结果，每次刷新只建 1 次快照。
/// 新派生的子进程最多晚 `WALLPAPER_PID_CACHE_TTL + 巡逻间隔` 被发现，仍远小于可感知的漏音窗口。
const WALLPAPER_PID_CACHE_TTL: Duration = Duration::from_millis(200);

struct WallpaperPidCache {
    built_at: Instant,
    pids: HashSet<u32>,
}

static WALLPAPER_PID_CACHE: OnceLock<Mutex<Option<WallpaperPidCache>>> = OnceLock::new();

fn pid_cache() -> &'static Mutex<Option<WallpaperPidCache>> {
    WALLPAPER_PID_CACHE.get_or_init(|| Mutex::new(None))
}

fn invalidate_wallpaper_pid_cache() {
    if let Some(cache) = WALLPAPER_PID_CACHE.get() {
        *cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// 静音巡逻用的带缓存进程族 PID：200ms 内直接返回上次结果，过期才重建快照。
fn cached_wallpaper_audio_pids() -> HashSet<u32> {
    let mut guard = pid_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    if let Some(cache) = guard.as_ref() {
        if now.duration_since(cache.built_at) < WALLPAPER_PID_CACHE_TTL {
            return cache.pids.clone();
        }
    }
    let pids = wallpaper_audio_pids_uncached();
    *guard = Some(WallpaperPidCache {
        built_at: now,
        pids: pids.clone(),
    });
    pids
}

/// 纯逻辑：在一个 `(pid, parentPid)` 表上求 `root` 的整棵进程树（含 root 自身）。
///
/// 单独拆出来是为了能在没有进程快照的环境里单测。
pub fn descendants_of(root: u32, pairs: &[(u32, u32)]) -> Vec<u32> {
    if root == 0 {
        return Vec::new();
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, parent) in pairs {
        if pid == 0 || parent == 0 || pid == parent {
            continue;
        }
        children.entry(parent).or_default().push(pid);
    }
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(root);
    seen.insert(root);
    let mut ordered = vec![root];
    while let Some(pid) = queue.pop_front() {
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if seen.insert(kid) {
                    ordered.push(kid);
                    queue.push_back(kid);
                }
            }
        }
    }
    ordered
}

/// 建一次 Toolhelp 全进程快照并对每个进程调用 `visit(pid, parent_pid, exe_name)`。
///
/// 巡逻路径经 200ms 进程族缓存后，每次刷新只建 1 次快照，在同一份快照上同时挑出壁纸根进程
/// 和建父子表。
fn for_each_process(mut visit: impl FnMut(u32, u32, &[u16])) {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut entries = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return;
    };
    unsafe {
        if Process32FirstW(snapshot, &mut entries).is_ok() {
            loop {
                visit(
                    entries.th32ProcessID,
                    entries.th32ParentProcessID,
                    &entries.szExeFile,
                );
                if Process32NextW(snapshot, &mut entries).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
}

/// UTF-16 镜像名（已截到 NUL）与全小写 ASCII 目标是否不区分大小写相等；不分配 String。
fn exe_name_matches(buffer: &[u16], target_lower: &str) -> bool {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    if end != target_lower.len() {
        return false;
    }
    buffer[..end]
        .iter()
        .zip(target_lower.bytes())
        .all(|(&unit, byte)| unit < 0x80 && (unit as u8).to_ascii_lowercase() == byte)
}

/// 镜像名是否属于 Wallpaper Engine 进程族（UTF-16 版本，不分配）。
fn exe_name_is_wallpaper(buffer: &[u16]) -> bool {
    WALLPAPER_IMAGE_NAMES
        .iter()
        .any(|name| exe_name_matches(buffer, name))
}

/// 按镜像名（如 `"wallpaper64.exe"`）列出正在跑的进程 PID；名字比较不区分大小写。
pub fn processes_named(image_name: &str) -> Vec<u32> {
    let target = image_name.to_ascii_lowercase();
    let mut found = Vec::new();
    for_each_process(|pid, _, name| {
        if exe_name_matches(name, &target) {
            found.push(pid);
        }
    });
    found
}

/// Wallpaper Engine 三类壁纸（scene / web / video）与 32/64 位版本的进程镜像名。
///
/// `openWallpaper` 由 `wallpaper64.exe` 控制进程派生实际播放窗口；发声的音频会话可能落在
/// 任一兄弟/子孙进程上，按「整个 WE 进程族」静音比只看场景窗口 PID 的后代稳得多
/// （用户复现：属性静音 10 秒后失效、新音频会话没被压住）。
pub const WALLPAPER_IMAGE_NAMES: &[&str] = &[
    "wallpaper64.exe",
    "wallpaper32.exe",
    "webwallpaper64.exe",
    "webwallpaper32.exe",
];

/// 当前所有 Wallpaper Engine 进程及其后代 PID 的并集（单次 Toolhelp 快照，始终现算）。
pub fn wallpaper_audio_pids() -> HashSet<u32> {
    wallpaper_audio_pids_uncached()
}

fn wallpaper_audio_pids_uncached() -> HashSet<u32> {
    let mut roots = Vec::new();
    let mut pairs = Vec::new();
    for_each_process(|pid, parent, name| {
        pairs.push((pid, parent));
        if exe_name_is_wallpaper(name) {
            roots.push(pid);
        }
    });
    let mut pids = HashSet::new();
    for root in roots {
        pids.extend(descendants_of(root, &pairs));
    }
    pids
}

/// 对整个 Wallpaper Engine 进程族（所有 wallpaper/webwallpaper 进程及其后代）静音；
/// 返回本次被置为 mute 的音频会话数。
///
/// 巡逻路径用 200ms 进程族缓存：`mute_wallpaper_audio` 被 20ms 循环调用时不会每次建快照。
/// 需要立即拿到最新进程表时用 [`wallpaper_audio_pids`]（始终现算）。
pub fn mute_wallpaper_audio() -> Result<usize, String> {
    let pids = cached_wallpaper_audio_pids();
    set_mute(&pids, true)
}

/// 解除整个 Wallpaper Engine 进程族里「当前处于 mute」的音频会话。
///
/// 停壁纸要立即恢复声音：这里绕过缓存现算一次，并清空缓存，下一次启动重新建快照。
pub fn unmute_wallpaper_audio() -> Result<usize, String> {
    invalidate_wallpaper_pid_cache();
    let pids = cached_wallpaper_audio_pids();
    let result = set_mute(&pids, false);
    invalidate_wallpaper_pid_cache();
    result
}

/// Toolhelp 快照 → `(pid, parentPid)` 表。
pub fn process_pairs() -> Vec<(u32, u32)> {
    let mut pairs = Vec::new();
    for_each_process(|pid, parent, _| pairs.push((pid, parent)));
    pairs
}

fn set_mute(pids: &HashSet<u32>, mute: bool) -> Result<usize, String> {
    if pids.is_empty() {
        return Ok(0);
    }
    let initialized = com_initialize();
    let result = set_mute_impl(pids, mute);
    if initialized {
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
    }
    result
}

fn com_initialize() -> bool {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    // 调用线程可能已经是 STA（Tauri/WebView2 相关），RPC_E_CHANGED_MODE 时就不重复初始化、
    // 也不在结束时 CoUninitialize。
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    !hr.is_err()
}

fn set_mute_impl(pids: &HashSet<u32>, mute: bool) -> Result<usize, String> {
    use windows::Win32::Media::Audio::{
        eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    let enumerator: IMMDeviceEnumerator = unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|error| format!("CoCreateInstance(MMDeviceEnumerator) 失败: {error}"))?
    };
    let devices = unsafe {
        enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(|error| format!("EnumAudioEndpoints 失败: {error}"))?
    };
    let device_count =
        unsafe { devices.GetCount() }.map_err(|error| format!("GetCount 失败: {error}"))?;
    let mut muted = 0usize;
    for index in 0..device_count {
        let Ok(device) = (unsafe { devices.Item(index) }) else {
            continue;
        };
        let Ok(manager) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
        else {
            continue;
        };
        let Ok(sessions) = (unsafe { manager.GetSessionEnumerator() }) else {
            continue;
        };
        let Ok(session_count) = (unsafe { sessions.GetCount() }) else {
            continue;
        };
        for session_index in 0..session_count {
            let Ok(control) = (unsafe { sessions.GetSession(session_index) }) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = (unsafe { control2.GetProcessId() }) else {
                continue;
            };
            if !pids.contains(&pid) {
                continue;
            }
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let currently_muted = unsafe { volume.GetMute() }
                .map(|value| value.as_bool())
                .unwrap_or(false);
            if mute {
                // 20ms 巡逻里绝大多数会话已经是 mute；只读 GetMute 确认，不重复 SetMute。
                // 仍计入返回值：调用方用 `> 0` 判断「当前确实有会话被压住」，计数语义与旧实现
                // （每次都再 SetMute(true) 并计数）保持一致。
                if currently_muted {
                    muted += 1;
                    continue;
                }
            } else if !currently_muted {
                // 解除静音时只碰「当前确实被 mute 的会话」，避免把用户自己手动的静音也改掉。
                continue;
            }
            if unsafe { volume.SetMute(mute, std::ptr::null()) }.is_ok() {
                muted += 1;
            }
        }
    }
    Ok(muted)
}

#[cfg(test)]
mod tests {
    use super::{descendants_of, exe_name_is_wallpaper, exe_name_matches, WALLPAPER_IMAGE_NAMES};

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn wallpaper_image_names_cover_scene_web_video_and_bits() {
        let listed = |name: &str| {
            WALLPAPER_IMAGE_NAMES
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(name))
        };
        assert!(listed("wallpaper64.exe"));
        assert!(listed("Wallpaper32.EXE"));
        assert!(listed("webwallpaper32.exe"));
        assert!(listed("webwallpaper64.exe"));
        assert!(!listed("wallpaper_engine.exe"));
        assert!(!listed("mineradio-desktop.exe"));
        assert!(!listed(""));
    }

    #[test]
    fn utf16_exe_name_matching_is_ascii_case_insensitive_without_allocation() {
        assert!(exe_name_matches(
            &wide("Wallpaper64.EXE"),
            "wallpaper64.exe"
        ));
        assert!(exe_name_matches(
            &wide("webwallpaper32.exe"),
            "webwallpaper32.exe"
        ));
        assert!(!exe_name_matches(
            &wide("wallpaper64.exe.bak"),
            "wallpaper64.exe"
        ));
        assert!(!exe_name_matches(&wide("wallpaper64"), "wallpaper64.exe"));
        assert!(!exe_name_matches(&wide(""), "wallpaper64.exe"));
        // 非 ASCII 的 UTF-16 单元不参与大小写折叠（壁纸镜像名全是 ASCII）。
        assert!(!exe_name_matches(&[0x6982, 0], "gao"));

        assert!(exe_name_is_wallpaper(&wide("Wallpaper32.EXE")));
        assert!(exe_name_is_wallpaper(&wide("webwallpaper64.exe")));
        assert!(!exe_name_is_wallpaper(&wide("wallpaper_engine.exe")));
        assert!(!exe_name_is_wallpaper(&wide("")));
    }

    #[test]
    fn tree_includes_root_and_grandchildren() {
        let pairs = [(100, 1), (101, 100), (102, 100), (103, 102), (200, 1)];
        let mut tree = descendants_of(100, &pairs);
        tree.sort_unstable();
        assert_eq!(tree, vec![100, 101, 102, 103]);
    }

    #[test]
    fn tree_handles_zero_and_cycles() {
        assert!(descendants_of(0, &[]).is_empty());
        let pairs = [(4, 3), (3, 4), (5, 3)];
        let mut tree = descendants_of(4, &pairs);
        tree.sort_unstable();
        assert_eq!(tree, vec![3, 4, 5]);
    }
}
