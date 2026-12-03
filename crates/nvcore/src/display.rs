//! Display mode enumeration and switching, in pure Rust.
//!
//! This only covers what the Windows control panel exposes: the list of modes
//! the driver already reports as supported, and switching between them. Custom
//! timings are deliberately out of scope.
//!
//! Mode changes are the one genuinely risky operation in this program, so the
//! caller is expected to hand back the previous mode after a short delay (the
//! app does this with a 12 second timer).

#[cfg(target_os = "windows")]
pub use windows_impl::*;

#[cfg(not(target_os = "windows"))]
mod windows_impl {
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub struct DisplayMode {
        pub width: u32,
        pub height: u32,
        pub refresh: u32,
    }

    #[derive(Clone, Debug)]
    pub struct DisplayInfo {
        pub device: String,
        pub label: String,
        pub primary: bool,
        pub current: Option<DisplayMode>,
        pub modes: Vec<DisplayMode>,
    }

    pub fn make_dpi_aware() {}

    /// Diagnostic: ask the OS to reload the mode stored in the registry.
    /// A null devmode exercises the API without any mode of our own, so a
    /// failure here means the process cannot change display modes at all.
    pub fn probe_reload() -> i32 {
        unsafe {
            ChangeDisplaySettingsExW(
                None,
                None,
                None,
                windows::Win32::Graphics::Gdi::CDS_UPDATEREGISTRY,
                None,
            )
            .0
        }
    }

    pub fn displays() -> Result<Vec<DisplayInfo>, String> {
        Err("display settings are only implemented on Windows".into())
    }

    pub fn apply(_device: &str, _mode: &DisplayMode) -> Result<(), String> {
        Err("display settings are only implemented on Windows".into())
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_MODE, EnumDisplayDevicesW, EnumDisplaySettingsExW, CDS_TEST,
        CDS_UPDATEREGISTRY, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT,
        DM_PELSWIDTH,
    };

    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub struct DisplayMode {
        pub width: u32,
        pub height: u32,
        pub refresh: u32,
    }

    impl DisplayMode {
        pub fn label(&self) -> String {
            format!("{} × {}  {} Hz", self.width, self.height, self.refresh)
        }
    }

    #[derive(Clone, Debug)]
    pub struct DisplayInfo {
        pub device: String,
        pub label: String,
        pub primary: bool,
        pub current: Option<DisplayMode>,
        pub modes: Vec<DisplayMode>,
    }

    /// Mode changes are rejected for DPI-virtualised processes, so every entry
    /// point (tests included) has to opt into per-monitor awareness first.
    pub fn make_dpi_aware() {
        use windows::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn wide_z(string: &str) -> Vec<u16> {
        string.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A zeroed DEVMODE that is safe to hand to the display APIs.
    fn blank_devmode() -> DEVMODEW {
        DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        }
    }

    fn read_current(device: &str) -> Option<DEVMODEW> {
        let name = wide_z(device);
        let mut dev_mode = blank_devmode();
        let ok = unsafe {
            EnumDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut dev_mode,
                Default::default(),
            )
        };
        ok.as_bool().then_some(dev_mode)
    }

    fn mode_of(dev_mode: &DEVMODEW) -> DisplayMode {
        DisplayMode {
            width: dev_mode.dmPelsWidth,
            height: dev_mode.dmPelsHeight,
            refresh: dev_mode.dmDisplayFrequency,
        }
    }

    /// Build the DEVMODE for a requested mode from the live one, so position,
    /// orientation and colour depth stay exactly as they are.
    fn devmode_for(device: &str, mode: &DisplayMode) -> Result<DEVMODEW, String> {
        let mut dev_mode =
            read_current(device).ok_or_else(|| format!("{device} の現在の設定を取得できません"))?;
        dev_mode.dmPelsWidth = mode.width;
        dev_mode.dmPelsHeight = mode.height;
        dev_mode.dmDisplayFrequency = mode.refresh;
        dev_mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        Ok(dev_mode)
    }

    /// Diagnostic: ask the OS to reload the mode stored in the registry.
    /// A null devmode exercises the API without any mode of our own, so a
    /// failure here means the process cannot change display modes at all.
    pub fn probe_reload() -> i32 {
        unsafe {
            ChangeDisplaySettingsExW(
                None,
                None,
                None,
                windows::Win32::Graphics::Gdi::CDS_UPDATEREGISTRY,
                None,
            )
            .0
        }
    }

