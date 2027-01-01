//! Bounded 8-message chat log, interactive chat input controller, and in-battle key routing
//! (`ChatLog`, `CHAT_COLORS`, `CHAT_LIMIT`).

/// Maximum chat message length in characters (`CHAT_LIMIT`).
pub const CHAT_LIMIT: usize = 240;
/// The most characters the 2005 game lets a player type.
pub const SWBF2_CHAT_LIMIT: usize = 62;
/// How long the shared chat box shows a line while chat is closed.
const LINE_SECONDS: u32 = 12;
/// How long a global or team line stays in either game with the longer chat duration.
pub const LONG_CHAT_SECONDS: u32 = 30;

/// Chat channel (`global`, `team`, or `server`).
///
/// Determines both the HUD text color (`CHAT_COLORS`) and the prefix tag prepended to rendered
/// lines (`[TEAM] ` or `[SERVER] `, with `Global` omitting any channel tag).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatChannel {
    Global,
    Team,
    Server,
}

impl ChatChannel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Team => "team",
            Self::Server => "server",
        }
    }

    /// Parses a wire or caller channel name (`"global"`, `"team"`, `"server"`).
    ///
    /// Mirrors the `Object.hasOwn(CHAT_COLORS, channel)` guard in `ChatLog.receive`,
    /// rejecting unknown channel identifiers before any message allocation occurs.
    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "global" => Some(ChatChannel::Global),
            "team" => Some(ChatChannel::Team),
            "server" => Some(ChatChannel::Server),
            _ => None,
        }
    }

    /// CSS hex color for the channel (`CHAT_COLORS`).
    ///
    /// Global chat renders in yellow (`#ffff40`), team chat in green (`#50ff70`),
    /// and server announcements in light blue (`#60b8ff`).
    pub fn hex_color(self) -> &'static str {
        match self {
            ChatChannel::Global => "#ffff40",
            ChatChannel::Team => "#50ff70",
            ChatChannel::Server => "#60b8ff",
        }
    }

    /// Prompt prefix when typing a message (`"SAY: "` or `"TEAM: "`).
    pub fn prompt(self) -> &'static str {
        match self {
            ChatChannel::Team => "TEAM: ",
            _ => "SAY: ",
        }
    }
}

/// Sanitized chat message stored in `ChatLog`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub channel: ChatChannel,
    pub name: String,
    pub text: String,
    /// Original wording for a built-in server notice only. Host announcements stay literal.
    pub system: Option<String>,
    pub time: f64,
    /// The battle tick the line joined the 2005 message list at, which that game's HUD sets.
    pub tick: Option<u32>,
}

impl ChatMessage {
    /// Formats the chat line as rendered in the HUD chat feed.
    ///
    /// Server messages suppress the speaker name even if one was supplied (`[SERVER] <text>`),
    /// whereas player messages prepend `name: ` when `name` is non-empty.
    pub fn formatted_line(&self) -> String {
        let mut line = self.formatted_prefix();
        line.push_str(&self.text);
        line
    }

    /// The channel and speaker, kept separate when the scoreboard needs to elide a long name.
    pub fn formatted_prefix(&self) -> String {
        let prefix = match self.channel {
            ChatChannel::Server => "[SERVER]",
            ChatChannel::Team => "[TEAM]",
            ChatChannel::Global => "",
        };
        let prefix = if prefix.is_empty() { String::new() } else {
            format!("{} ", bfe_render::hud_model2::captions::caption(prefix))
        };
        if !self.name.is_empty() && self.channel != ChatChannel::Server {
            format!("{prefix}{}: ", self.name)
        } else {
            prefix
        }
    }
}

/// Keep submitted text, command routing and the displayed line in agreement.
/// An invisible mark inside a private command must not turn it into public chat.
pub fn visible_chat(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(bfe_text::hidden) {
        return text.into();
    }
    text.chars().filter_map(|c| {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            Some(' ')
        } else {
            (!bfe_text::hidden(c)).then_some(c)
        }
    }).collect::<String>().into()
}

/// Bounded 8-message chat log with control-character stripping (`ChatLog`).
#[derive(Clone, Debug, Default)]
pub struct ChatLog {
    pub messages: Vec<ChatMessage>,
    /// The chatDuration setting: whether the players' lines stay longer.
    pub long: bool,
}

