//! An empty craft's standing: the pads' own rule ([`crate::vehicles::abandoned`]) with the hangar's post for home.
use super::*;
use crate::vehicles::abandoned::{share, Standing, AWAY, UNWANTED};
use crate::vehicles::module::f2::boarder_at;

/// Each pad's post, by the name its `ControlZone` gives.
pub(super) fn pad_homes(world: &World, pads: &[SpaceVehiclePad]) -> Vec<Option<Ref<crate::gen::Post>>> {
    pads.iter()
        .map(|pad| {
            world.sim.store.command_posts.posts.iter().copied().find(|&r| {
                !pad.control_zone.is_empty() && world.sim.store.post.get(r)
                    .is_some_and(|p| String::from_utf16_lossy(world.sim.strings.units(p.name)).eq_ignore_ascii_case(&pad.control_zone))
            })
        })
        .collect()
}

impl SpaceBattlefield {
    /// How craft `idx` stands. A command craft keeps its side while empty, so inside the boundary it is never left.
    fn standing(&self, world: &World, idx: usize) -> Standing {
        let craft = &self.fighters[idx];
        let post = self.pad_homes.get(craft.pad_index).copied().flatten().and_then(|r| world.sim.store.post.get(r));
        let outside = self.bounds.check_boundary(craft.position).outside;
        let somebodys = self.profiles[craft.profile_index].is_command_flyer && craft.team != 0;
        if !outside && (post.is_none() || somebodys) || craft.occupied() {
            return Standing::Kept;
        }
        let at = three::Vector3::new(craft.position[0], craft.position[1], craft.position[2]);
        match post.filter(|p| p.active && p.control.as_ref().is_some_and(|c| crate::battle::regions::in_region(c, &at))) {
            // A pad makes its craft for the one side.
            Some(p) if p.team == f64::from(self.pads[craft.pad_index].team) => Standing::Home,
            Some(_) => Standing::Left(UNWANTED),
            None => Standing::Left(AWAY),
        }
    }

