//! Join the fixed-tick mission publication, replicated character table and admission metadata.
use crate::{
    local::mission_view::{self as mission, Observation},
    online::{
        hud::{Holder, Hud, ReconHud, SeatWeapon, MAX_SEATS},
        mission::Loadout,
        receiver::Receiver,
    },
};
use bfe_battle_ui::{battle2::*, spawn::view::MapProjection, ChatChannel, ChatMessage};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::wire::mission::NOTICE_TICKS;
use smallvec::SmallVec;

/// A reticle search relation code (1 friendly, 2 enemy, 0 neutral, 4 nothing) as the
/// screens' relation: how the target's team stands to the player's by alliance.
fn aim_relation(code: f64) -> AimRelation {
    match code as u32 {
        1 => AimRelation::Friendly,
        2 | 3 => AimRelation::Enemy,
        0 => AimRelation::Neutral,
        _ => AimRelation::None,
    }
}

/// A signed team relation (the mission's alliances) as the screens' relation.
fn team_relation(relation: f64) -> AimRelation {
    if relation > 0. {
        AimRelation::Friendly
    } else if relation < 0. {
        AimRelation::Enemy
    } else {
        AimRelation::Neutral
    }
}

pub(super) struct Names {
    profile: String,
    post_lines: std::cell::RefCell<Vec<(u32, u32, String)>>,
    classes: std::collections::BTreeMap<u16, String>,
    buildings: Vec<String>,
    /// Localized class captions for bots playing heroes.
    heroes: Vec<String>,
    /// Restore a bot's ordinary name if its published hero caption lingers.
    bots: std::collections::BTreeMap<usize, String>,
}

impl Names {
    pub(super) fn relabel(&mut self, hud: &crate::online::hud::Hud, catalog: &bfe_render::hud_model2::catalog::Catalog) {
        let bots = std::mem::take(&mut self.bots);
        *self = Self::new(&self.profile, &hud.class_meta, &hud.building_classes, catalog);
        self.bots = bots;
    }

    pub(super) fn new(
        profile: &str,
        classes: &[crate::online::hud::HudClassMeta],
        buildings: &[(String, u8)],
        catalog: &bfe_render::hud_model2::catalog::Catalog,
    ) -> Self {
        let localized = |c: &crate::online::hud::HudClassMeta| {
            let key = format!("entity.{}", c.class_name.replacen('_', ".", 1));
            catalog.localized(&key).unwrap_or_else(|| bfe_render::hud_model2::captions::caption(&c.display_name)).to_owned()
        };
        let heroes = classes.iter().filter(|c| c.class_name.contains("_hero_")).map(localized).collect();
        let classes = classes.iter()
            .filter_map(|c| Some((u16::try_from(c.registry_id).ok()?, localized(c))))
            .collect();
        let buildings = buildings.iter().map(|(class, _)| {
            let key = format!("entity.{}", class.replacen('_', ".", 1));
            catalog.localized(&key).unwrap_or_default().to_owned()
        }).collect();
        Self { profile: profile.to_owned(), classes, buildings, heroes, bots: Default::default(), post_lines: Default::default() }
    }

    pub(super) fn remember(&mut self, slot: usize, human: bool, wire: &str) {
        if human {
            self.bots.remove(&slot);
            return;
        }
        let wire = wire.trim();
        if wire.is_empty() || wire == "LOCAL" || self.heroes.iter().any(|hero| hero == wire) {
            return;
        }
        if self.bots.get(&slot).is_none_or(|name| name != wire) {
            self.bots.insert(slot, wire.to_owned());
        }
    }

    /// The localized name of the class with this registry id.
    pub(super) fn class(&self, id: u16) -> Option<&str> {
        self.classes.get(&id).map(String::as_str)
    }

    fn name<'a>(&'a self, local: u32, actor: mission::Participant, wire: &'a str) -> &'a str {
        if Some(local) == u32::try_from(actor.slot).ok() && !self.profile.is_empty() {
            return &self.profile;
        }
        let wire = wire.trim();
        // Keep the name the connected player supplied, even when it
        // also happens to be a localized hero name. Never use a prior occupant.
        if actor.human && !wire.is_empty() {
            return wire;
        }
        let class = actor.class.and_then(|id| self.class(id));
        if let Some(hero) = class.filter(|class| self.heroes.iter().any(|hero| hero == class)) {
            return hero;
        }
        if wire.is_empty() || wire == "LOCAL" {
            return class.unwrap_or("");
        }
        if let Some(class) = class.filter(|_| self.heroes.iter().any(|hero| hero == wire)) {
            return self.bots.get(&actor.slot).map_or(class, String::as_str);
        }
        wire
    }
}

fn sample(a: f32, b: f32) -> Sample {
    Sample {
        previous: a,
        current: b,
    }
}
fn gauge(a: f32, b: f32, maximum: f32) -> Gauge {
    Gauge {
        value: sample(a, b),
        maximum,
    }
}
fn point(projection: MapProjection, previous: [f32; 2], current: [f32; 2]) -> Point {
    let [a, b] = [previous, current].map(|[x, z]| projection.map_point(x.into(), z.into(), 1.));
    std::array::from_fn(|i| sample((a[i] + 0.5) as f32, (b[i] + 0.5) as f32))
}
/// Where the small map shows a flag or a script's marker: by the cockpit's own chart while the
/// player is seated in one, as his craft is, else by the square map his body is on.
pub(super) fn radar_point(cockpit: Option<&super::flight::Cockpit<'_>>, projection: MapProjection, at: [f64; 3]) -> Point {
    match cockpit.and_then(|c| c.chart) {
        Some(chart) => chart.place(at).map(Sample::steady),
        None => {
            let at = [at[0] as f32, at[2] as f32];
            point(projection, at, at)
        }
    }
}
fn subject(row: &mission::Body) -> Subject {
    Subject {
        id: row.life.slot,
        generation: row.life.generation,
    }
}

/// The radius a launcher's locked target is bounded by where only its aim point is known (metres).
const LOCK_RADIUS: f64 = 2.5;
/// How far above the ground of a scoring zone its mark stands, in metres.
const ZONE_LIFT: f64 = 2.;

/// The mission's phase. A decided battle goes on under the end display until `stats_due`, and only
/// then shows its statistics.
pub(in crate::app::battle) fn phase(
    observed: &Observation,
    receiver: &Receiver,
    hud: &Hud,
    stats_due: bool,
) -> Phase {
    use bfe_sim::battle::script::state::CompactOutcome::*;
    if let Some(outcome) = observed.score.outcome.filter(|_| stats_due) {
        let end = match outcome {
            Victory(team @ (1 | 2)) => Outcome::Winner(team as u8),
            Defeat(team @ (1 | 2)) => Outcome::Winner((3 - team) as u8),
            _ => Outcome::Draw,
        };
        return Phase::Ended(end);
    }
    if receiver.own.alive || (hud.own_summary.valid && hud.own_summary.phase == 2) {
        Phase::Playing
    } else {
        Phase::Spawn
    }
}

/// The shortest wait for an online server's next battle that leaves the statistics time enough
/// after the game's own 8.6 s of result.
const FULL_RESULT_WAIT_MS: f64 = 20_000.;

/// The end display of a decided battle: the player's result and the seconds since the battle tick
/// `decided` (the earliest one that showed the result) at `fraction` of the next tick.
pub(in crate::app::battle) fn end_show(
    observed: &Observation,
    receiver: &Receiver,
    hud: &Hud,
    decided: u32,
    fraction: f32,
) -> Option<EndShow> {
    use bfe_sim::battle::script::state::CompactOutcome::*;
    let outcome = observed.score.outcome?;
    let team = if receiver.own.team != 0 { receiver.own.team } else { hud.own_summary.team };
    let won = match outcome {
        Victory(winner @ (1 | 2)) => Some(winner as u8 == team),
        Defeat(loser @ (1 | 2)) => Some(loser as u8 != team),
        _ => None,
    };
    let fraction = if fraction.is_finite() { fraction.clamp(0., 1.) } else { 0. };
    let age = (observed.tick.saturating_sub(decided) as f32 + fraction) / 60.;
    // A vote opens when the short result is over.
    let short = receiver.voting.ballot.is_some()
        || receiver.next_match.as_ref().is_some_and(|next| next.wait < FULL_RESULT_WAIT_MS);
    Some(EndShow { won, age, short })
}

fn audience(team: Option<i32>) -> Audience {
    team.filter(|t| *t > 0)
        .map_or(Audience::All, |t| Audience::Team(t as u8))
}

fn roster_team(slot: usize, published: u8, local: Option<(usize, u8)>) -> Option<u8> {
    let team = local.filter(|(player, _)| *player == slot).map_or(published, |(_, t)| t);
    matches!(team, 1 | 2).then_some(team)
}

/// The 2005 popup uses the same signed kill count as Team Stats. Mission
/// points are a separate award and can change by a different amount.
fn score_row<'a>(
    slot: usize,
    row: &crate::online::roster::Character,
    name: &'a str,
    local: Option<(usize, u8)>,
    personal: &[(usize, i32)],
) -> Option<ScoreRow<'a>> {
    Some(ScoreRow {
        player: slot as u32,
        team: roster_team(slot, row.team, local)?,
        name,
        score: personal.iter().find(|(id, _)| *id == slot).map_or(0, |(_, p)| *p),
        kills: bfe_battle_ui::scoreboard::net_kills(row.kills.into(), row.team_kills.into()),
        deaths: row.deaths.into(),
        assists: 0,
        ping: row.ping,
    })
}

pub(super) fn apply_scores(port: &mut bfe_battle_ui::scoreboard::WorldScoreboardPort, scores: &[ScoreRow<'_>]) {
    for character in &mut port.characters {
        if let Some(row) = scores.iter().find(|r| r.player as usize == character.slot) {
            row.name.clone_into(&mut character.name);
            character.points = row.score;
        }
    }
}

/// A hand weapon's name in the chosen language, as the spawn screen has it.
fn weapon_name(slot: &mission::Slot) -> Caption<'_> {
    Caption::Literal(bfe_render::hud_model2::captions::caption(slot.name.as_str()))
}

/// Choose each slot's icon key from the observed weapon (`HUDTag`/`HUDModel`/class),
/// falling back to its 3D `GeometryName`/`IconTexture` when the primary key does not
/// resolve to an admitted HUD icon texture.
pub(super) fn slot_icons<'a>(
    observed: &'a Observation,
    catalog: &bfe_render::hud_model2::catalog::Catalog,
    art: &super::ScreenArt,
) -> [&'a str; 2] {
    let bindings = ["player1.weapon1.mesh", "player1.weapon2.mesh"];
    std::array::from_fn(|i| {
        let Some(slot) = observed.slots[i].as_ref() else {
            return "";
        };
        let primary = slot.icon.as_str();
        let fallback = slot.icon_fallback.as_str();
        let mapped = catalog.layout.mesh(bindings[i], primary);
        if art.has_mesh_art(catalog, mapped) || fallback.is_empty() {
            primary
        } else {
            let mapped_fb = catalog.layout.mesh(bindings[i], fallback);
            if art.has_mesh_art(catalog, mapped_fb) {
                fallback
            } else {
                primary
            }
        }
    })
}

