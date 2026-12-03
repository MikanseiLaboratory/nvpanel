//! Hand-written mirrors of the NVAPI C structs.
//!
//! These are plain Rust `#[repr(C, packed(4))]` structs: no bindgen and no C
//! compiler are involved in the build. The layout is pinned by the `const`
//! assertions at the bottom, which recompute each size from the field list the
//! headers prescribe (`sizeof` arithmetic in pure Rust). A wrong field order or
//! a wrong constant therefore fails the build instead of corrupting memory
//! inside the driver at runtime.

#![allow(clippy::len_without_is_empty)]

pub type NvStatus = i32;

pub const NVAPI_OK: NvStatus = 0;
pub const NVAPI_END_ENUMERATION: NvStatus = -7;
pub const NVAPI_INCOMPATIBLE_STRUCT_VERSION: NvStatus = -9;
pub const NVAPI_NOT_SUPPORTED: NvStatus = -10;
pub const NVAPI_INVALID_USER_PRIVILEGE: NvStatus = -137;

pub const UNICODE_STRING_MAX: usize = 2048;
pub const SHORT_STRING_MAX: usize = 64;
pub const MAX_PHYSICAL_GPUS: usize = 64;
pub const BINARY_DATA_MAX: usize = 4096;
pub const SETTING_MAX_VALUES: usize = 100;

pub const SETTING_TYPE_DWORD: u32 = 0;
pub const SETTING_TYPE_BINARY: u32 = 1;
pub const SETTING_TYPE_STRING: u32 = 2;
pub const SETTING_TYPE_WSTRING: u32 = 3;

/// `MAKE_NVAPI_VERSION(typeName, ver)` from `nvapi_lite_common.h`.
pub const fn make_version(size: usize, ver: u32) -> u32 {
    size as u32 | (ver << 16)
}

/// The union that holds a setting value. In C this is a union of
/// `NvU32` / `NVDRS_BINARY_SETTING` / `NvAPI_UnicodeString` / `NvU64` / `NvF32`,
/// so the largest member (`NVDRS_BINARY_SETTING`, 4100 bytes) sets the size.
/// We keep it as one opaque blob and decode the DWORD field on demand.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ValueBlob {
    pub raw: [u8; 4 + BINARY_DATA_MAX],
}

impl ValueBlob {
    pub const ZERO: Self = Self {
        raw: [0; 4 + BINARY_DATA_MAX],
    };

    pub fn dword(&self) -> u32 {
        u32::from_le_bytes([self.raw[0], self.raw[1], self.raw[2], self.raw[3]])
    }

