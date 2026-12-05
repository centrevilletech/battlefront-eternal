//! Dead bodies and who last hurt them, for tests and tools; nothing in a battle reads or calls it.
use crate::world::owner::World;

impl World {
    /// Every dead soldier still in the battle: his slot and life, whether a player's, and whether the last thing
    /// that hurt him was himself (his own grenade, rocket or mine, as his live body or as the life that threw it).
    pub fn probe_dead(&self) -> Vec<(u32, f64, bool, bool)> {
        let s = &self.sim.store;
        s.unit.iter().filter(|(_, u)| !u.removed && u.combat.dead).map(|(r, u)| {
            let own = match &u.combat.last_attacker {
                crate::gen::Attacker::Unit(a) => *a == r,
                crate::gen::Attacker::OwnerSnapshot(o) => s.owner_snapshot.get(*o)
                    .is_some_and(|o| o.id == f64::from(r.slot) && o.generation == u.generation),
                _ => false,
            };
            (r.slot, u.generation, u.human, own)
        }).collect()
    }
}
