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
use bfe_sim::wire::mission::NOTICE_TICKS;
use smallvec::SmallVec;

pub(super) struct Names {
    profile: String,
    classes: std::collections::BTreeMap<u16, String>,
    buildings: Vec<String>,
    /// The localized names of the hero classes. The battle's roster gives a character its hero's
    /// name with the class and leaves the name on it once the character is no longer that hero.
    heroes: Vec<String>,
    /// Each roster place's last name that was no hero's, and whether a person held the place.
    own: std::collections::BTreeMap<usize, (bool, String)>,
}

impl Names {
    pub(super) fn new(
        profile: &str,
        classes: &[crate::online::hud::HudClassMeta],
        buildings: &[(String, u8)],
        catalog: &bfe_render::hud_model2::catalog::Catalog,
    ) -> Self {
        let localized = |c: &crate::online::hud::HudClassMeta| {
            let key = format!("entity.{}", c.class_name.replacen('_', ".", 1));
            catalog.localized(&key).unwrap_or(&c.display_name).to_owned()
        };
        let heroes = classes.iter().filter(|c| c.class_name.contains("_hero_")).map(localized).collect();
        let classes = classes.iter()
            .filter_map(|c| Some((u16::try_from(c.registry_id).ok()?, localized(c))))
            .collect();
        let buildings = buildings.iter().map(|(class, _)| {
            let key = format!("entity.{}", class.replacen('_', ".", 1));
            catalog.localized(&key).unwrap_or_default().to_owned()
        }).collect();
        Self { profile: profile.to_owned(), classes, buildings, heroes, own: Default::default() }
    }

    /// Notes the name a roster place carries while it is not a hero's.
    pub(super) fn remember(&mut self, slot: usize, human: bool, wire: &str) {
        let wire = wire.trim();
        if wire.is_empty() || wire == "LOCAL" || self.heroes.iter().any(|hero| hero == wire) {
            return;
        }
        if self.own.get(&slot).is_none_or(|(held, name)| *held != human || name != wire) {
            self.own.insert(slot, (human, wire.to_owned()));
        }
    }

    /// The localized name of the class with this registry id.
    pub(super) fn class(&self, id: u16) -> Option<&str> {
        self.classes.get(&id).map(String::as_str)
    }

