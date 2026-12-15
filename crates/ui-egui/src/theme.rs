//! Paints APICraft's own egui widgets in the active Craft theme: the colours come from the
//! theme's semantic tokens, so APICraft follows the suite's light, dark and contrast themes.

use craft::egui::{self, Color32, CornerRadius, Stroke, Ui, Visuals};
use craft::theme::ColorToken;
use craft::ui::runtime::env::Env;

/// The colours APICraft draws with, read from the theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub panel: Color32,
    pub sunken: Color32,
    pub raised: Color32,
    pub chrome: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub on_accent: Color32,
    pub selected: Color32,
    pub hover: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
    pub info: Color32,
    pub good_bg: Color32,
    pub bad_bg: Color32,
    pub data_green: Color32,
    pub data_yellow: Color32,
    pub data_blue: Color32,
    pub data_magenta: Color32,
    pub data_red: Color32,
    pub data_cyan: Color32,
}

fn c32(tokens: &craft::theme::Tokens, token: ColorToken) -> Color32 {
    let [r, g, b, a] = tokens.color(token).0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn luminance(c: Color32) -> f32 {
    (0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b())) / 255.0
}

impl Palette {
    /// The palette of the theme `ui` is shown in.
    #[must_use]
    pub fn of(ui: &Ui) -> Self {
        let env = Env::of(ui);
        let t = env.tokens.tokens();
        let panel = c32(t, ColorToken::SurfacePanel);
        Self {
            dark: luminance(panel) < 0.5,
            panel,
            sunken: c32(t, ColorToken::SurfaceSunken),
            raised: c32(t, ColorToken::SurfaceRaised),
            chrome: c32(t, ColorToken::SurfaceChrome),
            text: c32(t, ColorToken::TextNormal),
            muted: c32(t, ColorToken::TextMuted),
            faint: c32(t, ColorToken::TextFaint),
            border: c32(t, ColorToken::LineBorder),
            divider: c32(t, ColorToken::LineDivider),
            accent: c32(t, ColorToken::AccentSolid),
            accent_text: c32(t, ColorToken::AccentText),
            on_accent: c32(t, ColorToken::TextOnAccent),
            selected: c32(t, ColorToken::StateSelected),
            hover: c32(t, ColorToken::StateHover),
            good: c32(t, ColorToken::StatusGoodFg),
            warn: c32(t, ColorToken::StatusWarnFg),
            bad: c32(t, ColorToken::StatusBadFg),
            info: c32(t, ColorToken::StatusInfoFg),
            good_bg: c32(t, ColorToken::StatusGoodBg),
            bad_bg: c32(t, ColorToken::StatusBadBg),
            data_green: c32(t, ColorToken::DataGreen),
            data_yellow: c32(t, ColorToken::DataYellow),
            data_blue: c32(t, ColorToken::DataBlue),
            data_magenta: c32(t, ColorToken::DataMagenta),
            data_red: c32(t, ColorToken::DataRed),
            data_cyan: c32(t, ColorToken::DataCyan),
        }
    }

    /// egui visuals in this palette.
    #[must_use]
    pub fn visuals(&self, ui: &Ui) -> Visuals {
        let env = Env::of(ui);
        let t = env.tokens.tokens();
        let control = c32(t, ColorToken::SurfaceControl);
        let control_edge = c32(t, ColorToken::LineControlEdge);
        let pressed = c32(t, ColorToken::StatePressed);
        let focus = c32(t, ColorToken::LineFocus);
        let selection = c32(t, ColorToken::StateTextSelection);
        let caret = c32(t, ColorToken::OverlayCaret);

        let mut v = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        v.panel_fill = self.panel;
        v.window_fill = self.raised;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.extreme_bg_color = self.sunken;
        v.text_edit_bg_color = Some(self.sunken);
        v.code_bg_color = self.sunken;
        v.faint_bg_color = c32(t, ColorToken::StateStripe);
        v.hyperlink_color = self.accent_text;
        v.warn_fg_color = self.warn;
        v.error_fg_color = self.bad;
        v.selection.bg_fill = selection;
        v.selection.stroke = Stroke::new(1.0, focus);
        v.text_cursor.stroke = Stroke::new(2.0, caret);
        let radius = CornerRadius::same(4);

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = self.panel;
        w.noninteractive.weak_bg_fill = self.panel;
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.divider);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        w.inactive.bg_fill = control;
        w.inactive.weak_bg_fill = control;
        w.inactive.bg_stroke = Stroke::new(1.0, control_edge);
        w.inactive.fg_stroke = Stroke::new(1.0, self.text);
        w.hovered.bg_fill = self.hover;
        w.hovered.weak_bg_fill = self.hover;
        w.hovered.bg_stroke = Stroke::new(1.0, self.border);
        w.hovered.fg_stroke = Stroke::new(1.5, self.text);
        w.active.bg_fill = pressed;
        w.active.weak_bg_fill = pressed;
        w.active.bg_stroke = Stroke::new(1.0, focus);
        w.active.fg_stroke = Stroke::new(2.0, self.text);
        w.open.bg_fill = self.raised;
        w.open.weak_bg_fill = self.raised;
        w.open.bg_stroke = Stroke::new(1.0, self.border);
        w.open.fg_stroke = Stroke::new(1.0, self.text);
        for state in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            state.corner_radius = radius;
        }
        v
    }

    /// A data colour made readable as text on this palette's surfaces: chart colours are tuned
    /// for fills, so on light themes they are darkened.
    #[must_use]
    pub fn readable(&self, c: Color32) -> Color32 {
        if self.dark {
            c
        } else {
            let k = |v: u8| (f32::from(v) * 0.6) as u8;
            Color32::from_rgb(k(c.r()), k(c.g()), k(c.b()))
        }
    }

    /// The colour of an HTTP method's label.
    #[must_use]
    pub fn method(&self, method: &str) -> Color32 {
        self.readable(self.method_fill(method))
    }

    fn method_fill(&self, method: &str) -> Color32 {
        match method {
            "GET" => self.data_green,
            "POST" => self.data_yellow,
            "PUT" => self.data_blue,
            "PATCH" => self.data_magenta,
            "DELETE" => self.data_red,
            _ => self.data_cyan,
        }
    }

    /// The colour of a status code.
    #[must_use]
    pub fn status(&self, status: u16) -> Color32 {
        match status {
            200..=299 => self.good,
            300..=399 => self.info,
            400..=499 => self.warn,
            _ => self.bad,
        }
    }
}

/// Applies the theme to `ui` and to the context's popups; returns the palette.
pub fn apply(ui: &mut Ui) -> Palette {
    let palette = Palette::of(ui);
    let visuals = palette.visuals(ui);
    if ui.ctx().global_style().visuals != visuals {
        ui.ctx().set_visuals(visuals.clone());
    }
    ui.style_mut().visuals = visuals;
    palette
}

/// Monospace text in `color`.
#[must_use]
pub fn mono(text: impl Into<String>, color: Color32) -> egui::RichText {
    egui::RichText::new(text.into()).monospace().color(color)
}
