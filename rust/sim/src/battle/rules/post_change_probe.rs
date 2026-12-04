//! Observations and poses around the change of unit and the hero offer, for tests and tools; nothing in a
//! battle reads or calls them.
use crate::gen::{F3Action, F3Change, F3UnitKey, F3WeaponField};
use crate::world::owner::World;

/// A player's soldier as the world holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct SoldierProbe {
    pub class: String,
    pub generation: f64,
    pub alive: bool,
    pub health: f64,
    pub max_health: f64,
    pub position: [f64; 3],
    pub yaw: f64,
    pub team: f64,
    /// The character's counted deaths.
    pub deaths: f64,
    /// His team's reinforcements.
    pub tickets: f64,
    /// Each weapon that runs out: its spare magazines, the loaded one's part, the magazines it holds full, its
    /// channel.
    pub ammo: Vec<(f64, f64, f64, f64)>,
}

impl World {
    /// The places (in the battle's character list) of its humans.
    pub fn probe_human_places(&self) -> Vec<usize> {
        let s = &self.sim.store;
        s.spawning.characters.iter().enumerate().filter(|(_, &c)| s.character.get(c).is_some_and(|c| c.human)).map(|(i, _)| i).collect()
    }

    /// The place of the human named `name`.
    pub fn probe_place_named(&self, name: &str) -> Option<usize> {
        let s = &self.sim.store;
        s.spawning.characters.iter().position(|&c| s.character.get(c).is_some_and(|c| {
            c.human && c.name.is_some_and(|n| self.sim.strings.units(n).iter().copied().eq(name.encode_utf16()))
        }))
    }

