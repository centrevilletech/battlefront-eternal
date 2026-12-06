//! Headless measurement probe (an ignored test): a player takes the Jedi hero through the hero award on a
//! normal battle and fights the bots on a real server world in this process, over a shaped link, as the
//! client runs. Counted per second of fight (the hero alive, an enemy within 25 m): what the server holds
//! of his guard each tick, and what his own client draws of him each frame.
//!
//! BFE_SWBF2_PREPARED=<root>/swbf2/.content JEDI='entry=swbf2/uta1:cw:con&secs=60&a=clean&block=0'
//!   cargo test --release -p bfe-client --lib characters::heronet::jedi -- --ignored --nocapture
//!
//! `block`: `0` never uses the block control, `tap` presses it in and presses it out again, `hold` holds it
//! with the hold-to-block setting, `spam` presses it every 6 ticks for a second, `holdspam` does so with the
//! hold-to-block setting, `rehold` (hold-to-block) taps it, presses it again inside the guard's minimum and holds
//! it. `a`: the link as in HERONET.
use super::*;
use bfe_sim::wire::revisions::HERO_ACCEPT;

#[derive(Clone, Copy, Debug, PartialEq)]
enum JAct { Approach, Stand, Attack, Strafe(f64), Jump, Power, Back, Guard }

/// The player at the keys: goes to the nearest enemy, stands under fire, swings, strafes, jumps with a swing,
/// uses a power, backs off, and (with `block`) blocks.
struct JediPilot {
    rng: Rng,
    act: JAct,
    until: u32,
    presses: VecDeque<(u32, u8)>,
    primary_until: u32,
    secondary_until: u32,
    block_until: u32,
    /// `rehold`: how long the block button stays down once pressed again.
    rehold: u32,
    k: f64,
    block: String,
    block_was: bool,
}

impl JediPilot {
    fn new(seed: u32, k: f64, block: &str) -> Self {
        Self { rng: Rng(seed | 1), act: JAct::Approach, until: 0, presses: VecDeque::new(), primary_until: 0, secondary_until: 0, block_until: 0, rehold: 0, k, block: block.to_string(), block_was: false }
    }

