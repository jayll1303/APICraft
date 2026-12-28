//! Paints APICraft's own egui widgets in the active Craft theme: the colours come from the
//! theme's semantic colour tokens and the spacing, radii and sizes from its size tokens, so
//! APICraft follows the suite's light, dark and contrast themes and its density.

use craft::egui::{self, Color32, CornerRadius, Frame, Margin, Stroke, Ui, Visuals};
use craft::theme::{ColorToken, Tokens};
use craft::ui::runtime::env::Env;

/// Spacing, corner radii and sizes in logical pixels, read from the theme's size tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// Between tightly packed items.
    pub gap_tight: f32,
    /// Between items on one line, such as an icon and its label.
    pub gap_inline: f32,
    /// Between neighbouring controls in a bar.
    pub gap_item: f32,
    /// Between groups; also one level of tree indentation.
    pub gap_section: f32,
    /// Inside controls.
    pub pad_control: f32,
    /// Inside panels.
    pub pad_panel: f32,
    /// Inside chips and badges.
    pub pad_chip: f32,
    /// Small parts: pills, row highlights.
    pub radius_sm: f32,
    /// Buttons and fields.
    pub radius_control: f32,
    /// Popups, cards and raised surfaces.
    pub radius_surface: f32,
    /// A standard control's height.
    pub control_h: f32,
    /// A small control's height, such as an icon button.
    pub control_sm_h: f32,
    /// Inline icons.
    pub icon_sm: f32,
    /// Standard icons.
    pub icon_md: f32,
}

impl Metrics {
    /// The metrics of the theme `ui` is shown in.
    #[must_use]
    pub fn of(ui: &Ui) -> Self {
        Self::from_tokens(Env::of(ui).tokens.tokens())
    }

    fn from_tokens(t: &Tokens) -> Self {
        let (gap, pad, radius) = (&t.space.gap, &t.space.pad, &t.shape.radius);
        Self {
            gap_tight: gap.tight,
            gap_inline: gap.inline,
            gap_item: gap.item,
            gap_section: gap.section,
            pad_control: pad.control,
            pad_panel: pad.regular + gap.inline,
            pad_chip: pad.chip,
            radius_sm: radius.sm,
            radius_control: radius.control,
            radius_surface: radius.surface,
            control_h: t.size.control.md + gap.inline,
            control_sm_h: t.size.control.sm,
            icon_sm: t.size.icon.sm + gap.tight,
            icon_md: t.size.icon.md,
        }
    }
}

/// An egui corner radius of `r` logical pixels.
#[must_use]
pub fn corner(r: f32) -> CornerRadius {
    // Radii are small positive numbers; the clamp keeps the conversion exact.
    CornerRadius::same(r.round().clamp(0.0, f32::from(u8::MAX)) as u8)
}

/// An egui margin of `x` logical pixels at the sides and `y` above and below.
#[must_use]
pub fn margin(x: f32, y: f32) -> Margin {
    // Paddings are small positive numbers; the clamp keeps the conversion exact.
    let px = |v: f32| v.round().clamp(0.0, f32::from(i8::MAX)) as i8;
    Margin::symmetric(px(x), px(y))
}

/// The colours and metrics APICraft draws with, read from the theme.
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
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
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
    /// Spacing, radii and sizes.
    pub m: Metrics,
}