    /// The living soldier of the character at `place`, if he has one.
    pub fn probe_soldier(&mut self, place: usize) -> Option<SoldierProbe> {
        let character = *self.sim.store.spawning.characters.get(place)?;
        let unit = super::hero_award::live_body(self, character)?;
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let s = &self.sim.store;
        let c = s.character.get(character)?;
        let u = s.unit.get(unit)?;
        let p = u.position();
        let ammo = u.combat.weapons.iter().filter_map(|weapon| {
            let most = weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::Ammo).num();
            (!weapon.bottomless && most > 0.0 && weapon.reserve.is_finite()).then_some((weapon.reserve, weapon.clip, most, weapon.channel(&defs.weapons)))
        }).collect();
        Some(SoldierProbe {
            class: String::from_utf16_lossy(self.sim.strings.units(u.class_name)),
            generation: u.generation,
            alive: u.alive && !u.combat.dead,
            health: u.combat.health,
            max_health: u.combat.max_health,
            position: [p.x, p.y, p.z],
            yaw: u.aim_yaw(),
            team: c.team,
            deaths: c.deaths,
            tickets: crate::battle::spawning::tickets(s, c.team),
            ammo,
        })
    }

    /// The classes of the roster of the team of the character at `place`, and whether each is the hero.
    pub fn probe_roster(&self, place: usize) -> Vec<(String, bool)> {
        let s = &self.sim.store;
        let Some(team) = s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team) else { return Vec::new() };
        s.spawning.teams.iter().find(|t| t.index == team).map_or_else(Vec::new, |t| {
            t.classes.iter().map(|c| (String::from_utf16_lossy(self.sim.strings.units(c.name)), c.hero)).collect()
        })
    }

    /// Puts the living soldier of the character at `place` in the capture region of a post his team holds,
    /// a few metres from its centre and facing it, as a player walks up to it. The post's name.
    pub fn probe_pose_at_post(&mut self, place: usize) -> Option<String> {
        let character = *self.sim.store.spawning.characters.get(place)?;
        let unit = super::hero_award::live_body(self, character)?;
        let s = &self.sim.store;
        let team = s.unit.get(unit)?.team;
        let mut found = None;
        'posts: for &r in &s.command_posts.posts {
            let Some(post) = s.post.get(r) else { continue };
            if !post.active || post.team != team || post.capture.is_none() {
                continue;
            }
            let [x, y, z] = post.position;
            for distance in [2.0, 3.0, 1.5, 4.0] {
                for step in 0..8 {
                    let angle = f64::from(step) * std::f64::consts::FRAC_PI_4;
                    let at = three::Vector3::new(x + distance * v8math::sin(angle), y, z + distance * v8math::cos(angle));
                    if crate::battle::posts::contains(post, &at) {
                        // Facing the centre: the way from him to it.
                        let yaw = v8math::atan2(x - at.x, z - at.z);
                        found = Some((post.name, [at.x, at.y, at.z], yaw));
                        break 'posts;
                    }
                }
            }
        }
        // No capture region of his team's (a CTF base): the game's second pass, within the post's SwitchClassRadius.
        if found.is_none() {
            for &r in &s.command_posts.posts {
                let Some(post) = s.post.get(r) else { continue };
                if post.active && post.team == team && post.switch_class_radius > 0.0 && post.ai.is_some() {
                    let [x, y, z] = post.position;
                    let distance = v8math::min(2.0, post.switch_class_radius * 0.5);
                    let at = three::Vector3::new(x, y, z + distance);
                    found = Some((post.name, [at.x, at.y, at.z], v8math::atan2(x - at.x, z - at.z)));
                    break;
                }
            }
        }
        let (name, at, yaw) = found?;
        let key = F3UnitKey::of(unit, s.unit.get(unit)?);
        F3Change { key, action: F3Action::BodySpawn, vector: at, value: yaw, ..Default::default() }
            .put(crate::units::f3::command_row_in(&mut self.units), &mut Vec::new());
        crate::units::f3::f3_command_in(self);
        Some(String::from_utf16_lossy(self.sim.strings.units(name)))
    }

    /// Sets each weapon of the living soldier at `place` that runs out to `load(index, reserve, clip, most)`
    /// (spare magazines, the loaded one's part), and his health to `health` (when given).
    pub fn probe_load(&mut self, place: usize, health: Option<f64>, load: impl Fn(usize, f64, f64, f64) -> (f64, f64)) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(unit) = super::hero_award::live_body(self, character) else { return false };
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let Some(u) = self.sim.store.unit.get(unit) else { return false };
        let key = F3UnitKey::of(unit, u);
        let loads: Vec<(u32, f64, f64)> = u.combat.weapons.iter().enumerate().filter_map(|(i, weapon)| {
            let most = weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::Ammo).num();
            (!weapon.bottomless && most > 0.0 && weapon.reserve.is_finite()).then(|| {
                let (reserve, clip) = load(i, weapon.reserve, weapon.clip, most);
                (i as u32, reserve, clip)
            })
        }).collect();
        let mut changes = Vec::new();
        for (index, reserve, clip) in loads {
            changes.push(F3Change { key: key.clone(), action: F3Action::WeaponField, field: F3WeaponField::Reserve as u32, index, value: reserve, ..Default::default() });
            changes.push(F3Change { key: key.clone(), action: F3Action::WeaponField, field: F3WeaponField::Clip as u32, index, value: clip, ..Default::default() });
        }
        if let Some(value) = health {
            changes.push(F3Change { key: key.clone(), action: F3Action::Health, value, ..Default::default() });
        }
        for change in changes {
            change.put(crate::units::f3::command_row_in(&mut self.units), &mut Vec::new());
            crate::units::f3::f3_command_in(self);
        }
        true
    }

    /// The team of the character at `place`.
    pub fn probe_team(&self, place: usize) -> Option<f64> {
        let s = &self.sim.store;
        s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team)
    }

    /// How many entries the world keeps about changes of unit of the character at `place` (every list keyed
    /// by him).
    pub fn probe_change_entries(&self, place: usize) -> usize {
        let Some(&r) = self.sim.store.spawning.characters.get(place) else { return 0 };
        let b = &self.battle;
        b.post_change_at.iter().filter(|(c, _)| *c == r).count()
            + b.post_change_chain.iter().filter(|e| e.character == r).count()
            + b.held_choice.iter().filter(|&&c| c == r).count()
    }

    /// How many strings the world has interned.
    pub fn probe_strings(&self) -> usize {
        self.sim.strings.list.len()
    }

    /// For each team: the place an offer of its hero is open to, the place holding its hero, and whether he is
    /// on the field.
    pub fn probe_hero_teams(&self) -> [(Option<usize>, Option<usize>, bool); 3] {
        let places = &self.sim.store.spawning.characters;
        let place = |c: Option<crate::store::Ref<crate::gen::Character>>| c.and_then(|c| places.iter().position(|&p| p == c));
        self.battle.hero_award.as_ref().map_or([(None, None, false); 3], |award| {
            award.sides().map(|(offer, holder, fielded)| (place(offer), place(holder), fielded))
        })
    }

    /// Ends the battle now (a team won), as its rules would.
    pub fn probe_decide_battle(&mut self) {
        self.sim.store.battle.over = true;
        self.sim.store.battle.game_over = true;
    }
}

/// A command post as the change of unit reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct PostProbe {
    pub name: String,
    pub team: f64,
    pub active: bool,
    /// It has a capture region (the change's first pass).
    pub capture: bool,
    /// Its SwitchClassRadius (the second pass), 0 for none.
    pub switch_radius: f64,
    /// Its spawn table: none at all, or whether it has a spawn path or class spawn points.
    pub spawn_table: Option<bool>,
}

impl World {
    /// Every command post of the battle.
    pub fn probe_posts(&self) -> Vec<PostProbe> {
        let s = &self.sim.store;
        s.command_posts.posts.iter().filter_map(|&r| s.post.get(r)).map(|p| PostProbe {
            name: String::from_utf16_lossy(self.sim.strings.units(p.name)),
            team: p.team,
            active: p.active,
            capture: p.capture.is_some(),
            switch_radius: p.switch_class_radius,
            spawn_table: p.ai.as_ref().map(|ai| ai.spawn_path.as_ref().is_some_and(|path| path.present) || ai.class_spawn_points > 0.0),
        }).collect()
    }
}

