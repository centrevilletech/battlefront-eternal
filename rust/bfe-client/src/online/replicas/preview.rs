//! The 2004 stage's unit while its class is highlighted: a soldier stands idle
//! and reloads its gun, a droideka unfolds from its ball once and stands. These
//! are menu poses; no random draw or command reaches a battle body.
use super::*;
use bfe_presentation::unit_content::Input;
use crate::characters::highlight::Highlight;
/// The walker display mode that unfolds the ball into the standing body.
const UNFOLD: usize = 13;
/// The reload among a bank's weapon actions, and the standing posture.
const RELOAD: usize = 0;
const STAND: usize = 0;
pub(super) struct Animation {
    /// The shown body is a droideka.
    walker: bool,
    /// Seconds into its unfold.
    time: f64,
}
impl Animation {
    pub fn new(input: &Input) -> Self {
        Self {
            walker: input.walker.is_some(),
            time: 0.,
        }
    }
    fn command(units: &mut Units, operation: u32) -> &mut [f64] {
        let at = units.input[f::COMMANDS] as usize * command::STRIDE;
        units.input[f::COMMANDS] += 1.;
        let row = &mut units.commands[at..at + command::STRIDE];
        row.fill(0.);
        row[command::KIND] = operation as f64;
        row
    }
    /// One frame of the shown unit: `reload` is its gun's standing reload clip,
    /// played when the stage's `highlight` says it is due.
    pub fn update(
        &mut self,
        units: &mut Units,
        dt: f64,
        bank: usize,
        reload: Option<usize>,
        reset: bool,
        highlight: &mut Highlight,
    ) {
        units.input[f::COMMANDS] = 0.;
        // A reload still playing is left to finish.
        let acting = !reset && units.actor_animation(0).is_some_and(|a| a.acting().is_some());
        if reset {
            Self::command(units, kind::RESET);
            highlight.restart();
            self.time = 0.;
        }
        Self::command(units, kind::BANK)[command::BANK] = bank as f64;
        if self.walker {
            // The unfold plays once, at the clip's own speed and not the
            // class's AnimationSpeed as in battle: past its end the pose
            // holds the last frame.
            self.time += dt;
            let row = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
            row[i::WALKER_MODE] = UNFOLD as f64;
            row[i::WALKER_TIME] = self.time;
            row[i::WALKER_SPEED] = 1.;
            row[i::WALKER_ROLL] = 0.;
        } else if highlight.due(dt) && !acting {
            if let Some(clip) = reload {
                let row = Self::command(units, kind::WEAPON);
                row[command::ACTION] = RELOAD as f64;
                row[command::CLIP] = clip as f64;
            }
        }
    }
}

