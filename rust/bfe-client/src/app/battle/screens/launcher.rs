//! The 2005 feeder of the one spawn launcher. It fills the launcher's port from
//! a mission's observation and the replicated HUD metadata. A local battle and
//! an online one keep the same observation on their receiver, so both take
//! this path. The teams, rosters and posts are built once; each overlay frame
//! only updates what the mission changes (who may switch, which classes are
//! open, who holds each post, the countdown, the counts).
use super::Live;
use crate::{
    app::battle::LiveSpawnPort,
    local::{mission_view::Observation, space::Hull},
    online::{hud::{Hud, HudOwnSummary, HudPostMeta, SpacePost}, receiver::Receiver},
};
use bfe_battle_ui::spawn::{SpawnClassEntry, SpawnPostEntry};
use bfe_render::hud_model2::catalog::Catalog;
use bfe_shell::page::MAX_CLASSES;
use bfe_sim::space::flight::SpaceFlightState;

/// The 2005 game's own line for a class that has reached its limit.
const FULL_LINE: &str = "d3cd201e";
/// The game's line on its ready screen, under the seconds to the player's spawn wave: "Change Unit or Spawn Point".
const READY_LINE: &str = "25be963a";
/// The game's hero offer question, "Play as %s?" (its text table's id; the HUD's too).

/// What the launcher keeps of a 2005 mission between frames.
#[derive(Default)]
pub(in crate::app::battle) struct Feed {
    admitted: bool,
    objectives: (u32, u32),
    /// The awarded hero's row while it shows: its team's side and its class.
    hero: Option<(usize, String)>,
}

impl Feed {
    pub(super) fn refresh_language(&mut self) {
        self.admitted = false;
        self.objectives = (0, 0);
    }
}

/// What the hero's row did this frame, for the launcher's picked class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum HeroRow {
    Unchanged,
    /// The row appeared at this index of the player's team: the game shows it picked.
    Offered(usize),
    /// The row went (the offer was taken, declined or ran out): the page goes back to his last ordinary
    /// class if the picked one went with it.
    Gone,
}

/// The awarded hero on the spawn screen, the game's way (its deployment screen lists the hero
/// last, below the team's classes, with its name and loadout): `row` (the hero's entry and
/// registry id) is added at the end of the offered player's own team (`side`) while the offer
/// is open, and taken away when it ends. `shown` remembers the row between frames.
pub(super) fn hero_row(
    rosters: &mut [Vec<SpawnClassEntry>; 2],
    ids: &mut [Vec<usize>; 2],
    shown: &mut Option<(usize, String)>,
    side: usize,
    row: Option<(SpawnClassEntry, usize)>,
) -> HeroRow {
    let wanted = row.as_ref().map(|(entry, _)| (side, entry.class_name.clone()));
    if *shown == wanted {
        // A language switch rebuilds the roster from admission. Restore a continuing
        // offer with its current label without announcing it or changing the selection.
        if let Some((entry, id)) = row {
            if rosters[side].last().is_none_or(|last| last.class_name != entry.class_name) {
                rosters[side].push(SpawnClassEntry { eligible: true, ..entry });
                ids[side].push(id);
            }
        }
        return HeroRow::Unchanged;
    }
    let mut out = HeroRow::Unchanged;
    if let Some((was, class)) = shown.take() {
        if rosters[was].last().is_some_and(|entry| entry.class_name == class) {
            rosters[was].pop();
            ids[was].pop();
        }
        out = HeroRow::Gone;
    }
    if let (Some((entry, id)), Some(kept)) = (row, wanted) {
        if rosters[side].len() < MAX_CLASSES {
            rosters[side].push(SpawnClassEntry { eligible: true, ..entry });
            ids[side].push(id);
            *shown = Some(kept);
            out = HeroRow::Offered(rosters[side].len() - 1);
        }
    }
    out
}

fn phase_of(alive: bool, own: &HudOwnSummary) -> &'static str {
    if alive {
        "alive"
    } else if own.valid {
        if own.ended {
            "ended"
        } else {
            match own.phase {
                0 => "unspawned",
                1 => "alive",
                2 => "dying",
                _ => "awaiting",
            }
        }
    } else {
        "awaiting"
    }
}

