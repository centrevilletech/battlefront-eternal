//! Sample the hidden local player's existing pose for the tracked body.
//! Do not advance animation, clothing, held items or character telemetry.
use super::*;

impl Characters {
    pub(crate) fn append_avatar(&mut self, bridge: &mut Bridge) {
        let Some(id) = self.hidden_own else { return };
        if self.hidden_crew.contains(&id) || self.blown.contains(&id) {
            return;
        }
        let Some((i, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.id == Some(id))
        else {
            return;
        };
        if slot.seat.is_some() || slot.leaving.is_some() {
            return;
        }
        let shown = clock_of(self.ahead, self.shown, Some(id));
        let state = slot.actor.state_at(shown);
        if state.action == Action::Death || state.seat.is_some() {
            return;
        }
        let m = &self.models[slot.model];
        let rig = &m.class.animation.rig;
        let count = rig.mesh_joints;
        if count == 0 || count > draw::MAX_BONES || m.body.len() > draw::MAX_RECORDS {
            return;
        }
        let mut pose = self.poses.slot(i, rig.joints.len());
        let world = slot.place(m, shown, &mut pose);
        let mut inverse = world;
        inverse.invert();
        bridge.r.core.bones[..count * 16].copy_from_slice(&pose.palette[..count * 16]);
        let mut records = 0;
        let end = m.body.len().saturating_sub(m.cloth.len());
        for (part, row) in m.body[..end].iter().enumerate() {
            emit(
                bridge,
                &mut records,
                row,
                &world,
                Some((0, count, &inverse)),
                id,
                part,
            );
        }
        bridge.actors.append_avatar(
            &bridge.r.core.input,
            &bridge.r.core.bones,
            records,
            &m.bone_names,
            |joint| pose.world.get(joint)?.elements[12..15].try_into().ok(),
        );
    }
}
