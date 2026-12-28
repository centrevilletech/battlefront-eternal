//! Ribcage effects share one bounded pool. Exhaust is queued at the end of
//! the frame. Wings replace a body part, so they must use this frame's pose.
use super::super::effects::Spawner;

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum Attachment {
    Exhaust,
    Wings,
}

struct Jet {
    kind: Attachment,
    unit: (u32, u32),
    group: usize,
    position: [f64; 3],
    velocity: [f64; 3],
    turn: [f64; 4],
    handle: Option<u32>,
    seen: bool,
}

pub(in crate::online) struct JetEffects {
    entries: Vec<Jet>,
    pub(in crate::online) started: u32,
}

impl JetEffects {
    pub(super) fn new() -> Self {
        Self { entries: Vec::with_capacity(16), started: 0 }
    }

    pub(super) fn clear(&mut self, effects: &mut Spawner) {
        for handle in self.entries.drain(..).filter_map(|jet| jet.handle) {
            effects.kill(handle);
        }
    }

    pub(super) fn request(&mut self, kind: Attachment, unit: (u32, u32), group: usize, position: [f64; 3], velocity: [f64; 3], turn: [f64; 4]) {
        if let Some(jet) = self.entries.iter_mut().find(|jet| jet.unit == unit && jet.kind == kind) {
            (jet.position, jet.velocity, jet.turn, jet.seen) = (position, velocity, turn, true);
        } else if self.entries.len() < self.entries.capacity() {
            self.entries.push(Jet { kind, unit, group, position, velocity, turn, handle: None, seen: true });
        }
    }

    pub(super) fn step(&mut self, kind: Attachment, effects: &mut Spawner) {
        let mut at = 0;
        while at < self.entries.len() {
            let jet = &mut self.entries[at];
            if jet.kind != kind {
                at += 1;
                continue;
            }
            if !jet.seen {
                if let Some(handle) = jet.handle {
                    if kind == Attachment::Exhaust {
                        effects.stop(handle);
                    } else if !effects.try_kill(handle) {
                        // A full command batch must not orphan a looping effect.
                        at += 1;
                        continue;
                    }
                }
                self.entries.swap_remove(at);
                continue;
            }
            jet.seen = false;
            match jet.handle.filter(|&h| kind == Attachment::Exhaust || effects.playing(h)) {
                Some(handle) => effects.sync(handle, jet.position, Some(jet.turn), Some(jet.velocity)),
                None => {
                    jet.handle = effects.start_turned(jet.group, jet.position, jet.velocity, jet.turn, jet.unit.0);
                    self.started = self.started.saturating_add(u32::from(jet.handle.is_some()));
                }
            }
            at += 1;
        }
    }

    pub(super) fn publish(&mut self, effects: &mut Spawner) {
        self.step(Attachment::Wings, effects);
        effects.frame();
    }

    pub(super) fn wings_drawn(&self, unit: (u32, u32), effects: &Spawner, model_owners: &[usize]) -> bool {
        self.entries.iter().find(|jet| jet.unit == unit && jet.kind == Attachment::Wings)
            .and_then(|jet| jet.handle)
            .is_some_and(|handle| effects.model_drawn(handle, model_owners))
    }
}

