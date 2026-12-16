//! The workbench's saved preferences: panel widths, recent collections and the theme mode.
//!
//! They describe the window, not a collection, so they live in the user's config folder
//! (`config.toml`, written by Craft's settings store) and never go through engine commands.
//! `APICRAFT_CONFIG_DIR` moves the folder, as it does for the engine's secrets.

use std::path::{Path, PathBuf};

use craft::settings::Settings;
use craft::theme::ModeChoice;
use serde::{Deserialize, Serialize};

/// The sidebar's width when nothing is saved.
pub const SIDEBAR_WIDTH: f32 = 270.0;
/// The narrowest and widest the sidebar may be dragged.
pub const SIDEBAR_RANGE: std::ops::RangeInclusive<f32> = 180.0..=520.0;
/// The narrowest the response pane may be dragged.
pub const RESPONSE_MIN: f32 = 260.0;
/// The widest saved response pane width that is still believable for a real screen.
const RESPONSE_MAX: f32 = 8192.0;
/// How many recent collections are kept.
const RECENT_MAX: usize = 10;

/// Light or dark interface.
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    Light,
    Dark,
}

impl ThemeChoice {
    /// The other mode.
    #[must_use]
    pub fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// The Craft mode this choice resolves the theme in.
    #[must_use]
    pub fn mode(self) -> ModeChoice {
        match self {
            Self::Light => ModeChoice::Light,
            Self::Dark => ModeChoice::Dark,
        }
    }
}

/// What the workbench remembers between launches.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemeChoice,
    /// The collection sidebar's width in logical pixels.
    pub sidebar_width: f32,
    /// The response pane's width; `None` until the user first sizes the window.
    pub response_width: Option<f32>,
    /// Collection folders, newest first.
    pub recent: Vec<String>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            sidebar_width: SIDEBAR_WIDTH,
            response_width: None,
            recent: Vec::new(),
        }
    }
}

impl Settings for UiPrefs {
    const APP_ID: &'static str = "apicraft";
    /// The same folder the engine keeps its secrets in.
    const FOLDER_NAME: &'static str = if cfg!(any(windows, target_os = "macos")) {
        "APICraft"
    } else {
        "apicraft"
    };
    const SCHEMA_VERSION: u32 = 1;
}

