#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! NV Panel PoC — a gpui front end for NVIDIA's 3D settings and for the
//! Windows display modes that the NVIDIA control panel exposes.
//!
//! Every NVAPI and Win32 call happens on a worker thread that owns the driver
//! session, so the window paints immediately and never blocks.

use gpui::{
    AnyElement, App, Bounds, Context, Div, ElementId, FocusHandle, IntoElement, KeyDownEvent,
    SharedString, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size, uniform_list,
};
use gpui_platform::application;
use nvcore::display::{self, DisplayInfo, DisplayMode};
use nvcore::{DrsSession, NvApi};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const BG: u32 = 0x0f1115;
const SIDEBAR: u32 = 0x15181e;
const PANEL: u32 = 0x1b1f27;
const ROW: u32 = 0x222732;
const BORDER: u32 = 0x2b313d;
const TEXT: u32 = 0xe7eaf0;
const MUTED: u32 = 0x8b93a3;
const ACCENT: u32 = 0x76b900;
const ACCENT_SOFT: u32 = 0x24300f;
const WARN: u32 = 0xe0b341;

const REVERT_SECONDS: u64 = 12;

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
    current: u32,
    default: u32,
    options: Vec<u32>,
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
    Displays(Vec<DisplayInfo>),
    DisplayApplied(DisplayMode),
    DisplaySettled {
        kept: bool,
    },
}

