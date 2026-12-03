//! A minimal, safe wrapper around the parts of NVAPI needed to read and write
//! NVIDIA's 3D settings (the "Driver Settings" / DRS database).

pub mod api;
pub mod display;
pub mod drs;
pub mod ffi;

pub use api::{NvApi, NvError, Result};
pub use drs::{DrsSession, Profile, ProfileInfo, SettingKind, SettingView};

