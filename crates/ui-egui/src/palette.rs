//! The command palette: one search field over the workbench's actions and the open collection's
//! requests. Building the list and ranking it are pure functions, so they are tested without a
//! window; [`show`] only draws the overlay and reports what was chosen.

use std::path::{Path, PathBuf};

use craft::egui::{
    self, Align, Align2, FontId, Key, Layout, Modifiers, Rect, Response, RichText, Sense, Ui,
    UiBuilder, Vec2, vec2,
};
use craft::ui::runtime::env::Env;

use crate::icons::{Icon, paint};
use crate::prefs::ThemeChoice;
use crate::state::Workbench;
use crate::theme::{Palette, corner, margin};
use crate::widgets::{method_pill, search_field};

/// The most results [`filter`] returns, so a large collection stays quick to draw.
pub const MAX_RESULTS: usize = 50;

/// The palette's width in logical pixels, when the window is wide enough.
const WIDTH: f32 = 560.0;

/// How many rows show before the list scrolls.
const VISIBLE_ROWS: f32 = 10.0;

/// A workbench action the palette can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteAction {
    OpenCollection,
    NewCollection,
    RunAll,
    History,
    Cookies,
    ImportOpenApi,
    SaveSnapshot,
    CompareSnapshot,
    SuggestAssertions,
    Agent,
    Environments,
    NewRequest,
    NewFolder,
    Reload,
    Save,
    Send,
    CopyCurl,
    CloseTab,
    ToggleTheme,
    CloseCollection,
    About,
}

impl PaletteAction {
    /// The action's name and a short note on what it does; the theme switch names the theme it
    /// moves to.
    #[must_use]
    pub fn text(self, theme: ThemeChoice) -> (&'static str, &'static str) {
        match self {
            Self::OpenCollection => ("Open collection…", "Pick a collection folder on disk"),
            Self::NewCollection => ("New collection…", "Start a collection in an empty folder"),
            Self::RunAll => (
                "Run all requests",
                "Send every request in the collection, in order",
            ),
            Self::History => ("Show history", "Requests sent in this session"),
            Self::Cookies => (
                "Cookies",
                "View, clear or turn off the cookies requests send",
            ),
            Self::SaveSnapshot => (
                "Save response as snapshot",
                "Keep this response to compare later answers with",
            ),
            Self::CompareSnapshot => (
                "Compare with snapshot",
                "What changed in this response since the snapshot",
            ),
            Self::SuggestAssertions => (
                "Suggest assertions",
                "Add checks that hold for this response",
            ),
            Self::ImportOpenApi => (
                "Import OpenAPI…",
                "Add requests from an OpenAPI or Swagger file",
            ),
            Self::Agent => (
                "Agent approvals and activity",
                "What agents driving APICraft over MCP are doing",
            ),
            Self::Environments => ("Edit environments", "Environments and their variables"),
            Self::NewRequest => ("New request…", "Add a request at the collection root"),
            Self::NewFolder => ("New folder…", "Add a folder at the collection root"),
            Self::Reload => ("Reload collection", "Read the collection again from disk"),
            Self::Save => ("Save request", "Write the open request's edits to its file"),
            Self::Send => ("Send request", "Run the open request"),
            Self::CopyCurl => ("Copy as curl", "Copy the open request as a curl command"),
            Self::CloseTab => ("Close tab", "Close the open request's tab"),
            Self::ToggleTheme => match theme {
                ThemeChoice::Light => ("Use dark theme", "Switch the colour theme"),
                ThemeChoice::Dark => ("Use light theme", "Switch the colour theme"),
            },
            Self::CloseCollection => ("Close collection", "Go back to the start screen"),
            Self::About => ("About APICraft", "Version and licence"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::OpenCollection => Icon::FolderOpen,
            Self::NewCollection | Self::NewFolder => Icon::NewFolder,
            Self::RunAll | Self::Send => Icon::Play,
            Self::History | Self::Reload | Self::Agent => Icon::History,
            Self::Environments | Self::Cookies => Icon::Environments,
            Self::NewRequest | Self::ImportOpenApi => Icon::Plus,
            Self::SaveSnapshot | Self::SuggestAssertions => Icon::Check,
            Self::CompareSnapshot => Icon::Search,
            Self::Save => Icon::Check,
            Self::CopyCurl => Icon::Copy,
            Self::CloseTab => Icon::Close,
            Self::ToggleTheme => Icon::Moon,
            Self::CloseCollection => Icon::Cross,
            Self::About => Icon::Dot,
        }
    }
}

/// What choosing a palette item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteTarget {
    Action(PaletteAction),
    /// Open the request at this collection-relative path.
    Request(PathBuf),
}

