//! Dynamic loader for `nvapi64.dll`.
//!
//! The DLL only exports `nvapi_QueryInterface`; every other entry point is
//! looked up by a 32-bit id. The ids below are copied from NVIDIA's
//! `nvapi_interface.h` (MIT, https://github.com/NVIDIA/nvapi, see NOTICE.md).

use crate::ffi::*;
use libloading::{Library, Symbol};
use std::ffi::c_void;
use std::sync::Arc;

type QiFn = unsafe extern "C" fn(u32) -> *mut c_void;

pub type FnInitialize = unsafe extern "C" fn() -> NvStatus;
pub type FnUnload = unsafe extern "C" fn() -> NvStatus;
pub type FnGetInterfaceVersion = unsafe extern "C" fn(*mut u8) -> NvStatus;
pub type FnGetDriverAndBranch = unsafe extern "C" fn(*mut u32, *mut u8) -> NvStatus;
pub type FnEnumPhysicalGPUs = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> NvStatus;
pub type FnGpuGetFullName = unsafe extern "C" fn(*mut c_void, *mut u8) -> NvStatus;

pub type FnDrsCreateSession = unsafe extern "C" fn(*mut *mut c_void) -> NvStatus;
pub type FnDrsDestroySession = unsafe extern "C" fn(*mut c_void) -> NvStatus;
pub type FnDrsLoadSettings = unsafe extern "C" fn(*mut c_void) -> NvStatus;
pub type FnDrsSaveSettings = unsafe extern "C" fn(*mut c_void) -> NvStatus;
pub type FnDrsGetCurrentGlobalProfile =
    unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> NvStatus;
pub type FnDrsGetBaseProfile = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> NvStatus;
pub type FnDrsGetNumProfiles = unsafe extern "C" fn(*mut c_void, *mut u32) -> NvStatus;
pub type FnDrsEnumProfiles =
    unsafe extern "C" fn(*mut c_void, u32, *mut *mut c_void) -> NvStatus;
pub type FnDrsGetProfileInfo =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut NvDrsProfile) -> NvStatus;
pub type FnDrsFindProfileByName =
    unsafe extern "C" fn(*mut c_void, *const u16, *mut *mut c_void) -> NvStatus;
pub type FnDrsEnumSettings = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *mut u32,
    *mut NvDrsSetting,
) -> NvStatus;
pub type FnDrsGetSetting =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut NvDrsSetting) -> NvStatus;
pub type FnDrsSetSetting =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *const NvDrsSetting) -> NvStatus;
pub type FnDrsEnumApplications =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut u32, *mut NvDrsApplication) -> NvStatus;
pub type FnDrsRestoreProfileDefaultSetting =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> NvStatus;
pub type FnEnumNvidiaDisplayHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> NvStatus;
pub type FnGetAssociatedDisplayName = unsafe extern "C" fn(*mut c_void, *mut u8) -> NvStatus;
pub type FnGetAssociatedDisplayOutputId = unsafe extern "C" fn(*mut c_void, *mut u32) -> NvStatus;
pub type FnGetDisplayPortInfo =
    unsafe extern "C" fn(*mut c_void, u32, *mut crate::display::NvDisplayPortInfo) -> NvStatus;
pub type FnSetDisplayPort =
    unsafe extern "C" fn(*mut c_void, u32, *const crate::display::NvDisplayPortConfig) -> NvStatus;
pub type FnDrsEnumAvailableSettingIds = unsafe extern "C" fn(*mut u32, *mut u32) -> NvStatus;
pub type FnDrsEnumAvailableSettingValues =
    unsafe extern "C" fn(u32, *mut u32, *mut NvDrsSettingValues) -> NvStatus;
pub type FnDrsGetSettingNameFromId = unsafe extern "C" fn(u32, *mut u16) -> NvStatus;
pub type FnDrsSaveSettingsToFile = unsafe extern "C" fn(*mut c_void, *const u16) -> NvStatus;
pub type FnDrsLoadSettingsFromFile = unsafe extern "C" fn(*mut c_void, *const u16) -> NvStatus;
pub type FnDrsCreateProfile =
    unsafe extern "C" fn(*mut c_void, *const NvDrsProfile, *mut *mut c_void) -> NvStatus;
