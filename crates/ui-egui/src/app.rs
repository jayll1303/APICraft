//! The desktop app: a Craft shell window around the workbench, with background runs, native
//! folder pickers, saved preferences and notices shown as toasts.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use apicraft_engine::{HttpTransport, RunResult, TokenView};
use craft::behavior::placement::Defaults;
use craft::dialogs::{Answer, Dialogs, FileDialog, Wake};
use craft::egui::{self, Ui};
use craft::settings::{Location, SaveStatus, SettingsStore};
use craft::theme::variant::Tone;
use craft::ui::runtime::env::{RootEnv, WindowKey};
use craft::ui::runtime::frame::FrameInput;
use craft::ui::runtime::toast::{self, Toast};
use craft::ui::shell::app::{AppSpec, ShellApp};
use craft::ui::shell::embed::CloseDecision;
use craft::ui::shell::title_bar::TitleBar;
use craft::ui::shell::{AppShell, Title};
use craft::window::{
    Prefix,
    policy::{self, TitleBarPref},
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};

use crate::icons::{Icon, bar_button, bar_text_button};
use crate::palette::{PaletteAction, PaletteState, PaletteTarget};
use crate::prefs::{ThemeChoice, UiPrefs};
use crate::state::{Dialog, NoticeKind, RunTicket, Workbench};
use crate::theme;
use crate::view::{self, Requests};

/// The app id the launcher and the window manager know the app by.
pub const APP_ID: &str = "dev.jayll1303.apicraft";

/// What a folder picked in a native dialog is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Open,
    Create,
    Import,
}

/// Stands in for a parent window: dialogs then show as their own windows.
struct NoWindow;

impl HasWindowHandle for NoWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

impl HasDisplayHandle for NoWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

/// A finished run handed back by a worker thread.
enum Done {
    Request(RunTicket, RunResult),
    RunnerStep(PathBuf, RunResult),
    Login(Arc<AtomicBool>, Result<TokenView, String>),
}

struct App {
    wb: Workbench,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    dialogs: Option<Dialogs<Pick>>,
    ctx: Option<egui::Context>,
    /// Where [`Workbench::prefs`] is loaded from and saved to.
    prefs: SettingsStore<UiPrefs>,
    /// The command palette over the window.
    palette: PaletteState,
}

/// The palette's keyboard shortcut, as the platform writes it.
const PALETTE_TIP: &str = if cfg!(target_os = "macos") {
    "Search actions and requests (Cmd+K)"
} else {
    "Search actions and requests (Ctrl+K)"
};

impl App {
    fn new(open: Option<PathBuf>) -> Self {
        let (done_tx, done_rx) = channel();
        let (prefs, report) = SettingsStore::<UiPrefs>::open(Location::Auto);
        // Preferences are optional: when they cannot be read or saved the app runs on defaults
        // or in memory, and the reason goes to the log.
        if report.has_problems()
            || report.warning.is_some()
            || prefs.is_read_only()
            || !prefs.is_persistent()
        {
            eprintln!("apicraft: preferences: {report:?}");
        }
        let mut wb = Workbench::new();
        wb.prefs = prefs.get().clone().sanitized();
        wb.session.set_keychain(apicraft_engine::system_keychain());
        wb.session.set_browser(apicraft_engine::system_browser());
        if let Some(path) = open {
            wb.open_collection(path);
        }
        Self {
            wb,
            done_tx,
            done_rx,
            dialogs: None,
            ctx: None,
            prefs,
            palette: PaletteState::default(),
        }
    }

    /// Writes pending preference changes now; for closing the window. A read-only store was
    /// already reported when it opened.
    fn flush_prefs(&mut self) {
        self.prefs.set(self.wb.prefs.clone());
        if self.prefs.is_read_only() {
            return;
        }
        if let Err(e) = self.prefs.flush() {
            eprintln!("apicraft: could not save preferences: {e}");
        }
    }

