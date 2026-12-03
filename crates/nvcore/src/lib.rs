//! A minimal, safe wrapper around the parts of NVAPI needed to read and write
//! NVIDIA's 3D settings (the "Driver Settings" / DRS database).

pub mod api;
pub mod display;
pub mod driver_settings {
    // Generated from header/NvApiDriverSettings.h at build time.
    include!(concat!(env!("OUT_DIR"), "/driver_settings.rs"));
}
pub mod drs;
pub mod ffi;

pub use api::{NvApi, NvError, Result};
pub use drs::{DrsSession, Profile, ProfileInfo, SettingKind, SettingView};


pub use driver_settings::{SettingMeta, SETTINGS};

/// Display name of a DRS setting id, from NVIDIA's published header.
pub fn setting_name(id: u32) -> Option<&'static str> {
    SETTINGS
        .binary_search_by_key(&id, |meta| meta.id)
        .ok()
        .map(|index| SETTINGS[index].name)
}

/// Human-readable label for one accepted value of a setting, when NVIDIA's
/// header names it (AA_MODE_SELECTOR_OVERRIDE -> "Override").
pub fn value_label(id: u32, value: u32) -> Option<&'static str> {
    let meta = SETTINGS
        .binary_search_by_key(&id, |meta| meta.id)
        .ok()
        .map(|index| &SETTINGS[index])?;
    meta.values
        .iter()
        .find(|(candidate, _)| *candidate == value)
        .map(|(_, label)| *label)
}


