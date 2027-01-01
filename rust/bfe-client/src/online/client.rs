//! One native frame receives packets, consumes the input batch and publishes
//! an own camera. No authoritative World or Node host is created by a join.
use super::{info, input::Sender, receiver::Receiver, replicas::Replicas};
use crate::{
    generated_input::{ClientCommand, ClientFlightCommand, ClientLook},
    host::World,
    input::ViewActions,
    scene::{MapCamera, View},
};
use bfe_presentation::{aim::View as AimView, cameras::math::V8};
use bfe_transport::{connection::Lane, endpoint::Endpoint, layout::close_code};
/// The endpoint clock starts before the battle has finished loading.
/// The first pump sends the handshake. Only then is the server on the clock.
pub(super) fn join_timed_out(start: &mut Option<f64>, now: f64, admitted: bool) -> bool {
    let first = *start.get_or_insert(now);
    !admitted && now - first >= 30_000.
}
// Loading and the live connection have to agree on when a join is complete.
// A changed match can send its next battle in place of a welcome.
fn admitted(authenticated: bool, receiver: &Receiver) -> bool {
    authenticated && (receiver.welcomed || receiver.next_match.is_some())
}

#[test]
fn a_slow_first_draw_waits_for_both_authentication_and_the_welcome_or_rotation() {
    let mut r = Receiver::new(serde_json::Value::Null);
    assert!(!admitted(false, &r));
    assert!(!admitted(true, &r));
    r.welcomed = true;
    assert!(!admitted(false, &r));
    assert!(admitted(true, &r));
    r.welcomed = false;
    r.next_match = Some(super::rotation::NextMatch {
        query: String::new(), family: bfe_family::GameFamily::Swbf1, map: "kas2".into(),
        side: "rep".into(), era: "cw".into(), ready_at: 1000., wait: 1000., scenario: None, tally: Default::default(), asked: false,
    });
    assert!(!admitted(false, &r));
    assert!(admitted(true, &r));
}