    /// Shows the notice the last pass left, if any, as a toast in the main window.
    fn post_notice(&mut self, ctx: &egui::Context) {
        let Some(notice) = self.wb.notice.take() else {
            return;
        };
        let tone = match notice.kind {
            NoticeKind::Info => Tone::Info,
            NoticeKind::Good => Tone::Good,
            NoticeKind::Bad => Tone::Bad,
        };
        toast::post(ctx, &WindowKey::main(), Toast::new(notice.text).tone(tone));
    }

    /// Does `work` on a worker thread and hands its result to the UI thread.
    fn spawn(&mut self, work: impl FnOnce(&dyn HttpTransport) -> Done + Send + 'static) -> bool {
        let transport: Arc<dyn HttpTransport> = self.wb.session.transport();
        let tx = self.done_tx.clone();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name(String::from("apicraft-run"))
            .spawn(move || {
                // The window may be gone; then nobody waits for the answer.
                let _ = tx.send(work(transport.as_ref()));
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
        if let Err(e) = &spawned {
            self.wb
                .say(NoticeKind::Bad, format!("Could not start the run: {e}"));
        }
        spawned.is_ok()
    }

    /// Gets an OAuth 2 token for the open request.
    fn login(&mut self) {
        let Some(plan) = self.wb.start_login() else {
            return;
        };
        if !self.spawn(move |transport| Done::Login(plan.cancelled(), plan.execute(transport))) {
            self.wb.login = None;
        }
    }

    fn send(&mut self) {
        let Some((ticket, plan)) = self.wb.start_run() else {
            return;
        };
        let failed_ticket = ticket.clone();
        if !self.spawn(move |transport| Done::Request(ticket, plan.execute(transport))) {
            self.wb.cancel_run(&failed_ticket);
        }
    }

    fn take_results(&mut self) {
        while let Ok(done) = self.done_rx.try_recv() {
            match done {
                Done::Request(ticket, result) => self.wb.finish_run(&ticket, result),
                Done::RunnerStep(path, result) => self.wb.finish_runner_step(path, result),
                Done::Login(login, result) => self.wb.finish_login(&login, result),
            }
        }
        if let Some((path, plan)) = self.wb.next_runner_step() {
            let failed_path = path.clone();
            if !self.spawn(move |transport| Done::RunnerStep(path, plan.execute(transport))) {
                self.wb.abort_runner(&failed_path);
            }
        }
    }

    fn take_picks(&mut self) {
        let Some(dialogs) = self.dialogs.as_mut() else {
            return;
        };
        for (pick, answer) in dialogs.take_answers() {
            match answer {
                Answer::Paths(paths) if pick == Pick::Import => self.wb.import(paths),
                Answer::Paths(paths) => {
                    if let Some(path) = paths.into_iter().next() {
                        match pick {
                            Pick::Open => {
                                self.wb.open_collection(path);
                            }
                            Pick::Create => {
                                self.wb.create_collection(path);
                            }
                            Pick::Import => {}
                        }
                    }
                }
                Answer::Unavailable(why) => {
                    self.wb.say(
                        NoticeKind::Bad,
                        format!("No folder picker ({why}); type the path instead"),
                    );
                }
                _ => {}
            }
        }
    }

    fn ask(&mut self, pick: Pick) {
        let dialog = match pick {
            Pick::Open => FileDialog::folder().title("Open a collection folder"),
            Pick::Create => {
                FileDialog::folder().title("Choose an empty folder for the new collection")
            }
            Pick::Import => FileDialog::open_many()
                .title("Import an OpenAPI file, a Postman collection with its environments, or an Insomnia export")
                .filter("OpenAPI, Postman or Insomnia", &["json", "yaml", "yml"]),
        };
        if let Some(d) = self.dialogs.as_mut() {
            d.ask(dialog, pick);
        }
    }

    fn shortcuts(&mut self, ui: &Ui, req: &mut Requests) {
        let (send, save, close, palette) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::S),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::W),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::K),
            )
        });
        if palette {
            self.palette.toggle();
        }
        if send {
            req.send = true;
        }
        if save {
            self.wb.save_active();
        }
        if close && let Some(i) = self.wb.active_tab {
            self.wb.close_tab(i);
        }
    }

    fn body(&mut self, ui: &mut Ui) {
        let palette = theme::apply(ui);
        let mut req = Requests::default();
        if std::mem::take(&mut self.wb.palette_requested) {
            self.palette.open();
        }
        self.shortcuts(ui, &mut req);
        // The palette's keys are taken before the views and dialogs see them; the palette itself
        // is drawn last so it sits above them and keeps the keyboard focus.
        self.palette.capture_keys(ui.ctx());
        if self.wb.has_collection() {
            view::workbench(ui, &mut self.wb, &palette, &mut req);
        } else {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(palette.panel))
                .show(ui, |ui| {
                    view::start_screen(ui, &mut self.wb, &palette, &mut req)
                });
        }
        crate::dialogs::show(ui, &mut self.wb, &palette);
        if self.palette.is_open() {
            let items = crate::palette::items(&self.wb);
            if let Some(target) = crate::palette::show(ui, &palette, &mut self.palette, &items) {
                self.run_palette(ui, target, &mut req);
            }
        }
        if req.send {
            self.send();
        }
        if req.stop {
            self.wb.stop_active();
        }
        if req.login {
            self.login();
        }
        if let Some(text) = req.copy {
            ui.ctx().copy_text(text);
            self.wb.say(NoticeKind::Good, "Copied");
        }
        if req.pick_open_folder {
            self.ask(Pick::Open);
        }
        if req.pick_new_folder {
            self.ask(Pick::Create);
        }
        if req.pick_import {
            self.ask(Pick::Import);
        }
    }

    /// Does what a palette item stands for, through the same methods and requests as the
    /// buttons and shortcuts.
    fn run_palette(&mut self, ui: &Ui, target: PaletteTarget, req: &mut Requests) {
        let action = match target {
            PaletteTarget::Request(path) => {
                self.wb.open_request(&path);
                return;
            }
            PaletteTarget::Action(action) => action,
        };
        match action {
            PaletteAction::OpenCollection => req.pick_open_folder = true,
            PaletteAction::NewCollection => req.pick_new_folder = true,
            PaletteAction::Import => req.pick_import = true,
            PaletteAction::SaveSnapshot => self.wb.snapshot_active(),
            PaletteAction::CompareSnapshot => self.wb.diff_active(),
            PaletteAction::SuggestAssertions => self.wb.suggest_active(),
            PaletteAction::RunAll => self.wb.run_collection(None),
            PaletteAction::History => self.wb.dialog = Some(Dialog::History),
            PaletteAction::Cookies => self.wb.show_cookies(false),
            PaletteAction::Agent => {
                self.wb.dialog = Some(Dialog::Agent {
                    reason: String::new(),
                });
            }
            PaletteAction::Environments => self.wb.edit_environments(),
            PaletteAction::NewRequest => {
                self.wb.dialog = Some(Dialog::new_request(PathBuf::new()));
            }
            PaletteAction::NewFolder => {
                self.wb.dialog = Some(Dialog::NewFolder {
                    parent: PathBuf::new(),
                    name: String::new(),
                });
            }
            PaletteAction::Reload => self.wb.reload(),
            PaletteAction::Save => self.wb.save_active(),
            PaletteAction::Send => req.send = true,
            PaletteAction::CopyCurl => {
                if let Some(command) = self.wb.copy_curl() {
                    ui.ctx().copy_text(command);
                }
            }
            PaletteAction::CloseTab => {
                if let Some(i) = self.wb.active_tab {
                    self.wb.close_tab(i);
                }
            }
            PaletteAction::ToggleTheme => {
                self.wb.prefs.theme = self.wb.prefs.theme.toggled();
                ui.ctx().request_repaint();
            }
            PaletteAction::CloseCollection => self.wb.close_collection(),
            PaletteAction::About => self.wb.dialog = Some(Dialog::About),
        }
    }
}