    /// The command for step `s`, and whether it pressed block.
    fn step(&mut self, s: u32, own: Option<([f64; 3], f64)>, target: Option<[f64; 3]>) -> (ClientCommand, ClientLook, SoldierInput, bool) {
        let bit = |h: ClientHeld| 1u32 << h as u8;
        let mut held = 0u32;
        let mut actions = 0u32;
        let mut look = 0.;
        if let (Some((p, yaw)), Some(o)) = (own, target) {
            let (dx, dz) = (o[0] - p[0], o[2] - p[2]);
            let d = dx.hypot(dz);
            look = (-wrap(dx.atan2(dz) - yaw) / self.k.max(1e-6) * 0.3).clamp(-600., 600.);
            if s >= self.until {
                let side = if self.rng.unit() < 0.5 { 1. } else { -1. };
                let guard = if self.block == "0" { 0. } else { 0.25 };
                let table = [(0.22, JAct::Stand), (0.28, JAct::Attack), (0.12, JAct::Strafe(side)), (0.1, JAct::Jump), (0.08, JAct::Power), (0.08, JAct::Back), (guard, JAct::Guard)];
                let mut at = self.rng.unit() * table.iter().map(|t| t.0).sum::<f64>();
                self.act = if d > 7. { JAct::Approach } else { table.iter().find(|t| { at -= t.0; at < 0. }).map_or(JAct::Stand, |t| t.1) };
                let n = |r: &mut Rng, a: f64, b: f64| (a + (b - a) * r.unit()) as u32;
                self.until = s + match self.act {
                    JAct::Approach => 20,
                    JAct::Stand => n(&mut self.rng, 40., 120.),
                    JAct::Attack => { for at in [0, 17, 34] { self.presses.push_back((s + at, 0)); } 62 }
                    JAct::Strafe(_) => n(&mut self.rng, 30., 60.),
                    JAct::Jump => { self.presses.push_back((s, 2)); self.presses.push_back((s + 18, 0)); 60 }
                    JAct::Power => { self.presses.push_back((s, 1)); 45 }
                    JAct::Back => 45,
                    JAct::Guard => {
                        let hold = n(&mut self.rng, 40., 120.);
                        match self.block.as_str() {
                            "hold" => { self.block_until = s + hold; hold }
                            "spam" | "holdspam" => { for at in (0..60).step_by(6) { self.presses.push_back((s + at, 3)); } 70 }
                            "rehold" => {
                                // A tap, then the button pressed again inside the guard's minimum and held.
                                let again = n(&mut self.rng, 6., 38.);
                                self.rehold = hold;
                                self.presses.push_back((s, 3));
                                self.presses.push_back((s + again, 4));
                                again + hold + 10
                            }
                            _ => { self.presses.push_back((s, 3)); self.presses.push_back((s + hold, 3)); hold + 10 }
                        }
                    }
                };
            }
            let fwd = bit(ClientHeld::Forward);
            match self.act {
                JAct::Approach => { held |= fwd; if d > 12. { held |= bit(ClientHeld::Sprint); } }
                JAct::Attack => if d > 2.2 { held |= fwd; },
                JAct::Strafe(side) => held |= bit(if side > 0. { ClientHeld::Right } else { ClientHeld::Left }),
                JAct::Back => held |= bit(ClientHeld::Backward),
                JAct::Jump => held |= fwd,
                JAct::Stand | JAct::Power | JAct::Guard => {}
            }
        } else {
            self.presses.clear();
            self.act = JAct::Approach;
            self.block_until = 0;
        }
        while self.presses.front().is_some_and(|(at, _)| *at <= s) {
            match self.presses.pop_front().unwrap().1 {
                0 => self.primary_until = s + 2,
                1 => self.secondary_until = s + 2,
                2 => actions |= 1 << ClientAction::Jump as u8,
                4 => self.block_until = self.block_until.max(s + self.rehold),
                _ => self.block_until = self.block_until.max(s + 2),
            }
        }
        if s < self.primary_until { held |= bit(ClientHeld::Primary); }
        if s < self.secondary_until { held |= bit(ClientHeld::Secondary); }
        if s < self.block_until { held |= bit(ClientHeld::Block); }
        let block = held & bit(ClientHeld::Block) != 0;
        let hold_to_block = self.block.starts_with("hold") || self.block == "rehold";
        let soldier = SoldierInput { block_pressed: block && !self.block_was, hold_to_block, ..SoldierInput::default() };
        self.block_was = block;
        let cmd = ClientCommand { held, actions, has_mouse_scale: true, mouse_scale: 1., has_aspect: true, aspect: 16. / 9., look_count: u32::from(look != 0.), first_person: Some(false), ..Default::default() };
        (cmd, ClientLook { x: look, y: 0. }, soldier, soldier.block_pressed)
    }
}

/// One client frame: what came in, the hero asked for, the pilot's steps, the prediction and the drawn poses, and
/// what goes out.
/// The block button as the pilot worked it: his presses, and whether it was down by the tick of each command.
#[derive(Default)]
struct Keys {
    presses: u32,
    held: HashMap<u32, bool>,
}

