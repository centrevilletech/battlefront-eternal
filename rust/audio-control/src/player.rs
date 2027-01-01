//! The player's own unit: its weapons, its footsteps and other foley, its
//! voice, the jetpack, and the droideka's engine, legs, and shield, as the
//! 2004 game plays them (docs/formats.md, "Sound"). Every sound here is
//! placed at the unit's origin (its feet) and follows it; none is 2D except
//! the scope's zoom. Other soldiers' weapons and voices are SoldierSounds'
//!, by the same rules.
use crate::{Collision, Point};
use crate::engine::{Ask, NONE, SILENT, EFFECTS, FOLEY, INTERFACE};
use crate::phase::{Phase, index};
use crate::layout::{class as c, emitter as e, frame as f, weapon as w, foley as fx};

#[derive(Clone, Copy)]
pub struct Player {
    pub voice: u64,
    feet: Footsteps, selected: [f64; 2], selection_seen: bool, held: [bool; 2], zoom_shown: bool, zoom_level: f64,
    moves_seen: bool, air: f64, posture: f64, dive: bool,
    jet: u64, jet_present: bool, jet_speed: f64, jet_off: Option<f64>,
    engine: u64, engine_present: bool, engine_speed: f64, engine_off: Option<f64>, legs: [Option<f64>; 3], shield: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Footsteps {
    owner: usize, material: usize,
    flags: [bool; 2], previous: [Option<f64>; 2], next: usize, stride: f64, rearm: [f64; 2], idle: f64,
}
impl Default for Footsteps {
    fn default() -> Self {
        Self {
            owner: NONE, material: 0, flags: [false; 2], previous: [None; 2], next: 1, stride: 0.,
            rearm: [f64::NEG_INFINITY; 2], idle: 0.,
        }
    }
}
impl Default for Player {
    fn default() -> Self {
        Self { voice: SILENT, feet: Footsteps::default(), selected: [0.0; 2], selection_seen: false, held: [false; 2], zoom_shown: false, zoom_level: 0.0,
            moves_seen: false, air: 0.0, posture: 0.0, dive: false,
            jet: SILENT, jet_present: false, jet_speed: 0.0, jet_off: None,
            engine: SILENT, engine_present: false, engine_speed: 0.0, engine_off: None, legs: [None; 3], shield: false }
    }
}

pub struct MaterialBox { pub min: Point, pub max: Point, pub group: usize }
#[derive(Default)]
pub struct Water { pub cell: f64, pub grid: usize, pub offset: [f64; 2], pub cells: Vec<bool> }
impl Water {
    /// ports WaterState.over's edge-cell clamp. The immutable cell mask is
    /// shared setup data; the current surface level arrives in the frame.
    fn over(&self, p: Point) -> bool {
        if self.grid == 0 { return false; }
        let i = ((p[0] + self.offset[0]) / self.cell).floor().clamp(0.0, (self.grid - 1) as f64) as usize;
        let j = ((p[2] + self.offset[1]) / self.cell).floor().clamp(0.0, (self.grid - 1) as f64) as usize;
        self.cells[j * self.grid + i]
    }
}

impl Phase {
    pub(crate) fn reset_soldier_feet(&mut self, id: usize) {
        if let Some(sw) = self.swbf2_mut() {
            sw.footsteps[id] = Footsteps::default();
            if self.player.feet.owner == id {
                self.player.feet = Footsteps { owner: id, ..Footsteps::default() };
            }
        }
    }
    pub fn retarget_player(&mut self, own: usize) {
        if self.player.feet.owner == own { return; }
        self.stop(self.player.jet, 0.05); self.stop(self.player.engine, 0.1);
        for id in 0..self.weapon_count { if self.player_weapon_state[id].seen { self.quiet_own_weapon(id); self.player_weapon_state[id] = Default::default(); } }
        self.player = Player { feet: Footsteps { owner: own, ..Default::default() }, ..Default::default() };
    }
    pub fn current_weapon(&self, owner: usize, channel: usize) -> usize {
        (0..self.weapon_count).find(|&id| index(self.weapons[id][w::OWNER]) == owner && self.weapons[id][w::SELECTED] as u32 & (1 << channel) != 0).unwrap_or(NONE)
    }
    /// current_weapon(owner, 0) for every soldier in one pass. The charge
    /// sweep asks it once per soldier, which rescanned every weapon each time.
    /// The lowest matching weapon wins, as in the search above.
    pub fn primary_weapons(&mut self) {
        let owners = self.entity_count; self.primaries[..owners].fill(NONE);
        for id in 0..self.weapon_count {
            let row = &self.weapons[id]; let owner = index(row[w::OWNER]);
            if owner < owners && row[w::SELECTED] as u32 & 1 != 0 && self.primaries[owner] == NONE { self.primaries[owner] = id; }
        }
    }
    /// ports PlayerSounds.surface and GameAudio.materialAt. A hit without
    /// a material box preserves the previous surface rather than resetting it.
    fn surface(&self, player: &mut Footsteps, row: &[f64; e::STRIDE], collision: &mut impl Collision) {
        let p = [row[e::X], row[e::Y], row[e::Z]];
        if self.frame[f::WATER_LEVEL] > p[1] && self.water.over(p) { player.material = 1; return; }
        let Some(hit) = collision.cast([p[0], p[1] + 0.3, p[2]], [0.0, -1.0, 0.0], 1.2) else { return; };
        if hit.terrain { player.material = 0; return; }
        let mut size = f64::INFINITY;
        for b in &self.materials {
            if (0..3).any(|axis| hit.point[axis] < b.min[axis] - 0.3 || hit.point[axis] > b.max[axis] + 0.3) { continue; }
            let volume = (b.max[0] - b.min[0]) * (b.max[1] - b.min[1]) * (b.max[2] - b.min[2]);
            if volume < size { size = volume; player.material = b.group; }
        }
    }
    /// Another soldier's step gives way to all but far quieter sounds: a crowd of them would
    /// otherwise take the voices of the shots and cries around it.
    fn step_ask(&self, sound: usize, owner: usize) -> Ask {
        let mut ask = Ask::new(sound, FOLEY); ask.emitter = owner;
        ask.yields = owner != index(self.frame[f::OWN]);
        ask
    }
    /// ports PlayerSounds.foley. Weapon movement uses its separate handle,
    /// and a failed replacement retains the previous movement voice.
    fn foley(&mut self, player: &Footsteps, class: usize, key: usize, weapon_key: usize) {
        let class = self.swbf2().and_then(|s| s.classes.get(class)).map(|c| c.steps_like).filter(|&like| self.engine.enhanced && like != NONE).unwrap_or(class);
        if let Some(row) = self.foley.iter().find(|row| index(row[fx::CLASS]) == class && row[fx::MATERIAL] as usize == player.material) {
            let ask = self.step_ask(index(row[key]), player.owner); self.play(ask);
        }
        if weapon_key == NONE { return; }
        let own = player.owner == index(self.frame[f::OWN]);
        let weapon = if own { self.current_weapon(player.owner, 0) } else { self.primaries[player.owner] };
        if weapon == NONE { return; }
        let class = index(self.weapons[weapon][w::CLASS]); let handle = self.play(self.step_ask(self.sound(class, weapon_key), player.owner));
        if handle != SILENT {
            let state = if own { &mut self.player_weapon_state[weapon] } else { &mut self.weapon_state[weapon] };
            state.v2 = handle;
            state.seen = true;
        }
    }
    fn flag_foot(&mut self, player: &mut Footsteps, class: usize, foot: usize) {
        player.flags[foot] = true; self.play(self.step_ask(self.sound(class, c::RUSTLE), player.owner));
    }
    fn step_foot(&mut self, player: &mut Footsteps, class: usize, foot: usize, row: &[f64; e::STRIDE], collision: &mut impl Collision) {
        player.flags[foot] = false; self.surface(player, row, collision);
        self.foley(player, class, if foot == 0 { fx::LEFT } else { fx::RIGHT }, if foot == 0 { c::WEAPON_LEFT } else { c::WEAPON_RIGHT });
    }
    /// ports PlayerSounds.updateFeet. Both detectors share flags; the stride
    /// counts full 3D speed, including Classic jumps and jetpack flight.
    fn player_feet(&mut self, player: &mut Footsteps, row: &[f64; e::STRIDE], class: usize, dt: f64, collision: &mut impl Collision) {
        if row[e::ALIVE] == 0.0 || dt <= 0.0 || row[e::DIVE] != 0.0 || row[e::MOUNTED] != 0.0 { return; }
        if self.engine.enhanced && (row[e::AIR] != 0.0 || row[e::GROUNDED] == 0.0) {
            player.flags = [false; 2]; player.previous = [None; 2]; player.stride = 0.0; player.idle = 0.0; return;
        }
        let contact = self.swbf2().and_then(|s| s.classes.get(class)).map_or(0.17, |c| c.min_foot_height);
        let heights = [row[e::FOOT0], row[e::FOOT1]]; let mut planted = false;
        for (foot, &foot_y) in heights.iter().enumerate() {
            if foot_y.is_nan() { continue; }
            let height = foot_y - row[e::Y]; let prev = player.previous[foot]; player.previous[foot] = Some(height);
            let Some(prev) = prev else { continue; };
            if prev - height > 0.3 * dt {
                if !player.flags[foot] && height > player.rearm[foot] { self.flag_foot(player, class, foot); }
            } else if player.flags[foot] && height - prev > 0.3 * dt {
                player.flags[foot] = false;
                if prev < contact { self.step_foot(player, class, foot, row, collision); player.rearm[foot] = prev + 0.05; planted = true; }
            }
            if height > player.rearm[foot] + 0.05 { player.rearm[foot] = f64::NEG_INFINITY; }
        }
        let speed = v8math::hypot3(row[e::VX], row[e::VY], row[e::VZ]); let stopped = speed < 0.1;
        if planted { player.stride = 0.0; player.idle = 0.0; return; }
        if !stopped { player.idle += dt; }
        if !heights[0].is_nan() && !heights[1].is_nan() && player.idle < 0.75 { return; }
        let stride = self.number(class, c::FOOTSTEP_STRIDE, 1.75); let stride = if stride == 0.0 { 1.75 } else { stride };
        player.stride += speed * dt; let flagged = if player.flags[0] { Some(0) } else if player.flags[1] { Some(1) } else { None };
        if let Some(foot) = flagged {
            if player.stride > stride || (stopped && player.stride > 0.0001) { player.stride = if stopped { 0.0 } else { player.stride - stride }; self.step_foot(player, class, foot, row, collision); }
        } else if player.stride > stride / 2.0 { self.flag_foot(player, class, player.next); player.next = 1 - player.next; }
    }
    /// The 2005 game also plays the other soldiers' steps. Use the weapon
    /// index built by scene and the same ground query as for our own feet.
    pub(crate) fn soldier_feet(&mut self, own: usize, dt: f64, collision: &mut impl Collision) {
        if dt <= 0. { return; }
        for id in 0..self.entity_count {
            let row = &self.emitters[id];
            if id == own || row[e::KIND] != 1. { continue; }
            let mut feet = self.swbf2().unwrap().footsteps[id];
            if row[e::ALIVE] == 0. || row[e::REMOVED] != 0. || row[e::MOUNTED] != 0. || row[e::AIR] != 0. {
                feet = Footsteps::default();
            } else {
                let class = index(row[e::CLASS]);
                feet.owner = id;
                let row = *row;
                self.player_feet(&mut feet, &row, class, dt, collision);
            }
            self.swbf2_mut().unwrap().footsteps[id] = feet;
        }
    }
    /// ports PlayerSounds.updateJet/updateDroideka's parameter setters. The
    /// acceleration expression deliberately keeps its original precedence.
    fn player_engine_inputs(&mut self, handle: u64, row: &[f64; e::STRIDE], previous_speed: f64, dt: f64) -> f64 {
        let speed = v8math::hypot3(row[e::VX], row[e::VY], row[e::VZ]);
        let values = [speed, previous_speed - speed / dt.max(0.001), row[e::HEALTH] / if row[e::MAX_HEALTH] == 0.0 { 1.0 } else { row[e::MAX_HEALTH] }];
        for i in 0..3 { let mut inputs = [(0.0, false, false); 7]; inputs[i] = (values[i], false, true); self.inputs(handle, &inputs, true); }
        speed
    }
    /// ports PlayerSounds.update, with the same weapons, scope, movement,
    /// feet and engine order. Retargeting ends only the old looping sounds.
    pub fn player(&mut self, own: usize, dt: f64, collision: &mut impl Collision) {
        if own >= self.entity_count { return; }
        let row = self.emitters[own]; let class = index(row[e::CLASS]); let mut p = self.player;
        if p.feet.owner != own {
            self.stop(p.jet, 0.05); self.stop(p.engine, 0.1);
            for id in 0..self.weapon_count { if self.player_weapon_state[id].seen { self.quiet_own_weapon(id); self.player_weapon_state[id] = Default::default(); } }
            p = Player { feet: Footsteps { owner: own, ..Default::default() }, ..Player::default() };
        }
        for id in 0..self.weapon_count { if index(self.weapons[id][w::OWNER]) == own { self.update_weapon(id, true); } }
        let selected = [row[e::SELECTED0], row[e::SELECTED1]];
        if p.selection_seen && selected != p.selected && row[e::ALIVE] != 0.0 {
            for (channel, (&sel, &prev_sel)) in selected.iter().zip(&p.selected).enumerate() { if sel == prev_sel { continue; } let id = self.current_weapon(own, channel); if id != NONE { self.play_class(index(self.weapons[id][w::CLASS]), c::CHANGE, EFFECTS, own, None, None); } }
        }
        p.selected = selected; p.selection_seen = true;
        for channel in 0..2 {
            let held = row[if channel == 0 { e::FIRING_PRIMARY } else { e::FIRING_SECONDARY }] != 0.0;
            let id = self.current_weapon(own, channel);
            if held && !p.held[channel] && id != NONE && row[e::ALIVE] != 0.0 && row[e::MOUNTED] == 0.0 {
                let weapon = self.weapons[id]; let late = weapon[w::SHOT_DELAY] > 1.0 && weapon[w::WAIT] > 0.0 && weapon[w::SHOT_DELAY] - weapon[w::WAIT] > 1.0;
                if weapon[w::EMPTY] != 0.0 || weapon[w::OVERHEATED] != 0.0 || weapon[w::RELOADING] != 0.0 || late { self.player_weapon_state[id].v1 = self.play_class(index(weapon[w::CLASS]), c::EMPTY, EFFECTS, own, None, None); self.player_weapon_state[id].seen = true; }
            }
            p.held[channel] = held;
        }
        let primary = self.current_weapon(own, 0);
        let zoom_fp = primary != NONE && self.weapons[primary][w::ZOOM_FIRST_PERSON] != 0.0;
        let shown = row[e::ALIVE] != 0.0 && row[e::MOUNTED] == 0.0 && row[e::ZOOM] > 1.0 && (row[e::FIRST_PERSON] != 0.0 || zoom_fp);
        let zoom = if shown && !p.zoom_shown { self.scope_in } else if !shown && p.zoom_shown { self.scope_out } else if shown && row[e::ZOOM_STEP] > p.zoom_level { self.scope_in } else if shown && row[e::ZOOM_STEP] < p.zoom_level { self.scope_out } else { NONE };
        self.play(Ask::new(zoom, INTERFACE)); p.zoom_shown = shown; p.zoom_level = row[e::ZOOM_STEP];
        if row[e::KIND] != 2.0 {
            let air = row[e::AIR]; let posture = row[e::POSTURE]; let dive = row[e::DIVE] != 0.0;
            if p.moves_seen && row[e::ALIVE] != 0.0 {
                if air != p.air || posture != p.posture || dive != p.dive { self.surface(&mut p.feet, &row, collision); }
                if air == 1.0 && p.air != 1.0 { self.foley(&p.feet, class, fx::JUMP, c::JUMP); }
                if air == 0.0 && p.air == 2.0 { self.foley(&p.feet, class, fx::BODYFALL, NONE); }
                else if air == 0.0 && p.air != 0.0 { self.foley(&p.feet, class, fx::LAND, c::LAND); }
                if dive && !p.dive { self.foley(&p.feet, class, fx::ROLL, c::ROLL); }
                if air == 0.0 && p.air == 0.0 && !dive && !p.dive && posture != p.posture {
                    let (key, weapon) = if posture == 1.0 { (fx::SQUAT, c::SQUAT) } else if posture == 2.0 { (fx::PRONE, c::PRONE) } else { (fx::STAND, c::STAND) }; self.foley(&p.feet, class, key, weapon);
                }
            }
            p.moves_seen = true; p.air = air; p.posture = posture; p.dive = dive;
            self.player_feet(&mut p.feet, &row, class, dt, collision);
        }
        let droideka = row[e::KIND] == 2.0;
        let on = if droideka { row[e::MODE] == 11.0 || row[e::MODE] == 12.0 } else { row[e::AIR] == 3.0 && row[e::ALIVE] != 0.0 };
        let present = if droideka { p.engine_present } else { p.jet_present };
        let mut handle = if droideka { p.engine } else { p.jet }; let mut active = present;
        let mut speed = if droideka { p.engine_speed } else { p.jet_speed }; let mut off = if droideka { p.engine_off } else { p.jet_off };
        if on && !present && row[e::ALIVE] != 0.0 {
            self.play_class(class, c::TURN_ON, FOLEY, own, None, None);
            let mut ask = Ask::new(self.sound(class, c::ENGINE), FOLEY); ask.emitter = own; handle = self.parameterized(ask); active = true; speed = 0.0; off = None;
        }
        if active {
            speed = self.player_engine_inputs(handle, &row, speed, dt);
            if !on {
                let left = off.unwrap_or(self.number(class, c::TURN_OFF_TIME, 3.0)) - dt; off = Some(left);
                if left <= 0.0 { self.play_class(class, c::TURN_OFF, FOLEY, own, None, None); self.stop(handle, if droideka { 0.1 } else { 0.05 }); active = false; handle = SILENT; }
            } else { off = None; }
        }
        if droideka {
            p.engine = handle; p.engine_present = active; p.engine_speed = speed; p.engine_off = off;
            for i in 0..3 {
                let h = row[[e::FOOT0, e::FOOT1, e::FOOT2][i]];
                if h.is_nan() || row[e::ALIVE] == 0.0 || on { p.legs[i] = None; continue; }
                let height = h - row[e::Y]; let before = p.legs[i]; p.legs[i] = Some(height);
                if before.is_some_and(|p| p >= 0.48) && height < 0.48 { self.play_class(class, [c::DK_STEP0, c::DK_STEP1, c::DK_STEP2][i], FOLEY, own, None, None); }
            }
            if row[e::SHIELD] > 0.0 && !p.shield { self.play_class(index(row[e::SHIELD]), c::FIRE, EFFECTS, own, None, None); }
            p.shield = row[e::SHIELD] > 0.0;
        } else { p.jet = handle; p.jet_present = active; p.jet_speed = speed; p.jet_off = off; }
        self.player = p;
    }
}
