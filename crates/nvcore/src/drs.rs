//! Safe-ish wrapper around the DRS (Driver Settings) API.
//!
//! DRS is what the NVIDIA control panel calls a "3D setting": a per-profile
//! set of key/value pairs that the driver consumes at process start. The
//! session holds an in-memory copy; nothing reaches the driver database until
//! `save()` is called, which makes "apply" and "revert" easy to implement.

use crate::api::{boxed_zeroed, NvApi, NvError, Result};
use crate::ffi::*;
use std::ffi::c_void;
use std::sync::Arc;

const SETTING_BATCH: usize = 64;
const APP_BATCH: usize = 16;

/// An opaque `NvDRSProfileHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile(pub *mut c_void);

#[derive(Clone, Debug)]
pub struct ProfileInfo {
    pub name: String,
    pub is_predefined: bool,
    pub num_apps: u32,
    pub num_settings: u32,
    pub gpu_support: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SettingKind {
    Dword,
    Binary,
    String,
    WString,
}

#[derive(Clone, Debug)]
pub struct SettingView {
    pub id: u32,
    pub name: String,
    pub kind: SettingKind,
    pub current: u32,
    pub predefined: u32,
    /// Which profile the value came from (0 = this profile, 1 = global, ...).
    pub location: u32,
    /// True when the profile overrides the driver default.
    pub modified: bool,
}

pub struct DrsSession {
    api: Arc<NvApi>,
    handle: *mut c_void,
    gpus: Vec<String>,
    driver: String,
}

impl DrsSession {
    pub fn open(api: Arc<NvApi>) -> Result<Self> {
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (api.drs_create_session)(&mut handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_CreateSession"));
        }
        let session = Self {
            gpus: api.gpu_names(),
            driver: api.driver_version_text(),
            api,
            handle,
        };
        let status = unsafe { (session.api.drs_load_settings)(session.handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_LoadSettings"));
        }
        Ok(session)
    }

    pub fn gpus(&self) -> &[String] {
        &self.gpus
    }

    pub fn driver(&self) -> &str {
        &self.driver
    }

    pub fn global_profile(&self) -> Result<Profile> {
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (self.api.drs_get_current_global_profile)(self.handle, &mut handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_GetCurrentGlobalProfile"));
        }
        Ok(Profile(handle))
    }

    pub fn base_profile(&self) -> Result<Profile> {
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (self.api.drs_get_base_profile)(self.handle, &mut handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_GetBaseProfile"));
        }
        Ok(Profile(handle))
    }

    pub fn num_profiles(&self) -> Result<u32> {
        // NvAPI_DRS_GetNumProfiles counts from 1; enumerating starts at 0.
        let mut count = 0u32;
        let status = unsafe { (self.api.drs_get_num_profiles)(self.handle, &mut count) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_GetNumProfiles"));
        }
        Ok(count)
    }

    /// Index 0 is the base profile, so callers usually start at 1.
    pub fn profile_at(&self, index: u32) -> Result<Option<Profile>> {
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (self.api.drs_enum_profiles)(self.handle, index, &mut handle) };
        match status {
            NVAPI_OK => Ok(Some(Profile(handle))),
            NVAPI_END_ENUMERATION => Ok(None),
            _ => Err(NvError::new(status, "NvAPI_DRS_EnumProfiles")),
        }
    }

    pub fn find_profile(&self, name: &str) -> Result<Option<Profile>> {
        let wide = to_wide_fixed(name);
        let mut handle = std::ptr::null_mut::<c_void>();
        let status =
            unsafe { (self.api.drs_find_profile_by_name)(self.handle, wide.as_ptr(), &mut handle) };
        match status {
            NVAPI_OK => Ok(Some(Profile(handle))),
            s if s == -115 || s == -163 || s == NVAPI_END_ENUMERATION => Ok(None),
            _ => Err(NvError::new(status, "NvAPI_DRS_FindProfileByName")),
        }
    }

    pub fn profile_info(&self, profile: Profile) -> Result<ProfileInfo> {
        let mut info = NvDrsProfile::ZERO;
        let status =
            unsafe { (self.api.drs_get_profile_info)(self.handle, profile.0, &mut info) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_GetProfileInfo"));
        }
        Ok(ProfileInfo {
            name: wide_to_string(&info.profile_name),
            is_predefined: info.is_predefined != 0,
            num_apps: info.num_of_apps,
            num_settings: info.num_of_settings,
            gpu_support: info.gpu_support,
        })
    }