fn jedi_frame(c: &mut Client, pilot: &mut JediPilot, now: f64, target: Option<[f64; 3]>, team: u8, out: &mut Vec<(f64, String, bool, Vec<u8>)>, keys: &mut Keys) {
    c.inbox.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n = c.inbox.partition_point(|x| x.0 <= now);
    for (at, text, bytes) in c.inbox.drain(..n).collect::<Vec<_>>() {
        c.receiver.message(text, &bytes, at);
    }
    assert_eq!(c.receiver.error(), None);
    let stall = c.stall.at(now);
    while let Some(bytes) = c.receiver.pong() {
        let bytes = bytes.to_vec();
        if let Some(at) = c.up.arrival(now, true, stall) { out.push((at, c.id.clone(), true, bytes)); }
        c.receiver.pong_sent();
    }
    let hero = c.wants.contains(&c.receiver.own.class);
    let ready = c.receiver.complete && c.receiver.corrections != 0;
    if ready && c.receiver.own.team != team && now - c.asked > 1500. {
        // He plays on `team` (on Utapau the attacker, team 1, is the CIS: the Republic and Obi-Wan are team 2).
        c.sender.request_team(&c.receiver, team);
        c.asked = now;
    } else if c.receiver.own.alive && !hero && now - c.asked > 1500. {
        // A player the server deployed as another class leaves that life to take the hero.
        c.sender.request_suicide(&c.receiver);
        c.asked = now;
    } else if ready && !c.receiver.own.alive && now - c.asked > 1500. {
        if c.asked > 0. && !hero { c.want = (c.want + 1) % c.wants.len(); }
        c.sender.request_spawn(&c.receiver, team, c.wants[c.want], 0);
        c.asked = now;
    }
    c.sender.feedback(&mut c.receiver);
    let dt = ((now - c.last) / 1000.).clamp(0., 8. / 60.);
    c.last = now;
    c.receiver.clock.advance(dt).unwrap();
    let own_pos = c.replay.displayed.as_ref().map(|b| (b.position, b.aim_yaw))
        .or_else(|| c.receiver.own.alive.then_some((c.receiver.own.position, c.sender.yaw)));
    let steps = ((now - c.t0) * 0.06).floor() as u32;
    while c.steps < steps {
        c.steps += 1;
        let (cmd, look, soldier, pressed) = pilot.step(c.steps, own_pos.filter(|_| c.receiver.own.alive && hero), target);
        keys.presses += u32::from(pressed);
        c.sender.soldier = soldier;
        c.sender.tick(&cmd, &look, &ClientFlightCommand::default(), &c.receiver, c.rtt, now);
        keys.held.insert(c.sender.command_tick() as u32, cmd.held & (1 << ClientHeld::Block as u8) != 0);
    }
    let alpha = ((now - c.t0) * 0.06).fract();
    c.sender.set_loose(&ClientLook::default(), 1., false, alpha);
    c.sender.preview(&c.receiver);
    c.replay.frame(&c.receiver, &c.sender);
    c.sender.note_replayed_state(c.replay.body.as_ref().and_then(|_| c.replay.swbf2_state()));
    c.sender.note_replayed_melee(c.replay.body.as_ref().and_then(|_| c.replay.swbf2_melee()).map(|m| m.turn_factor));
    c.replay.present(alpha, dt, &c.sender.history.loose, &c.receiver.own);
    if let Some(body) = &c.replay.displayed { c.sender.yaw = body.aim_yaw; c.sender.pitch = body.aim_pitch; }
    c.chars.present_records(&c.receiver, Some(&c.replay), None, false);
    c.receiver.publications.clear();
    c.sender.spawn(&c.receiver);
    let (up, id) = (&mut c.up, c.id.clone());
    c.sender.swbf2_send_with(now, &mut c.receiver, |_lane, text, bytes| {
        if let Some(at) = up.arrival(now, text, stall) { out.push((at, id.clone(), text, bytes.to_vec())); }
        Ok(true)
    }).unwrap();
}

/// The own hero as his client draws him now: the clip the whole body plays, his combo state and the clock.
fn own_drawn(c: &Client, id: (u32, u32)) -> Option<(String, Option<usize>, f64)> {
    let chars = &c.chars;
    let &i = chars.leases.get(&id)?;
    if chars.slots[i].id != Some(id) { return None; }
    let clock = clock_of(chars.ahead, chars.shown, chars.slots[i].id);
    let m = &chars.models[chars.slots[i].model];
    let st = chars.slots[i].actor.state_at(clock);
    let clip = chars.slots[i].actor.clip_at(&m.class, clock).map_or_else(String::new, |f| f.name.to_string());
    Some((clip, st.combo, clock))
}

#[derive(Default)]
struct Tally {
    fight_ticks: u32,
    // The server, each tick of fight.
    // Each guard's ticks and the state it left to.
    guard_changes: u32, guard_ticks: u32, deflect_entries: u32, holds: Vec<(u32, String)>, reaction_starts: u32,
    hits: u32, saber_hits: u32, deflects: u32, empty_ticks: u32, server_dropped_held: u32,
    // His own client, each frame of fight.
    frames: u32, flinch_starts: u32, flinch_frames: u32, block_clip_starts: u32, block_clip_frames: u32,
    drawn_guard_changes: u32, corrections: u32, snaps: u32,
    flinch_clips: HashMap<String, u32>,
}