impl UiPrefs {
    /// These preferences with every value made usable: a hand-edited or damaged file can hold
    /// widths that are not numbers or that no window could show, and repeated or blank recents.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.sidebar_width = if self.sidebar_width.is_finite() {
            self.sidebar_width
                .clamp(*SIDEBAR_RANGE.start(), *SIDEBAR_RANGE.end())
        } else {
            SIDEBAR_WIDTH
        };
        self.response_width = self
            .response_width
            .filter(|w| w.is_finite())
            .map(|w| w.clamp(RESPONSE_MIN, RESPONSE_MAX));
        let mut recent: Vec<String> = Vec::with_capacity(self.recent.len());
        for path in self.recent {
            if !path.trim().is_empty() && !recent.contains(&path) {
                recent.push(path);
            }
        }
        recent.truncate(RECENT_MAX);
        self.recent = recent;
        self
    }

    /// Puts `path` first in the recent list. A path that is not valid UTF-8 cannot be written to
    /// the settings file, so it is not remembered.
    pub fn remember_recent(&mut self, path: &Path) {
        let Some(text) = path.to_str() else {
            return;
        };
        self.recent.retain(|p| p != text);
        self.recent.insert(0, text.to_string());
        self.recent.truncate(RECENT_MAX);
    }

    /// The recent collections as paths, newest first.
    #[must_use]
    pub fn recent_paths(&self) -> Vec<PathBuf> {
        self.recent.iter().map(PathBuf::from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::settings::SettingsStore;

    fn temp_dir(tag: &str) -> Result<PathBuf, std::io::Error> {
        let dir = std::env::temp_dir().join(format!("apicraft_prefs_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn prefs_survive_a_save_and_reload() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("roundtrip")?;
        let wanted = UiPrefs {
            theme: ThemeChoice::Dark,
            sidebar_width: 300.0,
            response_width: Some(520.0),
            recent: vec![String::from("/work/api"), String::from("/work/other")],
        };
        {
            let (mut store, _) = SettingsStore::<UiPrefs>::open_at(&dir);
            assert!(store.is_persistent());
            assert!(store.update(|p| *p = wanted.clone()));
            store.flush()?;
        }
        let (store, report) = SettingsStore::<UiPrefs>::open_at(&dir);
        assert!(!report.has_problems(), "{report:?}");
        assert_eq!(store.get(), &wanted);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn prefs_missing_keys_fall_back_to_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("partial")?;
        std::fs::write(dir.join("config.toml"), "theme = \"dark\"\n")?;
        let (store, _) = SettingsStore::<UiPrefs>::open_at(&dir);
        let expected = UiPrefs {
            theme: ThemeChoice::Dark,
            ..UiPrefs::default()
        };
        assert_eq!(store.get(), &expected);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn prefs_sanitize_bad_widths() {
        let nan = UiPrefs {
            sidebar_width: f32::NAN,
            response_width: Some(f32::INFINITY),
            ..UiPrefs::default()
        }
        .sanitized();
        assert_eq!(nan.sidebar_width, SIDEBAR_WIDTH);
        assert_eq!(nan.response_width, None);

        let negative = UiPrefs {
            sidebar_width: -40.0,
            response_width: Some(-1.0),
            ..UiPrefs::default()
        }
        .sanitized();
        assert_eq!(negative.sidebar_width, *SIDEBAR_RANGE.start());
        assert_eq!(negative.response_width, Some(RESPONSE_MIN));

        let huge = UiPrefs {
            sidebar_width: 1.0e9,
            response_width: Some(1.0e9),
            ..UiPrefs::default()
        }
        .sanitized();
        assert_eq!(huge.sidebar_width, *SIDEBAR_RANGE.end());
        assert_eq!(huge.response_width, Some(RESPONSE_MAX));

        let fine = UiPrefs {
            sidebar_width: 300.0,
            response_width: Some(600.0),
            ..UiPrefs::default()
        };
        assert_eq!(fine.clone().sanitized(), fine);
    }

    #[test]
    fn recent_list_is_newest_first_without_duplicates_and_capped() {
        let mut prefs = UiPrefs::default();
        for i in 0..12 {
            prefs.remember_recent(Path::new(&format!("/c/{i}")));
        }
        assert_eq!(prefs.recent.len(), RECENT_MAX);
        assert_eq!(prefs.recent.first().map(String::as_str), Some("/c/11"));

        prefs.remember_recent(Path::new("/c/5"));
        assert_eq!(prefs.recent.len(), RECENT_MAX);
        assert_eq!(prefs.recent.first().map(String::as_str), Some("/c/5"));
        assert_eq!(prefs.recent.iter().filter(|p| *p == "/c/5").count(), 1);
        assert_eq!(prefs.recent_paths().first(), Some(&PathBuf::from("/c/5")));

        let loaded = UiPrefs {
            recent: vec![
                String::from("/a"),
                String::from(" "),
                String::from("/a"),
                String::from("/b"),
            ],
            ..UiPrefs::default()
        }
        .sanitized();
        assert_eq!(loaded.recent, vec![String::from("/a"), String::from("/b")]);
    }

    #[test]
    fn theme_choice_toggles_and_maps_to_a_mode() {
        assert_eq!(ThemeChoice::default(), ThemeChoice::Light);
        assert_eq!(ThemeChoice::Light.toggled(), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::Dark.toggled(), ThemeChoice::Light);
        assert_eq!(ThemeChoice::Light.mode(), ModeChoice::Light);
        assert_eq!(ThemeChoice::Dark.mode(), ModeChoice::Dark);
    }
}