    pub fn set_dword(&mut self, value: u32) {
        self.raw[..4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn binary_length(&self) -> u32 {
        u32::from_le_bytes([self.raw[0], self.raw[1], self.raw[2], self.raw[3]])
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct NvDrsProfile {
    pub version: u32,
    pub profile_name: [u16; UNICODE_STRING_MAX],
    /// `NVDRS_GPU_SUPPORT`, a bitfield packed into one NvU32.
    pub gpu_support: u32,
    pub is_predefined: u32,
    pub num_of_apps: u32,
    pub num_of_settings: u32,
}

impl NvDrsProfile {
    pub const ZERO: Self = Self {
        version: make_version(4116, 1),
        profile_name: [0; UNICODE_STRING_MAX],
        gpu_support: 0,
        is_predefined: 0,
        num_of_apps: 0,
        num_of_settings: 0,
    };
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct NvDrsSetting {
    pub version: u32,
    pub setting_name: [u16; UNICODE_STRING_MAX],
    pub setting_id: u32,
    pub setting_type: u32,
    pub setting_location: u32,
    pub is_current_predefined: u32,
    pub is_predefined_valid: u32,
    pub predefined: ValueBlob,
    pub current: ValueBlob,
}

impl NvDrsSetting {
    pub const ZERO: Self = Self {
        version: make_version(12320, 1),
        setting_name: [0; UNICODE_STRING_MAX],
        setting_id: 0,
        setting_type: SETTING_TYPE_DWORD,
        setting_location: 0,
        is_current_predefined: 0,
        is_predefined_valid: 0,
        predefined: ValueBlob::ZERO,
        current: ValueBlob::ZERO,
    };
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct NvDrsSettingValues {
    pub version: u32,
    pub num_setting_values: u32,
    pub setting_type: u32,
    pub default_value: ValueBlob,
    pub values: [ValueBlob; SETTING_MAX_VALUES],
}

impl NvDrsSettingValues {
    pub const ZERO: Self = Self {
        version: make_version(414112, 1),
        num_setting_values: 0,
        setting_type: 0,
        default_value: ValueBlob::ZERO,
        values: [ValueBlob::ZERO; SETTING_MAX_VALUES],
    };
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct NvDrsApplication {
    pub version: u32,
    pub is_predefined: u32,
    pub app_name: [u16; UNICODE_STRING_MAX],
    pub user_friendly_name: [u16; UNICODE_STRING_MAX],
    pub launcher: [u16; UNICODE_STRING_MAX],
    pub file_in_folder: [u16; UNICODE_STRING_MAX],
    /// `isMetro:1`, `isCommandLine:1`, `reserved:30`.
    pub flags: u32,
    pub command_line: [u16; UNICODE_STRING_MAX],
}

impl NvDrsApplication {
    pub const ZERO: Self = Self {
        version: make_version(20492, 4),
        is_predefined: 0,
        app_name: [0; UNICODE_STRING_MAX],
        user_friendly_name: [0; UNICODE_STRING_MAX],
        launcher: [0; UNICODE_STRING_MAX],
        file_in_folder: [0; UNICODE_STRING_MAX],
        flags: 0,
        command_line: [0; UNICODE_STRING_MAX],
    };
}

/// Decode a NUL-terminated UTF-16 buffer coming back from the driver.
pub fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

// Layout arithmetic, derived from the field lists in NVIDIA's nvapi.h
// (MIT, https://github.com/NVIDIA/nvapi, see NOTICE.md).
// `NvAPI_UnicodeString` is `NvU16[2048]`, so every path/name field is 4096 bytes
// and the binary union member is `4 + 4096` bytes. Under `#pragma pack(4)` all
// members are 4-byte aligned, which is what `repr(C, packed(4))` reproduces.
const STRING: usize = UNICODE_STRING_MAX * 2; // 4096
const BLOB: usize = 4 + BINARY_DATA_MAX; // 4100

const PROFILE_SIZE: usize = 4 + STRING + 4 * 4;
const SETTING_SIZE: usize = 4 + STRING + 5 * 4 + 2 * BLOB;
const SETTING_VALUES_SIZE: usize = 4 + 4 + 4 + BLOB + SETTING_MAX_VALUES * BLOB;
const APPLICATION_SIZE: usize = 4 + 4 + 5 * STRING + 4;

const _: () = assert!(std::mem::size_of::<ValueBlob>() == BLOB);
const _: () = assert!(std::mem::size_of::<NvDrsProfile>() == PROFILE_SIZE);
const _: () = assert!(std::mem::size_of::<NvDrsSetting>() == SETTING_SIZE);
const _: () = assert!(std::mem::size_of::<NvDrsSettingValues>() == SETTING_VALUES_SIZE);
const _: () = assert!(std::mem::size_of::<NvDrsApplication>() == APPLICATION_SIZE);
const _: () = assert!(std::mem::offset_of!(NvDrsSetting, setting_name) == 4);
const _: () = assert!(std::mem::offset_of!(NvDrsSetting, setting_id) == 4 + STRING);
const _: () = assert!(
    std::mem::offset_of!(NvDrsSetting, predefined) == 4 + STRING + 5 * 4
);
const _: () = assert!(
    std::mem::offset_of!(NvDrsSetting, current) == 4 + STRING + 5 * 4 + BLOB
);
const _: () = assert!(
    std::mem::offset_of!(NvDrsSettingValues, values) == 4 + 4 + 4 + BLOB
);
const _: () = assert!(std::mem::offset_of!(NvDrsProfile, gpu_support) == 4 + STRING);
const _: () = assert!(
    std::mem::offset_of!(NvDrsApplication, command_line) == 4 + 4 + 4 * STRING + 4
);
