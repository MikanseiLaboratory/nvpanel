#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! NV Panel — a dense, keyboard-friendly front end for NVIDIA's 3D settings
//! (DRS) and for the display modes the NVIDIA control panel exposes.
//!
//! The layout follows the control panel's conventions: a category tree on the
//! left, a list/detail area on the right, fixed row heights, and a status bar
//! with the pending-change count at the bottom.
//!
//! Every NVAPI and Win32 call runs on a worker thread that owns the driver
//! session, so the UI thread only ever touches plain data.

use gpui::{
    AnyElement, App, Bounds, Context, Div, ElementId, FocusHandle, IntoElement, KeyDownEvent,
    Stateful, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, rgba, size,
    uniform_list,
};
use gpui_platform::application;
use nvcore::display::{self, DisplayInfo, DisplayMode};
use nvcore::{DrsSession, NvApi};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ theme ---

const BG_WIN: u32 = 0xf0f0f0;
const BG_PANE: u32 = 0xffffff;
const BG_SIDEBAR: u32 = 0xf7f7f7;
const BG_TOOLBAR: u32 = 0xfafafa;
const BORDER: u32 = 0xc9c9c9;
const BORDER_SOFT: u32 = 0xe6e6e6;
const TEXT: u32 = 0x1a1a1a;
const TEXT_DIM: u32 = 0x5f5f5f;
const TEXT_FAINT: u32 = 0x8c8c8c;
const SELECT_BG: u32 = 0xcce4f7;
const SELECT_TEXT: u32 = 0x10375c;
const HOVER: u32 = 0xeaf3fb;
const ACCENT: u32 = 0x76b900;
const OVERRIDE: u32 = 0x0f7b3f;
const WARN: u32 = 0xb35c00;
const BTN_BG: u32 = 0xe8e8e8;
const BTN_BORDER: u32 = 0xadadad;

const ROW_H: f32 = 24.;
const BAR_H: f32 = 32.;
const STATUS_H: f32 = 26.;
const SIDEBAR_W: f32 = 200.;
const FONT: f32 = 12.;
const FONT_SM: f32 = 11.;

/// Shown in the toolbar and the title bar, so a screenshot or a window list
/// says which build is running.
const VERSION: &str = env!("CARGO_PKG_VERSION");

const REVERT_SECONDS: u64 = 15;

// ---------------------------------------------------------------- worker ---

#[derive(Clone)]
struct ProfileRow {
    name: String,
    apps: u32,
}

#[derive(Clone)]
struct SettingRow {
    id: u32,
    name: String,
    /// NVIDIA's internal key for the setting (ANISO_MODE_LEVEL, ...), from
    /// the header-derived table. Empty when the id is not in that table.
    key: &'static str,
    current: u32,
    default: u32,
    options: Vec<u32>,
    /// True when the profile itself overrides the inherited value.
    overridden: bool,
}

struct Ready {
    gpu: String,
    driver: String,
    interface: String,
    total_profiles: u32,
    profiles: Vec<ProfileRow>,
    settings: Vec<SettingRow>,
    open_ms: u128,
    scan_ms: u128,
    settings_ms: u128,
}

enum Cmd {
    LoadGlobal,
    LoadProfile(String),
    Apply {
        profile: Option<String>,
        changes: Vec<(u32, u32)>,
    },
    Reset {
        profile: Option<String>,
        id: u32,
    },
    AddProgram(String),
    LoadDisplays,
    ApplyDisplay {
        device: String,
        mode: DisplayMode,
    },
    RevertDisplay {
        generation: u64,
    },
    RevertDisplayNow,
    KeepDisplay,
}

enum Ev {
    Ready(Box<Ready>),
    Settings(Vec<SettingRow>),
    Applied {
        ok: bool,
        message: String,
    },
    Programs {
        profiles: Vec<ProfileRow>,
        select: Option<String>,
        message: String,
    },
    Displays(Vec<DisplayInfo>, Vec<Option<nvcore::display::ColorState>>),
    DisplayApplied {
        mode: DisplayMode,
        generation: u64,
    },
    DisplayTick {
        generation: u64,
        remaining: u64,
    },
    /// Result of the "browse" file dialog; `None` means it was cancelled.
    PickedExe(Option<String>),
    DisplaySettled {
        kept: bool,
    },
}

fn collect_settings(session: &DrsSession, profile: Option<&str>) -> Result<Vec<SettingRow>, String> {
    let handle = resolve_profile(session, profile)?;

    // The base profile is the driver's full catalogue; every other profile only
    // stores the values it overrides, so the UI always starts from this list.
    let base = session.base_profile().map_err(|err| err.to_string())?;
    let catalogue = session.settings(base).map_err(|err| err.to_string())?;
    let is_program = profile.is_some();

    let mut rows = Vec::with_capacity(catalogue.len());
    for entry in catalogue {
        let setting = session.get_setting(handle, entry.id).unwrap_or(entry);
        let mut options: Vec<u32> = session
            .allowed_values(setting.id)
            .map(|values| {
                let mut out: Vec<u32> = values.into_iter().map(|(_, value)| value).collect();
                out.sort_unstable();
                out.dedup();
                out
            })
            .unwrap_or_default();
        if options.is_empty() || options.len() > 24 {
            options.clear();
        }
        rows.push(SettingRow {
            id: setting.id,
            name: setting.name,
            key: nvcore::driver_settings::SETTINGS
                .binary_search_by_key(&setting.id, |meta| meta.id)
                .ok()
                .map(|index| nvcore::driver_settings::SETTINGS[index].key)
                .unwrap_or(""),
            current: setting.current,
            default: setting.predefined,
            options,
            overridden: is_program && setting.location == 0,
        });
    }
    Ok(rows)
}

fn resolve_profile(session: &DrsSession, profile: Option<&str>) -> Result<nvcore::Profile, String> {
    match profile {
        None => session.global_profile().map_err(|err| err.to_string()),
        Some(name) => session
            .find_profile(name)
            .map_err(|err| err.to_string())?
            .ok_or_else(|| format!("プロファイル '{name}' が見つかりません")),
    }
}

fn collect_profiles(session: &DrsSession) -> Vec<ProfileRow> {
    let total = session.num_profiles().unwrap_or(0);
    let mut profiles = Vec::new();
    for index in 0..total.saturating_add(2) {
        let Ok(Some(profile)) = session.profile_at(index) else {
            break;
        };
        let Ok(info) = session.profile_info(profile) else {
            continue;
        };
        if info.num_apps > 0 {
            profiles.push(ProfileRow {
                name: info.name,
                apps: info.num_apps,
            });
        }
    }
    profiles
}