/// How long after the next battle was due the client waits for it before giving up.
const NEXT_BATTLE_PATIENCE_MS: f64 = 60_000.;
/// Whether the announced next battle (due at `ready_at`) is so late that the server is gone.
fn next_battle_overdue(now: f64, ready_at: f64) -> bool {
    now > ready_at + NEXT_BATTLE_PATIENCE_MS
}
#[cfg(test)]
#[test]
fn an_end_table_waits_a_minute_for_the_next_battle_then_gives_up() {
    assert!(!next_battle_overdue(10_000., 10_000.));
    assert!(!next_battle_overdue(70_000., 10_000.));
    assert!(next_battle_overdue(70_001., 10_000.));
}
#[cfg(test)]
#[test]
fn a_join_has_a_deadline_until_game_admission() {
    // Shader compilation and asset uploads can take longer than a join.
    let mut start = None;
    assert!(!join_timed_out(&mut start, 82_000., false));
    assert!(!join_timed_out(&mut start, 111_999., false));
    assert!(join_timed_out(&mut start, 112_000., false));
    assert!(!join_timed_out(&mut start, 130_500., true));
}
mod bfe_server_reason {
    /// The refusal a server sends for a 2005 match that ended while joining.
    pub const MATCH_CHANGED: &str = "match-changed";
}
/// Whether the server closed `endpoint` refusing the join for its version,
/// or because the 2005 match the join named ended: a battle join and a
/// sit-out join then both look for the server's current battle before they
/// give up.
pub(super) fn refused_for_another_battle(endpoint: &Endpoint) -> bool {
    endpoint.connection.as_ref().and_then(|c| c.closed).is_some_and(|c| c.code == close_code::VERSION as u64
        || c.code == close_code::REJECTED as u64 && c.reason() == bfe_server_reason::MATCH_CHANGED.as_bytes())
}
pub struct Client {
    pub receiver: Box<Receiver>,
    pub sender: Box<Sender>,
    pub replay: Box<super::replay::Replay>,
    pub endpoint: Box<Endpoint>,
    pub camera: Box<MapCamera>,
    rotation_probe: Option<super::rotation::Probe>,
    pub rotation_ready: bool,
    // The announced battle's server runs another version: the end of this join.
    rotation_mismatch: Option<String>,
    // The `HOST:PORT` that answered /info, and the battle query loaded from it.
    target: String,
    query: String,
    pub watch_expected: bool,
    pub(crate) pad_aim_assist: bool,
    // Refused for content before the welcome: did the server change battle meanwhile?
    rejoin: Option<(super::rotation::Probe, f64, String)>,
    dt: f64,
    started: bool,
    authenticated: bool,
    connecting_at: Option<f64>,
    pub frames: u64,
    /// A 2005 join: the match asked for, the match joined once its signed
    /// answer checked out, and the messages that arrived before that check.
    swbf2: Option<Swbf2Join>,
    /// Whether the server's signed answer gave this 2005 join the sit-out
    /// role: nothing more is read here, and the map-free session takes the
    /// connection (`hand_over`).
    sat_out: bool,
    /// How this copy differs from the server's, for the sit-out screen (2005 battles).
    difference: Option<bfe_content_native::fingerprint::compare::Difference>,
    /// The server's mods this battle needs, each as the player holds it (`info::needed_mods`):
    /// a sit-out the server gives names those the player lacks.
    pub needs: Vec<super::sitout::NeededMod>,
}
struct Swbf2Join {
    expected: super::match2005::Expected,
    joined: Option<super::match2005::Joined>,
    held: super::match2005::Held,
}
impl Swbf2Join {
    /// What arrives before the signed answer is checked: held for that check,
    /// within the held bounds (false past one: the join fails), except while a
    /// rejoin is pending: the match changed while this join loaded and the
    /// client follows the server to its current battle, so the old match's
    /// messages, however many still come, are dropped.
    fn arrived(&mut self, rejoining: bool, text: bool, lane: Lane, bytes: &[u8], now: f64) -> bool {
        if rejoining || !(text || lane == Lane::State) {
            return true;
        }
        self.held.hold(text, bytes, now)
    }
}
#[cfg(test)]
#[test]
fn a_join_whose_match_changed_drops_the_old_matchs_messages_instead_of_failing() {
    let expected = super::match2005::Expected { mode: "hunt".into(), map: "swbf2/geo1".into(), token: "5eed".into(), content: None, data: None };
    let mut join = Swbf2Join { expected, joined: None, held: Default::default() };
    let full = super::match2005::Held::MESSAGES;
    assert!((0..full).all(|_| join.arrived(false, false, Lane::State, &[1, 2, 3], 0.)), "held for the signed answer's check");
    assert!(!join.arrived(false, false, Lane::State, &[1, 2, 3], 0.), "past the bound the join fails");
    join.held = Default::default();
    assert!((0..10 * full).all(|_| join.arrived(true, false, Lane::State, &[1, 2, 3], 0.)), "while a rejoin is pending nothing fails");
    assert_eq!(join.held.drain().count(), 0, "and nothing of the old match is kept");
}
impl Client {
    // Discovery, identity and DNS finish before the window event loop starts.
    // Handshake retries belong to receive(), so close and paint remain live.
    pub fn connect(endpoint: Box<Endpoint>, resources: &mut Replicas, camera: MapCamera, target: String, query: String) -> Result<Self, String> {
        let mut receiver = Box::new(Receiver::with_bounds(resources.descriptor.clone(), resources.wire_bounds));
        receiver.clock = super::clock::Clock::online();
        receiver.voting = super::vote::Voting::new(bfe_content::mission::Query::parse(&query).get("match"));
        let mut replay = Box::new(resources.replay.take().ok_or("native prediction resources already admitted")?);
        receiver.ground_doors = replay.ground_doors.take();
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(super::space_receiver::OnlineSpace::new(
                meta.clone(),
                resources.wire_bounds,
            )));
            if let Some(fleet) = &mut resources.space_fleet {
                fleet.reserve(meta.counts.fighters);
            }
            if let Some(effects) = &mut resources.space_effects {
                effects.reserve_fleet(meta.counts.fighters);
            }
        }
        Ok(Self {
            watch_expected: false,
            receiver,
            replay,
            sender: Box::new(Sender::for_battle(resources)),
            endpoint,
            camera: Box::new(camera),
            rotation_probe: None,
            rotation_mismatch: None,
            rotation_ready: false,
            target,
            pad_aim_assist: bfe_online::gameplay_rules::in_query(&query).contains(&bfe_online::gameplay_rules::Rule::ControllerAimAssist),
            query,
            rejoin: None,
            dt: 0.,
            started: false,
            authenticated: false,
            connecting_at: None,
            frames: 0,
            swbf2: None,
            sat_out: false,
            difference: None,
            needs: Vec::new(),
        })
    }
    /// Makes this join a 2005 match's: nothing the server sends is read
    /// until its signed answer names that match and a record table this
    /// build can read.
    pub fn expect_match(&mut self, expected: super::match2005::Expected) {
        self.swbf2 = Some(Swbf2Join { expected, joined: None, held: Default::default() });
    }
    /// The 2005 match this client joined, once checked.
    pub fn joined_match(&self) -> Option<&super::match2005::Joined> { self.swbf2.as_ref().and_then(|j| j.joined.as_ref()) }
    /// Whether the server's signed answer gave this join the sit-out role
    /// (its verified content is not the content this client loaded).
    pub fn sits_out(&self) -> bool { self.sat_out }
    /// Keep pumping the connection until the server sends its welcome or
    /// directs the client to a different match or the sit-out screen.
    pub fn awaiting_welcome(&self) -> bool {
        !self.sat_out && !self.rotation_ready && !admitted(self.authenticated, &self.receiver)
    }
    /// The map-free session of a join the server gave the sit-out role: this
    /// connection, the messages held while its signed answer was checked (read
    /// there under the same check), the notice that the battle's game data is
    /// not this client's, and the next battle to follow. This client keeps no
    /// connection afterwards.
    pub fn hand_over(&mut self) -> Option<super::sitout::SitOut> {
        if !self.sat_out { return None; }
        let join = self.swbf2.take()?;
        let endpoint = std::mem::replace(&mut self.endpoint, Box::new(Endpoint::detached()));
        let client = super::lobby_client::LobbyClient::resume(endpoint, join.expected, join.held);
        let mut session = super::sitout::SitOut::new(client, self.target.clone(), self.query.clone(), super::sitout::Why::OtherData);
        session.needs = self.needs.clone();
        session.difference = self.difference.take();
        Some(session)
    }
    /// Checks a 2005 join's signed answer once the handshake has it (the
    /// server's hello, which the handshake authenticated, is in), before or
    /// after a pump. True when the receive ends here: the match changed while
    /// joining (a rejoin starts) or the server gave the sit-out role.
    fn check_answer(&mut self) -> Result<bool, String> {
        // While a rejoin is pending its probe decides; the signed answer that
        // started it is not read again.
        let answered = !self.endpoint.server_hello.is_empty();
        if let Some(join) = self.swbf2.as_mut().filter(|join| join.joined.is_none() && answered && self.rejoin.is_none()) {
            let joined = match super::match2005::accept(&self.endpoint.server_hello, &join.expected) {
                Ok(joined) => joined,
                // The match ended while joining: look for the server's current battle.
                Err(super::match2005::Refusal::Changed) => {
                    // What the old match sent is not read: it is let go now.
                    join.held = Default::default();
                    let probe = super::rotation::Probe::changed(self.target.clone(), self.query.clone());
                    self.rejoin = Some((probe, self.endpoint.now(), super::match2005::CHANGED.into()));
                    return Ok(true);
                }
                Err(refusal) => return Err(refusal.text()),
            };
            // A client with the map plays only the match whose verified
            // content it loaded. Otherwise the server signed the sit-out role:
            // the battle is sat out in the map-free session, which takes this
            // connection and what it held, unread (`hand_over`).
            if joined.role != super::match2005::Role::Battle {
                self.sat_out = true;
                self.difference = joined.difference;
                return Ok(true);
            }
            // The predictor needs every soldier class's movement numbers, read
            // from this client's copy of the content the server admitted by the
            // same rule; content that cannot give one cannot take part.
            if let Some((class, why)) = &self.replay.swbf2_refused {
                return Err(super::match2005::class_refusal(class, why));
            }
            // The sender writes the input revision the plan selects; this build
            // writes revision 1, the 2005 tables.
            let inputs = match joined.plan.of(bfe_sim::wire::revisions::INPUT) {
                bfe_sim::wire::revisions::Use::Revision(1) => crate::input_family::WireInputs::new(bfe_family::GameFamily::Swbf2),
                _ => return Err(super::match2005::Refusal::Malformed.text()),
            };
            // Every 2005 record is checked against the match's plan and the
            // classes' movement numbers before it is stored or acknowledged.
            self.receiver.network.borrow_mut().check_records(Box::new(bfe_sim::wire::revisions::Checks::new(
                joined.plan.clone(), self.replay.swbf2_classes.clone())));
            self.sender.set_inputs(inputs);
            self.receiver.swbf2_plan = Some(joined.plan.clone());
            if let Some(recording)=&mut self.receiver.recording { recording.records(joined.descriptor.records.text()); }
            join.joined = Some(joined);
            self.authenticated = true;
            for (text, bytes, now) in join.held.drain() { self.receiver.message(text, &bytes, now); }
        }
        Ok(false)
    }
    // Packet receipts use the endpoint monotonic clock, not display time.
    // Poll even when focus pauses generated input, so the lease stays alive.
    pub fn receive(&mut self, dt: f64) -> Result<(), String> {
        if self.sat_out { return Ok(()); }
        self.dt = dt.clamp(0., 8. / 60.);
        // The signed answer is checked as soon as the handshake has it, before
        // the next pump: what the match sends after it goes straight to the
        // receiver, however long the frame before it lasted (a first battle
        // frame of seconds on a slow machine let more than the hold's bound
        // arrive in one pump, which ended the join).
        if self.check_answer()? { return Ok(()); }
        let receiver = &mut *self.receiver;
        let mut overflow = false;
        let rejoining = self.rejoin.is_some();
        let receipt = match self.swbf2.as_mut().filter(|join| join.joined.is_none()) {
            // A 2005 join holds what arrives until the signed answer is checked
            // (`Swbf2Join::arrived`: dropped while a rejoin is pending).
            Some(join) => self.endpoint.pump(&mut |lane, text, bytes, now| {
                if !join.arrived(rejoining, text, lane, bytes, now) { overflow = true; }
            }),
            None => self.endpoint.pump(&mut |lane, text, bytes, now| {
                if text || lane == Lane::State {
                    receiver.message(text, bytes, now);
                }
            }),
        }
        .map_err(|e| self.endpoint.failure(e));
        if overflow { return Err("the server sent a Battlefront II match's messages before its signed answer".into()); }
        if self.check_answer()? { return Ok(()); }
        // The handshake starts only once the battle has loaded. A server that changed battle
        // in the meantime refuses the old battle's content: follow it instead of failing.
        // A 2005 match that ended while joining is refused as changed; both
        // look for the server's current battle the same way.
        let refused = refused_for_another_battle(&self.endpoint);
        if refused && !self.receiver.welcomed && self.rejoin.is_none() {
            if let Err(error) = &receipt {
                // The refusal speaks of different game data; that is only so if /info still names
                // the battle this client loaded (below), so it is not logged here.
                eprintln!("online join: refused for its battle; checking whether the server changed battle");
                let probe = super::rotation::Probe::changed(self.target.clone(), self.query.clone());
                self.rejoin = Some((probe, self.endpoint.now(), error.clone()));
            }
        }
        if let Some((probe, since, error)) = &self.rejoin {
            // Another version on the server is final, whatever the refusal said.
            if let Some(text) = probe.mismatch() { return Err(text); }
            match probe.answer() {
                Some(true) => {
                    eprintln!("online join: the server changed battle while this one loaded; joining the new one");
                    self.rotation_ready = true;
                }
                Some(false) => return Err(error.clone()),
                None => return probe.gave_up(self.endpoint.now() - since, error).map_or(Ok(()), Err),
            }
        }

        if self.rotation_ready { return Ok(()); }
        if let Some(text) = &self.rotation_mismatch { return Err(text.clone()); }
        // After a battle the old connection may close: the next battle is awaited instead. Not
        // for ever: when it has not answered a minute after it was due, the server is gone.
        if let Some(next) = &self.receiver.next_match {
            if next_battle_overdue(self.endpoint.now(), next.ready_at) {
                return Err("battle connection timed out: the server did not start the next battle".into());
            }
        }
        if self.receiver.next_match.is_none() { receipt?; }
        let receiver = &mut *self.receiver;
        if !self.authenticated && self.endpoint.ready() {
            info::authenticated(&self.endpoint.server_hello)?;
            self.authenticated = true;
        }
        let admitted = admitted(self.authenticated, receiver);
        if join_timed_out(&mut self.connecting_at, self.endpoint.now(), admitted) {
            return Err(self.endpoint.waiting_reason().unwrap_or_else(|| "battle connection timed out waiting for admission".into()));
        }
        if let Some(error) = receiver.error() {
            return Err(error);
        }
        // A server closes the old transport while loading its next world.
        // Preserve the end table and wait for the readiness probe in that gap.
        if receiver.next_match.is_some() {
            // Answer it as long as it is there: the results can outlast the server's patience
            // with a silent player.
            while let Some(bytes) = receiver.pong() {
                if !self.endpoint.send(Lane::Events, true, bytes).unwrap_or(false) { break; }
                receiver.pong_sent();
            }
            return Ok(());
        }
        while let Some(bytes) = receiver.pong() {
            if !self.endpoint.send(Lane::Events, true, bytes).map_err(|e| self.endpoint.failure(e))? {
                break;
            }
            receiver.pong_sent();
        }
        self.replay.apply_flight_welcome(receiver)?;
        // NetworkSession calls start after welcome; authentication alone does
        // not subscribe a client to the server's snapshot publication owner.
        if self.watch_expected && receiver.welcomed && !receiver.spectator {
            return Err("This server did not grant the requested spectator slot.".into());
        }
        if receiver.registry && receiver.welcomed {
            if let Some(record) = &mut receiver.recording {
                if let Err(error) = record.begin(receiver.show_names) {
                    eprintln!("Replay recording unavailable: {error}");
                    receiver.recording = None;
                }
            }
        }
        if receiver.welcomed && !self.started {
            self.started = self
                .endpoint
                .send(Lane::Events, true, br#"{"type":"call","id":1,"method":"start","args":{}}"#)
                .map_err(|e| e.to_string())?;
        }
        if let Some(record)=&mut receiver.recording {
            if let Err(error)=record.events(&receiver.publications){eprintln!("Replay recording stopped: {error}");receiver.recording=None;}
        }
        self.sender.feedback(receiver);
        receiver.clock.advance(self.dt).map_err(str::to_string)?;
        Ok(())
    }
    // Reliable chat is echoed only by the authority, as NetworkSession.chat.
    pub fn chat(&mut self, text: &str, team: bool) -> Result<(), String> {
        let bytes = super::chat::encode(text, team);
        if self
            .endpoint
            .send(Lane::Events, true, &bytes)
            .map_err(|e| e.to_string())?
        {
            Ok(())
        } else {
            Err("Chat could not be sent: server is not connected".into())
        }
    }
    /// Declines the hero offer currently open to this player on a 2005 server
    /// that negotiated `HERO_DECLINE`, so the authority passes the offer on to
    /// the next eligible teammate on the next tick.
    pub fn decline_hero_offer(&mut self) -> Result<bool, String> {
        use bfe_sim::wire::revisions::{record_message, Use, HERO_DECLINE};
        let negotiated = self
            .receiver
            .swbf2_plan
            .as_ref()
            .is_some_and(|plan| plan.of(HERO_DECLINE) == Use::Revision(1));
        if !negotiated {
            return Ok(false);
        }
        let message = record_message(HERO_DECLINE, 1, serde_json::json!({})).to_string();
        self.endpoint
            .send(Lane::Events, true, message.as_bytes())
            .map_err(|e| e.to_string())
    }
    /// Whether the server takes this player's answer to a hero offer as the
    /// game does (`HERO_ACCEPT`): their soldier leaves without a death.
    pub fn accepts_hero_offers(&self) -> bool {
        use bfe_sim::wire::revisions::{Use, HERO_ACCEPT};
        self.receiver.swbf2_plan.as_ref().is_some_and(|plan| plan.of(HERO_ACCEPT) == Use::Revision(1))
    }
    /// Whether the server changes this player's unit at a command post (`POST_CHANGE`).
    pub fn changes_unit_at_posts(&self) -> bool {
        use bfe_sim::wire::revisions::{Use, POST_CHANGE};
        self.receiver.swbf2_plan.as_ref().is_some_and(|plan| plan.of(POST_CHANGE) == Use::Revision(1))
    }
    /// Asks to change unit to `class` at the command post the player stands in; their soldier
    /// leaves when the server allows it, and their spawn request then takes its place.
    pub fn change_unit_at_post(&mut self, class: &str) -> Result<bool, String> {
        use bfe_sim::wire::revisions::{record_message, POST_CHANGE};
        if !self.changes_unit_at_posts() {
            return Ok(false);
        }
        let message = record_message(POST_CHANGE, 1, serde_json::json!({ "class": class })).to_string();
        self.endpoint
            .send(Lane::Events, true, message.as_bytes())
            .map_err(|e| e.to_string())
    }
    /// Takes the hero offer currently open to this player on a 2005 server
    /// that negotiated `HERO_ACCEPT`. False when it did not.
    pub fn accept_hero_offer(&mut self) -> Result<bool, String> {
        use bfe_sim::wire::revisions::{record_message, HERO_ACCEPT};
        if !self.accepts_hero_offers() {
            return Ok(false);
        }
        let message = record_message(HERO_ACCEPT, 1, serde_json::json!({})).to_string();
        self.endpoint
            .send(Lane::Events, true, message.as_bytes())
            .map_err(|e| e.to_string())
    }
    // A queued input and its durable edges share one transport flush.
    // The sender advances delivery accounting only after queue admission.
    pub fn send(&mut self) -> Result<(), String> {
        if self.receiver.next_match.is_some() {
            // The old connection may be closed already; the next battle is what matters now.
            let _ = self.endpoint.flush();
            return Ok(());
        }
        self.sender.spawn(&self.receiver);
        self.sender.send(&mut self.endpoint, &mut self.receiver)?;
        self.endpoint.flush().map_err(|e| e.to_string())
    }
    /// Tells the server this player is ready for the announced battle (NEXT on the results).
    pub fn ready_for_next(&mut self) {
        let Some(next) = self.receiver.next_match.as_mut().filter(|next| next.tally.counted && !next.tally.pressed) else { return };
        let message = serde_json::json!({"type": "next-battle", "match": next.token()}).to_string();
        if self.endpoint.send(Lane::Events, true, message.as_bytes()).unwrap_or(false) {
            // The server's next tally says the same.
            next.tally.pressed = true;
            next.tally.ready = next.tally.ready.saturating_add(1).min(next.tally.players);
        }
    }
    // NetworkSession.scheduleRotation waits out the advertised delay before
    // probing. Starting one worker is a cold match-boundary operation.
    pub fn poll_rotation(&mut self) {
        if self.rotation_ready { return; }
        if let Some(next) = &mut self.receiver.next_match {
            // Asked anew when the server announces another battle in this one's place.
            if next.ask(self.endpoint.now()) {
                self.rotation_probe = Some(super::rotation::Probe::start(self.target.clone(), next.query.clone()));
            }
        }
        if self.rotation_probe.as_ref().is_some_and(|p| p.ready()) { self.rotation_ready = true; }
        if let Some(text) = self.rotation_probe.as_ref().and_then(|p| p.mismatch()) { self.rotation_mismatch = Some(text); }
    }
    // Timed diagnostic output is cold: formatting never enters a frame.
    pub fn summary(&self) -> serde_json::Value {
        let own = self.receiver.own;
        serde_json::json!({"frames":self.frames,"identity":self.endpoint.identity.iter().map(|b|format!("{b:02x}")).collect::<String>(),"welcomed":self.receiver.welcomed,"playerId":own.id,"generation":own.generation,"alive":own.alive,"position":own.position,"team":own.team,"yaw":own.yaw,"predictedYaw":self.sender.yaw,"packets":self.receiver.packets,"corrections":self.receiver.corrections,"sent":self.sender.sent,"fireEdges":self.sender.fire_edges,"refused":self.receiver.refused.saturating_add(self.sender.refused)})
    }
}
impl World for Client {
    type Frame = View;
    fn generation(&self) -> u32 {
        self.receiver.own.generation as u32
    }
    fn step(&mut self, c: &ClientCommand, look: &ClientLook, flight: &ClientFlightCommand, actions: &ViewActions, _: f64) -> Result<(), String> {
        self.camera.set_flight_mode(self.receiver.uses_flight_controls());
        if actions.perspective { self.camera.toggle_perspective(); }
        let mut command = c.clone();
        command.first_person = Some(self.camera.effective_first_person());
        let c = &command;
        if !self.receiver.own.alive && c.actions & 1 != 0 {
            self.sender.spawned = false;
        }
        let rtt = self.endpoint.connection.as_ref().map_or(100., |c| c.input_rtt);
        self.sender.tick(c, look, flight, &self.receiver, rtt, self.endpoint.now());
        Ok(())
    }
    fn present(&mut self, alpha: f64) -> &View {
        self.frames = self.frames.saturating_add(1);
        self.sender.preview(&self.receiver);
        self.sender.ease_walker_turn(&self.receiver, self.dt);
        self.replay.frame(&self.receiver, &self.sender);
        self.sender.note_replayed_state(self.replay.body.as_ref().and_then(|_| self.replay.swbf2_state()));
        self.sender.note_replayed_melee(self.replay.body.as_ref().and_then(|_| self.replay.swbf2_melee()).map(|m| m.turn_factor));
        self.sender.note_replayed_zoom(self.replay.predicted_zoom());
        self.replay.present(alpha, self.dt, &self.sender.history.loose, &self.receiver.own);
        trace_own_aim(&self.receiver, &self.sender, &self.replay);
        let mut own = self.receiver.own;
        own.zoom = self.replay.display_zoom(&self.receiver.own);
        if let Some(position) = self.replay.fleet.shown_position() {
            own.position = position;
        }
        if self.replay.fleet.identity.is_some() {
            self.sender.yaw = self.replay.fleet.aim[0];
            self.sender.pitch = self.replay.fleet.aim[1];
        }
        self.replay.follow(&self.receiver, &mut self.sender, &mut own, self.dt);
        // AimView supplies the canonical first-person eye for posture/air.
        // Preview replays only uncorrected pointer deltas on the checkpoint.
        if self.receiver.corrections != 0 {
            let position = three::Vector3::new(own.position[0], own.position[1], own.position[2]);
            let aim = AimView {
                position,
                feet: position,
                yaw: self.sender.yaw,
                pitch: self.sender.pitch,
                posture: own.posture,
                air: own.air != 0,
                zoom: own.zoom,
                ..Default::default()
            }
            .sample::<V8>();
            self.camera.follow([aim.eye.x, aim.eye.y, aim.eye.z], self.sender.yaw, self.sender.pitch, self.dt);
        }
        self.camera.present(alpha)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.endpoint.close(0, b"left battle");
        let _ = self.endpoint.flush();
    }
}

