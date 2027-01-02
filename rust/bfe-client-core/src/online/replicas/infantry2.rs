use super::*;

fn resolve_swbf2_charge(
    dead: bool,
    mounted: bool,
    is_own: bool,
    own_charge: Option<Option<(usize, f64, f64)>>,
    wire_weapon: usize,
    wire_charge_step: f64,
    holds: &[f64],
) -> Option<(usize, f64, f64)> {
    if dead || mounted {
        return None;
    }
    if is_own {
        if let Some(predicted) = own_charge {
            return predicted.filter(|&(_, held, most)| held > 0. && most > 0.);
        }
    }
    let most = holds.get(wire_weapon).copied().unwrap_or(0.);
    (wire_charge_step > 0. && most > 0.)
        .then(|| (wire_weapon, wire_charge_step / 63. * most, most))
}

impl Replicas {
    fn present_swbf2_charges(
        &mut self,
        receiver: &Receiver,
        prediction: &crate::online::replay::Replay,
        arms: &super::super::first_person2::Views,
        mut characters: Option<&mut crate::characters::Characters>,
    ) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let own_charge = self.predicted_primary_charge(prediction);
        for entry in &mut self.swbf2_glows {
            entry.3 = false;
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let dead = row[r::DEAD] != 0. || matches!(row[r::STATE] as u32, 7 | 8);
            let mounted = row[r::SEAT_PRESENT] != 0.;
            let charge = resolve_swbf2_charge(
                dead,
                mounted,
                id == own,
                own_charge,
                row[r::WEAPON] as usize,
                row[r::CHARGE],
                &self.guns.holds,
            );
            let Some((weapon, held, most)) = charge else {
                continue;
            };
            let Some(group) = self.charge_effects.get(weapon).copied().flatten() else {
                continue;
            };
            let fallback = self.guns.muzzles.get(weapon).copied().flatten();
            let matrix = if id == own && arms.is_visible() {
                arms.fire_point_matrix_with_fallback(weapon, fallback)
            } else if let Some(chars) = characters.as_deref_mut() {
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
            let tint = (held / if most > 0. { most } else { 1. }).clamp(0., 1.);
            if let Some(entry) = self.swbf2_glows.iter_mut().find(|e| e.0 == id) {
                let existing = if entry.1 == group {
                    Some(entry.2)
                } else {
                    self.combat.end_glow(entry.2);
                    None
                };
                if let Some(handle) = self.combat.glow(
                    existing,
                    group,
                    [position.x, position.y, position.z],
                    [turn.x, turn.y, turn.z, turn.w],
                    tint,
                ) {
                    entry.1 = group;
                    entry.2 = handle;
                    entry.3 = true;
                }
            } else if self.swbf2_glows.len() < self.swbf2_glows.capacity() {
                if let Some(handle) = self.combat.glow(
                    None,
                    group,
                    [position.x, position.y, position.z],
                    [turn.x, turn.y, turn.z, turn.w],
                    tint,
                ) {
                    self.swbf2_glows.push((id, group, handle, true));
                }
            }
        }
        let mut idx = 0;
        while idx < self.swbf2_glows.len() {
            if self.swbf2_glows[idx].3 {
                idx += 1;
            } else {
                let (_, _, handle, _) = self.swbf2_glows.swap_remove(idx);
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
        if let Some(chars) = characters.as_deref_mut() {
            chars.collect_wings(&self.jets, &mut self.combat);
        }
        let scoped = self.cameras.scoped_eye;
        let (bound, slots, units, models, guns) = (
            &self.bound,
            &self.slots,
            &mut self.units,
            &self.models,
            &self.guns,
        );
        let mut muzzle = |shooter: (u32, u32), round: usize| {
            if shooter == own && scoped {
                return None;
            }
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
                    // A deployable's round (an auto turret's) leaves its own
                    // barrel, never the held gun of the soldier who placed it.
                    let weapon = guns.drawn_weapon(round, class)?;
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
            .draw(dt, own, scoped, &mut muzzle, &strike, &self.hulls, &mut self.lights, bridge);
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

#[cfg(test)]
mod charge_tests {
    use super::resolve_swbf2_charge;

    #[test]
    fn predicted_own_charge_leads_wire_and_clears_immediately_on_release_or_cancel() {
        let holds = [0., 3.0];
        // Local hold starts immediately even while the server snapshot still reports 0.
        assert_eq!(
            resolve_swbf2_charge(false, false, true, Some(Some((1, 0.75, 3.0))), 1, 0., &holds),
            Some((1, 0.75, 3.0))
        );
        // Releasing or cancelling clears immediately instead of falling back to stale wire charge.
        assert_eq!(
            resolve_swbf2_charge(false, false, true, Some(None), 1, 42., &holds),
            None
        );
        // Unpredicted own or remote soldier uses replicated wire charge step.
        assert_eq!(
            resolve_swbf2_charge(false, false, true, None, 1, 21., &holds),
            Some((1, 1.0, 3.0))
        );
        assert_eq!(
            resolve_swbf2_charge(false, false, false, Some(Some((1, 2.0, 3.0))), 1, 63., &holds),
            Some((1, 3.0, 3.0))
        );
        // Dead or seated soldiers never keep a charge glow.
        assert_eq!(
            resolve_swbf2_charge(true, false, true, Some(Some((1, 2.0, 3.0))), 1, 63., &holds),
            None
        );
        assert_eq!(
            resolve_swbf2_charge(false, true, false, None, 1, 63., &holds),
            None
        );
    }
}