/// Create (or reuse) a profile for an executable and attach it.
fn add_program(session: &DrsSession, exe: &str) -> Result<String, String> {
    let trimmed = exe.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err("実行ファイル名を入力してください".into());
    }
    let file_name = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_string();

    // NVAPI allows an executable in one profile only, so reuse the profile
    // that already owns it rather than failing to attach a duplicate.
    if let Some(profile) = session
        .find_application(trimmed)
        .map_err(|err| err.to_string())?
    {
        let info = session.profile_info(profile).map_err(|err| err.to_string())?;
        return Ok(info.name);
    }

    if session
        .find_profile(&file_name)
        .map_err(|err| err.to_string())?
        .is_none()
    {
        let profile = session
            .create_profile(&file_name)
            .map_err(|err| err.to_string())?;
        session
            .add_application(profile, trimmed)
            .map_err(|err| format!("{err}（アプリの登録に失敗しました）"))?;
    }
    session.save().map_err(|err| err.to_string())?;
    Ok(file_name)
}

fn worker(
    cmd_rx: async_channel::Receiver<Cmd>,
    cmd_tx: async_channel::Sender<Cmd>,
    ev_tx: async_channel::Sender<Ev>,
) {
    let api = match NvApi::open() {
        Ok(api) => api,
        Err(err) => {
            let _ = ev_tx.send_blocking(Ev::Applied {
                ok: false,
                message: format!("NVAPI を初期化できません: {err}"),
            });
            return;
        }
    };

    let open_start = Instant::now();
    let session = match DrsSession::open(api.clone()) {
        Ok(session) => session,
        Err(err) => {
            let _ = ev_tx.send_blocking(Ev::Applied {
                ok: false,
                message: format!("DRS セッションを開けません: {err}"),
            });
            return;
        }
    };
    let open_ms = open_start.elapsed().as_millis();

    let scan_start = Instant::now();
    let total_profiles = session.num_profiles().unwrap_or(0);
    let profiles = collect_profiles(&session);
    let scan_ms = scan_start.elapsed().as_millis();

    let settings_start = Instant::now();
    let settings = match collect_settings(&session, None) {
        Ok(settings) => settings,
        Err(err) => {
            let _ = ev_tx.send_blocking(Ev::Applied { ok: false, message: err });
            return;
        }
    };
    let settings_ms = settings_start.elapsed().as_millis();

    let ready = Ready {
        gpu: session
            .gpus()
            .first()
            .cloned()
            .unwrap_or_else(|| "GPU 不明".into()),
        driver: session.driver().to_string(),
        interface: api.interface_version(),
        total_profiles,
        profiles,
        settings,
        open_ms,
        scan_ms,
        settings_ms,
    };
    if ev_tx.send_blocking(Ev::Ready(Box::new(ready))).is_err() {
        return;
    }

    let mut display_generation = 0u64;
    let mut pending_display: Option<(u64, String, DisplayMode)> = None;

    while let Ok(cmd) = cmd_rx.recv_blocking() {
        match cmd {
            Cmd::LoadGlobal => match collect_settings(&session, None) {
                Ok(rows) => {
                    let _ = ev_tx.send_blocking(Ev::Settings(rows));
                }
                Err(err) => {
                    let _ = ev_tx.send_blocking(Ev::Applied { ok: false, message: err });
                }
            },
            Cmd::LoadProfile(name) => match collect_settings(&session, Some(&name)) {
                Ok(rows) => {
                    let _ = ev_tx.send_blocking(Ev::Settings(rows));
                }
                Err(err) => {
                    let _ = ev_tx.send_blocking(Ev::Applied { ok: false, message: err });
                }
            },
            Cmd::Apply { profile, changes } => {
                let result = (|| -> Result<(), String> {
                    let handle = resolve_profile(&session, profile.as_deref())?;
                    for (id, value) in &changes {
                        session
                            .set_dword(handle, *id, *value)
                            .map_err(|err| err.to_string())?;
                    }
                    session.save().map_err(|err| err.to_string())
                })();
                let _ = ev_tx.send_blocking(Ev::Applied {
                    ok: result.is_ok(),
                    message: match &result {
                        Ok(()) => format!("{} 件の設定を適用しました", changes.len()),
                        Err(err) => err.clone(),
                    },
                });
            }
            Cmd::Reset { profile, id } => {
                let result = (|| -> Result<(), String> {
                    let handle = resolve_profile(&session, profile.as_deref())?;
                    session
                        .reset_setting(handle, id)
                        .map_err(|err| err.to_string())?;
                    session.save().map_err(|err| err.to_string())
                })();
                let _ = ev_tx.send_blocking(Ev::Applied {
                    ok: result.is_ok(),
                    message: match &result {
                        Ok(()) => "既定値に戻しました".into(),
                        Err(err) => err.clone(),
                    },
                });
            }
            Cmd::AddProgram(exe) => {
                let result = add_program(&session, &exe);
                let (message, select) = match result {
                    Ok(name) => (format!("'{name}' のプロファイルを追加しました"), Some(name)),
                    Err(err) => (err, None),
                };
                let _ = ev_tx.send_blocking(Ev::Programs {
                    profiles: collect_profiles(&session),
                    select,
                    message,
                });
            }
            Cmd::LoadDisplays => match display::displays() {
                Ok(list) => {
                    let colors = list
                        .iter()
                        .map(|item| display::color_state(&api, &item.device).ok())
                        .collect();
                    let _ = ev_tx.send_blocking(Ev::Displays(list, colors));
                }
                Err(err) => {
                    let _ = ev_tx.send_blocking(Ev::Applied { ok: false, message: err });
                }
            },
            Cmd::ApplyDisplay { device, mode } => {
                let previous = display::displays()
                    .ok()
                    .and_then(|list| list.into_iter().find(|item| item.device == device))
                    .and_then(|item| item.current);
                match display::apply(&device, &mode) {
                    Ok(()) => {
                        display_generation += 1;
                        let generation = display_generation;
                        if let Some(previous) = previous {
                            pending_display = Some((generation, device.clone(), previous));
                            let cmd = cmd_tx.clone();
                            let events = ev_tx.clone();
                            std::thread::spawn(move || {
                                for remaining in (0..REVERT_SECONDS).rev() {
                                    std::thread::sleep(Duration::from_secs(1));
                                    let _ = events.send_blocking(Ev::DisplayTick {
                                        generation,
                                        remaining,
                                    });
                                }
                                let _ = cmd.send_blocking(Cmd::RevertDisplay { generation });
                            });
                        }
                        let _ = ev_tx.send_blocking(Ev::DisplayApplied { mode, generation });
                    }
                    Err(err) => {
                        let _ = ev_tx.send_blocking(Ev::Applied { ok: false, message: err });
                    }
                }
            }
            Cmd::RevertDisplay { generation } => {
                if let Some((pending, device, previous)) = pending_display.take() {
                    if pending == generation {
                        let _ = display::apply(&device, &previous);
                        let _ = ev_tx.send_blocking(Ev::DisplaySettled { kept: false });
                    } else {
                        pending_display = Some((pending, device, previous));
                    }
                }
            }
            Cmd::RevertDisplayNow => {
                if let Some((_, device, previous)) = pending_display.take() {
                    let _ = display::apply(&device, &previous);
                    let _ = ev_tx.send_blocking(Ev::DisplaySettled { kept: false });
                }
            }
            Cmd::KeepDisplay => {
                pending_display = None;
                let _ = ev_tx.send_blocking(Ev::DisplaySettled { kept: true });
            }
        }
    }
}