/// Whether a class can be chosen, from what the authority publishes to a local
/// player and an online one alike: on the player's own team, the player's
/// summary lists it (an empty list lists all). The 2005 game limits a human only
/// in a class with points to unlock, so a class the bots hold stays open.
pub(super) fn class_available(own_team: bool, listed: &[u16], registry: Option<u16>) -> bool {
    !own_team || listed.is_empty() || registry.is_some_and(|id| listed.contains(&id))
}

/// Marks each class of a team's roster open or closed for the player: listed
/// for him, and with room in the mission (`room`, by roster row, as its
/// authority applies it: a local world's own, an online one's replicated
/// record; a row it does not say has room). The launcher offers only what the
/// authority would accept.
fn open_classes(roster: &mut [SpawnClassEntry], ids: &[usize], own_team: bool, listed: &[u16], room: &[bool]) {
    for (row, (entry, id)) in roster.iter_mut().zip(ids).enumerate() {
        entry.eligible = class_available(own_team, listed, u16::try_from(*id).ok()) && room.get(row).copied().unwrap_or(true);
    }
}

/// A team's control zones can include auxiliary objectives such as Hoth's
/// probe droid zone. Only posts with infantry spawns belong on the preview.
fn admit_posts(port: &mut LiveSpawnPort, placed: &[HudPostMeta]) {
    port.posts.clear();
    port.post_ids.clear();
    port.post_vehicles.clear();
    // Some modes deploy players exclusively at invisible zones. Keep those
    // choices, but omit hidden auxiliary spawns from the player's map.
    for meta in placed.iter().filter(|p| p.spawnable && (p.mapped || p.team <= 2)) {
        port.posts.push(SpawnPostEntry {
            name: meta.name.clone(),
            display_name: meta.display_name.clone(),
            position: meta.position,
            owner: meta.team,
            eligible: meta.active,
            vehicles: Vec::new(),
        });
        port.post_ids.push(meta.id);
    }
    port.mission.placed_posts = port.posts.len();
}

/// Live friendly command vehicles follow the placed posts. A pad keeps its
/// registry ID even when a walker dies and the remaining pins shift up.
fn mission_posts(
    port: &mut LiveSpawnPort, team: u8, hidden: bool, (placed, vehicles): (&[HudPostMeta], &[HudPostMeta]),
    posts: &[SpacePost], hulls: &[Hull], catalog: &Catalog,
) {
    // Placed pins stay in admission order. Follow their IDs through gaps,
    // even if a zone has changed teams since admission.
    let mut remaining = placed.iter();
    for (post, id) in port.posts.iter_mut().zip(&port.post_ids).take(port.mission.placed_posts) {
        let Some(meta) = remaining.find(|meta| meta.id == *id) else { break };
        post.owner = meta.team;
        post.eligible = meta.active && !hidden;
    }
    let mut index = port.mission.placed_posts;
    if hidden {
        port.posts.truncate(index);
        port.post_ids.truncate(index);
        return;
    }
    let listed = port.spawn_eligibility.listed_posts(team);
    let mut pin = |id: usize, name: &str, label: &str, position| {
        if port.post_ids[..port.mission.placed_posts].contains(&id) {
            return;
        }
        if port.post_ids.get(index) == Some(&id) {
            let post = &mut port.posts[index];
            post.position = position;
            post.owner = team;
            if post.display_name != label {
                label.clone_into(&mut post.display_name);
            }
        } else {
            port.posts.truncate(index);
            port.post_ids.truncate(index);
            port.posts.push(SpawnPostEntry {
                name: name.to_owned(),
                display_name: label.to_owned(),
                position,
                owner: team,
                eligible: true,
                vehicles: Vec::new(),
            });
            port.post_ids.push(id);
        }
        index += 1;
    };
    // The authority can make a pathless post or a hidden auxiliary spawn
    // available to players during play.
    let scripted = placed.iter().filter(|p| (!p.spawnable || !p.mapped)
        && listed.is_some_and(|ids| ids.contains(&(p.id as u16))));
    // A captured walker keeps its original hull team. The server's list
    // tracks the controlling team, even while the hull snapshot is unchanged.
    let walkers = vehicles.iter().filter(|p| listed.map_or(p.team == team, |ids| ids.contains(&(p.id as u16))));
    for post in scripted.chain(walkers).filter(|p| p.active) {
        pin(post.id, &post.name, &post.display_name, post.position);
    }
    for post in posts {
        let Some(hull) = hulls.iter().find(|h| h.id == post.slot && h.team == team
            && h.mobile_spawn && h.state == SpaceFlightState::Landed) else { continue };
        pin(post.id, &post.name, catalog.localized(&post.label_key).unwrap_or(&post.label), hull.current.position);
    }
    port.posts.truncate(index);
    port.post_ids.truncate(index);
}

