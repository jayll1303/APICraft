//! Finding text in the response body: the matching itself, the highlight layered over the body's
//! layout, and the find bar's view state.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use craft::egui::{
    self, Align, Color32, Galley, Key, Layout, RichText, TextBuffer, Ui,
    text::{ByteIndex, CCursor, LayoutJob, LayoutSection},
};

use crate::icons::{Icon, icon_button};
use crate::theme::Palette;
use crate::widgets::{json_layout, search_field};

/// Every place `needle` occurs in `haystack`, ignoring ASCII case, scanning left to right without
/// overlaps. The byte ranges always lie on character boundaries; an empty needle finds nothing.
#[must_use]
pub fn find_matches(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    // ASCII folding keeps every character's byte length, so offsets carry over unchanged.
    let hay = haystack.to_ascii_lowercase();
    let pat = needle.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = hay.get(from..).and_then(|rest| rest.find(&pat)) {
        let start = from + at;
        let end = start + pat.len();
        found.push(start..end);
        from = end;
    }
    found
}

/// The background colours of the matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    /// Behind every match.
    pub hit_bg: Color32,
    /// Behind the current match.
    pub current_bg: Color32,
    /// The text of the current match, readable on `current_bg`.
    pub current_fg: Color32,
}

impl Marks {
    /// The marks in `p`'s colours.
    #[must_use]
    pub fn of(p: &Palette) -> Self {
        Self {
            hit_bg: p.selected,
            current_bg: p.accent,
            current_fg: p.on_accent,
        }
    }
}

/// `job` with a background behind each of the sorted, non-overlapping `ranges`, and the
/// `current` one marked apart. Sections are split at the range edges; the text is unchanged.
#[must_use]
pub fn highlight(
    mut job: LayoutJob,
    ranges: &[Range<usize>],
    current: Option<usize>,
    marks: Marks,
) -> LayoutJob {
    if ranges.is_empty() {
        return job;
    }
    let sections = std::mem::take(&mut job.sections);
    let mut out = Vec::with_capacity(sections.len() + ranges.len() * 2);
    let mut next = 0;
    for section in sections {
        let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
        if start >= end {
            out.push(section);
            continue;
        }
        let mut pos = start;
        let mut leading_space = section.leading_space;
        while pos < end {
            while ranges.get(next).is_some_and(|r| r.end <= pos) {
                next += 1;
            }
            let (to, hit) = match ranges.get(next) {
                Some(r) if r.start <= pos => (r.end.min(end), Some(next)),
                Some(r) => (r.start.min(end), None),
                None => (end, None),
            };
            let mut format = section.format.clone();
            match hit {
                Some(i) if current == Some(i) => {
                    format.background = marks.current_bg;
                    format.color = marks.current_fg;
                }
                Some(_) => format.background = marks.hit_bg,
                None => {}
            }
            out.push(LayoutSection {
                leading_space,
                byte_range: ByteIndex(pos)..ByteIndex(to),
                format,
            });
            leading_space = 0.0;
            pos = to;
        }
    }
    job.sections = out;
    job
}

/// The match after (or, going `back`, before) `current` among `count`, wrapping around.
#[must_use]
pub fn step(current: usize, count: usize, back: bool) -> usize {
    match count {
        0 => 0,
        n if back => (current + n - 1) % n,
        n => (current + 1) % n,
    }
}

/// "n of m", "No matches", or nothing while the query is empty.
#[must_use]
pub fn counter(query: &str, current: usize, count: usize) -> String {
    match count {
        _ if query.is_empty() => String::new(),
        0 => String::from("No matches"),
        n => format!("{} of {n}", current.min(n - 1) + 1),
    }
}

/// The find bar's view state, kept in egui's temporary memory like a scroll position.
#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub open: bool,
    pub query: String,
    /// The index of the current match.
    pub current: usize,
    /// The body hash and query the matches were found for.
    pub cache_key: (u64, String),
    pub matches: Vec<Range<usize>>,
    /// Focus the field on the next pass.
    pub focus: bool,
    /// Scroll the current match into view on the next pass.
    pub scroll: bool,
}

impl SearchState {
    /// Finds the matches again only when the body or the query changed.
    pub fn refresh(&mut self, body: &str) {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        body.hash(&mut h);
        let key = (h.finish(), self.query.clone());
        if key != self.cache_key {
            self.matches = find_matches(body, &self.query);
            self.current = 0;
            self.scroll = !self.matches.is_empty();
            self.cache_key = key;
        }
    }

    /// The current match, if there is one, for drawing.
    #[must_use]
    pub fn current_match(&self) -> Option<usize> {
        (self.current < self.matches.len()).then_some(self.current)
    }
}

/// Loads the find bar's state for `id`.
pub fn load(ui: &Ui, id: egui::Id) -> SearchState {
    ui.data_mut(|d| d.get_temp_mut_or_default::<SearchState>(id).clone())
}

/// Stores the find bar's state for `id`.
pub fn store(ui: &Ui, id: egui::Id, state: SearchState) {
    ui.data_mut(|d| d.insert_temp(id, state));
}