// ------------------------------------------------------------------- ui ----

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Global,
    Program,
    Display,
}

struct Panel {
    cmd_tx: async_channel::Sender<Cmd>,
    ev_tx: async_channel::Sender<Ev>,
    ev_rx: async_channel::Receiver<Ev>,
    ready: Option<Ready>,
    fatal: Option<String>,
    status: String,
    busy: bool,

    page: Page,
    settings: Vec<SettingRow>,
    settings_loading: bool,
    pending: BTreeMap<u32, u32>,

    selected_program: Option<usize>,
    search: String,
    search_focus: FocusHandle,
    adding: bool,
    /// A file dialog is already open; ignore further clicks until it closes.
    browsing: bool,
    new_exe: String,
    add_focus: FocusHandle,

    displays: Vec<DisplayInfo>,
    colors: Vec<Option<nvcore::display::ColorState>>,
    display_index: usize,
    sel_resolution: Option<(u32, u32)>,
    sel_refresh: Option<u32>,
    armed: Option<DisplayMode>,
    armed_generation: u64,
    armed_remaining: u64,
    #[cfg(debug_assertions)]
    test_applied: bool,
    #[cfg(debug_assertions)]
    test_keep_after: Option<std::time::Instant>,
}

impl Panel {
    fn new(cx: &mut Context<Self>) -> Self {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let worker_tx = cmd_tx.clone();
        let worker_events = ev_tx.clone();
        std::thread::spawn(move || worker(cmd_rx, worker_tx, worker_events));
        let _ = cmd_tx.send_blocking(Cmd::LoadDisplays);
        let panel = Self {
            cmd_tx,
            ev_tx,
            ev_rx,
            ready: None,
            fatal: None,
            status: String::from("ドライバから読み込み中…"),
            busy: false,
            page: Page::Global,
            settings: Vec::new(),
            settings_loading: true,
            pending: BTreeMap::new(),
            selected_program: None,
            search: String::new(),
            search_focus: cx.focus_handle(),
            adding: false,
            browsing: false,
            new_exe: String::new(),
            add_focus: cx.focus_handle(),
            displays: Vec::new(),
            colors: Vec::new(),
            display_index: 0,
            sel_resolution: None,
            sel_refresh: None,
            armed: None,
            armed_generation: 0,
            armed_remaining: REVERT_SECONDS,
            #[cfg(debug_assertions)]
            test_applied: false,
            #[cfg(debug_assertions)]
            test_keep_after: None,
        };
        panel.listen(cx);
        #[cfg(debug_assertions)]
        {
            // Debug aid: NVPANEL_START_PAGE=display opens straight on a page,
            // which is handy for screenshots and manual checks.
            let mut panel = panel;
            match std::env::var("NVPANEL_START_PAGE").as_deref() {
                Ok("display") => panel.page = Page::Display,
                Ok("program") => panel.page = Page::Program,
                _ => {}
            }
            panel
        }
        #[cfg(not(debug_assertions))]
        panel
    }