impl Live {
    /// A player choosing sides can look at the other team's map before the
    /// authority receives the team change with the deployment request.
    pub(in crate::app::battle) fn feed_launcher(
        &mut self,
        port: &mut LiveSpawnPort,
        observed: &Observation,
        hud: &Hud,
        receiver: &Receiver,
        selected_team: Option<u8>,
    ) -> HeroRow {
        if !self.feed.admitted {
            self.admit_launcher(port, observed, hud);
        }
        let summary = &hud.own_summary;
        let (own_team, own_alive) = (receiver.own.team, receiver.own.alive);
        let declined = receiver.declined_offer.as_ref();
        let team = if own_team != 0 { own_team } else { summary.team };
        if (1..=2).contains(&team) {
            port.human.team = team;
        }
        let phase = phase_of(own_alive, summary);
        if port.human.phase != phase {
            phase.clone_into(&mut port.human.phase);
        }
        port.human.can_switch_teams = observed.choose_team;
        port.human.over = observed.score.outcome.is_some();
        port.spawn_eligibility = *summary;
        if summary.valid {
            let side = usize::from(port.human.team == 2);
            if let Some(index) = port.class_registry_ids[side]
                .iter()
                .position(|id| *id == usize::from(summary.class_id))
            {
                port.human.class_index = index;
            }
        }
        let listed = &summary.classes[..summary.class_count.min(summary.classes.len())];
        port.mission.specialists = observed.specialists;
        port.mission.personal_points = observed.local_character
            .and_then(|(place, _)| observed.personal.iter().find(|(slot, _)| place == *slot))
            .map_or(0, |(_, points)| *points);
        for side in 0..2 {
            let own_side = side + 1 == usize::from(port.human.team);
            open_classes(&mut port.rosters[side], &port.class_registry_ids[side], own_side, listed, &observed.class_room[side]);
            for (entry, row) in port.rosters[side].iter_mut().zip(&observed.specialists[side]) {
                if let Some(row) = row {
                    entry.eligible &= port.mission.personal_points >= row.points && row.maximum.is_none_or(|max| row.alive < max);
                }
            }
            let points = observed.show_points[side] || observed.reinforcements[side].is_none();
            port.teams[side].reinforcements = match observed.reinforcements[side] {
                Some(count) if !points => count,
                _ => observed.score.teams[side] as i32,
            };
            port.mission.points[side] = points.then_some(observed.score.target.unwrap_or(0));
        }
        // The hero offered to this player: its row on his own team and the game's question with
        // the seconds left; the battle takes a spawn as the hero as the offer's acceptance.
        // (Not one he declined, and not on the screen of a change of unit, which takes no hero.) The game's
        // deployment screen asks nothing: the offer's question is the
        // battle HUD's, and its keys open this screen with the hero's row picked.
        let offer = observed
            .local_character
            .and_then(|(place, _)| observed.hero_offers.iter().find(|offer| offer.place == place))
            .filter(|offer| declined.is_none_or(|(place, class)| *place != offer.place || *class != offer.class))
            .filter(|_| !port.changing_unit);
        port.mission.hero_offer = None;
        let row = offer.map(|offer| {
            let meta = hud.class_meta.iter().find(|c| c.class_name == offer.class);
            let entry = SpawnClassEntry {
                class_name: offer.class.clone(),
                display_name: offer.hero.clone(),
                weapons: meta.map(|m| m.weapons.clone()).unwrap_or_default(),
                eligible: true,
            };
            (entry, meta.map_or(0, |m| m.registry_id))
        });
        let side = usize::from(port.human.team == 2);
        let changed = hero_row(&mut port.rosters, &mut port.class_registry_ids, &mut self.feed.hero, side, row);
        // The class checks above read the player's listed classes, which name no hero: the
        // offered hero stays open while its row shows.
        if let Some((side, _)) = &self.feed.hero {
            if let Some(entry) = port.rosters[*side].last_mut() {
                entry.eligible = true;
            }
        }
        let hulls = receiver.space.as_ref().and_then(|s| s.latest())
            .map_or(&[][..], |frame| frame.hulls.as_slice());
        let shown = selected_team.unwrap_or(port.human.team);
        mission_posts(port, shown, observed.posts_hidden, hud.ground_posts(), &hud.space_posts, hulls, &self.screens.catalog);
        port.mission.deploy_wait = observed
            .wave
            .filter(|_| !observed.deploy_ready)
            .map(|due| due.saturating_sub(observed.tick) as f64 / 60.);
        // Chosen and waiting for his team's spawn wave: the seconds the game counts down on its ready screen.
        port.mission.deploy_due = observed
            .wave
            .filter(|_| observed.deploying)
            .map(|due| due.saturating_sub(observed.tick) as f64 / 60.);
        port.mission.deploy_next = observed
            .wave
            .filter(|_| observed.deploy_ready && !observed.deploying)
            .map(|due| due.saturating_sub(observed.tick) as f64 / 60.);
        port.mission.places = true;
        port.mission.unnamed_posts = true;
        let signature = (
            u32::try_from(observed.objectives.len()).unwrap_or(u32::MAX),
            observed.objectives.iter().fold(0u32, |a, o| a.wrapping_mul(31).wrapping_add(o.id)),
        );
        if signature != self.feed.objectives {
            self.feed.objectives = signature;
            for (side, facts) in port.teams.iter_mut().enumerate() {
                facts.objectives.clear();
                for o in observed.objectives.iter().filter(|o| o.team <= 0 || o.team == side as i32 + 1) {
                    let text = self.screens.catalog.localized(&o.key)
                        .unwrap_or_else(|| bfe_render::hud_model2::captions::caption(&o.key));
                    facts.objectives.push(bfe_render::hud_model2::message::uppercase(text.trim()));
                }
            }
        }
        changed
    }