/// BFE_HUD_TRACE: the server's last corrected aim (and its tick) beside the
/// aim this client predicts and sends, each drawn frame.
pub(crate) fn trace_own_aim(receiver: &crate::online::receiver::Receiver, sender: &crate::online::input::Sender, replay: &crate::online::replay::Replay) {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*TRACE.get_or_init(|| std::env::var_os("BFE_HUD_TRACE").is_some()) || !receiver.own.alive {
        return;
    }
    eprintln!(
        "[aim-own] latest={} corrected={} ack={} seq={} server=({:.6},{:.6}) sender=({:.6},{:.6}) loose=({:.3},{:.3}) speed_xz={:.2} air={} posture={} tumble={} lock={:.3} displayed={:?} server_locks={:?} predicted_locks={:?}",
        receiver.latest, receiver.own.tick, receiver.corrected_sequence, sender.command_sequence(),
        receiver.own.yaw, receiver.own.pitch, sender.yaw, sender.pitch,
        sender.history.loose.x, sender.history.loose.y,
        receiver.own.velocity[0].hypot(receiver.own.velocity[2]),
        receiver.own.air, receiver.own.posture, u8::from(replay.swbf2_state().is_some_and(|s| s.is_tumble_look())), receiver.own.lock,
        replay.displayed.as_ref().map(|b| ((b.aim_yaw * 1e4).round() / 1e4, (b.aim_pitch * 1e4).round() / 1e4)),
        replay.restored_locks(),
        replay.weapons().map(|w| (w.lock_target_id, w.lock_generation, (w.lock_elapsed * 100.).round() / 100.)).collect::<Vec<_>>(),
    );
}
