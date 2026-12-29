use super::paint::Painter;
use super::{BattleView, ChatEntry, Phase};
use crate::BattleUiSurface;
use bfe_render::hud_model2::catalog::Catalog;
use std::path::Path;

/// Owns only presentation resources. A world or an online replica supplies the same borrowed view.
pub struct Screens {
    pub catalog: Catalog,
    /// Localized pilot binding, refreshed at admission and when controls change.
    pub takeoff_key: String,
    /// The player's Accept and Decline keys as the 2005 game captions them (the hero offer names them).
    pub hero_keys: [String; 2],
    /// The control hints worded for the game pad in use, by hint slot; empty with keyboard and mouse.
    pub pad_hints: Vec<String>,
    /// Translated keyboard hints, rebuilt when the player changes bindings.
    pub keyboard_hints: Vec<String>,
    pub change_unit_hint: String,
    /// What the carrier of a one-flag battle's flag is told to do ([`super::FLAG_GOAL`] or
    /// [`super::FLAG_GOAL_SPACE`]), and that in the player's language.
    pub flag_goal: &'static str,
    pub flag_goal_hint: String,
    /// The gameplayTips setting: whether the tooltip strip shows its control hints.
    pub tooltips: bool,
    /// The chatDuration setting: whether the players' chat lines stay longer than the list's
    /// own time.
    pub long_chat: bool,
    /// The end of the battle as the end display shows it this frame (set before each draw).
    pub end: Option<super::EndShow>,
    /// The line the player is typing: the team channel and whether the cursor is lit, with
    /// its text in `draft`. None while the entry line is closed.
    entry: Option<(bool, bool)>,
    draft: String,
    /// The most recent draw showed the playing HUD, with its message list and entry line.
    pub messages_drawn: bool,
    /// How black the end display's fade made the most recent draw (0 without one; the statistics
    /// on black count as 0, since they are drawn over it).
    pub end_darkness: f32,
    /// Geometry and glyph layers omitted by the most recent draw budget.
    pub omitted_quads: usize,
    playing: super::playing::Memory,
    /// The aiming reticle's look (the reticleEffects setting) and its motion's state. The HUD has no
    /// other Classic and Enhanced choice, so the message list follows this one too.
    pub reticle: super::playing::ReticleStyle,
}

impl Screens {
    pub fn open(root: &Path, language: &str) -> Result<Self, String> {
        Ok(Self::new(Catalog::open(root, language)?))
    }
    pub fn new(catalog: Catalog) -> Self {
        Self {
            catalog,
            takeoff_key: String::new(),
            hero_keys: Default::default(),
            pad_hints: Vec::new(),
            keyboard_hints: Vec::new(),
            change_unit_hint: String::new(),
            flag_goal: super::FLAG_GOAL,
            flag_goal_hint: super::FLAG_GOAL.into(),
            tooltips: true,
            long_chat: false,
            end: None,
            entry: None,
            draft: String::new(),
            messages_drawn: false,
            end_darkness: 0.,
            omitted_quads: 0,
            playing: Default::default(),
            reticle: Default::default(),
        }
    }
    /// View action only. Leave movement, aim and the spawn screen alone.
    pub fn toggle_map(&mut self) {
        self.playing.large_map = !self.playing.large_map;
    }

    pub fn map_expanded(&self) -> bool {
        self.playing.large_map
    }

    pub fn close_map(&mut self) {
        self.playing.large_map = false;
    }

    /// Opens, updates or closes the entry line the next draws show.
    pub fn set_chat_entry(&mut self, entry: Option<ChatEntry<'_>>) {
        self.entry = entry.map(|line| (line.team, line.cursor));
        self.draft.clear();
        if let Some(line) = entry {
            self.draft.push_str(line.draft);
        }
    }

    /// A menu replaces the world HUD. Paint just the received chat and draft, using
    /// the same font, wrapping, fade and cursor as the live chat.
    pub fn draw_page_chat(
        &self,
        surface: &mut dyn BattleUiSurface,
        viewport: [f64; 2],
        events: &[super::Event<'_>],
        tick: u32,
        fraction: f32,
        band: Option<f64>,
    ) {
        let mut p = Painter::new(surface, &self.catalog, viewport);
        // Chat has already been addressed to this client. There are no combat notices here.
        let list = super::playing::MessageList {
            tick, player: 0, team: 0, mode: super::Mode::Other, events, long_chat: self.long_chat,
        };
        super::playing::chat_list(&mut p, &list, fraction, band, self.reticle.enhanced);
        self.draw_entry(&mut p);
    }

    /// Before each frame, drawn or not: whether the player carries a neutral flag whose scoring zone
    /// is known. His instruction starts afresh with each flag he takes, also behind a scoreboard,
    /// and keeps its time while the battle's screen is not drawn.
    pub fn observe_flag_goal(&mut self, carrying: bool) {
        self.playing.goal.observe(carrying);
    }

    /// How many of `steps` battle ticks the control hints advance by: none while a new flag carrier's
    /// instruction has the strip, so a hint keeps the time it has left.
    pub fn hint_steps(&self, view: &BattleView<'_>, steps: u32) -> u32 {
        if self.playing.goal.pending(view) { 0 } else { steps }
    }

    fn draw_entry(&self, p: &mut Painter<'_>) {
        if let Some((team, cursor)) = self.entry {
            p.instrument(bfe_render::interface::Instrument::Chat, |p| {
                super::playing::chat_entry(p, &ChatEntry { team, draft: &self.draft, cursor });
            });
        }
    }

    pub fn draw(
        &mut self,
        surface: &mut dyn BattleUiSurface,
        view: &BattleView<'_>,
        viewport: [f64; 2],
        fraction: f32,
    ) {
        self.omitted_quads = 0;
        self.messages_drawn = false;
        self.end_darkness = 0.;
        if viewport.iter().any(|n| !n.is_finite() || *n <= 0.) {
            return;
        }
        let mut p = Painter::new(surface, &self.catalog, viewport);
        p.sharp = self.reticle.enhanced;
        match view.phase {
            // The statistics come after the end display's fade, on black; the boards draw
            // over it.
            Phase::Ended(_) => super::end::black(&mut p, 1.),
            // The spawn launcher, shared by both games, is drawn while the player chooses.
            Phase::Spawn => {}
            Phase::Playing => {
                let quiet;
                let view = if self.tooltips {
                    view
                } else {
                    quiet = BattleView { enter_prompt: None, tooltip: None, ..*view };
                    &quiet
                };
                super::playing::draw(
                    &mut p,
                    view,
                    fraction,
                    &self.takeoff_key,
                    &self.hero_keys,
                    if self.pad_hints.is_empty() { &self.keyboard_hints } else { &self.pad_hints },
                    if self.pad_hints.is_empty() { &self.change_unit_hint } else { "" },
                    &self.flag_goal_hint,
                    &mut self.playing,
                    &mut self.reticle,
                    self.long_chat,
                );
                self.draw_entry(&mut p);
                self.messages_drawn = true;
            }
        }
        if let Some(end) = self.end.filter(|_| !matches!(view.phase, Phase::Ended(_))) {
            super::end::draw(&mut p, end);
            if end.won.is_some() {
                self.end_darkness = end.darkness();
            }
        }
        self.omitted_quads = p.omitted_quads;
    }
}
