use super::{Publication, Receiver, WorldThread};

impl WorldThread {
    pub(crate) fn poll_infantry(
        &mut self,
        receiver: &mut Receiver,
        now_ms: f64,
        mut observe: impl FnMut(&Receiver),
    ) -> Result<usize, String> {
        // Take everything queued at once and deliver it with the queue unlocked, so a
        // long backlog never holds up the world thread's next publication.
        match self.shared.publications.try_lock() {
            Ok(mut queue) => std::mem::swap(&mut queue.ready, &mut self.draining),
            Err(_) => return Ok(0),
        }
        let mut count = 0usize;
        let mut failed = None;
        for slot in self.draining.iter_mut() {
            if let Err(err) = Publication::new(&slot.block, &slot.bytes)
                .map_err(str::to_string)
                .and_then(|pub_view| pub_view.deliver(slot.client, receiver, now_ms))
            {
                failed = Some(err);
                break;
            }
            if let Some(history) = &mut receiver.space {
                history.publish(&mut slot.space);
            }
            receiver.mission_score = slot.mission_score;
            if let Some(view) = &slot.mission_view {
                view.copy_into(&mut receiver.mission_view);
            }
            receiver.infantry = slot.infantry;
            if let Some(contacts) = slot.contacts.as_deref() {
                **receiver.contacts.get_or_insert_with(Default::default) = *contacts;
            } else {
                receiver.contacts = None;
            }
            if let Some(powers) = slot.powers.as_deref() {
                powers.copy_into(&mut receiver.powers);
            } else {
                receiver.powers = None;
            }
            if let Some(hero_audio) = slot.hero_audio.as_deref() {
                **receiver.hero_audio.get_or_insert_with(Default::default) = *hero_audio;
            } else {
                receiver.hero_audio = None;
            }
            if let Some(view) = &mut receiver.infantry_view {
                view.publish(&receiver.own);
            }
            receiver.doors.publish(slot.tick, &slot.doors);
            super::deliver_world_anim_clocks(slot, receiver);
            observe(receiver);
            self.delivered += 1;
            count += 1;
        }
        if let Ok(mut queue) = self.shared.publications.lock() {
            for slot in self.draining.drain(..) {
                queue.release_slot(slot);
            }
        }
        self.draining.clear();
        if let Some(err) = failed {
            return Err(err);
        }
        if let Ok(mut fault_guard) = self.shared.fault.try_lock() {
            if let Some(err) = fault_guard.take() {
                return Err(err);
            }
        }
        Ok(count)
    }
}
