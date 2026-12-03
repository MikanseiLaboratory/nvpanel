//! Read-only smoke test: proves the FFI layer talks to the installed driver.
//! Run with `cargo run -p nvcore --bin probe`.

use nvcore::{DrsSession, NvApi};

fn main() {
    let api = match NvApi::open() {
        Ok(api) => api,
        Err(err) => {
            eprintln!("NVAPI unavailable: {err}");
            std::process::exit(1);
        }
    };

    println!("NVAPI interface : {}", api.interface_version());
    println!("Driver          : {}", api.driver_version_text());
    let gpus = api.gpu_names();
    for (index, gpu) in gpus.iter().enumerate() {
        println!("GPU {index}          : {gpu}");
    }

    let session = match DrsSession::open(api) {
        Ok(session) => session,
        Err(err) => {
            eprintln!("DRS session failed: {err}");
            std::process::exit(1);
        }
    };

    let profiles = session.num_profiles().unwrap_or(0);
    println!("\nprofiles in driver database: {profiles}");

    let global = session.global_profile().expect("global profile");
    let info = session.profile_info(global).expect("global profile info");
    println!(
        "\nglobal profile '{}': {} settings, {} apps",
        info.name, info.num_settings, info.num_apps
    );

    let settings = session.settings(global).expect("global settings");
    let mut unique = std::collections::BTreeSet::new();
    let mut per_location = std::collections::BTreeMap::new();
    for setting in &settings {
        unique.insert(setting.id);
        *per_location.entry(setting.location).or_insert(0) += 1;
    }
    println!(
        "\nenumerated {} entries, {} unique ids, locations {:?}",
        settings.len(),
        unique.len(),
        per_location
    );
    println!("\nfirst 15 global settings:");
    for setting in settings.iter().take(15) {
        println!(
            "  0x{:08X}  {:<44} kind={:?} loc={} current={} default={} predefined_valid={}",
            setting.id,
            setting.name,
            setting.kind,
            setting.location,
            setting.current,
            setting.predefined,
            setting.modified
        );
    }

    // Walk the profile table until a profile that has applications shows up;
    // that is what the "Program Settings" page in the control panel lists.
    println!("\nlooking for a profile with applications...");
    for index in 1..profiles.min(4000) {
        let Some(profile) = session.profile_at(index).ok().flatten() else {
            break;
        };
        let Ok(info) = session.profile_info(profile) else {
            continue;
        };
        if info.num_apps == 0 {
            continue;
        }
        let apps = session.applications(profile).unwrap_or_default();
        let settings = session.settings(profile).unwrap_or_default();
        println!(
            "  '{}' -> {} apps, {} settings, predefined={}",
            info.name,
            apps.len(),
            settings.len(),
            info.is_predefined
        );
        for app in apps.iter().take(5) {
            println!("      app: {app}");
        }
        for setting in settings.iter().take(5) {
            println!(
                "      set: {:<44} = {} (default {})",
                setting.name, setting.current, setting.predefined
            );
        }
        break;
    }

    println!("\nOK: the driver answered through our own FFI bindings.");
}