impl ShellApp for App {
    fn frame_input(&mut self) -> FrameInput {
        FrameInput::new(RootEnv::new().mode(self.wb.prefs.theme.mode()))
    }

    fn tick(&mut self, now: Instant) -> Option<Instant> {
        let result = self.prefs.tick(now);
        if let SaveStatus::Failed(e) = &result.status {
            eprintln!("apicraft: could not save preferences, will retry: {e}");
        }
        result.next_deadline
    }

    fn close_requested(&mut self) -> CloseDecision {
        self.wb.stop_runs();
        self.flush_prefs();
        CloseDecision::Close
    }

    fn ui(&mut self, ui: &mut Ui) {
        if self.ctx.is_none() {
            let ctx = ui.ctx().clone();
            let wake_ctx = ctx.clone();
            self.dialogs = Some(Dialogs::new(Wake::new(move || wake_ctx.request_repaint())));
            self.ctx = Some(ctx);
        }
        self.take_results();
        self.take_picks();
        self.wb.poll_agents(Instant::now());

        AppShell::new(WindowKey::main())
            .title_bar(
                |_| None,
                |ui, _, s: &mut App| {
                    s.title_bar(ui);
                },
            )
            .body_label("Workbench")
            .body(|ui: &mut Ui, _cx, s: &mut App| s.body(ui))
            .status(
                true,
                |_| None,
                |ui: &mut Ui, _cx, s: &mut App| {
                    let palette = theme::apply(ui);
                    ui.painter().rect_filled(ui.max_rect(), 0.0, palette.chrome);
                    view::status_bar(ui, &s.wb, &palette);
                },
            )
            .show(ui, self);

        self.prefs.set(self.wb.prefs.clone());
        self.post_notice(ui.ctx());
        if let Some(d) = self.dialogs.as_mut() {
            d.show_pending(None::<&NoWindow>);
        }
        // Agents work in their own process; look at the agent folder again soon.
        ui.ctx().request_repaint_after(crate::state::AGENT_POLL);
        if self.wb.tabs.iter().any(|t| t.running) || self.wb.runner_progress().is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // The window may go without a close request (the process ends); save what is pending.
        self.wb.stop_runs();
        self.flush_prefs();
    }
}