impl ChatLog {
    /// Whether the shared chat box still shows `message` at `now_ms` while chat is closed.
    /// The longer duration leaves the server's announcements their usual time.
    pub fn is_recent(&self, message: &ChatMessage, now_ms: f64) -> bool {
        let long = self.long && message.channel != ChatChannel::Server;
        now_ms - message.time <= f64::from(if long { LONG_CHAT_SECONDS } else { LINE_SECONDS }) * 1000.
    }

    /// Creates an empty `ChatLog` pre-sized for the 8-message ring capacity.
    pub fn new() -> Self {
        Self {
            messages: Vec::with_capacity(8),
            long: false,
        }
    }

    /// Sanitizes and appends a message if valid, keeping at most 8 messages (`receive`).
    ///
    /// Controls and line separators in `text` are replaced with spaces before trimming
    /// and truncating to [`CHAT_LIMIT`] (`240`) characters, while control characters in `name` are
    /// stripped outright and capped at 48 characters. Characters that draw nothing, such as those
    /// that turn the writing direction, are left out of both. Empty post-trim messages are dropped.
    pub fn receive(
        &mut self,
        channel_name: &str,
        name: &str,
        text: &str,
        now_ms: f64,
    ) -> Option<ChatMessage> {
        let channel = ChatChannel::from_str_name(channel_name)?;
        let clean_text = visible_chat(text);
        let trimmed: String = clean_text.trim().chars().take(CHAT_LIMIT).collect();
        if trimmed.is_empty() {
            return None;
        }
        let clean_name: String = name
            .chars()
            .filter(|&c| !bfe_text::hidden(c))
            .take(48)
            .collect();
        let msg = ChatMessage {
            channel,
            name: clean_name,
            text: trimmed,
            system: None,
            time: now_ms,
            tick: None,
        };
        self.push(msg.clone());
        Some(msg)
    }

    /// Transfer the receiver's sanitized lines to the battle clock. Preserve
    /// the original system text needed to re-render after a language change.
    pub fn append_received(&mut self, received: &mut Self, now_ms: f64) {
        for mut message in received.messages.drain(..) {
            message.time = now_ms;
            self.push(message);
        }
    }

    fn push(&mut self, message: ChatMessage) {
        if self.messages.len() >= 8 {
            self.messages.remove(0);
        }
        self.messages.push(message);
    }

    /// Returns messages visible at `now_ms` (all messages while `chat_open` is `true`,
    /// or the [recent](Self::is_recent) ones otherwise).
    ///
    /// Opening the chat box reveals the full 8-message history even if older lines had faded out.
    pub fn visible_messages(&self, chat_open: bool, now_ms: f64) -> Vec<&ChatMessage> {
        self.messages
            .iter()
            .filter(|m| chat_open || self.is_recent(m, now_ms))
            .collect()
    }
}

/// Interactive chat input state (`createChat`).
///
/// Tracks the currently open channel (`Some(Global)` or `Some(Team)`), the in-progress `draft`
/// buffer, and the local `player_name` echoed when submitting messages locally.
#[derive(Clone, Debug, Default)]
pub struct ChatController {
    pub log: ChatLog,
    pub active_channel: Option<ChatChannel>,
    pub draft: String,
    pub player_name: String,
}

impl ChatController {
    /// Creates a new `ChatController` for `player_name`.
    pub fn new(player_name: impl Into<String>) -> Self {
        Self {
            log: ChatLog::new(),
            active_channel: None,
            draft: String::with_capacity(CHAT_LIMIT),
            player_name: player_name.into(),
        }
    }

    /// Whether the chat entry line is currently open (`isOpen`).
    #[inline]
    pub fn is_open(&self) -> bool {
        self.active_channel.is_some()
    }

    /// Processes a keydown event (`key`); returns `true` when swallowed by chat.
    ///
    /// When closed, only unmodified non-repeat `KeyT` (global) or `KeyY` (team) presses while
    /// `can_open` is `true` open the input line. When open, `Enter`/`NumpadEnter` commits any
    /// non-empty draft to `self.log` and closes, `Escape` cancels, and all other keys are
    /// swallowed so gameplay/menu listeners never fire.
    pub fn handle_key(
        &mut self,
        code: &str,
        repeat: bool,
        modifiers: bool,
        can_open: bool,
        now_ms: f64,
    ) -> bool {
        let mut sent = None;
        let handled =
            self.handle_key_with_send(code, repeat, modifiers, can_open, |channel, text| {
                sent = Some((channel, text.to_owned()));
            });
        if let Some((channel, text)) = sent {
            self.log
                .receive(channel.name(), &self.player_name, &text, now_ms);
        }
        handled
    }