#[cfg(test)]
pub(in crate::online) fn wing_frames(content: &bfe_presentation::Content, group: usize) -> Vec<usize> {
    use bfe_presentation::{layout::{self, draw as d, draw_kind, frame as f, header as h}, Limits, Presentation};
    let limits = Limits { effects: 4, emitters: 16, particles: 16, commands: 4, events: 64 };
    let mut fx = Spawner::new(Presentation::new(content.clone(), limits));
    fx.owner.input[f::VERSION] = layout::VERSION as f64;
    fx.owner.input[f::DT] = 1. / 60.;
    fx.owner.input[f::PRESENT] = 1.;
    let mut jets = JetEffects::new();
    let flyer = (7, 2);
    let mut frames = Vec::new();
    for tick in 1..=25 {
        // Combat::frame consumes last frame's exhaust. The infantry pass
        // then supplies the current pose before Combat::draw publishes it.
        fx.owner.input[f::COMMANDS] = 0.;
        jets.step(Attachment::Exhaust, &mut fx);
        let chest = [f64::from(tick), 1., 2.];
        if tick <= 24 {
            jets.request(Attachment::Wings, flyer, group, chest, [0.; 3], [0., 0., 0., 1.]);
        }
        jets.publish(&mut fx);
        let draws = fx.owner.header[h::DRAWS] as usize;
        if tick == 25 {
            assert_eq!(draws, 0, "landing must kill even the last live particle");
            assert!(!jets.wings_drawn(flyer, &fx, &[0]));
            break;
        }
        // The model may be missing, out of capacity, or belong to another effect.
        assert!(!jets.wings_drawn(flyer, &fx, &[]));
        assert!(!jets.wings_drawn(flyer, &fx, &[1]));
        for row in fx.owner.draws.as_chunks::<{ d::STRIDE }>().0.iter().take(draws) {
            assert_eq!(row[d::KIND], f64::from(draw_kind::MODEL));
            assert_eq!(&row[d::POSITION..d::POSITION + 3], &chest);
            let owners = [row[d::EFFECT] as usize];
            assert!(jets.wings_drawn(flyer, &fx, &owners));
            assert!(!jets.wings_drawn((7, 3), &fx, &owners));
            frames.push(row[d::DEFINITION] as usize);
        }
    }
    assert_eq!(jets.started, 1, "keep the wing cycle running across poses");
    frames
}

#[cfg(test)]
fn model_content() -> bfe_presentation::Content {
    let mut content: bfe_presentation::Content = serde_json::from_str(
        include_str!("../../../../../tests/fixtures/presentation.json")
    ).unwrap();
    let def = &mut content.definitions[0];
    def.geometry.r#type = "geometry".into();
    def.register_step = false;
    def.spawner.r#box = [[0.; 2]; 3];
    def.spawner.velocity_scale = [0.; 2];
    def.transformer.position.clear();
    def.transformer.size.clear();
    def.burst_count = [1.; 2];
    def.max_particles = [1.; 2];
    content.groups = vec![vec![], vec![0]];
    content.swbf2_particle_axes = true;
    content
}

#[test]
fn wing_models_follow_the_current_pose_and_retire_on_landing() {
    assert_eq!(wing_frames(&model_content(), 1), vec![0; 24]);
}

#[test]
fn only_a_published_model_of_this_flyer_replaces_its_folded_wings() {
    use bfe_presentation::{layout::{self, draw as d, frame as f, header as h}, Limits, Presentation};
    let limits = Limits { effects: 4, emitters: 16, particles: 16, commands: 4, events: 64 };
    let mut fx = Spawner::new(Presentation::new(model_content(), limits));
    fx.owner.input[f::VERSION] = layout::VERSION as f64;
    fx.owner.input[f::DT] = 1. / 60.;
    fx.owner.input[f::PRESENT] = 1.;
    let mut jets = JetEffects::new();
    let turn = [0., 0., 0., 1.];
    // Ordinary exhaust still takes the previous request at batch start.
    jets.request(Attachment::Exhaust, (1, 1), 1, [1.; 3], [0.; 3], turn);
    jets.step(Attachment::Exhaust, &mut fx);
    for unit in [2, 3] {
        jets.request(Attachment::Wings, (unit, 1), 1, [f64::from(unit); 3], [0.; 3], turn);
    }
    jets.publish(&mut fx);
    assert_eq!(fx.owner.header[h::DRAWS], 3.);
    let owners: Vec<_> = fx.owner.draws.as_chunks::<{ d::STRIDE }>().0.iter().take(3).map(|row| row[d::EFFECT] as usize).collect();
    // A missing mesh leaves no row. If the draw list fills after the first
    // flyer, neither the exhaust nor his identical model can stand in for the second.
    assert!(!jets.wings_drawn((2, 1), &fx, &owners[..1]));
    assert!(jets.wings_drawn((2, 1), &fx, &owners[..2]));
    assert!(!jets.wings_drawn((3, 1), &fx, &owners[..2]));
    assert!(jets.wings_drawn((3, 1), &fx, &owners));
    assert!(!jets.wings_drawn((1, 1), &fx, &owners));

    // A new battle can reuse every unit id and generation.
    fx.owner.input[f::COMMANDS] = 0.;
    fx.owner.input[f::EPOCH] += 1.;
    jets.clear(&mut fx);
    jets.publish(&mut fx);
    assert_eq!(fx.owner.header[h::DRAWS], 0., "no attachment survives its battle");
}
