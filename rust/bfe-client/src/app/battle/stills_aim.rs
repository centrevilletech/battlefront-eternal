//! A stills driver for the host lane's real-window pictures (`host-stills` builds only): in an
//! online battle the player turns to another player and walks to set distances from them, so a
//! still shows that player's name at each distance. `BFE_STILLS_AIM` names the side (`friend` or
//! `enemy`), `BFE_STILLS_AIM_AT` the distances in metres (default `5,20,50,90`),
//! `BFE_STILLS_AIM_HOLD` the seconds held at each (default 8). It aims with ordinary pointer
//! counts and keys, as the gate script's hunt does; nothing else of the battle is touched. At
//! each distance the client logs `stills aim: at N m` once, for the window script to wait on.
//! `BFE_STILLS_CLASS` picks that class (by its name) on the spawn screen, on the team that has it,
//! `BFE_STILLS_POST` a command post (names, comma separated: the first the team holds), and `BFE_STILLS_DEPLOY` deploys
//! from the spawn screen (as the gate script's driver does) once it has been open five seconds, then every two.
use super::{BattleAuthority, BattleController};
use crate::app::settings::AppSettingsStore;
use bfe_battle_ui::spawn::SpawnPort;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use std::cell::RefCell;
use winit::keyboard::KeyCode;

struct Aim {
    enemy: bool,
    any: bool,
    stages: Vec<f64>,
    at: usize,
    hold: u32,
    held: u32,
    ticks: u32,
    told: bool,
    /// Walking that has not changed the distance: steps, and the distance it started from.
    stalled: u32,
    stall_from: f64,
    /// The walk got no nearer or farther for ten seconds: this stage takes the distance there is.
    stuck: bool,
}