/// The find bar: the field, the match counter and a close button. Enter and Shift+Enter step
/// through the matches and Esc closes the bar.
pub fn find_bar(ui: &mut Ui, p: &Palette, st: &mut SearchState) {
    let m = p.m;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_inline;
        let field_w =
            (ui.available_width() - m.control_h * 6.0).clamp(m.control_h * 3.0, m.control_h * 16.0);
        let field = ui
            .allocate_ui_with_layout(
                egui::vec2(field_w, m.control_h),
                Layout::left_to_right(Align::Center),
                |ui| search_field(ui, p, "response-find", &mut st.query, "Find in the body"),
            )
            .inner;
        let (enter, back, escape) = ui.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.modifiers.shift,
                i.key_pressed(Key::Escape),
            )
        });
        if escape && (field.has_focus() || field.lost_focus()) {
            st.open = false;
            return;
        }
        if field.lost_focus() && enter {
            st.current = step(st.current, st.matches.len(), back);
            st.scroll = !st.matches.is_empty();
            field.request_focus();
        }
        if st.focus {
            field.request_focus();
            st.focus = false;
        }
        let shown = counter(&st.query, st.current, st.matches.len());
        if !shown.is_empty() {
            ui.label(RichText::new(shown).color(p.muted).small());
        }
        if icon_button(ui, Icon::Close, p.muted, p.hover, "Close (Esc)").clicked() {
            st.open = false;
        }
    });
}