    pub fn displays() -> Result<Vec<DisplayInfo>, String> {
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let mut device = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            let ok = unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0) };
            if !ok.as_bool() {
                break;
            }
            index += 1;

            // Bit 0 of StateFlags marks an attached, active adapter.
            if device.StateFlags.0 & 0x0001 == 0 {
                continue;
            }
            let primary = device.StateFlags.0 & 0x0004 != 0;
            let device_name = wide_to_string(&device.DeviceName);
            let adapter = wide_to_string(&device.DeviceString);

            let mut modes: Vec<DisplayMode> = Vec::new();
            let name = wide_z(&device_name);
            let mut mode_index = 0u32;
            loop {
                let mut dev_mode = blank_devmode();
                let ok = unsafe {
                    EnumDisplaySettingsExW(
                        PCWSTR(name.as_ptr()),
                        ENUM_DISPLAY_SETTINGS_MODE(mode_index),
                        &mut dev_mode,
                        Default::default(),
                    )
                };
                if !ok.as_bool() {
                    break;
                }
                mode_index += 1;
                let mode = mode_of(&dev_mode);
                if mode.width == 0 || mode.height == 0 || mode.refresh == 0 {
                    continue;
                }
                if !modes.contains(&mode) {
                    modes.push(mode);
                }
            }
            modes.sort_by(|a, b| (b.width, b.height, b.refresh).cmp(&(a.width, a.height, a.refresh)));

            out.push(DisplayInfo {
                device: device_name.clone(),
                label: format!(
                    "{} ({})",
                    device_name.trim_start_matches("\\\\.\\"),
                    if adapter.is_empty() { "display" } else { &adapter }
                ),
                primary,
                current: read_current(&device_name).map(|dev_mode| mode_of(&dev_mode)),
                modes,
            });
        }

        if out.is_empty() {
            return Err("ディスプレイが見つかりません".into());
        }
        Ok(out)
    }

    /// Check whether the driver would accept this mode, without switching.
    pub fn test_mode(device: &str, mode: &DisplayMode) -> Result<(), String> {
        let dev_mode = devmode_for(device, mode)?;
        let name = wide_z(device);
        let status = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&dev_mode),
                None,
                CDS_TEST,
                None,
            )
        };
        if status != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("このモードは使えません (code {})", status.0));
        }
        Ok(())
    }

    pub fn apply(device: &str, mode: &DisplayMode) -> Result<(), String> {
        test_mode(device, mode)?;
        let dev_mode = devmode_for(device, mode)?;
        let name = wide_z(device);
        let status = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&dev_mode),
                None,
                CDS_UPDATEREGISTRY,
                None,
            )
        };
        if status != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("モード変更が拒否されました (code {})", status.0));
        }
        Ok(())
    }
}


// ------------------------------------------------------------ colour ------

use crate::api::NvApi;
use crate::ffi::{make_version, NVAPI_OK};
use std::ffi::c_void;

/// `NV_DISPLAY_PORT_INFO_V1`: ten u32 fields plus one bitfield word.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NvDisplayPortInfo {
    pub version: u32,
    pub dpcd_ver: u32,
    pub max_link_rate: u32,
    pub max_lane_count: u32,
    pub cur_link_rate: u32,
    pub cur_lane_count: u32,
    pub color_format: u32,
    pub dynamic_range: u32,
    pub colorimetry: u32,
    pub bpc: u32,
    pub flags: u32,
}

const _: () = assert!(std::mem::size_of::<NvDisplayPortInfo>() == 44);

/// `NV_DISPLAY_PORT_CONFIG` version 2.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NvDisplayPortConfig {
    pub version: u32,
    pub link_rate: u32,
    pub lane_count: u32,
    pub color_format: u32,
    pub dynamic_range: u32,
    pub colorimetry: u32,
    pub bpc: u32,
    pub flags: u32,
}

const _: () = assert!(std::mem::size_of::<NvDisplayPortConfig>() == 32);

const BIT_IS_DP: u32 = 1 << 0;
const BIT_COLOR_CONTROL: u32 = 1 << 2;
const BIT_6BPC: u32 = 1 << 3;
const BIT_8BPC: u32 = 1 << 4;
const BIT_10BPC: u32 = 1 << 5;
const BIT_12BPC: u32 = 1 << 6;
const BIT_16BPC: u32 = 1 << 7;
const BIT_YCBCR420: u32 = 1 << 8;
const BIT_YCBCR422: u32 = 1 << 9;
const BIT_YCBCR444: u32 = 1 << 10;

/// What the display currently uses and what the driver says it accepts.
#[derive(Clone, Debug)]
pub struct ColorState {
    pub is_display_port: bool,
    pub editable: bool,
    pub color_format: u32,
    pub dynamic_range: u32,
    pub bpc: u32,
    pub formats: Vec<u32>,
    pub ranges: Vec<u32>,
    pub depths: Vec<u32>,
}

