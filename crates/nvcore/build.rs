//! Turns NVIDIA's `NvApiDriverSettings.h` into the setting table.
//!
//! The header is vendored (`header/NvApiDriverSettings.h`, MIT) because it is
//! the only place the driver's own key and display name for each setting id
//! exist. It is data, not code: nothing here compiles C, and the generated
//! table is plain Rust written into `OUT_DIR`.
//!
//! The table is identical on every PC. Which of those ids your driver actually
//! supports, and their current values, is only known at runtime.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let header = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("header/NvApiDriverSettings.h");
    println!("cargo:rerun-if-changed={}", header.display());

    let text = std::fs::read_to_string(&header)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", header.display()));

    // `#define <KEY>_STRING L"<display name>"`
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("#define ") else {
            continue;
        };
        let Some((key, value)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(key) = key.strip_suffix("_STRING") else {
            continue;
        };
        let value = value.trim();
        let Some(quoted) = value.strip_prefix("L\"") else {
            continue;
        };
        let Some(label) = quoted.strip_suffix('"') else {
            continue;
        };
        names.insert(key.to_string(), label.to_string());
    }

    // `<KEY>_ID = 0x...` inside `enum ESetting { ... }`
    let mut ids: BTreeMap<String, u32> = BTreeMap::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("enum ESetting") {
            inside = true;
            continue;
        }
        if inside && trimmed.starts_with('}') {
            inside = false;
            continue;
        }
        if !inside {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        let Some(key) = name.trim().strip_suffix("_ID") else {
            continue;
        };
        if let Some(id) = parse_int(value.trim().trim_end_matches(',')) {
            ids.insert(key.to_string(), id);
        }
    }

    let mut rows: Vec<(u32, String, String)> = ids
        .into_iter()
        .filter_map(|(key, id)| {
            let name = names.get(&key)?.clone();
            Some((id, key, name))
        })
        .collect();
    rows.sort_by_key(|row| row.0);

    let mut out = String::new();
    out.push_str(
        "/// Key, id and display name of one DRS setting.\n\
         pub struct SettingMeta {\n\
         \x20   pub id: u32,\n\
         \x20   pub key: &'static str,\n\
         \x20   pub name: &'static str,\n\
         }\n\n\
         pub static SETTINGS: &[SettingMeta] = &[\n",
    );
    for (id, key, name) in &rows {
        writeln!(
            out,
            "    SettingMeta {{ id: 0x{id:08X}, key: \"{key}\", name: \"{}\" }},",
            escape(name)
        )
        .unwrap();
    }
    out.push_str("];\n");

    let dest = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"))
        .join("driver_settings.rs");
    std::fs::write(&dest, out).expect("write driver_settings.rs");
}

fn parse_int(text: &str) -> Option<u32> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