/// The most the message list is handed inline: a view's notices and the chat log's lines.
const LISTED: usize = 32 + 8;

/// Projects mission notices into HUD feed events, omitting non-local kills when `own_kills_only`
/// is enabled. Chat, objective/mission notices and command post notices are handled separately
/// and always remain visible.
fn collect_notice_events<'a>(
    notices: &'a [mission::NoticeAt],
    local_slot: Option<usize>,
    own_kills_only: bool,
    name: impl Fn(mission::Participant) -> &'a str,
) -> SmallVec<[Event<'a>; LISTED]> {
    notices
        .iter()
        .filter_map(|n| {
            let (audience, message) = match &n.value {
                mission::Notice::Message { team, key } => {
                    (audience(*team), Message::Notice(Caption::Key(key.as_str())))
                }
                // A voice-over is heard, not shown.
                mission::Notice::Voice { .. } => return None,
                mission::Notice::Kill {
                    killer,
                    victim,
                    weapon,
                } => {
                    if own_kills_only && !mission::kill_involves_local(local_slot, *killer, *victim) {
                        return None;
                    }
                    let victim = name(*victim);
                    let killer = killer.map(&name).unwrap_or("");
                    let weapon = weapon.as_str();
                    (
                        Audience::All,
                        Message::Kill {
                            killer,
                            victim,
                            weapon,
                            weapon_name: None,
                        },
                    )
                }
            };
            Some(Event {
                sequence: n.sequence,
                // Listed for the message list's own time, from the tick the notice was made.
                until_tick: n.until.saturating_add(MESSAGE_TICKS - NOTICE_TICKS),
                audience,
                message,
            })
        })
        .collect()
}

/// Adds the chat lines to the kill messages and notices, in the order they came. The screen
/// lists them together in Classic and draws the chat on rows of its own in Enhanced.
pub(super) fn list_chat<'a>(events: &mut SmallVec<[Event<'a>; LISTED]>, chat: &'a [ChatMessage]) {
    events.extend(chat.iter().zip(0u32..).filter_map(|(line, sequence)| {
        Some(Event {
            sequence,
            until_tick: line.tick?.saturating_add(MESSAGE_TICKS),
            audience: Audience::All,
            message: Message::Chat {
                sender: (line.channel != ChatChannel::Server).then_some(line.name.as_str()),
                text: &line.text,
            },
        })
    }));
    events.sort_unstable_by_key(|e| (e.until_tick, matches!(e.message, Message::Chat { .. }), e.sequence));
}

/// A multi-seat vehicle gets one radar marker. Resolve the seat's exact lease
/// so a retired vehicle slot cannot light up its replacement.
fn friendly_vehicles(receiver: &Receiver, team: u8) -> impl Iterator<Item = &[f64; r::STRIDE]> {
    let mut seats = SmallVec::<[(u32, u32); 16]>::new();
    if team != 0 {
        for row in receiver.active() {
            if matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)
                && row[r::ID] != receiver.own.id && row[r::SEAT_PRESENT] != 0.
                && row[r::TEAM] == f64::from(team) && row[r::DEAD] == 0.
            {
                seats.push((row[r::SEAT_VEHICLE_ID] as u32, row[r::SEAT_VEHICLE_GENERATION] as u32));
            }
        }
        seats.sort_unstable();
        seats.dedup();
    }
    seats.into_iter().filter_map(move |(id, generation)| {
        if receiver.own.mount_kind == k::VEHICLE
            && receiver.own.mount.is_some_and(|lease| lease.0 == id && lease.1 == generation)
        {
            return None;
        }
        receiver.record(k::VEHICLE, id.into(), generation.into()).filter(|row| {
            row[r::TEAM] == f64::from(team) && row[r::DEAD] == 0. && row[r::HEALTH] > 0.
        })
    })
}

/// The player's team, and his roster place with it once he has one.
fn local_player(observed: &Observation, receiver: &Receiver, hud: &Hud) -> (u8, Option<(usize, u8)>) {
    let team = if receiver.own.team != 0 {
        receiver.own.team
    } else {
        hud.own_summary.team
    };
    (team, observed.local_character.or_else(|| receiver.roster.local.map(|slot| (slot, team))))
}

/// One Flag: the place in the observation's markers of the zone where the player scores with the
/// flag he carries, once the mission marks it.
pub(super) fn flag_goal(observed: &Observation, receiver: &Receiver, hud: &Hud, mode: Mode) -> Option<usize> {
    let (_, local) = local_player(observed, receiver, hud);
    let (slot, team) = local.filter(|_| mode == Mode::OneFlag)?;
    observed.scoring_zone(slot, team)
}