/// One row of the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    /// The HTTP verb, for requests.
    pub method: Option<String>,
    pub target: PaletteTarget,
}

/// `path` with `/` between its parts on every platform.
fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Every action that can run in the workbench's current state, followed by every request of the
/// open collection.
#[must_use]
pub fn items(wb: &Workbench) -> Vec<PaletteItem> {
    use PaletteAction as A;
    let collection = wb.has_collection();
    let mut actions = Vec::new();
    if wb.active().is_some() {
        actions.extend([A::Send, A::Save, A::CopyCurl, A::CloseTab]);
    }
    if wb.has_response() {
        actions.extend([A::SaveSnapshot, A::CompareSnapshot, A::SuggestAssertions]);
    }
    if collection {
        actions.extend([
            A::NewRequest,
            A::NewFolder,
            A::RunAll,
            A::History,
            A::Cookies,
            A::ImportOpenApi,
            A::Environments,
            A::Reload,
        ]);
    }
    actions.extend([A::Agent, A::OpenCollection, A::NewCollection]);
    if collection {
        actions.push(A::CloseCollection);
    }
    actions.extend([A::ToggleTheme, A::About]);

    let theme = wb.prefs.theme;
    let mut out: Vec<PaletteItem> = actions
        .into_iter()
        .map(|a| {
            let (label, detail) = a.text(theme);
            PaletteItem {
                label: label.to_string(),
                detail: detail.to_string(),
                method: None,
                target: PaletteTarget::Action(a),
            }
        })
        .collect();
    if let Some(col) = wb.session.active_collection() {
        out.extend(col.items.iter().map(|i| PaletteItem {
            label: i.request.meta.name.clone(),
            detail: slash_path(&i.relative_path),
            method: Some(i.request.method.as_http_verb().to_string()),
            target: PaletteTarget::Request(i.relative_path.clone()),
        }));
    }
    out
}

/// Whether `term` occurs in `hay` at the start of a word.
fn starts_word(hay: &str, term: &str) -> bool {
    hay.match_indices(term).any(|(at, _)| {
        hay[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    })
}

/// How well `item` matches `terms` (lower is better), or `None` when a term is missing.
fn rank(item: &PaletteItem, terms: &[String]) -> Option<u8> {
    let label = item.label.to_ascii_lowercase();
    let detail = item.detail.to_ascii_lowercase();
    if !terms
        .iter()
        .all(|t| label.contains(t.as_str()) || detail.contains(t.as_str()))
    {
        return None;
    }
    let rank = if terms.first().is_some_and(|t| label.starts_with(t.as_str())) {
        0
    } else if terms.iter().any(|t| starts_word(&label, t)) {
        1
    } else if terms.iter().any(|t| label.contains(t.as_str())) {
        2
    } else {
        3
    };
    Some(rank)
}

/// The indices of the items matching `query`, best first. Every whitespace-separated term must
/// occur, ignoring ASCII case, in an item's label or detail. A label starting with the first term
/// ranks first, then a label word starting with a term, then a label containing one, then a
/// match in the detail alone; ties keep the input order. An empty query keeps every item in
/// order. At most [`MAX_RESULTS`] indices are returned.
#[must_use]
pub fn filter(items: &[PaletteItem], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if terms.is_empty() {
        return (0..items.len()).take(MAX_RESULTS).collect();
    }
    let mut ranked: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| rank(item, &terms).map(|r| (r, i)))
        .collect();
    // A stable sort, so ties keep the input order.
    ranked.sort_by_key(|&(r, _)| r);
    ranked
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(_, i)| i)
        .collect()
}

