//! Halo PixelBar 的 HID 后端（P4-2.3）。
//!
//! Electron 版用 `node-hid`（hidapi）枚举 / 打开设备，在 `halo-lyric-sync.js` 里按
//! VID `0x2D99` / PID `0xA106` 过滤，优先选 usage page `0xFF14` / usage `1` 那个接口，
//! 按 64 字节原始报文写入。这里用 SetupAPI + HidD_* + WriteFile 做等价的三件事：
//!
//! 1. [`list_devices`]：枚举 HID 设备接口，读出 VID/PID、usage page/usage、产品名与路径；
//! 2. [`find_halo_device`]：按 Electron 的匹配顺序找音箱（先 usage，再 VID/PID）；
//! 3. [`HidDevice`]：打开路径，`write()` 直接把 64 字节报文写进设备（报文首字节就是
//!    HID 的 report id `0x2E`，与 node-hid 的 `device.write(packet)` 逐字节一致）。
//!
//! 全部失败都返回 `None` / `Err`，由 `p3::halo` 决定降级（找不到设备时如实返回
//! `[]` / `false`，不伪造连接态）。

use std::io;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
    HidD_GetProductString, HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};

/// EDIFIER 花再 Halo PixelBar 的 USB VID（`desktop/halo-lyric-sync.js`）。
pub const VENDOR_ID: u16 = 0x2D99;
/// 同一份 JS 里的 PID。
pub const PRODUCT_ID: u16 = 0xA106;
/// 控制接口的 usage page（0xFF14 是厂商自定义页）。
pub const USAGE_PAGE: u16 = 0xFF14;
/// 控制接口的 usage。
pub const USAGE: u16 = 1;

/// 一条 HID 设备接口。字段与 `node-hid` 枚举结果的子集同名（JS 只读这几个）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub product: String,
    pub path: String,
}

impl DeviceInfo {
    /// JS `findDevice()` 的「真的像这台音箱」判定：VID/PID 必须匹配。
    pub fn is_halo(&self) -> bool {
        self.vendor_id == VENDOR_ID && self.product_id == PRODUCT_ID
    }

    /// JS 的首选条件：usage page / usage 也对上。
    pub fn is_halo_control_interface(&self) -> bool {
        self.is_halo() && self.usage_page == USAGE_PAGE && self.usage == USAGE
    }

    /// 转成前端读的 JSON 形态（`listDevices()` 的返回结构）。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "vendorId": self.vendor_id,
            "productId": self.product_id,
            "usagePage": self.usage_page,
            "usage": self.usage,
            "product": self.product,
            "path": self.path,
        })
    }
}

/// 一条已打开的 HID 设备。Drop 时关闭句柄。
///
/// `Send` 是安全的：HANDLE 只是一个内核句柄值，WriteFile / CloseHandle 都是线程无关的，
/// `p3::halo` 把它放在 `Mutex<HaloState>` 里，命令线程与后台线程都可能写。
pub struct HidDevice {
    handle: HANDLE,
}

unsafe impl Send for HidDevice {}

impl HidDevice {
    /// 按设备路径打开（`CreateFileW`）。失败返回 `io::Error`，调用方当成「连接失败」。
    pub fn open(path: &str) -> io::Result<Self> {
        if path.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty HID device path",
            ));
        }
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map_err(|error| io::Error::other(format!("CreateFileW({path}): {error}")))?;
        if handle.is_invalid() {
            return Err(io::Error::other(format!(
                "CreateFileW({path}): invalid handle"
            )));
        }
        Ok(Self { handle })
    }

    /// 写一帧。Halo 的报文固定 64 字节，首字节是 report id `0x2E`。
    ///
    /// 返回实际写入的字节数；Windows 的 HID 写入要求整帧一次写完，短写按失败处理。
    pub fn write(&self, packet: &[u8]) -> io::Result<usize> {
        if packet.is_empty() {
            return Ok(0);
        }
        let mut written = 0u32;
        unsafe { WriteFile(self.handle, Some(packet), Some(&mut written), None) }
            .map_err(|error| io::Error::other(format!("WriteFile: {error}")))?;
        if (written as usize) < packet.len() {
            return Err(io::Error::other(format!(
                "short HID write: {written}/{} bytes",
                packet.len()
            )));
        }
        Ok(written as usize)
    }
}

impl Drop for HidDevice {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// 枚举当前机器上的 HID 设备接口。任何一步失败都跳过该设备，整体不报错。
///
/// 注意：一次枚举会把键盘、鼠标、触控板全列出来（实测 15+ 条），调用方要自己按
/// VID/PID 过滤 —— 与 JS 的注释一致。
pub fn list_devices() -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
        let dev_info = match SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, flags) {
            Ok(handle) => handle,
            Err(_) => return devices,
        };
        if dev_info.is_invalid() {
            return devices;
        }
        let mut index = 0u32;
        loop {
            let mut interface = SP_DEVICE_INTERFACE_DATA {
                cbSize: core::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                InterfaceClassGuid: GUID::zeroed(),
                Flags: 0,
                Reserved: 0,
            };
            if SetupDiEnumDeviceInterfaces(dev_info, None, &guid, index, &mut interface).is_err() {
                break;
            }
            index += 1;
            if let Some(info) = read_interface(&dev_info, &interface) {
                devices.push(info);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
    }
    devices
}

