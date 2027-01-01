use super::*;
use crate::online::{replay::Replay, turrets::Turrets};
use crate::scene::MapCamera;

impl Cameras {
    /// The paused camera draws the world from outside the soldier. The next
    /// player frame selects eyes and scope again from the unchanged zoom.
    pub(crate) fn free_camera(&mut self, camera: &mut MapCamera, class: usize, eye_fov: Option<f64>) {
        self.eye_view = false;
        self.scoped_eye = false;
        // A scope can temporarily force eyes even when the player chose chase.
        let eyes = eye_fov.filter(|_| camera.first_person);
        let fov = eyes.unwrap_or_else(|| {
            self.definitions
                .get(class)
                .and_then(|&id| self.foot_fovs.get(id))
                .map_or_else(|| bfe_presentation::cameras::soldier::Def::default().third, |fov| fov.third)
        });
        camera.fit_free_camera_lens(fov, self.lens, eyes.is_some());
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn frame_infantry(
        &mut self,
        receiver: &Receiver,
        replay: &Replay,
        hulls: &mut Hulls,
        turrets: &mut Turrets,
        camera: &mut MapCamera,
        rider_eye: Option<[f64; 3]>,
        drawn: DrawnDeath,
        dt: f64,
        views: &crate::online::first_person2::Views,
        weapons: &[Vec<usize>],
    ) -> f64 {
        // Before the view is read below: a craft has its own.
        camera.set_flight_mode(receiver.uses_flight_controls());
        if receiver.own.mount.is_some()
            || receiver.own.remote.is_some()
            || !receiver.own.alive
            || receiver.uses_flight_controls()
        {
            return self.frame_second(
                receiver, replay, hulls, turrets, camera, rider_eye, drawn, dt, views,
            );
        }
        let class_fov = views.class_fov(receiver.own.class);
        self.arms_close = views.arms_close(receiver.own.class);
        self.arms_bazooka = views.drawn_is_bazooka();
        let eligible = class_fov.is_some();
        let zoom = replay.display_zoom(&receiver.own);
        let scoped = eligible && drawn.held_camera.is_none() && zoom > 1. && self.checkpoint_scope(receiver, weapons);
        let requested = camera.first_person;
        camera.first_person = eligible && (requested || scoped);
        // A scoped weapon can also select eyes through the ordinary replay input.
        let hidden_scopes = (!eligible).then(|| std::mem::take(&mut self.zoom_eyes));
        let cue = self.frame_second(
            receiver, replay, hulls, turrets, camera, rider_eye, drawn, dt, views,
        );
        if let Some(scopes) = hidden_scopes {
            self.zoom_eyes = scopes;
        }
        self.scoped_eye |= scoped && self.eye_view;
        if self.eye_view {
            if let Some(fov) = class_fov {
                let nominal = self
                    .definitions
                    .get(receiver.own.class)
                    .and_then(|&id| self.foot_fovs.get(id))
                    .map(|fov| fov.first)
                    .unwrap_or(fov);
                camera.fit_first_person_lens(nominal, fov, self.lens.widen);
            }
        }
        camera.first_person = requested;
        cue
    }

    #[allow(clippy::too_many_arguments)]
    fn frame_second(
        &mut self,
        receiver: &Receiver,
        replay: &Replay,
        hulls: &mut Hulls,
        turrets: &mut Turrets,
        camera: &mut MapCamera,
        rider_eye: Option<[f64; 3]>,
        drawn: DrawnDeath,
        dt: f64,
        views: &crate::online::first_person2::Views,
    ) -> f64 {
        let lease = receiver.own.mount;
        self.frame_after_flight(
            receiver, replay, Some(hulls), Some(turrets), camera, rider_eye, drawn, dt, lease, Some(views),
        )
    }

    fn checkpoint_scope(&self, receiver: &Receiver, weapons: &[Vec<usize>]) -> bool {
        let Some(bytes) = receiver.checkpoint.get(..receiver.checkpoint_length) else {
            return false;
        };
        let Ok((head, _)) = bfe_sim::prediction::corrections::own_weapons(bytes) else {
            return false;
        };
        if head.class_id as usize != receiver.own.class {
            return false;
        }
        weapons
            .get(receiver.own.class)
            .and_then(|weapons| {
                weapons
                    .iter()
                    .copied()
                    .filter(|&w| self.weapon_channels.get(w) == Some(&0))
                    .nth(head.selected[0] as usize)
            })
            .and_then(|w| self.zoom_eyes.get(w))
            .copied()
            .unwrap_or(false)
    }
}