    fn name<'a>(&'a self, local: u32, actor: mission::Participant, wire: &'a str) -> &'a str {
        if Some(local) == u32::try_from(actor.slot).ok() && !self.profile.is_empty() {
            &self.profile
        } else {
            let wire = wire.trim();
            let class = actor.class.and_then(|id| self.class(id));
            // A hero's name belongs to whoever plays him now. The battle keeps each character's own
            // name and the class says who is the hero; a server that still renames its heroes gets
            // the same: a character of another class shows its own name again, or, for a bot never
            // seen under it, its class as an unnamed bot does.
            if let Some(hero) = class.filter(|class| self.heroes.iter().any(|hero| hero == class)) {
                return hero;
            }
            let stale = class.is_some_and(|class| class != wire) && self.heroes.iter().any(|hero| hero == wire);
            if stale {
                match self.own.get(&actor.slot) {
                    Some((held, own)) if *held == actor.human => own,
                    _ if actor.human => wire,
                    _ => class.unwrap_or(wire),
                }
            } else if !wire.is_empty() && (actor.human || wire != "LOCAL") {
                wire
            } else {
                class.unwrap_or("")
            }
        }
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
fn subject(row: &mission::Body) -> Subject {
    Subject {
        id: row.life.slot,
        generation: row.life.generation,
    }
}

/// The distance to which the game draws a name whole (metres; the program's 20).
const NAME_NEAR: f64 = 20.;

/// Where a point of the battle is on the window (0 to 1 across and down) and how far it is from
/// the camera; none behind the camera or off the picture, where the game draws no name.
fn name_point(camera: &crate::scene::View, [x, y, z]: [f32; 3]) -> Option<([f32; 2], f64)> {
    use three::{Matrix4, Vector3};
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(&camera.values[16..32]);
    let mut p = Vector3::new(f64::from(x), f64::from(y), f64::from(z));
    p.apply_matrix4(&m);
    if p.z >= 0. {
        return None;
    }
    let distance = (p.x * p.x + p.y * p.y + p.z * p.z).sqrt();
    m.elements.copy_from_slice(&camera.values[..16]);
    p.apply_matrix4(&m);
    let inside = |v: f64| (-1.0..=1.0).contains(&v);
    (inside(p.x) && inside(p.y) && inside(p.z)).then(|| ([((1. + p.x) * 0.5) as f32, ((1. - p.y) * 0.5) as f32], distance))
}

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
    Some(EndShow { won, age })
}

fn audience(team: Option<i32>) -> Audience {
    team.filter(|t| *t > 0)
        .map_or(Audience::All, |t| Audience::Team(t as u8))
}

fn roster_team(slot: usize, published: u8, local: Option<(usize, u8)>) -> Option<u8> {
    let team = local.filter(|(player, _)| *player == slot).map_or(published, |(_, t)| t);
    matches!(team, 1 | 2).then_some(team)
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

/// Adds the chat lines to the message list with the kill messages and notices, in the order
/// they joined it: the 2005 game keeps one list for all of them.
fn list_chat<'a>(events: &mut SmallVec<[Event<'a>; LISTED]>, chat: &'a [ChatMessage]) {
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
    seated: super::ground::Seated,
    stats_due: bool,
    chat: &[ChatMessage],
    mut eyes: Option<(&mut crate::graphics::eye_hud::Frame, f32)>,
    consume: impl FnOnce(&BattleView<'_>) -> R,
) -> R {
    let own = &hud.own_summary;
    let team = if receiver.own.team != 0 {
        receiver.own.team
    } else {
        own.team
    };
    let local = observed.local_character.or_else(|| receiver.roster.local.map(|slot| (slot, team)));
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
                        name: Caption::Literal(s.name.as_str()),
                        icon: slot_icons[i],
                        rounds: s.rounds,
                        reserve: s.reserve,
                        ready_at: s.ready,
                        changed_at: Some(s.changed),
                        charge: s.charge.map(|p| gauge(p, p, 1.)),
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
        .filter(|b| !hide_map && b.alive && !b.human && b.team == team)
        .map(|b| Contact {
            post_number: None,
            subject: subject(b),
            team: b.team,
            map: point(projection, b.before.position, b.now.position),
            icon: "",
        })
        // The mission's command posts ride the same list, under their own icon name.
        .chain(
            hud.post_meta
                .iter()
                .filter(|m| m.active && !hide_map && !observed.posts_hidden)
                .map(|m| {
                    let at = [m.position[0] as f32, m.position[2] as f32];
                    Contact {
                        post_number: m.map_number,
                        subject: Subject { id: m.id as u32, generation: 0 },
                        team: m.team,
                        map: point(projection, at, at),
                        icon: POST_CONTACT,
                    }
                }),
        )
        .collect();
    // Capture the Flag: each flag where it lies or rides, its class's small-map picture
    // left out while the small map is off.
    let flags: SmallVec<[_; 4]> = observed
        .flags()
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let at = [g.position[0] as f32, g.position[2] as f32];
            let anchor = flag_anchors.get(i).copied().unwrap_or_else(|| {
                let lift = if g.carrier.is_some() { 2.35 } else { 0.95 };
                [g.position[0] as f32, (g.position[1] + lift) as f32, g.position[2] as f32]
            });
            let projected = match eyes.as_mut() {
                Some((frame, _)) => frame.flag(anchor),
                None => camera.and_then(|cam| name_point(cam, anchor)),
            };
            Flag {
                team: g.team,
                map: point(projection, at, at),
                carrier_team: g.carrier.map(|(_, team)| team),
                carried_by_player: g.carrier.is_some_and(|(slot, _)| local.is_some_and(|(own, _)| own == slot)),
                dropped: g.dropped,
                icon: if hide_map { "" } else { g.map_icon.as_deref().unwrap_or("") },
                icon_scale: g.map_scale.unwrap_or(1.) as f32,
                screen: projected.map(|(xy, _)| xy),
                screen_distance: projected.map_or(0.0, |(_, dist)| dist as f32),
                home_in: g.home_in.map(|secs| secs as f32),
            }
        })
        .collect();
    // The mission script's markers this team sees (team 0: every team).
    let markers: SmallVec<[_; 8]> = observed
        .markers()
        .iter()
        .filter(|m| !hide_map && (m.team == 0 || m.team == i32::from(team)))
        .map(|m| {
            let at = [m.position[0] as f32, m.position[2] as f32];
            Marker { map: point(projection, at, at), icon: &m.icon, size: m.size as f32, color: named_color(&m.color) }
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
    let systems: SmallVec<[System<'_>; 8]> = observed
        .systems
        .iter()
        .filter(|s| s.state.marker)
        .map(|s| {
            let [health, most] = s.state.health.unwrap_or([f32::from(s.state.alive), 1.]);
            System {
                subject: Subject { id: s.state.index.into(), generation: 0 },
                team: s.state.team,
                name: Caption::Literal(s.name.as_str()),
                icon: "",
                hull: gauge(health, health, most),
                shield: s.state.shield.map(|[charge, capacity]| gauge(charge, charge, capacity)),
                destroyed: !s.state.alive,
                // Where the mission puts the mark on its ship picture, as replicated.
                hud: s.state.hud.unwrap_or([0.; 2]),
                marker: s.state.marker,
                ship: "",
                shield_art: "",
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
        .filter_map(|(i, r, name)| Some(ScoreRow {
            player: *i as u32,
            team: roster_team(*i, r.team, local)?,
            name: names.name(player, observed.roster.get(*i).copied().flatten()
                .unwrap_or(mission::Participant { slot: *i, human: r.human, class: None }), name),
            score: observed
                .personal
                .iter()
                .find(|(id, _)| id == i)
                .map_or(0, |(_, p)| *p),
            kills: r.kills.into(),
            deaths: r.deaths.into(),
            assists: 0,
            ping: r.ping,
        }))
        .collect();
    scores.sort_unstable_by(|a, b| compare_score_rows(a, b, player));
    let name = |actor: mission::Participant| {
        let wire = rows.get(actor.slot).map_or("", |r| r.2.as_ref());
        names.name(player, actor, wire)
    };
    // Command posts changing hands, in the language's own words with the team's
    // name and the post's ("CIS captured the Medical Bay").
    let post_lines: SmallVec<[(u32, u32, String); 8]> = hud
        .post_changes
        .iter()
        .map(|change| {
            let team = usize::from(change.team).checked_sub(1).and_then(|i| team_labels.get(i)).map_or("", String::as_str);
            (change.sequence, change.tick, crate::online::hud::post_change_line(&hud.strings, change, team))
        })
        .collect();
    let mut events: SmallVec<[_; LISTED]> = observed
        .notices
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
                    let victim = name(*victim);
                    let killer = killer.map(name).unwrap_or("");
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
        .collect();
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
    let target = (phase == Phase::Playing && body.is_some() && recon.is_none())
        .then_some(observed.locked)
        .flatten()
        .map(|l| {
            let label = l
                .participant
                .map(name)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    l.class
                        .and_then(|id| names.classes.get(&id))
                        .map(String::as_str)
                })
                .unwrap_or("");
            let current = camera.and_then(|c| super::flight::bracket(c, l.now.center, l.now.radius));
            let previous =
                camera.and_then(|c| super::flight::bracket(c, l.before.center, l.before.radius));
            Target {
                subject: Subject {
                    id: l.life.slot,
                    generation: l.life.generation,
                },
                team: l.team,
                name: Caption::Literal(label),
                health: Some(gauge(l.before.health, l.now.health, l.max_health)),
                lock: Lock::Locked,
                progress: Gauge::default(),
                bracket: current.map(|c| {
                    std::array::from_fn(|i| Sample {
                        previous: previous.unwrap_or(c)[i],
                        current: c[i],
                    })
                }),
                shielded: false,
                fading: None,
            }
        })
        .or_else(|| {
            // On foot, or in a ground hull's seat (the 2005 game names what its reticle is on).
            if phase != Phase::Playing || (body.is_none() && !in_hull) {
                return None;
            }
            let h = hud.hover_target?;
            if h.relation == 4. {
                return None;
            }
            let label = if h.kind == bfe_presentation::network_layout::net_kind::TURRET {
                names.buildings.get(h.source).map(String::as_str)
            } else {
                u16::try_from(h.source).ok().and_then(|id| names.class(id))
            }.unwrap_or("");
            let health = hud.target_max_health(h.kind, h.source)
                .map(|max| gauge(h.health as f32, h.health as f32, max as f32));
            Some(Target {
                subject: Subject {
                    id: h.key.0,
                    generation: h.key.1,
                },
                team: h.team,
                name: Caption::Literal(label),
                health,
                lock: Lock::None,
                progress: Gauge::default(),
                bracket: None,
                shielded: false,
                fading: None,
            })
        })
        .or_else(|| {
            if phase != Phase::Playing {
                return None;
            }
            let building = hud.aimed_building?;
            let label = names.buildings.get(building).filter(|name| !name.is_empty())?;
            let shown = hud.building_target(receiver.space.as_ref()?.latest()?, building)?;
            Some(Target {
                subject: Subject { id: shown.id, generation: 0 },
                team: shown.team,
                name: Caption::Literal(label),
                health: Some(gauge(shown.value, shown.value, shown.maximum)),
                lock: Lock::None,
                progress: Gauge::default(),
                bracket: None,
                shielded: shown.shielded,
                fading: None,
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
        scope: hud.active_scope(),
    };
    // Show Player Names, the 2005 game's rule (online only, while the host has it on): every other
    // player's soldier on the viewer's team, and the one on the other team the viewer's reticle is
    // on, by name over the soldier, faded by its distance from the camera; none in Instant Action.
    let aimed = target.as_ref().map(|t| (t.subject.id, t.subject.generation));
    let tags: SmallVec<[NameTag<'_>; 16]> = match camera.filter(|_| receiver.welcomed && receiver.show_names && phase == Phase::Playing) {
        None => SmallVec::new(),
        Some(camera) => observed
            .name_points
            .iter()
            .filter(|b| b.character as u32 != player)
            .filter(|b| b.team == team || aimed == Some((b.life.slot, b.life.generation)))
            .filter_map(|b| {
                let who = observed.roster.get(b.character).copied().flatten().filter(|p| p.human)?;
                let label = name(who);
                let (at, alpha) = match eyes.as_mut() {
                    Some((frame, _)) => {
                        let alpha = name_alpha(frame.distance(b.head), NAME_NEAR);
                        if label.is_empty() || alpha <= 0. {
                            return None;
                        }
                        (frame.name(b.head)?, alpha)
                    }
                    None => {
                        let (at, distance) = name_point(camera, b.head)?;
                        (at, name_alpha(distance, NAME_NEAR))
                    }
                };
                (!label.is_empty() && alpha > 0.).then_some(NameTag { name: label, at, friendly: b.team == team, alpha })
            })
            .collect(),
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
            map_pose: Some(MapPose { map: point(projection, at, at), yaw: Sample::steady(g.yaw as f32) }),
            hull: gauge(g.health as f32, g.health as f32, 1.),
            speed: Gauge::default(),
            boost: g.boost.map(|v| gauge(v as f32, v as f32, 1.)),
            slots: std::array::from_fn(|channel| {
                let loadout = loadouts[channel].as_ref()?;
                Some(seat_slot(loadout, g.weapons[channel]?, seated.seated_at))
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
        hurt_at: observed.hurt_at.filter(|_| recon.is_none()),
        vehicle,
        aim,
        target,
        contacts: &contacts,
        systems: &systems,
        objectives: &objectives,
        timers: timer.as_slice(),
        events: &events,
        scores: &scores,
        leaving: observed.leaving,
        flags: &flags,
        markers: &markers,
        hero_offer,
        names: &tags,
        enter_prompt,
        capture,
        tooltip: None,
        jet,
    };
    let mounted = cockpit.filter(|_| phase == Phase::Playing);
    let mut shown = mounted.map_or(view, |c| c.view(view));
    if let (Some((frame, fraction)), Some(target)) = (eyes, shown.target.as_mut()) {
        let bounds = mounted.and_then(|c| c.bounds.map(|b| (b, c.fraction))).or_else(|| {
            let l = observed.locked.filter(|l| {
                target.lock == Lock::Locked && (l.life.slot, l.life.generation) == (target.subject.id, target.subject.generation)
            })?;
            Some(([(l.before.center, l.before.radius), (l.now.center, l.now.radius)], fraction))
        });
        if let Some((bounds, f)) = bounds {
            target.bracket = frame.target(bounds, f).map(|r| r.map(Sample::steady));
        }
    }
    consume(&shown)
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
            let mut slot = seat_slot(guns[i].as_ref()?, droid.weapons[i]?, 0);
            slot.changed_at = None;
            Some(slot)
        }),
    }
}

/// A weapon of the player's hull seat as the screens draw it: its 2005 name, picture and
/// count from its definition's loadout, heat and refire from this frame's prediction. Its name
/// shows from when he took the seat.
fn seat_slot<'a>(loadout: &'a Loadout, weapon: SeatWeapon, changed: u32) -> Slot<'a> {
    let unlimited = loadout.rounds <= 0. || weapon.bottomless || weapon.reserve.is_infinite();
    let count = |share: f64| (!unlimited && share.is_finite()).then(|| (share * loadout.rounds.max(1.) + 0.5).floor() as u32);
    let share = |value: f64| {
        let value = value.clamp(0., 1.) as f32;
        gauge(value, value, 1.)
    };
    let refire = if weapon.heats && weapon.overheated {
        Some(share(weapon.heat))
    } else if weapon.reload_left > 0. && weapon.reload_time > 0. {
        Some(share(weapon.reload_left / weapon.reload_time))
    } else if loadout.display_refire && weapon.shot_delay > 0. && weapon.wait > 0. {
        Some(share(weapon.wait / weapon.shot_delay))
    } else {
        None
    };
    Slot {
        kind: if loadout.power { SlotKind::Power } else { SlotKind::Weapon },
        name: Caption::Literal(loadout.name.as_str()),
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
    fn unlinked_local_score_keeps_its_team_without_a_body() {
        let local = Some((19, 2));
        assert_eq!(roster_team(19, 0, local), Some(2));
        assert_eq!(roster_team(4, 0, local), None);
        assert_eq!(roster_team(4, 1, local), Some(1));
        assert_eq!(roster_team(19, 0, None), None);
    }

    #[test]
    fn feed_and_board_use_bot_roster_names_and_fall_back_for_locals() {
        let names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(3, "Birch".into()), (9, "Elm".into())].into(),
            heroes: Vec::new(),
            own: Default::default(),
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
    fn a_hero_name_shows_only_on_the_character_playing_him() {
        let mut names = Names {
            profile: "Juniper".into(),
            buildings: Vec::new(),
            classes: [(3, "Birch".into()), (9, "Warden".into())].into(),
            heroes: vec!["Warden".into()],
            own: Default::default(),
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
        // A person keeps their name; one never seen keeps what the roster says.
        let guest = mission::Participant { human: true, ..bot(4, 3) };
        assert_eq!(names.name(7, guest, "Warden"), "Warden");
        names.remember(4, true, "Guest");
        assert_eq!(names.name(7, guest, "Warden"), "Guest");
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
        let chin = seat_slot(&chin_loadout, base_weapon, 100);
        assert_eq!(chin.rounds, None);
        assert!(chin.clip.is_some());
        assert!((chin.refire.unwrap().value.current - 0.5).abs() < 1e-6);
        // DisplayRefire=0 suppresses refire ring on rapid heat cannons unless overheated.
        let laser_loadout = loadout(0.0, false);
        let laser = seat_slot(
            &laser_loadout,
            SeatWeapon { heats: true, heat: 0.4, bottomless: true, ..base_weapon },
            100,
        );
        assert_eq!(laser.rounds, None);
        assert!(laser.heat.is_some());
        assert!(laser.refire.is_none());
        let hot = seat_slot(
            &laser_loadout,
            SeatWeapon { heats: true, heat: 0.9, overheated: true, bottomless: true, ..base_weapon },
            100,
        );
        assert!(hot.overheated && hot.refire.is_some());
    }
}