pub type FnDrsDeleteProfile = unsafe extern "C" fn(*mut c_void, *mut c_void) -> NvStatus;
pub type FnDrsFindApplicationByName = unsafe extern "C" fn(
    *mut c_void,
    *const u16,
    *mut *mut c_void,
    *mut crate::ffi::NvDrsApplication,
) -> NvStatus;
pub type FnDrsCreateApplication =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *const NvDrsApplication) -> NvStatus;

#[derive(Debug, Clone)]
pub struct NvError {
    pub status: NvStatus,
    pub context: &'static str,
}

impl NvError {
    pub fn new(status: NvStatus, context: &'static str) -> Self {
        Self { status, context }
    }

    pub fn describe(&self) -> &'static str {
        match self.status {
            NVAPI_OK => "ok",
            NVAPI_END_ENUMERATION => "no more items",
            NVAPI_INCOMPATIBLE_STRUCT_VERSION => "struct version mismatch",
            NVAPI_NOT_SUPPORTED => "not supported by this driver",
            NVAPI_INVALID_USER_PRIVILEGE => "needs administrator privileges",
            -1 => "generic error",
            -2 => "invalid pointer",
            -3 => "invalid handle",
            -4 => "invalid argument",
            -5 => "already initialized",
            -6 => "not initialized",
            -8 => "invalid handle",
            -100 => "expected display handle",
            -104 => "invalid combination",
            -114 => "invalid profile",
            -115 => "profile not found",
            -116 => "profile name too long",
            -117 => "profile already exists",
            -120 => "unexpected profile",
            -121 => "profile settings not found",
            -122 => "invalid setting",
            -123 => "setting not found",
            -124 => "setting name too long",
            -125 => "setting already exists",
            -126 => "setting id not found",
            _ => "NVAPI error",
        }
    }
}

impl std::fmt::Display for NvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} failed: {} ({}, {})",
            self.context,
            self.describe(),
            self.status,
            format_status_hex(self.status)
        )
    }
}

fn format_status_hex(status: NvStatus) -> String {
    format!("0x{:08X}", status as u32)
}

impl std::error::Error for NvError {}

pub type Result<T> = std::result::Result<T, NvError>;

unsafe fn resolve<T: Copy>(qi: &QiFn, id: u32, context: &'static str) -> Result<T> {
    let ptr = qi(id);
    if ptr.is_null() {
        return Err(NvError::new(-1, context));
    }
    let mut out = std::mem::MaybeUninit::<T>::uninit();
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    std::ptr::copy_nonoverlapping(
        &ptr as *const *mut c_void as *const u8,
        out.as_mut_ptr() as *mut u8,
        std::mem::size_of::<T>(),
    );
    Ok(out.assume_init())
}

/// All NVAPI entry points the app uses, resolved once at startup.
pub struct NvApi {
    _lib: Library,
    pub initialize: FnInitialize,
    pub unload: FnUnload,
    pub get_interface_version: FnGetInterfaceVersion,
    pub get_driver_and_branch: FnGetDriverAndBranch,
    pub enum_physical_gpus: FnEnumPhysicalGPUs,
    pub gpu_get_full_name: FnGpuGetFullName,

    pub enum_nvidia_display_handle: FnEnumNvidiaDisplayHandle,
    pub get_associated_display_name: FnGetAssociatedDisplayName,
    pub get_associated_display_output_id: FnGetAssociatedDisplayOutputId,
    pub get_display_port_info: FnGetDisplayPortInfo,
    pub set_display_port: FnSetDisplayPort,

    pub drs_create_session: FnDrsCreateSession,
    pub drs_destroy_session: FnDrsDestroySession,
    pub drs_load_settings: FnDrsLoadSettings,
    pub drs_save_settings: FnDrsSaveSettings,
    pub drs_get_current_global_profile: FnDrsGetCurrentGlobalProfile,
    pub drs_get_base_profile: FnDrsGetBaseProfile,
    pub drs_get_num_profiles: FnDrsGetNumProfiles,
    pub drs_enum_profiles: FnDrsEnumProfiles,
    pub drs_get_profile_info: FnDrsGetProfileInfo,
    pub drs_find_profile_by_name: FnDrsFindProfileByName,
    pub drs_enum_settings: FnDrsEnumSettings,
    pub drs_get_setting: FnDrsGetSetting,
    pub drs_set_setting: FnDrsSetSetting,
    pub drs_enum_applications: FnDrsEnumApplications,
    pub drs_restore_profile_default_setting: FnDrsRestoreProfileDefaultSetting,
    pub drs_enum_available_setting_ids: FnDrsEnumAvailableSettingIds,
    pub drs_enum_available_setting_values: FnDrsEnumAvailableSettingValues,
    pub drs_get_setting_name_from_id: FnDrsGetSettingNameFromId,
    pub drs_save_settings_to_file: FnDrsSaveSettingsToFile,
    pub drs_load_settings_from_file: FnDrsLoadSettingsFromFile,
    pub drs_create_profile: FnDrsCreateProfile,
    pub drs_delete_profile: FnDrsDeleteProfile,
    pub drs_find_application_by_name: FnDrsFindApplicationByName,
    pub drs_create_application: FnDrsCreateApplication,
}

