//! The OAuth 2 part of the auth editor.

use apicraft_core::OAuth2;
use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::login::validity;
use crate::state::Workbench;
use crate::theme::Palette;

/// The state of the token the open request is sent with, and what gets or forgets it. Shows
/// nothing for a request without OAuth 2.
pub fn token_row(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let Some(oauth) = wb.active_oauth() else {
        return;
    };
    let token = wb.active_token();
    ui.horizontal_wrapped(|ui| {
        if let Some(login) = &wb.login {
            ui.spinner();
            ui.label(if oauth.is_authorization_code() {
                "Waiting for you to sign in in the browser"
            } else {
                "Getting a token"
            });
            if oauth.is_authorization_code() && ui.button("Cancel sign-in").clicked() {
                login.cancel();
            }
            return;
        }
        let get = if oauth.is_authorization_code() {
            "Sign in"
        } else {
            "Get token"
        };
        req.login |= ui.button(get).clicked();
        let environment = wb.session.active_environment_name().unwrap_or("none");
        match &token {
            Some(token) => {
                let color = if token.expired { p.warn } else { p.muted };
                ui.label(RichText::new(validity(token)).color(color));
                if ui.button("Forget token").clicked() {
                    wb.forget_token(token);
                }
            }
            None => {
                let text = format!("No token for environment {environment}");
                ui.label(RichText::new(text).color(p.faint));
            }
        }
    });
    let written = wb.active().is_some_and(|t| {
        matches!(&t.draft.auth, apicraft_core::AuthConfig::OAuth2(o) if o.written_secret().is_some())
    });
    if written {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("The client secret would be saved in the request file.")
                    .color(p.warn),
            );
            if ui.button("Move to a secret variable").clicked() {
                wb.move_client_secret();
            }
        });
    }
    ui.separator();
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    let hide = label == "Client secret" && !value.contains("{{");
    ui.horizontal(|ui| {
        ui.add_sized([90.0, 20.0], egui::Label::new(label));
        ui.add(
            egui::TextEdit::singleline(value)
                .password(hide)
                .hint_text(hint)
                .desired_width(ui.available_width()),
        );
    });
}

fn choice(ui: &mut Ui, label: &str, value: &mut String, options: [(&str, &str); 2]) {
    ui.horizontal(|ui| {
        ui.add_sized([90.0, 20.0], egui::Label::new(label));
        for (name, title) in options {
            ui.selectable_value(value, name.to_string(), title);
        }
    });
}

/// Edits the settings of the request itself.
pub fn settings(ui: &mut Ui, p: &Palette, oauth: &mut OAuth2) {
    choice(
        ui,
        "Grant",
        &mut oauth.grant_type,
        [
            ("client_credentials", "Client credentials"),
            ("authorization_code", "Authorization code"),
        ],
    );
    let signs_in = oauth.is_authorization_code();
    if !signs_in && oauth.grant_type != "client_credentials" {
        let text = format!(
            "APICraft keeps the grant type {} but cannot use it.",
            oauth.grant_type
        );
        ui.label(RichText::new(text).color(p.warn));
    }
    if signs_in {
        let hint = "https://auth.example.com/authorize";
        field(ui, "Sign-in URL", &mut oauth.authorization_url, hint);
        let hint = "empty: any free port on 127.0.0.1";
        field(ui, "Callback URL", &mut oauth.callback_url, hint);
    }
    let hint = "https://auth.example.com/token";
    field(ui, "Token URL", &mut oauth.access_token_url, hint);
    let hint = "empty: the token URL";
    field(ui, "Refresh URL", &mut oauth.refresh_token_url, hint);
    field(ui, "Client ID", &mut oauth.client_id, "");
    let hint = "{{a_secret_variable}}";
    field(ui, "Client secret", &mut oauth.client_secret, hint);
    field(ui, "Scope", &mut oauth.scope, "");
    if signs_in {
        ui.checkbox(&mut oauth.pkce, "Use PKCE (S256)");
    }
    choice(
        ui,
        "Send client",
        &mut oauth.credentials_placement,
        [
            ("body", "In the body"),
            ("basic_auth_header", "As Basic auth"),
        ],
    );
    choice(
        ui,
        "Send token",
        &mut oauth.token_placement,
        [("header", "Header"), ("url", "Query")],
    );
    if oauth.token_placement == "url" {
        let hint = "access_token";
        field(ui, "Parameter", &mut oauth.token_query_key, hint);
    } else {
        field(ui, "Prefix", &mut oauth.token_header_prefix, "");
    }
    field(ui, "Token name", &mut oauth.credentials_id, "credentials");
    ui.label(
        RichText::new(
            "Requests with the same token name and settings share a token in each environment.",
        )
        .color(p.faint)
        .small(),
    );
    if !signs_in {
        ui.checkbox(
            &mut oauth.auto_fetch_token,
            "Get a token when there is none",
        );
    }
    ui.checkbox(&mut oauth.auto_refresh_token, "Refresh an expired token");
}