/// All references expire after the draw or input callback. Normal mission rosters fit inline.
#[allow(clippy::too_many_arguments)]
pub(super) fn observed<R>(
    observed: &Observation,
    receiver: &Receiver,
    hud: &Hud,
    held_by_creature: bool,
    projection: MapProjection,
    mode: Mode,
    map_name: &str,
    map_image: &str,
    expanded: bool,
    team_labels: &[String; 2],
    names: &Names,
    slot_icons: [&str; 2],
    cockpit: Option<&super::flight::Cockpit<'_>>,
    camera: Option<&crate::scene::View>,
    flag_anchors: &[[f32; 3]],
    tags: &[NameTag<'_>],
    seated: super::ground::Seated,
    stats_due: bool,
    own_kills_only: bool,
    chat: &[ChatMessage],
    mut eyes: Option<(&mut crate::graphics::eye_hud::Frame, f32)>,
    fraction: f32,
    covered: impl FnOnce([f64; 3], f64) -> bool,
    consume: impl FnOnce(&BattleView<'_>) -> R,
) -> R {
    let (team, local) = local_player(observed, receiver, hud);
    let player = local.map_or(u32::MAX, |(slot, _)| slot as u32);
    let phase = phase(observed, receiver, hud, stats_due);
    let teams = std::array::from_fn(|i| {
        let info = &observed.admission.teams[i];
        Team {
            id: (i + 1) as u8,
            name: Caption::Literal(&team_labels[i]),
            icon: &info.icon,
            score: observed.score.teams[i] as i32,
            target: observed.score.target,
            reinforcements: observed.reinforcements[i],
            show_score: observed.show_points[i],
            // The rate the mission's script gave the team (SetBleedRate), as published.
            bleed: hud.teams.get(i + 1).map_or(0., |t| t[3]).max(0.) as f32,
        }
    });
    let recon = hud.recon.as_ref().filter(|d| receiver.own.remote == Some(d.remote));
    let recon_loadouts = recon.map(|d| d.weapons.map(|w| w.and_then(|w| hud.seat_loadout(w.definition))));
    let body = observed
        .bodies
        .iter()
        .find(|b| b.human && b.alive)
        .map(|b| {
            let role = if b.awarded {
                Role::AwardedHero
            } else if mode == Mode::HeroAssault {
                Role::RosterHero
            } else {
                Role::Trooper
            };
            if let (Some(droid), Some(guns)) = (recon, &recon_loadouts) {
                return recon_body(droid, guns, role, projection);
            }
            let slots = std::array::from_fn(|i| {
                observed.slots[i].as_ref().map(|s| {
                    let kind = match s.base.as_str() {
                        "melee" => SlotKind::Saber,
                        _ if s.power => SlotKind::Power,
                        _ => SlotKind::Weapon,
                    };
                    Slot {
                        kind,
                        name: weapon_name(s),
                        icon: slot_icons[i],
                        rounds: s.rounds,
                        reserve: s.reserve,
                        ready_at: s.ready,
                        changed_at: Some(s.changed),
                        charge: s.charge.map(|(a, b)| gauge(a, b, 1.)),
                        clip: s.clip.map(|(a, b)| gauge(a, b, 1.)),
                        heat: s.heat.map(|(a, b)| gauge(a, b, 1.)),
                        overheated: s.overheated,
                        refire: s.refire.map(|(a, b)| gauge(a, b, 1.)),
                    }
                })
            });
            Body {
                subject: subject(b),
                role,
                health: gauge(b.before.health, b.now.health, b.max_health),
                stamina: gauge(b.before.energy, b.now.energy, b.max_energy),
                exhausted: b.exhausted,
                blocking: b.guarding,
                map: point(projection, b.before.position, b.now.position),
                yaw: sample(b.before.yaw, b.now.yaw),
                reticle: observed.slots[0]
                    .as_ref()
                    .map_or("", |s| s.reticle.as_str()),
                slots,
            }
        });
    // DisableSmallMapMiniMap frees the corner for Space Assault systems.
    // The separately requested large chart still uses the mission picture.
    let hide_map = observed.map_hidden && !expanded;
    let contacts: SmallVec<[_; 64]> = observed
        .bodies
        .iter()
        .filter(|b| !hide_map && team != 0 && b.alive && !b.human && b.team == team)
        .filter_map(|b| {
            let (id, life) = (b.life.slot, b.life.generation);
            let unit = [k::SOLDIER, k::DROIDEKA].into_iter()
                .find_map(|kind| receiver.record(kind, id.into(), life.into()));
            // A passenger rides the hull's marker.
            if unit.is_some_and(|row| row[r::SEAT_PRESENT] != 0.
                && receiver.record(k::VEHICLE, row[r::SEAT_VEHICLE_ID], row[r::SEAT_VEHICLE_GENERATION]).is_some())
            {
                return None;
            }
            let class = unit.map(|row| row[r::CLASS_ID] as usize)
                .or_else(|| {
                    let player = hud.player_slot(id, life)?;
                    Some(observed.roster.get(player)?.as_ref()?.class? as usize)
                });
            let (icon, icon_scale) = class.map_or(("", 1.), |class| hud.map_icon(class));
            Some(Contact {
                yaw: Some(sample(b.before.yaw, b.now.yaw)),
                post_number: None,
                post_attacker: None,
                subject: subject(b),
                team: b.team,
                map: point(projection, b.before.position, b.now.position),
                icon,
                icon_scale,
            })
        })
        .chain(friendly_vehicles(receiver, if hide_map { 0 } else { team }).map(|row| {
            let id = row[r::ID] as u32;
            let generation = row[r::GENERATION] as u32;
            let (icon, icon_scale) = hud.map_icon(row[r::CLASS_ID] as usize);
            let at = [row[r::POSITION] as f32, row[r::POSITION + 2] as f32];
            Contact {
                yaw: Some(Sample::steady(crate::online::hulls::hull_heading(row) as f32)),
                post_number: None,
                post_attacker: None,
                subject: Subject { id, generation },
                team,
                map: point(projection, at, at),
                icon,
                icon_scale,
            }
        }))
        // The mission's command posts ride the same list, under their own icon name.
        .chain(
            hud.map_posts()
                .filter(|(m, _)| m.active && m.mapped && !hide_map && !observed.posts_hidden)
                .map(|(m, post_attacker)| {
                    let at = [m.position[0] as f32, m.position[2] as f32];
                    Contact {
                        yaw: None,
                        post_number: m.map_number,
                        post_attacker,
                        icon_scale: 1.,
                        subject: Subject { id: m.id as u32, generation: 0 },
                        team: m.team,
                        map: point(projection, at, at),
                        icon: POST_CONTACT,
                    }
                }),
        )
        .collect();
    let zone = flag_goal(observed, receiver, hud, mode);
    // Only one-flag missions use the new delivery cue and its cockpit chart.
    let flag_chart = cockpit.filter(|_| mode == Mode::OneFlag);
    // Capture the Flag: each flag where it lies or rides, its class's small-map picture
    // left out while the small map is off.
    let flags: SmallVec<[_; 4]> = observed
        .flags()
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let anchor = flag_anchors.get(i).copied().unwrap_or_else(|| {
                let lift = if g.carrier.is_some() { 2.35 } else { 0.95 };
                [g.position[0] as f32, (g.position[1] + lift) as f32, g.position[2] as f32]
            });
            let carried_by_player = g.carrier.is_some_and(|(slot, _)| local.is_some_and(|(own, _)| own == slot));
            // The flag in the player's hands has no mark of its own: his scoring zone takes it.
            let goal = zone.filter(|_| carried_by_player && g.team == 0).and_then(|at| observed.markers().get(at))
                .map(|m| [m.position[0], m.position[1] + ZONE_LIFT, m.position[2]]);
            let projected = match (eyes.as_mut(), goal) {
                (Some((frame, _)), Some(goal)) => frame.zone(goal),
                (Some((frame, _)), None) => frame.flag(anchor),
                (None, Some(_)) => None,
                (None, None) => camera.and_then(|cam| super::super::name_tags::name_point(cam, anchor)),
            };
            // In a window the mark waits at the edge while the zone is out of view.
            let window = goal.filter(|_| eyes.is_none()).zip(camera);
            Flag {
                team: g.team,
                map: radar_point(flag_chart, projection, g.position),
                carrier_team: g.carrier.map(|(_, team)| team),
                carried_by_player,
                dropped: g.dropped,
                icon: if hide_map { "" } else { g.map_icon.as_deref().unwrap_or("") },
                icon_scale: g.map_scale.unwrap_or(1.) as f32,
                screen: projected.map(|(xy, _)| xy),
                screen_distance: window.map_or_else(|| projected.map_or(0.0, |(_, dist)| dist as f32), |(at, cam)| super::flight::range(cam, at)),
                home_in: g.home_in.map(|secs| secs as f32),
                goal: goal.is_some(),
                bearing: window.and_then(|(at, cam)| super::flight::bearing(cam, at, false)),
            }
        })
        .collect();
    // The mission script's markers this team sees (team 0: every team).
    let markers: SmallVec<[_; 8]> = observed
        .markers()
        .iter()
        .enumerate()
        .filter(|(_, m)| !hide_map && (m.team == 0 || m.team == i32::from(team)))
        .map(|(i, m)| Marker {
            map: radar_point(flag_chart, projection, m.position),
            icon: &m.icon,
            size: m.size as f32,
            color: named_color(&m.color),
            goal: zone == Some(i),
        })
        .collect();
    // The hero offered to the player, while it is open.
    // Not one he declined (his Decline key).
    let hero_offer = local
        .and_then(|(place, _)| observed.hero_offers.iter().find(|o| o.place == place && !o.taken))
        .filter(|o| receiver.declined_offer.as_ref().is_none_or(|(place, class)| *place != o.place || *class != o.class))
        .map(|o| HeroOffer { hero: o.hero.as_str(), seconds: o.seconds as f32 });
    let objectives: SmallVec<[_; 16]> = observed
        .objectives
        .iter()
        .map(|o| Objective {
            id: o.id,
            audience: audience(Some(o.team)),
            text: Caption::Key(o.key.as_str()),
            complete: o.complete,
        })
        .collect();
    // Every system, marked or not: one without a mark of its own can carry its ship's shield.
    let systems: SmallVec<[System<'_>; 32]> = observed
        .systems
        .iter()
        .map(|s| {
            // A linked set's first system shows the set: its health together, and gone once every part is.
            let set = || std::iter::once(s).chain(observed.systems.iter().filter(|part| part.state.link == Some(s.state.index)));
            let [health, most] = set()
                .map(|part| part.state.health.unwrap_or([f32::from(part.state.alive), 1.]))
                .fold([0.; 2], |[now, most]: [f32; 2], [health, max]| [(now + health).min(f32::MAX), (most + max).min(f32::MAX)]);
            let [ship, shield_art, icon] = usize::from(s.state.team).checked_sub(1)
                .and_then(|team| observed.ships.get(team)).map_or([""; 3], |art| art.each_ref().map(|name| name.as_str()));
            System {
                subject: Subject { id: s.state.index.into(), generation: 0 },
                team: s.state.team,
                name: Caption::Literal(bfe_render::hud_model2::captions::caption(s.name.as_str())),
                icon,
                hull: gauge(health, health, most),
                shield: s.state.shield.map(|[charge, capacity]| gauge(charge, charge, capacity)),
                destroyed: !set().any(|part| part.state.alive),
                // Where the mission puts the mark on its ship picture, as replicated.
                hud: s.state.hud.unwrap_or([0.; 2]),
                marker: s.state.marker,
                ship,
                shield_art,
            }
        })
        .collect();
    let timer = observed.timer.as_ref().map(|(key, due)| Timer {
        name: Caption::Key(key.as_str()),
        audience: Audience::All,
        due: *due,
    });
    let rows: SmallVec<[_; 64]> = receiver
        .roster
        .rows()
        .map(|(i, r)| (i, r, r.name()))
        .collect();
    let mut scores: SmallVec<[_; 64]> = rows
        .iter()
        .filter_map(|(i, r, name)| {
            let actor = observed.roster.get(*i).copied().flatten()
                .unwrap_or(mission::Participant { slot: *i, human: r.human, class: None });
            score_row(*i, r, names.name(player, actor, name), local, &observed.personal)
        })
        .collect();
    scores.sort_unstable_by(|a, b| compare_score_rows(a, b, player));
    let name = |actor: mission::Participant| {
        let wire = rows.get(actor.slot).map_or("", |r| r.2.as_ref());
        names.name(player, actor, wire)
    };
    // Command posts changing hands, in the language's own words with the team's
    // name and the post's ("CIS captured the Medical Bay").
    let mut post_lines = names.post_lines.borrow_mut();
    if post_lines.last().map(|line| line.0) != hud.post_changes.last().map(|change| change.sequence) {
        post_lines.clear();
        post_lines.extend(hud.post_changes.iter().map(|change| {
            let team = usize::from(change.team).checked_sub(1).and_then(|i| team_labels.get(i)).map_or("", String::as_str);
            (change.sequence, change.tick, crate::online::hud::post_change_line(&hud.strings, change, team))
        }));
    }
    let mut events = collect_notice_events(
        &observed.notices,
        local.map(|(slot, _)| slot),
        own_kills_only,
        name,
    );
    events.extend(post_lines.iter().map(|(sequence, tick, line)| Event {
        // Apart from the notices' numbers.
        sequence: sequence | 0x8000_0000,
        until_tick: tick.saturating_add(MESSAGE_TICKS),
        audience: Audience::All,
        message: Message::Notice(Caption::Literal(line.as_str())),
    }));
    list_chat(&mut events, chat);
    // A seat of a ground hull: its instruments come from the HUD's decoded state (the hull
    // pipeline's records), unless the Space flight frame already holds the player's seat.
    let ground = (phase == Phase::Playing && !cockpit.is_some_and(|c| c.seated()))
        .then(|| hud.ground_seat(receiver))
        .flatten();
    let in_hull = ground.is_some();
    // What the player has marked, wherever it is, or what a launcher on a ground vehicle's seat
    // is taking its lock on; and how far that lock is taken.
    let unit_label = |kind: u32, source: usize| {
        if kind == k::TURRET {
            names.buildings.get(source).map(String::as_str)
        } else {
            u16::try_from(source).ok().and_then(|id| names.class(id))
        }.unwrap_or("")
    };
    let locking = hud.lock_target.filter(|_| phase == Phase::Playing);
    let locked = hud.marked.filter(|_| phase == Phase::Playing && (body.is_some() || in_hull) && recon.is_none())
        .map(|m| {
            let h = m.target;
            let shield = hud.target_shield(h);
            Target {
                subject: Subject { id: h.key.0, generation: h.key.1 },
                team: h.team,
                relation: aim_relation(h.relation),
                name: Caption::Literal(unit_label(h.kind, h.source)),
                person: matches!(h.kind, k::SOLDIER | k::DROIDEKA),
                health: shield.map(|(value, max)| gauge(value, value, max))
                    .or_else(|| m.max_health.map(|max| gauge(h.health as f32, h.health as f32, max as f32))),
                shielded: shield.is_some(),
                ..held_target(camera, m.point, m.radius)
            }
        })
        .or_else(|| {
            locking.map(|l| Target {
                subject: Subject { id: l.key.0, generation: l.key.1 },
                ..held_target(camera, l.point, LOCK_RADIUS)
            })
        })
        .map(|t| match locking.filter(|l| l.key == (t.subject.id, t.subject.generation)) {
            Some(l) => Target {
                lock: if l.progress >= 1. { Lock::Locked } else { Lock::Acquiring },
                progress: gauge(l.progress as f32, l.progress as f32, 1.),
                ..t
            },
            None => t,
        });
    // On foot, or in a ground hull's seat, the 2005 game names what its reticle is on.
    let target = Some(())
        .and_then(|()| {
            if phase != Phase::Playing || (body.is_none() && !in_hull) {
                return None;
            }
            let h = hud.panel_hover(receiver)?;
            if h.relation == 4. {
                return None;
            }
            let label = unit_label(h.kind, h.source);
            // While a droideka's shield is up the panel gives the shield, as for a
            // shielded building in Space; the health returns once it drops.
            let shield = hud.target_shield(h);
            let health = shield
                .map(|(value, max)| gauge(value, value, max))
                .or_else(|| hud.target_max_health(receiver, h)
                    .map(|max| gauge(h.health as f32, h.health as f32, max as f32)));
            Some(Target {
                subject: Subject {
                    id: h.key.0,
                    generation: h.key.1,
                },
                team: h.team,
                relation: aim_relation(h.relation),
                name: Caption::Literal(label),
                health,
                shielded: shield.is_some(),
                lock: Lock::None,
                ..Target::default()
            })
        });
    let aim = Aim {
        position: Some([hud.reticle_at[0] as f32, hud.reticle_at[1] as f32]),
        visible: hud.reticle_visible,
        relation: match hud.reticle_relation as u32 {
            1 => AimRelation::Friendly,
            2 | 3 => AimRelation::Enemy,
            0 => AimRelation::Neutral,
            _ => AimRelation::None,
        },
        hit: observed.hit_marker,
        // A seat has only its own gun's sight.
        scope: hud.active_scope().filter(|_| hud.gun_scope.is_some() || ground.is_none() && !receiver.space_mounted()),
    };
    let mut seat_rows: SmallVec<[SeatRow<'_>; MAX_SEATS]> = SmallVec::new();
    let mut loadouts: [Option<Loadout>; 2] = [None; 2];
    if let Some(g) = &ground {
        for i in 0..g.seats {
            let position = g.positions.get(i).map_or("", String::as_str);
            let (occupant, label) = match g.holders[i] {
                None => (Occupant::Empty, ""),
                Some(Holder::Own) => (Occupant::Own, names.profile.as_str()),
                Some(Holder::Unit(slot)) => match slot.and_then(|s| observed.roster.get(s).copied().flatten()) {
                    Some(actor) => (if actor.human { Occupant::Player } else { Occupant::Ai }, name(actor)),
                    None => (Occupant::Ai, ""),
                },
            };
            seat_rows.push(SeatRow { position: Caption::Key(position), occupant, name: Caption::Literal(label) });
        }
        loadouts = g.weapons.map(|w| w.and_then(|w| hud.seat_loadout(w.definition)));
    }
    let vehicle = ground.as_ref().map(|g| {
        let at = [g.position[0] as f32, g.position[2] as f32];
        let landed = g.flight_state == Some(bfe_sim::gen::FlightState::Landed as u8);
        let landing = (g.seat == 0 && (landed || g.flight_can_land))
            .then_some(Caption::Key("ifs.controls.General.Land_Takeoff"));
        Vehicle {
            subject: Subject { id: g.hull.0, generation: g.hull.1 },
            seat: if g.seat == 0 { Seat::Pilot } else { Seat::Gunner },
            map_pose: Some(MapPose { map: point(projection, at, at), yaw: Sample::steady(g.yaw as f32), reach: None }),
            hull: gauge(g.health as f32, g.health as f32, 1.),
            speed: Gauge::default(),
            boost: g.boost.map(|v| gauge(v as f32, v as f32, 1.)),
            slots: std::array::from_fn(|channel| {
                let loadout = loadouts[channel].as_ref()?;
                Some(seat_slot(loadout, g.weapons[channel]?, seated.seated_at, hud.enhanced_reticle()))
            }),
            landing,
            flight: match g.flight_state {
                None => Flight::None,
                Some(s) if s == bfe_sim::gen::FlightState::Landed as u8 => Flight::Landed,
                Some(s) if s == bfe_sim::gen::FlightState::Flying as u8 => Flight::Flying,
                Some(_) => Flight::Lifting,
            },
            ground: Some(GroundSeat {
                seats: &seat_rows,
                seated_at: seated.seated_at,
                boarded_at: seated.boarded_at,
                reticle: loadouts[0].as_ref().map_or("", |l| l.reticle.as_str()),
            }),
        }
    });
    let on_foot = body.is_some() && vehicle.is_none() && receiver.own.mount.is_none() && recon.is_none();
    let enter_prompt = (phase == Phase::Playing && on_foot)
        .then(|| observed.enterable_mount.or_else(|| hud.enterable_mount()))
        .flatten()
        .map(|mount| match mount {
            bfe_sim::units::infantry::screen::EnterableMount::Vehicle => Caption::Key(ENTER_VEHICLE),
            bfe_sim::units::infantry::screen::EnterableMount::Turret => Caption::Key(ENTER_TURRET),
        })
        // Else, a trooper in a post his team holds and facing it: the game's change of unit by the Enter/Use key.
        .or_else(|| {
            let trooper = body.as_ref().is_some_and(|b| b.role == Role::Trooper);
            let own = &receiver.own;
            // Online, only a server that takes the change (its match plan names POST_CHANGE) shows the prompt.
            let server_changes = receiver.swbf2_plan.as_ref().is_none_or(|plan| {
                plan.of(bfe_sim::wire::revisions::POST_CHANGE) == bfe_sim::wire::revisions::Use::Revision(1)
            });
            // A flag carrier or unsteady/incapacitated body changes no unit (the world refuses it the same way).
            (phase == Phase::Playing
                && server_changes
                && trooper
                && on_foot
                && receiver.own_steady_for_change(held_by_creature)
                && !observed.carries_flag())
                .then(|| hud.change_unit_post(own.team, own.position, own.yaw, own.pitch))
                .flatten()
                .map(|_| Caption::Key(CHANGE_UNIT))
        });
    // The capture icon: on foot and in play, the post whose region holds him while his team does not hold it.
    let capture = (phase == Phase::Playing && on_foot)
        .then(|| hud.capture_gauge(team, receiver.own.position))
        .flatten()
        .map(|(share, team, contested)| Capture { share: share as f32, team, contested });
    // The jetpack of his class on foot: its fuel as his own soldier's state last gave it.
    let class = if hud.own_summary.valid { usize::from(hud.own_summary.class_id) } else { receiver.own.class };
    let jet = hud
        .jet_threshold
        .get(class)
        .copied()
        .filter(|threshold| threshold.is_finite() && on_foot)
        .map(|threshold| JetFuel { fuel: receiver.own.fuel.clamp(0., 1.) as f32, threshold });
    let view = BattleView {
        tick: observed.tick,
        phase,
        mode,
        player,
        team,
        map_name: Caption::Key(map_name),
        map_image: if hide_map { "" } else { map_image },
        teams,
        // The seated soldier's own instruments give way to the hull's.
        body: if vehicle.is_some() { None } else { body },
        health_tick: (receiver.mission.is_some() && recon.is_none()).then_some(receiver.own.tick as u32),
        hurt_at: observed.hurt_at.filter(|_| recon.is_none()),
        vehicle,
        aim,
        target,
        locked,
        homing: [None; 2],
        missile: receiver.missile_warning(),
        contacts: &contacts,
        systems: &systems,
        objectives: &objectives,
        timers: timer.as_slice(),
        end_timer: observed.end_timer.map(|t| EndTimer { victory: t.wins(team), due: t.due.unwrap_or(observed.tick.saturating_add(t.left)) }),
        events: &events,
        scores: &scores,
        leaving: observed.leaving,
        flags: &flags,
        markers: &markers,
        hero_offer,
        names: if phase == Phase::Playing { tags } else { &[] },
        enter_prompt,
        capture,
        tooltip: None,
        jet,
    };
    let mounted = cockpit.filter(|_| phase == Phase::Playing);
    let mut shown = mounted.map_or(view, |c| c.view(view));
    if let Some(target) = shown.locked.as_mut() {
        let bounds = mounted.and_then(|c| c.bounds.map(|b| (b, c.fraction))).or_else(|| {
            let l = observed.locked.filter(|l| {
                (l.life.slot, l.life.generation) == (target.subject.id, target.subject.generation)
            })?;
            Some(([(l.before.center, l.before.radius), (l.now.center, l.now.radius)], fraction))
        }).or_else(|| {
            let m = hud.marked.filter(|m| m.target.key == (target.subject.id, target.subject.generation))?;
            Some(([(m.point, m.radius); 2], fraction))
        }).or_else(|| {
            let l = hud.lock_target.filter(|l| l.key == (target.subject.id, target.subject.generation))?;
            Some(([(l.point, LOCK_RADIUS); 2], fraction))
        });
        if let Some((bounds, f)) = bounds {
            if let Some((frame, _)) = eyes {
                target.bracket = frame.target(bounds, f).map(|r| r.map(Sample::steady));
            } else if let Some(camera) = camera {
                let [(from, _), (to, radius)] = bounds;
                let f = f64::from(f.clamp(0., 1.));
                let at = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * f);
                target.bearing = super::flight::bearing(camera, at, covered(at, radius));
            }
        }
        // The lock panel's distance and up or down arrow, and the launcher's homing mark: the
        // window's own, from the camera behind the player's craft, gun or soldier.
        if camera.is_some() {
            target.distance = Some(target.range);
            if let Some(b) = target.bearing {
                target.above = (b.rise.abs() > 0.2).then_some(b.rise > 0.);
                if target.progress.maximum > 0. && b.facing > 0. {
                    let progress = target.progress.fill(fraction);
                    let channel = mounted.map_or_else(|| hud.lock_target.map(|l| l.channel), |c| c.launcher.map(usize::from)).unwrap_or(0).min(1);
                    shown.homing[channel] = Some(Homing { at: b.at.map(|v| (v + 1.) / 2.), progress });
                }
            }
        }
    }
    consume(&shown)
}

/// A direct sighting in Space. Resolve the current life again at draw time, without
/// borrowing health from a previous hit, a held lock or a linked system's whole group.
pub(super) fn space_target<'a>(
    hud: &Hud, receiver: &'a Receiver, systems: &'a [mission::System], names: &'a Names,
    catalog: &bfe_render::hud_model2::catalog::Catalog,
) -> Option<Target<'a>> {
    use crate::online::hud::SpaceHit;
    let frame = receiver.space.as_ref()?.latest()?;
    match hud.aimed_space? {
        SpaceHit::Craft { slot, generation, profile } => {
            let hull = frame.hulls.iter().find(|h| h.id == slot as usize && h.generation == generation)?;
            let (hp, max) = (hull.health as f32, hull.max_health as f32);
            if frame.mount == Some(hull.id) || !(hp.is_finite() && hp > 0. && max.is_finite() && max > 0.) {
                return None;
            }
            let name = frame.labels.as_ref().and_then(|labels| labels.craft.get(profile))
                .map_or(Caption::Literal(""), |label| super::flight::caption(label, catalog));
            Some(Target {
                subject: Subject { id: bfe_sim::units::target_lock::CRAFT_ID + slot, generation },
                team: hull.team,
                relation: team_relation(hud.team_relation(receiver.own.team, usize::from(hull.team))),
                name,
                health: Some(gauge(hp, hp, max)),
                ..Target::default()
            })
        }
        SpaceHit::Building(building) => {
            let placed = bfe_sim::wire::mission::Placed::Building(u16::try_from(building).ok()?);
            let system = systems.iter().find(|s| s.state.placed == placed);
            let label = names.buildings.get(building).map(String::as_str).filter(|name| !name.is_empty())
                .or_else(|| system.map(|s| bfe_render::hud_model2::captions::caption(s.name.as_str())))?;
            let shown = hud.building_target(frame, building, system.map(|s| &s.state))
                .or_else(|| hud.gun_target(receiver, building).filter(|_| system.is_none()))?;
            Some(Target {
                subject: Subject { id: shown.id, generation: 0 },
                team: shown.team,
                relation: team_relation(hud.team_relation(receiver.own.team, usize::from(shown.team))),
                name: Caption::Literal(label),
                health: Some(gauge(shown.value, shown.value, shown.maximum)),
                shielded: shown.shielded,
                ..Target::default()
            })
        }
    }
}