impl ColorState {
    pub fn format_label(value: u32) -> &'static str {
        match value {
            0 => "RGB",
            1 => "YCbCr422",
            2 => "YCbCr444",
            _ => "?",
        }
    }

    pub fn range_label(value: u32) -> &'static str {
        match value {
            0 => "Limited",
            1 => "Full",
            _ => "?",
        }
    }

    pub fn depth_label(value: u32) -> &'static str {
        match value {
            0 => "Default",
            1 => "6 bpc",
            2 => "8 bpc",
            3 => "10 bpc",
            4 => "12 bpc",
            5 => "16 bpc",
            _ => "?",
        }
    }
}

fn nv_display(api: &NvApi, device: &str) -> Result<(*mut c_void, u32), String> {
    for index in 0..16u32 {
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (api.enum_nvidia_display_handle)(index, &mut handle) };
        if status != NVAPI_OK {
            break;
        }
        let mut name = [0u8; 64];
        let status = unsafe { (api.get_associated_display_name)(handle, name.as_mut_ptr()) };
        if status != NVAPI_OK {
            continue;
        }
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        if String::from_utf8_lossy(&name[..end]) != device {
            continue;
        }
        let mut output_id = 0u32;
        let status = unsafe { (api.get_associated_display_output_id)(handle, &mut output_id) };
        if status != NVAPI_OK {
            return Err("ディスプレイの出力IDを取得できません".into());
        }
        return Ok((handle, output_id));
    }
    Err(format!("{device} に対応するNVIDIAディスプレイが見つかりません"))
}

pub fn color_state(api: &NvApi, device: &str) -> Result<ColorState, String> {
    let (handle, output_id) = nv_display(api, device)?;
    let mut info = NvDisplayPortInfo {
        version: make_version(std::mem::size_of::<NvDisplayPortInfo>(), 1),
        ..Default::default()
    };
    let status = unsafe { (api.get_display_port_info)(handle, output_id, &mut info) };
    if status != NVAPI_OK {
        return Err(format!("色情報を取得できません (NVAPI {status})"));
    }
    let flags = info.flags;
    let mut formats = Vec::new();
    if flags & BIT_YCBCR420 != 0 {
        formats.push(1);
    }
    formats.push(0);
    if flags & BIT_YCBCR422 != 0 {
        formats.push(1);
    }
    if flags & BIT_YCBCR444 != 0 {
        formats.push(2);
    }
    formats.sort_unstable();
    formats.dedup();

    let mut depths = Vec::new();
    for (bit, value) in [
        (BIT_6BPC, 1),
        (BIT_8BPC, 2),
        (BIT_10BPC, 3),
        (BIT_12BPC, 4),
        (BIT_16BPC, 5),
    ] {
        if flags & bit != 0 {
            depths.push(value);
        }
    }

    Ok(ColorState {
        is_display_port: flags & BIT_IS_DP != 0,
        editable: flags & BIT_COLOR_CONTROL != 0,
        color_format: info.color_format,
        dynamic_range: info.dynamic_range,
        bpc: info.bpc,
        formats,
        ranges: vec![0, 1],
        depths,
    })
}

pub fn set_color(
    api: &NvApi,
    device: &str,
    color_format: u32,
    dynamic_range: u32,
    bpc: u32,
) -> Result<(), String> {
    let (handle, output_id) = nv_display(api, device)?;
    let mut info = NvDisplayPortInfo {
        version: make_version(std::mem::size_of::<NvDisplayPortInfo>(), 1),
        ..Default::default()
    };
    let status = unsafe { (api.get_display_port_info)(handle, output_id, &mut info) };
    if status != NVAPI_OK {
        return Err(format!("現在の色設定を取得できません (NVAPI {status})"));
    }
    if info.flags & BIT_COLOR_CONTROL == 0 {
        return Err("このディスプレイは色形式の変更に対応していません".into());
    }

    // Keep the link exactly as it is; only the colour fields change.
    let config = NvDisplayPortConfig {
        version: make_version(std::mem::size_of::<NvDisplayPortConfig>(), 2),
        link_rate: info.cur_link_rate,
        lane_count: info.cur_lane_count,
        color_format,
        dynamic_range,
        colorimetry: info.colorimetry,
        bpc,
        flags: 0,
    };
    let status = unsafe { (api.set_display_port)(handle, output_id, &config) };
    if status != NVAPI_OK {
        return Err(format!("色設定が拒否されました (NVAPI {status})"));
    }
    Ok(())
}