impl World {
    /// Lifts the living soldier at `place` one metre off the ground, in a jump or (`jets`) on his jets.
    pub fn probe_airborne(&mut self, place: usize, jets: bool) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(unit) = super::hero_award::live_body(self, character) else { return false };
        let Some(u) = self.sim.store.unit.get_mut(unit) else { return false };
        let crate::gen::UnitBody::Soldier(s) = &mut u.soldier else { return false };
        s.position[1] += 1.0;
        s.grounded = false;
        s.air = Some(if jets { crate::gen::Air::Jet } else { crate::gen::Air::Jump });
        true
    }

    /// The living soldier at `place`'s hit shapes as they stand now: the middle of their bounding sphere and
    /// whether they were made for this tick's pose (no stale shapes left from another place).
    pub fn probe_shapes(&self, place: usize) -> Option<([f64; 3], bool)> {
        let character = *self.sim.store.spawning.characters.get(place)?;
        let unit = super::hero_award::live_body(self, character)?;
        let u = self.sim.store.unit.get(unit)?;
        let c = &u.bounds.center;
        Some((*c, u.spheres_tick == u.tick_count))
    }

    /// Gives the battle's first flag to the character at `place`, as if he had taken it.
    pub fn probe_give_flag(&mut self, place: usize) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(ctf) = crate::battle::f4_tail::event_rules_mut(self).and_then(|rules| rules.ctf_mut()) else { return false };
        let Some(flag) = ctf.flags.first_mut() else { return false };
        flag.carrier = Some(character);
        flag.dropped = false;
        true
    }

    /// Each flag: the place carrying it, and whether it lies dropped.
    pub fn probe_flags(&self) -> Vec<(Option<usize>, bool)> {
        let places = &self.sim.store.spawning.characters;
        self.event_rules().and_then(|rules| rules.ctf()).map_or_else(Vec::new, |ctf| {
            ctf.flags.iter().map(|f| (f.carrier.and_then(|c| places.iter().position(|&p| p == c)), f.dropped)).collect()
        })
    }
}

impl World {
    /// Puts the living soldier at `place` exactly at `feet` facing `yaw`, standing (no ground search).
    pub fn probe_pose_exact(&mut self, place: usize, feet: [f64; 3], yaw: f64) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(unit) = super::hero_award::live_body(self, character) else { return false };
        let Some(u) = self.sim.store.unit.get_mut(unit) else { return false };
        let crate::gen::UnitBody::Soldier(s) = &mut u.soldier else { return false };
        s.position = feet;
        s.velocity = [0.0; 3];
        s.aim_yaw = yaw;
        s.grounded = true;
        s.air = None;
        true
    }

    /// A spot in the capture region of a post of the soldier at `place`'s team, on the ground, from which he faces
    /// the post: under something less than 1.4 m above his feet: map geometry (`under_vehicle` false) or a
    /// vehicle (true). His feet and the yaw that faces the post.
    pub fn probe_awkward_spot(&mut self, place: usize, under_vehicle: bool) -> Option<([f64; 3], f64)> {
        let character = *self.sim.store.spawning.characters.get(place)?;
        let unit = super::hero_award::live_body(self, character)?;
        let team = self.sim.store.unit.get(unit)?.team;
        let world = crate::units::f3::collision_world_in(&self.units);
        let posts: Vec<(crate::store::Ref<crate::gen::Post>, [f64; 3])> = self.sim.store.command_posts.posts.iter().copied()
            .filter_map(|r| self.sim.store.post.get(r).filter(|p| p.active && p.team == team && p.capture.is_some()).map(|p| (r, p.position)))
            .collect();
        let vehicles: Vec<[f64; 3]> = self.sim.store.vehicle.iter().filter(|(_, v)| v.alive).map(|(_, v)| v.position).collect();
        let down = three::Vector3::new(0.0, -1.0, 0.0);
        let up = three::Vector3::new(0.0, 1.0, 0.0);
        for (post, [cx, cy, cz]) in posts {
            let mut spots = Vec::new();
            if under_vehicle {
                for [vx, _, vz] in &vehicles {
                    for i in -7..=7 {
                        for j in -7..=7 {
                            spots.push((vx + f64::from(i) * 0.6, vz + f64::from(j) * 0.6));
                        }
                    }
                }
            } else {
                for i in -15..=15 {
                    for j in -15..=15 {
                        spots.push((cx + f64::from(i), cz + f64::from(j)));
                    }
                }
            }
            for (x, z) in spots {
                let (top, span) = if under_vehicle { (cy + 6.0, 18.0) } else { (cy + 3.0, 12.0) };
                let Some(ground) = crate::units::native::cast_static_in(self, world, &three::Vector3::new(x, top, z), &down, span, true) else { continue };
                if under_vehicle && ground.normal.y <= crate::movement::soldier::STEEP_NORMAL {
                    continue;
                }
                let feet = three::Vector3::new(x, ground.point.y, z);
                let p = self.sim.store.post.get(post)?;
                if !crate::battle::posts::contains(p, &feet) {
                    continue;
                }
                let yaw = v8math::atan2(cx - x, cz - z);
                let from = three::Vector3::new(x, feet.y + 0.1, z);
                let far = if under_vehicle { 8.0 } else { 1.4 };
                let any = crate::units::native::cast_static_in(self, world, &from, &up, far, false);
                let fixed = crate::units::native::cast_static_in(self, world, &from, &up, far, true);
                if under_vehicle {
                    if let Some(hit) = any {
                        if fixed.is_none() && hit.distance >= 0.5 {
                            let mask = bfe_content::collision::mask::SOLDIER;
                            let parts = crate::movement::soldier::standing_parts([x, feet.y, z], yaw);
                            let clear = parts.iter().all(|&(centre, r)| !crate::collision::spheres::overlaps_sphere_masked(
                                &mut self.collision.state, world, centre, r - crate::movement::soldier::STAND_SLACK, None, self.movement.flags(), mask));
                            if clear {
                                return Some(([x, feet.y, z], yaw));
                            }
                        }
                    }
                } else if fixed.is_some() {
                    return Some(([x, feet.y, z], yaw));
                }
            }
        }
        None
    }

    /// The character at `place` asks to change unit to `class` now (between ticks, as a 2005 record is taken),
    /// in either game: the post, or why the rule refuses.
    pub fn probe_change(&mut self, place: usize, class: &str) -> Result<String, &'static str> {
        let character = *self.sim.store.spawning.characters.get(place).ok_or("no place")?;
        let post = self.change_unit_at_post(character, class, None)?;
        Ok(String::from_utf16_lossy(self.sim.strings.units(post)))
    }

    /// The class names of the battle's registry for the team of the character at `place` (2004 rosters live in
    /// the battle tail).
    pub fn probe_tail_roster(&self, place: usize) -> Vec<String> {
        let s = &self.sim.store;
        let Some(team) = s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team) else { return Vec::new() };
        crate::battle::f4_tail::roster_of(&self.battle, team)
            .map_or_else(Vec::new, |r| r.iter().map(|&c| String::from_utf16_lossy(self.sim.strings.units(c))).collect())
    }
}