/// A target the player holds, bounded by `radius` about `point`.
fn held_target<'a>(camera: Option<&crate::scene::View>, point: [f64; 3], radius: f64) -> Target<'a> {
    Target {
        lock: Lock::Acquiring,
        bracket: camera.and_then(|c| super::flight::bracket(c, point, radius)).map(|b| b.map(Sample::steady)),
        range: camera.map_or(0., |c| super::flight::range(c, point)),
        ..Target::default()
    }
}

/// Both charts follow the chase camera's pivot. The soldier's observation stays
/// intact for return, including his weapons, stamina and position.
fn recon_body<'a>(droid: &ReconHud, guns: &'a [Option<Loadout>; 2], role: Role, projection: MapProjection) -> Body<'a> {
    let (id, generation, _) = droid.remote;
    Body {
        // A remote and its owner can share a slot and generation. Distinguish
        // them so switching health bars cannot trigger a damage flash.
        subject: Subject { id: (1 << 31) | u32::from(id), generation },
        role,
        health: gauge(droid.health, droid.health, droid.max_health),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: point(projection, droid.position, droid.position),
        yaw: Sample::steady(droid.yaw),
        reticle: guns[0].as_ref().map_or("", |l| l.reticle.as_str()),
        slots: std::array::from_fn(|i| {
            let mut slot = seat_slot(guns[i].as_ref()?, droid.weapons[i]?, 0, false);
            slot.changed_at = None;
            Some(slot)
        }),
    }
}

