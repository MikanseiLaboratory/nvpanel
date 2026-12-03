# NV Panel

A fast, unofficial front end for NVIDIA's 3D settings and Windows display modes. Written in Rust with [gpui](https://gpui.rs); no C toolchain or bindgen in the build.

> Not affiliated with NVIDIA. NVIDIA and GeForce are trademarks of NVIDIA Corporation.

![Global 3D settings](docs/global.png)

## Features

- **3D settings** — read and write the driver's DRS database, globally or per program
- **Per-program profiles** — add an executable, edit only what it overrides
- **Display modes** — resolution and refresh rate, with a 15 second safety revert
- Dense table UI: setting name, driver key, id, inherited/overridden state, default, value
- Every driver call runs on a worker thread, so the UI never blocks
- Startup ~250 ms; profile scan ~150 ms

## Run

```powershell
cargo run -p nvpanel                      # the app
cargo run -p nvcore --bin probe           # read-only smoke test
cargo run -p nvcore --bin write_test      # write, reopen, verify, delete (own profile only)
cargo run -p nvcore --bin display_probe -- --roundtrip
```

Requires Windows, an NVIDIA driver, and Rust 1.100.1 (see `rust-toolchain.toml`; gpui-pre needs 1.100+). No administrator rights needed.

## How it works

- `nvcore` loads `nvapi64.dll` at runtime and resolves entry points through `nvapi_QueryInterface`. The function ids come from NVIDIA's MIT-licensed headers; structs are hand-written and pinned by `const` size assertions.
- `NvApiDriverSettings.h` (MIT) is vendored in `crates/nvcore/header/` and turned into a Rust table by `build.rs`, so setting names and keys cannot drift.
- Display modes use `EnumDisplaySettingsExW` / `ChangeDisplaySettingsExW` after a `CDS_TEST` validation; a refused mode changes nothing.

## Limitations

- Only the settings the driver actually exposes are listed (52 on an RTX 5060). Undocumented driver settings and overclocking are out of scope.
- Values are numeric. NVIDIA does not publish value labels, and inventing them risks misconfiguration.
- DisplayPort colour format / bit depth (what the control panel calls output colour format) is not implemented yet.
- Custom resolutions, Surround, HDR, G-Sync are not implemented.

## Licence

MIT or Apache-2.0, at your option. NVAPI headers are MIT; see `NOTICE.md`.