impl World {
    /// Sets the reinforcements of the team of the character at `place` to `count`.
    pub fn probe_set_tickets(&mut self, place: usize, count: f64) -> bool {
        let s = &mut self.sim.store;
        let Some(team) = s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team) else { return false };
        if s.battle.reinforcements.at(team).is_some() {
            s.battle.reinforcements.set(team, count);
        } else if let Some(row) = s.spawning.teams.iter_mut().find(|t| t.index == team) {
            row.tickets = count;
        } else {
            return false;
        }
        true
    }
}

impl World {
    /// Sets the reinforcements of the team of the character at `place` to its living soldiers less one (at least
    /// one): the count from which round 3's leftover gate refused every change. The count set and the living.
    pub fn probe_tickets_below_living(&mut self, place: usize) -> Option<(f64, f64)> {
        let s = &self.sim.store;
        let team = s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team)?;
        let living = s.spawning.teams.iter().find(|t| t.index == team)?.living;
        let count = v8math::max(living - 1.0, 1.0);
        self.probe_set_tickets(place, count).then_some((count, living))
    }
}

impl World {
    /// How many living soldiers the team of the character at `place` counts.
    pub fn probe_living(&self, place: usize) -> f64 {
        let s = &self.sim.store;
        let Some(team) = s.spawning.characters.get(place).and_then(|&c| s.character.get(c)).map(|c| c.team) else { return 0.0 };
        s.spawning.teams.iter().find(|t| t.index == team).map_or(0.0, |t| t.living)
    }
}

/// A player's body as the change of unit reads it and carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyProbe {
    pub droideka: bool,
    pub position: [f64; 3],
    pub previous: [f64; 3],
    pub settled: [f64; 3],
    /// A soldier's posture (0 standing, 1 crouched, 2 prone); a droideka's mode.
    pub posture: f64,
    pub grounded: bool,
    /// A droideka's shield and its most.
    pub shield: Option<(f64, f64)>,
    /// A 2005 life's energy and its most.
    pub energy: Option<(f64, f64)>,
    /// A jet trooper's fuel.
    pub fuel: Option<f64>,
    /// Each weapon that heats: its heat, whether it is overheated, its channel.
    pub heat: Vec<(f64, bool, f64)>,
    /// The seconds left of a burn and of a poison on this life.
    pub burn: Option<f64>,
    pub poison: Option<f64>,
}

impl World {
    fn probe_unit(&self, place: usize) -> Option<crate::store::Ref<crate::gen::Unit>> {
        let character = *self.sim.store.spawning.characters.get(place)?;
        super::hero_award::live_body(self, character)
    }