/// A weapon of the player's hull seat as the screens draw it: its 2005 name, picture and
/// count from its definition's loadout, heat and refire from this frame's prediction. Its name
/// shows from when he took the seat.
fn seat_slot<'a>(loadout: &'a Loadout, weapon: SeatWeapon, changed: u32, enhanced: bool) -> Slot<'a> {
    let unlimited = loadout.rounds <= 0. || weapon.bottomless || weapon.reserve.is_infinite();
    let count = |share: f64| (!unlimited && share.is_finite()).then(|| (share * loadout.rounds.max(1.) + 0.5).floor() as u32);
    let share = |value: f64| {
        let value = value.clamp(0., 1.) as f32;
        gauge(value, value, 1.)
    };
    // Keep the heat display legible between rapid shots. Classic follows
    // DisplayRefire even when the entire countdown lasts only a few frames.
    let rapid = enhanced && weapon.heats && weapon.bottomless && weapon.shot_delay < 0.45;
    let refire = if weapon.heats && weapon.overheated {
        Some(share(weapon.heat))
    } else if weapon.reload_left > 0. && weapon.reload_time > 0. {
        Some(share(weapon.reload_left / weapon.reload_time))
    } else if !rapid && loadout.display_refire && weapon.shot_delay > 0. && weapon.wait > 0. {
        Some(share(weapon.wait / weapon.shot_delay))
    } else {
        None
    };
    Slot {
        kind: if loadout.power { SlotKind::Power } else { SlotKind::Weapon },
        name: Caption::Literal(bfe_render::hud_model2::captions::caption(&loadout.name)),
        icon: loadout.icon.as_str(),
        changed_at: Some(changed),
        rounds: count(weapon.clip),
        reserve: if unlimited { None } else { count(weapon.reserve) },
        charge: weapon.charging.then(|| share(weapon.charge)),
        ready_at: None,
        clip: (!weapon.bottomless && loadout.rounds > 0. && weapon.clip.is_finite()).then(|| share(weapon.clip)),
        heat: weapon.heats.then(|| share(weapon.heat)),
        overheated: weapon.overheated,
        refire,
    }
}

