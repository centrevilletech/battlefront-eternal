//! Enhanced decision for a bot already aiming and using its offhand.
//! Only the selection and trigger go to the ordinary power state machine.
use super::*;

const SABER_RANGE: f64 = 4.;
const RETRY_TICKS: u32 = 180;

#[derive(Clone, Copy, Debug)]
pub(super) struct Chain {
    choke: u8,
    lightning: u8,
    victim: Option<LifeKey>,
    retry: u32,
}

impl Chain {
    pub(super) fn new(class: u32, kit: &PowerKit) -> Option<Self> {
        if class != zero_fnv1a_lower("cis_hero_countdooku") && class != zero_fnv1a_lower("imp_hero_emperor") {
            return None;
        }
        let find = |name| kit.iter().find(|(_, d)| d.weapon == zero_fnv1a_lower(name));
        let (choke, grip) = find("com_weap_inf_force_choke")?;
        let (lightning, bolt) = find("com_weap_inf_force_lightning")?;
        let (Effect::Area(area), Effect::Cone(cone)) = (grip.effect, bolt.effect) else { return None };
        if area.fire_on_press || area.max_targets != 1 || area.strength <= 0. || bolt.trigger.single
            || cone.damage <= 0. || !cone.relations.enemies || grip.cost.rounds.is_some() || bolt.cost.rounds.is_some()
        {
            return None;
        }
        Some(Self { choke, lightning, victim: None, retry: 0 })
    }

    pub(super) fn input(&mut self, w: &mut World, host: &mut dyn PowerHost, row: &LifeRow, kit: &PowerKit,
        trigger: PowerInput, energy: &swbf2::State) -> Option<PowerInput> {
        let starting = self.victim.is_none();
        if starting && self.retry > 0 {
            self.retry -= 1;
            // An area wind-up runs to its end even on release. Don't let
            // another press accidentally acquire a different target.
            return row.state.is_winding_up(self.choke).then(PowerInput::default);
        }
        // Choke can start while Lightning recovers. Switching back still
        // waits for Lightning's own recovery in the casting state machine.
        if starting && (row.state.active().is_some() || row.state.is_recovering(self.choke) || row.state.spent()) {
            return None;
        }
        let victim = (trigger.held && trigger.selected == Some(self.lightning) && !energy.exhausted)
            .then(|| self.target(w, host, row, kit, energy.energy)).flatten();
        if let Some(target) = victim {
            self.victim = Some(target);
            let selected = if row.state.is_holding(self.choke) { self.lightning } else { self.choke };
            return Some(PowerInput { selected: Some(selected), pressed: starting && trigger.pressed, held: true });
        }
        if starting {
            return None;
        }
        self.victim = None;
        self.retry = RETRY_TICKS;
        // Release and wheel away, cancelling even a pending emitter.
        Some(PowerInput { selected: Some(self.choke), ..PowerInput::default() })
    }

    fn target(&self, w: &mut World, host: &mut dyn PowerHost, row: &LifeRow, kit: &PowerKit, energy: f64) -> Option<LifeKey> {
        let grip = kit.get(self.choke)?;
        let bolt = kit.get(self.lightning)?;
        let (Effect::Area(area), Effect::Cone(cone)) = (grip.effect, bolt.effect) else { return None };
        let starting = self.victim.is_none();
        let cost = if starting { grip.cost.energy + bolt.cost.energy } else { bolt.cost.energy };
        if energy < cost { return None; }
        let caster = row.life.unit(&w.sim.store)?;
        // Do not risk a second wind-up while wounded.
        if starting && caster.combat.health < 0.5 * caster.combat.max_health { return None; }
        let v = caster.velocity();
        let velocity = [v.x, v.y, v.z];
        let defs = &crate::combat::module::defs_ref(&w.combat).weapons;
        for index in [self.choke, self.lightning] {
            let slot = kit.slot(index)?.checked_sub(1)?;
            let weapon = caster.combat.weapons.get(slot as usize)?;
            if weapon.overheated || weapon.reloading() || !defs.has(weapon.def) || !weapon.in_channel(defs, 1.) {
                return None;
            }
            let name = defs.class(weapon.def).base().obj.get("class").str()?;
            if zero_fnv1a_lower(name) != kit.get(index)?.weapon { return None; }
        }
        let c = caster_of(w, row.life.reference())?;
        // Use the player's ordered ray, including any real lock. Never
        // manufacture a mark or redirect an attempt to a new life.
        let ray = Powers::ray_order(w, &c, &area, row.prefer);
        let (_, b) = ray.iter().find(|(_, b)| !blocked(w, c.origin, b.center))?;
        let unit = b.key.unit(&w.sim.store)?;
        if !enemy(c.team, b.team) || unit.targetable == Some(false) || spawn_protected(w, b.reference)
            || host.footing(w, b.key).unwrap_or_else(|| footing_of(unit)) != Footing::Ground
            || host.guard(w, b.key).is_some()
        {
            return None;
        }
        let held = w.combat.power_effects.held(b.key);
        if let Some(victim) = self.victim {
            if b.key != victim { return None; }
            if row.state.is_holding(self.choke) {
                // A ray can damage a rolling victim without holding it.
                // A released hold can also linger on the victim alone.
                if row.held[0] != Some(victim) || held?.by != row.life { return None; }
            } else if !row.state.is_winding_up(self.choke) || held.is_some() {
                return None;
            }
        } else if held.is_some() || unit.combat.health <= cone.damage_per_target(1., 1) {
            return None;
        }
        let frame = AimFrame::from_angles(c.yaw, c.pitch);
        let distance = geometry::in_cone(&cone, c.origin, frame.forward, b.center)?;
        if starting {
            // Neither wind-up is instant. Avoid committing to a fleeting
            // crossing or closing into saber range before the first hit.
            // Leave room to move before the victim slips out of reach.
            if distance > 0.75 * cone.length { return None; }
            let target = unit.velocity();
            let delay = f64::from(grip.trigger.windup) * DT;
            let aim = om::add_scaled(c.origin, velocity, delay);
            let catch = om::add_scaled(b.center, [target.x, target.y, target.z], delay);
            geometry::in_ray(&area, aim, &frame, catch, b.radius)?;
            let strike = om::add_scaled(aim, velocity, f64::from(bolt.trigger.windup) * DT);
            if distance < SABER_RANGE || geometry::in_cone(&cone, strike, frame.forward, catch)? < SABER_RANGE {
                return None;
            }
        }
        for i in 0..w.sim.store.units.list.len() {
            let Member::Unit(r) = w.sim.store.units.list[i] else { continue };
            if r == c.reference || r == b.reference { continue; }
            let Some(u) = w.sim.store.unit.get(r).filter(|u| alive(u)) else { continue };
            let other = body_of(r, u);
            let risk = if enemy(c.team, other.team) {
                // Prefer the quicker attack in a crowd. Once committed,
                // break off if another opponent closes to saber range.
                let danger = if starting { 0.5 * cone.length } else { SABER_RANGE };
                u.targetable != Some(false) && om::distance_to(c.origin, other.center) < danger
            } else {
                cone.relations.friends && geometry::in_cone(&cone, c.origin, frame.forward, other.center).is_some()
            };
            if risk && !blocked(w, c.origin, other.center) { return None; }
        }
        Some(b.key)
    }
}