    /// The spawn points of the post named `name` a soldier is set down at there (its spawn path, else its class
    /// spawn points), feet only.
    pub fn probe_spawn_points(&self, name: &str) -> Vec<[f64; 3]> {
        let s = &self.sim.store;
        let named = |id: &crate::store::StrId| self.sim.strings.units(*id).iter().copied().eq(name.encode_utf16());
        let Some(ai) = s.command_posts.posts.iter().filter_map(|&r| s.post.get(r)).find(|p| named(&p.name)).and_then(|p| p.ai.as_ref()) else {
            return Vec::new();
        };
        let path = ai.spawn_path.as_ref().filter(|path| path.present && !path.points.is_empty()).map(|path| &path.points);
        path.unwrap_or(&ai.class_spawn_world).iter().map(|at| [at[0], at[1], at[2]]).collect()
    }

    /// Plays the battle Enhanced (`on`) or Classic from now, whatever its AI setting.
    pub fn probe_enhanced(&mut self, on: bool) {
        crate::battle::f4_tail::set_enhanced(&mut self.battle, on);
    }

    /// The tick the living soldier at `place` entered his spawn protection (none: he has none).
    pub fn probe_protection(&self, place: usize) -> Option<u32> {
        crate::units::f3::spawn_entry_in(&self.units, self.probe_unit(place)?.slot)
    }