    pub fn settings(&self, profile: Profile) -> Result<Vec<SettingView>> {
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            // The driver validates the `version` field of *every* element, so
            // the buffer must be initialized rather than left as garbage.
            let mut buf: Vec<NvDrsSetting> = Vec::new();
            buf.resize(SETTING_BATCH, NvDrsSetting::ZERO);
            let mut count = SETTING_BATCH as u32;
            let status = unsafe {
                (self.api.drs_enum_settings)(
                    self.handle,
                    profile.0,
                    index,
                    &mut count,
                    buf.as_mut_ptr(),
                )
            };
            if status == NVAPI_END_ENUMERATION {
                break;
            }
            if status != NVAPI_OK {
                return Err(NvError::new(status, "NvAPI_DRS_EnumSettings"));
            }
            if count == 0 {
                break;
            }
            for raw in buf.iter().take(count as usize) {
                // The driver emits duplicate rows and unnamed internal entries;
                // both are skipped the same way Nvidia Profile Inspector does.
                let name = wide_to_string(&raw.setting_name);
                if name.is_empty() {
                    continue;
                }
                out.push(SettingView {
                    id: raw.setting_id,
                    name,
                    kind: kind_of(raw.setting_type),
                    current: raw.current.dword(),
                    predefined: raw.predefined.dword(),
                    location: raw.setting_location,
                    modified: raw.is_current_predefined == 0,
                });
            }
            index += count;
        }
        // Duplicate ids exist in the driver DB (and a few ids collide across
        // value types). Keep the DWORD row, which is what the UI edits.
        out.sort_by_key(|s| (s.id, s.kind as u8));
        out.dedup_by_key(|s| s.id);
        out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        Ok(out)
    }