    /// Builds the teams, rosters and posts from the mission's admission.
    fn admit_launcher(&mut self, port: &mut LiveSpawnPort, observed: &Observation, hud: &Hud) {
        self.feed.admitted = true;
        self.prepare_team_labels(observed);
        let text = |key, fallback| self.screens.catalog.preferred(key).unwrap_or_else(|| bfe_render::hud_model2::captions::caption(fallback)).trim().to_owned();
        port.mission.closed_note = text(FULL_LINE, "Too many units already!");
        port.mission.ready_note = text(READY_LINE, "Change Unit or Spawn Point");
        port.mission.point_note = text("155ab074", "");
        port.mission.unit_note = text("ecf8496f", "");
        port.mission.maximum_note = text("cb22a09f", "");
        let labels = self.team_labels.clone().unwrap_or_default();
        for (side, admitted) in observed.admission.teams.iter().enumerate() {
            let roster = &mut port.rosters[side];
            let ids = &mut port.class_registry_ids[side];
            roster.clear();
            ids.clear();
            for class in admitted.classes.iter().take(MAX_CLASSES) {
                let meta = hud.class_meta.iter().find(|c| c.class_name == class.as_ref());
                let registry = meta.map_or(0, |m| m.registry_id);
                let name = u16::try_from(registry)
                    .ok()
                    .and_then(|id| self.names.class(id))
                    .or(meta.map(|m| m.display_name.as_str()))
                    .unwrap_or(class);
                roster.push(SpawnClassEntry {
                    class_name: class.to_string(),
                    display_name: name.to_owned(),
                    weapons: meta.map(|m| m.weapons.clone()).unwrap_or_default(),
                    eligible: true,
                });
                ids.push(registry);
            }
            let facts = &mut port.teams[side];
            facts.name.clone_from(&labels[side]);
            facts.logo.clone_from(&admitted.icon);
            if let Some(meta) = hud.class_meta.iter().find(|c| admitted.classes.first().is_some_and(|f| c.class_name == f.as_ref())) {
                facts.side.clone_from(&meta.side);
            }
        }
        // Use the same place name or numbered caption as capture messages.
        admit_posts(port, hud.ground_posts().0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_zone_with_a_path_never_displaces_an_unnumbered_post() {
        let zone = HudPostMeta {
            map_number: None, mapped: false, id: 1, name: "camp".into(), display_name: "Camp".into(),
            position: [1., 2., 3.], team: 3, active: true, switch_radius: 0., spawnable: true,
        };
        let post = HudPostMeta { mapped: true, id: 2, name: "gate".into(), team: 2, ..zone.clone() };
        let home = HudPostMeta { id: 3, name: "home".into(), team: 1, ..zone.clone() };
        let mut placed = [zone, post, home];
        let mut port = LiveSpawnPort::from_hud_meta(&[], &placed, &Default::default(), "cw");
        admit_posts(&mut port, &placed);
        assert_eq!(port.post_ids, [2, 3]);
        placed[0].team = 2;
        placed[1].team = 1;
        mission_posts(&mut port, 1, false, (&placed, &[]), &[], &[], &Catalog::default());
        assert_eq!(port.posts[0].owner, 1);
        assert_eq!(port.post_ids, [2, 3]);

        port.spawn_eligibility = HudOwnSummary { valid: true, team: 2, post_count: 1, ..Default::default() };
        port.spawn_eligibility.posts[0] = 1;
        mission_posts(&mut port, 2, false, (&placed, &[]), &[], &[], &Catalog::default());
        assert_eq!(port.post_ids, [2, 3, 1]);
    }

    #[test]
    fn a_control_zone_without_an_infantry_path_is_not_a_preview_or_default_spawn() {
        use bfe_battle_ui::spawn::{SpawnPort, SpawnRequest};
        let zone = HudPostMeta {
            map_number: None, mapped: true, id: 7, name: "probe-zone".into(), display_name: "Landing".into(),
            position: [251., -45., 83.], team: 1, active: true, switch_radius: 0., spawnable: false,
        };
        let walkers = [HudPostMeta {
            id: 8, name: "transport-2".into(), display_name: "AT-AT".into(),
            position: [206., -45., 119.], spawnable: true, ..zone.clone()
        }];
        let placed = [zone];
        let mut port = LiveSpawnPort::from_hud_meta(&[], &placed, &Default::default(), "gcw");
        admit_posts(&mut port, &placed);
        let refresh = |port: &mut LiveSpawnPort, hidden| {
            mission_posts(port, 1, hidden, (&placed, &walkers), &[], &[], &Catalog::default());
        };
        port.spawn_eligibility = HudOwnSummary { valid: true, team: 2, ..Default::default() };
        refresh(&mut port, false);
        assert_eq!(port.post_ids, [8]);
        assert!(port.posts(1)[0].eligible);
        port.request(&SpawnRequest { team: 1, class_name: "trooper".into(), post: String::new() });
        assert_eq!(port.pending_spawn.take().unwrap().post_reg_id, 8);

        // A mission can add a path later. Only its own published list opens it.
        port.spawn_eligibility.team = 1;
        port.spawn_eligibility.post_count = 2;
        port.spawn_eligibility.posts[..2].copy_from_slice(&[7, 8]);
        refresh(&mut port, false);
        assert_eq!(port.post_ids, [7, 8]);
        assert!(port.posts(1)[0].eligible);
        refresh(&mut port, true);
        assert!(port.posts.is_empty());
    }

    #[test]
    fn walker_pins_track_live_pads_through_controller_steps_clicks_and_deployment() {
        use bfe_battle_ui::spawn::{OpenReason, SpawnHitTarget, SpawnPort, SpawnScreenController};
        let meta = |id, name: &str, label: &str, x| HudPostMeta {
            map_number: None, mapped: true, id, name: name.into(), display_name: label.into(),
            position: [x, 0., 120.], team: 1, active: true, switch_radius: 0., spawnable: true,
        };
        let placed = [meta(3, "camp", "Camp", 0.)];
        let mut port = LiveSpawnPort::from_hud_meta(&[], &placed, &Default::default(), "gcw");
        admit_posts(&mut port, &placed);
        port.mission.places = true;
        port.spawn_eligibility = HudOwnSummary { valid: true, team: 1, post_count: 3, ..Default::default() };
        port.spawn_eligibility.posts[..3].copy_from_slice(&[3, 22, 29]);
        let catalog = Catalog::default();
        let refresh = |port: &mut LiveSpawnPort, team, walkers: &[HudPostMeta]| {
            mission_posts(port, team, false, (&placed, walkers), &[], &[], &catalog);
        };
        let mut walkers = [meta(22, "transport-14", "AT-AT", 158.), meta(29, "transport-21", "AT-AT", 205.)];
        refresh(&mut port, 2, &walkers);
        assert_eq!(port.post_ids, [3]);
        refresh(&mut port, 1, &walkers);
        assert_eq!(port.post_ids, [3, 22, 29]);
        assert_eq!(port.post_target(1, 0), Some(SpawnHitTarget::PostIndex(0)));
        let mut screen = SpawnScreenController::for_mission(768.);
        screen.open(&mut port, OpenReason::Start, 768.);
        for (key, selected) in [("Tab", "transport-14"), ("Tab", "transport-21"), ("TabBack", "transport-14")] {
            screen.input.key(&screen.model, key, true, false, true, |_, _| None);
            screen.update(1. / 60., &mut port, 768., 16., false, 0.);
            screen.input.key(&screen.model, key, false, false, true, |_, _| None);
            assert_eq!(screen.model.post.as_deref(), Some(selected));
        }
        // The second pin was clicked just before the first walker died.
        let target = port.post_target(1, 2).unwrap();
        screen.view.theme_hotspots = Some(vec![([10., 20., 30., 40.], target)]);
        screen.input.click(&screen.model, 20., 30., 768., true, |x, y| screen.view.themed_target(x, y));
        walkers[0].active = false;
        walkers[1].position[0] += 16.;
        refresh(&mut port, 1, &walkers);
        assert_eq!(port.post_ids, [3, 29]);
        screen.update(1. / 60., &mut port, 768., 16., false, 0.);
        assert_eq!(screen.model.post.as_deref(), Some("transport-21"));
        walkers[1].position[0] += 9.;
        refresh(&mut port, 1, &walkers);
        let request = screen.spawn(&mut port).unwrap();
        let pick = port.pending_spawn.take().unwrap();
        assert_eq!(request.post, "transport-21");
        assert_eq!(pick.post_name, request.post);
        assert_eq!((pick.post_reg_id, pick.post_position), (29, walkers[1].position));

        // The server can withdraw a still-visible pin while the next hull
        // snapshot is in flight. Neither the pointer nor cycling may take it.
        port.spawn_eligibility.post_count = 1;
        assert_eq!(port.post_target(1, 1), None);
        assert!(!port.posts(1)[1].eligible);
        screen.uncommit();
        screen.update(1. / 60., &mut port, 768., 16., false, 0.);
        assert_eq!(screen.model.post.as_deref(), Some("camp"));
        refresh(&mut port, 1, &walkers);
        assert_eq!(port.post_ids, [3]);

        // On capture the hull retains its original team, but the server
        // authorizes the new team to use the mobile spawn.
        port.spawn_eligibility.team = 2;
        port.spawn_eligibility.posts[0] = 29;
        refresh(&mut port, 2, &walkers);
        assert_eq!(port.post_ids, [3, 29]);
        assert_eq!(port.posts(2)[1].owner, 2);
        assert_eq!(port.post_target(2, 1), Some(SpawnHitTarget::Post("transport-21".into())));
        assert!(port.post_target(2, 0).is_none());
        walkers[1].active = false;
        refresh(&mut port, 2, &walkers);
        assert_eq!(port.post_ids, [3]);
    }

    #[test]
    fn space_transport_pins_follow_live_allied_hulls_and_keep_their_registry_ids() {
        use bfe_battle_ui::spawn::{SpawnPort, SpawnRequest};
        let mut port = LiveSpawnPort::from_hud_meta(&[], &[], &Default::default(), "cw");
        let fixed = port.posts.len();
        port.mission.placed_posts = fixed;
        port.human.team = 1;
        let catalog = Catalog::default();
        let posts = [3, 5, 6].map(|slot| SpacePost {
            slot, id: slot + 10, name: format!("space-transport-{slot}"),
            label_key: "entity.rep.gunship".into(), label: "Gunship".into(),
        });
        let mut hulls = [3, 5, 6].map(|id| Hull {
            id, team: if id == 5 { 2 } else { 1 }, state: SpaceFlightState::Landed,
            mobile_spawn: true, ..Default::default()
        });
        hulls[2].current.position = [2., 4., 800.];
        mission_posts(&mut port, 2, false, (&[], &[]), &posts, &hulls, &catalog);
        assert_eq!(&port.post_ids[fixed..], &[15]);
        mission_posts(&mut port, 1, false, (&[], &[]), &posts, &hulls, &catalog);
        assert_eq!(&port.post_ids[fixed..], &[13, 16]);
        port.spawn_eligibility.valid = true;
        port.spawn_eligibility.team = 1;
        port.spawn_eligibility.post_count = 1;
        port.spawn_eligibility.posts[0] = 16;
        assert!(!port.posts(1)[fixed].eligible);
        assert!(port.posts(1)[fixed + 1].eligible);
        assert!(!port.posts(2)[fixed + 1].eligible);
        port.request(&SpawnRequest { team: 1, class_name: "pilot".into(), post: posts[2].name.clone() });
        let pick = port.pending_spawn.take().unwrap();
        assert_eq!((pick.post_reg_id, pick.post_position), (16, hulls[2].current.position));
        hulls[0].state = SpaceFlightState::TakingOff;
        hulls[0].mobile_spawn = false;
        mission_posts(&mut port, 1, false, (&[], &[]), &posts, &hulls, &catalog);
        assert_eq!(&port.post_ids[fixed..], &[16]);
        assert_eq!(port.posts[fixed].name, pick.post_name);
        hulls[2].current.position[0] += 20.;
        mission_posts(&mut port, 1, false, (&[], &[]), &posts, &hulls, &catalog);
        assert_eq!(port.posts[fixed].position, hulls[2].current.position);
        mission_posts(&mut port, 1, false, (&[], &[]), &posts, &hulls[..2], &catalog);
        assert_eq!(port.posts.len(), fixed);
        assert_eq!(port.post_ids.len(), fixed);
    }

    #[test]
    fn a_specialist_shows_the_remaining_points_then_the_mission_capacity() {
        use crate::app::battle::MissionLauncher;
        use bfe_sim::battle::spawning::Specialist;
        let mut mission = MissionLauncher {
            point_note: "Get %d more points to unlock!".into(),
            maximum_note: "Unit Count: %d  Max: %d".into(),
            closed_note: "Too many units already!".into(),
            personal_points: -1,
            ..Default::default()
        };
        mission.specialists[0][4] = Some(Specialist { points: 8, alive: 4, maximum: Some(4) });
        assert_eq!(mission.specialist_note(1, 4), "Get 9 more points to unlock!\nUnit Count: 4  Max: 4");
        assert!(mission.specialist_note(2, 4).is_empty());
        mission.personal_points = 8;
        assert_eq!(mission.specialist_note(1, 4), "Too many units already!\nUnit Count: 4  Max: 4");
        mission.specialists[0][4].as_mut().unwrap().alive = 3;
        assert_eq!(mission.specialist_note(1, 4), "Unit Count: 3  Max: 4");
    }

    #[test]
    fn a_class_follows_the_players_list_on_the_players_team_only() {
        assert!(class_available(false, &[9], Some(3)));
        assert!(class_available(true, &[], None));
        assert!(class_available(true, &[3, 4], Some(4)));
        assert!(!class_available(true, &[3, 4], Some(5)));
        assert!(!class_available(true, &[3, 4], None));
    }

    #[test]
    fn the_published_list_reaches_every_row_of_the_roster() {
        let entry = |name: &str| SpawnClassEntry { class_name: name.into(), eligible: false, ..Default::default() };
        let mut roster = vec![entry("oak"), entry("fir"), entry("yew")];
        open_classes(&mut roster, &[11, 12, 13], true, &[13, 11], &[]);
        assert_eq!(roster.iter().map(|c| c.eligible).collect::<Vec<_>>(), [true, false, true]);
        open_classes(&mut roster, &[11, 12, 13], false, &[13], &[]);
        assert!(roster.iter().all(|c| c.eligible));
    }

    // The mission's room closes a class the player's list offers, on either
    // team, and never opens one the list does not; a row the room does not
    // name keeps what the list says.
    #[test]
    fn a_class_without_room_in_the_mission_is_not_offered() {
        let entry = |name: &str| SpawnClassEntry { class_name: name.into(), eligible: false, ..Default::default() };
        let mut roster = vec![entry("oak"), entry("fir"), entry("yew")];
        open_classes(&mut roster, &[11, 12, 13], true, &[11, 13], &[true, true, false]);
        assert_eq!(roster.iter().map(|c| c.eligible).collect::<Vec<_>>(), [true, false, false]);
        open_classes(&mut roster, &[11, 12, 13], false, &[], &[false, true]);
        assert_eq!(roster.iter().map(|c| c.eligible).collect::<Vec<_>>(), [false, true, true]);
    }

    // The awarded hero, as the game's deployment screen shows it: the last row of the offered
    // player's own team while the offer is open (picked when it appears), open whatever the
    // listed classes say, and gone when the offer ends; the other team never shows it.
    #[test]
    fn the_offered_hero_is_the_last_row_of_the_players_team_while_the_offer_is_open() {
        let entry = |name: &str| SpawnClassEntry { class_name: name.into(), eligible: true, ..Default::default() };
        let mut rosters = [vec![entry("oak"), entry("fir")], vec![entry("yew")]];
        let mut ids = [vec![11, 12], vec![21]];
        let mut shown = None;
        let hero = || Some((SpawnClassEntry { class_name: "canopy_guard".into(), display_name: "Canopy Warden".into(), ..Default::default() }, 19));
        assert_eq!(hero_row(&mut rosters, &mut ids, &mut shown, 0, None), HeroRow::Unchanged);
        assert_eq!(hero_row(&mut rosters, &mut ids, &mut shown, 0, hero()), HeroRow::Offered(2));
        assert_eq!(rosters[0].iter().map(|c| c.class_name.as_str()).collect::<Vec<_>>(), ["oak", "fir", "canopy_guard"]);
        assert!(rosters[0][2].eligible && ids[0] == [11, 12, 19] && rosters[1].len() == 1, "the other team keeps its rows");
        // Frame after frame while the offer is open: nothing more is added.
        assert_eq!(hero_row(&mut rosters, &mut ids, &mut shown, 0, hero()), HeroRow::Unchanged);
        assert_eq!(rosters[0].len(), 3);
        // A language change rebuilds the listed classes, but is not another award.
        let mut feed = Feed { admitted: true, hero: shown.take(), ..Default::default() };
        feed.refresh_language();
        assert!(!feed.admitted);
        rosters[0].truncate(2);
        ids[0].truncate(2);
        let (mut entry, id) = hero().unwrap();
        entry.display_name = "Gardien".into();
        assert_eq!(hero_row(&mut rosters, &mut ids, &mut feed.hero, 0, Some((entry, id))), HeroRow::Unchanged);
        assert_eq!(rosters[0][2].display_name, "Gardien");
        assert_eq!(ids[0], [11, 12, 19]);
        shown = feed.hero;
        // Taken, declined or past its 30 s: the row goes.
        assert_eq!(hero_row(&mut rosters, &mut ids, &mut shown, 0, None), HeroRow::Gone);
        assert_eq!((rosters[0].len(), ids[0].len(), shown.is_none()), (2, 2, true));
    }

    #[test]
    fn the_phase_follows_the_body_and_the_summary() {
        let mut own = HudOwnSummary::default();
        assert_eq!(phase_of(true, &own), "alive");
        assert_eq!(phase_of(false, &own), "awaiting");
        own.valid = true;
        for (phase, name) in [(0, "unspawned"), (1, "alive"), (2, "dying"), (3, "awaiting")] {
            own.phase = phase;
            assert_eq!(phase_of(false, &own), name);
        }
        own.ended = true;
        assert_eq!(phase_of(false, &own), "ended");
    }
}