impl Replicas {
    /// Page's ClassPreview uses the normal soldier pose and instance banks.
    /// Class changes select prepared rigs; they never borrow a live soldier.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn has_walker_model(&self, class: usize) -> bool {
        self.classes.get(class).copied().flatten()
            .is_some_and(|model| self.models[model].preview_animation.walker)
    }

    /// The next draw of the stage shows its body from the start.
    pub(crate) fn restart_preview(&mut self) {
        self.preview_class = usize::MAX;
    }

    pub fn preview(
        &mut self,
        bridge: &mut Bridge,
        class: usize,
        parent: &[f64; 16],
        dt: f64,
        view: &Matrix4,
        projection: &Matrix4,
        theme: usize,
        build: f64,
    ) -> usize {
        let Some(model) = self.classes.get(class).copied().flatten() else {
            return 0;
        };
        // The standing reload of the bank of the class's first weapon.
        let reload = self
            .preview_weapons
            .get(class)
            .copied()
            .flatten()
            .and_then(|weapon| self.presented.definitions.get(weapon))
            .map(|&(bank, ..)| self.models[model].weapon_clips[bank][STAND][RELOAD])
            .filter(|&clip| clip >= 0.)
            .map(|clip| clip as usize);
        let data = &mut self.models[model];
        let units = &mut data.preview;
        units.input[f::VERSION] = VERSION as f64;
        units.input[f::ACTORS] = 1.;
        units.input[f::FIRST_PERSON] = -1.;
        units.input[f::DT] = dt;
        let input = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
        input[i::ACTOR] = 0.;
        input[i::PRESENT] = 1.;
        input[i::OWN] = 1.;
        input[i::GENERATION] = 1.;
        input[i::PITCH] = (10f64 / 4000.).atan();
        input[i::ALPHA] = 1.;
        input[i::SOURCE_PROP] = -1.;
        input[i::SOURCE_RIG] = -1.;
        input[i::SOURCE_TURRET] = -1.;
        input[i::HELD_CLIP] = -1.;
        input[i::ROOT_QUATERNION + 3] = 1.;
        input[i::HAS_POSE_PARENT] = 1.;
        input[i::HAS_ATTACHMENT_PARENT] = 1.;
        input[i::POSE_PARENT..i::POSE_PARENT + 16].copy_from_slice(parent);
        input[i::ATTACHMENT_PARENT..i::ATTACHMENT_PARENT + 16].copy_from_slice(parent);
        data.preview_animation.update(
            units,
            dt,
            self.preview_banks.get(class).copied().unwrap_or(0),
            reload,
            self.preview_class != class,
            &mut self.preview_highlight,
        );
        self.preview_class = class;
        units.frame();
        units.places[0] = 0;
        units.place_actors(1);
        let out = &units.output[..o::STRIDE];
        // The interface model shader is the same source-owned shader used
        // by Page's browser stage. Only its matrices and skin texture change.
        unsafe {
            use glow::HasContext;
            let rows = (out[o::SKIN_COUNT] as usize * 4).div_ceil(1024).max(1);
            let skin = &units.skin[..rows * 1024 * 4];
            let bytes =
                std::slice::from_raw_parts(skin.as_ptr().cast::<u8>(), std::mem::size_of_val(skin));
            bridge
                .r
                .core
                .gl
                .bind_texture(glow::TEXTURE_2D, Some(self.preview_skin));
            bridge.r.core.gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                1024,
                rows as i32,
                glow::RGBA,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(Some(bytes)),
            );
        }
        let mut world = Matrix4::default();
        world
            .elements
            .copy_from_slice(&out[o::ROOT_WORLD..o::ROOT_WORLD + 16]);
        let inverse: [f64; 16] = out[o::BIND_INVERSE..o::BIND_INVERSE + 16]
            .try_into()
            .unwrap();
        let bind: [f64; 16] = data.row[draw::REC_BIND..draw::REC_BIND + 16]
            .try_into()
            .unwrap();
        let mut records = 0;
        let lighting = |part: &Appearance| crate::app::page_battle::appearance::body_look(part.look, theme, build);
        let parts = match self.skins.get(class).and_then(Option::as_ref) {
            Some((_, parts)) => parts,
            None => &data.preview_parts,
        };
        for part in parts {
            part.push(
                bridge,
                &mut records,
                &world,
                view,
                projection,
                &bind,
                &inverse,
                &lighting(part),
            );
        }
        if let (Some(hand), Some(weapon)) = (
            data.hand,
            self.preview_weapons.get(class).copied().flatten(),
        ) {
            let at = (units.actor_node_start(0) + hand)
                * bfe_presentation::layout::unit_node::STRIDE
                + bfe_presentation::layout::unit_node::WORLD;
            let mut matrix = Matrix4::default();
            matrix.elements.copy_from_slice(&units.nodes[at..at + 16]);
            if let Some(parts) = self.preview_held.get(weapon) {
                for part in parts {
                    part.simple(
                        bridge,
                        &mut records,
                        &matrix,
                        view,
                        projection,
                        &lighting(part),
                    );
                }
            }
        }
        records
    }
}
