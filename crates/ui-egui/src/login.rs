//! OAuth 2 in the workbench: getting, showing and forgetting the token of the open request.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use apicraft_core::{AuthConfig, OAuth2};
use apicraft_engine::{CommandOutput, EngineCommand, LoginPlan, TokenView};

use crate::state::{NoticeKind, Workbench};

/// A login on a worker thread.
#[derive(Debug)]
pub struct Login {
    cancelled: Arc<AtomicBool>,
}

impl Login {
    /// Ends the wait for the browser. The worker thread then reports back.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// How long a token is still good, in words.
#[must_use]
pub fn validity(token: &TokenView) -> String {
    if token.outdated {
        return String::from("The token is from an older APICraft and is not used; get a new one");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let left = match token.expires_at {
        _ if token.expired => 0,
        None => return String::from("Token ready; the server gave no expiry"),
        Some(at) => at.saturating_sub(now),
    };
    match left {
        0 if token.can_refresh => String::from("Token expired; the next request refreshes it"),
        0 => String::from("Token expired"),
        1..=119 => format!("Token ready, expires in {left} s"),
        120..=7199 => format!("Token ready, expires in {} min", left / 60),
        _ => format!("Token ready, expires in {} h", left / 3600),
    }
}

impl Workbench {
    /// The OAuth 2 settings the open request is sent with, its own or inherited.
    #[must_use]
    pub fn active_oauth(&self) -> Option<OAuth2> {
        let tab = self.active()?;
        let col = self.session.active_collection()?;
        match col.effective_request(&tab.path, &tab.draft).auth {
            AuthConfig::OAuth2(oauth) => Some(*oauth),
            _ => None,
        }
    }

    /// The token kept for the open request in the active environment, as last read.
    #[must_use]
    pub fn active_token(&self) -> Option<TokenView> {
        let tab = self.active()?;
        self.session.token_of(&tab.path, Some(&tab.draft))
    }

    /// Plans to get a token for the active tab's draft; the caller executes it on a worker
    /// thread and hands the result to [`Workbench::finish_login`].
    pub fn start_login(&mut self) -> Option<LoginPlan> {
        if self.login.is_some() {
            return None;
        }
        let tab = self.active()?;
        match self.session.plan_login(&tab.path, Some(&tab.draft)) {
            Ok(plan) => {
                self.login = Some(Login {
                    cancelled: plan.cancelled(),
                });
                Some(plan)
            }
            Err(e) => {
                self.say(NoticeKind::Bad, e.to_string());
                None
            }
        }
    }

    /// Takes in the login of the plan with `cancelled`. One that belongs to a collection that is
    /// no longer open is left out.
    pub fn finish_login(&mut self, cancelled: &Arc<AtomicBool>, result: Result<TokenView, String>) {
        if !(self.login.as_ref()).is_some_and(|l| Arc::ptr_eq(&l.cancelled, cancelled)) {
            return;
        }
        self.login = None;
        // Reads what the worker stored.
        self.exec(EngineCommand::OAuthStatus);
        match result {
            Ok(TokenView {
                warning: Some(why), ..
            }) => self.say(NoticeKind::Bad, format!("Got a token, but {why}")),
            Ok(_) => self.say(NoticeKind::Good, "Got an OAuth 2 token"),
            Err(why) => self.say(NoticeKind::Bad, why),
        }
    }

    /// Forgets `token` of the active environment. Others with the same name stay.
    pub fn forget_token(&mut self, token: &TokenView) {
        if let Some(CommandOutput::Tokens { .. }) = self.exec(EngineCommand::OAuthLogout {
            id: Some(token.credentials_id.clone()),
            settings: Some(token.settings.clone()),
        }) {
            self.say(NoticeKind::Good, "Token forgotten");
        }
    }

    /// Moves the client secret written in the open request to a secret variable of the active
    /// environment, and uses the variable in its place.
    pub fn move_client_secret(&mut self) {
        let Some(env) = self.session.active_environment_name().map(str::to_string) else {
            self.say(NoticeKind::Bad, "Pick an environment to keep the secret in");
            return;
        };
        let secret = match self.active().map(|t| &t.draft.auth) {
            Some(AuthConfig::OAuth2(oauth)) => oauth.written_secret().map(str::to_string),
            _ => None,
        };
        let Some(secret) = secret else {
            return;
        };
        // A variable that is already there may be in use.
        let taken = self.session.environment_values(&env);
        let name = std::iter::once(String::from("client_secret"))
            .chain((2..100).map(|n| format!("client_secret_{n}")))
            .find(|name| !taken.contains_key(name));
        if let Some(name) = name
            && self.set_env_var(&env, &name, &secret, true)
            && let Some(tab) = self.active_mut()
            && let AuthConfig::OAuth2(oauth) = &mut tab.draft.auth
        {
            oauth.client_secret = format!("{{{{{name}}}}}");
        }
    }
}

#[cfg(test)]
mod tests {
    use apicraft_engine::SecretStore;
    use craft::egui::{self, Shape};

    use super::*;
    use crate::state::RequestSection;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn collect(shape: &Shape, out: &mut String) {
        match shape {
            Shape::Text(t) => {
                out.push_str(t.galley.text());
                out.push('\n');
            }
            Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }

    /// The texts of the workbench, drawn without a window.
    fn texts(wb: &mut Workbench) -> String {
        let ctx = egui::Context::default();
        let mut out = String::new();
        for _ in 0..2 {
            out.clear();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                ..egui::RawInput::default()
            };
            let mut shown = ctx.run_ui(input, |ui| {
                let palette = crate::theme::apply(ui);
                let mut req = crate::view::Requests::default();
                crate::view::workbench(ui, wb, &palette, &mut req);
            });
            shown.textures_delta.clear();
            for shape in &shown.shapes {
                collect(&shape.shape, &mut out);
            }
        }
        out
    }

    #[test]
    fn the_auth_tab_gets_a_token_and_moves_a_written_value() -> TestResult {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_oauth_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("environments"))?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"O"}"#)?;
        let environment = dir.join("environments").join("dev.bru");
        std::fs::write(environment, "vars {\n  a: 1\n}\n")?;
        let file = dir.join("a.bru");
        std::fs::write(
            &file,
            "meta {\n  name: A\n}\n\nget {\n  url: http://127.0.0.1:1/\n  auth: none\n}\n",
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        let plain = dir.join("config").join("values.json");
        wb.session
            .set_secret_store(SecretStore::at(plain, Err(String::from("a test"))));
        wb.active_mut().ok_or("no tab")?.section = RequestSection::Auth;
        assert!(!texts(&mut wb).contains("No token"));

        let oauth = OAuth2 {
            grant_type: String::from("authorization_code"),
            authorization_url: String::from("http://127.0.0.1:1/authorize"),
            access_token_url: String::from("http://127.0.0.1:1/token"),
            client_secret: String::from("written-out"),
            ..OAuth2::default()
        };
        wb.active_mut().ok_or("no tab")?.draft.auth = AuthConfig::OAuth2(Box::new(oauth));
        let shown = texts(&mut wb);
        for part in [
            "Sign in",
            "No token for environment dev",
            "Use PKCE",
            "Move to a secret",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("written-out"));

        // It is not saved into the collection until it is a variable.
        wb.save_active();
        assert!(!std::fs::read_to_string(&file)?.contains("oauth2"));
        wb.move_client_secret();
        let values = wb.session.environment_values("dev");
        assert_eq!(
            values.get("client_secret").map(String::as_str),
            Some("written-out")
        );
        wb.save_active();
        let text = std::fs::read_to_string(&file)?;
        assert!(text.contains("client_secret: {{client_secret}}"), "{text}");

        // One sign-in at a time, and it can be cancelled.
        wb.session.set_browser(Arc::new(|_| Ok(())));
        let plan = wb.start_login().ok_or("no plan")?;
        assert!(wb.start_login().is_none());
        assert!(texts(&mut wb).contains("Waiting for you to sign in"));
        if let Some(login) = &wb.login {
            login.cancel();
        }
        let result = plan.execute(wb.session.transport().as_ref());
        wb.finish_login(&Arc::default(), result.clone());
        assert!(wb.login.is_some(), "the end of another login");
        wb.finish_login(&plan.cancelled(), result);
        assert!(wb.login.is_none());
        let notice = wb.notice.take().ok_or("no notice")?;
        assert!(notice.text.contains("cancelled"), "{notice:?}");

        // Opening a collection ends the sign-in for the one before.
        let plan = wb.start_login().ok_or("no plan")?;
        assert!(wb.open_collection(dir.clone()));
        assert!(wb.login.is_none());
        assert!(plan.cancelled().load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn validity_is_told_in_words() {
        let mut token = TokenView {
            credentials_id: String::from("credentials"),
            settings: String::new(),
            environment: String::from("dev"),
            expires_at: None,
            expired: false,
            can_refresh: true,
            outdated: false,
            scope: None,
            warning: None,
        };
        assert!(validity(&token).contains("no expiry"));
        token.expires_at = Some(1);
        token.expired = true;
        assert!(validity(&token).contains("next request refreshes"));
        token.can_refresh = false;
        assert_eq!(validity(&token), "Token expired");
        token.outdated = true;
        assert!(validity(&token).contains("older APICraft"));
    }
}