/// The keys the palette took out of a frame's input.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Keys {
    up: usize,
    down: usize,
    enter: bool,
    escape: bool,
}

/// Whether the palette is open, what it searches for and which result is selected.
#[derive(Debug, Default)]
pub struct PaletteState {
    open: bool,
    query: String,
    selected: usize,
    keys: Keys,
}

impl PaletteState {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the palette with an empty search.
    pub fn open(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    /// While the palette is open, takes its navigation keys out of this frame's input, so the
    /// views and dialogs drawn before it do not react to them.
    pub fn capture_keys(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        self.keys = ctx.input_mut(|i| Keys {
            up: i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp),
            down: i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown),
            enter: i.consume_key(Modifiers::NONE, Key::Enter),
            escape: i.consume_key(Modifiers::NONE, Key::Escape),
        });
    }
}

/// The width of a method pill, so action icons take the same room and labels line up.
fn lead_width(ui: &Ui, p: &Palette) -> f32 {
    let font = FontId::monospace(egui::TextStyle::Small.resolve(ui.style()).size);
    let text = ui
        .painter()
        .layout_no_wrap(String::from("PATCH"), font, p.text);
    text.size().x + p.m.pad_chip * 2.0
}

/// One result row: a method pill or an action icon, the label and the muted detail.
fn row(ui: &mut Ui, p: &Palette, item: &PaletteItem, selected: bool, lead_w: f32) -> Response {
    let m = p.m;
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), m.control_h), Sense::click());
    if selected {
        ui.painter()
            .rect_filled(rect, corner(m.radius_sm), p.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, corner(m.radius_sm), p.hover);
    }
    let inner = rect.shrink2(vec2(m.pad_control, 0.0));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.spacing_mut().item_spacing.x = m.gap_item;
    match (&item.method, &item.target) {
        (Some(verb), _) => {
            method_pill(&mut child, p, verb, false);
        }
        (None, PaletteTarget::Action(action)) => {
            let (slot, _) = child.allocate_exact_size(vec2(lead_w, m.icon_sm), Sense::hover());
            let glyph = Rect::from_center_size(slot.center(), Vec2::splat(m.icon_sm));
            paint(
                child.painter(),
                &Env::of(&child),
                glyph,
                action.icon(),
                p.muted,
            );
        }
        (None, PaletteTarget::Request(_)) => {
            child.add_space(lead_w);
        }
    }
    child.add(
        egui::Label::new(RichText::new(&item.label).color(p.text))
            .selectable(false)
            .truncate(),
    );
    child.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(
            egui::Label::new(RichText::new(&item.detail).color(p.muted).small())
                .selectable(false)
                .truncate(),
        );
    });
    let label = item.label.clone();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Draws the open palette over the window and returns the item chosen this frame, if any. Up