// Function pointers into the (thread-safe) driver library.
unsafe impl Send for NvApi {}
unsafe impl Sync for NvApi {}

impl NvApi {
    pub fn open() -> Result<Arc<Self>> {
        unsafe {
            let lib = Library::new("nvapi64.dll").map_err(|_| NvError::new(-1, "load nvapi64.dll"))?;
            let qi: Symbol<QiFn> = lib
                .get(b"nvapi_QueryInterface\0")
                .map_err(|_| NvError::new(-1, "find nvapi_QueryInterface"))?;
            let qi = *qi;

            let api = NvApi {
                initialize: resolve(&qi, 0x0150_e828, "NvAPI_Initialize")?,
                unload: resolve(&qi, 0xd22b_dd7e, "NvAPI_Unload")?,
                get_interface_version: resolve(
                    &qi,
                    0x0105_3fa5,
                    "NvAPI_GetInterfaceVersionString",
                )?,
                get_driver_and_branch: resolve(
                    &qi,
                    0x2926_aaad,
                    "NvAPI_SYS_GetDriverAndBranchVersion",
                )?,
                enum_physical_gpus: resolve(&qi, 0xe5ac_921f, "NvAPI_EnumPhysicalGPUs")?,
                gpu_get_full_name: resolve(&qi, 0xceee_8e9f, "NvAPI_GPU_GetFullName")?,

                enum_nvidia_display_handle: resolve(
                    &qi,
                    0x9abd_d40d,
                    "NvAPI_EnumNvidiaDisplayHandle",
                )?,
                get_associated_display_name: resolve(
                    &qi,
                    0x22a7_8b05,
                    "NvAPI_GetAssociatedNvidiaDisplayName",
                )?,
                get_associated_display_output_id: resolve(
                    &qi,
                    0xd995_937e,
                    "NvAPI_GetAssociatedDisplayOutputId",
                )?,
                get_display_port_info: resolve(
                    &qi,
                    0xc64f_f367,
                    "NvAPI_GetDisplayPortInfo",
                )?,
                set_display_port: resolve(&qi, 0xfa13_e65a, "NvAPI_SetDisplayPort")?,

                drs_create_session: resolve(&qi, 0x0694_d52e, "NvAPI_DRS_CreateSession")?,
                drs_destroy_session: resolve(&qi, 0xdad9_cff8, "NvAPI_DRS_DestroySession")?,
                drs_load_settings: resolve(&qi, 0x375d_bd6b, "NvAPI_DRS_LoadSettings")?,
                drs_save_settings: resolve(&qi, 0xfcbc_7e14, "NvAPI_DRS_SaveSettings")?,
                drs_get_current_global_profile: resolve(
                    &qi,
                    0x617b_ff9f,
                    "NvAPI_DRS_GetCurrentGlobalProfile",
                )?,
                drs_get_base_profile: resolve(&qi, 0xda84_66a0, "NvAPI_DRS_GetBaseProfile")?,
                drs_get_num_profiles: resolve(&qi, 0x1dae_4fbc, "NvAPI_DRS_GetNumProfiles")?,
                drs_enum_profiles: resolve(&qi, 0xbc37_1ee0, "NvAPI_DRS_EnumProfiles")?,
                drs_get_profile_info: resolve(&qi, 0x61cd_6fd6, "NvAPI_DRS_GetProfileInfo")?,
                drs_find_profile_by_name: resolve(
                    &qi,
                    0x7e4a_9a0b,
                    "NvAPI_DRS_FindProfileByName",
                )?,
                drs_enum_settings: resolve(&qi, 0xae30_39da, "NvAPI_DRS_EnumSettings")?,
                drs_get_setting: resolve(&qi, 0x73bf_8338, "NvAPI_DRS_GetSetting")?,
                drs_set_setting: resolve(&qi, 0x577d_d202, "NvAPI_DRS_SetSetting")?,
                drs_enum_applications: resolve(&qi, 0x7fa2_173a, "NvAPI_DRS_EnumApplications")?,
                drs_restore_profile_default_setting: resolve(
                    &qi,
                    0x53f0_381e,
                    "NvAPI_DRS_RestoreProfileDefaultSetting",
                )?,
                drs_enum_available_setting_ids: resolve(
                    &qi,
                    0xf020_614a,
                    "NvAPI_DRS_EnumAvailableSettingIds",
                )?,
                drs_enum_available_setting_values: resolve(
                    &qi,
                    0x2ec3_9f90,
                    "NvAPI_DRS_EnumAvailableSettingValues",
                )?,
                drs_get_setting_name_from_id: resolve(
                    &qi,
                    0xd61c_be6e,
                    "NvAPI_DRS_GetSettingNameFromId",
                )?,
                drs_save_settings_to_file: resolve(
                    &qi,
                    0x2be2_5df8,
                    "NvAPI_DRS_SaveSettingsToFile",
                )?,
                drs_load_settings_from_file: resolve(
                    &qi,
                    0xd3ed_e889,
                    "NvAPI_DRS_LoadSettingsFromFile",
                )?,
                drs_create_profile: resolve(&qi, 0xcc17_6068, "NvAPI_DRS_CreateProfile")?,
                drs_delete_profile: resolve(&qi, 0x1709_3206, "NvAPI_DRS_DeleteProfile")?,
                drs_find_application_by_name: resolve(
                    &qi,
                    0xeee5_66b2,
                    "NvAPI_DRS_FindApplicationByName",
                )?,
                drs_create_application: resolve(&qi, 0x4347_a9de, "NvAPI_DRS_CreateApplication")?,
                _lib: lib,
            };

            let status = (api.initialize)();
            if status != NVAPI_OK {
                return Err(NvError::new(status, "NvAPI_Initialize"));
            }
            Ok(Arc::new(api))
        }
    }

