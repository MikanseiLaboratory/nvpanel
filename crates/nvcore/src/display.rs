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