thread_local! {
    static AIM: RefCell<Option<Option<Aim>>> = const { RefCell::new(None) };
    /// Steps the spawn screen has been open: a deploy waits until it has the battle's facts.
    static OPEN_FOR: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn from_env() -> Option<Aim> {
    let side = std::env::var("BFE_STILLS_AIM").ok()?;
    let stages = std::env::var("BFE_STILLS_AIM_AT").unwrap_or_else(|_| "5,20,50,90".into())
        .split(',').filter_map(|s| s.trim().parse::<f64>().ok()).collect();
    let hold = std::env::var("BFE_STILLS_AIM_HOLD").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(8);
    Some(Aim { enemy: side == "enemy", any: side == "any", stages, at: 0, hold: hold * 60, held: 0, ticks: 0, told: false, stalled: 0, stall_from: 0., stuck: false })
}

/// One input step of the driver, before the step's pointer counts and keys are sampled.
pub(super) fn step(battle: &mut BattleController, settings: &AppSettingsStore) {
    let open_for = if battle.spawn_ctrl.is_open() { OPEN_FOR.get().saturating_add(1) } else { 0 };
    OPEN_FOR.set(open_for);
    if battle.spawn_ctrl.is_open() {
        // Five seconds after the screen opened (a request before the battle's facts arrive is lost), then every two.
        let deploy = std::env::var_os("BFE_STILLS_DEPLOY").is_some() && open_for >= 300 && open_for.is_multiple_of(120);
        if let Ok(name) = std::env::var("BFE_STILLS_CLASS") {
            // On the team that has the class (switching as the Left key would), then that class.
            let has = |battle: &BattleController, team: u8| battle.spawn_port.roster(team).iter().position(|c| c.class_name == name);
            let team = battle.spawn_ctrl.model.team;
            if has(battle, team).is_none() && has(battle, 3 - team).is_some() {
                battle.spawn_ctrl.model.switch_team(&battle.spawn_port, bfe_battle_ui::spawn::TeamSwitchSource::Key, 0.5);
            }
            if let Some(index) = has(battle, battle.spawn_ctrl.model.team) {
                battle.spawn_ctrl.model.select_class(&battle.spawn_port, index);
            }
        }
        // Both players at one post, so the walk to each distance is over open ground near it.
        if let Ok(posts) = std::env::var("BFE_STILLS_POST") {
            let picked = battle.spawn_ctrl.model.post.clone();
            for post in posts.split(',').map(str::trim) {
                if picked.as_deref() == Some(post) || battle.spawn_ctrl.model.select_post(&battle.spawn_port, post) {
                    break;
                }
            }
        }
        if deploy {
            battle.trigger_spawn();
        }
    }
    AIM.with(|cell| {
        let mut cell = cell.borrow_mut();
        let aim = cell.get_or_insert_with(from_env);
        if let Some(aim) = aim.as_mut() {
            aim.step(battle, settings);
        }
    });
}

/// How near a distance counts as at it: walking carries the player on a little after the keys
/// let go, so a narrower band only rocks the player back and forth.
fn band(wanted: f64) -> f64 {
    (0.05 * wanted).max(1.5)
}

/// What one step does to the input.
struct Move {
    look: [f64; 2],
    back: bool,
    forward: bool,
    range: f64,
    aligned: bool,
    name: String,
}

impl Aim {
    fn step(&mut self, battle: &mut BattleController, settings: &AppSettingsStore) {
        self.ticks = self.ticks.wrapping_add(1);
        let wanted = self.stages.get(self.at).copied();
        let decided = wanted.and_then(|wanted| self.decide(battle, settings, wanted));
        let Some((wanted, mut m)) = wanted.zip(decided) else {
            battle.input.key(KeyCode::KeyW, false);
            battle.input.key(KeyCode::KeyS, false);
            return;
        };
        // Ten seconds of walking that gets no nearer or farther (the other player stands where the walk cannot
        // reach): the distance there is becomes this stage's.
        if !self.stuck {
            if (m.back || m.forward) && (m.range - self.stall_from).abs() < 0.5 {
                self.stalled += 1;
            } else {
                (self.stalled, self.stall_from) = (0, m.range);
            }
            self.stuck = self.stalled > 600;
        }
        let stalled = self.stuck;
        if stalled {
            (m.back, m.forward) = (false, false);
        }
        battle.input.motion(m.look[0], m.look[1]);
        battle.input.key(KeyCode::KeyS, m.back);
        battle.input.key(KeyCode::KeyW, m.forward);
        if self.ticks.is_multiple_of(60) {
            eprintln!("stills aim: {} {:.1} m, going to {wanted} m", m.name, m.range);
        }
        if m.back || m.forward || !m.aligned || (!stalled && (m.range - wanted).abs() > band(wanted)) {
            self.held = 0;
            return;
        }
        self.held += 1;
        if self.held == 60 && !self.told {
            eprintln!("stills aim: at {wanted} m ({:.1} m from {}{})", m.range, m.name, if stalled { ", as near as the walk could get" } else { "" });
            self.told = true;
        }
        if self.held >= self.hold {
            (self.at, self.held, self.told, self.stalled, self.stuck) = (self.at + 1, 0, false, 0, false);
            if self.at == self.stages.len() {
                eprintln!("stills aim: done");
            }
        }
    }

    // The nearest other player of the side asked for (on foot or a droideka), and how to turn to
    // them and walk to `wanted` metres from them; none while the player is not in the battle.
    fn decide(&self, battle: &BattleController, settings: &AppSettingsStore, wanted: f64) -> Option<Move> {
        let BattleAuthority::Online { client, .. } = &battle.authority else { return None };
        let hud = &battle.scene.online.as_ref()?.hud;
        let (receiver, sender) = (&client.receiver, &client.sender);
        let own = &receiver.own;
        if !own.alive || battle.spawn_ctrl.is_open() {
            return None;
        }
        let me = (own.id as u32, own.generation as u32);
        if (self.ticks + 1).is_multiple_of(120) {
            let units: Vec<_> = receiver.active().filter(|row| matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) && (row[r::ID] as u32, row[r::GENERATION] as u32) != me).collect();
            let mapped = units.iter().filter(|row| hud.player_slot(row[r::ID] as u32, row[r::GENERATION] as u32).is_some()).count();
            let humans = receiver.roster.rows().filter(|(_, c)| c.human).count();
            eprintln!("stills aim: sees {} other units, {mapped} with a player slot, {humans} human players, own team {}", units.len(), own.team);
        }
        let (range, row, name) = receiver
            .active()
            .filter(|row| matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) && row[r::SEAT_PRESENT] == 0.)
            .filter(|row| (row[r::ID] as u32, row[r::GENERATION] as u32) != me && row[r::DEAD] == 0. && row[r::HEALTH] > 0.)
            .filter(|row| self.any || (row[r::TEAM] as u8 == own.team) != self.enemy)
            .filter_map(|row| {
                let slot = hud.player_slot(row[r::ID] as u32, row[r::GENERATION] as u32)?;
                let (_, player) = receiver.roster.rows().find(|(i, c)| *i == slot && c.human)?;
                let range = (row[r::POSITION] - own.position[0]).hypot(row[r::POSITION + 2] - own.position[2]);
                Some((range, *row, player.name().into_owned()))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        // AimView.Basis faces (sin(yaw), cos(yaw)); aim at the middle of the other player's body.
        let yaw = (row[r::POSITION] - own.position[0]).atan2(row[r::POSITION + 2] - own.position[2]);
        let pitch = (row[r::POSITION + 1] - own.position[1] - 0.6).atan2(range.max(0.5));
        let delta = (yaw - sender.yaw + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        let turn = client.replay.body.as_ref().map_or(4., |b| b.max_turn);
        let scale = settings.player.shell.mouse_sensitivity as f64 * turn / 2048.;
        let pitch_error = pitch - sender.pitch;
        // Facing them, back away when nearer than wanted and walk up when farther.
        let facing = delta.abs() < 0.3;
        Some(Move {
            look: [-delta.clamp(-0.04, 0.04) / scale, -pitch_error.clamp(-0.04, 0.04) / scale],
            back: facing && range < wanted - band(wanted),
            forward: facing && range > wanted + band(wanted),
            range,
            aligned: delta.abs() < 0.03 && pitch_error.abs() < 0.05,
            name,
        })
    }
}
