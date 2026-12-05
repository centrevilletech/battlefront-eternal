use super::*;

impl Replicas {
    fn present_swbf2_charges(
        &mut self,
        receiver: &Receiver,
        prediction: &crate::online::replay::Replay,
        arms: &super::super::first_person2::Views,
        mut characters: Option<&mut crate::characters::Characters>,
    ) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        for entry in &mut self.swbf2_glows {
            entry.2 = false;
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let charge = if id == own {
                prediction
                    .weapons()
                    .nth(prediction.selected()[0] as usize)
                    .filter(|w| w.charging)
                    .and_then(|w| {
                        let weapon = self
                            .presented
                            .definitions
                            .get((w.def.0 as usize).checked_sub(1)?)?
                            .2;
                        let most = self.guns.holds.get(weapon).copied().unwrap_or(0.);
                        Some((weapon, w.held, most))
                    })
                    .or_else(|| {
                        let weapon = row[r::WEAPON] as usize;
                        let most = self.guns.holds.get(weapon).copied().unwrap_or(0.);
                        (row[r::CHARGE] > 0. && most > 0.)
                            .then(|| (weapon, row[r::CHARGE] / 63. * most, most))
                    })
            } else {
                let weapon = row[r::WEAPON] as usize;
                let most = self.guns.holds.get(weapon).copied().unwrap_or(0.);
                (row[r::CHARGE] > 0. && most > 0.)
                    .then(|| (weapon, row[r::CHARGE] / 63. * most, most))
            };
            let Some((weapon, held, most)) = charge else {
                continue;
            };
            let Some(group) = self.charge_effects.get(weapon).copied().flatten() else {
                continue;
            };
            let matrix = if id == own && arms.is_visible() {
                arms.fire_point_matrix(weapon)
            } else if let Some(chars) = characters.as_deref_mut() {
                let fallback = self.guns.muzzles.get(weapon).copied().flatten();
                chars.weapon_fire_matrix(id, weapon, fallback)
            } else {
                None
            };
            let Some(matrix) = matrix else {
                continue;
            };
            let (mut position, mut turn, mut scale) = (
                three::Vector3::default(),
                three::Quaternion::default(),
                three::Vector3::default(),
            );
            matrix.decompose(&mut position, &mut turn, &mut scale);
            let tint = (held / if most > 0. { most } else { 1. }).min(1.);
            if let Some(entry) = self.swbf2_glows.iter_mut().find(|e| e.0 == id) {
                if let Some(handle) = self.combat.glow(
                    Some(entry.1),
                    group,
                    [position.x, position.y, position.z],
                    [turn.x, turn.y, turn.z, turn.w],
                    tint,
                ) {
                    entry.1 = handle;
                    entry.2 = true;
                }
            } else if self.swbf2_glows.len() < self.swbf2_glows.capacity() {
                if let Some(handle) = self.combat.glow(
                    None,
                    group,
                    [position.x, position.y, position.z],
                    [turn.x, turn.y, turn.z, turn.w],
                    tint,
                ) {
                    self.swbf2_glows.push((id, handle, true));
                }
            }
        }
        let mut idx = 0;
        while idx < self.swbf2_glows.len() {
            if self.swbf2_glows[idx].2 {
                idx += 1;
            } else {
                let (_, handle, _) = self.swbf2_glows.swap_remove(idx);
                self.combat.end_glow(handle);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn present_infantry_ordnance(
        &mut self,
        receiver: &Receiver,
        prediction: &crate::online::replay::Replay,
        mut characters: Option<&mut crate::characters::Characters>,
        dt: f64,
        bridge: &mut Bridge,
        arms: &super::super::first_person2::Views,
    ) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        self.present_charges(own, prediction);
        self.present_swbf2_charges(receiver, prediction, arms, characters.as_deref_mut());
        let (bound, slots, units, models, guns) = (
            &self.bound,
            &self.slots,
            &mut self.units,
            &self.models,
            &self.guns,
        );
        let mut muzzle = |shooter: (u32, u32), round: usize| {
            if shooter == own && arms.is_visible() {
                let weapon = guns
                    .shooters
                    .get(round)?
                    .iter()
                    .find(|(class, _)| *class == receiver.own.class)?
                    .1;
                return arms.fire_point_world(weapon);
            }
            if let Some(chars) = characters.as_deref_mut() {
                if let Some(class) = chars.class_registry(shooter) {
                    let weapon = guns
                        .shooters
                        .get(round)
                        .and_then(|list| list.iter().find(|(c, _)| *c == class))
                        .map_or(0, |(_, w)| *w);
                    let fallback = guns.muzzles.get(weapon).copied().flatten();
                    return chars.weapon_fire_point_world(shooter, weapon, fallback);
                }
            }
            let slot = &slots[*bound.get(&shooter)?];
            if !slot.active || slot.mount.is_some() {
                return None;
            }
            let weapon = guns
                .shooters
                .get(round)?
                .iter()
                .find(|(class, _)| *class == slot.class)?
                .1;
            let local = guns.muzzles.get(weapon).copied().flatten()?;
            units.refresh_actor(slot.actor);
            let hand = units.actor_node_start(slot.actor) + models[slot.model].hand?;
            let node = hand * bfe_presentation::layout::unit_node::STRIDE
                + bfe_presentation::layout::unit_node::WORLD;
            let mut matrix = Matrix4::default();
            matrix.elements.copy_from_slice(&units.nodes[node..node + 16]);
            let mut point = three::Vector3::new(local[0], local[1], local[2]);
            point.apply_matrix4(&matrix);
            Some([point.x, point.y, point.z])
        };
        // The drawn bodies' hit shapes, as the frame's shot scene took them
        // (online/shot_aim.rs), but for the player's own.
        let scene = self.shot_aim.borrow();
        let strike = |from: [f64; 3], direction: [f64; 3], length: f64| {
            let (from, direction) = (
                three::Vector3::new(from[0], from[1], from[2]),
                three::Vector3::new(direction[0], direction[1], direction[2]),
            );
            scene
                .targets
                .iter()
                .filter(|(id, _)| *id != own.0)
                .filter_map(|(_, shape)| {
                    bfe_sim::units::shapes::segment_shape(&from, &direction, length, shape)
                })
                .fold(None, |nearest: Option<f64>, distance| {
                    Some(nearest.map_or(distance, |n| n.min(distance)))
                })
        };
        self.combat
            .draw(dt, own, &mut muzzle, &strike, &mut self.lights, bridge);
    }

    pub(crate) fn infantry_view_light(&mut self, receiver: &Receiver, camera: &[f64; 16]) -> [f64; 4] {
        if self.own_feet.is_some() {
            return self.first_person.look;
        }
        if self.family != bfe_family::GameFamily::Swbf2 {
            let ray = bfe_sim::collision::Ray {
                ox: camera[12],
                oy: camera[13],
                oz: camera[14],
                dx: -self.sun[0],
                dy: -self.sun[1],
                dz: -self.sun[2],
            };
            let blocked = self
                .collision
                .borrow_mut()
                .ray_hit(self.world, ray, 500., -1)
                .is_some();
            self.sun_seen += (if blocked { 0. } else { 1. } - self.sun_seen)
                * (1. - 0.5f64.powf(self.dt.max(0.) * 30.));
        }
        super::first_person_look(self.family, self.light.at(receiver.own.position), self.sun_seen)
    }
}