/// 按 JS `findDevice()` 的顺序找音箱：先 usage page/usage 精确匹配，再退回 VID/PID。
pub fn find_halo_device() -> Option<DeviceInfo> {
    let devices = list_devices();
    devices
        .iter()
        .find(|device| device.is_halo_control_interface())
        .or_else(|| devices.iter().find(|device| device.is_halo()))
        .cloned()
}

unsafe fn read_interface(
    dev_info: &HDEVINFO,
    interface: &SP_DEVICE_INTERFACE_DATA,
) -> Option<DeviceInfo> {
    // 第一次调用拿所需缓冲区大小（必然返回 ERROR_INSUFFICIENT_BUFFER）。
    let mut required = 0u32;
    let _ =
        SetupDiGetDeviceInterfaceDetailW(*dev_info, interface, None, 0, Some(&mut required), None);
    if required == 0 {
        return None;
    }
    let mut buffer = vec![0u8; required as usize];
    let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
    (*detail).cbSize = core::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    if SetupDiGetDeviceInterfaceDetailW(*dev_info, interface, Some(detail), required, None, None)
        .is_err()
    {
        return None;
    }
    let path_ptr = core::ptr::addr_of!((*detail).DevicePath) as *const u16;
    let mut length = 0usize;
    while unsafe { *path_ptr.add(length) } != 0 {
        length += 1;
    }
    if length == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(path_ptr, length) });

    // 打开只为了读属性；用完即关。
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = CreateFileW(
        PCWSTR(wide.as_ptr()),
        (GENERIC_READ | GENERIC_WRITE).0,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        None,
        OPEN_EXISTING,
        FILE_FLAGS_AND_ATTRIBUTES(0),
        None,
    )
    .ok()?;
    if handle.is_invalid() {
        return None;
    }

    let mut attributes = HIDD_ATTRIBUTES {
        Size: core::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
        VendorID: 0,
        ProductID: 0,
        VersionNumber: 0,
    };
    if !HidD_GetAttributes(handle, &mut attributes) {
        let _ = CloseHandle(handle);
        return None;
    }

    let mut product_buffer = [0u16; 128];
    let product = if HidD_GetProductString(
        handle,
        product_buffer.as_mut_ptr() as *mut core::ffi::c_void,
        (product_buffer.len() * 2) as u32,
    ) {
        let end = product_buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(product_buffer.len());
        String::from_utf16_lossy(&product_buffer[..end])
    } else {
        String::new()
    };

    let mut usage_page = 0u16;
    let mut usage = 0u16;
    let mut preparsed = PHIDP_PREPARSED_DATA(0);
    if HidD_GetPreparsedData(handle, &mut preparsed) && preparsed.0 != 0 {
        let mut caps = HIDP_CAPS::default();
        if HidP_GetCaps(preparsed, &mut caps).0 == 0 {
            usage_page = caps.UsagePage;
            usage = caps.Usage;
        }
        let _ = HidD_FreePreparsedData(preparsed);
    }
    let _ = CloseHandle(handle);

    Some(DeviceInfo {
        vendor_id: attributes.VendorID,
        product_id: attributes.ProductID,
        usage_page,
        usage,
        product,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_the_electron_reference() {
        assert_eq!(VENDOR_ID, 0x2D99);
        assert_eq!(PRODUCT_ID, 0xA106);
        assert_eq!(USAGE_PAGE, 0xFF14);
        assert_eq!(USAGE, 1);
    }

    #[test]
    fn matching_prefers_the_control_interface() {
        let info = DeviceInfo {
            vendor_id: VENDOR_ID,
            product_id: PRODUCT_ID,
            usage_page: USAGE_PAGE,
            usage: USAGE,
            product: "Halo PixelBar".into(),
            path: "\\\\?\\hid#vid_2d99&pid_a106".into(),
        };
        assert!(info.is_halo());
        assert!(info.is_halo_control_interface());
        let json = info.to_json();
        assert_eq!(json["vendorId"], VENDOR_ID);
        assert_eq!(json["usagePage"], USAGE_PAGE);
        assert_eq!(json["path"], info.path);

        let fallback = DeviceInfo {
            usage_page: 0,
            usage: 0,
            ..info
        };
        assert!(fallback.is_halo());
        assert!(!fallback.is_halo_control_interface());
    }

    #[test]
    fn enumeration_never_panics() {
        // 这台开发机可能没有音箱；枚举只要求「不 panic、不伪造设备」。
        let devices = list_devices();
        for device in &devices {
            assert!(
                device.path.starts_with("\\\\?\\"),
                "unexpected path: {}",
                device.path
            );
        }
    }

    #[test]
    fn open_rejects_bad_paths() {
        assert!(HidDevice::open("").is_err());
        assert!(HidDevice::open("\\\\?\\hid#does-not-exist").is_err());
    }
}