    /// The living body of the character at `place`.
    pub fn probe_body(&mut self, place: usize) -> Option<BodyProbe> {
        use crate::gen::UnitBody;
        let unit = self.probe_unit(place)?;
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let u = self.sim.store.unit.get(unit)?;
        let life = crate::combat::powers::key::LifeKey::of(unit, u);
        let heat = u.combat.weapons.iter().filter(|weapon| {
            weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::HeatPerShot).or(0.0) > 0.0
        }).map(|weapon| (weapon.heat, weapon.overheated, weapon.channel(&defs.weapons))).collect();
        let has_jet = self.units.infantry.as_ref().is_some_and(|inf| inf.class_has_jetpack(u.class_name));
        let soldier_energy = self.units.infantry.as_ref()
            .and_then(|inf| inf.life_state(unit, u.generation, u.class_name))
            .or_else(|| self.movement.swbf2.state(unit.slot, u.generation, u.class_name))
            .filter(|(t, _)| t.energy_capacity > 0.0)
            .map(|(t, s)| (s.energy, t.energy_capacity));
        let effects = &self.combat.power_effects;
        let (burn, poison) = (effects.burning(life).map(|b| b.seconds), effects.poisoned(life).map(|p| p.seconds));
        Some(match &u.soldier {
            UnitBody::Soldier(s) => BodyProbe {
                droideka: false, position: s.position, previous: s.previous, settled: s.settled, posture: f64::from(s.posture as u8),
                grounded: s.grounded, shield: None, energy: soldier_energy,
                fuel: (s.jet.recharge > 0.0 || has_jet).then_some(s.fuel), heat, burn, poison,
            },
            UnitBody::Droideka(d) => BodyProbe {
                droideka: true, position: d.position, previous: d.previous, settled: d.settled, posture: d.mode, grounded: d.grounded,
                shield: d.shield.as_ref().map(|s| (s.value, s.max)),
                energy: crate::units::module::droideka_energy_in(&self.units, unit.slot),
                fuel: None, heat, burn, poison,
            },
        })
    }

    /// Whether the living body at `place` is inside anything: a soldier part of his posture, or a droideka sphere,
    /// 0.1 m smaller than it is, meets geometry (a droideka's spheres the buildings and bodies, its feet the
    /// terrain more than 0.1 m above them).
    pub fn probe_inside(&mut self, place: usize) -> Option<bool> {
        use crate::gen::UnitBody;
        let unit = self.probe_unit(place)?;
        let u = self.sim.store.unit.get(unit)?;
        let world = crate::units::f3::collision_world_in(&self.units);
        let mask = bfe_content::collision::mask::SOLDIER;
        let p = u.position();
        let (at, yaw) = ([p.x, p.y, p.z], u.aim_yaw());
        match &u.soldier {
            UnitBody::Soldier(s) => {
                let posture = crate::movement::soldier::Posture::from_code(f64::from(s.posture as u8))?;
                let parts: Vec<_> = crate::movement::soldier::parts_at(posture, at, yaw).collect();
                Some(parts.into_iter().any(|(centre, r)| crate::collision::spheres::overlaps_sphere_masked(
                    &mut self.collision.state, world, centre, r - 0.1, None, self.movement.flags(), mask)))
            }
            UnitBody::Droideka(d) => {
                let spheres = crate::units::droideka::standing_spheres(at, d.aim_yaw + d.legs, d.ball_radius, 0.1);
                let built = spheres.iter().any(|&(centre, r)| crate::collision::spheres::overlaps_built_masked(
                    &self.collision.state, world, centre, r, self.movement.flags(), mask));
                let terrain = crate::collision::spheres::ground(&mut self.collision.state, world, at[0], at[2], at[1] + 3.0)
                    .is_some_and(|(height, _)| height > at[1] + 0.1);
                Some(built || terrain)
            }
        }
    }

    /// Puts the living body at `place` exactly at `feet` facing `yaw`, still and on the ground, in `posture` (a
    /// soldier's: 0 standing, 1 crouched, 2 prone).
    pub fn probe_pose_body(&mut self, place: usize, feet: [f64; 3], yaw: f64, posture: u8) -> bool {
        use crate::gen::{Posture, UnitBody};
        let Some(unit) = self.probe_unit(place) else { return false };
        let Some(u) = self.sim.store.unit.get_mut(unit) else { return false };
        match &mut u.soldier {
            UnitBody::Soldier(s) => {
                (s.position, s.previous, s.settled, s.velocity, s.aim_yaw, s.grounded, s.air) = (feet, feet, feet, [0.0; 3], yaw, true, None);
                s.posture = match posture { 1 => Posture::Crouch, 2 => Posture::Prone, _ => Posture::Stand };
            }
            UnitBody::Droideka(d) => {
                (d.position, d.previous, d.settled, d.velocity, d.aim_yaw, d.legs, d.grounded) = (feet, feet, feet, [0.0; 3], yaw, 0.0, true);
            }
        }
        crate::units::f3::invalidate_bounds_in(&mut self.units, unit.slot);
        true
    }

    /// A spot of the kind named, in the capture region of a post of the team of the body at `place`, from which he
    /// faces the post: his feet and that yaw. Kinds: "ceiling" (something fixed 1.2 to 1.9 m above the feet), "ledge"
    /// (a drop of more than 1.5 m within 0.6 m), "wall" (a wall 0.5 to 1.2 m away at 1 m up), "parapet" (something
    /// 0.5 to 1.2 m away at 0.5 m up, nothing at 1.4 m), "slope" (ground of 36 to 44 degrees), "stairs" (level
    /// ground with two steps up or down within 0.8 m).
    pub fn probe_find_spot(&mut self, place: usize, kind: &str) -> Option<([f64; 3], f64)> {
        use crate::units::native::cast_static_in;
        let unit = self.probe_unit(place)?;
        let team = self.sim.store.unit.get(unit)?.team;
        let world = crate::units::f3::collision_world_in(&self.units);
        let posts: Vec<(crate::store::Ref<crate::gen::Post>, [f64; 3])> = self.sim.store.command_posts.posts.iter().copied()
            .filter_map(|r| self.sim.store.post.get(r).filter(|p| p.active && p.team == team && p.capture.is_some()).map(|p| (r, p.position)))
            .collect();
        let v = three::Vector3::new;
        let down = v(0.0, -1.0, 0.0);
        let ways: Vec<three::Vector3> = (0..8).map(|i| {
            let a = f64::from(i) * std::f64::consts::FRAC_PI_4;
            v(v8math::sin(a), 0.0, v8math::cos(a))
        }).collect();
        for (post, [cx, cy, cz]) in posts {
            for i in -14..=14 {
                for j in -14..=14 {
                    let (x, z) = (cx + f64::from(i) * 0.75, cz + f64::from(j) * 0.75);
                    let Some(ground) = cast_static_in(self, world, &v(x, cy + 3.0, z), &down, 12.0, true) else { continue };
                    let feet = v(x, ground.point.y, z);
                    if !self.sim.store.post.get(post).is_some_and(|p| crate::battle::posts::contains(p, &feet)) {
                        continue;
                    }
                    let yaw = v8math::atan2(cx - x, cz - z);
                    let level = ground.normal.y > 0.95;
                    let height_at = |w: &mut World, dx: f64, dz: f64| {
                        cast_static_in(w, world, &v(x + dx, feet.y + 0.9, z + dz), &down, 3.0, true).map(|hit| (hit.point.y - feet.y, hit.normal.y))
                    };
                    // Require solid ground under the standing soldier's lower sphere (0.15 m ahead) so a narrow
                    // prop or railing where a soldier immediately falls is not treated as a standing spot.
                    let (sin, cos) = (v8math::sin(yaw), v8math::cos(yaw));
                    if !height_at(self, sin * 0.15, cos * 0.15).is_some_and(|(dy, n)| dy.abs() < 0.25 && n > 0.72) {
                        continue;
                    }
                    let found = match kind {
                        "open" => {
                            let ball = 0.65;
                            let mask = bfe_content::collision::mask::SOLDIER;
                            let slack = crate::movement::soldier::STAND_SLACK;
                            let spheres = crate::units::droideka::standing_spheres([x, feet.y, z], yaw, ball, slack);
                            let built = spheres.iter().any(|&(centre, r)| crate::collision::spheres::overlaps_built_masked(
                                &self.collision.state, world, centre, r, self.movement.flags(), mask));
                            let parts = crate::movement::soldier::standing_parts([x, feet.y, z], yaw);
                            let s_overlap = parts.iter().any(|&(centre, r)| crate::collision::spheres::overlaps_sphere_masked(
                                &mut self.collision.state, world, centre, r - slack, None, self.movement.flags(), mask));
                            level && !built && !s_overlap && crate::units::droideka::room_to_stand_at([x, feet.y, z], |o, d, f| {
                                crate::units::native::cast_in(self, world, o, d, f)
                            })
                        }
                        "ceiling" => {
                            let up = cast_static_in(self, world, &v(x, feet.y + 0.1, z), &v(0.0, 1.0, 0.0), 1.8, true);
                            level && up.is_some_and(|hit| hit.distance > 1.1)
                        }
                        "ledge" => level && ways.iter().any(|w| {
                            height_at(self, w.x * 0.6, w.z * 0.6).is_none_or(|(dy, _)| dy < -1.5)
                                && height_at(self, -w.x * 0.45, -w.z * 0.45).is_some_and(|(dy, n)| dy.abs() < 0.1 && n > 0.95)
                                && height_at(self, w.z * 0.35, -w.x * 0.35).is_some_and(|(dy, n)| dy.abs() < 0.1 && n > 0.95)
                                && height_at(self, -w.z * 0.35, w.x * 0.35).is_some_and(|(dy, n)| dy.abs() < 0.1 && n > 0.95)
                        }),
                        "wall" | "parapet" => level && ways.iter().any(|w| {
                            let low = if kind == "wall" { 1.0 } else { 0.5 };
                            let near = cast_static_in(self, world, &v(x, feet.y + low, z), w, 1.2, true)
                                .is_some_and(|hit| hit.distance > 0.5 && hit.normal.y.abs() < 0.3);
                            let above = cast_static_in(self, world, &v(x, feet.y + 1.4, z), w, 1.5, true).is_some();
                            near && (kind == "wall" || !above)
                        }),
                        "slope" => (0.72..0.82).contains(&ground.normal.y),
                        "stairs" => level && ways.iter().any(|w| {
                            let one = height_at(self, w.x * 0.35, w.z * 0.35);
                            let two = height_at(self, w.x * 0.75, w.z * 0.75);
                            matches!((one, two), (Some((a, na)), Some((b, nb)))
                                if (0.12..0.4).contains(&a.abs()) && (0.3..0.8).contains(&b.abs()) && a * b > 0.0 && na > 0.95 && nb > 0.95)
                        }),
                        _ => false,
                    };
                    if found {
                        return Some(([x, feet.y, z], yaw));
                    }
                }
            }
        }
        None
    }

    /// Takes away the living body at `place`'s control in the way named: "lock" (getting up), "dive", "landing",
    /// "roll", "tumble", "unsupported" (the moment before a fall), "grab" (a creature's), "choke" (a power's hold),
    /// "recon" (flying a recon droid), "ball" (a droideka rolled up), "ball jump" (a droideka in the air going up),
    /// "falling" (a droideka falling). Whether it applies to that body.
    pub fn probe_incapacitate(&mut self, place: usize, how: &str) -> bool {
        use crate::gen::UnitBody;
        use crate::movement::soldier::swbf2;
        let Some(unit) = self.probe_unit(place) else { return false };
        let Some(u) = self.sim.store.unit.get(unit) else { return false };
        let (generation, class, life) = (u.generation, u.class_name, crate::combat::powers::key::LifeKey::of(unit, u));
        let swbf2_state = |w: &mut World, change: &dyn Fn(&mut swbf2::State)| {
            let pair = w.units.infantry.as_ref()
                .and_then(|inf| inf.life_state(unit, generation, class))
                .or_else(|| w.movement.swbf2.state(unit.slot, generation, class));
            let Some((_, mut state)) = pair else { return false };
            change(&mut state);
            if let Some(inf) = w.units.infantry.as_mut() {
                inf.set_life_state(unit, generation, class, state);
            }
            w.movement.swbf2.store(unit.slot, generation, class, state);
            true
        };
        match how {
            "landing" => return swbf2_state(self, &|s| s.land_cooldown = 0.3),
            "roll" => return swbf2_state(self, &|s| s.roll = Some(swbf2::Roll { direction: swbf2::RollDirection::Forward, elapsed: 0.1 })),
            "tumble" => return swbf2_state(self, &|s| s.tumble = Some(swbf2::Tumble { phase: swbf2::TumblePhase::Landed, elapsed: 0.1,
                air_time: 0.0, angle: 0.0, spin_rate: 0.0, front: true, bounce: false, fly_dir: 0, heading_offset: 0.0, cycle_phase: 0.0, dead: false })),
            "unsupported" => return swbf2_state(self, &|s| s.unsupported_time = Some(0.1)),
            "choke" => {
                self.combat.power_effects.hold(life, life, [0.0; 3], 0);
                return self.combat.power_effects.held(life).is_some();
            }
            _ => {}
        }
        let Some(u) = self.sim.store.unit.get_mut(unit) else { return false };
        match (how, &mut u.soldier) {
            ("grab", _) => u.held = crate::store::Nullable::Value(crate::gen::Held { since: 0.0, ..Default::default() }),
            ("recon", _) => u.remotes_active = Some(true),
            ("lock", UnitBody::Soldier(s)) => s.lock = 0.5,
            ("dive", UnitBody::Soldier(s)) => s.dive = 0.3,
            ("ball", UnitBody::Droideka(d)) => d.mode = 12.0,
            ("ball jump", UnitBody::Droideka(d)) => {
                d.grounded = false;
                d.position[1] += 0.5;
                d.velocity = [0.0, 3.0, 0.0];
            }
            ("falling", UnitBody::Droideka(d)) => {
                d.grounded = false;
                d.position[1] += 3.0;
                d.velocity = [0.0, -4.0, 0.0];
            }
            _ => return false,
        }
        true
    }

    /// Wears the living body at `place` down: its shield to 30 %, its energy to 25 %, its fuel to 20 %, each weapon
    /// that heats to 0.7 (overheated), a burn and a poison of five seconds.
    pub fn probe_wear(&mut self, place: usize) -> bool {
        use crate::gen::UnitBody;
        let Some(unit) = self.probe_unit(place) else { return false };
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let has_jet = self.sim.store.unit.get(unit)
            .is_some_and(|u| self.units.infantry.as_ref().is_some_and(|inf| inf.class_has_jetpack(u.class_name)));
        let Some(u) = self.sim.store.unit.get_mut(unit) else { return false };
        let (generation, class, life) = (u.generation, u.class_name, crate::combat::powers::key::LifeKey::of(unit, u));
        for weapon in &mut u.combat.weapons {
            if weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::HeatPerShot).or(0.0) > 0.0 {
                weapon.heat = 0.7;
                weapon.overheated = true;
            }
        }
        let mut is_droideka = false;
        let mut mover_fuel: Option<(u32, f64)> = None;
        match &mut u.soldier {
            UnitBody::Droideka(d) => {
                is_droideka = true;
                if let Some(shield) = d.shield.as_mut() {
                    shield.value = 0.3 * shield.max;
                }
            }
            UnitBody::Soldier(s) => {
                if s.jet.recharge > 0.0 || has_jet {
                    s.fuel = 0.2;
                    if s.mover >= 0.0 {
                        mover_fuel = Some((s.mover as u32, 0.2));
                    }
                }
            }
        }
        if let Some((mover, fuel)) = mover_fuel {
            self.movement.mover(mover).fuel = fuel;
        }
        if is_droideka {
            crate::units::module::set_droideka_energy_in(&mut self.units, unit.slot, 0.25);
        } else {
            let pair = self.units.infantry.as_ref()
                .and_then(|inf| inf.life_state(unit, generation, class))
                .or_else(|| self.movement.swbf2.state(unit.slot, generation, class));
            if let Some((tuning, mut state)) = pair {
                state.energy = 0.25 * tuning.energy_capacity;
                if let Some(inf) = self.units.infantry.as_mut() {
                    inf.set_life_state(unit, generation, class, state);
                }
                self.movement.swbf2.store(unit.slot, generation, class, state);
            }
        }
        let effects = &mut self.combat.power_effects;
        effects.ignite(life, life, 1.0, 5.0, None);
        effects.give_poison(life, life, crate::combat::powers::def::Buff { seconds: 5.0, value: 1.0 });
        true
    }

    /// Gives the character at `place` `points` (a class locked by points opens).
    pub fn probe_points(&mut self, place: usize, points: i32) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(rules) = crate::battle::f4_tail::event_rules_mut(self) else { return false };
        rules.set_personal_points(character, points);
        true
    }

    /// A digest of the world as a change of unit could touch it: every unit and character, the spawning and battle
    /// state, the posts, the effects of powers, the change's own lists, and each life's 2005 state.
    pub fn probe_digest(&self) -> u32 {
        use std::fmt::Write;
        let s = &self.sim.store;
        let mut text = String::new();
        for (r, u) in s.unit.iter() {
            let inf = self.units.infantry.as_ref().and_then(|i| i.life_state(r, u.generation, u.class_name)).map(|(_, st)| st);
            let dk = crate::units::module::droideka_energy_in(&self.units, r.slot);
            let _ = write!(text, "{r:?}{u:?}{:?}{inf:?}{dk:?}", self.movement.swbf2.state(r.slot, u.generation, u.class_name).map(|(_, state)| state));
        }
        for (r, c) in s.character.iter() {
            let _ = write!(text, "{r:?}{c:?}");
        }
        for (r, p) in s.post.iter() {
            let _ = write!(text, "{r:?}{p:?}");
        }
        let b = &self.battle;
        let _ = write!(text, "{:?}{:?}{:?}{:?}{:?}{:?}", s.spawning, s.battle, self.combat.power_effects, b.post_change_at, b.post_change_chain, b.held_choice);
        text.bytes().fold(0x811c_9dc5u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193))
    }
}
