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

use windows::core::Interface;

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

/// 对 `root_pid` 的整棵进程树按音频会话静音；返回被静音的会话数。
///
/// 失败时返回可读错误；调用方一般只记日志，不当作控制流（静音失败不应该让壁纸启动失败）。
pub fn mute_process_tree(root_pid: u32) -> Result<usize, String> {
    if root_pid == 0 {
        return Ok(0);
    }
    let pids: HashSet<u32> = process_tree(root_pid).into_iter().collect();
    mute_pids(&pids)
}

/// 恢复 `root_pid` 整棵进程树的会话静音状态；返回被解除静音的会话数。
///
/// 停壁纸时用：WE 的核心进程常驻，若它同时承载用户自己的壁纸/其它音频，mute 要还回去；
/// 新会话本来默认不继承 mute，这里只是把当前残留状态清掉。
pub fn unmute_process_tree(root_pid: u32) -> Result<usize, String> {
    if root_pid == 0 {
        return Ok(0);
    }
    let pids: HashSet<u32> = process_tree(root_pid).into_iter().collect();
    set_mute(&pids, false)
}

/// Toolhelp 快照 → 目标进程树 PID 列表。
pub fn process_tree(root_pid: u32) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut entries = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return vec![root_pid];
    };
    let mut pairs = Vec::new();
    unsafe {
        if Process32FirstW(snapshot, &mut entries).is_ok() {
            loop {
                pairs.push((entries.th32ProcessID, entries.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entries).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
    descendants_of(root_pid, &pairs)
}

/// 按镜像名（如 `"wallpaper64.exe"`）列出正在跑的进程 PID；名字比较不区分大小写。
pub fn processes_named(image_name: &str) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let target = image_name.to_ascii_lowercase();
    let mut entries = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    unsafe {
        if Process32FirstW(snapshot, &mut entries).is_ok() {
            loop {
                let name = wide_to_string(&entries.szExeFile);
                if name.to_ascii_lowercase() == target {
                    found.push(entries.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entries).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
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

/// 镜像名是否属于 Wallpaper Engine 进程族；纯逻辑，供单测。
pub fn image_name_is_wallpaper(image_name: &str) -> bool {
    WALLPAPER_IMAGE_NAMES
        .iter()
        .any(|name| image_name.eq_ignore_ascii_case(name))
}

/// 当前所有 Wallpaper Engine 进程及其后代 PID 的并集。
///
/// 每次现算（Toolhelp 快照极快），因为引擎会按壁纸类型/切换随时派生新的子进程。
pub fn wallpaper_audio_pids() -> HashSet<u32> {
    let roots: Vec<u32> = WALLPAPER_IMAGE_NAMES
        .iter()
        .flat_map(|name| processes_named(name))
        .collect();
    let pairs = process_pairs();
    let mut pids = HashSet::new();
    for root in roots {
        for pid in descendants_of(root, &pairs) {
            pids.insert(pid);
        }
    }
    pids
}

/// 对整个 Wallpaper Engine 进程族（所有 wallpaper/webwallpaper 进程及其后代）静音；
/// 返回本次被置为 mute 的音频会话数。
pub fn mute_wallpaper_audio() -> Result<usize, String> {
    let pids = wallpaper_audio_pids();
    set_mute(&pids, true)
}

/// 解除整个 Wallpaper Engine 进程族里「当前处于 mute」的音频会话。
pub fn unmute_wallpaper_audio() -> Result<usize, String> {
    let pids = wallpaper_audio_pids();
    set_mute(&pids, false)
}

/// 统计 Wallpaper Engine 进程族里当前处于 mute 的音频会话数（诊断/真机验证用）。
pub fn muted_wallpaper_audio_count() -> Result<usize, String> {
    let pids = wallpaper_audio_pids();
    let initialized = com_initialize();
    let result = count_muted_impl(&pids);
    if initialized {
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
    }
    result
}

/// Toolhelp 快照 → `(pid, parentPid)` 表。
fn process_pairs() -> Vec<(u32, u32)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut entries = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    unsafe {
        if Process32FirstW(snapshot, &mut entries).is_ok() {
            loop {
                pairs.push((entries.th32ProcessID, entries.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entries).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
    pairs
}

fn wide_to_string(buffer: &[u16; 260]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// 统计目标进程树里当前处于 mute 的音频会话数（真机验证/诊断用；需要能拿到设备会话）。
pub fn muted_session_count(root_pid: u32) -> Result<usize, String> {
    if root_pid == 0 {
        return Ok(0);
    }
    let pids: HashSet<u32> = process_tree(root_pid).into_iter().collect();
    let initialized = com_initialize();
    let result = count_muted_impl(&pids);
    if initialized {
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
    }
    result
}

fn count_muted_impl(pids: &HashSet<u32>) -> Result<usize, String> {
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
            if unsafe { volume.GetMute() }
                .map(|value| value.as_bool())
                .unwrap_or(false)
            {
                muted += 1;
            }
        }
    }
    Ok(muted)
}

fn mute_pids(pids: &HashSet<u32>) -> Result<usize, String> {
    set_mute(pids, true)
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
            // 解除静音时只碰「当前确实被 mute 的会话」，避免把用户自己手动的静音也改掉。
            if !mute
                && !unsafe { volume.GetMute() }
                    .map(|value| value.as_bool())
                    .unwrap_or(false)
            {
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
    use super::{descendants_of, image_name_is_wallpaper};

    #[test]
    fn wallpaper_image_names_cover_scene_web_video_and_bits() {
        assert!(image_name_is_wallpaper("wallpaper64.exe"));
        assert!(image_name_is_wallpaper("Wallpaper32.EXE"));
        assert!(image_name_is_wallpaper("webwallpaper32.exe"));
        assert!(image_name_is_wallpaper("webwallpaper64.exe"));
        assert!(!image_name_is_wallpaper("wallpaper_engine.exe"));
        assert!(!image_name_is_wallpaper("mineradio-desktop.exe"));
        assert!(!image_name_is_wallpaper(""));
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

    /// 真机验证：要求 Wallpaper Engine 壁纸正在放声音。
    /// `cargo test -p mineradio-native real_machine_ -- --ignored --nocapture`
    #[test]
    #[ignore = "真机：需要 wallpaper64.exe 正在运行"]
    fn real_machine_mutes_running_wallpaper_engine() {
        let pids = super::processes_named("wallpaper64.exe");
        assert!(!pids.is_empty(), "wallpaper64.exe 未运行");
        let mut before_total = 0usize;
        let mut after_total = 0usize;
        for root in &pids {
            let before = super::muted_session_count(*root).unwrap();
            let muted = super::mute_process_tree(*root).unwrap();
            let after = super::muted_session_count(*root).unwrap();
            eprintln!(
                "wallpaper64 pid={root} sessions_before={before} muted_now={muted} sessions_after={after}"
            );
            before_total += before;
            after_total += after;
        }
        if before_total == 0 && after_total == 0 {
            eprintln!("当前壁纸没有活跃音频会话，无法断言 mute 生效");
            return;
        }
        assert!(after_total >= 1, "进程树内没有会话处于 mute");
    }

    /// 只读探针：打印当前 wallpaper64 进程树的会话静音数（不改变状态）。
    /// `cargo test -p mineradio-native real_machine_reports -- --ignored --nocapture`
    #[test]
    #[ignore = "真机：需要 wallpaper64.exe 正在运行"]
    fn real_machine_reports_wallpaper_mute_state() {
        for pid in super::processes_named("wallpaper64.exe") {
            let muted = super::muted_session_count(pid).unwrap_or(usize::MAX);
            eprintln!("wallpaper64 pid={pid} muted_sessions={muted}");
        }
        for name in super::WALLPAPER_IMAGE_NAMES {
            for pid in super::processes_named(name) {
                let muted = super::muted_session_count(pid).unwrap_or(usize::MAX);
                eprintln!("{name} pid={pid} muted_sessions={muted}");
            }
        }
        eprintln!(
            "wallpaper_audio_pids={:?} muted_wallpaper_sessions={:?}",
            super::wallpaper_audio_pids(),
            super::muted_wallpaper_audio_count()
        );
    }
}
