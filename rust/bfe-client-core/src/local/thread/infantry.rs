use super::{Publication, Receiver, WorldThread};

impl WorldThread {
    pub(crate) fn poll_infantry(
        &mut self,
        receiver: &mut Receiver,
        now_ms: f64,
        mut observe: impl FnMut(&Receiver),
    ) -> Result<usize, String> {
        // A network replay has a spectator and a file-backed player. It never
        // queues local infantry slots, even on a Battlefront II map.
        if self.stream.is_some() {
            return self.poll_publications(receiver, now_ms);
        }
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

#[cfg(test)]
mod tests {
    use super::{Receiver, WorldThread};
    use crate::online::stream_player::Player;
    use bfe_sim::{
        gen::WireSnapshot,
        wire::{codec, revisions::{Table, WRITES_SPACE}, PositionBounds},
    };
    use bfe_storage::replay::{stream::{Setup, Stream}, Header, Source, Tape};

    #[test]
    fn infantry_poll_plays_a_network_recording_once_across_pause_seek_and_end() {
        let dir = tempfile::tempdir().unwrap();
        let setup = Setup {
            era: "gcw".into(),
            mode: "ass".into(),
            table: Some(Table::of(WRITES_SPACE).text()),
            registry: serde_json::Value::Null,
            scores_only: false,
            show_names: true,
        };
        let header = Header {
            source: Source::Server,
            family: "swbf2".into(),
            map: "yard".into(),
            query: "?map=swbf2/yard".into(),
            simulation: "test".into(),
            protocol: 4,
            fingerprint: "yard".into(),
            tick_rate: 60,
            setup: serde_json::to_value(&setup).unwrap(),
        };
        let mut writer = Stream::create(dir.path(), &header).unwrap();
        let path = dir.path().join(writer.filename().unwrap());
        for tick in [90, 93, 390] {
            let image = WireSnapshot {
                tick: f64::from(tick), epoch: 1., slots: vec![], world: vec![],
            };
            let parts = codec::encode_entities(&image, None, 3., PositionBounds::LEGACY.width()).unwrap();
            writer.frame(tick, &parts).unwrap();
            writer.combat(tick, 7, 1, tick, 1, &[1]).unwrap();
        }
        drop(writer);
        let player = Player::new(Tape::open(&path).unwrap(), setup, 0).unwrap();
        let mut world = WorldThread::from_stream(player);
        let receiver = || {
            let mut r = Receiver::new(serde_json::Value::Null);
            r.control_family = bfe_family::GameFamily::Swbf2;
            r.registry = true;
            r.welcomed = true;
            r.spectator = true;
            r
        };
        let poll = |world: &mut WorldThread, receiver: &mut Receiver, now| {
            world.poll_infantry(receiver, now, |_| panic!("unexpected local slot")).unwrap()
        };
        let mut r = receiver();
        // The desktop holds now_ms while paused. Tape time starts at zero
        // even when the server's first recorded snapshot is from tick 90.
        for (now, cursor, tick) in [(0., 0., 90.), (50., 3., 93.), (6000., 300., 390.)] {
            assert!(poll(&mut world, &mut r, now) > 0);
            assert_eq!((world.latest_tick(), r.latest), (cursor, tick));
            assert_eq!(r.publications.iter().count(), 1);
            r.publications.clear();
            assert_eq!(poll(&mut world, &mut r, now), 0);
            assert_eq!(r.publications.iter().count(), 0);
        }
        assert_eq!(poll(&mut world, &mut r, 9000.), 0);
        assert_eq!(world.latest_tick(), 300.);

        // Seeking replaces the receiver and restarts the desktop clock.
        for (key, tick) in [(0, 90.), (300, 390.)] {
            let stream = world.stream.as_mut().unwrap();
            stream.seek(key);
            stream.seeking = false;
            r = receiver();
            assert!(poll(&mut world, &mut r, 0.) > 0);
            assert_eq!((world.latest_tick(), r.latest), (f64::from(key), tick));
            assert_eq!(r.publications.iter().count(), 1);
        }
    }
}
