//! Submit only the local 2004 skinned body when a headset draws the on-foot arms.
use super::*;
use bfe_presentation::layout::{unit_header as h, unit_node as node};

impl Replicas {
    pub(crate) fn append_avatar(&mut self, bridge: &mut Bridge) {
        if self.first_person.active.is_none() || self.units.header[h::FIRST_PERSON_VISIBLE] == 0. {
            return;
        }
        let Some(slot) = self.slots.iter().find(|s| {
            if !s.active || s.walker || s.dead || s.identity.is_none() {
                return false;
            }
            let input = &self.units.input[f::STRIDE + s.actor * i::STRIDE..];
            input[i::PRESENT] != 0. && input[i::OWN] != 0. && input[i::MOUNT_PRESENT] == 0.
        }) else {
            return;
        };
        self.units.refresh_actor(slot.actor);
        let output = &self.units.output[slot.actor * o::STRIDE..];
        let count = output[o::SKIN_COUNT] as usize;
        if count == 0 || count > draw::MAX_BONES || output[o::DEAD] != 0. || output[o::GONE] == -1.
        {
            return;
        }
        let model = &self.models[slot.model];
        let row = self.body_row(slot, output, 0);
        let start = output[o::SKIN_START] as usize * 16;
        let core = &mut bridge.r.core;
        core.bones[..count * 16].copy_from_slice(&self.units.skin[start..start + count * 16]);
        core.input[draw::IN_RECORDS..draw::IN_RECORDS + draw::REC_STRIDE].copy_from_slice(&row);
        let root = self.units.actor_node_start(slot.actor) + 2;
        bridge
            .actors
            .append_avatar(&core.input, &core.bones, 1, &model.bones, |joint| {
                let at = (root + joint) * node::STRIDE + node::WORLD + 12;
                self.units.nodes.get(at..at + 3)?.try_into().ok()
            });
    }
}