    pub fn applications(&self, profile: Profile) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let mut buf: Vec<NvDrsApplication> = Vec::new();
            buf.resize(APP_BATCH, NvDrsApplication::ZERO);
            let mut count = APP_BATCH as u32;
            let status = unsafe {
                (self.api.drs_enum_applications)(
                    self.handle,
                    profile.0,
                    index,
                    &mut count,
                    buf.as_mut_ptr(),
                )
            };
            if status == NVAPI_END_ENUMERATION {
                break;
            }
            if status != NVAPI_OK {
                return Err(NvError::new(status, "NvAPI_DRS_EnumApplications"));
            }
            if count == 0 {
                break;
            }
            for raw in buf.iter().take(count as usize) {
                let friendly = wide_to_string(&raw.user_friendly_name);
                let name = wide_to_string(&raw.app_name);
                out.push(if friendly.is_empty() { name } else { friendly });
            }
            index += count;
        }
        Ok(out)
    }

    /// Stage a DWORD value in the session. Call `save()` to commit.
    pub fn set_dword(&self, profile: Profile, setting_id: u32, value: u32) -> Result<()> {
        let mut setting = NvDrsSetting::ZERO;
        setting.setting_id = setting_id;
        setting.setting_type = SETTING_TYPE_DWORD;
        setting.current.set_dword(value);
        let status = unsafe { (self.api.drs_set_setting)(self.handle, profile.0, &setting) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_SetSetting"));
        }
        Ok(())
    }

    /// Drop a setting from the profile so the driver default applies again.
    pub fn reset_setting(&self, profile: Profile, setting_id: u32) -> Result<()> {
        let status = unsafe {
            (self.api.drs_restore_profile_default_setting)(self.handle, profile.0, setting_id)
        };
        if status != NVAPI_OK {
            return Err(NvError::new(
                status,
                "NvAPI_DRS_RestoreProfileDefaultSetting",
            ));
        }
        Ok(())
    }

    /// The list of legal values for a setting, straight from the driver.
    pub fn allowed_values(&self, setting_id: u32) -> Result<Vec<(String, u32)>> {
        let mut values = boxed_zeroed::<NvDrsSettingValues>();
        values.version = make_version(std::mem::size_of::<NvDrsSettingValues>(), 1);
        let mut count = SETTING_MAX_VALUES as u32;
        let status = unsafe {
            (self.api.drs_enum_available_setting_values)(
                setting_id,
                &mut count,
                &mut *values as *mut NvDrsSettingValues,
            )
        };
        if status != NVAPI_OK {
            return Err(NvError::new(
                status,
                "NvAPI_DRS_EnumAvailableSettingValues",
            ));
        }
        let mut out = Vec::new();
        for slot in values.values.iter().take(count as usize) {
            let raw = String::from_utf16_lossy(
                &slot
                    .raw
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&c| c != 0)
                    .collect::<Vec<_>>(),
            );
            out.push((raw, slot.dword()));
        }
        Ok(out)
    }

    /// Persist staged changes to the driver's profile database.
    pub fn save(&self) -> Result<()> {
        let status = unsafe { (self.api.drs_save_settings)(self.handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_SaveSettings"));
        }
        Ok(())
    }

    /// Dump every profile to a file that the NVIDIA control panel can import.
    pub fn export_to_file(&self, path: &str) -> Result<()> {
        let wide = to_wide_fixed(path);
        let status =
            unsafe { (self.api.drs_save_settings_to_file)(self.handle, wide.as_ptr()) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_SaveSettingsToFile"));
        }
        Ok(())
    }

    pub fn import_from_file(&self, path: &str) -> Result<()> {
        let wide = to_wide_fixed(path);
        let status =
            unsafe { (self.api.drs_load_settings_from_file)(self.handle, wide.as_ptr()) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_LoadSettingsFromFile"));
        }
        Ok(())
    }

    /// Every setting id the installed driver recognises.
    pub fn available_setting_ids(&self) -> Result<Vec<u32>> {
        let mut capacity = 512u32;
        loop {
            let mut buffer = vec![0u32; capacity as usize];
            let mut count = capacity;
            let status = unsafe {
                (self.api.drs_enum_available_setting_ids)(buffer.as_mut_ptr(), &mut count)
            };
            if status == NVAPI_OK {
                buffer.truncate(count as usize);
                return Ok(buffer);
            }
            if status != NVAPI_END_ENUMERATION || count <= capacity {
                return Err(NvError::new(status, "NvAPI_DRS_EnumAvailableSettingIds"));
            }
            capacity = count + 16;
        }
    }

    /// Setting name for an id, even when it is not present in a profile.
    pub fn setting_name(&self, setting_id: u32) -> Option<String> {
        let mut buf = [0u16; UNICODE_STRING_MAX];
        let status =
            unsafe { (self.api.drs_get_setting_name_from_id)(setting_id, buf.as_mut_ptr()) };
        if status != NVAPI_OK {
            return None;
        }
        Some(wide_to_string(&buf))
    }

    /// Read one setting as the driver resolves it for this profile.
    ///
    /// `setting_location` tells us where the value came from: 0 means the
    /// profile overrides it, anything else means it is inherited.
    pub fn get_setting(&self, profile: Profile, setting_id: u32) -> Result<SettingView> {
        let mut raw = NvDrsSetting::ZERO;
        let status = unsafe {
            (self.api.drs_get_setting)(self.handle, profile.0, setting_id, &mut raw)
        };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_GetSetting"));
        }
        Ok(SettingView {
            id: raw.setting_id,
            name: wide_to_string(&raw.setting_name),
            kind: kind_of(raw.setting_type),
            current: raw.current.dword(),
            predefined: raw.predefined.dword(),
            location: raw.setting_location,
            modified: raw.setting_location == 0,
        })
    }

    /// Create a user profile. Call `save()` to persist it.
    pub fn create_profile(&self, name: &str) -> Result<Profile> {
        let mut info = NvDrsProfile::ZERO;
        fill_wide(&mut info.profile_name, name);
        let mut handle = std::ptr::null_mut::<c_void>();
        let status = unsafe { (self.api.drs_create_profile)(self.handle, &info, &mut handle) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_CreateProfile"));
        }
        Ok(Profile(handle))
    }

    /// Find the profile that already owns an executable, if any.
    ///
    /// NVAPI allows an executable in one profile only, so this is how a
    /// "add this game" request resolves to an existing entry.
    pub fn find_application(&self, executable: &str) -> Result<Option<Profile>> {
        let wide = to_wide_fixed(executable);
        let mut profile = std::ptr::null_mut::<c_void>();
        let mut application = NvDrsApplication::ZERO;
        let status = unsafe {
            (self.api.drs_find_application_by_name)(
                self.handle,
                wide.as_ptr(),
                &mut profile,
                &mut application,
            )
        };
        match status {
            NVAPI_OK => Ok(Some(Profile(profile))),
            NVAPI_END_ENUMERATION => Ok(None),
            _ => Err(NvError::new(status, "NvAPI_DRS_FindApplicationByName")),
        }
    }

    /// Attach an executable to a profile.
    pub fn add_application(&self, profile: Profile, executable: &str) -> Result<()> {
        let mut app = NvDrsApplication::ZERO;
        fill_wide(&mut app.app_name, executable);
        let status =
            unsafe { (self.api.drs_create_application)(self.handle, profile.0, &app) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_CreateApplication"));
        }
        Ok(())
    }

    pub fn delete_profile(&self, profile: Profile) -> Result<()> {
        let status = unsafe { (self.api.drs_delete_profile)(self.handle, profile.0) };
        if status != NVAPI_OK {
            return Err(NvError::new(status, "NvAPI_DRS_DeleteProfile"));
        }
        Ok(())
    }
}

impl Drop for DrsSession {
    fn drop(&mut self) {
        unsafe {
            (self.api.drs_destroy_session)(self.handle);
        }
    }
}

fn kind_of(raw: u32) -> SettingKind {
    match raw {
        SETTING_TYPE_DWORD => SettingKind::Dword,
        SETTING_TYPE_BINARY => SettingKind::Binary,
        SETTING_TYPE_STRING => SettingKind::String,
        _ => SettingKind::WString,
    }
}

fn to_wide_fixed(s: &str) -> [u16; UNICODE_STRING_MAX] {
    let mut buf = [0u16; UNICODE_STRING_MAX];
    for (dst, src) in buf.iter_mut().zip(s.encode_utf16()) {
        *dst = src;
    }
    buf
}


fn fill_wide(dst: &mut [u16], value: &str) {
    for (slot, ch) in dst.iter_mut().zip(value.encode_utf16()) {
        *slot = ch;
    }
}




