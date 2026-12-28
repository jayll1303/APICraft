//! APICraft's desktop workbench, built on Craft's app shell and theme.
//!
//! The state ([`state::Workbench`]) holds no drawing code and changes files and the session only
//! through engine commands, so the GUI, the CLI and MCP share one behaviour.

mod app;
mod dialogs;
mod icons;
mod launch;
pub mod live;
pub mod login;
mod palette;
mod prefs;
pub mod state;
mod theme;
mod view;
mod widgets;

pub use app::{APP_ID, run};
pub use state::Workbench;
