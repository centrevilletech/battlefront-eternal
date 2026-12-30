//! Battle-tail readers over the shared native registry. Captures and awards
//! revisit its insertion sequence; unit facts are scalar reads, never feeds.
use super::world::{Member, Victim};
use crate::gen::{F3UnitKey, Member as Key, Post, Store, Unit};
use crate::store::{DefId, Nullable, Ref};

/// Non-soldier registry entries belong to the native hull/building owners.
/// They still count toward the 64-member award cap when inside the region.
pub trait Targets { fn member(&mut self, s: &Store, key: Key) -> Member; }
/// A mission's limits on who takes command posts, as its script left them at the end of the last tail. The bots ask
/// while the tail, with the script, is lent out.
#[derive(Default)]
pub struct CaptureLimits {
    /// Lives the script gave or denied the capture of posts, by Character slot in rising order.
    pub lives: Vec<(u32, F3UnitKey, bool)>,
    /// Posts, each with the teams (a bit each) whose bots it does not count.
    pub posts: Vec<(Ref<Post>, u8)>,
}
impl CaptureLimits {
    pub const fn new() -> Self { Self { lives: Vec::new(), posts: Vec::new() } }
    pub fn clear(&mut self) {
        self.lives.clear();
        self.posts.clear();
    }
    /// The script's word on one life. Without it his class decides.
    pub fn life(&self, s: &Store, slot: u32, unit: Ref<Unit>) -> Option<bool> {
        let (_, key, allowed) = &self.lives[self.lives.binary_search_by_key(&slot, |life| life.0).ok()?];
        (key.reference() == unit && key.validate(s).is_ok()).then_some(*allowed)
    }
    /// Whether the post counts no bot of `team`. This is the team he is on, before friends share a capture.
    pub fn bars(&self, post: Ref<Post>, team: f64) -> bool {
        let teams = self.posts.iter().find(|(id, _)| *id == post).map_or(0, |row| row.1);
        teams & 1u8.checked_shl(team as u32).unwrap_or(0) != 0
    }
}

#[derive(Default)]
pub struct Registry { captures: Vec<Option<bool>> }
impl Registry {
    pub const fn new() -> Self { Self { captures: Vec::new() } }
    pub fn class(&mut self, def: DefId, captures: bool) {
        self.captures.resize(self.captures.len().max(def.0 as usize + 1), None);
        self.captures[def.0 as usize] = Some(captures);
    }
    /// Whether a class captures posts; one never prepared does.
    pub fn captures(&self, def: DefId) -> bool {
        self.captures.get(def.0 as usize).copied().flatten().unwrap_or(true)
    }
    /// No Store or unit borrow survives the visitor. A preceding capture or
    /// death can change the next member, including the registry's live length.
    pub fn visit(&self, s: &mut Store, player: Option<Ref<Unit>>, mounted: bool, targets: &mut impl Targets,
        visit: &mut dyn FnMut(&mut Store, Member)) {
        self.visit_with(s, player, mounted, targets, &mut |s, _, m| visit(s, m));
    }
    /// The callback can use a short reborrow of the same owner services after
    /// observing a member. No target-table borrow survives that action.
    pub fn visit_with<T: Targets>(&self, s: &mut Store, player: Option<Ref<Unit>>, mounted: bool, targets: &mut T,
        visit: &mut dyn FnMut(&mut Store, &mut T, Member)) {
        let mut i = 0;
        while let Some(&key) = s.units.list.get(i) {
            i += 1;
            let member = match key {
                Key::Unit(r) => {
                    let u = s.unit.get(r).expect("registry soldier"); let p = u.position();
                    Member { soldier: true, alive: u.alive, removed: u.removed, seated: u.seat.is_some(),
                        held: matches!(u.held, Nullable::Value(_)),
                        captures: self.captures[u.class_def.0 as usize].expect("prepared capture class"),
                        player_mounted: player == Some(r) && mounted, team: u.team,
                        position: [p.x, p.y, p.z], character: u.character }
                }
                _ => targets.member(s, key),
            };
            visit(s, targets, member);
        }
    }
    /// KillRegion builds the candidate array after its effects, soldiers
    /// before hulls. Later containment reads use Victim::position_in.
    pub fn victims(s: &Store, into: &mut Vec<Victim>) {
        into.clear();
        for &key in &s.units.list {
            let Key::Unit(r) = key else { continue };
            let u = s.unit.get(r).expect("kill-region soldier");
            if u.alive && !u.removed {
                let p = u.position(); into.push(Victim::Unit { id: r, position: [p.x, p.y, p.z] });
            }
        }
        for &r in &s.vehicles.vehicles {
            let v = s.vehicle.get(r).expect("kill-region hull");
            if v.alive { into.push(Victim::Hull { id: r, position: v.position }); }
        }
    }
}
