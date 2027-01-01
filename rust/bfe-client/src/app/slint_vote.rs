//! One overlay for either game's results and for the map-free lobby.
use super::{
    battle::BattleAuthority,
    shell::ShellHost,
    slint_models::sync_rows,
    slint_pictures::{AsyncPictureCache, PictureLookup},
    slint_ui::{GameUi, SlintHost, VoteButton, VoteCard, VoteModel},
    text_language::caption,
    AppState,
};
use crate::online::{
    rotation::NextMatch,
    selection::Selection,
    vote::{Ballot, ABSTAIN, SCORE},
};
use bfe_online::vote::{Card, Counts, AGAIN, OTHER, RANDOM};
use bfe_transport::endpoint::Endpoint;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{cell::Cell, rc::Rc};

/// The open ballot, its connection, and the battle announced after it.
fn session(state: &mut AppState) -> Option<(&mut Ballot, &mut Endpoint, Option<&NextMatch>)> {
    match state {
        AppState::Battle(b) if !b.chat.is_open() && !b.pause_menu.is_open && !b.options_open => {
            let BattleAuthority::Online { client, .. } = &mut b.authority else {
                return None;
            };
            Some((client.receiver.voting.ballot.as_mut()?, &mut client.endpoint, client.receiver.next_match.as_ref()))
        }
        AppState::SitOut { session, .. } => {
            let client = &mut session.client;
            Some((client.lobby.voting.ballot.as_mut()?, &mut client.endpoint, client.lobby.next.as_ref()))
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct VoteUi {
    click: Rc<Cell<Option<(u8, usize)>>>,
    round: String,
    language: usize,
    set: u8,
    winner: Option<String>,
    /// How long the announced battle still takes, or that it is loading.
    foot: super::next_battle::Foot,
    counts: Option<Counts>,
    pending: Vec<(usize, String)>,
    cards: Rc<VecModel<VoteCard>>,
    buttons: Rc<VecModel<VoteButton>>,
}

impl VoteUi {
    pub(super) fn install(root: &GameUi) -> Self {
        let state = Self::default();
        let model = root.global::<VoteModel>();
        model.on_vote_count(|n| bfe_render::counted!("{n} votes", "{n} vote", n.max(0) as usize).into());
        let click = state.click.clone();
        model.on_activate(move |set, slot| click.set(Some((set as u8, slot as usize))));
        model.set_cards(ModelRc::from(state.cards.clone()));
        model.set_buttons(ModelRc::from(state.buttons.clone()));
        state
    }

    fn populate(&mut self, ballot: &Ballot, shell: Option<&ShellHost>) {
        self.language = bfe_render::hud_model2::language::active().index();
        self.round.clone_from(&ballot.round);
        self.set = ballot.set;
        self.winner = ballot.winner.as_ref().map(|c| c.battle.clone());
        self.pending.clear();
        self.counts = None;
        let cards = ballot.offer.iter().flat_map(|o| &o.cards).chain(&ballot.winner);
        let rows: Vec<_> = cards
            .enumerate()
            .map(|(i, card)| {
                let (row, picture) = row(card, shell);
                if let Some(path) = picture {
                    self.pending.push((i, path));
                }
                row
            })
            .collect();
        sync_rows(&self.cards, &rows);
        let mut actions = Vec::new();
        let mut button = |slot: usize, label: String| {
            actions.push(VoteButton {
                slot: slot as i32,
                label: label.into(),
                votes: -1,
            })
        };
        if let Some(offer) = &ballot.offer {
            if offer.refreshes != 0 {
                button(
                    OTHER,
                    bfe_render::counted!("Other Scenarios ({n} left)", "Other Scenarios ({n} left)", offer.refreshes as usize),
                );
            }
            if offer.again.is_some() {
                button(AGAIN, caption("Play Again").into());
            }
            if offer.random {
                button(RANDOM, caption("Random").into());
            }
            button(ABSTAIN, caption("Abstain").into());
        }
        button(SCORE, caption("Scoreboard").into());
        sync_rows(&self.buttons, &actions);
    }

    fn update(&mut self, ballot: &Ballot, model: &VoteModel<'_>) {
        if self.counts == Some(ballot.counts) {
            return;
        }
        self.counts = Some(ballot.counts);
        let Some(offer) = &ballot.offer else {
            model.set_recorded(-1);
            return;
        };
        let counts = ballot.counts;
        model.set_recorded(offer.slot(counts.yours).unwrap_or(ABSTAIN) as i32);
        for i in 0..self.cards.row_count() {
            let Some(mut row) = self.cards.row_data(i) else {
                continue;
            };
            let n = i32::from(counts.votes[i]);
            if row.votes != n {
                row.votes = n;
                self.cards.set_row_data(i, row);
            }
        }
        for i in 0..self.buttons.row_count() {
            let Some(mut row) = self.buttons.row_data(i) else {
                continue;
            };
            if let Some(&n) = counts.votes.get(row.slot as usize) {
                if row.votes != i32::from(n) {
                    row.votes = i32::from(n);
                    self.buttons.set_row_data(i, row);
                }
            }
        }
    }

    fn pictures(&mut self, cache: &mut AsyncPictureCache, shell: &ShellHost) {
        cache.poll();
        while let Some((i, path)) = self.pending.last() {
            if cache.busy() {
                return;
            }
            let PictureLookup::Ready(picture) = cache.get_file(&shell.app.data, path) else {
                return;
            };
            if let (Some(image), Some(mut row)) = (picture, self.cards.row_data(*i)) {
                row.has_picture = true;
                row.picture = image;
                self.cards.set_row_data(*i, row);
            }
            self.pending.pop();
        }
    }
}

/// Only a key found in the local catalogue can name a picture. No server
/// string is interpreted as a file path, even for add-on maps.
fn row(card: &Card, shell: Option<&ShellHost>) -> (VoteCard, Option<String>) {
    let Ok(s) = Selection::announced(&card.battle) else {
        return (Default::default(), None);
    };
    let mut text = NextMatch::caption(&card.battle, s.family, &s.map, &s.side, &s.era, &card.labels);
    let picture = shell.and_then(|shell| {
        let data = &shell.app.data;
        let map = data
            .maps
            .iter()
            .find(|m| m.family == s.family && m.id == s.map && m.extracted != Some(false))?;
        if bfe_online::scenario::display_title(&card.labels.display_name).is_empty() {
            let name = (s.family == bfe_family::GameFamily::Swbf2)
                .then(|| data.later_texts.maps.get(&s.map))
                .flatten()
                .map(|(title, _)| title)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&map.name);
            if !name.trim().is_empty() {
                text.title = caption(name).to_owned();
            }
        }
        data.map_pictures
            .get(&format!("{}/{}", s.family.as_str(), s.map))
            .cloned()
    });
    if s.family == bfe_family::GameFamily::Swbf1 {
        // Entries can name opposite starting sides of the same era.
        let side = bfe_online::text::display_text(&s.side, 16).to_uppercase();
        text.rule = if text.rule.is_empty() { side } else { format!("{side} · {}", text.rule) };
    }
    (
        VoteCard {
            title: text.title.into(),
            battle: text.battle.into(),
            rule: text.rule.into(),
            label: text.label.into(),
            ..Default::default()
        },
        picture,
    )
}

impl SlintHost {
    pub(super) fn sync_vote(&mut self, state: &mut AppState, shell: Option<&ShellHost>) {
        let model = self.root.global::<VoteModel>();
        let Some((ballot, endpoint, next)) = session(state) else {
            if model.get_active() {
                model.set_active(false);
                self.vote.click.take();
                self.vote.round.clear();
                self.vote.pending.clear();
                sync_rows(&self.vote.cards, &[]);
                sync_rows(&self.vote.buttons, &[]);
            }
            return;
        };
        if self.vote.language != bfe_render::hud_model2::language::active().index()
            || self.vote.round != ballot.round
            || self.vote.set != ballot.set
            || self.vote.winner.as_deref() != ballot.winner.as_ref().map(|c| c.battle.as_str())
        {
            self.vote.populate(ballot, shell);
            model.set_ballot(i32::from(ballot.set));
            model.set_won(ballot.winner.is_some());
        }
        if let Some(shell) = shell.filter(|_| !self.vote.pending.is_empty()) {
            self.vote.pictures(&mut self.pictures, shell);
        }
        self.vote.update(ballot, &model);
        let seconds = ballot.seconds(endpoint.now()) as i32;
        if model.get_seconds() != seconds {
            model.set_seconds(seconds);
        }
        self.vote.foot.update(next, endpoint.now());
        let status = self.vote.foot.foot.as_ref().map_or("", |foot| foot.text.as_str());
        if model.get_next_status().as_str() != status {
            model.set_next_status(status.into());
        }
        if model.get_scores() != ballot.scores {
            model.set_scores(ballot.scores);
        }
        if model.get_cursor() != ballot.focus as i32 {
            model.set_cursor(ballot.focus as i32);
        }
        if model.get_failed() != ballot.failed {
            model.set_failed(ballot.failed);
        }
        if !model.get_active() {
            model.set_active(true);
        }
    }

    pub(super) fn vote_click(&self, state: &mut AppState) {
        if let Some((set, slot)) = self.vote.click.take() {
            if let Some((b, endpoint, _)) = session(state) {
                if self.vote.round == b.round {
                    b.activate(set, slot, endpoint);
                }
            }
        }
    }

    pub(super) fn vote_key(&mut self, state: &mut AppState, code: &'static str, down: bool, repeat: bool) -> bool {
        let Some((b, endpoint, _)) = session(state) else {
            return false;
        };
        // A packet can arrive after presentation but before this event.
        // Accept neither half of a key press until this set is on screen.
        if !self.root.global::<VoteModel>().get_active() || b.set != self.vote.set || b.round != self.vote.round {
            return true;
        }
        if repeat {
            return b.blocks_repeat(code);
        }
        if b.key(code, down, self.root.get_vote_columns() as usize, endpoint) {
            self.set_keyboard_nav(true);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vote_card_without_picture_keeps_game_rule_and_host_text_separate() {
        for (battle, detail, rule) in [
            (
                "?map=swbf2/yard&side=all&heroes=1",
                "BFII · GCW · Conquest",
                "Heroes on",
            ),
            (
                "?map=swbf2/yard&side=all&heroes=0",
                "BFII · GCW · Conquest",
                "Heroes off",
            ),
            (
                "?map=swbf2/yard&side=rep&mode=1flag&limit=5",
                "BFII · CW · 1-flag CTF",
                "First to 5",
            ),
            ("?map=yard&side=cis", "BF · CW · Conquest", "CIS"),
            ("?map=yard&side=cis&padAimAssist=1", "BF · CW · Conquest", "CIS · Controller Aim Assist: On"),
            ("?map=yard&side=cis&padAimAssist=0", "BF · CW · Conquest", "CIS"),
            (
                "?map=swbf2/yard&side=all&heroes=1&padAimAssist=1",
                "BFII · GCW · Conquest",
                "Heroes on · Controller Aim Assist: On",
            ),
        ] {
            let card = Card {
                id: 1,
                battle: battle.into(),
                labels: bfe_online::scenario::Labels {
                    display_name: "Freight yard".into(),
                    label: "Evening shift".into(),
                },
            };
            let (entry, path) = row(&card, None);
            assert!(path.is_none() && !entry.has_picture);
            assert_eq!(entry.title.as_str(), "Freight yard");
            assert_eq!(entry.battle.as_str(), detail);
            assert_eq!(entry.rule.as_str(), rule);
            assert_eq!(entry.label.as_str(), "Evening shift");
        }
    }
}