/// The read-only body, coloured as JSON when `json` is set, with the matches highlighted. Scrolls
/// the current match into view when the state asks for it.
pub fn body_view(ui: &mut Ui, p: &Palette, text: &str, json: bool, st: &mut SearchState) {
    let palette = *p;
    let marks = Marks::of(p);
    let current = if st.open { st.current_match() } else { None };
    let ranges: &[Range<usize>] = if st.open { &st.matches } else { &[] };
    let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<Galley> {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let job = if json {
            json_layout(buf.as_str(), &palette, font, wrap)
        } else {
            LayoutJob::simple(buf.as_str().to_string(), font, palette.text, wrap)
        };
        let job = highlight(job, ranges, current, marks);
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let mut shown = text;
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let gutter =
        (text.lines().count().max(1).ilog10() + 1) as f32 * font.size * 0.65 + p.m.pad_control;
    let out = ui
        .horizontal_top(|ui| {
            ui.add_space(gutter);
            egui::TextEdit::multiline(&mut shown)
                .code_editor()
                .desired_width(f32::INFINITY)
                .frame(egui::Frame::new())
                .layouter(&mut layouter)
                .show(ui)
        })
        .inner;
    // Numbers belong to logical lines. Soft wraps keep their gutter blank.
    let mut number = 1;
    let mut first = true;
    for row in &out.galley.rows {
        let y = out.galley_pos.y + row.pos.y;
        if y > ui.clip_rect().bottom() {
            break;
        }
        if first && y + row.size.y >= ui.clip_rect().top() {
            ui.painter().text(
                egui::pos2(out.galley_pos.x - p.m.gap_item, y),
                egui::Align2::RIGHT_TOP,
                number,
                font.clone(),
                p.muted,
            );
        }
        first = row.ends_with_newline;
        if first {
            number += 1;
        }
    }
    if st.scroll {
        st.scroll = false;
        if let Some(start) = current.and_then(|i| st.matches.get(i)).map(|r| r.start)
            && let Some(before) = text.get(..start)
        {
            let at = out
                .galley
                .pos_from_cursor(CCursor::new(before.chars().count()));
            let rect = at.translate(out.galley_pos.to_vec2());
            ui.scroll_to_rect(rect, Some(Align::Center));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::egui::FontId;

    use crate::theme::Metrics;

    fn rgb(v: u8) -> Color32 {
        Color32::from_rgb(v, v, v)
    }

    fn palette() -> Palette {
        Palette {
            dark: true,
            panel: rgb(1),
            sunken: rgb(2),
            raised: rgb(3),
            chrome: rgb(4),
            text: rgb(5),
            muted: rgb(6),
            faint: rgb(7),
            border: rgb(8),
            divider: rgb(9),
            accent: rgb(10),
            accent_hover: rgb(11),
            accent_pressed: rgb(12),
            accent_text: rgb(13),
            on_accent: rgb(14),
            selected: rgb(15),
            hover: rgb(16),
            good: rgb(17),
            warn: rgb(18),
            bad: rgb(19),
            info: rgb(20),
            good_bg: rgb(21),
            bad_bg: rgb(22),
            data_green: rgb(23),
            data_yellow: rgb(24),
            data_blue: rgb(25),
            data_magenta: rgb(26),
            data_red: rgb(27),
            data_cyan: rgb(28),
            m: Metrics {
                gap_tight: 2.0,
                gap_inline: 4.0,
                gap_item: 6.0,
                gap_section: 8.0,
                pad_control: 6.0,
                pad_panel: 8.0,
                pad_chip: 4.0,
                radius_sm: 3.0,
                radius_control: 4.0,
                radius_surface: 6.0,
                control_h: 24.0,
                control_sm_h: 20.0,
                icon_sm: 14.0,
                icon_md: 16.0,
            },
        }
    }

    fn json_job(text: &str) -> LayoutJob {
        json_layout(text, &palette(), FontId::monospace(12.0), f32::INFINITY)
    }

    fn text_of(job: &LayoutJob) -> String {
        job.sections
            .iter()
            .filter_map(|s| job.text.get(s.byte_range.start.0..s.byte_range.end.0))
            .collect()
    }

    /// The byte ranges of the sections with background `bg`, merged where they touch.
    fn marked(job: &LayoutJob, bg: Color32) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        for s in job.sections.iter().filter(|s| s.format.background == bg) {
            let r = s.byte_range.start.0..s.byte_range.end.0;
            match out.last_mut() {
                Some(last) if last.end == r.start => last.end = r.end,
                _ => out.push(r),
            }
        }
        out
    }

    #[test]
    fn finds_every_match_ignoring_ascii_case() {
        assert_eq!(
            find_matches("Token token TOKEN", "token"),
            vec![0..5, 6..11, 12..17]
        );
        assert_eq!(find_matches("token", "TOK"), vec![0..3]);
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(find_matches("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(find_matches("aaa", "aa"), vec![0..2]);
    }

    #[test]
    fn adjacent_matches_are_all_found() {
        assert_eq!(find_matches("abab", "ab"), vec![0..2, 2..4]);
    }

    #[test]
    fn empty_query_finds_nothing() {
        assert!(find_matches("anything", "").is_empty());
        assert!(find_matches("", "").is_empty());
    }

    #[test]
    fn absent_text_finds_nothing() {
        assert!(find_matches("hello world", "xyz").is_empty());
        assert!(find_matches("", "a").is_empty());
    }

    #[test]
    fn ranges_stay_on_char_boundaries_with_non_ascii_text() {
        let hay = "héllo wörld";
        let found = find_matches(hay, "llo");
        assert_eq!(found.len(), 1);
        for r in &found {
            assert_eq!(hay.get(r.clone()), Some("llo"));
        }
        let found = find_matches(hay, "ö");
        assert_eq!(found.len(), 1);
        assert!(found.iter().all(|r| hay.get(r.clone()) == Some("ö")));
        // Non-ASCII letters are matched exactly, not folded.
        assert!(find_matches(hay, "Ö").is_empty());
    }

    #[test]
    fn highlight_keeps_the_text_and_marks_only_the_matches() {
        let text = r#"{"token": "abc", "other": "token"}"#;
        let ranges = find_matches(text, "token");
        assert_eq!(ranges.len(), 2);
        let job = json_job(text);
        let marks = Marks::of(&palette());
        let lit = highlight(job.clone(), &ranges, None, marks);
        assert_eq!(lit.text, job.text);
        assert_eq!(text_of(&lit), text);
        assert_eq!(marked(&lit, marks.hit_bg), ranges);
        // Sections outside the matches keep their colours and have no background.
        for s in &lit.sections {
            let r = s.byte_range.start.0..s.byte_range.end.0;
            let inside = ranges.iter().any(|m| m.start <= r.start && r.end <= m.end);
            if !inside {
                assert_eq!(s.format.background, Color32::TRANSPARENT);
            }
        }
    }

    #[test]
    fn current_match_gets_its_own_background() {
        let text = "one two one two one";
        let ranges = find_matches(text, "one");
        let marks = Marks::of(&palette());
        let job = LayoutJob::simple(
            text.to_string(),
            FontId::monospace(12.0),
            palette().text,
            f32::INFINITY,
        );
        let lit = highlight(job, &ranges, Some(1), marks);
        assert_eq!(text_of(&lit), text);
        assert_eq!(marked(&lit, marks.current_bg), vec![ranges[1].clone()]);
        assert_eq!(
            marked(&lit, marks.hit_bg),
            vec![ranges[0].clone(), ranges[2].clone()]
        );
        for s in lit
            .sections
            .iter()
            .filter(|s| s.format.background == marks.current_bg)
        {
            assert_eq!(s.format.color, marks.current_fg);
        }
    }

    #[test]
    fn stepping_wraps_both_ways() {
        assert_eq!(step(0, 3, false), 1);
        assert_eq!(step(2, 3, false), 0);
        assert_eq!(step(0, 3, true), 2);
        assert_eq!(step(0, 0, true), 0);
    }

    #[test]
    fn counter_reads_naturally() {
        assert_eq!(counter("", 0, 0), "");
        assert_eq!(counter("x", 0, 0), "No matches");
        assert_eq!(counter("x", 1, 4), "2 of 4");
    }

    #[test]
    fn matches_are_found_again_only_when_body_or_query_changes() {
        let mut st = SearchState {
            query: String::from("a"),
            ..SearchState::default()
        };
        st.refresh("a a a");
        assert_eq!(st.matches.len(), 3);
        st.current = 2;
        st.refresh("a a a");
        assert_eq!(st.current, 2, "an unchanged key keeps the position");
        st.query = String::from("b");
        st.refresh("a a a");
        assert!(st.matches.is_empty());
        assert_eq!(st.current_match(), None);
    }
}
