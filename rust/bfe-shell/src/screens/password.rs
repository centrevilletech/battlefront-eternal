//! Joining a server that asks for a password. JOIN (and a double click, and
//! Direct Connect) on a server whose listing says `password: true` opens the
//! prompt; a join the server refuses for its password opens it again with the
//! server's reason. The password rides in the join's hello, inside the
//! transport's encrypted handshake. A password lives in memory only, for the
//! join it was typed for: never written to disk, never printed in a log or a
//! panic message (a [`Secret`] cannot be serialized and its `Debug` hides it).

use super::{MultiplayerLaunch, ShellAction, ShellApp};
use std::fmt;

/// The longest password the prompt takes.
pub const MAX_PASSWORD: usize = 64;

/// A server password. `Debug` never prints it, so no log shows it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// A password as typed: control characters dropped, at most [`MAX_PASSWORD`] characters.
    pub fn new(text: &str) -> Self {
        Self(text.chars().filter(|c| !c.is_control()).take(MAX_PASSWORD).collect())
    }

    /// The password itself, for the join's hello (and a host's own server) only.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The open prompt: the join it completes, what is typed, and why it is asked again.
#[derive(Clone, Debug, PartialEq)]
pub struct PasswordPrompt {
    pub launch: MultiplayerLaunch,
    /// The server's name as its row shows it.
    pub server_name: String,
    pub draft: Secret,
    /// The server's reason when it refused the last try ("Wrong password."), or ours.
    pub message: Option<String>,
}

/// The server's reason when it refused a join for its password, in the words it
/// sends ("This server needs a password." / "Wrong password.").
pub fn password_refusal(error: &str) -> Option<&'static str> {
    if error.contains("Wrong password") {
        Some("Wrong password.")
    } else if error.contains("needs a password") {
        Some("This server needs a password.")
    } else {
        None
    }
}

impl ShellApp {
    /// Asks for the password of the server `launch` joins.
    pub fn ask_password(&mut self, launch: MultiplayerLaunch, server_name: String, message: Option<String>) {
        self.password_prompt = Some(PasswordPrompt { launch, server_name, draft: Secret::default(), message });
        self.password_asks = self.password_asks.wrapping_add(1);
        self.sound_queue.push("shell_menu_enter");
    }

    pub fn password_edited(&mut self, text: &str) {
        if let Some(prompt) = &mut self.password_prompt {
            prompt.draft = Secret::new(text);
            prompt.message = None;
        }
    }

    /// JOIN on the prompt: the join goes ahead with the password, held by that
    /// join's launch only.
    pub fn password_submit(&mut self) {
        let Some(mut prompt) = self.password_prompt.take() else { return };
        if prompt.draft.is_empty() {
            prompt.message = Some("Enter the server's password.".into());
            self.sound_queue.push("shell_menu_error");
            self.password_prompt = Some(prompt);
            return;
        }
        let mut launch = prompt.launch;
        launch.password = Some(prompt.draft);
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::LaunchMultiplayer(launch));
    }

    pub fn password_cancel(&mut self) {
        if self.password_prompt.take().is_some() {
            self.sound_queue.push("shell_menu_cancel");
        }
    }

    /// A join the server refused: when the reason is its password, the prompt
    /// opens again saying so, empty, and this returns true; any other refusal
    /// is not the prompt's.
    pub fn password_refused(&mut self, launch: &MultiplayerLaunch, error: &str) -> bool {
        let Some(reason) = password_refusal(error) else { return false };
        let name = self
            .mp_servers
            .iter()
            .find(|s| s.id == launch.server_id)
            .map(|s| s.name.clone())
            .or_else(|| launch.direct_target())
            .unwrap_or_else(|| launch.server_id.clone());
        let mut retry = launch.clone();
        retry.password = None;
        self.ask_password(retry, name, Some(reason.to_string()));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::{MultiplayerKind, ShellAction};
    use bfe_online::browser::{ServerBrowser, ServerEntry};

    fn app() -> ShellApp {
        // A player with the 2004 game: one prepared map.
        let shell = serde_json::json!({"maps": [{"id": "nab2", "name": "NABOO: THEED", "extracted": true,
            "eras": {"cw": {"teams": ["rep", "cis"]}}}]});
        let mut app = ShellApp::new(crate::data::read_shell_data(Some(&shell), None, None), None);
        app.profile.name = "PLAYER".to_string();
        app
    }

    fn launched(app: &mut ShellApp) -> Option<crate::screens::MultiplayerLaunch> {
        match app.take_action() {
            Some(ShellAction::LaunchMultiplayer(launch)) => Some(launch),
            _ => None,
        }
    }

    // JOIN on a locked server asks for its password; an empty one is not sent;
    // the join goes with the typed one; the next join asks again (nothing is
    // remembered); a refused one asks again with the server's reason; no Debug
    // output shows a password.
    #[test]
    fn a_locked_server_asks_for_its_password_every_time_and_never_keeps_it() {
        let mut app = app();
        let mut browser = ServerBrowser::default();
        let locked: ServerEntry = serde_json::from_str(r#"{"id":"s1","name":"Club","password":true,"battle":{"map":"nab2"}}"#).unwrap();
        let open: ServerEntry = serde_json::from_str(r#"{"id":"s2","name":"Open","password":"yes","battle":{"map":"nab2"}}"#).unwrap();
        assert!(locked.password && !open.password, "only JSON true locks a row");

        // A first join asks for a profile, then for the password.
        app.profile.name = String::new();
        app.join_browser_server(locked.clone(), MultiplayerKind::Online, &mut browser);
        assert!(app.take_action().is_none() && app.password_prompt.is_none());
        app.profile.draft = "PLAYER".into();
        app.accept(&mut browser);
        assert!(app.take_action().is_none());
        assert!(app.password_prompt.is_some(), "the resumed join asks for the password");
        app.password_cancel();

        app.join_browser_server(open, MultiplayerKind::Online, &mut browser);
        assert!(launched(&mut app).is_some_and(|l| l.password.is_none()));

        app.join_browser_server(locked.clone(), MultiplayerKind::Online, &mut browser);
        assert!(app.take_action().is_none());
        assert_eq!(app.password_prompt.as_ref().map(|p| p.server_name.as_str()), Some("Club"));
        app.password_submit();
        assert!(app.take_action().is_none() && app.password_prompt.as_ref().is_some_and(|p| p.message.is_some()));
        app.password_edited("hunter2");
        app.password_submit();
        let launch = launched(&mut app).expect("joins");
        assert_eq!(launch.password.as_ref().map(Secret::reveal), Some("hunter2"));
        assert!(!format!("{launch:?}").contains("hunter2"), "a launch never prints its password");

        app.join_browser_server(locked, MultiplayerKind::Online, &mut browser);
        assert!(app.take_action().is_none(), "the next join asks again: nothing was kept");
        let prompt = app.password_prompt.as_ref().expect("asked again");
        assert!(prompt.draft.is_empty() && !format!("{prompt:?}").contains("hunter2"));
        app.password_cancel();

        assert!(!app.password_refused(&launch, "Server is full."));
        assert!(app.password_refused(&launch, "Join refused: Wrong password."));
        let prompt = app.password_prompt.as_ref().expect("asked again");
        assert_eq!((prompt.message.as_deref(), prompt.launch.password.is_none()), (Some("Wrong password."), true));
        assert!(!prompt.server_name.is_empty());
        app.password_cancel();
        assert!(app.password_prompt.is_none() && app.take_action().is_none());
    }
}
