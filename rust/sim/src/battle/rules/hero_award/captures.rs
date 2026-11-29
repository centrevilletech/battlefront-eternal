//! Personal capture credit follows the time each participant spent at the post.
use crate::battle::posts;
use crate::gen::{Character, Post, Store};
use crate::store::Ref;

#[derive(Clone, Debug)]
struct Occupant {
    who: Ref<Character>,
    arrived: u32,
    seen: u32,
}

#[derive(Clone, Debug)]
struct Capture {
    post: Ref<Post>,
    team: f64,
    occupants: Vec<Occupant>,
}

impl Capture {
    fn visit(&mut self, who: Ref<Character>, tick: u32) {
        if let Some(person) = self.occupants.iter_mut().find(|p| p.who == who) {
            person.seen = tick;
        } else {
            self.occupants.push(Occupant { who, arrived: tick, seen: tick });
        }
    }

    fn score(&mut self, tick: u32, team: f64, mut credit: impl FnMut(Ref<Character>, i32)) {
        self.occupants.retain(|p| p.seen == tick);
        let was = std::mem::replace(&mut self.team, team);
        if was != 0. || team == 0. {
            return;
        }
        let Some(first) = self.occupants.iter().min_by_key(|p| p.arrived).map(|p| p.who) else { return };
        for person in &self.occupants {
            credit(person.who, if person.who == first { 5 } else { 2 });
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Captures(Vec<Capture>);

impl Captures {
    pub(super) fn remove(&mut self, who: Ref<Character>) {
        for capture in &mut self.0 {
            capture.occupants.retain(|p| p.who != who);
        }
    }

    pub(super) fn update(&mut self, store: &Store, tick: u32, mut credit: impl FnMut(Ref<Character>, i32)) {
        for &r in &store.command_posts.posts {
            let Some(post) = store.post.get(r) else { continue };
            let team = if post.team.is_nan() { 0. } else { post.team };
            let index = self.0.iter().position(|c| c.post == r).unwrap_or_else(|| {
                self.0.push(Capture { post: r, team, occupants: Vec::new() });
                self.0.len() - 1
            });
            let capture = &mut self.0[index];
            if !post.active || post.capture.is_none() {
                capture.occupants.clear();
                capture.team = team;
                continue;
            }
            // The post has already counted this tick's capturing teams. Empty regions and
            // posts occupied only by their owners need no roster search.
            if post.counts.iter().any(|(t, &n)| n > 0. && (t != team || capture.team != team)) {
                for &who in &store.spawning.characters {
                    let Some(person) = store.character.get(who) else { continue };
                    let Some(body) = person.unit.and_then(|u| store.unit.get(u)) else { continue };
                    if body.alive && !body.removed && !body.combat.dead && body.seat.is_none() && posts::contains(post, &body.position()) {
                        capture.visit(who, tick);
                    }
                }
            }
            capture.score(tick, team, |who, points| {
                if store.character.get(who).is_some_and(|c| c.hero != Some(true)) {
                    credit(who, points);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_remaining_occupant_and_each_assistant_score_on_capture() {
        let mut cp = Capture { post: Ref::new(7, 1), team: 2., occupants: Vec::new() };
        let (first, second, third) = (Ref::new(5, 2), Ref::new(1, 1), Ref::new(3, 1));
        cp.visit(first, 20);
        cp.score(20, 2., |_, _| panic!("still owned"));
        cp.visit(first, 21);
        cp.visit(second, 21);
        cp.score(21, 0., |_, _| panic!("just neutralized"));
        cp.visit(second, 22);
        cp.visit(third, 22);
        cp.score(22, 0., |_, _| panic!("still neutral"));
        cp.visit(first, 23);
        cp.visit(second, 23);
        cp.visit(third, 23);
        let mut awards = Vec::new();
        cp.score(23, 1., |who, points| awards.push((who, points)));
        assert_eq!(awards, [(second, 5), (third, 2), (first, 2)]);
        cp.score(24, 1., |_, _| panic!("already scored"));
    }

    #[test]
    fn an_initially_neutral_post_pays_five_to_its_only_capturer() {
        let mut cp = Capture { post: Ref::new(3, 1), team: 0., occupants: Vec::new() };
        let who = Ref::new(9, 1);
        cp.visit(who, 80);
        let mut awards = Vec::new();
        cp.score(80, 2., |id, points| awards.push((id, points)));
        assert_eq!(awards, [(who, 5)]);
    }
}