    /// One step of craft `idx`'s count after its flight step: whether being left has just destroyed it.
    pub(super) fn left_craft(&mut self, world: &mut World, idx: usize, dt: f64) -> bool {
        if !self.fighters[idx].alive { return false; }
        let standing = self.standing(world, idx);
        let craft = &self.fighters[idx];
        let profile = &self.profiles[craft.profile_index];
        let (center, radius) = craft.sphere(profile);
        let team = if profile.is_command_flyer { f64::from(craft.team) } else { 0.0 };
        let soldiers = &self.soldier_cache;
        let near = || soldiers.iter().any(|s| s.is_human && world.sim.store.unit.get(s.unit)
            .is_some_and(|u| boarder_at(&world.units, u, team, center, radius)));
        let mut left = craft.left;
        let breaks = left.step(standing, dt, near);
        let craft = &mut self.fighters[idx];
        craft.left = left;
        if !breaks || !craft.apply_damage(share(craft.max_health, Some(self.pads[craft.pad_index].decay_time))) { return false; }
        craft.sync_collision_body(&self.profiles[craft.profile_index], &mut world.collision, self.collision_world, world.movement.flags_mut());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::{Built, Post, RegionType, Unit, UnitBody};
    use crate::space::tests::make_synthetic_f3_world;

    const HOME: [f64; 3] = [0.0; 3];
    const AWAY: [f64; 3] = [60.0, 0.0, 0.0];
    const OUTSIDE: [f64; 3] = [5000.0, 0.0, 0.0];

    /// An empty craft of team 1's pad, whose hangar's post has the ground 40 m around it; the pad names its post or
    /// another. `person`: how far off a person of team 1 stands.
    struct Hangar { linked: bool, command: bool, team: f64, active: bool, person: Option<f64> }

    const HANGAR: Hangar = Hangar { linked: true, command: false, team: 1.0, active: true, person: None };

    impl Hangar {
        fn battle(self, at: [f64; 3]) -> (Box<World>, SpaceBattlefield, Ref<Post>) {
            let (mut w, world_id) = make_synthetic_f3_world();
            let name = w.sim.strings.intern_str("Bay");
            let control = Some(Built { r#type: RegionType::Sphere, radius: 40.0, ..Default::default() });
            let post = w.sim.store.post.insert(Post { name, active: self.active, team: self.team, control, ..Default::default() });
            w.sim.store.command_posts.posts.push(post);
            let profile = SpaceFlightProfile { is_command_flyer: self.command, ..Default::default() };
            let pad = SpaceVehiclePad {
                name: "apron".into(), team: 1, profile_index: 0, control_zone: if self.linked { "bay" } else { "" }.into(),
                position: HOME, yaw: 0.0, matrix: three::Matrix4::default().elements, spawn_count: 1, spawn_time: 6.0,
                expire_time_enemy: 1.0, expire_time_field: 1.0, decay_time: 4.0, respawn_timer: 6.0, floor_y: 0.0,
            };
            let mut craft = SpaceFighter::spawned_on_pad(0, 1, 0, &pad, 0, &profile, 0.0, None, None);
            craft.position = at;
            let homes = pad_homes(&w, std::slice::from_ref(&pad));
            assert_eq!(homes, [self.linked.then_some(post)]);
            // The map is about a kilometre to each side.
            let mut space = SpaceBattlefield::from_parts(SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(), vec![profile], vec![pad], vec![craft], vec![], vec![], world_id, 0);
            space.pad_homes = homes;
            if let Some(off) = self.person {
                let mut body = crate::units::class::soldier_body(&Value::Null, 100.0, 0.0, 0.0);
                body.position = [at[0] + off, at[1], at[2]];
                let unit = w.sim.store.unit.insert(Unit { alive: true, human: true, team: 1.0, soldier: UnitBody::Soldier(body), ..Default::default() });
                space.soldier_cache.push(SpaceSoldierTarget {
                    unit, life: 0.0, center: at, radius: 1.0, team: 1, is_human: true, aim_miss_radius: 0.0, position: at, velocity: [0.0; 3],
                });
            }
            (w, space, post)
        }

        /// The second in which the craft at `at` takes its first damage, within two minutes, and the second it is lost.
        fn breaks(self, at: [f64; 3]) -> Option<(u32, u32)> {
            let (mut w, mut space, _) = self.battle(at);
            let mut first = None;
            for second in 0..120 {
                for _ in 0..4 {
                    if space.left_craft(&mut w, 0, 0.25) {
                        assert!(!space.fighters[0].alive);
                        return first.map(|first| (first, second));
                    }
                }
                let craft = &space.fighters[0];
                if craft.health < craft.max_health { first = first.or(Some(second)); }
            }
            assert!(first.is_none(), "it stops breaking down");
            None
        }
    }

    #[test]
    fn a_lost_hangar_cannot_replace_its_craft_until_the_side_returns() {
        for hangar in [Hangar { active: false, ..HANGAR }, Hangar { team: 2.0, ..HANGAR }] {
            let (mut w, mut space, post) = hangar.battle(HOME);
            space.fighters[0].alive = false;
            space.pads[0].respawn_timer = 0.0;
            space.step_in_world(&mut w, 0.25);
            assert!(!space.fighters[0].alive);
            let p = w.sim.store.post.get_mut(post).unwrap();
            (p.active, p.team) = (true, 1.0);
            for _ in 0..23 { space.step_in_world(&mut w, 0.25); }
            assert!(!space.fighters[0].alive);
            space.step_in_world(&mut w, 0.25);
            assert!(space.fighters[0].alive);
            assert_eq!(space.fighters[0].generation, 2);
        }
    }

    #[test]
    fn an_empty_craft_breaks_down_away_from_its_hangar_and_never_in_it() {
        assert_eq!(HANGAR.breaks(HOME), None);
        assert_eq!(HANGAR.breaks(AWAY), Some((20, 23)));
        assert_eq!(Hangar { team: 2.0, ..HANGAR }.breaks(HOME), Some((10, 13)), "its hangar is the other side's");
        assert_eq!(Hangar { active: false, ..HANGAR }.breaks(HOME), Some((20, 23)), "its hangar is lost");
    }

    #[test]
    fn a_person_near_holds_an_empty_crafts_count() {
        assert_eq!(Hangar { person: Some(8.0), ..HANGAR }.breaks(AWAY), None);
        assert_eq!(Hangar { person: Some(60.0), ..HANGAR }.breaks(AWAY), Some((20, 23)));
    }

    #[test]
    fn a_command_craft_and_one_without_a_hangar_are_left_only_outside_the_map() {
        for hangar in [Hangar { command: true, ..HANGAR }, Hangar { linked: false, ..HANGAR }] {
            assert_eq!(Hangar { ..hangar }.breaks(AWAY), None);
            assert_eq!(hangar.breaks(OUTSIDE), Some((20, 23)));
        }
    }

    /// Every craft of a real space battle stands in its own hangar's ground as the battle starts, and its hangar is found.
    #[test]
    #[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
    fn a_real_battles_craft_start_at_home() {
        use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
        let family = bfe_family::GameFamily::Swbf2;
        for (map, era) in [("spa1", "gcw"), ("spa3", "cw"), ("spa6", "cw"), ("spa8", "gcw")] {
            let c = crate::abi::context::Context::new();
            let options = Options {
                family, map: map.into(), side: if era == "cw" { "rep" } else { "all" }.into(), mode: "ass".into(), seed: 59,
                bots: Bots { fielded: false, ..Default::default() }, ..Default::default()
            };
            let files = bfe_content::files::DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), family);
            let selection = MissionSelection { family, map: map.into(), era: era.into(), mode: "ass".into(), seed: 59 };
            let preferences = MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() };
            c.world_admit_mission(&files, &options, &selection, preferences).unwrap();
            c.owned(|w| {
                let space = w.space().unwrap();
                let mut seen = 0;
                for (i, craft) in space.fighters.iter().enumerate().filter(|(_, f)| f.alive && !space.profiles[f.profile_index].is_command_flyer) {
                    let pad = &space.pads[craft.pad_index];
                    assert_eq!(space.standing(w, i), Standing::Home, "{map} {} of {}", pad.name, pad.control_zone);
                    seen += 1;
                }
                println!("{map}: {seen} craft at home of {}", space.fighters.len());
                assert!(seen > 0, "{map}");
            }).unwrap();
        }
    }
}
