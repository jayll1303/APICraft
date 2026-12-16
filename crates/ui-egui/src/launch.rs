//! Opens the root window through eframe directly, so the Craft suite's GPU start-up choices
//! (`craft::gpu::configure`) are set before wgpu creates its instance.
//!
//! The shell's own `run` keeps eframe's default backends, which include Vulkan. On some Windows
//! machines creating the Vulkan instance stalls before the first frame, so the window never
//! appears. `craft::gpu::configure` probes DirectX 12 first and starts on it alone when a usable
//! GPU is there, falls back to OpenGL otherwise, and lets `WGPU_BACKEND` override both. The rest
//! mirrors the shell's start: the same native options, runtime install and per-frame driver.

use craft::behavior::placement::{Placement, place};
use craft::egui::{Context, Ui};
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::runtime::InstallSpec;
use craft::ui::runtime::env::SystemReader;
use craft::ui::runtime::frame::request_repaint_after;
use craft::ui::runtime::motion;
use craft::ui::shell::app::{AppSpec, ShellApp, native_options, restore_position_with_defaults};
use craft::ui::shell::embed;
use craft::window::restore::MAIN;

/// Runs `make`'s app in `spec`'s root window until it closes.
pub(crate) fn run<A: ShellApp + 'static>(
    spec: AppSpec,
    make: impl FnOnce(&Context) -> A + 'static,
) -> eframe::Result {
    let mut options = native_options(&spec);
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        craft::gpu::configure(setup);
    }
    let title = spec.app_id.clone();
    eframe::run_native(&title, options, Box::new(create(spec, make)))
}

/// The root window's saved placement, else the defaults. Monitors are not known before the
/// window exists, so the saved geometry is kept as it is.
fn root_placement(spec: &AppSpec) -> Placement {
    let saved = spec
        .placement
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(MAIN);
    place(saved.as_ref(), &[], None, &spec.defaults)
}

type Created = Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>>;

/// Restores the window's placement, installs the Craft runtime on eframe's context, then builds
/// the app with `make`.
fn create<A: ShellApp + 'static>(
    spec: AppSpec,
    make: impl FnOnce(&Context) -> A + 'static,
) -> impl FnOnce(&eframe::CreationContext<'_>) -> Created {
    move |cc| {
        if let Some(window) = cc.winit_window() {
            restore_position_with_defaults(window, &root_placement(&spec), &spec.defaults);
        }
        let ctx = cc.egui_ctx.clone();
        let system = SystemReader::start(move || ctx.request_repaint());
        let mut install = InstallSpec::new(spec.shell_info, spec.window_system)
            .placement(spec.placement)
            .system(system)
            .app_id(spec.app_id.clone())
            .open_links(craft::platform::open::open_external);
        if let Some(decision) = spec.frame {
            install = install.frame(decision);
        }
        let fonts = UiFonts::new(&I18nScripts);
        embed::install(&cc.egui_ctx, install, &fonts)
            .map_err(|error| format!("the runtime could not be installed: {error}"))?;
        Ok(Box::new(Driver {
            app: make(&cc.egui_ctx),
        }))
    }
}

/// Drives a [`ShellApp`] from eframe's frame callbacks, as the shell does.
struct Driver<A> {
    app: A,
}

impl<A: ShellApp> eframe::App for Driver<A> {
    fn raw_input_hook(&mut self, ctx: &Context, _: &mut craft::egui::RawInput) {
        embed::before_input(ctx, |output| {
            self.app.output(output);
            self.app.frame_input()
        });
    }

    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.app.logic(ctx);
        let now = motion::now();
        if let Some(due) = self.app.tick(now) {
            request_repaint_after(ctx, due.saturating_duration_since(now).as_secs_f64());
        }
        embed::logic(ctx, || self.app.close_requested());
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }
}