    /// createChat replaces send for online play; only the server echoes an
    /// accepted message. Text entry and closing retain their offline behavior.
    pub fn handle_key_with_send(
        &mut self,
        code: &str,
        repeat: bool,
        modifiers: bool,
        can_open: bool,
        mut send: impl FnMut(ChatChannel, &str),
    ) -> bool {
        if self.active_channel.is_none() {
            if repeat || modifiers || !can_open {
                return false;
            }
            match code {
                "KeyT" => {
                    self.active_channel = Some(ChatChannel::Global);
                    self.draft.clear();
                    true
                }
                "KeyY" => {
                    self.active_channel = Some(ChatChannel::Team);
                    self.draft.clear();
                    true
                }
                _ => false,
            }
        } else {
            match code {
                "Enter" | "NumpadEnter" => {
                    if let Some(ch) = self.active_channel.take() {
                        let visible = visible_chat(&self.draft);
                        let text = visible.trim();
                        if !text.is_empty() {
                            send(ch, text);
                        }
                    }
                    self.draft.clear();
                    true
                }
                "Escape" => {
                    self.active_channel = None;
                    self.draft.clear();
                    true
                }
                "Backspace" => {
                    self.draft.pop();
                    true
                }
                // `Tab` is swallowed while chat is open so it never opens the scoreboard underneath.
                "Tab" => true,
                _ => true,
            }
        }
    }
}

/// High-level in-battle key action produced by `route_battle_key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleKeyAction {
    None,
    ChatHandled,
    ToggleMapOverlay,
    OpenScoreboardPeek,
    OpenPauseMenu,
    ToggleViewpoint,
    ToggleConsole,
    SquadCommand(u8),
}