    fn listen(&self, cx: &mut Context<Self>) {
        let rx = self.ev_rx.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let alive = this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_event(&mut self, event: Ev, cx: &mut Context<Self>) {
        match event {
            Ev::Ready(ready) => {
                self.settings = ready.settings.clone();
                self.settings_loading = false;
                self.status = format!(
                    "{} / プロファイル {} 件を {:.2} 秒で読み込みました",
                    ready.gpu,
                    ready.total_profiles,
                    (ready.open_ms + ready.scan_ms + ready.settings_ms) as f64 / 1000.0
                );
                self.ready = Some(*ready);
            }
            Ev::Settings(rows) => {
                self.settings = rows;
                self.settings_loading = false;
            }
            Ev::Applied { ok, message } => {
                self.busy = false;
                if ok {
                    self.pending.clear();
                    self.reload_settings();
                }
                if self.ready.is_none() {
                    self.fatal = Some(message.clone());
                }
                self.status = message;
            }
            Ev::Programs {
                profiles,
                select,
                message,
            } => {
                self.status = message;
                if let Some(ready) = &mut self.ready {
                    ready.profiles = profiles;
                }
                if let Some(name) = select {
                    if let Some(index) = self
                        .ready
                        .as_ref()
                        .and_then(|ready| ready.profiles.iter().position(|row| row.name == name))
                    {
                        self.selected_program = Some(index);
                        self.page = Page::Program;
                        self.pending.clear();
                        self.reload_settings();
                        self.adding = false;
                        self.new_exe.clear();
                    }
                }
            }
            Ev::Displays(list, colors) => {
                #[cfg(debug_assertions)]
                self.maybe_test_apply(&list);
                self.displays = list;
                self.colors = colors;
                if self.display_index >= self.displays.len() {
                    self.display_index = 0;
                }
                self.sync_display_selection();
            }
            Ev::DisplayApplied { mode, generation } => {
                self.armed = Some(mode.clone());
                self.armed_generation = generation;
                self.armed_remaining = REVERT_SECONDS;
                self.status = format!("{} に切り替えました", mode.label());
                let _ = self.cmd_tx.send_blocking(Cmd::LoadDisplays);
            }
            Ev::DisplayTick {
                generation,
                remaining,
            } => {
                if generation == self.armed_generation {
                    self.armed_remaining = remaining;
                }
                #[cfg(debug_assertions)]
                self.maybe_test_keep();
            }
            Ev::PickedExe(path) => {
                self.browsing = false;
                if let Some(path) = path {
                    self.new_exe = path;
                    self.adding = true;
                    self.status = "「追加」を押すとプロファイルを作成します".into();
                } else {
                    self.status = "ファイル選択をキャンセルしました".into();
                }
            }
            Ev::DisplaySettled { kept } => {
                self.armed = None;
                self.status = if kept {
                    "解像度の変更を確定しました".into()
                } else {
                    "解像度を元に戻しました".into()
                };
                let _ = self.cmd_tx.send_blocking(Cmd::LoadDisplays);
            }
        }
        cx.notify();
    }

    /// Debug-only driver for the display confirmation flow, so the 15 second
    /// revert and the keep path can be exercised without clicking.
    /// NVPANEL_TEST_APPLY=1600x900@60 applies a mode on startup and
    /// NVPANEL_TEST_KEEP=1 presses "keep" three seconds later.
    #[cfg(debug_assertions)]
    fn maybe_test_apply(&mut self, displays: &[DisplayInfo]) {
        if self.test_applied {
            return;
        }
        let Ok(spec) = std::env::var("NVPANEL_TEST_APPLY") else {
            return;
        };
        self.test_applied = true;
        let Some((size, hz)) = spec.split_once('@') else {
            return;
        };
        let Some((width, height)) = size.split_once('x') else {
            return;
        };
        let (Ok(width), Ok(height), Ok(refresh)) = (
            width.trim().parse::<u32>(),
            height.trim().parse::<u32>(),
            hz.trim().parse::<u32>(),
        ) else {
            return;
        };
        let Some(display) = displays.first() else {
            return;
        };
        if std::env::var("NVPANEL_TEST_KEEP").is_ok() {
            self.test_keep_after = Some(std::time::Instant::now() + Duration::from_secs(3));
        }
        let _ = self.cmd_tx.send_blocking(Cmd::ApplyDisplay {
            device: display.device.clone(),
            mode: DisplayMode {
                width,
                height,
                refresh,
            },
        });
    }

    #[cfg(debug_assertions)]
    fn maybe_test_keep(&mut self) {
        if let Some(at) = self.test_keep_after {
            if std::time::Instant::now() >= at {
                self.test_keep_after = None;
                let _ = self.cmd_tx.send_blocking(Cmd::KeepDisplay);
            }
        }
    }

    fn current_profile_name(&self) -> Option<String> {
        if self.page != Page::Program {
            return None;
        }
        self.selected_program
            .and_then(|index| self.ready.as_ref().and_then(|ready| ready.profiles.get(index)))
            .map(|profile| profile.name.clone())
    }

    fn reload_settings(&mut self) {
        self.settings_loading = true;
        if self.page == Page::Program && self.selected_program.is_none() {
            self.settings.clear();
            self.settings_loading = false;
            return;
        }
        let command = match self.current_profile_name() {
            Some(name) => Cmd::LoadProfile(name),
            None => Cmd::LoadGlobal,
        };
        let _ = self.cmd_tx.send_blocking(command);
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.page = page;
        self.pending.clear();
        self.sync_display_selection();
        if page != Page::Display {
            self.reload_settings();
        }
        cx.notify();
    }

    fn select_program(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_program = Some(index);
        self.pending.clear();
        self.reload_settings();
        cx.notify();
    }

    fn filtered_programs(&self) -> Vec<usize> {
        let Some(ready) = &self.ready else {
            return Vec::new();
        };
        let needle = self.search.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return (0..ready.profiles.len()).collect();
        }
        ready
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, row)| row.name.to_ascii_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect()
    }

    fn set_pending(&mut self, id: u32, value: u32, cx: &mut Context<Self>) {
        let current = self
            .settings
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.current)
            .unwrap_or(value);
        if value == current {
            self.pending.remove(&id);
        } else {
            self.pending.insert(id, value);
        }
        cx.notify();
    }

    fn sync_display_selection(&mut self) {
        let Some(display) = self.displays.get(self.display_index) else {
            self.sel_resolution = None;
            self.sel_refresh = None;
            return;
        };
        let current = display.current.clone();
        let keep = self
            .sel_resolution
            .filter(|(w, h)| display.modes.iter().any(|m| m.width == *w && m.height == *h));
        let resolution = keep.or_else(|| current.as_ref().map(|mode| (mode.width, mode.height)));
        self.sel_resolution = resolution;

        if let Some((w, h)) = self.sel_resolution {
            let refreshes = refreshes_for(display, w, h);
            let keep = self.sel_refresh.filter(|hz| refreshes.contains(hz));
            self.sel_refresh = keep.or_else(|| {
                current
                    .as_ref()
                    .filter(|mode| mode.width == w && mode.height == h)
                    .map(|mode| mode.refresh)
                    .or_else(|| refreshes.first().copied())
            });
        } else {
            self.sel_refresh = None;
        }
    }

    /// Opens the native file dialog on a worker thread so the window keeps
    /// painting while the dialog is up.
    fn browse_program(&mut self, cx: &mut Context<Self>) {
        if self.browsing {
            return;
        }
        self.browsing = true;
        let tx = self.ev_tx.clone();
        std::thread::spawn(move || {
            let picked = pick_executable();
            let _ = tx.send_blocking(Ev::PickedExe(picked));
        });
        self.status = "ファイル選択ダイアログを開いています…".into();
        cx.notify();
    }

    fn submit_program(&mut self, cx: &mut Context<Self>) {
        if self.new_exe.trim().is_empty() {
            return;
        }
        let _ = self.cmd_tx.send_blocking(Cmd::AddProgram(self.new_exe.clone()));
        self.status = "プロファイルを追加中…".into();
        cx.notify();
    }

    fn on_search_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "backspace" => {
                self.search.pop();
            }
            "escape" => {
                self.search.clear();
            }
            _ => {
                if let Some(text) = &event.keystroke.key_char {
                    if !text.chars().any(|c| c.is_control()) {
                        self.search.push_str(text);
                    }
                }
            }
        }
        cx.notify();
    }

    fn on_add_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "backspace" => {
                self.new_exe.pop();
            }
            "enter" => {
                self.submit_program(cx);
                return;
            }
            "escape" => {
                self.adding = false;
                self.new_exe.clear();
            }
            _ => {
                if let Some(text) = &event.keystroke.key_char {
                    if !text.chars().any(|c| c.is_control()) {
                        self.new_exe.push_str(text);
                    }
                }
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------ widgets --

    fn nav_item(&self, label: &str, indent: f32, selected: bool, id: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(26.))
            .w_full()
            .flex()
            .items_center()
            .pl(px(8. + indent))
            .pr_2()
            .cursor_pointer()
            .when(selected, |this| this.bg(rgb(SELECT_BG)).text_color(rgb(SELECT_TEXT)))
            .when(!selected, |this| this.text_color(rgb(TEXT)))
            .hover(|this| this.bg(rgb(HOVER)))
            .child(div().text_size(px(FONT)).child(label.to_string()))
    }

    fn button(&self, label: &str, id: &'static str, primary: bool, enabled: bool) -> Stateful<Div> {
        let mut button = div()
            .id(id)
            .h(px(22.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(2.))
            .border_1()
            .border_color(rgb(if enabled { BTN_BORDER } else { BORDER_SOFT }))
            .text_size(px(FONT))
            .when(enabled && primary, |this| {
                this.bg(rgb(ACCENT)).text_color(rgb(0xffffff)).cursor_pointer()
            })
            .when(enabled && !primary, |this| {
                this.bg(rgb(BTN_BG)).text_color(rgb(TEXT)).cursor_pointer()
            })
            .when(!enabled, |this| {
                this.bg(rgb(BTN_BG)).text_color(rgb(TEXT_FAINT))
            })
            .child(label.to_string());
        button = button.hover(|this| this.bg(rgb(if enabled { 0xf2f2f2 } else { BTN_BG })));
        button
    }

    fn text_field(
        &self,
        id: &'static str,
        value: &str,
        placeholder: &str,
        focus: &FocusHandle,
        width: Option<f32>,
        window: &Window,
    ) -> Stateful<Div> {
        let empty = value.is_empty();
        let focused = focus.is_focused(window);
        let mut field = div()
            .id(id)
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .gap(px(1.))
            .rounded(px(2.))
            .border_1()
            // The border turns green while the field owns the keyboard focus,
            // which is the only cue that typing will go here.
            .border_color(rgb(if focused { ACCENT } else { BTN_BORDER }))
            .bg(rgb(BG_PANE))
            .track_focus(focus)
            .text_size(px(FONT));
        if let Some(width) = width {
            field = field.w(px(width));
        } else {
            field = field.flex_1();
        }
        field
            .child(
                div()
                    .when(empty, |this| this.text_color(rgb(TEXT_FAINT)))
                    .when(!empty, |this| this.text_color(rgb(TEXT)))
                    .child(if empty {
                        placeholder.to_string()
                    } else {
                        value.to_string()
                    }),
            )
            .when(focused, |this| {
                this.child(div().w(px(1.)).h(px(13.)).bg(rgb(ACCENT)))
            })
    }

    // ---------------------------------------------------------- rendering --

    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG_WIN))
            .text_color(rgb(TEXT))
            .child(self.render_toolbar())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_sidebar(cx))
                    .child(self.render_content(window, cx)),
            )
            .child(self.render_status(cx))
    }

    fn render_toolbar(&self) -> Div {
        let (gpu, driver, interface) = match &self.ready {
            Some(ready) => (
                ready.gpu.clone(),
                ready.driver.clone(),
                ready.interface.clone(),
            ),
            None => ("検出中…".to_string(), "-".to_string(), "-".to_string()),
        };
        let profiles = self
            .ready
            .as_ref()
            .map(|ready| ready.total_profiles.to_string())
            .unwrap_or_else(|| "-".into());
        let load = self
            .ready
            .as_ref()
            .map(|ready| format!("{} ms", ready.open_ms + ready.scan_ms))
            .unwrap_or_else(|| "-".into());

        let field = |label: &str, value: String| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_size(px(FONT_SM))
                        .text_color(rgb(TEXT_FAINT))
                        .child(label.to_string()),
                )
                .child(div().text_size(px(FONT)).child(value))
        };

        div()
            .flex()
            .items_center()
            .gap_4()
            .h(px(BAR_H))
            .px_3()
            .bg(rgb(BG_TOOLBAR))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(10.)).rounded(px(2.)).bg(rgb(ACCENT)))
                    .child(div().text_size(px(13.)).child("NV Panel"))
                    .child(
                        div()
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(format!("v{VERSION}")),
                    ),
            )
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(BORDER)))
            .child(field("GPU", gpu))
            .child(field("ドライバ", driver))
            .child(field("NVAPI", interface))
            .child(field("プロファイル", profiles))
            .child(field("読込", load))
            .child(div().flex_1())
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> Div {
        let global_selected = self.page == Page::Global;
        let program_selected = self.page == Page::Program;
        let display_selected = self.page == Page::Display;

        div()
            .flex()
            .flex_col()
            .w(px(SIDEBAR_W))
            .h_full()
            .bg(rgb(BG_SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(div().h(px(6.)))
            .child(
                self.nav_item("3D 設定", 0., false, "nav-3d")
                    .text_color(rgb(TEXT_DIM)),
            )
            .child(
                self.nav_item("グローバル設定", 12., global_selected, "nav-global")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Global, cx))),
            )
            .child(
                self.nav_item("プログラム設定", 12., program_selected, "nav-program")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Program, cx))),
            )
            .child(div().h(px(8.)))
            .child(
                self.nav_item("ディスプレイ", 0., false, "nav-display-group")
                    .text_color(rgb(TEXT_DIM)),
            )
            .child(
                self.nav_item("解像度の変更", 12., display_selected, "nav-display")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Display, cx))),
            )
    }

    fn render_content(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        match self.page {
            Page::Global => self.render_settings_page(None, cx),
            Page::Program => self.render_program_page(window, cx),
            Page::Display => self.render_display_page(cx),
        }
    }

    // ---- 3D settings ------------------------------------------------------

    fn render_settings_page(&mut self, _program: Option<usize>, cx: &mut Context<Self>) -> Div {
        let title = if self.page == Page::Program {
            self.current_profile_name()
                .unwrap_or_else(|| "プログラム設定".to_string())
        } else {
            "グローバル設定".to_string()
        };
        let rows = self.settings.len();
        let overridden = self.settings.iter().filter(|row| row.overridden).count();

        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(BAR_H))
            .px_3()
            .bg(rgb(BG_TOOLBAR))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(div().text_size(px(13.)).child(title))
            .child(
                div()
                    .text_size(px(FONT_SM))
                    .text_color(rgb(TEXT_FAINT))
                    .child(if self.settings_loading {
                        "読み込み中…".to_string()
                    } else {
                        format!("{rows} 項目 / 上書き {overridden} 件")
                    }),
            )
            .child(div().flex_1());

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(BG_PANE))
            .child(header)
            .child(self.render_settings_table(cx))
    }

    fn render_settings_table(&mut self, cx: &mut Context<Self>) -> Div {
        let rows = self.settings.len();
        if rows == 0 {
            return div()
                .flex_1()
                .p_4()
                .text_size(px(FONT))
                .text_color(rgb(TEXT_FAINT))
                .child(if self.page == Page::Program {
                    "左の一覧からプログラムを選択してください".to_string()
                } else {
                    "設定を取得できませんでした".to_string()
                });
        }

        let list = uniform_list(
            "settings",
            rows,
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                for index in range {
                    let Some(row) = this.settings.get(index).cloned() else {
                        continue;
                    };
                    items.push(this.render_setting_row(index, row, cx));
                }
                items
            }),
        )
        .h_full();

        let header = div()
            .flex()
            .items_center()
            .h(px(22.))
            .w_full()
            .px_3()
            .gap_2()
            .bg(rgb(BG_TOOLBAR))
            .border_b_1()
            .border_color(rgb(BORDER))
            .text_size(px(FONT_SM))
            .text_color(rgb(TEXT_DIM))
            .child(div().w(px(8.)))
            .child(div().flex_1().min_w(px(0.)).child("設定"))
            .child(div().w(px(120.)).child("キー"))
            .child(div().w(px(70.)).child("ID"))
            .child(div().w(px(52.)).child("状態"))
            .child(div().w(px(76.)).child("既定"))
            .child(div().w(px(300.)).flex().justify_end().child("値"));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(header)
            .child(div().flex_1().min_h(px(0.)).child(list))
    }

    fn render_setting_row(&mut self, index: usize, row: SettingRow, cx: &mut Context<Self>) -> Div {
        let id = row.id;
        let value = self.pending.get(&id).copied().unwrap_or(row.current);
        let changed = self.pending.contains_key(&id);

        // NVIDIA's header names many of the accepted values, so show the name
        // rather than the raw number when there is one.
        let has_labels = row
            .options
            .iter()
            .any(|option| nvcore::value_label(id, *option).is_some());
        let label_of = |value: u32| {
            nvcore::value_label(id, value)
                .map(str::to_string)
                .unwrap_or_else(|| value_label(value))
        };

        let mut controls: Vec<AnyElement> = Vec::new();
        if row.options.is_empty() {
            controls.push(
                self.step_button(index, id, value.saturating_sub(1), "−", "dec", cx)
                    .into_any_element(),
            );
            controls.push(
                div()
                    .w(px(46.))
                    .text_size(px(FONT))
                    .text_center()
                    .child(label_of(value))
                    .into_any_element(),
            );
            controls.push(
                self.step_button(index, id, value.saturating_add(1), "+", "inc", cx)
                    .into_any_element(),
            );
        } else if !has_labels && row.options.len() <= 6 {
            for option in row.options.iter().copied() {
                controls.push(self.option_chip(index, id, option, option == value, false, cx));
            }
        } else {
            let len = row.options.len();
            let position = row
                .options
                .iter()
                .position(|option| *option == value)
                .unwrap_or(0);
            let previous = row.options[(position + len - 1) % len];
            let next = row.options[(position + 1) % len];
            controls.push(
                self.step_button(index, id, previous, "◀", "prev", cx)
                    .into_any_element(),
            );
            controls.push(
                div()
                    .w(px(196.))
                    .truncate()
                    .text_size(px(FONT))
                    .text_center()
                    .child(label_of(value))
                    .into_any_element(),
            );
            controls.push(
                self.step_button(index, id, next, "▶", "next", cx)
                    .into_any_element(),
            );
            controls.push(
                div()
                    .text_size(px(FONT_SM))
                    .text_color(rgb(TEXT_FAINT))
                    .child(format!("{}/{len}", position + 1))
                    .into_any_element(),
            );
        }

        div()
            .flex()
            .items_center()
            .h(px(ROW_H))
            .w_full()
            .px_3()
            .border_b_1()
            .border_color(rgb(BORDER_SOFT))
            .when(changed, |this| this.bg(rgb(0xfffbe6)))
            .hover(|this| this.bg(rgb(HOVER)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .w(px(8.))
                            .text_size(px(FONT_SM))
                            .text_color(rgb(if changed {
                                WARN
                            } else if row.overridden {
                                OVERRIDE
                            } else {
                                BORDER
                            }))
                            .child(if changed {
                                "●"
                            } else if row.overridden {
                                "◆"
                            } else {
                                "·"
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(FONT))
                            .child(row.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .truncate()
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(row.key.to_string()),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(format!("0x{id:08X}")),
                    )
                    .child(
                        div()
                            .w(px(52.))
                            .text_size(px(FONT_SM))
                            .text_color(rgb(if row.overridden { OVERRIDE } else { TEXT_FAINT }))
                            .child(if self.page == Page::Global {
                                String::new()
                            } else if row.overridden {
                                "上書き".to_string()
                            } else {
                                "継承".to_string()
                            }),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(if row.default == row.current {
                                "—".to_string()
                            } else {
                                text_label(id, row.default)
                            }),
                    )
                    .child(
                        div()
                            .id(ElementId::named_usize("reset", index))
                            .w(px(18.))
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(2.))
                            .cursor_pointer()
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .hover(|this| this.bg(rgb(BTN_BG)).text_color(rgb(TEXT)))
                            .child("↺")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let profile = this.current_profile_name();
                                let _ = this.cmd_tx.send_blocking(Cmd::Reset { profile, id });
                                this.status = "既定値に戻しています…".into();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .w(px(300.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .children(controls),
            )
    }

    fn step_button(
        &self,
        index: usize,
        id: u32,
        target: u32,
        glyph: &'static str,
        key: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(ElementId::named_usize(key, index * 4096 + id as usize % 4096))
            .w(px(18.))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(2.))
            .border_1()
            .border_color(rgb(BTN_BORDER))
            .bg(rgb(BTN_BG))
            .cursor_pointer()
            .text_size(px(FONT_SM))
            .hover(|this| this.bg(rgb(0xf2f2f2)))
            .child(glyph)
            .map(move |this: Stateful<Div>| {
                this.on_click(cx.listener(move |this, _, _, cx| {
                    this.set_pending(id, target, cx);
                }))
            })
    }

    fn option_chip(
        &self,
        index: usize,
        id: u32,
        option: u32,
        selected: bool,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut chip = div()
            .id(ElementId::named_usize("opt", index * 4096 + option as usize))
            .h(px(18.))
            .px(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(2.))
            .border_1()
            .cursor_pointer()
            .text_size(px(FONT_SM))
            .border_color(rgb(if selected { ACCENT } else { BTN_BORDER }))
            .when(selected, |this| this.bg(rgb(ACCENT)).text_color(rgb(0xffffff)))
            .when(!selected, |this| this.bg(rgb(BTN_BG)).text_color(rgb(TEXT)))
            .hover(|this| this.bg(rgb(if selected { ACCENT } else { 0xf2f2f2 })));
        if wide {
            chip = chip.min_w(px(48.));
        }
        chip.child(value_label(option))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_pending(id, option, cx);
            }))
            .into_any_element()
    }

    // ---- programs ---------------------------------------------------------

    fn render_program_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let filtered = self.filtered_programs();
        let total = self.ready.as_ref().map(|r| r.profiles.len()).unwrap_or(0);
        let list = uniform_list(
            "programs",
            filtered.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let filtered = this.filtered_programs();
                let mut items = Vec::with_capacity(range.len());
                for slot in range {
                    let Some(index) = filtered.get(slot).copied() else {
                        continue;
                    };
                    let Some(profile) = this
                        .ready
                        .as_ref()
                        .and_then(|ready| ready.profiles.get(index))
                    else {
                        continue;
                    };
                    let selected = this.selected_program == Some(index);
                    items.push(
                        div()
                            .id(("program", index))
                            .h(px(ROW_H))
            .w_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .border_b_1()
                            .border_color(rgb(BORDER_SOFT))
                            .when(selected, |this| {
                                this.bg(rgb(SELECT_BG)).text_color(rgb(SELECT_TEXT))
                            })
                            .hover(|this| this.bg(rgb(HOVER)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_program(index, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(FONT))
                                    .child(profile.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(FONT_SM))
                                    .text_color(rgb(TEXT_FAINT))
                                    .child(format!("{}", profile.apps)),
                            ),
                    );
                }
                items
            }),
        )
        .h_full();

        let search = self
            .text_field("search", &self.search, "プロファイル検索", &self.search_focus, None, window)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.on_search_key(event, cx)
            }));

        let mut add_row = div().flex().flex_col().gap_1().px_2().pb_2();
        if self.adding {
            add_row = add_row
                .child(
                    self.text_field(
                        "new-exe",
                        &self.new_exe,
                        "実行ファイル（例: game.exe）",
                        &self.add_focus,
                        None,
                        window,
                    )
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        this.on_add_key(event, cx)
                    })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            self.button("参照…", "browse-exe", false, true)
                                .on_click(cx.listener(|this, _, _, cx| this.browse_program(cx))),
                        )
                        .child(
                            self.button("追加", "add-commit", true, !self.new_exe.trim().is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.submit_program(cx))),
                        )
                        .child(
                            self.button("キャンセル", "add-cancel", false, true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.adding = false;
                                    this.new_exe.clear();
                                    cx.notify();
                                })),
                        ),
                );
        }

        let left = div()
            .flex()
            .flex_col()
            .w(px(264.))
            .h_full()
            .bg(rgb(BG_PANE))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_2()
                    .child(search)
                    .child(
                        self.button("＋ 追加", "add-program", false, true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.adding = true;
                                let focus = this.add_focus.clone();
                                cx.defer_in(window, move |_this, window, cx| {
                                    window.focus(&focus, cx);
                                });
                                cx.notify();
                            })),
                    ),
            )
            .child(add_row)
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_size(px(FONT_SM))
                    .text_color(rgb(TEXT_FAINT))
                    .child(format!("{}/{} 件", filtered.len(), total)),
            )
            .child(div().flex_1().min_h(px(0.)).child(list));

        let mut right = self.render_settings_page(None, cx);
        right = right.flex_1().min_w(px(0.));

        div().flex().flex_1().min_w(px(0.)).h_full().child(left).child(right)
    }

    // ---- display ----------------------------------------------------------

    fn render_display_page(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(display) = self.displays.get(self.display_index).cloned() else {
            return div()
                .flex_1()
                .p_4()
                .text_size(px(FONT))
                .text_color(rgb(TEXT_FAINT))
                .child("ディスプレイ情報を取得できませんでした");
        };
        let current = display.current.clone();
        let resolutions = resolutions_of(&display);
        let refreshes = self
            .sel_resolution
            .map(|(w, h)| refreshes_for(&display, w, h))
            .unwrap_or_default();

        let mut tabs = div().flex().items_center().gap_1();
        for (index, item) in self.displays.iter().enumerate() {
            let selected = index == self.display_index;
            tabs = tabs.child(
                div()
                    .id(("display-tab", index))
                    .h(px(22.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(2.))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(FONT_SM))
                    .border_color(rgb(if selected { BTN_BORDER } else { BORDER_SOFT }))
                    .when(selected, |this| this.bg(rgb(BG_PANE)).text_color(rgb(TEXT)))
                    .when(!selected, |this| this.bg(rgb(BTN_BG)).text_color(rgb(TEXT_DIM)))
                    .child(item.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.display_index = index;
                        this.sel_resolution = None;
                        this.sel_refresh = None;
                        this.sync_display_selection();
                        cx.notify();
                    })),
            );
        }

        let res_selected = self.sel_resolution;
        let res_list = uniform_list(
            "resolutions",
            resolutions.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                let Some(display) = this.displays.get(this.display_index) else {
                    return items;
                };
                let resolutions = resolutions_of(display);
                let current = display.current.clone();
                for slot in range {
                    let Some((w, h)) = resolutions.get(slot).copied() else {
                        continue;
                    };
                    let selected = res_selected == Some((w, h));
                    let is_current = current
                        .as_ref()
                        .map(|mode| mode.width == w && mode.height == h)
                        .unwrap_or(false);
                    items.push(
                        div()
                            .id(("res", slot))
                            .h(px(ROW_H))
            .w_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .border_b_1()
                            .border_color(rgb(BORDER_SOFT))
                            .when(selected, |this| {
                                this.bg(rgb(SELECT_BG)).text_color(rgb(SELECT_TEXT))
                            })
                            .hover(|this| this.bg(rgb(HOVER)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sel_resolution = Some((w, h));
                                this.sel_refresh = None;
                                this.sync_display_selection();
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(FONT))
                                    .child(format!("{w} × {h}")),
                            )
                            .when(is_current, |this| {
                                this.child(
                                    div()
                                        .text_size(px(FONT_SM))
                                        .text_color(rgb(OVERRIDE))
                                        .child("使用中"),
                                )
                            }),
                    );
                }
                items
            }),
        )
        .h_full();

        let refresh_selected = self.sel_refresh;
        let refresh_list = uniform_list(
            "refreshes",
            refreshes.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                let Some(display) = this.displays.get(this.display_index) else {
                    return items;
                };
                let list = this
                    .sel_resolution
                    .map(|(w, h)| refreshes_for(display, w, h))
                    .unwrap_or_default();
                let current = display.current.clone();
                for slot in range {
                    let Some(hz) = list.get(slot).copied() else {
                        continue;
                    };
                    let selected = refresh_selected == Some(hz);
                    let is_current = current
                        .as_ref()
                        .map(|mode| {
                            Some((mode.width, mode.height)) == this.sel_resolution
                                && mode.refresh == hz
                        })
                        .unwrap_or(false);
                    items.push(
                        div()
                            .id(("hz", slot))
                            .h(px(ROW_H))
            .w_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .border_b_1()
                            .border_color(rgb(BORDER_SOFT))
                            .when(selected, |this| {
                                this.bg(rgb(SELECT_BG)).text_color(rgb(SELECT_TEXT))
                            })
                            .hover(|this| this.bg(rgb(HOVER)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sel_refresh = Some(hz);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(FONT))
                                    .child(format!("{hz} Hz")),
                            )
                            .when(is_current, |this| {
                                this.child(
                                    div()
                                        .text_size(px(FONT_SM))
                                        .text_color(rgb(OVERRIDE))
                                        .child("使用中"),
                                )
                            }),
                    );
                }
                items
            }),
        )
        .h_full();

        let pending_mode = match (self.sel_resolution, self.sel_refresh) {
            (Some((w, h)), Some(hz)) => Some(DisplayMode {
                width: w,
                height: h,
                refresh: hz,
            }),
            _ => None,
        };
        let can_apply = pending_mode.as_ref() != current.as_ref() && pending_mode.is_some();

        let mut apply = self.button("適用", "apply-display", true, can_apply);
        if can_apply {
            let device = display.device.clone();
            let mode = pending_mode.clone().unwrap();
            apply = apply.on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.cmd_tx.send_blocking(Cmd::ApplyDisplay {
                    device: device.clone(),
                    mode: mode.clone(),
                });
                this.status = "解像度を切り替え中…".into();
                cx.notify();
            }));
        }

        let pane = |title: &str, body: Div| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(BG_PANE))
                .child(
                    div()
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .bg(rgb(BG_TOOLBAR))
                        .border_b_1()
                        .border_color(rgb(BORDER))
                        .text_size(px(FONT_SM))
                        .text_color(rgb(TEXT_DIM))
                        .child(title.to_string()),
                )
                .child(body)
        };

        let confirm = if self.armed.is_some() {
            let remaining = self.armed_remaining;
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000055))
                .child(
                    div()
                        .w(px(440.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(BG_PANE))
                        .shadow_lg()
                        .child(div().text_size(px(13.)).child("表示設定を変更しました"))
                        .child(
                            div()
                                .text_size(px(FONT))
                                .text_color(rgb(TEXT_DIM))
                                .child(format!(
                                    "{remaining} 秒以内に「このまま使う」を押さない場合、元の設定に戻します。"
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    self.button("元に戻す", "revert-display", false, true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let _ = this.cmd_tx.send_blocking(Cmd::RevertDisplayNow);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    self.button("このまま使う", "keep-display", true, true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let _ = this.cmd_tx.send_blocking(Cmd::KeepDisplay);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
        } else {
            div()
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(BG_PANE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(BAR_H))
                    .px_3()
                    .bg(rgb(BG_TOOLBAR))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_size(px(13.)).child("解像度の変更"))
                    .child(
                        div()
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(format!(
                                "{} / 現在 {}",
                                display.label,
                                current
                                    .as_ref()
                                    .map(|mode| mode.label())
                                    .unwrap_or_else(|| "不明".into())
                            )),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(FONT_SM))
                            .text_color(rgb(TEXT_FAINT))
                            .child(color_summary(self.colors.get(self.display_index))),
                    )
                    .child(tabs),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .p_2()
                    .flex_1()
                    .min_h(px(0.))
                    .child(pane("解像度", div().flex_1().min_h(px(0.)).child(res_list)))
                    .child(
                        pane(
                            "リフレッシュレート",
                            div().w(px(160.)).flex_1().min_h(px(0.)).child(refresh_list),
                        )
                        .w(px(160.))
                        .flex_none(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(px(150.))
                            .gap_2()
                            .p_2()
                            .child(apply)
                            .child(
                                div()
                                    .text_size(px(FONT_SM))
                                    .text_color(rgb(TEXT_FAINT))
                                    .child(match (&pending_mode, &current) {
                                        (Some(mode), _) => format!("選択: {}", mode.label()),
                                        (None, Some(mode)) => format!("現在: {}", mode.label()),
                                        _ => "選択なし".into(),
                                    }),
                            ),
                    ),
            )
            // Painted last so it sits above the panes, which have opaque
            // backgrounds of their own.
            .child(confirm)
    }

    fn render_status(&mut self, cx: &mut Context<Self>) -> Div {
        let pending = self.pending.len();
        let settings_page = self.page != Page::Display;
        let can_apply = settings_page && pending > 0 && !self.busy;
        let profile = self.current_profile_name();

        let mut apply = self.button("適用", "apply", true, can_apply);
        if can_apply {
            apply = apply.on_click(cx.listener(move |this, _, _, cx| {
                if this.pending.is_empty() || this.busy {
                    return;
                }
                let changes: Vec<(u32, u32)> =
                    this.pending.iter().map(|(id, value)| (*id, *value)).collect();
                let count = changes.len();
                if this
                    .cmd_tx
                    .send_blocking(Cmd::Apply {
                        profile: this.current_profile_name(),
                        changes,
                    })
                    .is_ok()
                {
                    this.busy = true;
                    this.status = format!("{count} 件を書き込み中…");
                    cx.notify();
                }
            }));
        }
        let discard = self.button("破棄", "discard", false, pending > 0);

        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(STATUS_H))
            .px_3()
            .bg(rgb(BG_TOOLBAR))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex_1()
                    .text_size(px(FONT_SM))
                    .text_color(if self.fatal.is_some() {
                        rgb(WARN)
                    } else {
                        rgb(TEXT_DIM)
                    })
                    .child(self.fatal.clone().unwrap_or_else(|| self.status.clone())),
            )
            .when(profile.is_some(), |this| {
                this.child(
                    div()
                        .text_size(px(FONT_SM))
                        .text_color(rgb(TEXT_FAINT))
                        .child(format!("対象: {}", profile.unwrap_or_default())),
                )
            })
            .child(
                div()
                    .text_size(px(FONT_SM))
                    .text_color(rgb(if pending > 0 { WARN } else { TEXT_FAINT }))
                    .child(format!("未適用 {pending} 件")),
            )
            .child(discard.on_click(cx.listener(|this, _, _, cx| {
                this.pending.clear();
                cx.notify();
            })))
            .child(apply)
    }
}

// ------------------------------------------------------------------ data ---

fn color_summary(state: Option<&Option<nvcore::display::ColorState>>) -> String {
    let Some(Some(state)) = state else {
        return "色: 情報なし".into();
    };
    let text = format!(
        "色 {} / {} / {}",
        nvcore::display::ColorState::format_label(state.color_format),
        nvcore::display::ColorState::range_label(state.dynamic_range),
        nvcore::display::ColorState::depth_label(state.bpc),
    );
    if state.editable {
        text
    } else {
        format!("{text} 変更不可")
    }
}

/// Prefer NVIDIA's name for the value; fall back to the number.
/// Native "open file" dialog for picking an executable.
///
/// Runs on its own thread because the dialog pumps its own modal message
/// loop; the result comes back through the event channel.
fn pick_executable() -> Option<String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OPENFILENAMEW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_PATHMUSTEXIST,
    };

    let mut buffer = [0u16; 1024];
    let filter: Vec<u16> = "実行ファイル (*.exe)\0*.exe\0すべてのファイル (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "実行ファイルを選択\0".encode_utf16().collect();

    let mut open = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetOpenFileNameW(&mut open) };
    if !ok.as_bool() {
        return None;
    }
    let end = buffer.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&buffer[..end]))
}

fn text_label(id: u32, value: u32) -> String {
    nvcore::value_label(id, value)
        .map(str::to_string)
        .unwrap_or_else(|| value_label(value))
}

fn value_label(value: u32) -> String {
    // Bitmask and sentinel values are far more readable in hex.
    if value < 10_000 {
        value.to_string()
    } else {
        format!("0x{value:08X}")
    }
}

fn resolutions_of(display: &DisplayInfo) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = display
        .modes
        .iter()
        .map(|mode| (mode.width, mode.height))
        .collect();
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.dedup();
    out
}

fn refreshes_for(display: &DisplayInfo, width: u32, height: u32) -> Vec<u32> {
    let mut out: Vec<u32> = display
        .modes
        .iter()
        .filter(|mode| mode.width == width && mode.height == height)
        .map(|mode| mode.refresh)
        .collect();
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.dedup();
    out
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Panel::render(self, window, cx)
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(format!("NV Panel {VERSION}").into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(Panel::new),
        )
        .expect("failed to open window");
        cx.activate(true);
    });
}











