/// and Down move the selection, Enter or a click chooses, and Escape or a click outside closes
/// the palette. Call [`PaletteState::capture_keys`] earlier in the frame.
pub fn show(
    ui: &Ui,
    p: &Palette,
    state: &mut PaletteState,
    items: &[PaletteItem],
) -> Option<PaletteTarget> {
    if !state.open {
        return None;
    }
    let keys = std::mem::take(&mut state.keys);
    let m = p.m;
    let ctx = ui.ctx().clone();
    let id = egui::Id::unique("command-palette");
    let width = WIDTH
        .min(ctx.content_rect().width() - m.gap_section * 4.0)
        .max(0.0);
    let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, [0.0, m.control_h * 2.0]);
    let frame = p
        .frame_raised()
        .inner_margin(margin(m.pad_panel, m.pad_panel));
    let mut chosen = None;
    let shown = egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .backdrop_color(p.chrome.gamma_multiply(0.5))
        .show(&ctx, |ui| {
            ui.set_width(width);
            let field = search_field(
                ui,
                p,
                "palette-query",
                &mut state.query,
                "Search actions and requests",
            );
            field.request_focus();
            if field.changed() {
                state.selected = 0;
            }
            let results = filter(items, &state.query);
            let last = results.len().saturating_sub(1);
            state.selected = state
                .selected
                .saturating_add(keys.down)
                .min(last)
                .saturating_sub(keys.up);
            let moved = keys.up + keys.down > 0;
            ui.add_space(m.gap_item);
            if results.is_empty() {
                ui.add_space(m.gap_item);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Nothing matches this search").color(p.muted));
                });
                ui.add_space(m.gap_item);
            } else {
                let lead_w = lead_width(ui, p);
                egui::ScrollArea::vertical()
                    .id_salt("palette-results")
                    .max_height(m.control_h * VISIBLE_ROWS)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (pos, &index) in results.iter().enumerate() {
                            let Some(item) = items.get(index) else {
                                continue;
                            };
                            let on = pos == state.selected;
                            let resp = row(ui, p, item, on, lead_w);
                            if on && moved {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
            }
            if keys.enter && chosen.is_none() {
                chosen = results.get(state.selected).copied();
            }
            ui.add_space(m.gap_tight);
            ui.label(
                RichText::new("Up and Down to move · Enter to choose · Esc to close")
                    .color(p.faint)
                    .small(),
            );
        });
    if keys.escape || shown.should_close() {
        state.close();
    }
    let target = chosen.and_then(|i| items.get(i)).map(|i| i.target.clone());
    if target.is_some() {
        state.close();
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, detail: &str) -> PaletteItem {
        PaletteItem {
            label: label.to_string(),
            detail: detail.to_string(),
            method: Some(String::from("GET")),
            target: PaletteTarget::Request(PathBuf::from(detail)),
        }
    }

    fn labels<'a>(items: &'a [PaletteItem], found: &[usize]) -> Vec<&'a str> {
        found
            .iter()
            .filter_map(|&i| items.get(i).map(|it| it.label.as_str()))
            .collect()
    }

    const REQUEST: &str = "meta {\n  name: NAME\n  type: http\n  seq: 1\n}\n\nget {\n  url: http://127.0.0.1:1/x\n  body: none\n  auth: none\n}\n";

    fn collection(tag: &str) -> Result<PathBuf, std::io::Error> {
        let dir =
            std::env::temp_dir().join(format!("apicraft_palette_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("auth"))?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"Palette"}"#)?;
        std::fs::write(dir.join("users.bru"), REQUEST.replace("NAME", "List users"))?;
        std::fs::write(
            dir.join("auth").join("login.bru"),
            REQUEST.replace("NAME", "Sign in"),
        )?;
        Ok(dir)
    }

    #[test]
    fn empty_query_lists_actions_then_requests() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("order")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        let all = items(&wb);
        assert_eq!(filter(&all, "   "), (0..all.len()).collect::<Vec<_>>());
        let first_request = all
            .iter()
            .position(|i| matches!(i.target, PaletteTarget::Request(_)))
            .ok_or("no request")?;
        assert!(first_request > 0);
        assert!(
            all[first_request..]
                .iter()
                .all(|i| matches!(i.target, PaletteTarget::Request(_)))
        );
        let login = all
            .iter()
            .find(|i| i.label == "Sign in")
            .ok_or("no login")?;
        assert_eq!(login.detail, "auth/login.bru");
        assert_eq!(login.method.as_deref(), Some("GET"));
        assert_eq!(
            login.target,
            PaletteTarget::Request(Path::new("auth").join("login.bru"))
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn items_follow_the_workbench_state() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("state")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        let has = |all: &[PaletteItem], a: PaletteAction| {
            all.iter().any(|i| i.target == PaletteTarget::Action(a))
        };
        let all = items(&wb);
        for a in [
            PaletteAction::Send,
            PaletteAction::Save,
            PaletteAction::CopyCurl,
            PaletteAction::CloseTab,
            PaletteAction::RunAll,
            PaletteAction::Cookies,
            PaletteAction::CloseCollection,
        ] {
            assert!(has(&all, a), "{a:?} should be offered");
        }
        wb.close_tab(0);
        let all = items(&wb);
        assert!(!has(&all, PaletteAction::Send));
        assert!(!has(&all, PaletteAction::Save));
        assert!(has(&all, PaletteAction::RunAll));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn items_hide_collection_actions_without_a_collection() {
        let all = items(&Workbench::new());
        let actions: Vec<PaletteAction> = all
            .iter()
            .filter_map(|i| match i.target {
                PaletteTarget::Action(a) => Some(a),
                PaletteTarget::Request(_) => None,
            })
            .collect();
        assert_eq!(actions.len(), all.len());
        assert_eq!(
            actions,
            vec![
                PaletteAction::Agent,
                PaletteAction::OpenCollection,
                PaletteAction::NewCollection,
                PaletteAction::ToggleTheme,
                PaletteAction::About,
            ]
        );
    }

    #[test]
    fn theme_action_names_the_other_theme() {
        let mut wb = Workbench::new();
        wb.prefs.theme = ThemeChoice::Dark;
        assert!(items(&wb).iter().any(|i| i.label == "Use light theme"));
        wb.prefs.theme = ThemeChoice::Light;
        assert!(items(&wb).iter().any(|i| i.label == "Use dark theme"));
    }

    #[test]
    fn every_term_must_match() {
        let all = [
            item("List users", "users.bru"),
            item("List orders", "orders.bru"),
        ];
        assert_eq!(labels(&all, &filter(&all, "user list")), vec!["List users"]);
    }

    #[test]
    fn matching_ignores_ascii_case() {
        let all = [item("Create Order", "orders/create.bru")];
        assert_eq!(filter(&all, "cREATE"), vec![0]);
        assert_eq!(filter(&all, "ORDERS/"), vec![0]);
    }

    #[test]
    fn label_prefix_ranks_above_substring_and_detail_matches() {
        let all = [
            item("Fetch token", "auth/token.bru"),
            item("Reuse cache", "cache.bru"),
            item("Get user", "users/get.bru"),
            item("User profile", "users/profile.bru"),
            item("Delete account", "users/delete.bru"),
        ];
        // Prefix, then word start, then substring, then the detail only.
        assert_eq!(
            labels(&all, &filter(&all, "use")),
            vec!["User profile", "Get user", "Reuse cache", "Delete account"]
        );
    }

    #[test]
    fn ties_keep_the_input_order() {
        let all = [
            item("Send order", "a.bru"),
            item("Send invoice", "b.bru"),
            item("Send receipt", "c.bru"),
        ];
        assert_eq!(filter(&all, "send"), vec![0, 1, 2]);
    }

    #[test]
    fn detail_path_matches_requests_in_folders() {
        let all = [
            item("Sign in", "auth/login.bru"),
            item("List users", "users.bru"),
            item("Refresh", "auth/refresh.bru"),
        ];
        assert_eq!(
            labels(&all, &filter(&all, "auth/")),
            vec!["Sign in", "Refresh"]
        );
    }

    #[test]
    fn no_match_gives_no_results() {
        let all = [item("List users", "users.bru")];
        assert!(filter(&all, "zebra").is_empty());
        assert!(filter(&[], "users").is_empty());
    }

    #[test]
    fn results_are_capped() {
        let all: Vec<PaletteItem> = (0..MAX_RESULTS * 2)
            .map(|n| item(&format!("Request {n}"), &format!("r{n}.bru")))
            .collect();
        assert_eq!(filter(&all, "").len(), MAX_RESULTS);
        let found = filter(&all, "request");
        assert_eq!(found, (0..MAX_RESULTS).collect::<Vec<_>>());
    }

    #[test]
    fn opening_resets_the_search() {
        let mut state = PaletteState::default();
        state.toggle();
        assert!(state.is_open());
        state.query = String::from("users");
        state.selected = 3;
        state.toggle();
        assert!(!state.is_open());
        state.open();
        assert!(state.is_open());
        assert!(state.query.is_empty());
        assert_eq!(state.selected, 0);
    }
}