/// Routes an in-battle key press across chat, map overlay (`M`), scoreboard (`Tab`),
/// pause (`Escape`), viewpoint (`Q`/`V`), console (`Backquote`), and squad commands (`F1`..`F4`).
#[allow(clippy::too_many_arguments)]
pub fn route_battle_key(
    code: &str,
    repeat: bool,
    modifiers: bool,
    chat: &mut ChatController,
    spawn_open: bool,
    scoreboard_open: bool,
    pause_open: bool,
    now_ms: f64,
) -> BattleKeyAction {
    let can_open_chat = !pause_open;
    if chat.handle_key(code, repeat, modifiers, can_open_chat, now_ms) {
        return BattleKeyAction::ChatHandled;
    }
    if repeat || modifiers || pause_open {
        return BattleKeyAction::None;
    }
    match code {
        "Escape" if !spawn_open && !scoreboard_open => BattleKeyAction::OpenPauseMenu,
        "Tab" if !spawn_open && !scoreboard_open => BattleKeyAction::OpenScoreboardPeek,
        "KeyM" if !scoreboard_open => BattleKeyAction::ToggleMapOverlay,
        "KeyQ" | "KeyV" if !spawn_open && !scoreboard_open => BattleKeyAction::ToggleViewpoint,
        "Backquote" => BattleKeyAction::ToggleConsole,
        "F1" if !spawn_open && !scoreboard_open => BattleKeyAction::SquadCommand(1),
        "F2" if !spawn_open && !scoreboard_open => BattleKeyAction::SquadCommand(2),
        "F3" if !spawn_open && !scoreboard_open => BattleKeyAction::SquadCommand(3),
        "F4" if !spawn_open && !scoreboard_open => BattleKeyAction::SquadCommand(4),
        _ => BattleKeyAction::None,
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn chat_keeps_control_characters_out_of_both_names_and_messages() {
        let mut log = ChatLog::new();
        let line = log.receive("global", "A\u{85}B", "a\u{85}b\u{9b}c\u{2028}d", 0.).unwrap();
        assert_eq!((line.name.as_str(), line.text.as_str()), ("AB", "a b c d"));
        assert!(log.receive("global", "A", "\u{9b}", 0.).is_none());
    }

    #[test]
    fn a_line_cannot_turn_the_writing_direction_or_hide_characters() {
        let mut log = ChatLog::new();
        let line = log.receive("global", "Ce\u{202e}dar\u{200b}\u{2066}", "ho\u{202e}ld\u{200d} ที่ นำ้\u{feff}", 0.).unwrap();
        assert_eq!((line.name.as_str(), line.text.as_str()), ("Cedar", "hold ที่ นำ้"));
        assert!(log.receive("global", "Cedar", "\u{202e}\u{200b}", 0.).is_none());
    }

    #[test]
    fn a_line_is_its_channel_and_speaker_then_its_text() {
        let line = |channel, name: &str| {
            let message = ChatMessage { name: name.into(), text: "hold: here".into(), system: None, channel, time: 0.0, tick: None };
            assert_eq!(message.formatted_line(), message.formatted_prefix() + "hold: here");
            message.formatted_prefix()
        };
        assert_eq!(line(ChatChannel::Global, "Cedar"), "Cedar: ");
        assert_eq!(line(ChatChannel::Team, "Кедр"), "[TEAM] Кедр: ");
        // The server speaks under its own tag, whatever name came with the message.
        assert_eq!(line(ChatChannel::Server, "Cedar"), "[SERVER] ");
        assert_eq!(line(ChatChannel::Global, ""), "");
        assert_eq!(line(ChatChannel::Team, ""), "[TEAM] ");
    }

    #[test]
    fn the_longer_duration_keeps_player_lines_and_no_announcement() {
        let mut log = ChatLog::new();
        for channel in ["global", "team", "server"] {
            log.receive(channel, "Cedar", "hold", 1_000.).unwrap();
        }
        let shown = |log: &ChatLog, open, now| log.visible_messages(open, now).iter().map(|m| m.channel).collect::<Vec<_>>();
        let all = [ChatChannel::Global, ChatChannel::Team, ChatChannel::Server];
        // As released: every line for twelve seconds.
        assert_eq!(shown(&log, false, 13_000.), all);
        assert_eq!(shown(&log, false, 13_001.), []);
        log.long = true;
        assert_eq!(shown(&log, false, 13_000.), all);
        assert_eq!(shown(&log, false, 13_001.), all[..2]);
        assert_eq!(shown(&log, false, 31_000.), all[..2]);
        assert_eq!(shown(&log, false, 31_001.), []);
        // Opening chat still brings back the kept history.
        assert_eq!(shown(&log, true, 60_000.), all);
    }

    #[test]
    fn a_longer_stay_keeps_the_same_eight_newest_lines() {
        let mut log = ChatLog { long: true, ..ChatLog::new() };
        for i in 0..10 {
            log.receive("team", "Cedar", &i.to_string(), f64::from(i)).unwrap();
        }
        let shown: Vec<_> = log.visible_messages(false, 29_000.).iter().map(|m| m.text.as_str()).collect();
        assert_eq!(shown, ["2", "3", "4", "5", "6", "7", "8", "9"]);
    }

    #[test]
    fn submitted_chat_matches_the_visible_line() {
        let mut chat = ChatController::new("Player");
        let mut sent = Vec::new();
        for input in ["/rep\u{200b}ort 12 aim", "Café ที่\u{202e}", "\u{2066}"] {
            chat.handle_key("KeyT", false, false, true, 0.);
            chat.draft = input.into();
            chat.handle_key_with_send("Enter", false, false, true, |_, text| sent.push(text.to_owned()));
        }
        assert_eq!(sent, ["/report 12 aim", "Café ที่"]);
    }

    #[test]
    fn online_submission_waits_for_server_echo_and_cancel_sends_nothing() {
        let mut chat = ChatController::new("Player");
        chat.handle_key("KeyY", false, false, true, 0.0);
        chat.draft = " hello ".into();
        let mut sent = Vec::new();
        chat.handle_key_with_send("Enter", false, false, true, |channel, text| {
            sent.push((channel, text.to_owned()))
        });
        assert_eq!(sent, vec![(ChatChannel::Team, "hello".into())]);
        assert!(chat.log.messages.is_empty());
        assert!(!chat.is_open());
        chat.handle_key("KeyT", false, false, true, 0.0);
        chat.draft = "cancel".into();
        chat.handle_key_with_send("Escape", false, false, true, |_, _| {
            panic!("cancel sent chat")
        });
        assert!(!chat.is_open());
    }
}