    pub fn interface_version(&self) -> String {
        let mut buf = [0u8; SHORT_STRING_MAX];
        let status = unsafe { (self.get_interface_version)(buf.as_mut_ptr()) };
        if status != NVAPI_OK {
            return String::from("unknown");
        }
        cstr(&buf)
    }

    /// Returns (windows driver version, branch string), e.g. (58197, "r580_00").
    pub fn driver_version(&self) -> (u32, String) {
        let mut version = 0u32;
        let mut branch = [0u8; SHORT_STRING_MAX];
        let status = unsafe { (self.get_driver_and_branch)(&mut version, branch.as_mut_ptr()) };
        if status != NVAPI_OK {
            return (0, String::from("unknown"));
        }
        (version, cstr(&branch))
    }

    pub fn gpu_names(&self) -> Vec<String> {
        let mut handles = [std::ptr::null_mut::<c_void>(); MAX_PHYSICAL_GPUS];
        let mut count = 0u32;
        let status = unsafe { (self.enum_physical_gpus)(handles.as_mut_ptr(), &mut count) };
        if status != NVAPI_OK {
            return Vec::new();
        }
        handles[..count as usize]
            .iter()
            .map(|handle| {
                let mut name = [0u8; SHORT_STRING_MAX];
                let status = unsafe { (self.gpu_get_full_name)(*handle, name.as_mut_ptr()) };
                if status == NVAPI_OK {
                    cstr(&name)
                } else {
                    String::from("unknown GPU")
                }
            })
            .collect()
    }

    pub fn driver_version_text(&self) -> String {
        let (version, branch) = self.driver_version();
        if version == 0 {
            return branch;
        }
        format!("{}.{:02} ({})", version / 100, version % 100, branch)
    }
}

impl Drop for NvApi {
    fn drop(&mut self) {
        unsafe {
            (self.unload)();
        }
    }
}

fn cstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).to_string()
}

/// Allocate an all-zero (thus valid) `T` without building it on the stack.
/// `NvDrsSettingValues` is 400 KB, which would be uncomfortably close to the
/// default stack size in a debug build.
pub fn boxed_zeroed<T: Copy>() -> Box<T> {
    unsafe {
        let layout = std::alloc::Layout::new::<T>();
        let ptr = std::alloc::alloc_zeroed(layout) as *mut T;
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Box::from_raw(ptr)
    }
}