fn collect_settings(session: &DrsSession, profile: Option<&str>) -> Result<Vec<SettingRow>, String> {
    let handle = resolve_profile(session, profile)?;

    // Enumerate the driver's full catalogue from the base profile, then ask the
    // driver how each value resolves for the selected profile. A brand new
    // profile owns no settings at all, but the UI still has to list them.
    let base = session.base_profile().map_err(|err| err.to_string())?;
    let catalogue = session.settings(base).map_err(|err| err.to_string())?;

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
            current: setting.current,
            default: setting.predefined,
            options,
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

    let profile = match session
        .find_profile(&file_name)
        .map_err(|err| err.to_string())?
    {
        Some(profile) => profile,
        None => {
            let profile = session
                .create_profile(&file_name)
                .map_err(|err| err.to_string())?;
            session
                .add_application(profile, trimmed)
                .map_err(|err| format!("{err}（アプリの登録に失敗しました）"))?;
            profile
        }
    };
    let _ = profile;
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
            let _ = ev_tx.send_blocking(Ev::Applied {
                ok: false,
                message: err,
            });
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
                    let _ = ev_tx.send_blocking(Ev::Applied {
                        ok: false,
                        message: err,
                    });
                }
            },
            Cmd::LoadProfile(name) => match collect_settings(&session, Some(&name)) {
                Ok(rows) => {
                    let _ = ev_tx.send_blocking(Ev::Settings(rows));
                }
                Err(err) => {
                    let _ = ev_tx.send_blocking(Ev::Applied {
                        ok: false,
                        message: err,
                    });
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
                    let _ = ev_tx.send_blocking(Ev::Displays(list));
                }
                Err(err) => {
                    let _ = ev_tx.send_blocking(Ev::Applied {
                        ok: false,
                        message: err,
                    });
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
                            // Safety net: put the old mode back unless the user
                            // confirms within the grace period.
                            let tx = cmd_tx.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_secs(REVERT_SECONDS));
                                let _ = tx.send_blocking(Cmd::RevertDisplay { generation });
                            });
                        }
                        let _ = ev_tx.send_blocking(Ev::DisplayApplied(mode));
                    }
                    Err(err) => {
                        let _ = ev_tx.send_blocking(Ev::Applied {
                            ok: false,
                            message: err,
                        });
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

#[derive(Clone, PartialEq)]
enum Selection {
    Display,
    Global,
    Profile(usize),
}

struct Panel {
    cmd_tx: async_channel::Sender<Cmd>,
    ev_rx: async_channel::Receiver<Ev>,
    ready: Option<Ready>,
    fatal: Option<String>,
    selection: Selection,
    settings: Vec<SettingRow>,
    settings_loading: bool,
    pending: BTreeMap<u32, u32>,
    status: String,
    busy: bool,

    displays: Vec<DisplayInfo>,
    display_index: usize,
    pending_mode: Option<DisplayMode>,
    armed: Option<DisplayMode>,

    adding: bool,
    new_exe: String,
    focus: FocusHandle,
}

impl Panel {
    fn new(cx: &mut Context<Self>) -> Self {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let worker_tx = cmd_tx.clone();
        std::thread::spawn(move || worker(cmd_rx, worker_tx, ev_tx));
        let _ = cmd_tx.send_blocking(Cmd::LoadDisplays);
        let panel = Self {
            cmd_tx,
            ev_rx,
            ready: None,
            fatal: None,
            selection: Selection::Global,
            settings: Vec::new(),
            settings_loading: true,
            pending: BTreeMap::new(),
            status: String::from("ドライバから読み込み中…"),
            busy: false,
            displays: Vec::new(),
            display_index: 0,
            pending_mode: None,
            armed: None,
            adding: false,
            new_exe: String::new(),
            focus: cx.focus_handle(),
        };
        panel.listen(cx);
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
                    "{} / {} プロファイルを {:.1} 秒で読み込みました",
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
                        self.selection = Selection::Profile(index);
                        self.pending.clear();
                        self.reload_settings();
                        self.adding = false;
                        self.new_exe.clear();
                    }
                }
            }
            Ev::Displays(list) => {
                self.displays = list;
                self.pending_mode = None;
                if self.display_index >= self.displays.len() {
                    self.display_index = 0;
                }
            }
            Ev::DisplayApplied(mode) => {
                self.armed = Some(mode.clone());
                self.pending_mode = None;
                self.status = format!("{} に切り替えました", mode.label());
                let _ = self.cmd_tx.send_blocking(Cmd::LoadDisplays);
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

    fn current_profile_name(&self) -> Option<String> {
        match self.selection {
            Selection::Profile(index) => self
                .ready
                .as_ref()
                .and_then(|ready| ready.profiles.get(index))
                .map(|profile| profile.name.clone()),
            _ => None,
        }
    }

    fn reload_settings(&mut self) {
        self.settings_loading = true;
        let command = match self.current_profile_name() {
            Some(name) => Cmd::LoadProfile(name),
            None => Cmd::LoadGlobal,
        };
        let _ = self.cmd_tx.send_blocking(command);
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection == selection {
            return;
        }
        self.selection = selection.clone();
        self.pending.clear();
        self.pending_mode = None;
        if selection != Selection::Display {
            self.reload_settings();
        }
        cx.notify();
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

    fn submit_program(&mut self, cx: &mut Context<Self>) {
        if self.new_exe.trim().is_empty() {
            return;
        }
        let exe = self.new_exe.clone();
        let _ = self.cmd_tx.send_blocking(Cmd::AddProgram(exe));
        self.status = "プロファイルを追加中…".into();
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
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

    // ---------------------------------------------------------- rendering --

    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(self.render_header())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_sidebar(cx))
                    .child(self.render_main(cx)),
            )
            .child(self.render_footer(cx))
    }

    fn render_header(&self) -> Div {
        let (gpu, driver, interface) = match &self.ready {
            Some(ready) => (
                ready.gpu.clone(),
                ready.driver.clone(),
                ready.interface.clone(),
            ),
            None => (
                "GPU を検出中…".to_string(),
                "-".to_string(),
                "-".to_string(),
            ),
        };

        let stat = |label: &str, value: SharedString| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_xs().text_color(rgb(MUTED)).child(label.to_string()))
                .child(div().text_sm().child(value))
        };

        div()
            .flex()
            .items_center()
            .gap_6()
            .px_5()
            .py_3()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size_2().rounded_full().bg(rgb(ACCENT)))
                    .child(div().text_lg().child("NV Panel PoC")),
            )
            .child(
                div()
                    .flex()
                    .gap_6()
                    .flex_1()
                    .child(stat("GPU", gpu.into()))
                    .child(stat("ドライバ", driver.into()))
                    .child(stat("NVAPI", interface.into()))
                    .child(stat(
                        "プロファイル",
                        self.ready
                            .as_ref()
                            .map(|ready| format!("{}", ready.total_profiles))
                            .unwrap_or_else(|| "-".to_string())
                            .into(),
                    ))
                    .child(stat(
                        "読込",
                        self.ready
                            .as_ref()
                            .map(|ready| format!("{}ms / 走査 {}ms", ready.open_ms, ready.scan_ms))
                            .unwrap_or_else(|| "-".to_string())
                            .into(),
                    )),
            )
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> Div {
        let profiles = self
            .ready
            .as_ref()
            .map(|ready| ready.profiles.clone())
            .unwrap_or_default();
        let count = profiles.len();
        let display_selected = self.selection == Selection::Display;
        let global_selected = self.selection == Selection::Global;

        let display_row = div()
            .id("nav-display")
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .when(display_selected, |this| this.bg(rgb(ACCENT_SOFT)).text_color(rgb(TEXT)))
            .when(!display_selected, |this| this.text_color(rgb(MUTED)))
            .hover(|this| this.bg(rgb(ROW)))
            .child("ディスプレイ")
            .on_click(cx.listener(|this, _, _, cx| this.select(Selection::Display, cx)));

        let global_row = div()
            .id("nav-global")
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .when(global_selected, |this| this.bg(rgb(ACCENT_SOFT)).text_color(rgb(TEXT)))
            .when(!global_selected, |this| this.text_color(rgb(MUTED)))
            .hover(|this| this.bg(rgb(ROW)))
            .child("グローバル設定")
            .on_click(cx.listener(|this, _, _, cx| this.select(Selection::Global, cx)));

        let add_button = div()
            .id("add-program")
            .px_2()
            .py(px(1.))
            .rounded_md()
            .bg(rgb(ROW))
            .cursor_pointer()
            .text_xs()
            .child("＋ 追加")
            .on_click(cx.listener(|this, _, window, cx| {
                this.adding = !this.adding;
                if this.adding {
                    // The input is not in the tree yet, so its focus handle is
                    // not attached to the window until the next frame.
                    let focus = this.focus.clone();
                    cx.defer_in(window, move |_this, window, cx| {
                        window.focus(&focus, cx);
                    });
                }
                cx.notify();
            }));

        let header = div()
            .px_4()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("プログラム設定".to_string()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{count}")),
            )
            .child(div().flex_1())
            .child(add_button);

        let list = uniform_list(
            "profiles",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                for index in range {
                    let Some(profile) = this
                        .ready
                        .as_ref()
                        .and_then(|ready| ready.profiles.get(index))
                    else {
                        continue;
                    };
                    let selected = this.selection == Selection::Profile(index);
                    items.push(
                        div()
                            .id(("profile", index))
                            .px_3()
                            .py(px(6.))
                            .mx_2()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected, |this| this.bg(rgb(ACCENT_SOFT)))
                            .hover(|this| this.bg(rgb(ROW)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select(Selection::Profile(index), cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_sm()
                                            .when(!selected, |this| this.text_color(rgb(MUTED)))
                                            .child(profile.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(format!("{}", profile.apps)),
                                    ),
                            ),
                    );
                }
                items
            }),
        )
        .h_full();

        let mut sidebar = div()
            .flex()
            .flex_col()
            .w(px(270.))
            .h_full()
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(div().p_3().flex().flex_col().gap_1().child(display_row).child(global_row))
            .child(header);

        if self.adding {
            sidebar = sidebar.child(
                div()
                    .px_2()
                    .pb_2()
                    .child(
                        div()
                            .id("exe-input")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(ROW))
                            .border_1()
                            .border_color(rgb(ACCENT))
                            .text_sm()
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                this.on_key(event, cx)
                            }))
                            .child(if self.new_exe.is_empty() {
                                "例: game.exe / フルパス".to_string()
                            } else {
                                self.new_exe.clone()
                            }),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Enter で追加 / Esc で閉じる"),
                    ),
            );
        }

        sidebar.child(div().flex_1().min_h(px(0.)).child(list))
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> Div {
        match self.selection {
            Selection::Display => self.render_display(cx),
            _ => self.render_settings(cx),
        }
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let title = match self.selection {
            Selection::Global => "グローバル設定".to_string(),
            Selection::Profile(_) => self
                .current_profile_name()
                .unwrap_or_else(|| "プログラム設定".to_string()),
            Selection::Display => String::new(),
        };

        let rows = self.settings.len();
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

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_sm().child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(if self.settings_loading {
                                "読み込み中…".to_string()
                            } else {
                                format!("{rows} 項目")
                            }),
                    ),
            )
            .child(div().flex_1().min_h(px(0.)).child(list))
    }

    fn render_display(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(display) = self.displays.get(self.display_index) else {
            return div()
                .flex_1()
                .p_5()
                .text_sm()
                .text_color(rgb(MUTED))
                .child("ディスプレイ情報を取得できませんでした");
        };
        let device = display.device.clone();
        let current = display.current.clone();
        let mode_count = display.modes.len();
        let label = display.label.clone();

        let mut tabs = div().flex().items_center().gap_2().px_5().py_2();
        for (index, item) in self.displays.iter().enumerate() {
            let selected = index == self.display_index;
            tabs = tabs.child(
                div()
                    .id(("display-tab", index))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .when(selected, |this| this.bg(rgb(ACCENT)).text_color(rgb(BG)))
                    .when(!selected, |this| this.bg(rgb(ROW)).text_color(rgb(MUTED)))
                    .child(item.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.display_index = index;
                        this.pending_mode = None;
                        cx.notify();
                    })),
            );
        }

        let list = uniform_list(
            "modes",
            mode_count,
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                let Some(display) = this.displays.get(this.display_index) else {
                    return items;
                };
                let current = display.current.clone();
                for index in range {
                    let Some(mode) = display.modes.get(index).cloned() else {
                        continue;
                    };
                    let is_current = current.as_ref() == Some(&mode);
                    let is_pending = this.pending_mode.as_ref() == Some(&mode);
                    items.push(
                        div()
                            .id(("mode", index))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_5()
                            .py(px(6.))
                            .cursor_pointer()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .when(is_pending, |this| this.bg(rgb(ACCENT_SOFT)))
                            .hover(|this| this.bg(rgb(ROW)))
                            .child(
                                div()
                                    .w(px(10.))
                                    .h(px(10.))
                                    .rounded_full()
                                    .when(is_current, |this| this.bg(rgb(ACCENT)))
                                    .when(!is_current, |this| this.bg(rgb(BORDER))),
                            )
                            .child(div().text_sm().child(format!("{} × {}", mode.width, mode.height)))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} Hz", mode.refresh)),
                            )
                            .when(is_current, |this| {
                                this.child(div().text_xs().text_color(rgb(ACCENT)).child("使用中"))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pending_mode = Some(mode.clone());
                                cx.notify();
                            })),
                    );
                }
                items
            }),
        )
        .h_full();

        let mut action = div()
            .id("apply-display")
            .px_3()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(rgb(ROW))
            .text_color(rgb(MUTED))
            .child("解像度を適用");

        if let Some(mode) = self.pending_mode.clone() {
            if Some(&mode) != current.as_ref() {
                action = action
                    .bg(rgb(ACCENT))
                    .text_color(rgb(BG))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(display) = this.displays.get(this.display_index) else {
                            return;
                        };
                        let device = display.device.clone();
                        let mode = mode.clone();
                        let _ = this.cmd_tx.send_blocking(Cmd::ApplyDisplay {
                            device,
                            mode,
                        });
                        this.status = "解像度を切り替え中…".into();
                        cx.notify();
                    }));
            }
        }

        let banner = if self.armed.is_some() {
            div()
                .flex()
                .items_center()
                .gap_3()
                .mx_5()
                .my_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(ACCENT_SOFT))
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .child(format!(
                            "{REVERT_SECONDS} 秒以内に確定しない場合、元の解像度に戻します"
                        )),
                )
                .child(
                    div()
                        .id("keep-display")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(ACCENT))
                        .text_color(rgb(BG))
                        .text_xs()
                        .cursor_pointer()
                        .child("このまま使う")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.cmd_tx.send_blocking(Cmd::KeepDisplay);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("revert-display")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(ROW))
                        .text_xs()
                        .cursor_pointer()
                        .child("元に戻す")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.cmd_tx.send_blocking(Cmd::RevertDisplayNow);
                            cx.notify();
                        })),
                )
        } else {
            div()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_sm().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "現在 {} / {} モード",
                                current
                                    .as_ref()
                                    .map(|mode| mode.label())
                                    .unwrap_or_else(|| "不明".into()),
                                mode_count
                            )),
                    )
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(MUTED)).child(device.clone()))
                    .child(action),
            )
            .child(tabs)
            .child(banner)
            .child(div().flex_1().min_h(px(0.)).child(list))
    }

    fn render_setting_row(&mut self, index: usize, row: SettingRow, cx: &mut Context<Self>) -> Div {
        let id = row.id;
        let value = self.pending.get(&id).copied().unwrap_or(row.current);
        let changed = self.pending.contains_key(&id);

        let mut controls: Vec<AnyElement> = Vec::new();
        if row.options.is_empty() {
            controls.push(
                div()
                    .id(("dec", index))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(ROW))
                    .cursor_pointer()
                    .child("-")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_pending(id, value.saturating_sub(1), cx);
                    }))
                    .into_any_element(),
            );
            controls.push(
                div()
                    .min_w(px(48.))
                    .text_center()
                    .child(value.to_string())
                    .into_any_element(),
            );
            controls.push(
                div()
                    .id(("inc", index))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(ROW))
                    .cursor_pointer()
                    .child("+")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_pending(id, value.saturating_add(1), cx);
                    }))
                    .into_any_element(),
            );
        } else {
            let binary = row.options == [0, 1];
            for option in row.options.iter().copied() {
                let selected = option == value;
                let label = if binary {
                    if option == 1 { "オン" } else { "オフ" }.to_string()
                } else {
                    option.to_string()
                };
                controls.push(
                    div()
                        .id(ElementId::named_usize("opt", index * 4096 + option as usize))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |this| this.bg(rgb(ACCENT)).text_color(rgb(BG)))
                        .when(!selected, |this| this.bg(rgb(ROW)).text_color(rgb(MUTED)))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_pending(id, option, cx);
                        }))
                        .into_any_element(),
                );
            }
        }

        div()
            .flex()
            .items_center()
            .gap_3()
            .px_5()
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().child(row.name.clone()))
                            .when(changed, |this| {
                                this.child(div().text_xs().text_color(rgb(WARN)).child("変更あり"))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(default_note(id, row.default, row.current)),
                    ),
            )
            .child(div().flex().items_center().gap_1().children(controls))
    }

    fn render_footer(&mut self, cx: &mut Context<Self>) -> Div {
        let pending = self.pending.len();
        let has_pending = pending > 0;
        let busy = self.busy;
        let on_settings = self.selection != Selection::Display;

        let apply = div()
            .id("apply")
            .px_3()
            .py_1()
            .rounded_md()
            .text_sm()
            .when(has_pending && !busy && on_settings, |this| {
                this.bg(rgb(ACCENT)).text_color(rgb(BG)).cursor_pointer()
            })
            .when(!(has_pending && !busy && on_settings), |this| {
                this.bg(rgb(ROW)).text_color(rgb(MUTED))
            })
            .child("適用")
            .on_click(cx.listener(|this, _, _, cx| {
                if this.pending.is_empty() || this.busy {
                    return;
                }
                let changes: Vec<(u32, u32)> =
                    this.pending.iter().map(|(id, value)| (*id, *value)).collect();
                let profile = this.current_profile_name();
                let count = changes.len();
                if this
                    .cmd_tx
                    .send_blocking(Cmd::Apply { profile, changes })
                    .is_ok()
                {
                    this.busy = true;
                    this.status = format!("{count} 件を書き込み中…");
                    cx.notify();
                }
            }));

        let discard = div()
            .id("discard")
            .px_3()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(rgb(ROW))
            .text_color(rgb(MUTED))
            .when(has_pending, |this| this.cursor_pointer())
            .child("破棄")
            .on_click(cx.listener(|this, _, _, cx| {
                this.pending.clear();
                cx.notify();
            }));

        div()
            .flex()
            .items_center()
            .gap_3()
            .px_5()
            .py_2()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(if self.fatal.is_some() {
                        rgb(WARN)
                    } else {
                        rgb(MUTED)
                    })
                    .child(self.fatal.clone().unwrap_or_else(|| self.status.clone())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("未適用 {pending} 件")),
            )
            .child(discard)
            .child(apply)
    }
}

fn default_note(id: u32, default: u32, current: u32) -> String {
    if default == current {
        format!("0x{id:08X}")
    } else {
        format!("0x{id:08X} · 既定 {default}")
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Panel::render(self, window, cx)
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(Panel::new),
        )
        .expect("failed to open window");
        cx.activate(true);
    });
}