#[test]
#[ignore = "measurement probe: requires BFE_SWBF2_PREPARED and JEDI"]
fn jedi() {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let spec = std::env::var("JEDI").unwrap_or_default();
    let p = |k: &str, d: &str| param(&spec, k).unwrap_or_else(|| d.to_string());
    let entry = p("entry", "swbf2/uta1:cw:con");
    let ai = p("ai", "classic");
    let fight_ticks: u32 = (p("secs", "60").parse::<f64>().unwrap() * 60.) as u32;
    let limit: f64 = p("limit", "600").parse().unwrap();
    let seed: u32 = p("seed", "7").parse().unwrap();
    let shape = Shape::parse(&p("a", "clean"));
    let fps: f64 = p("fps", "60").parse().unwrap();
    let block = p("block", "0");
    let team: u8 = p("team", "2").parse().unwrap();
    let immortal = p("immortal", "1") == "1";
    let debug = param(&spec, "debug").is_some();
    // His state the tick before (for the debug lines).
    let mut last_state = String::new();
    let mut trace = param(&spec, "trace").map(|path| std::io::BufWriter::new(std::fs::File::create(path).unwrap()));
    let query = bfe_server::config::query_for_rotation(&entry, &ai).unwrap().replace("seed=1", &format!("seed={seed}"))
        + "&heroes=1&heroUnlock=1&heroSeconds=1&heroReturn=0";
    let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    let mut now = 1000.;
    let mut c = join(&mut host, JoinSpec { root: &root, entry: &entry, ai: &ai, id: "one", shape, fps, seed, hero: true, now, trace: None, team_select: true });
    let mut pilot = JediPilot::new(seed, c.pilot.k, &block);
    let mut to_server: Vec<(f64, String, bool, Vec<u8>)> = Vec::new();
    let mut t = Tally::default();
    let mut keys = Keys::default();
    let mut host_tick = 0u32;
    let mut cursor = 0u32;
    let mut names: HashMap<u16, String> = HashMap::new();
    let mut truth_guard: HashMap<u32, bool> = HashMap::new();
    let mut drawn_log: Vec<(f64, bool)> = Vec::new();
    // The hero's life, his guard, since when, his reaction, and the tick he last had an enemy near.
    let mut life: Option<(u32, f64)> = None;
    let mut guard_was: Option<(bool, u32)> = None;
    let mut reaction_was: Option<u32> = None;
    let mut near_at = 0u32;
    let mut placed_at = 0u32;
    let mut fight = false;
    let mut target: Option<[f64; 3]> = None;
    let mut accepted = 0u32;
    let mut class_seen = String::new();
    // His own client's last frame: a flinch drawn, a block clip drawn, the drawn guard, the correction metres.
    let (mut flinch_was, mut block_clip_was, mut drawn_guard_was, mut metres_was) = (false, false, None::<bool>, 0.);
    let mut snaps_was = c.replay.snaps;
    let mut next_tick = now + 1000. / 60.;
    let started = std::time::Instant::now();
    while t.fight_ticks < fight_ticks && now < 1000. + limit * 1000. {
        if next_tick <= c.next {
            now = next_tick;
            next_tick += 1000. / 60.;
            to_server.sort_by(|a, b| a.0.total_cmp(&b.0));
            let n = to_server.partition_point(|x| x.0 <= now);
            for (_, id, text, bytes) in to_server.drain(..n) {
                if !text { host.handle_input(&id, &bytes, now); }
                else if let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if msg.get("type").and_then(serde_json::Value::as_str) == Some("entity-edge-ack") { host.handle_edge_ack(&id, &msg, now); }
                }
            }
            host.links.clear();
            if let Some(&native) = host.native_by_client.get(&c.id) {
                host.links.push(bfe_sim::gen::WirePublicationLink { id: native, discarded_actions: 0., rtt: c.rtt, has_kind: true, relay: false, has_family: true, family_six: false });
            }
            let publication = host.step(now, (1_700_000_000_000. + now) as _).unwrap();
            host_tick = publication.as_ref().map_or(host_tick + 1, |p| p.tick);
            if let Some(out) = publication {
                let stall = c.stall.at(now);
                for ev in out.events.into_iter().filter(|ev| ev.peer_id == c.id) {
                    if let Some(at) = c.down.arrival(now, true, stall) { c.inbox.push((at, true, serde_json::to_vec(&ev.message).unwrap())); }
                }
                for group in out.shared.into_iter().filter(|g| g.clients.contains(&c.id)) {
                    for part in &group.parts { if let Some(at) = c.down.arrival(now, false, stall) { c.inbox.push((at, false, part.to_vec())); } }
                }
                for own in out.own_packets.into_iter().filter(|o| o.peer_id == c.id) {
                    if let Some(at) = c.down.arrival(now, false, stall) { c.inbox.push((at, false, own.bytes.clone())); }
                }
            }
            host.send_notices(|peer, bytes| {
                if peer == c.id {
                    let stall = c.stall.at(now);
                    if let Some(at) = c.down.arrival(now, true, stall) { c.inbox.push((at, true, bytes.to_vec())); }
                }
                true
            });
            // The server's own state at this tick.
            let mut soldiers: Vec<(u32, f64, [f64; 3])> = Vec::new();
            let mut heroes: Vec<(u32, f64, String, bool, f64, Option<u32>)> = Vec::new();
            let mut poses: Vec<(u32, u16)> = Vec::new();
            let mut me: Option<(u32, f64, f64)> = None;
            let mut fresh = Vec::new();
            host.context.owned(|w| {
                w.probe_soldier_teams(|slot, team, pos| soldiers.push((slot, team, pos)));
                w.probe_guard(|slot, generation, name, guard, energy, reaction| heroes.push((slot, generation, name.to_string(), guard, energy, reaction)));
                w.probe_melee(f64::from(host_tick), |slot, _, pose| poses.push((slot, pose.state)));
                w.visit_infantry(|id, human, health, _, _| if human && health > 0. { me = Some((id.slot, f64::from(id.generation), health)); });
                if let Some(contacts) = w.infantry_contacts() {
                    for e in contacts.since(cursor) {
                        cursor = cursor.max(e.sequence);
                        fresh.push(e);
                    }
                }
            }).unwrap();
            let place = host.context.owned(|w| w.probe_place_named("one")).unwrap();
            // The hero offered to him is taken.
            if let Some(place) = place {
                let offered = host.context.owned(|w| w.probe_hero_teams()).unwrap().iter().any(|(offer, _, _)| *offer == Some(place));
                if offered && host.handle_record("one", HERO_ACCEPT, 1, &serde_json::json!({}), now) { accepted += 1; }
            }
            let hero = me.and_then(|(slot, generation, _)| heroes.iter().find(|h| h.0 == slot && h.1 == generation).cloned());
            // His own combo's state names (each hero's combo numbers its states its own way).
            for &(slot, state) in poses.iter().filter(|p| me.is_some_and(|m| m.0 == p.0)) {
                if let Some(h) = heroes.iter().find(|h| h.0 == slot) { names.insert(state, h.2.clone()); }
            }
            let mine = me.and_then(|(slot, _, _)| soldiers.iter().find(|s| s.0 == slot).copied());
            let enemy = mine.and_then(|(_, team, at)| soldiers.iter().filter(|s| s.1 != team && (s.1 == 1. || s.1 == 2.))
                .map(|s| (flat(s.2, at), s.2)).min_by(|a, b| a.0.total_cmp(&b.0)));
            target = enemy.map(|e| e.1);
            if let (Some((slot, generation, health)), Some(h)) = (me, hero.as_ref()) {
                if class_seen.is_empty() {
                    class_seen = host.context.owned(|w| place.and_then(|p| w.probe_soldier(p)).map(|s| s.class)).unwrap().unwrap_or_default();
                }
                if life != Some((slot, generation)) {
                    life = Some((slot, generation));
                    guard_was = None;
                    reaction_was = h.5;
                    near_at = 0;
                }
                // Stand him in the fight when he is out of it for 3 s: beside the team mate nearest an enemy (ground a
                // soldier stands on) when that one is 3 to 20 m from it, else 7 m from the enemy.
                if enemy.is_some_and(|e| e.0 <= 25.) { near_at = host_tick; }
                if host_tick > near_at + 180 || near_at == 0 {
                    if let (Some((_, e)), Some((_, team, _))) = (enemy, mine) {
                        let beside = soldiers.iter().filter(|s| s.1 == team && s.0 != slot).map(|s| (flat(s.2, e), s.2))
                            .filter(|s| (3. ..=20.).contains(&s.0)).min_by(|a, b| a.0.total_cmp(&b.0));
                        let at = beside.map_or([e[0] + 4.5, e[1] + 0.2, e[2] + 5.], |(_, f)| [f[0] + 0.8, f[1], f[2]]);
                        let yaw = (e[0] - at[0]).atan2(e[2] - at[2]);
                        host.context.owned(|w| w.probe_place(slot, at, yaw)).unwrap();
                        near_at = host_tick;
                        placed_at = host_tick;
                    }
                }
                if immortal {
                    if let Some(p) = place {
                        let max = host.context.owned(|w| w.probe_soldier(p).map(|s| s.max_health)).unwrap().unwrap_or(health);
                        if health < 0.5 * max { host.context.owned(|w| w.probe_load(p, Some(max), |_, reserve, clip, _| (reserve, clip))).unwrap(); }
                    }
                }
                fight = enemy.is_some_and(|e| e.0 <= 25.);
                let (_, _, name, guard, energy, reaction) = h.clone();
                truth_guard.insert(host_tick, guard);
                if fight {
                    t.fight_ticks += 1;
                    if guard { t.guard_ticks += 1; }
                    if energy <= 0. { t.empty_ticks += 1; }
                    match guard_was {
                        Some((was, since)) if was != guard => {
                            t.guard_changes += 1;
                            if was { t.holds.push((host_tick - since, name.clone())); }
                            // Back in the stance with energy left on a tick his block button was held.
                            if was && name == "IDLE" && energy > 1. && keys.held.get(&host_tick) == Some(&true) { t.server_dropped_held += 1; }
                            if debug { println!("JEDIGUARD tick {host_tick} guard {was} -> {guard} after {} ticks, now {name}, energy {energy:.1}, last state {last_state}", host_tick - since); }
                            if guard && name.starts_with("DEFLECT") { t.deflect_entries += 1; }
                        }
                        _ => {}
                    }
                    if reaction.is_some() && reaction != reaction_was { t.reaction_starts += 1; }
                    for e in fresh.iter().filter(|e| e.target.slot == slot && f64::from(e.target.generation) == generation) {
                        match e.outcome {
                            Outcome::Hit => {
                                t.hits += 1;
                                if matches!(e.cause, Cause::Saber { .. }) { t.saber_hits += 1; }
                            }
                            Outcome::Deflected => t.deflects += 1,
                            _ => {}
                        }
                    }
                }
                if guard_was.is_none_or(|(was, _)| was != guard) { guard_was = Some((guard, host_tick)); }
                reaction_was = reaction;
                if name != last_state { last_state = name; }
            } else {
                fight = false;
            }
        } else {
            now = c.next;
            c.next = now + 1000. / c.fps;
            jedi_frame(&mut c, &mut pilot, now, target, team, &mut to_server, &mut keys);
            let own_id = (c.receiver.own.id as u32, c.receiver.own.generation as u32);
            let drawn = (c.receiver.own.alive && c.wants.contains(&c.receiver.own.class)).then(|| own_drawn(&c, own_id)).flatten();
            let metres = c.replay.correction_metres;
            let snaps = c.replay.snaps;
            if let (true, Some((clip, combo, clock))) = (fight, drawn) {
                t.frames += 1;
                let flinch = clip.contains("hit");
                let block_clip = clip.contains("block");
                let guard = combo.and_then(|s| names.get(&(s as u16))).is_some_and(|n| n.starts_with("DEFLECT"));
                if flinch { t.flinch_frames += 1; if !flinch_was { t.flinch_starts += 1; *t.flinch_clips.entry(clip.clone()).or_default() += 1; } }
                if block_clip { t.block_clip_frames += 1; if !block_clip_was { t.block_clip_starts += 1; } }
                if drawn_guard_was.is_some_and(|was| was != guard) { t.drawn_guard_changes += 1; }
                // A correction for the probe standing him somewhere is not counted.
                if host_tick > placed_at + 60 {
                    if metres - metres_was > 0.25 { t.corrections += 1; }
                    if snaps > snaps_was { t.snaps += (snaps - snaps_was) as u32; }
                }
                drawn_log.push((clock, guard));
                if let Some(w) = trace.as_mut() {
                    let _ = writeln!(w, "{}", serde_json::json!({ "t": now, "clock": clock, "clip": clip, "combo": combo, "state": combo.and_then(|s| names.get(&(s as u16))), "guard": guard }));
                }
                (flinch_was, block_clip_was, drawn_guard_was) = (flinch, block_clip, Some(guard));
            } else {
                (flinch_was, block_clip_was, drawn_guard_was) = (false, false, None);
            }
            (metres_was, snaps_was) = (metres, snaps);
        }
    }
    // The drawn guard against the server's at the drawn tick.
    // Guards drawn ending on a tick his block button was held (for the command of that tick).
    let drawn_dropped_held = drawn_log.windows(2)
        .filter(|w| w[0].1 && !w[1].1 && keys.held.get(&(w[1].0.round() as u32)) == Some(&true)).count();
    let judged: Vec<bool> = drawn_log.iter().filter_map(|(clock, guard)| truth_guard.get(&(clock.round() as u32)).map(|truth| truth != guard)).collect();
    let wrong = judged.iter().filter(|w| **w).count();
    let secs = f64::from(t.fight_ticks) / 60.;
    let per = |n: u32| f64::from(n) / secs.max(1e-9);
    let mut holds = t.holds.clone();
    holds.sort();
    // Guards that ended back in the stance (the block control or empty energy; an attack, a jump or a roll ends
    // one at once in the game too) before the 20 combo frames (40 ticks) the game's own exit waits for.
    let short_to_idle: Vec<_> = holds.iter().filter(|(ticks, to)| *ticks < 40 && to == "IDLE").map(|h| h.0).collect();
    let mut clips: Vec<_> = t.flinch_clips.iter().collect();
    clips.sort_by(|a, b| b.1.cmp(a.1));
    println!("JEDI spec={spec} class={class_seen} accepted={accepted} wall={:.0}s fight={secs:.1}s | server: guard changes {:.2}/s guard {:.0}% deflect entries {} holds {} (shortest {:?}, to IDLE under 40 ticks {:?}) reactions {:.2}/s hits {:.2}/s (by a saber {:.2}/s) deflects {:.2}/s empty {} ticks block presses {} dropped while held {} | drawn: dropped while held {} frames {} flinch starts {:.2}/s flinch {:.0}% of frames block-clip starts {:.2}/s block-clip {:.0}% guard changes {:.2}/s guard off the server's {}/{} frames corrections>0.25m {:.1}/min snaps {} | flinch clips {:?}",
        started.elapsed().as_secs_f64(), per(t.guard_changes), 100. * f64::from(t.guard_ticks) / f64::from(t.fight_ticks.max(1)), t.deflect_entries,
        holds.len(), holds.first(), short_to_idle, per(t.reaction_starts), per(t.hits), per(t.saber_hits), per(t.deflects), t.empty_ticks, keys.presses, t.server_dropped_held, drawn_dropped_held,
        t.frames, per(t.flinch_starts), 100. * f64::from(t.flinch_frames) / f64::from(t.frames.max(1)), per(t.block_clip_starts), 100. * f64::from(t.block_clip_frames) / f64::from(t.frames.max(1)),
        per(t.drawn_guard_changes), wrong, judged.len(), per(t.corrections) * 60., t.snaps, clips);
    if let Some(w) = trace.as_mut() { w.flush().unwrap(); }
}