fn c32(tokens: &Tokens, token: ColorToken) -> Color32 {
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
        let base = c32(t, ColorToken::SurfacePanel);
        let dark = luminance(base) < 0.5;
        let accent = c32(t, ColorToken::AccentSolid);
        let text = c32(t, ColorToken::TextNormal);
        // Craft can give chrome and paper identical greys. Separate navigation
        // from editable content with a small tint of the active accent.
        let panel = if dark {
            base.lerp_to_gamma(Color32::BLACK, 0.62)
                .lerp_to_gamma(accent, 0.05)
        } else {
            base.lerp_to_gamma(Color32::WHITE, 0.94)
        };
        let chrome = panel.lerp_to_gamma(
            if dark { Color32::BLACK } else { accent },
            if dark { 0.23 } else { 0.045 },
        );
        let sunken = if dark {
            chrome
        } else {
            c32(t, ColorToken::SurfaceSunken)
        };
        let accent_text = c32(t, ColorToken::AccentText);
        let solid = accent.lerp_to_gamma(Color32::BLACK, 0.23);
        Self {
            dark,
            panel,
            sunken,
            chrome,
            text,
            raised: if dark {
                panel.lerp_to_gamma(text, 0.05)
            } else {
                sunken
            },
            muted: text.lerp_to_gamma(panel, if dark { 0.29 } else { 0.34 }),
            faint: text.lerp_to_gamma(panel, 0.43),
            border: panel.lerp_to_gamma(text, 0.23),
            divider: panel.lerp_to_gamma(text, 0.14),
            accent: solid,
            accent_hover: solid.lerp_to_gamma(Color32::BLACK, 0.12),
            accent_pressed: solid.lerp_to_gamma(Color32::BLACK, 0.24),
            accent_text,
            on_accent: c32(t, ColorToken::TextOnAccent),
            selected: panel.lerp_to_gamma(accent, if dark { 0.25 } else { 0.14 }),
            hover: panel.lerp_to_gamma(accent, if dark { 0.16 } else { 0.08 }),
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
            m: Metrics::from_tokens(t),
        }
    }

    /// The window chrome around the work area: the sidebar and the tab strip.
    pub fn frame_chrome(&self) -> Frame {
        Frame::new()
            .fill(self.chrome)
            .inner_margin(margin(self.m.pad_panel, self.m.pad_panel))
    }

    /// A docked work panel: the request editor and the response.
    pub fn frame_panel(&self) -> Frame {
        Frame::new()
            .fill(self.panel)
            .inner_margin(margin(self.m.pad_panel, self.m.pad_panel))
    }

    /// A recessed well that holds input, such as a search field.
    pub fn frame_sunken(&self) -> Frame {
        Frame::new()
            .fill(self.sunken)
            .stroke(Stroke::new(1.0, self.divider))
            .corner_radius(corner(self.m.radius_control))
            .inner_margin(margin(self.m.pad_control, self.m.gap_tight))
    }

    /// A card that stands above the panel, such as the start screen's.
    pub fn frame_raised(&self) -> Frame {
        Frame::new()
            .fill(self.raised)
            .stroke(Stroke::new(1.0, self.border))
            .corner_radius(corner(self.m.radius_surface))
            .inner_margin(margin(self.m.gap_section * 2.0, self.m.gap_section * 2.0))
    }

    /// egui visuals in this palette.
    #[must_use]
    pub fn visuals(&self, ui: &Ui) -> Visuals {
        let env = Env::of(ui);
        let t = env.tokens.tokens();
        let control = self.sunken;
        let control_edge = self.border;
        let pressed = self.selected;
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
        v.window_corner_radius = corner(self.m.radius_surface);
        v.menu_corner_radius = corner(self.m.radius_surface);
        let radius = corner(self.m.radius_control);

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
            c.lerp_to_gamma(self.text, 0.34)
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
            // The server opened a WebSocket.
            101 | 200..=299 => self.good,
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
    let style = ui.style_mut();
    style.visuals = visuals;
    for (role, font) in &mut style.text_styles {
        let min = match role {
            egui::TextStyle::Small => 12.0,
            egui::TextStyle::Body | egui::TextStyle::Button | egui::TextStyle::Monospace => 14.0,
            _ => continue,
        };
        font.size = font.size.max(min);
    }
    style.spacing.item_spacing.y = palette.m.gap_inline;
    style.spacing.button_padding = egui::vec2(palette.m.pad_control, palette.m.gap_tight);
    palette
}

/// Monospace text in `color`.
#[must_use]
pub fn mono(text: impl Into<String>, color: Color32) -> egui::RichText {
    egui::RichText::new(text.into()).monospace().color(color)
}
