//! End-to-end write test that never touches the user's own settings.
//!
//! It creates a throwaway profile, writes a setting, reopens the driver
//! database in a fresh session to prove the value persisted, then deletes the
//! profile again. Nothing the user configured is modified.

use nvcore::{DrsSession, NvApi};

const TEST_PROFILE: &str = "__nvpanel_write_test__";
const TEST_APP: &str = "nvpanel-write-test.exe";
const AA_MODE: u32 = 0x107E_FC5B; // "Antialiasing - Mode"

fn cleanup(session: &DrsSession) {
    if let Ok(Some(profile)) = session.find_profile(TEST_PROFILE) {
        let _ = session.delete_profile(profile);
        let _ = session.save();
    }
}

fn main() {
    // ---- phase 1: create and write ----
    {
        let api = NvApi::open().expect("nvapi");
        let session = DrsSession::open(api).expect("session");
        cleanup(&session);

        let profile = session.create_profile(TEST_PROFILE).expect("create profile");
        session
            .add_application(profile, TEST_APP)
            .expect("add application");
        session.set_dword(profile, AA_MODE, 1).expect("set setting");
        session.save().expect("save settings");
        println!("phase 1: wrote {AA_MODE:#010X} = 1 into '{TEST_PROFILE}'");
    }

    // ---- phase 2: reopen and verify ----
    {
        let api = NvApi::open().expect("nvapi");
        let session = DrsSession::open(api).expect("session");
        let profile = session
            .find_profile(TEST_PROFILE)
            .expect("find profile")
            .expect("profile should exist after save");
        let info = session.profile_info(profile).expect("profile info");
        let settings = session.settings(profile).expect("settings");
        let value = settings
            .iter()
            .find(|setting| setting.id == AA_MODE)
            .map(|setting| setting.current)
            .expect("setting should exist");
        println!(
            "phase 2: profile '{}' has {} apps, {} settings, value = {}",
            info.name, info.num_apps, settings.len(), value
        );
        assert_eq!(value, 1, "value did not persist");

        // Removing the override must put the profile back to inheriting.
        session.reset_setting(profile, AA_MODE).expect("reset setting");
        session.save().expect("save");
        let after = session.settings(profile).expect("settings");
        assert!(
            after.is_empty(),
            "reset left {} settings behind",
            after.len()
        );
        println!("phase 2b: reset to default removed the override");
    }

    // ---- phase 3: delete and verify ----
    {
        let api = NvApi::open().expect("nvapi");
        let session = DrsSession::open(api).expect("session");
        let profile = session
            .find_profile(TEST_PROFILE)
            .expect("find profile")
            .expect("profile should exist");
        session.delete_profile(profile).expect("delete profile");
        session.save().expect("save");
    }
    {
        let api = NvApi::open().expect("nvapi");
        let session = DrsSession::open(api).expect("session");
        let gone = session.find_profile(TEST_PROFILE).expect("find profile").is_none();
        assert!(gone, "profile should be gone");
        println!("phase 3: profile deleted, database is back to its original state");
    }

    println!("\nOK: write -> persist -> reopen -> verify -> delete all work.");
}