impl App {
    fn title_bar(&mut self, ui: &mut Ui) {
        let p = theme::apply(ui);
        let theme = self.wb.prefs.theme;
        let mut search = false;
        let mut toggle = false;
        let mut open_agent = false;
        let mut import = false;
        let waiting = self.wb.agents.approvals.len();
        let result = TitleBar::new()
            .surface(craft::ui::style::SurfaceKind::Background)
            .show_titled(
                ui,
                Title::new("APICraft"),
                |ui, _| {
                    ui.spacing_mut().item_spacing.x = p.m.gap_inline;
                    let menu = bar_button(ui, Icon::Palette, p.text, p.hover, "Main menu");
                    egui::Popup::menu(&menu).show(|ui| {
                        ui.set_min_width(p.m.control_h * 6.0);
                        if self.wb.has_collection() {
                            if ui.button("New request…").clicked() {
                                self.wb.dialog = Some(Dialog::new_request(PathBuf::new()));
                            }
                            if ui.button("Edit environments…").clicked() {
                                self.wb.edit_environments();
                            }
                            if ui.button("Run collection").clicked() {
                                self.wb.run_collection(None);
                            }
                            if ui.button("History").clicked() {
                                self.wb.dialog = Some(Dialog::History);
                            }
                            if ui.button("Cookies…").clicked() {
                                self.wb.show_cookies(false);
                            }
                            if ui.button("Import…").clicked() {
                                import = true;
                            }
                        }
                        let label = if waiting == 0 {
                            String::from("Agent…")
                        } else {
                            format!("Agent… ({waiting} waiting)")
                        };
                        if ui.button(label).clicked() {
                            self.wb.dialog = Some(Dialog::Agent {
                                reason: String::new(),
                            });
                        }
                        ui.separator();
                        if ui.button("About APICraft").clicked() {
                            self.wb.dialog = Some(Dialog::About);
                        }
                    });
                    self.collection_menu(ui, &p);
                },
                |ui, _| {
                    ui.spacing_mut().item_spacing.x = p.m.gap_tight;
                    if waiting > 0 {
                        let label = if waiting == 1 {
                            String::from("1 agent approval")
                        } else {
                            format!("{waiting} agent approvals")
                        };
                        open_agent |= bar_text_button(
                            ui,
                            egui::RichText::new(label).color(p.warn).strong(),
                            p.hover,
                            Some(p.warn),
                            p.m.control_h * 8.0,
                            "An agent is waiting for you to approve a request",
                        )
                        .clicked();
                    }
                    search |= bar_button(ui, Icon::Search, p.text, p.hover, PALETTE_TIP).clicked();
                    let (glyph, tip) = match theme {
                        ThemeChoice::Light => (Icon::Moon, "Use the dark theme"),
                        ThemeChoice::Dark => (Icon::Sun, "Use the light theme"),
                    };
                    toggle |= bar_button(ui, glyph, p.text, p.hover, tip).clicked();
                    ui.add_space(p.m.gap_item);
                },
            );
        if result.close_requested {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.wb.palette_requested |= search;
        if import {
            self.ask(Pick::Import);
        }
        if open_agent {
            self.wb.dialog = Some(Dialog::Agent {
                reason: String::new(),
            });
        }
        if toggle {
            self.wb.prefs.theme = theme.toggled();
            ui.ctx().request_repaint();
        }
    }

    fn collection_menu(&mut self, ui: &mut Ui, p: &theme::Palette) {
        let current = self.wb.session.active_collection();
        let name = current.map_or("Collections", |c| c.name.as_str());
        let button = bar_text_button(
            ui,
            egui::RichText::new(name).strong().color(p.text),
            p.hover,
            None,
            p.m.control_h * 8.0,
            "Switch collection",
        );
        let arrow = bar_button(ui, Icon::ChevronDown, p.muted, p.hover, "Switch collection");
        let trigger = button.union(arrow);
        let root = current.and_then(|c| std::path::absolute(&c.root).ok());
        egui::Popup::menu(&trigger).show(|ui| {
            ui.set_width(p.m.control_h * 9.0);
            let dirty = self.wb.tabs.iter().any(|tab| tab.is_dirty());
            if dirty {
                ui.label(
                    egui::RichText::new("Save or close edited tabs before switching.")
                        .small()
                        .color(p.muted),
                );
            }
            ui.add_enabled_ui(!dirty, |ui| {
                if ui.button("Open collection…").clicked() {
                    self.ask(Pick::Open);
                }
                if ui.button("New collection…").clicked() {
                    self.ask(Pick::Create);
                }
                if self.wb.has_collection() && ui.button("Close collection").clicked() {
                    self.wb.close_collection();
                }
                if !self.wb.prefs.recent.is_empty() {
                    ui.separator();
                    ui.label(
                        egui::RichText::new("Recent collections")
                            .small()
                            .color(p.muted),
                    );
                    for path in self.wb.prefs.recent_paths() {
                        let selected = root.as_ref() == Some(&path);
                        let label = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        if ui
                            .add(egui::Button::selectable(selected, label.as_ref()).truncate())
                            .on_hover_text(path.display().to_string())
                            .clicked()
                            && !selected
                        {
                            self.wb.open_collection(path);
                            break;
                        }
                    }
                }
            });
        });
    }
}

/// Opens the APICraft window and runs until it closes. `open` is a collection folder to open
/// at start.
///
/// # Errors
/// Returns the reason when the window or its renderer cannot start.
pub fn run(open: Option<PathBuf>) -> Result<(), String> {
    let spec = AppSpec::new(
        APP_ID,
        "APICraft",
        Defaults::new([1280.0, 800.0], [820.0, 520.0]),
    );
    let frame = policy::decide_for(
        Prefix::new("APICRAFT"),
        spec.shell_info.backend,
        TitleBarPref::Integrated,
    );
    let spec = spec
        .frame(frame)
        .icon(include_bytes!("../../../assets/brand/apicraft-128.png"));
    crate::launch::run(spec, move |_| App::new(open)).map_err(|e| e.to_string())
}
