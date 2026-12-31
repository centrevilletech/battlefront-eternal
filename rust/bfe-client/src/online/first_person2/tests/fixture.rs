use super::*;

/// Self-contained synthetic pose driver exposing the hot per-frame pose path
/// without requiring a live GPU context.
pub(super) struct HotPoseDriver {
    pub(super) bank: Bank,
    pub(super) anims: Vec<f32>,
    pub(super) bones: Vec<Bone>,
    offset: Matrix4,
    pub(super) controller: Controller,
    local_pos: [Vector3; MAX_BONES],
    local_rot: [Quaternion; MAX_BONES],
    model_mat: [Matrix4; MAX_BONES],
    world_mat: [Matrix4; MAX_BONES],
}

impl HotPoseDriver {
    /// Build a synthetic two-bone arm rig and full humanfp clip table.
    pub(super) fn synthetic() -> Self {
        let mut bones = vec![
            Bone {
                name: "fulcrum".into(),
                crc: 0x1001_0001,
                track_offsets: Vec::new(),
                parent: None,
                fixed_pivot: false,
                omitted: Vec::new(),
                rest: Default::default(),
                bind_pos: Vector3::new(-0.43, 1.26, 0.58),
                bind_rot: Quaternion::default(),
                bind_scale: Vector3::new(1.0, 1.0, 1.0),
            },
            Bone {
                name: "spindle".into(),
                crc: 0x1001_0002,
                track_offsets: Vec::new(),
                parent: Some(0),
                fixed_pivot: false,
                omitted: Vec::new(),
                rest: Default::default(),
                bind_pos: Vector3::new(0.2, -0.1, 0.4),
                bind_rot: Quaternion::default(),
                bind_scale: Vector3::new(1.0, 1.0, 1.0),
            },
        ];
        let mut anims = Vec::new();
        let mut clips = Vec::new();
        let mut slots = [[NONE; SLOT_COUNT]; SET_COUNT];
        for (set_i, row) in slots.iter_mut().enumerate() {
            for (slot_i, entry) in row.iter_mut().enumerate() {
                let frames = if slot_i == SLOT_HANDS_DOWN {
                    1
                } else {
                    13 + 2 * set_i + slot_i
                };
                let offset = anims.len();
                for f in 0..frames {
                    let t = f as f32 / (frames - 1).max(1) as f32;
                    let half = 0.25 * (t + set_i as f32 * 0.1 + slot_i as f32 * 0.02);
                    anims.extend_from_slice(&[
                        half.sin(),
                        0.0,
                        0.0,
                        half.cos(),
                        0.1 * set_i as f32 + 0.05 * t,
                        0.02 * slot_i as f32 + 0.03 * t,
                        -0.1 * t,
                    ]);
                }
                let clip_idx = clips.len();
                clips.push(Clip {
                    name: format!("synth_{set_i}_{slot_i}"),
                    frames,
                    fps: 30.0,
                    duration: (frames - 1) as f64 / 30.0,
                    tracks: vec![ClipTrack {
                        bone_crc: 0x1001_0002,
                        offset,
                    }],
                });
                *entry = clip_idx;
            }
        }
        bind_tracks(&mut bones, &clips);
        let camera_offset = [3.25, -5.5, 7.125];
        Self {
            bank: Bank {
                clips,
                sets: slots,
                forced_set: None,
                camera_offset,
            },
            anims,
            bones,
            offset: camera_offset_matrix(camera_offset, false),
            controller: Controller::new(),
            local_pos: [Vector3::default(); MAX_BONES],
            local_rot: [Quaternion::default(); MAX_BONES],
            model_mat: [Matrix4::default(); MAX_BONES],
            world_mat: [Matrix4::default(); MAX_BONES],
        }
    }

    /// Queue a discrete weapon action on the controller.
    pub(super) fn apply(&mut self, event: ActionEvent) {
        self.controller.apply_event(event, &self.bank);
    }

    /// Advance one display frame and compute world-space bone matrices.
    pub(super) fn frame(&mut self, obs: &Observation, dt: f64, camera: &[f64; 16]) -> (bool, usize, f64) {
        let drawn = self.controller.step(
            obs,
            dt,
            &self.bones,
            Some(0),
            &self.bank,
            &self.anims,
            &mut self.local_pos,
            &mut self.local_rot,
        );
        if !self.controller.visible {
            return (false, drawn, 0.0);
        }
        let cam_mat = Matrix4 { elements: *camera };
        let mut root_world = Matrix4::default();
        root_world.multiply_matrices(&cam_mat, &self.offset);
        let count = self.bones.len().min(MAX_BONES);
        for i in 0..count {
            let bone = &self.bones[i];
            let mut local = Matrix4::default();
            local.compose(&self.local_pos[i], &self.local_rot[i], &bone.bind_scale);
            self.model_mat[i] = match bone.parent {
                Some(p) => {
                    let mut m = self.model_mat[p];
                    m.multiply(&local);
                    m
                }
                None => local,
            };
            self.world_mat[i].multiply_matrices(&root_world, &self.model_mat[i]);
        }
        (true, drawn, self.world_mat[1].elements[12])
    }
}

pub(in crate::online::first_person2) fn admitted() -> Views {
    let f = HotPoseDriver::synthetic();
    let rig = RigGpu {
        ends: Vec::new(),
        closes: false,
        bones: f.bones,
        root: Some(0),
        hand: 1,
        parts: Vec::new(),
        offset: Matrix4::default(),
    };
    let class = ClassBinding {
        registry: 1,
        rig: 0,
        bank: 0,
        aim_tension: 2.0,
        fov: 1.2,
    };
    let weapons = (0..2)
        .map(|channel| WeaponGpu {
            channel,
            set: SET_TOOL,
            thrown: None,
            repair: false,
            no_fire_anim: false,
            offhand: false,
            reload_time: 0.0,
            fire_point: Some([1.0, 2.0, 3.0]),
            flash_length: 0.08,
            flash_color: [1.0; 4],
            flash_light: None,
            parts: Vec::new(),
        })
        .collect();
    Views {
        cockpits: Default::default(),
        cloak_fade: 0.0,
        fade_blends: Default::default(),
        anims: f.anims,
        banks: vec![f.bank],
        rigs: vec![rig],
        classes: vec![None, Some(class)],
        weapons,
        by_weapon_id: vec![vec![], vec![(5, 0), (8, 1)]],
        arsenal: None,
        enabled: true,
        controller: Controller::new(),
        active_class: None,
        look: [1.0; 4],
        drawn_weapon: NONE,
        hand_world: None,
        flash_weapon: None,
        flash_left: 0.0,
        flash_lit: false,
        last_event: None,
        epoch: f64::NAN,
        flash_tick: -1.0,
        local_pos: f.local_pos,
        local_rot: f.local_rot,
        model_mat: f.model_mat,
        world_mat: f.world_mat,
        root_world: Matrix4::default(),
        poses: Poses::new(),
        rendered: false,
        last_flash: None,
        predicted: false,
        predicted_throw: None,
        stealth_serial: 0,
        last_world_tick: None,
        motion_time: [0.3; 7],
    }
}
