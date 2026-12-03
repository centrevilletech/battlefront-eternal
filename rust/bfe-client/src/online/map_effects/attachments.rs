use super::MapEffects;
use crate::static_scene::Admission;
use bfe_content_native::BattleContent;
use bfe_render::instances::{REC_STRIDE, REC_WORLD};
use three::{Matrix4, Quaternion, Vector3};

pub(super) struct Attachment {
    pub(super) effect: usize,
    part: usize,
    socket: Matrix4,
}

impl Attachment {
    fn new(effect: usize, part: usize, rest: &[f64; REC_STRIDE], world: [f64; 16]) -> Self {
        let mut socket = Matrix4::default();
        socket.from_array(rest, REC_WORLD).invert().multiply(&Matrix4 { elements: world });
        Self { effect, part, socket }
    }

    fn pose(&self, live: &[f64; REC_STRIDE]) -> ([f64; 3], [f64; 4]) {
        let mut joint = Matrix4::default();
        joint.from_array(live, REC_WORLD).multiply(&self.socket);
        let (mut pos, mut turn, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
        joint.decompose(&mut pos, &mut turn, &mut scale);
        ([pos.x, pos.y, pos.z], [turn.x, turn.y, turn.z, turn.w])
    }
}

impl MapEffects {
    /// Store the hardpoint relative to a part of the object. Drawing that part
    /// and placing the effect then use the same pose, including parent motion.
    pub(crate) fn bind_attachments(&mut self, content: &BattleContent, scene: &Admission) {
        let Some(battle) = &content.content.battle.swbf2 else { return };
        let placed = &battle.map_admission.placed;
        for (effect, instance) in self.instances.iter().enumerate() {
            let source = &content.environment_instances[instance.source];
            let Some(owner) = source.owner.as_deref() else { continue };
            let Some(object) = placed.iter().find(|p| p.name.eq_ignore_ascii_case(owner)) else { continue };
            if !object.settings.get("AttachDynamic").is_some_and(|v| v.truthy()) {
                continue;
            }
            let Some(part) = scene.record_names.iter().position(|s| s.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(owner))) else { continue };
            self.attachments.push(Attachment::new(effect, part, &scene.records[part], source.matrix));
        }
    }

    pub(crate) fn pose_attachments(&mut self, scene: &Admission) {
        for a in &self.attachments {
            let i = &mut self.instances[a.effect];
            (i.position, i.turn) = a.pose(&scene.records[a.part]);
            i.center = [i.position[0], i.position[1] + 8., i.position[2]];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offset_socket_uses_only_the_change_in_its_parts_pose() {
        let mut rest = [0.; REC_STRIDE];
        let mut frame = Matrix4::default();
        frame.make_rotation_y(std::f64::consts::PI).set_position(11., 4., 1.);
        rest[REC_WORLD..REC_WORLD + 16].copy_from_slice(&frame.elements);
        let mut socket = frame;
        socket.set_position(8., 5., 1.);
        let a = Attachment::new(0, 0, &rest, socket.elements);
        let mut live = rest;
        frame.make_rotation_y(0.).set_position(19., 3., 2.);
        live[REC_WORLD..REC_WORLD + 16].copy_from_slice(&frame.elements);
        let (p, q) = a.pose(&live);
        for (actual, expected) in p.into_iter().zip([22., 4., 2.]) {
            assert!((actual - expected).abs() < 1e-8);
        }
        assert!((q[3].abs() - 1.).abs() < 1e-8);
    }
}