/// A script's colour name as a colour: the plain colour it names, white for any other.
fn named_color(name: &str) -> [f32; 4] {
    match name.to_ascii_uppercase().as_str() {
        "YELLOW" => [1., 1., 0., 1.],
        "RED" => [1., 0., 0., 1.],
        "GREEN" => [0., 1., 0., 1.],
        "BLUE" => [0., 0., 1., 1.],
        _ => [1., 1., 1., 1.],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_hover_reads_the_current_life_and_clears_on_loss() {
        use crate::local::space::{Counts, Frame, History, Hull};
        use crate::online::hud::SpaceHit;
        use bfe_sim::wire::mission::{Placed, System};
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let names = Names::new("", &[], &[], &catalog);
        let mut hud = Hud::test_repair_hud(vec![], vec![], vec![], 0);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        let size = Counts { fighters: 1, ..Default::default() };
        let mut frame = Frame::reserved(size);
        frame.hulls.push(Hull { id: 0, generation: 3, team: 2, health: 60., max_health: 80., ..Default::default() });
        let mut history = History::new(size);
        history.publish(&mut frame);
        receiver.space = Some(history);
        let mut memory = super::super::linger::TargetMemory::default();
        let mut held = false;
        let mut read = |hud: &Hud, receiver: &Receiver, systems: &[mission::System]| {
            let target = space_target(hud, receiver, systems, &names, &catalog);
            // Lost, the panel only fades out as it last was, whatever became of the target since.
            let fading = memory.observe(target.as_ref(), 12, 0.);
            assert_eq!(fading.is_some_and(|t| t.fading.is_some()), target.is_none() && held);
            held |= target.is_some();
            let t = target?;
            let g = t.health?;
            Some((t.team, g.value.current, g.maximum, t.shielded))
        };
        hud.aimed_space = Some(SpaceHit::Craft { slot: 0, generation: 3, profile: 0 });
        assert_eq!(read(&hud, &receiver, &[]), Some((2, 60., 80., false)));
        receiver.space.as_mut().unwrap().latest_mut().unwrap().hulls[0].health = 17.;
        let (changed, allocations) = bfe_test_alloc::measure_thread(|| read(&hud, &receiver, &[]));
        assert_eq!(changed, Some((2, 17., 80., false)));
        assert_eq!(allocations, 0);
        let hit = hud.aimed_space.take();
        assert_eq!(read(&hud, &receiver, &[]), None, "no stale reading");
        hud.aimed_space = hit;
        receiver.space.as_mut().unwrap().latest_mut().unwrap().mount = Some(0);
        assert_eq!(read(&hud, &receiver, &[]), None, "own craft");
        receiver.space.as_mut().unwrap().latest_mut().unwrap().mount = None;
        receiver.space.as_mut().unwrap().latest_mut().unwrap().hulls[0].health = 0.;
        assert_eq!(read(&hud, &receiver, &[]), None, "wreck");
        receiver.space.as_mut().unwrap().latest_mut().unwrap().hulls[0].health = 80.;
        receiver.space.as_mut().unwrap().latest_mut().unwrap().hulls[0].generation += 1;
        assert_eq!(read(&hud, &receiver, &[]), None, "reused slot");

        // A joined client has no local systems in its flight frame. The placed
        // building, not the system's ordinal or a shared icon, identifies it.
        let mut systems = [mission::System {
            name: mission::label("Relay"),
            state: System { placed: Placed::Building(7), team: 1, alive: true,
                health: Some([73., 90.]), shield: Some([5., 10.]), ..Default::default() },
        }];
        hud.aimed_space = Some(SpaceHit::Building(0));
        assert_eq!(read(&hud, &receiver, &systems), None);
        hud.aimed_space = Some(SpaceHit::Building(7));
        assert_eq!(read(&hud, &receiver, &systems), Some((1, 5., 10., true)));
        systems[0].state.shield = Some([0., 10.]);
        assert_eq!(read(&hud, &receiver, &systems), Some((1, 73., 90., false)));
        systems[0].state.health = Some([22., 90.]);
        assert_eq!(read(&hud, &receiver, &systems), Some((1, 22., 90., false)));
        systems[0].state.alive = false;
        assert_eq!(read(&hud, &receiver, &systems), None);
        systems[0].state.alive = true;
        systems[0].state.health = None;
        assert_eq!(read(&hud, &receiver, &systems), None);
    }

    #[test]
    fn space_hover_reads_a_guns_own_record_and_passes_over_a_plain_hull() {
        use crate::local::space::{Counts, Frame, History};
        use crate::online::hud::SpaceHit;
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let mut names = Names::new("", &[], &[], &catalog);
        names.buildings = vec!["Beam Turret".to_owned(), "Hull".to_owned()];
        let mut hud = Hud::test_repair_hud(vec![], vec![], vec![(3000., 0), (999_999., 4)], 0);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        let mut history = History::new(Counts::default());
        history.publish(&mut Frame::reserved(Counts::default()));
        receiver.space = Some(history);
        let mut read = |receiver: &mut Receiver, building: usize, state: f64, health: f64| {
            let mut row = [0.; r::STRIDE];
            (row[r::KIND], row[r::ID], row[r::GENERATION]) = (k::TURRET as f64, 40. + building as f64, 1.);
            (row[r::BUILDING], row[r::TEAM], row[r::STATE], row[r::HEALTH]) = (building as f64, 2., state, health);
            receiver.insert_fact(k::TURRET, row);
            hud.aimed_space = Some(SpaceHit::Building(building));
            let target = space_target(&hud, receiver, &[], &names, &catalog)?;
            let g = target.health?;
            Some((target.team, g.value.current, g.maximum, target.shielded))
        };
        assert_eq!(read(&mut receiver, 0, 1., 3000.), Some((2, 3000., 3000., false)), "undamaged");
        assert_eq!(read(&mut receiver, 0, 1., 450.), Some((2, 450., 3000., false)));
        assert_eq!(read(&mut receiver, 0, 2., 0.), None, "destroyed");
        assert_eq!(read(&mut receiver, 0, 2., 450.), None, "lost with its ship's system");
        assert_eq!(read(&mut receiver, 1, 1., 65_535.), None, "a ship's hull is stronger than its record can say");
    }

    #[test]
    fn radar_shows_a_friendly_vehicle_once_for_its_current_passengers() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        for (id, team) in [(7, 1), (8, 2), (9, 1)] {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::VEHICLE.into();
            row[r::ID] = id.into();
            row[r::GENERATION] = 3.;
            row[r::TEAM] = team.into();
            row[r::HEALTH] = 100.;
            receiver.insert_fact(k::VEHICLE, row);
        }
        for (id, vehicle, generation) in [(1, 7, 3), (2, 7, 3), (3, 8, 3), (4, 9, 2)] {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SOLDIER.into();
            row[r::ID] = id.into();
            row[r::TEAM] = 1.;
            row[r::SEAT_PRESENT] = 1.;
            row[r::SEAT_VEHICLE_ID] = vehicle.into();
            row[r::SEAT_VEHICLE_GENERATION] = generation.into();
            receiver.insert_fact(k::SOLDIER, row);
        }
        assert_eq!(friendly_vehicles(&receiver, 1).map(|row| row[r::ID]).collect::<Vec<_>>(), [7.]);
        assert_eq!(friendly_vehicles(&receiver, 0).count(), 0);
        receiver.own.mount_kind = k::VEHICLE;
        receiver.own.mount = Some((7, 3, 0));
        assert_eq!(friendly_vehicles(&receiver, 1).count(), 0);
    }

    #[test]
    fn unlinked_local_score_keeps_its_team_without_a_body() {
        let local = Some((19, 2));
        assert_eq!(roster_team(19, 0, local), Some(2));
        assert_eq!(roster_team(4, 0, local), None);
        assert_eq!(roster_team(4, 1, local), Some(1));
        assert_eq!(roster_team(19, 0, None), None);
    }

    #[test]
    fn a_published_team_kill_costs_one_on_the_hud_and_boards_offline_and_online() {
        use crate::app::battle::LiveScoreboardPort;
        use bfe_battle_ui::scoreboard::ScoreboardPort;
        use bfe_sim::{
            battle::rules,
            gen::{Character, Store},
            store::{Ref, Strings},
            wire::{
                stagger::Stagger,
                store_capture::Capture,
                store_summaries::{Link, Links, Summaries},
            },
        };

        struct Connection(Option<Ref<Character>>);
        impl Links for Connection {
            fn get(&self, who: Ref<Character>) -> Option<Link> {
                (self.0 == Some(who)).then_some(Link {
                    rtt: 42., has_kind: true, relay: false, has_family: true, family_six: false,
                })
            }
        }
        let mut store = Store { battle: rules::new_battle(Default::default(), 2., 1.), ..Default::default() };
        let pilot = store.character.insert(Character { team: 2., human: true, ..Default::default() });
        let ally = store.character.insert(Character { team: 2., ..Default::default() });
        store.battle.characters.extend([pilot, ally]);
        rules::credit(&mut store, Some(ally), Some(pilot), 1.);
        store.battle.game_over = true;
        let strings = Strings::default();
        let maps = Capture::new(&Default::default(), &strings).unwrap();
        for online in [false, true] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            let mut stage = Stagger::new();
            let link = Connection(online.then_some(pilot));
            let mut summaries = Summaries::default();
            // The first offer staggers the roster and awards over 60 and 300 ticks.
            for tick in [0., 300.] {
                stage.begin();
                summaries.take(tick, 1., &store, &strings, &maps, &link, &mut stage).unwrap();
            }
            for field in stage.world() {
                receiver.roster.receive(field.schema as u32, field.id as u32, &field.payload).unwrap();
            }
            receiver.roster.local = Some(0);
            receiver.own.team = 2;
            let (_, pilot) = receiver.roster.rows().next().expect("published pilot");
            assert_eq!((pilot.kills, pilot.team_kills), (1, 1));
            let hud = score_row(0, pilot, "Pilot", Some((0, 2)), &[(0, -2)]).unwrap();
            assert_eq!((hud.team, hud.kills, hud.score, hud.ping), (2, -1, -2, online.then_some(42)));

            let mut board = LiveScoreboardPort::new(online, "gcw");
            board.inner.family = bfe_family::GameFamily::Swbf2;
            board.sync_published_roster(&receiver, true, &Default::default(), "Pilot");
            let rows = board.roster();
            assert_eq!((rows[0].kills, rows[1].deaths), (-1, 1));
            assert_eq!(board.personal(0).iter().find(|r| r.key == "ifs.stats.kills").unwrap().value, "-1");
            let awards = board.awards();
            assert_eq!((awards[4].winner_slot, awards[4].value), (Some(0), 1)); // Traitor
            assert_eq!(awards[5].winner_slot, None); // Public Enemy
        }
    }

    #[test]
    fn feed_and_board_use_bot_roster_names_and_fall_back_for_locals() {
        let names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(3, "Birch".into()), (9, "Elm".into())].into(),
            heroes: Vec::new(),
            bots: Default::default(), post_lines: Default::default(),
        };
        let bot = mission::Participant { slot: 4, human: false, class: Some(3) };
        let unspawned_bot = mission::Participant { slot: 5, human: false, class: None };
        let respawn = mission::Participant { class: Some(9), ..bot };
        let guest = mission::Participant { human: true, ..bot };
        // Roster bots keep their generated roster name even before spawning.
        assert_eq!(names.name(7, bot, "DX 178"), "DX 178");
        assert_eq!(names.name(7, unspawned_bot, "KL 987"), "KL 987");
        // Local NPCs without a roster name ("LOCAL" or empty) fall back to their class.
        assert_eq!(names.name(7, bot, "LOCAL"), "Birch");
        assert_eq!(names.name(7, respawn, ""), "Elm");
        // Remote humans keep their wire name; local player uses profile.
        assert_eq!(names.name(7, guest, "Guest"), "Guest");
        assert_eq!(names.name(4, guest, "LOCAL"), "Juniper");
    }

    #[test]
    fn a_remote_hero_keeps_the_published_player_name_through_death_and_class_changes() {
        use crate::app::battle::LiveScoreboardPort;
        use bfe_battle_ui::scoreboard::ScoreboardPort;
        let mut names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(3, "Birch".into()), (9, "Warden".into()), (10, "Knight".into())].into(),
            heroes: vec!["Warden".into(), "Knight".into()],
            bots: Default::default(), post_lines: Default::default(),
        };
        // Join mid-round. A connected player is already a hero, with no name history.
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let bytes = [1, 0, 0, 0, 1, 2, 1, 7, 0, 0, 0, 3, 0, 4, 0, 42, 0, 1, 5, b'G', b'u', b'e', b's', b't'];
        receiver.roster.receive(4, 70000, &bytes).unwrap();
        let (slot, row) = receiver.roster.rows().next().unwrap();
        let wire = row.name();
        let mut board = LiveScoreboardPort::new(true, "gcw");
        board.inner.family = bfe_family::GameFamily::Swbf2;
        board.sync_published_roster(&receiver, false, &Default::default(), "Juniper");
        for class in [Some(9), None, Some(10), Some(3)] {
            names.remember(slot, row.human, &wire);
            let actor = mission::Participant { slot, human: row.human, class };
            let label = names.name(7, actor, &wire);
            let score = score_row(slot, row, label, None, &[]).unwrap();
            apply_scores(&mut board.inner, &[score]);
            let players = board.players().unwrap();
            assert_eq!((players[0].name.as_str(), players[0].ping), ("Guest", Some(42)));
            assert_eq!(board.roster()[0].name, "Guest");
            assert_eq!(label, "Guest");
        }
        assert_eq!(names.class(9), Some("Warden"));
    }

    #[test]
    fn only_bots_take_their_hero_name_and_reused_slots_forget_the_previous_bot() {
        let mut names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(3, "Birch".into()), (9, "Warden".into())].into(),
            heroes: vec!["Warden".into()],
            bots: Default::default(), post_lines: Default::default(),
        };
        let bot = |slot, class| mission::Participant { slot, human: false, class: Some(class) };
        names.remember(4, false, "DX 178");
        // The character playing the hero carries his name, which replaces nothing remembered.
        names.remember(4, false, "Warden");
        assert_eq!(names.name(7, bot(4, 9), "Warden"), "Warden");
        // Once it is another class again it shows its own name, whatever the roster still says.
        assert_eq!(names.name(7, bot(4, 3), "Warden"), "DX 178");
        // A bot never seen under its own name shows its class, so the hero is listed once.
        assert_eq!(names.name(7, bot(5, 3), "Warden"), "Birch");
        // Reusing the slot must not resurrect the old bot or another player's name.
        names.remember(4, true, "Guest");
        let guest = mission::Participant { human: true, ..bot(4, 3) };
        assert_eq!(names.name(7, guest, "Warden"), "Warden");
        assert_eq!(names.name(7, bot(4, 3), "Warden"), "Birch");
        // A battle that keeps the bot's own name: the hero's shows while its class is the hero's,
        // its own before and after.
        assert_eq!(names.name(7, bot(6, 9), "DX 211"), "Warden");
        assert_eq!(names.name(7, bot(6, 3), "DX 211"), "DX 211");
        // The local player is himself whatever he plays.
        assert_eq!(names.name(6, bot(6, 9), "DX 211"), "Juniper");
    }

    #[test]
    fn slot_icons_preserve_hudtransforms_and_fall_back_to_geometry_mesh() {
        use bfe_render::hud_model2::{catalog::Catalog, Layout};
        let layout = Layout::read(
            br#"{"file":"1playerhud","entries":[]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[{"name":"TransformNameMesh","values":["w2"],"children":[
                {"name":"EventOutput","values":["player1.weapon2.mesh"]},
                {"name":"NameMesh","values":["all_weap_inf_thermaldetonator","hud_thermaldetonator"]}
            ]}]}"#
                .as_slice(),
        )
        .unwrap();
        let mut catalog = Catalog::default();
        catalog.layout = layout;
        catalog
            .meshes
            .insert("imp_weap_inf_rifle".into(), "mesh.imp_weap_inf_rifle".into());
        catalog.meshes.insert(
            "hud_thermaldetonator".into(),
            "mesh.hud_thermaldetonator".into(),
        );
        let fonts = std::array::from_fn(|_| bfe_render::interface::Font {
            height: 12.,
            glyphs: Default::default(),
            own: None,
        });
        let mut art = super::super::ScreenArt::load(&Catalog::default(), fonts, 1, |_| unreachable!()).unwrap();
        art.insert("mesh.imp_weap_inf_rifle".into(), (10, 128, 55));
        art.insert("mesh.hud_thermaldetonator".into(), (11, 64, 64));

        assert!(art.has_mesh_art(&catalog, "imp_weap_inf_rifle"));
        assert!(art.has_mesh_art(&catalog, "IMP_WEAP_INF_RIFLE"));
        assert!(!art.has_mesh_art(&catalog, "imp_weap_hero_bobarifle"));
        assert_eq!(
            catalog
                .layout
                .mesh("player1.weapon2.mesh", "all_weap_inf_thermaldetonator"),
            "hud_thermaldetonator"
        );
        assert!(art.has_mesh_art(&catalog, "hud_thermaldetonator"));
    }

    fn loadout(rounds: f64, display_refire: bool) -> Loadout {
        Loadout {
            name: crate::local::mission_view::label("Particle Cannon"),
            base: crate::local::mission_view::label("cannon"),
            icon: crate::local::mission_view::label("dial_icon"),
            icon_fallback: Default::default(),
            reticle: Default::default(),
            power: false,
            rounds,
            max_pressed: 0.,
            display_refire,
            gauges: bfe_sim::units::infantry::screen::GaugeNumbers {
                heat_per_shot: f64::NAN,
                heat_threshold: f64::NAN,
                reload_time: f64::NAN,
                shot_delay: f64::NAN,
            },
        }
    }

    #[test]
    fn recon_charts_and_reticle_use_the_piloted_body_with_no_infantry_interpolation() {
        let droid = ReconHud {
            remote: (3, 1, 5), position: [128., -64.], yaw: 1.25,
            health: 20., max_health: 40., weapons: [None; 2],
        };
        let guns = [Some(Loadout { reticle: mission::label("probe"), ..loadout(0., false) }), None];
        let body = recon_body(&droid, &guns, Role::Trooper, MapProjection::default());
        for fraction in [0., 0.5, 1.] {
            assert_eq!(body.map.map(|s| s.at(fraction)), [0.75, 0.375]);
            assert_eq!(body.yaw.at(fraction), 1.25);
            assert_eq!(body.health.fill(fraction), 0.5);
        }
        assert_eq!(body.reticle, "probe");
        assert_ne!(body.subject, Subject { id: 3, generation: 1 });
        assert!(body.slots.iter().all(Option::is_none));
    }

    #[test]
    fn rapid_heat_guns_keep_their_heat_without_flashing_the_enhanced_refire_ring() {
        let gun = loadout(0., true);
        let shot = SeatWeapon {
            definition: 1, clip: 1., reserve: f64::INFINITY, bottomless: true,
            heats: true, heat: 0.125, overheated: false, wait: 0.15, shot_delay: 0.15,
            reload_left: 0., reload_time: 0., charging: false, charge: 0.,
        };
        for (wait, heat, fraction) in [(0.15, 0.125, 1.), (0.075, 0.09, 0.5), (0.15, 0.175, 1.)] {
            let state = SeatWeapon { wait, heat, ..shot };
            let classic = seat_slot(&gun, state, 0, false);
            assert_eq!(classic.refire.unwrap().value.current, fraction);
            let enhanced = seat_slot(&gun, state, 0, true);
            assert!(enhanced.clip.is_none() && enhanced.rounds.is_none());
            assert_eq!(enhanced.heat.unwrap().value.current, heat as f32);
            assert!(enhanced.refire.is_none());
        }
        for state in [
            SeatWeapon { overheated: true, ..shot },
            SeatWeapon { reload_left: 0.3, reload_time: 0.6, ..shot },
            SeatWeapon { shot_delay: 0.45, ..shot },
        ] {
            assert!(seat_slot(&gun, state, 0, true).refire.is_some());
        }
    }

    #[test]
    fn seat_slot_respects_infinite_reserve_clip_ring_and_display_refire() {
        let base_weapon = SeatWeapon {
            definition: 10,
            clip: 1.0,
            reserve: f64::INFINITY,
            bottomless: false,
            heats: false,
            heat: 0.0,
            overheated: false,
            wait: 1.5,
            shot_delay: 3.0,
            reload_left: 0.0,
            reload_time: 0.0,
            charging: false,
            charge: 0.0,
        };
        // Infinite reserve shows infinity disc (rounds = None), keeps clip ring, and obeys DisplayRefire.
        let chin_loadout = loadout(2.0, true);
        let chin = seat_slot(&chin_loadout, base_weapon, 100, true);
        assert_eq!(chin.rounds, None);
        assert!(chin.clip.is_some());
        assert!((chin.refire.unwrap().value.current - 0.5).abs() < 1e-6);
        // DisplayRefire=0 suppresses refire ring on rapid heat cannons unless overheated.
        let laser_loadout = loadout(0.0, false);
        let laser = seat_slot(
            &laser_loadout,
            SeatWeapon { heats: true, heat: 0.4, bottomless: true, ..base_weapon },
            100,
            true,
        );
        assert_eq!(laser.rounds, None);
        assert!(laser.heat.is_some());
        assert!(laser.refire.is_none());
        let hot = seat_slot(
            &laser_loadout,
            SeatWeapon { heats: true, heat: 0.9, overheated: true, bottomless: true, ..base_weapon },
            100,
            true,
        );
        assert!(hot.overheated && hot.refire.is_some());
        // The anti-air cannon (two rounds a clip, no heat, endless reserve): the
        // ticks follow the clip round by round, full before the salvo's first
        // round, half with one round left, and the refire ring counts its delay.
        let aa_loadout = loadout(2.0, true);
        let aa = |clip: f64, wait: f64| seat_slot(&aa_loadout, SeatWeapon { clip, wait, shot_delay: 4.0, ..base_weapon }, 100, true);
        assert_eq!(aa(1.0, 0.0).clip.map(|g| g.value.current), Some(1.0), "full clip before the left round");
        assert_eq!(aa(0.5, 0.0).clip.map(|g| g.value.current), Some(0.5), "half with one round left");
        assert_eq!(aa(0.0, 4.0).clip.map(|g| g.value.current), Some(0.0), "spent clip");
        assert_eq!(aa(1.0, 2.0).refire.map(|g| g.value.current), Some(0.5), "halfway through the four seconds");
        assert!(aa(0.5, 0.0).heat.is_none(), "the cannon has no heat bar");
        assert_eq!(aa(0.5, 0.0).rounds, None, "its endless reserve shows the unlimited disc");
    }

    #[test]
    fn a_weapon_in_hand_has_its_name_in_the_chosen_language() {
        use crate::local::mission_view::label;
        let test = concat!(module_path!(), "::a_weapon_in_hand_has_its_name_in_the_chosen_language");
        crate::app::text_language::in_language("pt", test, || {
            for name in ["Thermal Detonator", "Blaster Rifle"] {
                let slot = mission::Slot {
                    id: 1, name: label(name), base: label("grenade"), power: false, icon: label(""), icon_fallback: label(""),
                    reticle: label(""), rounds: None, reserve: None, charge: None, changed: 0, ready: None, clip: None,
                    heat: None, overheated: false, refire: None,
                };
                let Caption::Literal(shown) = weapon_name(&slot) else { panic!("a name, not a key") };
                assert_eq!(Some(shown), bfe_render::hud_model2::language::active().lookup(name));
                assert_ne!(shown, name);
            }
        });
    }

    #[test]
    fn own_kills_only_hides_bot_ai_hero_and_other_human_kills_while_keeping_own_and_notices() {
        let names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(1, "Trooper".into()), (2, "Droid".into()), (9, "Obi-Wan".into()), (10, "Maul".into())].into(),
            heroes: vec!["Obi-Wan".into(), "Maul".into()],
            bots: Default::default(), post_lines: Default::default(),
        };
        let me = mission::Participant { slot: 0, human: true, class: Some(1) };
        let me_hero = mission::Participant { slot: 0, human: true, class: Some(9) };
        let bot_a = mission::Participant { slot: 1, human: false, class: Some(1) };
        let bot_b = mission::Participant { slot: 2, human: false, class: Some(2) };
        let ai_hero = mission::Participant { slot: 3, human: false, class: Some(10) };
        let guest = mission::Participant { slot: 4, human: true, class: Some(1) };
        let wire_name = |slot: usize| match slot {
            0 => "LOCAL",
            1 => "CT 101",
            2 => "B1 202",
            3 => "Maul",
            4 => "Guest",
            _ => "",
        };
        let resolve = |actor: mission::Participant| names.name(0, actor, wire_name(actor.slot));
        let notice = |seq: u32, value: mission::Notice| mission::NoticeAt {
            sequence: seq,
            until: 400 + seq,
            value,
        };
        let notices = vec![
            // 1: Mission / objective notice (always visible)
            notice(1, mission::Notice::message(None, "mission.objective")),
            // 2: Ordinary bot kills ordinary bot (hidden when own_kills_only)
            notice(2, mission::Notice::Kill { killer: Some(bot_a), victim: bot_b, weapon: mission::label("") }),
            // 3: AI hero kills ordinary bot (hidden when own_kills_only)
            notice(3, mission::Notice::Kill { killer: Some(ai_hero), victim: bot_a, weapon: mission::label("") }),
            // 4: Ordinary bot kills AI hero (hidden when own_kills_only)
            notice(4, mission::Notice::Kill { killer: Some(bot_a), victim: ai_hero, weapon: mission::label("") }),
            // 5: Another human player kills a bot online (hidden when own_kills_only)
            notice(5, mission::Notice::Kill { killer: Some(guest), victim: bot_b, weapon: mission::label("") }),
            // 6: Local player kills bot (foot, vehicle, turret or mine)
            notice(6, mission::Notice::Kill { killer: Some(me), victim: bot_b, weapon: mission::label("") }),
            // 7: Local player kills bot while playing as hero
            notice(7, mission::Notice::Kill { killer: Some(me_hero), victim: bot_b, weapon: mission::label("") }),
            // 8: Local player killed by AI hero
            notice(8, mission::Notice::Kill { killer: Some(ai_hero), victim: me, weapon: mission::label("") }),
            // 9: Local player suicide
            notice(9, mission::Notice::Kill { killer: Some(me), victim: me, weapon: mission::label("") }),
            // 10: Local player death by scenery (no killer)
            notice(10, mission::Notice::Kill { killer: None, victim: me, weapon: mission::label("") }),
            // 11: Local player killed by unmanned auto-turret
            notice(11, mission::Notice::Kill { killer: None, victim: me, weapon: mission::unmanned_gun_label(Some("cis_bldg_turret")) }),
            // 12: Bot suicide / scenery death (hidden when own_kills_only)
            notice(12, mission::Notice::Kill { killer: None, victim: bot_b, weapon: mission::label("") }),
        ];
        let chat = [ChatMessage {
            system: None,
            channel: ChatChannel::Global,
            name: "Guest".into(),
            text: "Hello".into(),
            time: 0.,
            tick: Some(120),
        }];

        // Default (ALL): every kill, mission notice and chat line appears.
        let mut all = collect_notice_events(&notices, Some(0), false, resolve);
        list_chat(&mut all, &chat);
        let all_seqs: Vec<u32> = all.iter().filter(|e| !matches!(e.message, Message::Chat { .. })).map(|e| e.sequence).collect();
        assert_eq!(all_seqs, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        assert!(all.iter().any(|e| matches!(e.message, Message::Chat { text: "Hello", .. })));

        // Filtered (MY KILLS AND DEATHS): only mission notice, chat, and local player's own kills/deaths appear.
        let mut own = collect_notice_events(&notices, Some(0), true, resolve);
        list_chat(&mut own, &chat);
        let own_seqs: Vec<u32> = own.iter().filter(|e| !matches!(e.message, Message::Chat { .. })).map(|e| e.sequence).collect();
        assert_eq!(own_seqs, vec![1, 6, 7, 8, 9, 10, 11]);
        assert!(own.iter().any(|e| matches!(e.message, Message::Chat { text: "Hello", .. })));

        // Switching back to ALL on the same observation restores recent bot and AI hero kills at once.
        let restored = collect_notice_events(&notices, Some(0), false, resolve);
        let restored_seqs: Vec<u32> = restored.iter().map(|e| e.sequence).collect();
        assert_eq!(restored_seqs, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Spectator (no local slot): hides all kills when own_kills_only is on, keeps notices and chat.
        let spec = collect_notice_events(&notices, None, true, resolve);
        let spec_seqs: Vec<u32> = spec.iter().map(|e| e.sequence).collect();
        assert_eq!(spec_seqs, vec![1]);
    }

    #[test]
    fn friendly_vehicle_contacts_turn_with_their_hull_heading_on_both_maps() {
        use bfe_battle_ui::OwnedUiSurface;
        use bfe_render::hud_model2::{catalog::Catalog, Layout};
        use std::f32::consts::{FRAC_PI_2, PI};

        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(
            br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[
              {"name":"position","values":[230,170]},
              {"name":"PositionLarge","values":[0.3125,0.5,0,"Viewport"]},
              {"name":"BackdropLarge","values":["BackdropLarge"],"children":[{"name":"MASK","values":["disc"]}]},
              {"name":"NorthLarge","values":["NorthLarge"],"children":[{"name":"position","values":[0,-240]},{"name":"Bitmap","values":["north"]}]},
              {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0.12,0.14,0.62,0.64]}]},
              {"name":"PlayerFOVSmall","values":["PlayerFOVSmall"],"children":[{"name":"Mesh","values":["beam"]}]},
              {"name":"PlayerDirectionSmall","values":["PlayerDirectionSmall"],"children":[{"name":"Mesh","values":["pointer"]}]},
              {"name":"NorthSmall","values":["NorthSmall"],"children":[{"name":"position","values":[0,-83]},{"name":"Bitmap","values":["north"]}]}
            ]}]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
        )
        .unwrap();
        let mut screens = Screens::new(catalog);
        let mut surface = OwnedUiSurface::default();
        for (id, key) in ["paper", "disc", "beam", "pointer", "north", "turret_icon"].iter().enumerate() {
            surface.textures.insert((*key).into(), 800 + id as u32);
        }

        let vehicle_forward = |surface: &OwnedUiSurface| -> [f32; 2] {
            let draw = surface
                .batch
                .draws
                .iter()
                .find(|d| d.texture == 805)
                .expect("vehicle contact quad");
            let q = draw.first / 6;
            let corner = |c: usize| -> [f32; 2] {
                let i = (q * 4 + c) * 3;
                [512. + surface.batch.position[i], 384. - surface.batch.position[i + 1]]
            };
            let top = corner(0);
            let bottom = corner(1);
            std::array::from_fn(|i| (top[i] - bottom[i]) / 10.)
        };

        let mut hud = Hud::empty_for_test();
        hud.set_map_icon_for_test(4, "turret_icon", 1.0);
        // Under his reticle and marked: a local of a team of its own that the mission allies with his.
        hud.set_shielded_ally_for_test(3);
        let names = Names {
            profile: "Pilot".into(),
            buildings: Vec::new(),
            classes: Default::default(),
            heroes: Vec::new(),
            bots: Default::default(), post_lines: Default::default(),
        };
        let labels = ["Republic".to_owned(), "CIS".to_owned()];

        for (vehicle_yaw, large_forward) in [
            (PI, [0.0_f32, -1.0]),
            (FRAC_PI_2, [1.0, 0.0]),
            (0.0, [0.0, 1.0]),
            (-FRAC_PI_2, [-1.0, 0.0]),
            (0.75, [0.75_f32.sin(), 0.75_f32.cos()]),
        ] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.own.alive = true;
            receiver.own.id = 1.;
            receiver.own.team = 1;

            let mut vehicle = [0.; r::STRIDE];
            vehicle[r::KIND] = k::VEHICLE.into();
            vehicle[r::ID] = 7.;
            vehicle[r::GENERATION] = 3.;
            vehicle[r::TEAM] = 1.;
            vehicle[r::CLASS_ID] = 4.;
            vehicle[r::HEALTH] = 500.;
            vehicle[r::POSITION] = 64.;
            // Ground vehicle records leave r::YAW at 0 and publish a full 3D quaternion.
            vehicle[r::YAW] = 0.;
            let mut q = three::Quaternion::default();
            q.set_from_euler(&three::Euler::new(0.14, f64::from(vehicle_yaw), -0.09, three::EulerOrder::YXZ));
            vehicle[r::QUATERNION] = q.x;
            vehicle[r::QUATERNION + 1] = q.y;
            vehicle[r::QUATERNION + 2] = q.z;
            vehicle[r::QUATERNION + 3] = q.w;
            receiver.insert_fact(k::VEHICLE, vehicle);

            let mut crew = [0.; r::STRIDE];
            crew[r::KIND] = k::SOLDIER.into();
            crew[r::ID] = 2.;
            crew[r::GENERATION] = 1.;
            crew[r::TEAM] = 1.;
            crew[r::SEAT_PRESENT] = 1.;
            crew[r::SEAT_VEHICLE_ID] = 7.;
            crew[r::SEAT_VEHICLE_GENERATION] = 3.;
            receiver.insert_fact(k::SOLDIER, crew);
            // A network battle: his health is of his newest correction, not of the battle's clock.
            receiver.own.tick = 40.;
            let team = |name: &str| bfe_sim::wire::mission::Team { name: name.into(), icons: Vec::new(), classes: Vec::new() };
            let roster = bfe_sim::wire::mission::Roster { teams: [team("rep"), team("cis")] };
            receiver.mission = Some(Box::new(crate::online::mission::Mission::new(&roster, |_| None)));

            for (large, viewer_yaw, expected_forward) in [
                (true, FRAC_PI_2, large_forward),
                (false, PI, large_forward),
                (false, FRAC_PI_2, [large_forward[1], -large_forward[0]]),
            ] {
                if screens.map_expanded() != large {
                    screens.toggle_map();
                }
                let obs = Observation {
                    admission: std::sync::Arc::new(mission::Admission { teams: Default::default() }),
                    tick: 43,
                    score: bfe_sim::battle::script::MissionScore {
                        script_tick: 1,
                        teams: [0, 0],
                        target: None,
                        outcome: None,
                        over: false,
                        game_over: false,
                        finished: false,
                        faulted: false,
                    },
                    show_points: [false; 2],
                    reinforcements: [None; 2],
                    map_hidden: false,
                    posts_hidden: false,
                    wave: None,
                    choose_team: false,
                    deploy_ready: false,
                    deploying: false,
                    class_room: Default::default(),
                    specialists: Default::default(),
                    timer: None,
                    end_timer: None,
                    bodies: vec![mission::Body {
                        life: bfe_sim::units::infantry::contact::LifeId { slot: 1, slab: 0, generation: 1 },
                        team: 1,
                        human: true,
                        alive: true,
                        awarded: false,
                        before: mission::Pose { position: [0., 0.], yaw: viewer_yaw, health: 100., energy: 100. },
                        now: mission::Pose { position: [0., 0.], yaw: viewer_yaw, health: 100., energy: 100. },
                        max_health: 100.,
                        max_energy: 100.,
                        exhausted: false,
                        guarding: false,
                    }],
                    name_points: Vec::new(),
                    roster: Vec::new(),
                    local_character: Some((0, 1)),
                    leaving: false,
                    locked: None,
                    hit_marker: None,
                    hurt_at: None,
                    slots: [None, None],
                    personal: Vec::new(),
                    tallies: Vec::new(),
                    objectives: Vec::new(),
                    systems: Vec::new(),
                    ships: Default::default(),
                    notices: Vec::new(),
                    flags: Vec::new(),
                    markers: Vec::new(),
                    hero_offers: Vec::new(),
                    enterable_mount: None,
                };
                observed(
                    &obs,
                    &receiver,
                    &hud,
                    false,
                    MapProjection::default(),
                    Mode::Other,
                    "map",
                    "paper",
                    large,
                    &labels,
                    &names,
                    ["", ""],
                    None,
                    None,
                    &[],
                    &[],
                    super::super::ground::Seated::default(),
                    false,
                    false,
                    &[],
                    None,
                    0.,
                    |_, _| false,
                    |view| {
                        assert_eq!((view.tick, view.health_tick), (43, Some(40)));
                        for target in [view.target, view.locked].map(Option::unwrap) {
                            assert_eq!((target.team, target.relation, target.shielded), (3, AimRelation::Friendly, true));
                            assert_eq!(target.health.map(|h| h.fill(0.)), Some(0.5));
                        }
                        let contact = view
                            .contacts
                            .iter()
                            .find(|c| c.subject == Subject { id: 7, generation: 3 })
                            .expect("friendly vehicle contact");
                        assert_eq!(contact.icon, "turret_icon");
                        let yaw = contact.yaw.expect("friendly vehicle contact should carry hull yaw");
                        let delta = (yaw.current - vehicle_yaw + PI).rem_euclid(2. * PI) - PI;
                        assert!(delta.abs() < 1e-4, "vehicle yaw {vehicle_yaw}: got {}", yaw.current);

                        surface.batch.begin();
                        screens.draw(&mut surface, view, [1024., 768.], 0.);
                        let actual = vehicle_forward(&surface);
                        assert!(
                            (actual[0] - expected_forward[0]).abs() < 0.002
                                && (actual[1] - expected_forward[1]).abs() < 0.002,
                            "large={large} viewer={viewer_yaw} vehicle={vehicle_yaw}: got {actual:?}, expected {expected_forward:?}"
                        );
                    },
                );
            }
        }
    }
}
