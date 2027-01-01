//! Native scene admission for inspecting prepared maps before a live World
//! exists. Asset work ends before the first frame; the free camera publishes
//! generated commands through Host and the renderer borrows one fixed frame.
/// The water settings a scene takes (waterQuality, oceanEffects).
pub use crate::water_host::Settings as WaterSettings;
use crate::{
    canvas::Canvas,
    generated_input::*,
    host::World,
    input::ViewActions,
    render_bridge::Bridge,
    resources::{Ranges, Resources},
};
use bfe_content_native::{
    loader::{Blend, MaterialKind},
    Loader,
};
use bfe_presentation::cameras::lens::Arms;
use bfe_render::{shader, static_layout as L};
use glow::HasContext;
use std::path::Path;
use three::{CoordinateSystem, Matrix4, Vector3};

mod chart;
mod far_ground;
mod infantry;
mod lightning;
mod targets;
mod terrain;

// Visibility is independent of execution order. Component probes retain
// the same semantic role bank as the normal interactive scene.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    All,
    Props,
    Foliage,
    Water,
    Sky,
}
#[derive(Clone, Copy)]
pub struct View {
    pub values: [f64; shader::FRAME_FLOATS],
}
impl View {
    /// Direction sunlight travels in the outdoor shadow maps.
    pub fn sun_direction(&self) -> [f64; 3] {
        let at = bfe_render::cameras::layout::shader_frame::SUN_DIRECTION;
        [self.values[at], self.values[at + 1], self.values[at + 2]]
    }
}
#[derive(Clone)]
pub struct MapCamera {
    pub position: [f64; 3],
    pub first_person: bool,
    /// Authored ForceMode on the currently occupied vehicle seat or turret
    /// (0: player choice, 1: forced third person, 2: forced first person).
    pub forced_view: u8,
    yaw: f64,
    pitch: f64,
    time: f64,
    view: View,
    slots: [usize; 3],
    phase_camera: bool,
    subject_eye: [f64; 3],
    flight_mode: bool,
    flight_first_person: bool,
    /// Battlefront II restores the on-foot choice on leaving an aircraft.
    separate_flight_view: bool,
    /// The view on foot, kept while a craft shows its own.
    ground_first_person: bool,
    far_plane: f64,
    // Authored near-scene end and fog end, kept across graphics setting changes.
    extended_fog: Option<(f64, f64)>,
    /// How far this frame's drawn view stands above where the camera phase placed it (`draw_lifted`).
    lift: f64,
}
impl MapCamera {
    pub fn new(position: [f64; 3], size: [i32; 2]) -> Result<Self, String> {
        if position.iter().any(|v| !v.is_finite()) || size.iter().any(|n| !(1..=8192).contains(n)) {
            return Err("invalid native camera".into());
        }
        let mut view = View {
            values: [0.0; shader::FRAME_FLOATS],
        };
        let mut projection = Matrix4::default();
        let top = 0.3 * (60.0f64.to_radians() * 0.5).tan();
        let right = top * size[0] as f64 / size[1] as f64;
        projection.make_perspective(
            -right,
            right,
            top,
            -top,
            0.3,
            20000.0,
            CoordinateSystem::WebGL,
        );
        set(&mut view, "projectionMatrix", &projection.elements);
        // The inspector has an explicit neutral environment. Recorded battles
        // retain their authored lighting/post chain through the session host.
        for (name, values) in [
            ("sunDirection", &[0.4, 0.8, 0.4][..]),
            ("sunColor", &[0.6, 0.6, 0.6]),
            ("ambient", &[0.5, 0.5, 0.5]),
            ("ambientTop", &[0.5, 0.5, 0.5]),
            ("ambientBottom", &[0.3, 0.3, 0.3]),
            ("characterAmbient", &[0.5, 0.5, 0.5]),
            ("aaSamples", &[1.0]),
            ("farAaSamples", &[1.0]),
            ("bump", &[1.0]),
            ("terrainShade", &[1.0]),
            ("resolution", &[size[0] as f64, size[1] as f64]),
            ("fogRange", &[19999.0, 20000.0]),
            ("fade", &[0.0, 20000.0]),
        ] {
            set(&mut view, name, values);
        }
        let slots = ["viewMatrix", "cameraPosition", "time"].map(|name| {
            shader::FRAME_OFFSETS[shader::FRAME_MEMBERS
                .iter()
                .position(|(n, _)| *n == name)
                .expect("frame catalog member")]
        });
        Ok(Self {
            position,
            first_person: false,
            forced_view: 0,
            yaw: 0.0,
            pitch: -0.4,
            time: 0.0,
            view,
            slots,
            phase_camera: false,
            subject_eye: position,
            flight_mode: false,
            flight_first_person: false,
            separate_flight_view: false,
            ground_first_person: false,
            far_plane: 20000.0,
            extended_fog: None,
            lift: 0.0,
        })
    }
    pub fn resize(&mut self, size: [i32; 2]) {
        if size[0] <= 0 || size[1] <= 0 {
            return;
        }
        let mut projection = Matrix4::default();
        let top = 0.3 * (60.0f64.to_radians() * 0.5).tan();
        let right = top * size[0] as f64 / size[1] as f64;
        projection.make_perspective(
            -right,
            right,
            top,
            -top,
            0.3,
            self.far_plane,
            CoordinateSystem::WebGL,
        );
        set(&mut self.view, "projectionMatrix", &projection.elements);
        set(&mut self.view, "resolution", &[size[0] as f64, size[1] as f64]);
    }
    pub fn set_view_distance(&mut self, range: [f64; 2]) {
        self.set_view_range(range, range[1]);
    }
    /// The near fade and, separately, the near projection's far plane (at the SHORT view distance the fade
    /// ends early while units and vehicles still draw out to the authored range).
    pub fn set_view_range(&mut self, fade: [f64; 2], far: f64) {
        self.far_plane = far;
        set(&mut self.view, "fade", &fade);
        if let Some((original, fog_end)) = self.extended_fog {
            // At Maximum the near scene alone reaches past Hoth's original opaque fog.
            // Extend the endpoint with the view, keeping the onset and short views intact.
            let scale = (fade[1] / original).max(1.);
            self.view.values[bfe_render::cameras::layout::shader_frame::FOG_RANGE + 1] = fog_end * scale;
        }
        self.view.values[10] = -(far + 0.3) / (far - 0.3);
        self.view.values[14] = -0.6 * far / (far - 0.3);
    }
    pub(crate) fn place_observer(&mut self, eye: [f64; 3], inverse: &Matrix4) {
        self.position = eye;
        self.view.values[16..32].copy_from_slice(&inverse.elements);
        let at = self.slots[1];
        self.view.values[at..at + 3].copy_from_slice(&eye);
    }

    pub fn subject_eye(&self) -> [f64; 3] {
        self.subject_eye
    }
    /// Effective perspective for the current frame, honoring ForceMode on the occupied seat.
    pub fn effective_first_person(&self) -> bool {
        match self.forced_view {
            1 => false,
            2 => true,
            _ => self.first_person,
        }
    }
    /// Toggles between first- and third-person views unless the occupied seat locks ForceMode.
    pub fn toggle_perspective(&mut self) -> bool {
        if self.forced_view == 1 || self.forced_view == 2 {
            return false;
        }
        self.first_person = !self.first_person;
        true
    }
    /// VIEWPOINT changes the current view. In 2004 it also sets the view after exiting.
    pub fn choose_perspective(&mut self, first: bool) {
        self.first_person = first;
        if !self.flight_mode || !self.separate_flight_view {
            self.ground_first_person = first;
        }
    }
    /// The view last used on foot, aboard a craft too: the one the next battle starts in.
    pub fn ground_perspective(&self) -> bool {
        if self.flight_mode { self.ground_first_person } else { self.first_person }
    }
    // Boarding loads flightFirstPerson. Later ground toggles leave it alone.
    pub fn set_flight_perspective(&mut self, first: bool) {
        self.flight_first_person = first;
        if self.flight_mode {
            self.first_person = first;
        }
    }
    pub fn set_flight_mode(&mut self, flight: bool) {
        if self.flight_mode != flight {
            if flight {
                self.ground_first_person = self.first_person;
                self.first_person = self.flight_first_person;
            } else {
                self.flight_first_person = self.first_person;
                if self.separate_flight_view {
                    self.first_person = self.ground_first_person;
                }
            }
            self.flight_mode = flight;
        }
    }
    pub fn aim(&self) -> [f64; 2] {
        [self.yaw - std::f64::consts::PI, self.pitch]
    }
    pub fn snapshot(&self)->&View{&self.view}
    /// This frame's drawn view only: moved up by `lift` metres (down when negative), its angles kept, so that it
    /// follows a drawn body the simulation is ahead of (a jump's take-off holds the body on the ground for a few
    /// frames, as the 2005 game draws it). What the camera phase eases from next frame is the view it placed:
    /// `drop_lift` restores that first.
    pub fn draw_lifted(&mut self, lift: f64) {
        self.drop_lift();
        if lift != 0. && lift.is_finite() {
            self.shift_up(lift);
            self.lift = lift;
        }
    }
    pub fn drop_lift(&mut self) {
        let lift = std::mem::take(&mut self.lift);
        if lift != 0. {
            self.shift_up(-lift);
        }
    }
    fn shift_up(&mut self, up: f64) {
        self.position[1] += up;
        let at = self.slots[1];
        self.view.values[at + 1] = self.position[1];
        // The view matrix takes world points to the camera: moving the eye up subtracts its up column.
        let m = self.slots[0];
        for k in 0..3 {
            self.view.values[m + 12 + k] -= self.view.values[m + 4 + k] * up;
        }
    }
    pub(crate) fn drawn_view(&mut self, view: View) {
        self.view = view;
        self.phase_camera = true;
        self.position.copy_from_slice(&view.values[self.slots[1]..self.slots[1] + 3]);
        self.far_plane = view.values[14] / (view.values[10] + 1.);
    }
    /// The far plane's distance, which bounds the lights the camera packs.
    pub fn far(&self) -> f64 {
        self.far_plane
    }
    /// The frame's point lights, eight floats each, as the shaders read
    /// them from the frame's values.
    pub fn set_lights(&mut self, lights: &[f64], count: usize) {
        let count = count.min(shader::MAX_LIGHTS).min(lights.len() / 8);
        self.view.values[shader::FRAME_LIGHT_COUNT] = count as f64;
        self.view.values[shader::FRAME_LIGHTS..shader::FRAME_LIGHTS + count * 8].copy_from_slice(&lights[..count * 8]);
    }
    pub fn aspect(&self)->f64{let projection=&self.view.values[..16];projection[5]/projection[0]}
    /// A camera phase has already selected and obstructed this view. Publish
    /// its exact matrices instead of deriving them again from yaw and pitch.
    pub fn accept_camera(&mut self, output: &[f64]) {
        use bfe_presentation::layout::camera_output as o;
        self.phase_camera = true;
        self.position.copy_from_slice(&output[o::POSITION..o::POSITION + 3]);
        self.view.values[..16].copy_from_slice(&output[o::PROJECTION..o::PROJECTION + 16]);
        self.view.values[16..32].copy_from_slice(&output[o::INVERSE..o::INVERSE + 16]);
        let at = self.slots[1];
        self.view.values[at..at + 3].copy_from_slice(&self.position);
    }
    pub fn follow(&mut self, position: [f64; 3], yaw: f64, pitch: f64, dt: f64) {
        // CameraPhase eases from its previous displayed pose. Following the
        // subject updates input aim without replacing that pose with its eye.
        self.subject_eye = position;
        if !self.phase_camera {
            self.position = position;
        }
        self.yaw = yaw + std::f64::consts::PI;
        self.pitch = pitch;
        self.time += dt;
    }

}
impl World for MapCamera {
    type Frame = View;
    fn step(
        &mut self,
        c: &ClientCommand,
        look: &ClientLook,
        _: &ClientFlightCommand,
        _: &ViewActions,
        dt: f64,
    ) -> Result<(), String> {
        // Inspection never invents a soldier, generation or weapon authority.
        // Relative pixels use the same device mapping as a future live World.
        let safe = |v: f64| {
            if v.is_finite() {
                v.clamp(-1e6, 1e6)
            } else {
                0.0
            }
        };
        self.yaw = (self.yaw - safe(look.x) * 0.002).rem_euclid(std::f64::consts::TAU);
        self.pitch = (self.pitch - safe(look.y) * 0.002).clamp(-1.55, 1.55);
        let held = |key: ClientHeld| f64::from(u8::from(c.held & (1 << (key as u8)) != 0));
        let forward = held(ClientHeld::Forward) - held(ClientHeld::Backward);
        let right = held(ClientHeld::Right) - held(ClientHeld::Left);
        let norm = (forward * forward + right * right).sqrt().max(1.0);
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.134)
        } else {
            0.0
        };
        let speed = 24.0 * dt / norm;
        self.position[0] += (-self.yaw.sin() * forward + self.yaw.cos() * right) * speed;
        self.position[1] += self.pitch.sin() * forward * speed + held(ClientHeld::Space) * speed;
        self.position[2] += (-self.yaw.cos() * forward - self.yaw.sin() * right) * speed;
        self.time += dt;
        Ok(())
    }
    fn present(&mut self, _: f64) -> &View {
        if self.phase_camera {
            self.view.values[self.slots[2]] = self.time;
            return &self.view;
        }
        let eye = Vector3::new(self.position[0], self.position[1], self.position[2]);
        let target = Vector3::new(
            eye.x - self.yaw.sin() * self.pitch.cos(),
            eye.y + self.pitch.sin(),
            eye.z - self.yaw.cos() * self.pitch.cos(),
        );
        let mut matrix = Matrix4::default();
        matrix.look_at(&eye, &target, &Vector3::new(0.0, 1.0, 0.0));
        matrix.set_position_v3(&eye).invert();
        let [view, eye, time] = self.slots;
        self.view.values[view..view + 16].copy_from_slice(&matrix.elements);
        self.view.values[eye..eye + 3].copy_from_slice(&self.position);
        self.view.values[time] = self.time;
        &self.view
    }
}
// Names and offsets belong to the renderer's frame catalog. No client copy of
// a shader or input schema is maintained alongside this admission boundary.
fn set(view: &mut View, name: &str, values: &[f64]) {
    if let Some(i) = shader::FRAME_MEMBERS.iter().position(|(n, _)| *n == name) {
        let at = shader::FRAME_OFFSETS[i];
        view.values[at..at + values.len()].copy_from_slice(values);
    }
}

// NearSceneRange holds the fade's start and end at the 2004 game's shortest and
// longest view distance: [start short, start long, end short, end long]. The
// longest pair is the authored default; a short pair that is missing or not
// below it falls back to the longest.
fn short_fade(range: &serde_json::Value, long: [f64; 2]) -> [f64; 2] {
    let (start, end) = (range[0].as_f64().unwrap_or(f64::NAN), range[2].as_f64().unwrap_or(f64::NAN));
    if start.is_finite() && end.is_finite() && start >= 0. && end > start.max(0.3) && end <= long[1] { [start, end] } else { long }
}
#[derive(Clone,Copy)]
pub(crate) struct TextureOptions{pub compressed:bool,pub max_size:u32,pub capabilities:u32}
impl TextureOptions{
    pub fn discover(gl:&glow::Context,compressed:bool)->Self{
        let max_size = unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) }.max(1) as u32;
        let ext=gl.supported_extensions();
        let capabilities=texture_capabilities(|name|ext.contains(name),&unsafe{gl.get_parameter_string(glow::RENDERER)},gl.version().is_embedded);
        if bfe_interface::options::active_renderer_id() != "opengl" {
            let common = if compressed { crate::graphics::compressed::shared(capabilities) } else { 0 };
            let compressed = common != 0;
            let capabilities = if compressed {
                common | bfe_content_native::textures::BLOCK_ALIGNED_MIPS
            } else { 0 };
            return Self { compressed, max_size: crate::graphics::max_texture_size().min(max_size), capabilities };
        }
        Self{compressed,max_size,capabilities}
    }
}
// The formats the GPU samples itself (texture_format::Capabilities bits). ETC2 is
// core in GLES 3.0 and listed by desktop GL with GL_ARB_ES3_compatibility, but desktop
// GPUs before Intel's Broadwell (and AMD's and NVIDIA's) have no ETC2 sampler, so Mesa
// decodes every upload on the CPU into four bytes a texel, on desktop GL and GLES alike.
// So ETC2 counts only on a GLES context whose GPU has no desktop format (S3TC, BPTC):
// a phone-class GPU, which samples it itself. A desktop GPU with neither BC7 nor ASTC
// (Sandy Bridge) takes BC1/BC3.
fn texture_capabilities(has:impl Fn(&str)->bool,renderer:&str,embedded:bool)->u32{
    let mut capabilities=0;
    if has("GL_KHR_texture_compression_astc_ldr"){capabilities|=1;}
    if has("GL_ARB_texture_compression_bptc")||has("GL_EXT_texture_compression_bptc"){capabilities|=2;}
    if has("GL_EXT_texture_compression_s3tc"){capabilities|=4;}
    if embedded&&capabilities&6==0{capabilities|=8;}
    if bfe_render::texture_format::unpacks_bc7(renderer){capabilities|=64;}
    capabilities
}
/// Combine all near palettes into one reference for the far picture.
/// Identical pictures can share the mean even when their projections differ.
fn ground_mean<'a>(
    textures: &bfe_content_native::textures::Library,
    palettes: impl Iterator<Item = (&'a [usize], &'a [u8])>,
) -> Option<[f64; 3]> {
    let mut shares = std::collections::BTreeMap::<usize, usize>::new();
    for (layers, weights) in palettes {
        let (rows, []) = weights.as_chunks::<8>() else { return None };
        let mut share = [0usize; 8];
        for row in rows {
            for (k, w) in row.iter().enumerate() {
                share[k] += usize::from(*w);
            }
        }
        for (&id, weight) in layers.iter().zip(share) {
            if weight > 0 {
                *shares.entry(id).or_default() += weight;
            }
        }
    }
    let (mut sum, mut total) = ([0.; 3], 0.);
    for (id, weight) in shares {
        let rgba = textures.cpu_pixels(id).ok()?;
        let texels = rgba.as_chunks::<4>().0;
        if texels.is_empty() {
            return None;
        }
        let mut mean = [0.; 3];
        for t in texels {
            for (m, v) in mean.iter_mut().zip(t) {
                *m += f64::from(*v);
            }
        }
        for (s, m) in sum.iter_mut().zip(mean) {
            *s += weight as f64 * m / (texels.len() as f64 * 255.);
        }
        total += weight as f64;
    }
    (total > 0.).then(|| sum.map(|v| v / total))
}
/// An RGBA image's grey and alpha, when its red, green and blue are equal in every texel.
fn grey_alpha(rgba: &[u8]) -> Option<Vec<u8>> {
    let (texels, rest) = rgba.as_chunks::<4>();
    if !rest.is_empty() || !texels.iter().all(|p| p[0] == p[1] && p[1] == p[2]) {
        return None;
    }
    Some(texels.iter().flat_map(|p| [p[0], p[3]]).collect())
}

#[cfg(test)]
mod short_fade_tests {
    // Endor's NearSceneRange: full detail to 60 m at the 2004 game's shortest distance.
    #[test]
    fn short_view_distance_reads_the_first_and_third_values() {
        assert_eq!(super::short_fade(&serde_json::json!([50.0, 180.0, 60.0, 220.0]), [180., 220.]), [50., 60.]);
        assert_eq!(super::short_fade(&serde_json::json!([300.0, 180.0, 400.0, 220.0]), [180., 220.]), [180., 220.]);
        assert_eq!(super::short_fade(&serde_json::Value::Null, [180., 220.]), [180., 220.]);
    }
}
#[cfg(test)]
mod sky_seam_tests {
    fn picture(edge: [u8; 3], width: usize) -> Vec<u8> {
        let mut rgba = Vec::new();
        for _ in 0..4 {
            for x in 0..width {
                let shade = (x * 4) as u8;
                let px = if x == width - 1 { edge } else { [shade, shade, shade] };
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        rgba
    }
    // Geonosis's dome picture: orange at its left edge, dark grey at its right.
    #[test]
    fn a_picture_whose_edges_do_not_meet_is_seamed() {
        assert!(super::seams_across(&picture([200, 120, 40], 8), 8, 4));
    }
    #[test]
    fn a_tiling_picture_is_not() {
        assert!(!super::seams_across(&picture([2, 2, 2], 8), 8, 4));
        assert!(!super::seams_across(&[], 0, 0));
    }
}
#[cfg(test)]
mod upscaler_tests {
    use bfe_render::post_chain::layout::mode;
    // The temporal upscaler's history, motion and velocity images are half-float. A driver
    // that draws into none is given the spatial upscaler, never a battle that does not start.
    #[test]
    fn the_temporal_upscaler_needs_half_float_images() {
        assert_eq!(super::upscaler_mode("temporal", true), mode::TEMPORAL);
        assert_eq!(super::upscaler_mode("temporal", false), mode::SPATIAL);
        assert_eq!(super::upscaler_mode("a later choice", true), mode::TEMPORAL);
        for (choice, wanted) in [("off", mode::OFF), ("bilinear", mode::BILINEAR), ("spatial", mode::SPATIAL)] {
            assert_eq!((super::upscaler_mode(choice, true), super::upscaler_mode(choice, false)), (wanted, wanted));
        }
    }
    #[test]
    fn a_looks_bloom_levels_halve_the_window_rounding_down_and_the_other_images_keep_their_shares() {
        use bfe_render::post_chain::layout::resource as R;
        let (window, scene) = ([1921, 1080], [1366, 767]);
        assert_eq!(super::post_extent(R::LOOK_A, 1., window, scene), [960, 540]);
        assert_eq!(super::post_extent(R::LOOK_D2, 1., window, scene), [120, 67]);
        assert_eq!(super::post_extent(R::LOOK_E, 1., window, scene), [60, 33]);
        assert_eq!(super::post_extent(R::QUARTER, -0.25, window, scene), [481, 270]);
        assert_eq!(super::post_extent(R::POST, 1., window, scene), scene);
        assert!(super::post_image([8, 8], R::LOOK_B, true).contains("\"dataType\":1016"));
        assert!(super::post_image([8, 8], R::LOOK_B, false).contains("\"dataType\":1009"));
        assert!(super::post_image([8, 8], R::LOOK_GRADED, true).contains("\"dataType\":1009"));
    }
    // Above the window's size the scene is supersampled: the temporal
    // upscaler stands down to the spatial present, which there draws the
    // scene straight to the window through the composite, whose read
    // averages the scene pixels each window pixel covers.
    #[test]
    fn above_the_windows_size_temporal_stands_down_to_the_averaging_present() {
        assert_eq!(super::post_mode_at(mode::TEMPORAL, 1.5), mode::SPATIAL);
        assert_eq!(super::post_mode_at(mode::TEMPORAL, 1.0), mode::TEMPORAL);
        assert_eq!(super::post_mode_at(mode::TEMPORAL, 0.75), mode::TEMPORAL);
        assert_eq!(super::post_mode_at(mode::OFF, 1.5), mode::OFF);
        assert_eq!(super::post_mode_at(mode::BILINEAR, 1.5), mode::BILINEAR);
        assert_eq!(super::post_mode_at(mode::SPATIAL, 1.5), mode::SPATIAL);
    }
    // FXAA over a supersampled scene the present is about to average
    // (the composite's read averages what each window pixel covers, in
    // every present above the window's size) only repeats that average's
    // edge work at the full scene size: it stands down above the window's
    // own size, and only there. Under the temporal upscaler it never runs.
    #[test]
    fn fxaa_stands_down_where_the_present_already_antialiases() {
        use bfe_render::post_chain::layout::aa;
        assert_eq!(super::aa_at(mode::SPATIAL, 1.5, aa::FXAA), aa::OFF);
        assert_eq!(super::aa_at(mode::SPATIAL, 1.0, aa::FXAA), aa::FXAA);
        assert_eq!(super::aa_at(mode::SPATIAL, 0.75, aa::FAST), aa::FAST);
        assert_eq!(super::aa_at(mode::TEMPORAL, 1.0, aa::FXAA), aa::OFF);
        assert_eq!(super::aa_at(mode::TEMPORAL, 1.5, aa::FXAA), aa::OFF);
        assert_eq!(super::aa_at(mode::OFF, 1.5, aa::FXAA), aa::OFF);
        assert_eq!(super::aa_at(mode::BILINEAR, 1.5, aa::FXAA), aa::OFF);
        assert_eq!(super::aa_at(mode::OFF, 1.0, aa::FXAA), aa::FXAA);
        assert_eq!(super::aa_at(mode::BILINEAR, 1.0, aa::FAST), aa::FAST);
    }
    // Multisampling a target the temporal upscaler resolves repeats its
    // own antialiasing: the samples stand down under it at every scale,
    // and above the window's own size under every present.
    #[test]
    fn multisamples_stand_down_where_another_present_antialiases() {
        assert_eq!(super::samples_at(1.0, true, 4), 0);
        assert_eq!(super::samples_at(0.75, true, 4), 0);
        assert_eq!(super::samples_at(1.5, false, 4), 0);
        assert_eq!(super::samples_at(1.0, false, 4), 4);
        assert_eq!(super::samples_at(0.75, false, 2), 2);
        assert_eq!(super::samples_at(1.0, false, 0), 0);
    }
}
#[cfg(test)]
mod texture_capability_tests {
    use bfe_render::texture_format::{choose,Capabilities,Format};
    // Sandy Bridge on desktop GL lists ES3 compatibility and S3TC, no BC7.
    #[test]
    fn desktop_gl_without_bc7_takes_s3tc_not_emulated_etc2() {
        for embedded in [false,true]{
            let bits=super::texture_capabilities(|n|matches!(n,"GL_ARB_ES3_compatibility"|"GL_EXT_texture_compression_s3tc"),"Mesa Intel(R) HD Graphics 2000 (SNB GT1)",embedded);
            let c=Capabilities::from_bits(bits);
            assert_eq!(choose(c,true,false,256,256,bits&64!=0),Format::Bc1);
            assert_eq!(choose(c,true,true,256,256,bits&64!=0),Format::Bc3);
        }
    }
    #[test]
    fn only_a_grey_image_keeps_grey_and_alpha() {
        assert_eq!(super::grey_alpha(&[255, 255, 255, 7, 0, 0, 0, 0]), Some(vec![255, 7, 0, 0]));
        assert_eq!(super::grey_alpha(&[255, 255, 254, 7]), None);
    }
    // A GLES 3.0 GPU with no ASTC, BPTC or S3TC samples ETC2 (core there) rather than taking RGBA8.
    #[test]
    fn a_gles_gpu_with_no_desktop_format_takes_etc2() {
        let bits=super::texture_capabilities(|_|false,"Mali-G52",true);
        assert_eq!(choose(Capabilities::from_bits(bits),true,false,256,256,false),Format::Etc2Rgb);
        assert_eq!(choose(Capabilities::from_bits(super::texture_capabilities(|_|false,"llvmpipe",false)),true,false,256,256,false),Format::Rgba);
    }
}
enum PreparedSound {
    Ready(crate::online::sound_data::Prepared),
    Pending(std::thread::JoinHandle<Result<crate::online::sound_data::Prepared, String>>),
}

/// Exclusively owned CPU assets moved from admission to the GL thread.
pub(crate) struct Prepared {
    characters: Option<crate::characters::assets::Prepared>,
    spawn_objectives: [Vec<String>; 2],
    spawn_vehicles: std::collections::HashMap<String, [Vec<String>; 2]>,
    menu_grid: Option<u32>,
    menu_models: Vec<crate::menu_models::Model>,
    spawn_shots: Vec<bfe_battle_ui::spawn::CameraShot>,
    content: bfe_content_native::BattleContent,
    layer_ids: Vec<Vec<usize>>,
    details: Vec<Option<usize>>,
    foliage: Vec<bfe_content_native::foliage::Class>,
    foliage_images: Vec<usize>,
    canopy_leaf: Option<usize>,
    lamps:crate::lamps::Lamps,
    placed: bfe_content_native::placed::Placements,
    water: crate::water_host::Images,
    features: [u32; L::FEATURES_LENGTH],
    prepared_views: Option<infantry::Prepared>,
    prepared_particles: Option<crate::online::particles::Prepared>,
    prepared_hud: Option<crate::online::hud::Prepared>,
    prepared_sound: Option<PreparedSound>,
    prop_bumps: Option<std::collections::HashMap<String, usize>>,
    sky_modes: Vec<crate::static_scene::SkyMode>,
    /// Per image: a 2005 dome whose picture does not tile but is wrapped round more than once.
    sky_seams: Vec<bool>,
    used: Vec<bool>,
    live: bool,
    shadow_size: usize,
}
// SAFETY: Rc aliases exist only inside this sealed asset graph. Loader and
// preparation temporaries are dropped before construction returns. There are
// no GL objects, borrowed data, thread-local caches or callbacks in this type.
// Moving its sole owner between threads cannot race a reference count; once
// consumed by open_prepared, its ordinary Rc-bearing outputs are !Send again.
unsafe impl Send for Prepared {}
impl Prepared{
    pub fn shadows(&mut self,choice:&str){let(count,size)=crate::shadows::quality(choice);self.features[L::FEATURES_SHADOWS]=count as u32;self.features[L::FEATURES_CSM]=(count>0) as u32;self.shadow_size=size;}
}

// Immediate native GL calls can wait for the GPU. That wait is not CPU pressure.
pub(crate) use bfe_render::profile::CpuSample;

pub use crate::particle_worker::install as set_particle_loading_context;

pub(crate) struct FlightChart {
    half_turn: bool,
    pub symbols: std::collections::BTreeMap<u32, String>,
    pub path: Option<String>,
    pub center: [f64; 2],
    pub half: [f64; 2],
}

impl FlightChart {
    fn frame(world: &bfe_content::Value, has_picture: bool) -> Option<([f64; 2], [f64; 2])> {
        if let Some(frame) = Self::bounds(world) {
            return Some(frame);
        }
        // Without a map box, the picture covers the placed posts of the
        // selected mission with 100 metres of margin on the longer axis.
        // Include hidden posts, but never let a moving spawn shift the map.
        let mut low = [f64::INFINITY; 2];
        let mut high = [f64::NEG_INFINITY; 2];
        for post in world.get("commandPosts")?.as_array()? {
            let Some(matrix) = post.get("matrix").and_then(bfe_content::Value::as_array) else { continue };
            let [Some(x), Some(z)] = [12, 14].map(|i| matrix.get(i).and_then(bfe_content::Value::as_f64)) else { continue };
            for (axis, value) in [x, z].into_iter().enumerate() {
                low[axis] = low[axis].min(value);
                high[axis] = high[axis].max(value);
            }
        }
        let center = [0, 1].map(|i| (low[i] + high[i]) * 0.5);
        let [width, depth] = [0, 1].map(|i| high[i] - low[i]);
        // Keep the authored picture's scale. On a blank hologram, fit
        // even the corner posts inside the round mask.
        let span = if has_picture { width.max(depth) } else { width.hypot(depth) };
        let half = span * 0.5 + 100.;
        (half.is_finite() && center.iter().all(|v| v.is_finite())).then_some((center, [half; 2]))
    }

    fn bounds(world: &bfe_content::Value) -> Option<([f64; 2], [f64; 2])> {
        let regions = world.get("regions")?.as_array()?;
        let bounds = regions.iter().find(|r| {
            r.get("name").and_then(bfe_content::Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("mapbounds"))
        })?;
        let bounds = bfe_sim::space::bounds::parse_region(bounds)?;
        let half = [bounds.half_extents[0], bounds.half_extents[2]];
        let center = [bounds.center[0], bounds.center[2]];
        if !half.iter().all(|v| v.is_finite() && *v > 0.) || !center.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some((center, half))
    }

    fn projection(map: &serde_json::Value, mission: &bfe_content::Value) -> Option<Self> {
        let world = map["world"].as_str()?;
        let path = map["textures"].get(format!("{world}_map")).and_then(serde_json::Value::as_str).map(str::to_owned);
        let (center, half) = Self::frame(mission, path.is_some())?;
        Some(Self { path, center, half, symbols: Default::default(), half_turn: false })
    }

    fn read(content: &bfe_content_native::BattleContent) -> Option<Self> {
        let mut chart = Self::projection(&content.map, &content.content.battle.world)?;
        for side in &content.content.battle.sides {
            let Some(units) = side.units.as_object() else { continue };
            for (name, unit) in units.entries() {
                if matches!(unit.get("base").and_then(bfe_content::Value::as_str), Some("flyer" | "commandflyer")) {
                    if let Some(symbol) = unit.get("MapTexture").and_then(bfe_content::Value::as_str) {
                        chart.symbols.insert(audio_control::swbf2::zero_hash(name), symbol.to_ascii_lowercase());
                    }
                }
            }
        }
        chart.half_turn = chart::turned(content).unwrap_or(false);
        Some(chart)
    }
}

#[test]
fn chart_without_bounds_uses_the_placed_posts_in_the_selected_layers() {
    let frame = |json: &str| FlightChart::frame(&bfe_content::json::parse(json).unwrap(), true);
    let posts = r#""commandPosts":[
        {"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-480,0,90,1]},
        {"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-410,50,290,1]},
        {"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-390,0,120,1]}
    ]"#;
    let world = |regions| frame(&format!("{{{posts}, \"regions\":{regions}}}"));
    assert_eq!(world("[]"), Some(([-435., 190.], [200.; 2])));
    let mission = bfe_content::json::parse(&format!("{{{posts}}}")).unwrap();
    for textures in [serde_json::json!({}), serde_json::json!({"test_map":"paper.png"})] {
        let map = serde_json::json!({"world":"test", "textures":textures});
        let chart = FlightChart::projection(&map, &mission).expect("a frame even without a picture");
        assert_eq!(chart.path.as_deref(), map["textures"]["test_map"].as_str());
        assert_eq!(chart.center, [-435., 190.]);
        let half = if chart.path.is_some() { 200. } else { 45_f64.hypot(100.) + 100. };
        assert_eq!(chart.half, [half; 2]);
    }
    let bounds = r#"[{"name":"MapBounds","type":"box","position":[1,0,2],"size":[220,1,110]}]"#;
    assert_eq!(world(bounds), Some(([1., 2.], [220., 110.])));
    assert_eq!(frame(r#"{"regions":[],"commandPosts":[]}"#), None);
}

pub struct Scene {
    pub(crate) modern: Option<Box<crate::graphics::World>>,
    // A modern battle retains valid fallback texture names. The first GL
    // world draw commits their storage at the current settings and size.
    gl_targets_deferred: bool,
    pub(crate) spectator: Option<crate::spectator::Spectator>,
    /// Map-relative prepared chart used by the 2005 flight instruments.
    pub(crate) flight_chart: Option<FlightChart>,
    pub(crate) characters: Option<crate::characters::Characters>,
    /// The saberEffects setting is Enhanced (2005 blades: tinted glow, longer trail).
    pub(crate) saber_enhanced: bool,
    /// Enhanced: soldiers taken off the field alive fade out, the player's own next body fades in.
    pub(crate) arrivals_enhanced: bool,
    pub spawn_objectives: [Vec<String>;2],
    pub spawn_vehicles: std::collections::HashMap<String,[Vec<String>;2]>,
    pub menu_grid: Option<u32>,
    pub menu_models: Vec<crate::menu_models::Model>,
    pub spawn_shots: Vec<bfe_battle_ui::spawn::CameraShot>,
    pub bridge: Box<Bridge>,
    pub resources: Resources,
    far_source: u32,
    far_sample: u32,
    far_target: u32,
    // ParticleDepth's target and its depth texture in the renderer's table:
    // the opaque scene's depth, copied once a frame before anything blends,
    // for soft particles and arcs to fade against.
    depth_target: u32,
    depth_source: u32,
    depth_color_source: u32,
    depth_sample: u32,
    depth_color: u32,
    render_scale: f64,
    adaptive_scale: f64,
    resolution_target: f64,
    resolution_limit:f64,
    resolution_configured:bool,
    resolution_last_frame:Option<std::time::Instant>,
    resolution: bfe_sim::client::timing::Timing,
    resolution_fence: Option<(glow::Fence,std::time::Instant)>,
    // Timestamps at the frame's start, the scene's end and the frame's end; result pending; scene mark written.
    resolution_queries:Option<([glow::Query;3],bool,bool)>,
    resolution_query_active:bool,
    pub(crate) modern_resolution: Option<crate::graphics::ResolutionEvidence>,
    resolution_gpu_ms:f64,
    resolution_scene_ms:f64,
    resolution_cpu_ms:f64,
    resolution_cpu_sample:Option<CpuSample>,
    /// Whether the context's timestamp queries work, once asked.
    resolution_timestamps:Option<bool>,
    render_size: [i32; 2],
    reduced_far_terrain: bool,
    shadows_enabled: bool,
    shadow_bones: usize,
    shadow_groups: usize,
    shadow_size: usize,
    features: [u32; L::FEATURES_LENGTH],
    bump_mapping: bool,
    terrain_detail: bool,
    /// What the battle's mods bring of their own, where the Enhanced change of it steps aside.
    mod_own: ModOwn,
    post_images: Vec<(u32, u32, u32, usize, f64)>,
    post_mode: usize,
    // The antialiasing setting's samples as the driver accepts them, before
    // the scene's scale is applied to them; -1 until first applied.
    aa_wanted: i32,
    // The upscaler mode the setting asks for, before the scene's scale is
    // applied to it (see `effective_post_mode`).
    upscaler_wanted: usize,
    // The driver completed none of the temporal upscaler's images after all: the spatial one
    // stands in for the rest of the battle.
    temporal_refused: bool,
    temporal_motion: Option<bfe_render::native_motion::NativeMotion>,
    blur_downsize: f64,
    // The bloom targets' share of the scene: a 2005 map's own (its HDR
    // effect's DownSizeFactor), a quarter otherwise.
    bloom_downsize: f64,
    profile_start: Option<std::time::Instant>,
    /// This frame's last passes draw into the window itself, not the canvas (see `set_direct`).
    pub direct: bool,
    /// The last drawn frame's `direct`: that one is cleared before each battle step.
    drawn_direct: bool,
    /// The battle is the spawn stage's backdrop this frame: the command posts' holograms stay
    /// out of it (the picked post's one stood in the screen's middle, behind the soldier).
    pub stage_backdrop: bool,
    profile_rss_after: bool,
    bloom: bool,
    // A 2005 mod's look (its Shader Patch effects; its table already a texture).
    look: Option<crate::look::Look>,
    soft_focus: bool,
    /// The post effects an enabled mod brings its own of in this battle (`set_mod_post`).
    mod_post: ModPost,
    vehicle_blur: bool,
    vehicle_speed: f64,
    depth_texture: u32,
    is_swbf2: bool,
    pub(crate) is_space: bool,
    light2_data: Option<[f64; shader::LIGHT2_FLOATS]>,
    light_regions: Vec<LightRegionMeta>,
    region_slots: Vec<usize>,
    static_locals: Vec<StaticLocal>,
    local_slots: Option<Vec<usize>>,
    local_pack_eye: Option<[f64; 3]>,
    active_shadow_region: Option<usize>,
    floor_shadow: Option<crate::floor_shadow::FloorShadow>,
    near_far_plane: f64,
    far_near: f64,
    far_reach: f64,
    distance_scale: f64,
    near_range: [f64; 2],
    /// The near scene as the view distance now sets it: where its fade starts and its far plane.
    near_band: [f64; 2],
    /// The near scene's fade at the 2004 game's shortest view distance (NearSceneRange's first and third values).
    near_short: [f64; 2],
    shadows: Option<crate::shadows::Shadows>,
    canopies: Option<crate::canopies::Canopies>,
    tree_sun: [f64;3],
    lamps:crate::lamps::Lamps,
    lamp_worlds:Vec<u32>,
    image_step: [f64; bfe_render::post::STEP],
    image_state: [f64; bfe_render::post::STATE],
    pub canvas: Canvas,
    pub admitted: usize,
    pub deferred: usize,
    pub draws: u64,
    pub size: [i32; 2],
    static_content: crate::static_scene::Admission,
    far_projection: [f64; 16],
    far_world_slots: Vec<usize>,
    near_world_ids: Vec<u32>,
    // A battle's own frame; an inspected map draws straight on the canvas.
    frame: Option<SceneFrame>,
    // Graphics.textures: the content's images, which follow the anisotropy
    // setting, and the value they were last given.
    // Each with whether it is compressed and whether it is clamped (image_sampling).
    filtered: Vec<(u32,bool,bool)>,
    anisotropy: f64,
    water: Option<crate::water_host::WaterHost>,
    water_data: usize,
    water_time: f64,
    // The soldiers on foot, gathered each frame for the water's waders.
    water_soldiers: Vec<(u32, [f64; 3], [f64; 3])>,
    storm: Option<crate::storm_host::StormHost>,
    lightning: Option<lightning::Sky>,
    flyers: Option<crate::sky_host::SkyHost>,
    sun: Option<crate::sun_host::SunHost>,
    pub online: Option<Box<crate::online::replicas::Replicas>>,
    pub(crate) infantry: infantry::Admission,
}
// Graphics.sceneTarget: the near scene is drawn over the far scene's image
// into a target of its own, which the antialiasing setting multisamples,
// and the post chain puts the resolved image on the canvas. The HUD and
// the pages are drawn on the canvas after it, at one sample.
struct SceneFrame {
    source: u32,
    sample: u32,
    target: u32,
    texture: u32,
    // The samples of the near scene's target and of the far scene's.
    samples: i32,
    far_samples: i32,
    // The post chain's antialiasing pass (post_chain aa).
    aa: usize,
    // Where aaSamples and farAaSamples sit in the frame's values.
    slots: [usize; 2],
    // Half-float colour: a 2005 map with its own bloom keeps the light its
    // glowing surfaces give above white for the bloom to find.
    wide: bool,
}
// The canvas dimensions are already device pixels, as in getDrawingBufferSize.
fn render_extent(canvas:[i32;2],base:f64,adaptive:f64)->[i32;2]{
    let scale=effective_scale(canvas,base,adaptive);
    canvas.map(|v|(v as f64*scale).round().max(1.)as i32)
}
// Dynamic resolution never draws the scene below 720 lines or half the window, whichever is
// larger (a smaller picture stops looking like the game), unless the player chose a lower scale.
fn effective_scale(canvas:[i32;2],base:f64,adaptive:f64)->f64{
    let floor=(720./canvas[1].max(1) as f64).clamp(0.5,1.);
    (base*adaptive).max(base.min(floor))
}
// Whether drawing the scene smaller is worth it for a slow frame: the floor would bring it under
// the controller's slow line (85% of the budget), or take at least a quarter off it. The GPU time
// that is not the scene's (the stretch or post chain to the window, the HUD, the interface) stays
// whatever the scene's size. Unknown split: yes.
fn resolution_can_help(total_ms:f64,scene_ms:f64,scale:f64,floor:f64,budget_ms:f64)->bool{
    if !(scene_ms.is_finite()&&total_ms.is_finite()&&scale>0.)||budget_ms<=0.{return true;}
    if total_ms<=budget_ms*0.85{return true;}
    let ratio=(floor/scale).min(1.);
    let saving=scene_ms.clamp(0.,total_ms)*(1.-ratio*ratio);
    total_ms-saving<=budget_ms*0.85||saving>=total_ms*0.25
}
/// The post chain's mode for the UPSCALER setting (an unknown choice is the temporal one). The
/// temporal upscaler's images are half-float: on a driver that draws into none the spatial
/// upscaler stands in for it.
fn upscaler_mode(upscaler: &str, temporal_images: bool) -> usize {
    use bfe_render::post_chain::layout::mode;
    match upscaler {
        "bilinear" => mode::BILINEAR,
        "spatial" => mode::SPATIAL,
        "off" => mode::OFF,
        _ if temporal_images => mode::TEMPORAL,
        _ => mode::SPATIAL,
    }
}
/// The post chain's mode at one present scale: above the window's own
/// size the temporal upscaler stands down to the spatial present, which
/// averages the supersampled scene pixels each window pixel covers.
fn post_mode_at(wanted: usize, scale: f64) -> usize {
    use bfe_render::post_chain::layout::mode;
    if wanted == mode::TEMPORAL && scale > 1.0 {
        mode::SPATIAL
    } else {
        wanted
    }
}
/// The FXAA pass at one present mode and scale: none under the temporal
/// upscaler, and none above the window's own size, where the present
/// averages the supersampled scene pixels each window pixel covers and
/// so already antialiases the frame.
fn aa_at(post_mode: usize, scale: f64, setting: usize) -> usize {
    use bfe_render::post_chain::layout::{aa, mode};
    if post_mode == mode::TEMPORAL || scale > 1.0 {
        aa::OFF
    } else {
        setting
    }
}
/// The near scene target's multisample count: the setting's, standing
/// down above the window's own size (supersampling already holds more
/// than one scene sample a window pixel) and under the temporal
/// upscaler at any scale (its jittered history antialiases by itself,
/// as the far scene's samples already stand down there).
fn samples_at(scale: f64, temporal: bool, wanted: i32) -> i32 {
    if scale > 1.0 || temporal { 0 } else { wanted }
}
// A post image: the temporal upscaler's are half-float, as are a mod's look's
// bloom levels where the driver draws into half-float (`half`).
fn post_image(size:[i32;2],slot:usize,half:bool)->String{
    use bfe_render::post_chain::layout::resource as R;
    if matches!(slot,R::HISTORY0|R::HISTORY1|R::MOTION|R::VELOCITY)||half&&look_level(slot).is_some(){serde_json::json!({"width":size[0],"height":size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1016,"srgb":false,"renderTarget":true}).to_string()}else{frame_image(size)}
}
// A mod's look's bloom levels (the first level, then each smaller one, then
// the four the way back up writes).
const LOOK_LEVELS: [usize; 9] = {
    use bfe_render::post_chain::layout::resource as R;
    [R::LOOK_A, R::LOOK_B, R::LOOK_C, R::LOOK_D, R::LOOK_E, R::LOOK_A2, R::LOOK_B2, R::LOOK_C2, R::LOOK_D2]
};
// How many times a look's bloom level halves the window (as the look sizes them at the window's size,
// rounding down; a larger or smaller scene is read as one of that size).
fn look_level(slot: usize) -> Option<u32> {
    use bfe_render::post_chain::layout::resource as R;
    match slot {
        R::LOOK_A | R::LOOK_A2 => Some(1),
        R::LOOK_B | R::LOOK_B2 => Some(2),
        R::LOOK_C | R::LOOK_C2 => Some(3),
        R::LOOK_D | R::LOOK_D2 => Some(4),
        R::LOOK_E => Some(5),
        _ => None,
    }
}
// A post image's size: a look's bloom level halves the canvas (`window`); otherwise a
// negative factor is that share of the canvas (`window`), a positive one of
// the scene, rounded up.
fn post_extent(slot: usize, factor: f64, window: [i32; 2], scene: [i32; 2]) -> [i32; 2] {
    if let Some(k) = look_level(slot) {
        return window.map(|v| (v >> k).max(1));
    }
    if factor < 0. { window.map(|v| (v as f64 * -factor).ceil().max(1.) as i32) } else { scene.map(|v| (v as f64 * factor).ceil().max(1.) as i32) }
}
// A frame-sized colour image a target draws into.
// The far scene's image (sky, horizon and far terrain) at the reduced far terrain setting is drawn at half
// the scene's size and stretched when read: it is distant, fogged scenery behind the near scene, and at
// 1920x1080 on an Intel HD 2000 the full-size far pass cost 7.4 ms of a 20 ms frame. The near scene reads it
// by its own pixel position over `resolution`, so any size of the far image lines up.
// The reduced far image never drops below this many lines: smaller, the mountains and forests the far scene
// draws on open maps (Kashyyyk) blur into one smear.
const FAR_MIN_LINES: f64 = 540.;
/// The far image's size: the scene's, never above the window's own size
/// (it is distant scenery read by screen position, so above the window's
/// size a supersampled scene already holds a far sample a window pixel),
/// or with reduced far terrain down to half of that, but no fewer than
/// FAR_MIN_LINES lines (so a 960x540 scene keeps a full-size far image and a 1920x1080 one gets 960x540).
pub(crate) fn far_extent(size: [i32; 2], window: [i32; 2], reduced: bool) -> [i32; 2] {
    let size = [size[0].min(window[0]).max(1), size[1].min(window[1]).max(1)];
    if !reduced { return size; }
    let scale = (FAR_MIN_LINES / size[1].max(1) as f64).clamp(0.5, 1.);
    size.map(|v| ((v as f64 * scale).round() as i32).max(1))
}
/// The particle depth target's size: the scene's, never above the window's
/// own size. Its readers above the window's size (soft particles, shields,
/// haze) sample it by screen position, so a sample a window pixel is all
/// they read, as with the water's scene copy, whose depth it takes when
/// the water copies the scene: the copy is then one to one instead of
/// stretched over a supersampled target. The temporal upscaler's readers,
/// which fetch it pixel by pixel, run only at or below the window's size,
/// where it keeps the scene's own.
fn particle_depth_extent(size: [i32; 2], window: [i32; 2]) -> [i32; 2] {
    [size[0].min(window[0]).max(1), size[1].min(window[1]).max(1)]
}
// The near scene's colour image: half-float when `wide`.
fn scene_image(size: [i32; 2], wide: bool) -> String {
    if !wide {
        return frame_image(size);
    }
    serde_json::json!({"width":size[0],"height":size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1016,"srgb":false,"renderTarget":true}).to_string()
}
/// The post effects an enabled mod brings its own of in a battle (`Scene::set_mod_post`; a 2005
/// mod's Shader Patch look sets it as the battle loads). Only the kinds the game draws its own of
/// are here: the game has no colour grading, vignette or sharpening of its own, so a mod's of
/// those has nothing to step aside for. Soft focus is the map's own blur (its effects file): a
/// mod's look turns it off where the Shader Patch would.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModPost {
    /// A mod's look leaves the game's bloom out in this battle, as the Shader Patch does: the
    /// 2004 bloom and glow and the 2005 Light Bloom step aside. A world a mod drew without such
    /// a look keeps the Light Bloom setting, as the 2005 game draws it: a mod made without the
    /// patch was made under that bloom.
    pub bloom: bool,
}

/// What an enabled mod brings of its own to a battle's map (its content's record of changes,
/// `.mod-changes.json`): the Enhanced change of each such thing steps aside, and it draws as
/// the mod has it, as Classic draws it. The ground the mod painted keeps its layers sharp in
/// the distance and its baked light (no Enhanced terrain shade); its sky keeps the dome's own
/// seams (the Enhanced storm sky reads the same entry); its sun keeps the disc where its flare
/// settings put it; its sky traffic keeps the game's own flights. Empty with every mod off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModOwn {
    pub ground: bool,
    pub sky: bool,
    pub sun: bool,
    pub flyers: bool,
}
impl ModOwn {
    pub fn read(changes: &bfe_content::mods_changes::ModChanges, map: &str) -> Self {
        let map = map.to_ascii_lowercase();
        if changes.is_empty() || map.is_empty() {
            return Self::default();
        }
        let extra_paint = format!("maps/{map}/terrain_weights_");
        Self {
            ground: changes.file(&format!("maps/{map}/terrain_weights.bin"))
                || changes.files.range(extra_paint.clone()..).next().is_some_and(|name| name.starts_with(&extra_paint) && name.ends_with(".bin")),
            sky: changes.map_key(&map, "sky"),
            sun: changes.entry(crate::sun_host::FILE, "maps", &map),
            flyers: changes.under(&format!("maps/{map}/sky")),
        }
    }
}
/// A 2005 map's bloom (its HDR effect). The 2005 game makes the bloom for
/// every map; a map's own HDR effect (kept in the mission's effect pack)
/// only sets the values it names, the rest keep the game's own.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Swbf2Bloom {
    threshold: f64,
    factor: f64,
    passes: f64,
    weight: f64,
    downsize: f64,
}
/// The 2005 game's bloom for a map that names no value of its own.
const SWBF2_BLOOM: Swbf2Bloom = Swbf2Bloom { threshold: 0.5, factor: 1., passes: 5., weight: 1.2, downsize: 0.25 };
fn swbf2_bloom(pack: &bfe_content::Value) -> Swbf2Bloom {
    let hdr = pack.get("hdr");
    let field = |key: &str, game: f64| {
        hdr.and_then(|h| h.get(key)).and_then(bfe_content::Value::as_f64).filter(|v| v.is_finite()).unwrap_or(game)
    };
    let d = SWBF2_BLOOM;
    Swbf2Bloom {
        threshold: field("GlowThreshold", d.threshold),
        factor: field("GlowFactor", d.factor).max(0.),
        passes: field("NumBloomPasses", d.passes).max(0.).floor(),
        weight: field("MaxTotalWeight", d.weight),
        downsize: field("DownSizeFactor", d.downsize).clamp(1. / 64., 1.),
    }
}
fn swbf2_shadow_intensity(pack: &bfe_content::Value) -> Option<f64> {
    pack.get("shadowIntensity")
        .and_then(bfe_content::Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0., 1.))
}
// Tells the 2005 baked surfaces whether the moving casters' maps are drawn
// (bfeLightMeta.w): with shadows off they read nothing from them.
fn unit_shadows_live(bridge: &mut Bridge, l2: &mut [f64; shader::LIGHT2_FLOATS], live: bool) {
    l2[shader::LIGHT2_META + 3] = if live { 1. } else { 0. };
    bridge.r.core.set_light2(l2);
}
fn frame_image(size: [i32; 2]) -> String {
    serde_json::json!({"width":size[0],"height":size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1009,"srgb":false,"renderTarget":true}).to_string()
}
// A target over `color` with a depth buffer of its own. `stencil` gives the
// depth buffer the canvas's format, which a depth copy between them needs.
fn frame_target(size: [i32; 2], color: u32, stencil: bool, samples: i32) -> String {
    serde_json::json!({"width":size[0],"height":size[1],"color":color,"depth":null,"depthBuffer":true,"stencil":stencil,"samples":samples,"resolveDepth":false,"resolveStencil":false,"cube":false}).to_string()
}
// How a content image is sampled (loadTexture: repeating, trilinear)
// at an anisotropy. The driver's limit is applied where the value is set.
fn content_sampling(anisotropy: f64) -> String {
    format!(
        r#"{{"wrapS":1000,"wrapT":1000,"wrapR":1000,"min":1008,"mag":1006,"anisotropy":{anisotropy},"flip":false,"premultiply":false,"alignment":1,"mipmaps":true,"compare":null}}"#
    )
}
/// [`content_sampling`] for one image: a compressed one brings its own mips, and a clamped
/// one ends at its edges instead of repeating, with the same filtering.
pub(crate) fn image_sampling(anisotropy: f64, compressed: bool, clamped: bool) -> String {
    let mut sampling = content_sampling(anisotropy);
    if compressed {
        sampling = sampling.replace("\"mipmaps\":true", "\"mipmaps\":false");
    }
    if clamped {
        sampling = sampling.replace("\"wrapS\":1000,\"wrapT\":1000", "\"wrapS\":1001,\"wrapT\":1001");
    }
    sampling
}

// Build the four settings once per load or filtering change, independent of map size.
fn image_sampling_modes(anisotropy: f64) -> [[String; 2]; 2] {
    [false, true].map(|compressed| [false, true].map(|clamped| image_sampling(anisotropy, compressed, clamped)))
}

/// Frees what a battle's opening read once its scene is built: the largest
/// parts one at a time and the map's description a few thousand values at a
/// time, each part a loading step when the frame's time is used up, instead
/// of all of it in one frame (half a second on Naboo Plains on a 4-core PC).
/// Plain CPU data: no GPU object is freed here.
async fn release_content(mut content: bfe_content_native::BattleContent) {
    use crate::loading_work::checkpoint;
    drop(std::mem::take(&mut content.world));
    checkpoint().await;
    drop(std::mem::take(&mut content.models));
    checkpoint().await;
    drop(std::mem::take(&mut content.actors));
    checkpoint().await;
    drop(std::mem::take(&mut content.textures.images));
    checkpoint().await;
    drop(std::mem::take(&mut content.units));
    checkpoint().await;
    drop(std::mem::take(&mut content.content.prop_bodies));
    checkpoint().await;
    drop(std::mem::take(&mut content.content.vehicle_templates));
    checkpoint().await;
    drop(std::mem::take(&mut content.content.actors));
    checkpoint().await;
    release_value(std::mem::take(&mut content.map)).await;
    let battle = &mut content.content.battle;
    for value in [&mut battle.map_data, &mut battle.world, &mut battle.common, &mut battle.effects, &mut battle.anim_meta, &mut battle.soldier_def] {
        release_document(std::mem::replace(value, bfe_content::Value::Null)).await;
    }
    for value in [&mut battle.nav, &mut battle.props, &mut battle.ai_mission, &mut battle.vehicle_def, &mut battle.side_fx] {
        if let Some(value) = value.take() {
            release_document(value).await;
        }
    }
    checkpoint().await;
    // What is left, a list item at a time (sides, bodies, clips, packs, effects).
    let battle = &mut content.content.battle;
    release_each(std::mem::take(&mut battle.sides)).await;
    release_each(std::mem::take(&mut battle.bodies)).await;
    release_each(std::mem::take(&mut battle.walkers)).await;
    release_each(std::mem::take(&mut battle.class_data)).await;
    let read = &mut content.content;
    release_each(std::mem::take(&mut read.weapon_packs)).await;
    release_each(std::mem::take(&mut read.body_clips)).await;
    release_each(std::mem::take(&mut read.unit_clips)).await;
    release_each(std::mem::take(&mut read.walker_clips)).await;
    release_each(std::mem::take(&mut read.prop_clips)).await;
    release_each(std::mem::take(&mut read.death_regions)).await;
    release_each(read.vehicle_models.take().into_iter().chain(read.vehicle_extras.take()).chain(read.props_models.take()).collect()).await;
    release_each(std::mem::take(&mut content.effects)).await;
    release_each(std::mem::take(&mut content.skins)).await;
    release_each(std::mem::take(&mut content.craft_rigs)).await;
    drop(content);
}

/// Drops a list one item a loading step at a time.
async fn release_each<T>(items: Vec<T>) {
    for item in items {
        drop(item);
        crate::loading_work::checkpoint().await;
    }
}

/// `release_value` for the simulation's documents (shared parts are only
/// released: whoever else holds them keeps them).
async fn release_document(value: bfe_content::Value) {
    let mut stack = vec![value.into_children().into_iter()];
    let mut freed = 0u32;
    while let Some(top) = stack.last_mut() {
        match top.next() {
            Some(value) => {
                let children = value.into_children();
                if !children.is_empty() {
                    stack.push(children.into_iter());
                }
            }
            None => drop(stack.pop()),
        }
        freed = freed.wrapping_add(1);
        if freed % 4096 == 0 {
            crate::loading_work::checkpoint().await;
        }
    }
}

/// Drops a JSON description in loading steps, depth first, holding only the
/// open arrays and objects of the path being freed.
async fn release_value(value: serde_json::Value) {
    enum Open {
        Items(std::vec::IntoIter<serde_json::Value>),
        Fields(serde_json::map::IntoIter),
    }
    fn open(value: serde_json::Value) -> Option<Open> {
        match value {
            serde_json::Value::Array(items) => Some(Open::Items(items.into_iter())),
            serde_json::Value::Object(fields) => Some(Open::Fields(fields.into_iter())),
            _ => None,
        }
    }
    let mut stack: Vec<Open> = open(value).into_iter().collect();
    let mut freed = 0u32;
    while let Some(top) = stack.last_mut() {
        let next = match top {
            Open::Items(items) => items.next(),
            Open::Fields(fields) => fields.next().map(|(_, value)| value),
        };
        match next {
            Some(value) => stack.extend(open(value)),
            None => drop(stack.pop()),
        }
        freed = freed.wrapping_add(1);
        if freed % 4096 == 0 {
            crate::loading_work::checkpoint().await;
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        // A cancelled admission or an early return by a standalone viewer
        // can skip the battle controller's normal end-of-round report.
        self.release_resolution_timers();
    }
}

impl Scene {
    pub fn load(
        root: &Path,
        map: &str,
        size: [i32; 2],
        load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        Self::load_with_random(root, map, size, None, load)
    }
    pub(crate) fn capture(root: &Path, map: &str, layer: Option<&str>, size: [i32; 2],
        load: impl FnMut() -> glow::Context) -> Result<(Self, MapCamera), String> {
        let (mut loader, map) = Loader::for_map(root, map);
        loader.compressed = false;
        Self::admit(loader.inspect(map, layer)?, map, size, None, false, load)
    }

    /// Recorded random draws are admission facts, shared with a client view.
    /// Ordinary inspection uses one deterministic host stream instead.
    pub fn load_with_random(
        root: &Path,
        map: &str,
        size: [i32; 2],
        random_values: Option<&[f64]>,
        load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        if random_values.is_some_and(|v| {
            v.len() > 4_194_304 || v.iter().any(|x| !x.is_finite() || !(0.0..1.0).contains(x))
        }) {
            return Err("invalid foliage random admission stream".into());
        }
        let (mut loader, map) = Loader::for_map(root, map);
        loader.compressed = false;
        let content = loader.load(map, &format!("map={map}&seed=1"))?;
        Self::admit(content,map,size,random_values,false,load)
    }
    /// Online joins admit the advertised mission from local files. The server
    /// cannot supply asset paths or executable class definitions at runtime.
    pub fn load_online(
        root: &Path,
        query: &str,
        size: [i32; 2],
        mut load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        let prepared = Self::prepare_online(root, query, TextureOptions::discover(&load(), true), "")?;
        crate::loading_work::finish(Self::open_prepared(prepared, size, load))
    }
    /// The scene of a 2005 battle's content a join plays.
    pub(crate) fn prepare_online_content(content: bfe_content_native::BattleContent, map: &str, audio_language: &str) -> Result<Prepared, String> {
        Self::prepare_scene(content, map, None, true, audio_language)
    }
    /// A 2005 battle's content as a join plays it: the files its offered
    /// digest was computed from as that reading saw them (`pinned`), every
    /// other file from the folder.
    pub(crate) fn online_content_swbf2(root: &Path, map: &str, query: &str, textures: TextureOptions,
        pinned: Option<std::sync::Arc<bfe_content::files::Pinned>>) -> Result<bfe_content_native::BattleContent, String> {
        let mut loader = Loader::from_resolved_root(root, bfe_family::GameFamily::Swbf2);
        loader.compressed = textures.compressed;
        loader.max_texture_size = textures.max_size;
        loader.texture_capabilities = textures.capabilities;
        let setup = Self::online_mission_setup(root, map, query, pinned.as_deref())?;
        let mut shots = None;
        let mut bird_flock = None;
        let mut team_sides = None;
        if let Some(setup) = setup {
            loader.skin_requests = Some(setup.skin_requests);
            loader.side_reads = Some(setup.side_reads);
            loader.asteroid_fills = setup.asteroid_fills;
            loader.vehicle_teams = Some(bfe_content::vehicle_swbf2::TeamSetup { factions: setup.factions });
            shots = Some(setup.camera_shots);
            bird_flock = setup.bird_flock;
            team_sides = Some(setup.team_sides);
        } else {
            // A joined battle without a verified setup cannot claim any scripted looks.
            loader.skin_requests = Some(Vec::new());
        }
        loader.pinned = pinned;
        let mut content = loader.load_for_family(bfe_family::GameFamily::Swbf2, map, query)?;
        content.mission_camera_shots = shots;
        content.mission_bird_flock = bird_flock;
        content.mission_team_sides = team_sides;
        Ok(content)
    }
    /// Joined play reads the mission's factions and deployment shots from the files used for admission.
    fn online_mission_setup(root: &Path, map: &str, query: &str, pinned: Option<&bfe_content::files::Pinned>)
        -> Result<Option<bfe_sim::world::admit::mission::SceneSetup>, String> {
        let fields = bfe_content::mission::Query::parse(query);
        let mode = Some(fields.get("mode")).filter(|mode| !mode.is_empty()).unwrap_or(bfe_family::DEFAULT_MODE);
        let era = match fields.get("era") {
            "" => bfe_content::mission::era_of_side(fields.get("side")).unwrap_or("cw"),
            era => era,
        };
        let selection = bfe_sim::world::admit::mission::MissionSelection {
            family: bfe_family::GameFamily::Swbf2, map: map.to_owned(), era: era.to_owned(), mode: mode.to_owned(),
            seed: fields.get("seed").parse().unwrap_or(1),
        };
        let disk = bfe_content::files::DirFiles::from_resolved_root(root, bfe_family::GameFamily::Swbf2);
        let files = bfe_content::files::PinnedFiles::new(pinned, &disk);
        use bfe_content::files::Files;
        if files.read(&format!("maps/{map}/scripts/{era}-{mode}.json")).is_none() {
            return Ok(None);
        }
        // A failed load would leave a joined pilot flying through a different asteroid field.
        bfe_sim::world::admit::mission::scene_setup(&files, &selection)
            .map(Some)
            .map_err(|err| format!("mission setup for {map}/{era}-{mode} failed: {err}"))
    }
    /// The scene of a 2004 battle, from its query as written. A `family=` key
    /// in it names nothing: a server copies a rotation entry's side field into
    /// its query verbatim.
    pub(crate) fn prepare_online(root: &Path, query: &str, textures: TextureOptions, audio_language: &str) -> Result<Prepared, String> {
        let selection = bfe_content::mission::Query::parse(query);
        let map = if selection.get("map").is_empty() {
            "nab2"
        } else {
            selection.get("map")
        };
        // A qualified selection names its family; a bare id belongs to the root.
        let (loader, map) = Loader::for_map(root, map);
        Self::prepare_loaded(loader, map, query, textures, true, audio_language)
    }
    pub(crate) fn prepare_characters(root:&Path,query:&str,textures:TextureOptions,live:bool)->Result<Prepared,String>{
        let selection=bfe_content::mission::Query::parse(query);
        let map=selection.get("map").strip_prefix("swbf2/").unwrap_or(selection.get("map"));
        Self::prepare_selected(root, bfe_content_native::GameFamily::Swbf2, map, query, textures, live, "")
    }
    pub(crate) fn prepare_selected(
        root: &Path, family: bfe_content_native::GameFamily, map: &str, query: &str,
        textures: TextureOptions, live: bool, audio_language: &str,
    ) -> Result<Prepared,String> {
        Self::prepare_loaded(Loader::from_resolved_root(root, family), map, query, textures, live, audio_language)
    }
    fn prepare_loaded(mut loader: Loader, map: &str, query: &str, textures: TextureOptions, live: bool, audio_language: &str)
        -> Result<Prepared,String> {
        loader.compressed = textures.compressed;
        loader.max_texture_size = textures.max_size;
        loader.texture_capabilities = textures.capabilities;
        let family = loader.family();
        Self::prepare_scene(loader.load_for_family(family, map, query)?, map, None, live, audio_language)
    }
    /// Open the map and active layers selected by an admitted developer mission.
    pub fn load_developer_mission(
        root: &Path,
        resources: &bfe_sim::world::admit::mission::MissionResources,
        size: [i32; 2],
        mut load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        let textures = TextureOptions::discover(&load(), true);
        let prepared = Self::prepare_developer_mission(root, resources, textures)?;
        crate::loading_work::finish(Self::open_prepared(prepared, size, load))
    }

    fn prepare_developer_mission(
        root: &Path,
        resources: &bfe_sim::world::admit::mission::MissionResources,
        textures: TextureOptions,
    ) -> Result<Prepared, String> {
        Self::prepare_scripted(root, &resources.selection.map, &resources.query, &resources.mission_json, textures, false, "")
    }

    pub(crate) fn prepare_scripted(
        root: &Path, map: &str, query: &str, mission: &str, textures: TextureOptions, live: bool, audio_language: &str,
    ) -> Result<Prepared, String> {
        let mut loader = Loader::detect(root);
        loader.compressed = textures.compressed;
        loader.max_texture_size = textures.max_size;
        loader.texture_capabilities = textures.capabilities;
        Self::prepare_scene(loader.load_scripted_mission(map, query, mission)?, map, None, live, audio_language)
    }
    fn admit(
        content: bfe_content_native::BattleContent,
        map: &str,
        size: [i32; 2],
        random_values: Option<&[f64]>,
        live: bool,
        mut load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        let prepared = Self::prepare_scene(content, map, random_values, live, "")?;
        crate::loading_work::finish(Self::open_prepared(prepared, size, load))
    }
    fn prepare_scene(
        mut content: bfe_content_native::BattleContent,
        map: &str,
        random_values: Option<&[f64]>,
        live: bool,
        audio_language: &str,
    ) -> Result<Prepared, String> {
        let characters=crate::characters::assets::prepare(&mut content)?;
        let spawn_screen = content.content.battle.world.get("spawnScreen");
        let strings = |value: Option<&bfe_content::Value>| {
            value
                .and_then(bfe_content::Value::as_array)
                .map_or_else(Vec::new, |rows| {
                    rows.iter()
                        .filter_map(bfe_content::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
        };
        let spawn_objectives = std::array::from_fn(|i| {
            strings(
                spawn_screen
                    .and_then(|s| s.get("teams"))
                    .and_then(|t| t.get(&(i + 1).to_string()))
                    .and_then(|t| t.get("objectives")),
            )
        });
        let spawn_vehicles = spawn_screen
            .and_then(|s| s.get("postVehicles"))
            .and_then(bfe_content::Value::as_object)
            .map_or_else(std::collections::HashMap::new, |posts| {
                posts
                    .entries()
                    .map(|(name, teams)| {
                        (
                            name.to_string(),
                            std::array::from_fn(|i| strings(teams.get(&(i + 1).to_string()))),
                        )
                    })
                    .collect()
            });
        let spawn_shots = content.mission_camera_shots.as_ref()
            .or_else(|| spawn_screen.and_then(|s| s.get("cameraShots")))
            .and_then(bfe_content::Value::as_array)
            .map_or_else(Vec::new, |shots| {
                shots
                    .iter()
                    .filter_map(|s| {
                        let p = s.get("position")?.as_array()?;
                        let q = s.get("quaternion")?.as_array()?;
                        if p.len() != 3 || q.len() != 4 {
                            return None;
                        }
                        Some(bfe_battle_ui::spawn::CameraShot {
                            position: [p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?],
                            quaternion: [
                                q[0].as_f64()?,
                                q[1].as_f64()?,
                                q[2].as_f64()?,
                                q[3].as_f64()?,
                            ],
                        })
                    })
                    .collect()
            });
        let menu_grid = if live {
            content
                .texture_paths
                .get("shell_cube")
                .map(|p| content.textures.load(p))
                .transpose()?
                .map(|id| id as u32)
        } else {
            None
        };
        let menu_models = if live && (characters.is_none() || content.content.battle.common.get("holograms").is_some()) {
            crate::menu_models::prepare(&mut content)?
        } else {
            Vec::new()
        };
        // Resolve terrain sampler identities through the authored map table,
        // before GPU admission freezes the texture bank and frame storage.
        let mut layers = std::collections::BTreeMap::new();
        if let Some(table) = content
            .content
            .battle
            .world
            .get("textures")
            .and_then(|v| v.as_object())
        {
            for (name, path) in table.entries() {
                if let Some(path) = path.as_str() {
                    layers.insert(name.to_lowercase(), format!("maps/{map}/{path}"));
                }
            }
        }
        let canopy_leaf=content.map["treeCanopies"]["texture"].as_str().map(|name|{
            let path=layers.get(&name.to_lowercase()).cloned().unwrap_or_else(||format!("maps/{map}/{name}"));content.textures.load(&path)
        }).transpose()?;
        let mut details = Vec::with_capacity(content.world.len());
        let mut layer_ids = Vec::with_capacity(content.world.len());
        let is_swbf2 = content.family == bfe_content_native::GameFamily::Swbf2;
        let recover_paint = is_swbf2 && !ModOwn::read(&content.mod_changes, map).ground;
        for mesh in &mut content.world {
            let mut ids = Vec::new();
            if let Some(names) = mesh.material.record["layers"].as_array() {
                for name in names {
                    let name = name.as_str().ok_or("invalid terrain sampler name")?;
                    let path = layers
                        .get(&name.to_lowercase())
                        .ok_or("missing terrain sampler")?;
                    ids.push(content.textures.load(path)?);
                }
            }
            if recover_paint && mesh.material.kind == MaterialKind::Terrain {
                if let Some(weights) = mesh.geometry.buffers.get_mut(1) {
                    terrain::restore_aliased_paint(&ids, &mesh.material.record, weights);
                }
            }
            layer_ids.push(ids);
            let detail = terrain::detail_path(&layers, mesh.material.record["detail"].as_str(),
                is_swbf2 && mesh.material.kind == MaterialKind::Terrain)?;
            details.push(detail.map(|path| content.textures.load(path)).transpose()?);
        }
        if is_swbf2 {
            far_ground::paint(&mut content.textures, &mut content.world, &layer_ids);
        }
        let mut sun = Vector3::new(0., -1., 0.);
        if let Ok(v) =
            serde_json::from_value::<[f64; 3]>(content.map["lighting"]["sunDirection"].clone())
        {
            sun.set(v[0], v[1], v[2]).normalize();
        }
        let order = content
            .content
            .battle
            .world
            .get("foliage")
            .and_then(|v| v.get("classes"))
            .and_then(|v| v.as_object())
            .map(|o| o.entries().map(|(n, _)| n.to_owned()).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut seeded = bfe_content_native::foliage::Seeded::new(1);
        let mut random_at = 0;
        let mut random = || {
            if let Some(values) = random_values {
                let value = values.get(random_at).copied().unwrap_or(f64::NAN);
                random_at += 1;
                value
            } else {
                seeded.next()
            }
        };
        let foliage =
            bfe_content_native::foliage::admit(&content.map["foliage"], &order, sun, &mut random)?;
        let mut foliage_images = Vec::new();
        for class in &foliage {
            let path = layers
                .get(&class.texture.to_lowercase())
                .ok_or_else(|| format!("missing foliage texture {}", class.texture))?;
            foliage_images.push(content.textures.load(path)?);
        }
        // The haze's squares (the fog band's and the placed dust classes')
        // are uploaded with the foliage's; one the map lacks is left out.
        let haze = &content.map["atmosphere"];
        let haze_names = haze["fogCloud"]["texture"].as_str().into_iter().chain(
            haze["dust"]["classes"].as_object().into_iter().flat_map(|classes| classes.values()).filter_map(|class| class["texture"].as_str()),
        );
        // A 2005 map's haze comes from its own pack, its textures in the content's table.
        let haze_path = |name: &str| layers.get(&name.to_lowercase()).or_else(|| content.texture_paths.get(&name.to_lowercase())).cloned();
        for path in haze_names.filter_map(haze_path).collect::<Vec<_>>() {
            if let Ok(id) = content.textures.load(&path) {
                foliage_images.push(id);
            }
        }
        let mut placed = if live {
            bfe_content_native::placed::admit_live(&content)?
        } else if content.static_inspection {
            bfe_content_native::placed::admit_bind_poses(&content)?
        } else {
            bfe_content_native::placed::admit(&content)?
        };
        if content.attached_props.is_some() {
            let mode = if live { 1 } else if content.static_inspection { 3 } else { 0 };
            let extra = bfe_content_native::placed::admit_attached(&content, mode)?;
            placed.parts.extend(extra.parts);
            placed.deferred += extra.deferred;
        }
        if live {
            if let Some(space) = content.content.battle.swbf2.as_ref() {
                let map = &space.map_admission;
                placed.parts.retain(|p| !map.placed.get(p.instance).and_then(|p| p.door_animation.as_ref())
                    .is_some_and(|d| d.has_bank(map.map_anim_banks.as_ref())));
            }
        }
        // A 2005 world's water kept in its own record names its textures there (loader).
        let own: std::collections::BTreeMap<String, String> = content.map["water"]["textures"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, path)| Some((name.to_lowercase(), path.as_str()?.to_owned())))
            .collect();
        let water = crate::water_host::images(&content.map["water"], |name| {
            layers
                .get(&name.to_lowercase())
                .or_else(|| own.get(&name.to_lowercase()))
                .map(|path| content.textures.load(path))
                .transpose()
        })?;
        // constructs eight ordnance light shells and each visible post hologram.
        // Preserve that cold catalog identity; this neutral inspection frame
        // publishes zero active lights until a native World supplies them.
        const ORDNANCE_LIGHTS: usize = 8;
        let world = &content.content.battle.world;
        let posts = if world.get("hologram").is_some_and(|v| v.truthy()) {
            world
                .get("commandPosts")
                .and_then(|v| v.as_array())
                .map_or(0, |posts| {
                    posts
                        .iter()
                        .filter(|post| post.get("holoOdf").is_none_or(|v| v.truthy()))
                        .count()
                })
        } else {
            0
        };
        let want_shadows = live || is_swbf2;
        let mut features = [0; L::FEATURES_LENGTH];
        features[L::FEATURES_SHADOWS] = if want_shadows { 4 } else { 0 };
        features[L::FEATURES_CSM] = want_shadows as u32;
        features[L::FEATURES_POINTS] = (ORDNANCE_LIGHTS + posts) as u32;
        let prepared_views = if live {
            Some(infantry::Prepared::new(&mut content)?)
        } else {
            None
        };
        let prepared_particles = if live {
            Some(crate::online::particles::Prepared::new(&mut content)?)
        } else {
            None
        };
        let prepared_hud = if live {
            Some(crate::online::hud::Prepared::new(&mut content)?)
        } else {
            None
        };
        let prepared_sound = if live {
            if is_swbf2 {
                Some(PreparedSound::Pending(
                    crate::online::sound_data_swbf2::spawn_prepare_with_language(&content, audio_language)?,
                ))
            } else {
                Some(PreparedSound::Ready(
                    crate::online::sound_data::Prepared::new_with_language(&content, audio_language)?,
                ))
            }
        } else {
            None
        };
        let prop_bumps = if is_swbf2 {
            let mut prop_bumps = std::collections::HashMap::new();
            for part in &placed.parts {
                let Some(mesh) = crate::static_scene::placed_part(&content, &part.model, part.source) else {
                    continue;
                };
                let bump_name = mesh.material.extended.as_ref().and_then(|s| s.bump.as_deref());
                if let Some(name) = bump_name.filter(|s| !s.is_empty()) {
                    let lower = name.to_ascii_lowercase();
                    if !prop_bumps.contains_key(&lower) {
                        if let Some(path) = layers
                            .get(&lower)
                            .or_else(|| content.texture_paths.get(&lower))
                            .cloned()
                        {
                            if let Ok(id) = content.textures.load(&path) {
                                prop_bumps.insert(lower, id);
                            }
                        }
                    }
                }
            }
            Some(prop_bumps)
        } else {
            None
        };
        let sky_modes: Vec<_> = content
            .world
            .iter()
            .map(|mesh| {
                if mesh.material.kind != MaterialKind::Sky {
                    return crate::static_scene::SkyMode::Opaque;
                }
                if !is_swbf2 {
                    return if mesh.material.blend != Blend::Opaque {
                        crate::static_scene::SkyMode::Blended
                    } else {
                        crate::static_scene::SkyMode::Opaque
                    };
                }
                classify_swbf2_sky(mesh, &content.map, &content.textures)
            })
            .collect();
        let mut sky_seams = vec![false; content.textures.images.len()];
        if is_swbf2 {
            for (mesh, mode) in content.world.iter().zip(&sky_modes) {
                if let Some(id) = mesh.material.texture.filter(|_| seamed_dome(mesh, *mode, &content.textures)) {
                    sky_seams[id] = true;
                }
            }
        }
        let mut used = vec![false; content.textures.images.len()];
        for (i, mesh) in content
            .world
            .iter()
            .enumerate()
            .filter(|(_, m)| inspectable(m) || m.material.kind == MaterialKind::Sky)
        {
            for id in mesh
                .material
                .texture
                .into_iter()
                .chain(mesh.material.bump)
                .chain(mesh.material.detail)
                .chain(mesh.material.environment())
                .chain(details[i])
                .chain(layer_ids[i].iter().copied())
            {
                *used.get_mut(id).ok_or("invalid map image id")? = true;
            }
        }
        for id in foliage_images
            .iter()
            .copied()
            .chain(water.all())
            .chain(prop_bumps.iter().flat_map(|bumps| bumps.values()).copied())
        {
            used[id] = true;
        }
        for part in &placed.parts {
            let Some(mesh) = crate::static_scene::placed_part(&content, &part.model, part.source) else {
                continue;
            };
            for id in mesh.material.texture.into_iter().chain(mesh.material.detail).chain(mesh.material.environment()) {
                used[id] = true;
            }
        }
        for mesh in content.models.iter().filter(|m| m.name.starts_with("sky/")) {
            for id in mesh.material.texture.into_iter().chain(mesh.material.detail) { used[id] = true; }
        }
        if live {
            used.fill(true);
        }
        if characters.is_some(){used.fill(true);}
        let lamps=crate::lamps::Lamps::prepare(&content)?;
        Ok(Prepared {
            characters,
            spawn_objectives,
            spawn_vehicles,
            menu_grid,
            menu_models,
            spawn_shots,
            content,
            layer_ids,
            details,
            foliage,
            foliage_images, canopy_leaf, lamps,
            placed,
            water,
            features,
            prepared_views,
            prepared_particles,
            prepared_hud,
            prepared_sound,
            prop_bumps,
            sky_modes,
            sky_seams,
            used,
            live, shadow_size:2048,
        })
    }
    pub(crate) async fn open_prepared(
        prepared: Prepared,
        size: [i32; 2],
        load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        let (mut scene, camera) = Self::open_prepared_shared(prepared, size, load).await?;
        if !scene.gl_targets_deferred {
            scene.warm_gl_particles().await?;
        }
        Ok((scene, camera))
    }

    async fn open_prepared_shared(
        prepared: Prepared,
        size: [i32; 2],
        mut load: impl FnMut() -> glow::Context,
    ) -> Result<(Self, MapCamera), String> {
        let Prepared {
            characters,
            spawn_objectives,
            spawn_vehicles,
            menu_grid,
            mut menu_models,
            mut spawn_shots,
            mut content,
            layer_ids,
            details,
            foliage,
            foliage_images, canopy_leaf, lamps,
            mut placed,
            water,
            features,
            prepared_views,
            prepared_particles,
            mut prepared_hud,
            prepared_sound,
            prop_bumps,
            sky_modes,
            sky_seams,
            used,
            live, shadow_size,
        } = prepared;
        // A recorded character performance can run without a network
        // receiver. It still needs live skin, attachment and cloth meshes.
        let actor_images = live || characters.is_some();
        let bird_flock = bfe_content_native::placed::birds::Flock::admit(&mut content, &mut placed)?;
        let fish = if live { bfe_content_native::placed::fish::Shoal::admit(&mut content, &mut placed)? } else { None };
        let mut modern = if bfe_interface::options::active_renderer_id() == "opengl" {
            None
        } else {
            match crate::graphics::map::extract(&content, (&layer_ids, &details), (&sky_modes, &sky_seams), &placed, (&foliage, &foliage_images, canopy_leaf), &water, actor_images) {
                Ok(map) => Some(Box::new(crate::graphics::World::new(map))),
                Err(reason) => {
                    eprintln!("graphics: using OpenGL for this map ({reason})");
                    None
                }
            }
        };
        if let Some(world) = &mut modern {
            world.set_ground_reach(ground_reach(&content.map, content.family == bfe_content_native::GameFamily::Swbf2));
        }
        if let Some(world) = modern.as_mut().filter(|_| actor_images) {
            world.water_frame.set_ripple(water.ripple);
            if let Some(particles) = &prepared_particles {
                world.set_fountain_foam(particles.textures.get("waterfoam1").copied());
            }
        }
        let is_swbf2 = content.family == bfe_content_native::GameFamily::Swbf2;
        let want_shadows = live || is_swbf2;
        let is_space = is_swbf2 && space_scene(&content.map);
        let flight_chart = is_swbf2.then(|| FlightChart::read(&content)).flatten();
        let far_near = if is_space { 25. } else { 2. };
        let sky_scale = if is_space { 100. } else { 1. };
        crate::loading_work::frame().await;
        let canvas = Canvas::new(load(), size)?;
        let mut resources = Resources::new(load());
        // What this driver draws into and takes, asked before any image is made: every
        // target below is one it completes, and no missing format refuses the battle.
        eprintln!("battle graphics: {}", resources.ask_driver().line());
        resources.canvas = Some(canvas.framebuffer);
        let mut bridge = Bridge::new_boxed(load(), Ranges::new(load()));
        if is_swbf2 { bridge.r.motion.enable_extended_records(); }
        bridge.r.core.canvas_framebuffer = Some(canvas.framebuffer);
        let shadow_count=features[L::FEATURES_SHADOWS] as usize;
        bridge.r.cameras.input[bfe_render::cameras::layout::input::CASCADE_COUNT]=shadow_count as f64;
        let scopes = prepared_hud.as_ref().filter(|_| !is_swbf2).map(|hud| hud.scope_images()).unwrap_or_default();
        let samplers = image_sampling_modes(1.);
        let mut textures = vec![u32::MAX; content.textures.images.len()];
        // A seamed dome's picture also sampled mirrored across its width, for Enhanced.
        let mut mirrored = vec![u32::MAX; content.textures.images.len()];
        let mut filtered = Vec::new();
        let mut budget = crate::loading_work::Budget::new();
        for (i, image) in content.textures.images.iter().enumerate() {
            // Battle admission has already decoded side resources. Inspection
            // uploads only the images used by the admitted world descriptors.
            if !used[i] {
                continue;
            }
            let compressed=image.format!=bfe_render::texture_format::Format::Rgba||image.mips.len()>1;
            // A grey image (the HUD's font pages) keeps grey and alpha only: the same texels in half the memory.
            let grey=(!compressed).then(||grey_alpha(&image.data)).flatten();
            let format=if grey.is_some(){1030}else{image.format.descriptor()};
            let source=resources.source(&serde_json::json!({"width":image.width,"height":image.height,"depth":1,"target":glow::TEXTURE_2D,"format":format,"dataType":1009,"srgb":false,"greyAlpha":grey.is_some()}).to_string())?;
            if compressed{
                let mips=image.mips.iter().map(|m|serde_json::json!({"width":m.width,"height":m.height,"offset":m.offset,"length":m.length})).collect::<Vec<_>>();
                resources.source_blocks(source,&image.data,&serde_json::to_string(&mips).map_err(|e|e.to_string())?)?;
            }else{resources.source_pixels(source,grey.as_deref().unwrap_or(&image.data))?;}
            let [sampling, clamped] = &samplers[usize::from(compressed)];
            let sample = resources.sample(source, sampling)?;
            resources.upload(sample)?;
            if sky_seams[i] {
                // MirroredRepeat across the width (1002), before the pixels go.
                let sample = resources.sample(source, &sampling.replacen("\"wrapS\":1000", "\"wrapS\":1002", 1))?;
                resources.upload(sample)?;
                mirrored[i] = bridge.r.core.add_texture(resources.texture(sample)?);
            }
            if let Some(hud) = prepared_hud.as_mut().filter(|_| scopes.contains(&i)) {
                // The HUD's own copy, so anything else that shows this image still repeats it.
                let sample = resources.sample(source, clamped)?;
                resources.upload(sample)?;
                filtered.push((sample, compressed, true));
                hud.set_scope_texture(i, bridge.r.core.add_texture(resources.texture(sample)?));
            }
            // The texture is the only copy kept: anisotropy changes it in
            // place and compression applies at the next map load.
            resources.release_pixels(source)?;
            filtered.push((sample, compressed, false));
            textures[i] = bridge.r.core.add_texture(resources.texture(sample)?);
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
        }
        if modern.is_some() && actor_images {
            bridge.actors.enable(&textures);
        }
        if modern.is_some() && live {
            bridge.hud_images.enable();
        }
        let menu_grid=menu_grid.map(|id|textures[id as usize]);
        for model in &mut menu_models {model.texture=textures[model.texture as usize];}
        let empty = resources.world_fallback(false)?;
        let empty = bridge.r.core.add_texture(resources.texture(empty)?);
        let neutral = resources.world_fallback(true)?;
        let neutral = bridge.r.core.add_texture(resources.texture(neutral)?);
        if is_swbf2 {
            let white = resources.white_fallback()?;
            bridge.untextured_texture = Some(bridge.r.core.add_texture(resources.texture(white)?));
        }
        bridge.actors.fallbacks(empty, neutral, bridge.untextured_texture);
        // buildWorld attaches canopy footprints before native source admission.
        // Zero state rows retain the authored billboard LOD in this inspector;
        // the existing tree descriptor still owns grouping and mask geometry.
        let canopy = &content.map["treeCanopies"];
        let mut canopy_state=None;
        let canopy_texture =
            if let Some(instances) = canopy["instances"].as_array().filter(|v| !v.is_empty()) {
                if instances.len() > 65536 {
                    return Err("native canopy state capacity".into());
                }
                let state = resources
                    .canopy_state(instances.len() as u32, &vec![0; instances.len() * 16])?;
                canopy_state=Some(state);
                Some(bridge.r.core.add_texture(resources.texture(state)?))
            } else {
                None
            };
        let water_data = &content.map["water"];
        let sea_water = bfe_environment::content::recipe(bfe_environment::layout::environment_recipe::WATER as u32, water_data)["ocean"].as_bool().unwrap_or(false);
        let mut ocean_mask = empty;
        let mut modern_sea = None;
        if sea_water {
            let data = &content.map["water"];
            let grid = data["grid"]
                .as_u64()
                .filter(|n| (1..=4096).contains(n))
                .ok_or("invalid ocean mask grid")? as usize;
            let mut pixels = vec![0u8; grid * grid];
            for cell in data["cells"].as_array().ok_or("missing ocean mask cells")? {
                let x = cell[0]
                    .as_u64()
                    .filter(|v| *v < grid as u64)
                    .ok_or("invalid ocean mask column")? as usize;
                let z = cell[1]
                    .as_u64()
                    .filter(|v| *v < grid as u64)
                    .ok_or("invalid ocean mask row")? as usize;
                pixels[z * grid + x] = 255;
            }
            let source=resources.source(&serde_json::json!({"width":grid,"height":grid,"depth":1,"target":glow::TEXTURE_2D,"format":1028,"dataType":1009,"srgb":false}).to_string())?;
            resources.source_pixels(source, &pixels)?;
            let sample=resources.sample(source,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
            resources.upload(sample)?;
            ocean_mask = bridge.r.core.add_texture(resources.texture(sample)?);
            if modern.is_some() {
                modern_sea = Some((grid, pixels));
            }
        }
        let mut static_content = if let Some(prop_bumps) = prop_bumps {
            let bump_lookup: std::collections::HashMap<String, u32> = prop_bumps
                .into_iter()
                .filter_map(|(k, id)| {
                    let tex = textures.get(id).copied()?;
                    (tex != u32::MAX).then_some((k, tex))
                })
                .collect();
            crate::static_scene::props_swbf2(
                &mut bridge,
                &content,
                &textures,
                placed,
                shadow_count,
                true,
                &bump_lookup,
            )?
        } else {
            crate::static_scene::props(
                &mut bridge,
                &content,
                &textures,
                placed,
                shadow_count,
                true,
            )?
        };
        if let Some(fish) = fish {
            fish.apply(&mut static_content.records);
            static_content.fish = Some(fish);
        }
        if is_swbf2 {
            if let Some(flock) = bird_flock {
                flock.apply(&mut static_content.records, 0.);
                static_content.bird_flock = Some(flock);
            }
            static_content.animations = crate::world_anim::WorldAnimations::new(
                &content.map["worldAnimations"],
                &static_content.record_names,
                &static_content.records,
            );
            // A terrain map can use a long Space-style projection while
            // the simulation still publishes ground animation clocks.
            if !is_space || (content.content.collision.has_terrain
                && bfe_sim::wire::world_anim::asteroids::count(&content.content.battle) != 0)
            {
                static_content.ground_anims = crate::world_anim::GroundAnimView::new(
                    &content.content.battle,
                    &static_content.record_instances,
                    &static_content.records,
                );
            }
            static_content.portals = crate::portals::PortalCuller::new(
                &content.map["portals"],
                &static_content.record_names,
            );
            if is_space {
                static_content.shadow_distance = 350.;
            }
        }
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        for (class, image) in foliage.iter().zip(foliage_images) {
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            bridge.foliage_class(
                textures[image],
                class.grass,
                live,
                &class.definition.to_string(),
                &class.cards,
                &class.rows,
                &class.bounds,
                &[1., 0., 0., 0., 1., 0., 0., 0., 1.],
            )?;
            static_content.foliage += 1;
        }
        // A 2005 far ground's target colour: its near ground's layers (Enhanced terrain brings
        // the far picture to it in ext-world.frag).
        let far_ground_mean = if is_swbf2 && content.world.iter().any(|m| m.material.far && m.material.kind == MaterialKind::Terrain) {
            ground_mean(&content.textures, content.world.iter().zip(&layer_ids)
                .filter(|(m, ids)| m.material.kind == MaterialKind::Terrain && !m.material.far && !ids.is_empty())
                .map(|(m, ids)| (ids.as_slice(), m.geometry.buffers.get(1).map_or(&[][..], |w| w.as_slice()))))
        } else {
            None
        };
        if let (Some(world), Some(mean)) = (&mut modern, far_ground_mean) {
            world.ground_mean(mean);
        }
        if crate::loading_work::checkpoint().await {
            bridge.r.core.state.reset();
        }
        let mut far_slot = bfe_render::far::FAR_SLOTS;
        let mut far_world_slots = Vec::new();
        let mut near_world_ids = Vec::new();
        let mut admitted = 0;
        let mut deferred = 0;
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for (mesh_index, (mesh, layer_ids)) in content.world.iter().zip(&layer_ids).enumerate() {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            if mesh.material.kind == MaterialKind::Sky {
                let sky = if is_swbf2 {
                    crate::static_scene::sky_swbf2(
                        &mut bridge,
                        mesh,
                        far_slot,
                        (
                            mesh.material.texture.map_or(empty, |t| textures[t]),
                            mesh.material.texture.map(|t| mirrored[t]).filter(|&m| m != u32::MAX),
                            mesh.material.detail.map(|id| textures[id]),
                        ),
                        sky_modes[mesh_index],
                        sky_scale,
                    )?
                } else {
                    crate::static_scene::sky(&mut bridge, mesh, &textures, far_slot, empty)?
                };
                far_slot = crate::static_scene::sky_end(&sky);
                static_content.skies.push(sky);
                admitted += 1;
                continue;
            }
            if !inspectable(mesh) {
                deferred += 1;
                continue;
            }
            let raw = &mesh.geometry.buffers[0];
            let vertices = raw
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>();
            let mut authored = mesh.material.record.clone();
            // The painted GL program has a spare second-layer sampler.
            // Use it for the adjacent far material only on empty paint rows.
            let overview = content.world.get(mesh_index + 1).filter(|far| {
                mesh.material.kind == MaterialKind::Terrain && !mesh.material.far
                    && far.material.far && far.name == "far-terrain" && far.material.texture.is_some()
                    && mesh.geometry.buffers.get(1).is_some_and(|w| w.iter().any(|&v| v != 0))
            });
            if let Some(far) = overview {
                let repeat = far.material.record["lowResScale"].as_f64().filter(|v| *v > 0.).unwrap_or(1.);
                authored["overviewRepeat"] = serde_json::json!(repeat);
            }
            if let Some(mean) = far_ground_mean.filter(|_| mesh.material.far && mesh.material.kind == MaterialKind::Terrain) {
                authored["groundMean"] = serde_json::json!(mean);
            }
            let name = mesh.name.to_ascii_lowercase();
            if canopy_texture.is_some() && (name.contains("treebillboard") || name.contains("bush"))
            {
                authored["treeCanopies"] = canopy.clone();
            }
            // In a battle only: a map looked at outside one has no view distance to keep to.
            if live && mesh.material.kind == MaterialKind::Terrain {
                if let Some(reach) = ground_reach(&content.map, content.family == bfe_content_native::GameFamily::Swbf2) {
                    authored["groundReach"] = serde_json::json!(reach);
                }
            }
            let record: bfe_render::static_world::Record =
                serde_json::from_value(authored.clone()).map_err(|e| e.to_string())?;
            for row in vertices
                .chunks_exact(record.stride)
                .filter(|_| !mesh.material.far)
            {
                for k in 0..3 {
                    min[k] = min[k].min(row[k] as f64);
                    max[k] = max[k].max(row[k] as f64);
                }
            }
            let source = if is_swbf2 {
                bridge.static_source_swbf2(
                    record, mesh.material.extended.clone().ok_or("missing extended world surface")?,
                    vertices,
                    mesh.geometry.indices.clone(),
                )?
            } else {
                bridge.static_source(
                    &authored.to_string(),
                    vertices,
                    mesh.geometry.indices.clone(),
                )?
            };
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            if mesh.material.kind == MaterialKind::Terrain && !mesh.material.far {
                if let (Some(world), Some((full, levels))) = (&mut modern, bridge.terrain_levels(source)) {
                    world.terrain_levels(mesh_index, full, levels);
                }
            }
            let source_blended = bridge.static_source_blended(source);
            if want_shadows && !mesh.material.far && !source_blended
                && mesh.material.kind != MaterialKind::Terrain {
                bridge.static_depth_add(source, mesh.material.texture.map_or(-1, |id| textures[id] as i32))?;
            }
            if let Some(weights) = mesh.geometry.buffers.get(1) {
                bridge.static_source_weights(source, weights)?;
            }
            let mut samplers = [-1; L::SAMPLERS_LENGTH];
            samplers[L::SAMPLERS_EMPTY] = empty as i32;
            samplers[L::SAMPLERS_LAYER1] = if mesh.material.kind == MaterialKind::Terrain {
                neutral as i32
            } else {
                mesh.material.environment().map_or(-1, |id| textures[id] as i32)
            };
            samplers[L::SAMPLERS_DETAIL] = if mesh.material.kind == MaterialKind::Terrain {
                neutral as i32
            } else {
                mesh.material.detail.map_or(-1, |id| textures[id] as i32)
            };
            if let Some(id) = canopy_texture {
                samplers[L::SAMPLERS_TREE] = id as i32;
            }
            if let Some(id) = mesh.material.texture {
                samplers[L::SAMPLERS_MAP] = textures[id] as i32;
            }
            if let Some(id) = mesh.material.bump {
                samplers[L::SAMPLERS_BUMP] = textures[id] as i32;
            }
            if mesh.material.kind == MaterialKind::Terrain {
                samplers[L::SAMPLERS_BUMP] = -1;
                // A compatible ground shader can read more layers than this
                // map paints. Even its zero-weight slots need valid textures.
                samplers[L::SAMPLERS_LAYERS..L::SAMPLERS_LAYERS + 8].fill(neutral as i32);
                if let Some(id) = layer_ids.first() {
                    samplers[L::SAMPLERS_MAP] = textures[*id] as i32;
                    samplers[L::SAMPLERS_LAYER1] = textures[*layer_ids.get(1).unwrap_or(id)] as i32;
                }
                if let Some(id) = overview.and_then(|far| far.material.texture) {
                    samplers[L::SAMPLERS_LAYER1] = textures[id] as i32;
                }
                if let Some(id) = details[mesh_index] {
                    samplers[L::SAMPLERS_DETAIL] = textures[id] as i32;
                }
            }
            for (i, id) in layer_ids.iter().take(8).enumerate() {
                samplers[L::SAMPLERS_LAYERS + i] = textures[*id] as i32;
            }
            // A 2005 energy material pulses: remembered by its place among the static worlds.
            if let Some((floor, speed)) = crate::static_scene::energy_of(&content.energy, &mesh.material.record, &mesh.name)
                .filter(|_| !mesh.material.far)
            {
                static_content.energy_worlds.push((bridge.static_world_count(), floor, speed));
            }
            let world_id = bridge.static_world(
                source,
                mesh.material.far,
                if mesh.material.far {
                    mesh.material.record["lowResScale"].as_f64().unwrap_or(1.)
                } else {
                    1.
                },
                &samplers,
                if mesh.material.far {
                    &[0; L::FEATURES_LENGTH]
                } else {
                    &features
                },
                admitted as u32,
                far_slot as u32,
                admitted as u32,
            )?;
            if !mesh.material.far && !source_blended {
                if let Some(world) = &mut modern {
                    world.bind_lamp_world(mesh_index, world_id);
                    if let Some(geometry) = bridge.scenery_geometry(source) {
                        world.near_scenery(
                            admitted as u32,
                            geometry,
                            bridge.r.world.cell_ranges(world_id),
                        );
                    }
                }
                near_world_ids.push(world_id);
            }
            if mesh.material.far {
                far_world_slots.push(far_slot);
                bridge.r.far.input[far_slot] = 1.;
                far_slot += 2;
            }
            admitted += 1;
        }
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // Graphics.farTarget and NearPass.writeImage retain separate images:
        // the shared schedule clears near depth/color before the far image's
        // depth-tested composite. A canvas alias cannot preserve that order.
        let gl_targets_deferred = modern.is_some();
        let gl_size = if gl_targets_deferred { [1, 1] } else { size };
        let far_source = resources.source(&frame_image(gl_size))?;
        let far_sample=resources.sample(far_source,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        let far_target = resources.target(&frame_target(gl_size, far_sample, false, 0))?;
        // The canvas keeps its depth in a 24-bit depth and stencil buffer; a
        // depth copy needs the same format on the other side. The target's
        // colour is one byte a pixel and never drawn.
        let depth_source=resources.source(&serde_json::json!({"width":gl_size[0],"height":gl_size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1027,"dataType":1020,"srgb":false,"renderTarget":true}).to_string())?;
        let depth_sample=resources.sample(depth_source,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        let depth_color=resources.source(&serde_json::json!({"width":gl_size[0],"height":gl_size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1028,"dataType":1009,"srgb":false,"renderTarget":true}).to_string())?;
        let depth_color_source = depth_color;
        let depth_color=resources.sample(depth_color,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        let depth_target=resources.target(&serde_json::json!({"width":gl_size[0],"height":gl_size[1],"color":depth_color,"depth":depth_sample,"depthBuffer":true,"stencil":true,"samples":0,"resolveDepth":false,"resolveStencil":false,"cube":false}).to_string())?;
        let depth_texture = bridge.r.core.add_texture(resources.texture(depth_sample)?);
        let far_texture = bridge.r.core.add_texture(resources.texture(far_sample)?);
        bridge.set_far_map(far_texture);
        let image_program = bridge.add_owned_program("effects/far-image")?;
        use bfe_render::post;
        let mut image_step = [0.; post::STEP];
        image_step[post::STEP_PROGRAM] = image_program as f64;
        image_step[post::STEP_TARGET] = post::TARGET_BOUND;
        image_step[post::STEP_WIDTH] = size[0] as f64;
        image_step[post::STEP_HEIGHT] = size[1] as f64;
        image_step[post::STEP_UNIFORMS] = 1.;
        image_step[post::STEP_FIRST + 1] = post::TYPE_SAMPLER as f64;
        image_step[post::STEP_FIRST + 2] = far_texture as f64;
        let mut image_state = [0.; post::STATE];
        image_state[post::STATE_FLAGS] = post::STATE_DEPTH_TEST as f64;
        image_state[post::STATE_DEPTH_FUNC] = glow::LEQUAL as f64;
        // Inspection has not admitted post-processing programs. Missing ids
        // must stay outside the live program bank, never alias world shader 0.
        use bfe_render::post_chain::layout::{facts as pf, program as pp};
        bridge.r.post_chain.input[pf::PROGRAMS..pf::PROGRAMS + pp::COUNT].fill(u32::MAX as f64);
        let post_images = Vec::new();
        let hdr = is_swbf2.then(|| swbf2_bloom(content.visual_effects()));
        if let Some(h) = hdr {
            let own = content.visual_effects().get("hdr").is_some_and(|v| v.as_object().is_some());
            eprintln!("battle bloom: {}, threshold {} factor {} passes {} weight {} share {}", if own { "the map's own" } else { "the game's" }, h.threshold, h.factor, h.passes, h.weight, h.downsize);
            let f = &mut bridge.r.post_chain.input;
            f[pf::HDR] = 1.;
            f[pf::HDR_THRESHOLD] = h.threshold;
            f[pf::HDR_FACTOR] = h.factor;
            f[pf::HDR_PASSES] = h.passes;
            f[pf::HDR_WEIGHT] = h.weight;
        }
        // A bloomed scene's colour is half-float where the driver draws into a half-float image.
        // Elsewhere it is 8-bit, as a 2004 map's is, and the bloom works on what that holds.
        let wide = hdr.is_some() && resources.limits().half_float;
        if hdr.is_some() && !wide {
            eprintln!("battle graphics: this driver draws into no half-float image: the scene's colour is 8-bit");
        }
        let frame = if live || is_swbf2 {
            let source = resources.source(&scene_image(gl_size, wide))?;
            let sample = resources.sample(source, r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
            let target = resources.target(&frame_target(gl_size, sample, true, 0))?;
            // The target's own answer at this size: a half-float image the driver did not
            // complete was made 8-bit, and every copy of the scene follows.
            let wide = wide && resources.limits().half_float;
            let texture = bridge.r.core.add_texture(resources.texture(sample)?);
            let blur = &content.map["post"]["blur"];
            bridge.r.post_chain.input[pf::BLUR_ENABLED] = blur["enabled"].as_bool().unwrap_or(false) as u8 as f64;
            bridge.r.post_chain.input[pf::BLUR_BLEND] = blur["blend"].as_f64().unwrap_or(0.3);
            let slots = ["aaSamples", "farAaSamples"].map(|name| {
                shader::FRAME_OFFSETS[shader::FRAME_MEMBERS.iter().position(|(n, _)| *n == name).expect("frame catalog member")]
            });
            Some(SceneFrame { source, sample, target, texture, samples: 0, far_samples: 0, aa: 0, slots, wide })
        } else {
            None
        };
        // A 2005 mod's look, when its settings were prepared: its grading table a texture.
        let mut look = content.post_effects.as_ref().filter(|_| frame.is_some()).and_then(crate::look::Look::read);
        if let Some(look) = &mut look {
            let table = std::mem::take(&mut look.table);
            let side = crate::look::TABLE_SIDE;
            let source = resources.source(&serde_json::json!({"width":side,"height":side,"depth":side,"target":glow::TEXTURE_3D,"format":1023,"dataType":1009,"srgb":true}).to_string())?;
            resources.source_pixels(source, &table)?;
            if let Some(world) = &mut modern {
                world.set_look_table(table);
                world.set_occlusion(look.occlusion);
            }
            let sample = resources.sample(source, r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"mipmaps":false,"flip":false,"premultiply":false,"alignment":1,"compare":null}"#)?;
            resources.upload(sample)?;
            let texture = bridge.r.core.add_texture(resources.texture(sample)?);
            look.facts(&mut bridge.r.post_chain.input, texture);
            if !look.scene_blur {
                bridge.r.post_chain.input[pf::BLUR_ENABLED] = 0.;
            }
            eprintln!("battle look: {:?} from {:?}, bloom {}, vignette {}, sharpening {}, soft focus {}; not drawn: {:?}", look.mod_name, look.from,
                look.bloom.as_ref().map_or("off", |b| if b.threshold.is_some() { "thresholded" } else { "blended" }),
                look.vignette.is_some(), look.sharpen.is_some(), look.scene_blur, look.not_drawn);
        }
        if look.as_ref().is_some_and(|l| !l.game_bloom) {
            eprintln!("battle bloom: the mod's Shader Patch look leaves the game's Light Bloom out ({})",
                if look.as_ref().is_some_and(|l| l.bloom.is_some()) { "its own bloom draws" } else { "no bloom" });
        }
        // WorldPass.prepareNative seals the opaque draw order after admission.
        // Adding descriptors alone leaves the retained submission list empty.
        bridge.r.world.sort(false);
        let mut water_host = if !water_data.is_null() {
            let far_reach = far_scene_reach(&content.map, is_swbf2);
            // A weather of anything but quads storms (storms()).
            let rain = &content.map["weather"]["precipitation"];
            let stormy = rain.is_object() && !rain["Type"][0].as_str().unwrap_or("").eq_ignore_ascii_case("quads");
            // In a battle the water keeps to the ground's rule: outside the battlefield it ends at
            // the map's own range whatever the view distance, and the far water starts there.
            let mut water_record = water_data.clone();
            if let Some(reach) = ground_reach(&content.map, is_swbf2).filter(|_| live && water_record["look"].is_object()) {
                water_record["look"]["groundReach"] = serde_json::json!(reach);
            }
            if is_swbf2 && water_record["look"].is_object() {
                water_record["look"]["nearFog"] = true.into();
            }
            let mut host = crate::water_host::WaterHost::new(
                &mut bridge,
                &mut resources,
                &water_record,
                &water,
                &textures,
                &mut far_slot,
                far_reach,
                gl_size,
                live,
                (ocean_mask, stormy),
            )?;
            host.set_window(size);
            host.swbf2 = is_swbf2;
            host.own = content.map["name"].as_str().is_some_and(|map| content.mod_changes.map_key(map, "water"));
            if host.own {
                crate::online::mod_look("water", content.map["name"].as_str().unwrap_or(""));
            }
            host.set_scene_wide(&mut bridge, &mut resources, frame.as_ref().is_some_and(|f| f.wide))?;
            host.set_settings(&mut bridge, &mut resources, &crate::water_host::Settings::default())?;
            if let (Some(world), Some(sea), Some((grid, pixels))) = (modern.as_mut(), host.ocean(), modern_sea) {
                world.admit_ocean(sea, grid, pixels)?;
            }
            Some(host)
        } else {
            None
        };
        let rain = &content.map["weather"]["precipitation"];
        let map_name = content.map["name"].as_str().unwrap_or("").to_owned();
        let mod_own = ModOwn::read(&content.mod_changes, &map_name);
        // The Enhanced storm takes the sky over a stormy sea: a sky an enabled mod changed stays its own.
        let own_sky = mod_own.sky;
        let stormy = sea_water && rain.is_object() && !rain["Type"][0].as_str().unwrap_or("").eq_ignore_ascii_case("quads");
        if stormy && own_sky {
            crate::online::mod_look("storm sky", &map_name);
        }
        let storm = if stormy && !own_sky {
            Some(crate::storm_host::StormHost::new(&mut bridge, &mut resources, &content.world, &textures, water_data, &mut far_slot)?)
        } else { None };
        if let Some(world) = modern.as_mut().filter(|_| storm.is_some()) {
            world.admit_storm(&content.world);
        }
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let flyers = crate::sky_host::SkyHost::new(&mut bridge, &mut resources, &content, &textures, &mut far_slot, !mod_own.flyers)?;
        // The sun is only drawn: a sun that cannot be made is left out, the battle goes on.
        let mut sun = crate::sun_host::SunHost::new(&mut bridge, &content, &mut far_slot).unwrap_or_else(|error| {
            eprintln!("map sun: left out ({error})");
            None
        });
        if let Some(sun) = &mut sun {
            sun.enhanced = !mod_own.sun;
            if let Some(world) = &mut modern {
                world.admit_flare(sun, &bridge.r.far.input, &content.world);
            }
        }
        for (what, own) in [
            ("ground", mod_own.ground),
            ("sky seams", mod_own.sky && crate::static_scene::sky_seams(&static_content)),
            ("sun", mod_own.sun && sun.is_some()),
            ("sky flyers", mod_own.flyers && flyers.is_some()),
        ] {
            if own {
                crate::online::mod_look(what, &map_name);
            }
        }
        bridge.r.far.prepare_frame_capacity();
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        bridge.r.foliage.prepare_frame_caches();
        if crate::loading_work::checkpoint().await {
            bridge.r.core.state.reset();
        }
        if admitted == 0 {
            return Err("map contains no inspectable static world".into());
        }
        let center = std::array::from_fn::<_, 3, _>(|k| (min[k] + max[k]) * 0.5);
        let radius = ((max[0] - min[0]).max(max[2] - min[2])) * 0.5;
        let mut camera = MapCamera::new(
            [
                center[0],
                center[1] + radius * 0.35,
                center[2] + radius * 0.6,
            ],
            size,
        )?;
        camera.separate_flight_view = is_swbf2;
        if is_swbf2 && spawn_shots.is_empty() {
            let (sin, cos) = (camera.pitch * 0.5).sin_cos();
            spawn_shots.push(bfe_battle_ui::spawn::CameraShot {
                position: camera.position,
                quaternion: [sin, 0., 0., cos],
            });
        }
        environment(&mut camera, &content.map, is_swbf2);
        let mut light2_data = None;
        let mut light_regions = Vec::new();
        let mut static_locals = Vec::new();
        let mut floor_shadow = None;
        if is_swbf2 {
            let shadow_intensity = swbf2_shadow_intensity(content.visual_effects());
            let (l2, regions) = build_light2(&content.map, &content.content.battle.world, shadow_intensity);
            let sun_dynamic = l2[shader::LIGHT2_TERRAIN_LIGHT] > 0.5;
            let sun_casts_shadow = l2[shader::LIGHT2_TERRAIN_LIGHT + 1] > 0.5;
            floor_shadow = Some(crate::floor_shadow::FloorShadow::from_world(
                &content.world,
                sun_dynamic,
                sun_casts_shadow,
            ));
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            bridge.r.core.set_light2(&l2);
            light2_data = Some(l2);
            for r in &regions {
                if r.shadow_dir.is_some() && r.slot < SHADOW_REGION_SLOTS {
                    bridge.r.shadow.statics.regions[r.slot] = Some(r.volume());
                }
            }
            if let Some(world) = &mut modern {
                world.set_shadow_regions(regions.iter().filter(|r| r.shadow_dir.is_some()).map(LightRegionMeta::volume));
            }
            light_regions = regions;
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            static_locals = collect_static_locals(&content.map);
            // Space reads its NearSceneRange like every 2005 map: the game's
            // near-scene camera ends at that range and units, craft, their
            // shots and the ships' systems are drawn out to it.
            let range = &content.map["distance"]["nearScene"];
            let end = range[3].as_f64().filter(|v| v.is_finite() && *v > 0.3).unwrap_or(500.);
            let start = range[1].as_f64().filter(|v| v.is_finite() && *v >= 0.).map(|v| v.min(end - 1.)).unwrap_or(300.);
            set(&mut camera.view, "fade", &[start, end]);
            camera.far_plane = end;
            camera.resize(size);
        } else if live {
            // Graphics.applyDistance uses the authored near fade, including
            // the foliage cutoff. The inspector's wide diagnostic lens is
            // not a battle view-distance setting.
            let range = &content.map["distance"]["nearScene"];
            let end = range[3].as_f64().filter(|v| v.is_finite() && *v > 0.3).unwrap_or(500.);
            let start = range[1].as_f64().filter(|v| v.is_finite() && *v >= 0. && *v < end).unwrap_or(300.);
            set(&mut camera.view, "fade", &[start, end]);
            camera.far_plane = end;
            camera.resize(size);
        }
        let mut projection = Matrix4::default();
        let top = far_near * (60.0f64.to_radians() * 0.5).tan();
        let right = top * size[0] as f64 / size[1] as f64;
        let far_reach = far_scene_reach(&content.map, is_swbf2);
        projection.make_perspective(-right, right, top, -top, far_near, far_reach, CoordinateSystem::WebGL);
        deferred += static_content.deferred;
        eprintln!(
            "native static admission: props={}, foliage={}, water={}, sky={}",
            static_content.props,
            static_content.foliage,
            usize::from(water_host.is_some()),
            static_content.skies.len()
        );
        if crate::loading_work::checkpoint().await {
            bridge.r.core.state.reset();
        }
        if std::env::var_os("BFE_BENCH").is_some() {
            let mut foliage_counts = std::collections::BTreeMap::<&str, usize>::new();
            for instance in content.map["foliage"]["instances"].as_array().into_iter().flatten() {
                *foliage_counts.entry(instance["class"].as_str().unwrap_or("")).or_default() += 1;
            }
            let meshes: Vec<_> = content.world.iter().enumerate().map(|(i, m)| serde_json::json!({
                "segment": i, "name": m.name, "kind": format!("{:?}", m.material.kind),
                "flags": m.material.flags, "cutout": m.material.cutout,
                "blended": m.material.blend != Blend::Opaque, "doubleSided": m.material.double_sided,
                "far": m.material.far, "vertices": m.geometry.vertices, "triangles": m.geometry.indices.len()/3,
                "admitted": inspectable(m) || m.material.kind == MaterialKind::Sky,
            })).collect();
            let props = content.content.battle.props.as_ref().map(bfe_content_native::loader::authored_json);
            eprintln!("bench world census: {}", serde_json::json!({
                "map": content.map["name"], "world": meshes,
                "props": props.as_ref().map(|p| &p["instances"]),
                "propParts": static_content.props, "deferred": deferred,
                "foliageClasses": static_content.foliage,
                "foliage": {"classes": content.map["foliage"]["classes"], "instancesByClass": foliage_counts},
                "waterSurfaces": usize::from(water_host.is_some()), "water": content.map["water"],
                "skyLayers": static_content.skies.len(), "lights": content.map["lighting"],
                "lightRegions": content.map["lightRegions"], "lumi": content.map["lumi"],
                "collision": {"buildingsTriangles": content.content.collision.indices.len()/3,
                    "terrainTriangles": content.content.collision.terrain_indices.len()/3,
                    "propBodies": content.content.prop_bodies.len()},
            }));
        }
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // The HUD's solid art (rings, rules, bars) is a white pixel tinted per quad; the world's empty
        // fallback is transparent black and drew none of them.
        let solid = {
            let gl = &bridge.r.core.gl;
            let texture = unsafe {
                let t = bridge.r.core.hold_texture(gl.create_texture()?);
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    1,
                    1,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&[255; 4])),
                );
                for key in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::NEAREST as i32);
                }
                t
            };
            bridge.r.core.state.reset();
            bridge.r.core.add_texture(texture)
        };
        let characters=match characters{Some(data)=>Some(crate::characters::Characters::new(data,&mut bridge,&textures).await?),None=>None};
        if characters.is_some() {
            // The 2005 character player draws soldiers. Walkers use their own leg, roll and gun poses.
            content.units.retain(|(_, model)| model.walker.is_some());
        }
        let family = content.content.battle.family;
        let prepared_sound = match prepared_sound {
            Some(PreparedSound::Ready(sound)) => Some(sound),
            Some(PreparedSound::Pending(handle)) => {
                Some(crate::loading_work::wait_thread(handle).await?)
            }
            None => None,
        };
        let (mut online, infantry) = if live {
            let (views, infantry) = prepared_views
                .ok_or("missing first-person resources")?
                .admit(&content, &mut bridge, &textures)
                .await?;
            let online = Box::new(
                crate::online::replicas::Replicas::new(
                    &mut content,
                    family,
                    &mut bridge,
                    &textures,
                    views,
                    prepared_hud.ok_or("missing battle HUD resources")?,
                    prepared_particles.ok_or("missing battle particle resources")?,
                    prepared_sound.ok_or("missing battle audio resources")?,
                    &mut resources,
                    solid,
                    size,
                )
                .await?,
            );
            (Some(online), infantry)
        } else {
            (None, infantry::Admission::classic())
        };
        if let Some(resources) = &mut online {
            resources.combat.map_effects.bind_attachments(&content, &static_content);
            if let Some(world) = &mut modern {
                world.particles = resources.combat.particles.modern.take();
                let mission = resources.combat.mission_effects.as_deref();
                world.register_shafts(
                    mission.and_then(|m| m.placed_beams()),
                    mission.and_then(|m| m.space_dust_batch()),
                    &content.map,
                );
            }
        }
        if let Some(fleet) = online.as_mut().and_then(|r| r.space_fleet.as_mut()) {
            fleet.bind_props(&content, &static_content);
        }
        // The water's near passes keep their values after everything the
        // effect data holds already.
        let water_fx = online.as_ref().map_or(0, |online| online.effects_end());
        if let Some(host) = &water_host {
            bridge.fx_reserve((water_fx + host.data_floats()) as u32);
        }
        let bones = static_content.records.iter()
            .map(|row| row[bfe_render::instances::REC_BONES] as usize)
            .chain([online.as_ref().map_or(1, |resources| resources.max_bones()),
                characters.as_ref().map_or(1, |actors| actors.max_bones())])
            .max()
            .unwrap_or(1)
            .max(1);
        let shadow_groups = if online.is_some() {
            bfe_render::instances::MAX_RECORDS * 4
        } else {
            static_content.records.iter().map(|row| (row[bfe_render::instances::REC_GROUPS] as usize).clamp(1, 4)).sum()
        };
        let shadows_active = want_shadows && shadow_count > 0;
        let shadows = if gl_targets_deferred {
            if shadows_active {
                crate::shadows::configure_cascades(&mut bridge, shadow_count, shadow_size);
            }
            None
        } else if shadows_active {
            Some(crate::shadows::Shadows::new(&mut bridge, &mut resources, bones,shadow_groups,shadow_count,shadow_size,is_swbf2).await?)
        } else {
            None
        };
        if let Some(l2) = light2_data.as_mut() {
            unit_shadows_live(&mut bridge, l2, shadows_active);
        }
        if is_space && shadows_active {
            bridge.r.cameras.input[bfe_render::cameras::layout::input::MAX_FAR] = 350.;
        }
        if !gl_targets_deferred {
            bridge.r.world.depth_prepass(&mut bridge.r.core, shadows_active)?;
        }
        while !bridge.r.frame_reserve_battle_role(water_host.is_some(), flyers.is_some()) {
            crate::loading_work::frame().await;
        }
        crate::loading_work::frame().await;
        let mut scene = Self {
            gl_targets_deferred,
            modern,
            spectator: None,
                flight_chart,
                water: water_host.take(),
                water_data: water_fx,
                water_time: f64::NAN,
                water_soldiers: Vec::new(),
                storm,
                lightning: lightning::Sky::new(is_swbf2, &content.map["weather"]),
                flyers,
                sun,
                online,
                infantry,
                characters,
                saber_enhanced: false,
                arrivals_enhanced: false,
                bridge,
                resources,
                far_source,
                far_sample,
                far_target,
                depth_target,
                depth_source, depth_color_source, depth_sample, depth_color,
                render_scale: 1., render_size: size, adaptive_scale:1., resolution_target:0.,resolution_limit:0.,resolution_configured:false,resolution_last_frame:None, resolution:bfe_sim::client::timing::Timing::new(), resolution_fence:None,resolution_queries:None,resolution_query_active:false,modern_resolution:None,resolution_gpu_ms:f64::NAN,resolution_scene_ms:f64::NAN,resolution_cpu_ms:f64::NAN,resolution_cpu_sample:None,resolution_timestamps:None,
                profile_start: None, profile_rss_after: false, direct: false, drawn_direct: false, stage_backdrop: false,
                post_images, post_mode: 0, aa_wanted: -1, upscaler_wanted: 0, temporal_refused: false, temporal_motion:None, blur_downsize:content.map["post"]["blur"]["downsize"].as_f64().filter(|v|v.is_finite()&&*v>0.).unwrap_or(0.25), bloom_downsize: hdr.map_or(0.25, |h| h.downsize), bloom: false, mod_post: ModPost { bloom: look.as_ref().is_some_and(|l| !l.game_bloom) }, look, soft_focus: false, vehicle_blur:false,vehicle_speed:0.,
                reduced_far_terrain: false, shadows_enabled: shadow_count>0, shadow_bones:bones, shadow_groups, shadow_size, features, bump_mapping: true, terrain_detail: true, mod_own,
                depth_texture,
                is_swbf2,
                is_space,
                light2_data,
                region_slots: (0..light_regions.len().min(shader::MAX_LIGHT_REGIONS)).collect(),
                light_regions,
                static_locals,
                local_slots: None,
                local_pack_eye: None,
                active_shadow_region: None,
                floor_shadow,
                near_far_plane: camera.far_plane,
                far_near,
                far_reach,
                distance_scale: 1.,
                near_range: [camera.view.values[bfe_render::cameras::layout::shader_frame::FADE], camera.view.values[bfe_render::cameras::layout::shader_frame::FADE + 1]],
                near_band: [camera.view.values[bfe_render::cameras::layout::shader_frame::FADE], camera.far_plane],
                near_short: short_fade(&content.map["distance"]["nearScene"], [camera.view.values[bfe_render::cameras::layout::shader_frame::FADE], camera.view.values[bfe_render::cameras::layout::shader_frame::FADE + 1]]),
                shadows,lamps,lamp_worlds:vec![],
                tree_sun:camera.view.values[bfe_render::cameras::layout::shader_frame::SUN_DIRECTION..][..3].try_into().unwrap(),
                canopies:canopy_leaf.zip(canopy_state).map(|(leaf,state)|crate::canopies::Canopies::new(content.map["treeCanopies"].clone(),textures[leaf],state)),
                image_step,
                image_state,
                canvas,
                spawn_shots,
                menu_models,
                menu_grid,
                spawn_objectives,
                spawn_vehicles,
                admitted,
                deferred,
                draws: 0,
                size,
                static_content,
                far_projection: projection.elements,
                far_world_slots,
                near_world_ids,
                frame,
                filtered,
                anisotropy: 1.,
        };
        release_content(content).await;
        scene.bridge.r.core.state.reset();
        if let Some(bloom) = post_at_load(is_swbf2, live, scene.look.is_some()) {
            scene.bloom = bloom;
            scene.post_mode = bfe_render::post_chain::layout::mode::OFF;
            scene.configure_post()?;
        }
        Ok((scene, camera))
    }
    pub fn is_swbf2(&self) -> bool {
        self.is_swbf2
    }
    /// Step world animations from the fixed 60 Hz simulation tick and
    /// interpolation fraction so collision and rendered poses agree.
    pub fn update_animations_sim(&mut self, tick: u32, alpha: f64) {
        self.static_content.update_animations_sim(tick, alpha);
    }
    /// Apply the scene's authored near/far depth planes onto a fixed comparison
    /// view while keeping the view's field of view and aspect ratio intact.
    pub fn apply_authored_planes(&self, view: &mut View) {
        let far = self.near_far_plane;
        view.values[10] = -(far + 0.3) / (far - 0.3);
        view.values[14] = -0.6 * far / (far - 0.3);
    }
    pub fn profile_memory(&self, label: &str) {
        if !self.bridge.r.core.profile.enabled {return;}
        let rss=std::fs::read_to_string("/proc/self/status").unwrap_or_default().lines().find(|l|l.starts_with("VmRSS:")).unwrap_or("VmRSS: unavailable").to_owned();
        let internal=self.bridge.r.instances.texture_bytes()+self.bridge.r.motion.texture_bytes()+self.bridge.r.effects.texture_bytes()+self.bridge.r.core.texture_bytes();
        let textures=self.resources.texture_bytes()+internal;
        eprintln!("graphics memory: {label} texture-bytes={} resource-texture-bytes={} internal-texture-bytes={} renderbuffer-bytes={} canvas-bytes={} {}",textures,self.resources.texture_bytes(),internal,self.resources.target_bytes(),self.size[0] as u64*self.size[1] as u64*8,rss);

    }
    /// Draws this frame's last passes (the stretch to the window's size and the HUD)
    /// straight into the window instead of the canvas, which the interface pass would
    /// otherwise copy into the window: one window-sized copy less a frame, plus the
    /// interface's own clear and draw. Only a frame whose scene has its own target
    /// (nothing reads the canvas back); the caller asks only when no interface is shown
    /// over the battle, and `draws_into_window` keeps the temporal picture on the canvas.
    /// Returns whether the frame draws direct.
    pub fn set_direct(&mut self, wanted: bool) -> bool {
        self.direct = targets::draws_into_window(wanted, self.frame.is_some(), self.post_mode, self.look.is_some());
        let target = if self.direct { None } else { Some(self.canvas.framebuffer) };
        self.resources.canvas = target;
        self.bridge.r.core.canvas_framebuffer = target;
        self.direct
    }
    pub fn finish_profile(&mut self) {
        self.resolution_gpu_end();
        self.release_resolution_timers();
        self.profile_memory("battle end");
        self.bridge.r.core.profile.report(&self.bridge.r.core.gl);
    }

    /// The view distance: returns the near fade and the near projection's far plane.
    pub fn set_view_distance(&mut self, choice: &str) -> ([f64; 2], f64) {
        self.distance_scale = match choice { "far" => 2., "max" => 4., _ => 1. };
        // A 2005 world's far image keeps drawing from the map's own near-scene
        // start: geometry that exists only in the far scene has no near copy
        // to stand in for it when a longer view distance moves the fade out.
        if let Some(l2) = &mut self.light2_data {
            l2[shader::LIGHT2_LOCAL_META + 2] = self.near_range[0];
            self.bridge.r.core.set_light2(l2);
        }
        let far = self.far_reach * self.distance_scale;
        let near = self.far_near;
        self.far_projection[10] = -(far + near) / (far - near);
        self.far_projection[14] = -2. * near * far / (far - near);
        // Short: the near scene ends where the 2004 game's shortest view distance
        // ended it; past that every object is its far scene image, as there.
        if choice == "short" {
            // The static world and the far scene switch at the short range; units, vehicles and command
            // posts keep the authored range, as play needs them.
            self.bridge.r.actor_fade = Some(self.near_range);
            let far = self.near_range[1].max(self.near_short[1]);
            self.near_band = [self.near_short[0], far];
            return (self.near_short, far);
        }
        self.bridge.r.actor_fade = None;
        let range = self.near_range.map(|v| v * self.distance_scale);
        self.near_band = range;
        (range, range[1])
    }

    pub fn log_graphics(&self) {
        self.log_resolution();
        if let Some(world) = &self.modern {
            if let Some(presentation) = world.presentation {
                eprintln!(
                    "battle graphics: {presentation} shadows={} cascades={} shadow-size={} farReduced={} bump={} terrainEnhanced={} bloom={} softFocus={} distance={}",
                    self.shadows_enabled, self.features[L::FEATURES_SHADOWS], self.shadow_size,
                    self.reduced_far_terrain, self.bump_mapping, self.terrain_detail,
                    self.bloom, self.soft_focus, self.distance_scale,
                );
            }
            return;
        }
        use bfe_render::post_chain::layout::state;
        eprintln!("battle graphics: scene={:?} canvas={:?} shadows={} farReduced={} bump={} terrainEnhanced={} bloom={} softFocus={} postSteps={}",
            self.render_size, self.size, self.shadows_enabled, self.reduced_far_terrain,
            self.bump_mapping, self.terrain_detail, self.bloom, self.soft_focus,
            self.bridge.r.post_chain.state[state::STEPS]);
        eprintln!("battle graphics distance: factor={} adaptive={} shadow-cascades={} shadow-size={}",self.distance_scale,self.adaptive_scale,self.features[L::FEATURES_SHADOWS],self.shadow_size);
    }

    /// The battle's one switch for the post effects an enabled mod brings its own of (its
    /// renderer preset, carried into the battle's content): each Enhanced post effect of the same
    /// kind steps aside for the battle, from the next `set_post_effects` (the battle's settings
    /// apply it when they are first applied, so set it while the battle loads). Processing
    /// (render scale, antialiasing, shadows, the upscaler, vehicle motion blur) is not here and
    /// always stays. Without a call nothing steps aside.
    pub fn set_mod_post(&mut self, post: ModPost) {
        if post != ModPost::default() {
            eprintln!("Enhanced leaves the mod's own post effects: {post:?}");
        }
        self.mod_post = post;
    }

    /// `bloom` is the 2004 bloom and glow setting, `light_bloom` the 2005 game's Light Bloom.
    pub fn set_post_effects(&mut self, bloom: bool, light_bloom: bool, soft_focus: bool, upscaler: &str) -> Result<(),String> {
        if let Some(world) = &mut self.modern {
            world.set_upscaler(upscaler);
        }
        let map_bloom = self.bridge.r.post_chain.input[bfe_render::post_chain::layout::facts::HDR] != 0.;
        let (bloom, light_bloom) = (bloom && !self.mod_post.bloom, light_bloom && !self.mod_post.bloom);
        self.bloom = battle_bloom(self.is_swbf2, map_bloom, bloom, light_bloom);
        if self.is_swbf2 {
            eprintln!("battle bloom: {} (Light Bloom {})", if self.bloom { "on" } else { "off" }, if light_bloom { "on" } else { "off" });
        }
        self.soft_focus = soft_focus;
        self.upscaler_wanted = upscaler_mode(upscaler, self.temporal_images());
        self.post_mode = self.effective_post_mode();
        if self.upscaler_wanted == bfe_render::post_chain::layout::mode::TEMPORAL && self.post_mode != self.upscaler_wanted {
            eprintln!("battle graphics: temporal upscaler off above the window's size (scene {:.2}x)", effective_scale(self.size, self.render_scale, self.adaptive_scale));
        }
        self.configure_post()
    }
    /// The post chain's mode at the scene's present scale: above the
    /// window's own size the scene is supersampled (and multisampled where
    /// chosen), so the temporal upscaler's motion vectors, history images
    /// and resolve only spend fill to reconstruct pixels already drawn.
    /// It stands down there to the spatial present (with FXAA as set),
    /// whose shader averages the scene pixels each window pixel covers:
    /// a plain single fetch there would minify the supersampled scene
    /// through one bilinear tap and fine detail would shimmer.
    fn effective_post_mode(&self) -> usize {
        post_mode_at(
            self.upscaler_wanted,
            effective_scale(self.size, self.render_scale, self.adaptive_scale),
        )
    }
    /// Whether the temporal upscaler has its images here: its history, motion and velocity
    /// are half-float (signed, and finer than 8 bits), so the driver has to draw into those.
    fn temporal_images(&self) -> bool {
        self.resources.limits().half_float && !self.temporal_refused
    }
    /// Whether the temporal upscaler is the one at work (for a check).
    pub fn temporal_upscaler(&self) -> bool {
        self.post_mode == bfe_render::post_chain::layout::mode::TEMPORAL
    }

    // The post chain's images for the settings as they stand. The temporal upscaler's are the
    // only half-float ones: should the driver complete none of them after all (it was asked
    // at the battle's start), the spatial upscaler takes over, with the antialiasing the
    // setting names, and the battle goes on.
    fn configure_post(&mut self)->Result<(),String>{
        use bfe_render::post_chain::layout::mode;
        if self.gl_targets_deferred {
            return Ok(());
        }
        match self.configure_post_images() {
            Err(error) if self.post_mode==mode::TEMPORAL => {
                eprintln!("battle graphics: the temporal upscaler's images were refused ({error}): the spatial upscaler takes over");
                self.temporal_refused=true;
                self.upscaler_wanted=mode::SPATIAL;
                self.post_mode=mode::SPATIAL;
                self.configure_post_images()
            }
            done => done,
        }
    }
    /// The antialiasing pass over the scene: the setting's, and none under the temporal
    /// upscaler, whose jittered history antialiases by itself, nor above the
    /// window's own size under the spatial present, whose average of the
    /// supersampled scene pixels each window pixel covers already does.
    fn fxaa(&self)->usize{
        use bfe_render::post_chain::layout::aa;
        aa_at(self.post_mode, effective_scale(self.size, self.render_scale, self.adaptive_scale), self.frame.as_ref().map_or(aa::OFF,|f|f.aa))
    }
    fn configure_post_images(&mut self)->Result<(),String>{
        use bfe_render::post_chain::layout::{facts as pf,program as pp,resource as pr,mode,aa};
        let look=self.look.is_some();
        let intermediate=look||self.bloom||self.soft_focus&&self.bridge.r.post_chain.input[pf::BLUR_ENABLED]!=0.||self.post_mode>=mode::SPATIAL||self.vehicle_blur&&self.vehicle_speed>0.0001/0.085;
        let fxaa=self.fxaa()!=aa::OFF;
        let temporal=self.post_mode==mode::TEMPORAL;
        if temporal && self.temporal_motion.is_none() {
            self.temporal_motion = Some(bfe_render::native_motion::NativeMotion::for_pass(
                &mut self.bridge.r.core, &self.bridge.r.motion,
            )?);
            self.bridge.r.post_chain.invalidate();
        }
        if !temporal{self.temporal_motion=None;}
        if intermediate||fxaa{
            for (program,key) in [(pp::COPY,"post-hud/copy"),(pp::EXTRACT,"post-hud/bloom-extract"),(pp::BLUR,"post-hud/bloom-blur"),(pp::BILINEAR,"post-hud/bilinear"),(pp::SPATIAL,"post-hud/spatial"),(pp::COMPOSITE,"post-hud/composite"),(pp::FXAA,"post-hud/fxaa"),(pp::FXAA_FAST,"post-hud/fxaa-fast"),(pp::MOTION,"post-hud/motion"),(pp::RESOLVE,"post-hud/resolve"),(pp::SHARPEN,"post-hud/sharpen"),(pp::HDR_EXTRACT,"post-hud/hdr-extract"),(pp::HDR_BLUR,"post-hud/hdr-blur")]{
                self.bridge.r.post_chain.input[pf::PROGRAMS+program]=self.bridge.add_owned_program(key)? as f64;
            }
        } else if self.bridge.r.post_chain.scene_grade() != [0.; 2] {
            // The plain scene usually blits. Only its final shader is needed
            // for brightness and contrast, with no intermediate targets.
            self.bridge.r.post_chain.input[pf::PROGRAMS + pp::COMPOSITE] =
                self.bridge.add_owned_program("post-hud/composite")? as f64;
        }
        if look{
            for (program,key) in [(pp::LOOK_DOWN0,"post-hud/look-down0"),(pp::LOOK_DOWN,"post-hud/look-down"),(pp::LOOK_UP,"post-hud/look-up"),(pp::LOOK_COMBINE,"post-hud/look-combine"),(pp::LOOK_FINISH,"post-hud/look-finish")]{
                self.bridge.r.post_chain.input[pf::PROGRAMS+program]=self.bridge.add_owned_program(key)? as f64;
            }
        }
        let mut wanted=Vec::new();
        // The blur and bloom targets are low-frequency screen effects: their
        // share is of the window, not of the (possibly supersampled) scene,
        // so their texel size on screen is the same at every render scale.
        // A negative factor is that share of the canvas (see below).
        // A mod's look has no use for the game's bloom images: its own
        // levels halve the window (look_level), its graded image is the scene's size.
        if look{wanted.extend([(pr::QUARTER,-self.blur_downsize),(pr::POST,1.),(pr::AA,1.),(pr::LOOK_GRADED,1.)]);wanted.extend(LOOK_LEVELS.map(|slot|(slot,1.)));}
        else if intermediate{wanted.extend([(pr::QUARTER,-self.blur_downsize),(pr::BLOOM,-self.bloom_downsize),(pr::SCRATCH,-self.bloom_downsize),(pr::POST,1.),(pr::AA,1.)]);}
        // FXAA before an upscale writes its own target even with no other effect on (the Performance preset).
        else if fxaa{wanted.push((pr::AA,1.));}
        if temporal{wanted.extend([(pr::HISTORY0,-1.),(pr::HISTORY1,-1.),(pr::MOTION,1.),(pr::VELOCITY,1.)]);}
        let mut i=0;
        while i<self.post_images.len(){
            let(_,sample,texture,slot,_)=self.post_images[i];
            if wanted.iter().any(|(s,_)|*s==slot){i+=1;continue;}
            self.bridge.r.forget_texture(texture);self.resources.dispose_sample(sample)?;
            self.bridge.r.post_chain.input[pf::RESOURCES+slot*pr::STRIDE..][..pr::STRIDE].fill(-1.);self.post_images.remove(i);
        }
        let half=self.resources.limits().half_float;
        for(slot,factor)in wanted{
            if self.post_images.iter().any(|r|r.3==slot){continue;}
            let extent=post_extent(slot,factor,self.size,self.render_size);
            let source=self.resources.source(&post_image(extent,slot,half))?;
            let sample=self.resources.sample(source,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
            self.resources.upload(sample)?;let texture=self.bridge.r.core.add_texture(self.resources.texture(sample)?);
            let target=match self.bridge.post_target(texture){
                Ok(target)=>target,
                // Nothing of an image the driver does not draw into is kept.
                Err(error)=>{self.bridge.r.forget_texture(texture);self.resources.dispose_sample(sample)?;return Err(error);}
            };
            self.bridge.r.post_chain.input[pf::RESOURCES+slot*pr::STRIDE..][..pr::STRIDE].copy_from_slice(&[texture as f64,target as f64,extent[0]as f64,extent[1]as f64]);
            self.post_images.push((source,sample,texture,slot,factor));
        }
        self.bridge.r.core.state.reset();Ok(())
    }

    /// Lamp lighting on or off. Turning it on rebuilds every instance, actor
    /// and static-world program: at a battle's start that runs in loading
    /// steps, one program or world at a time (`checkpoint`), and the items
    /// and the catalog builds they will make are counted, so the loading
    /// screen knows the work still to do.
    pub async fn set_lamp_lighting(&mut self,enabled:bool)->Result<(),String>{
        if !self.lamps.configure(&mut self.bridge.r.core,enabled)?{return Ok(());}
        self.features[L::FEATURES_LAMPS]=enabled as u32;
        let count=self.features[L::FEATURES_SHADOWS];
        let keys=self.bridge.r.core.instance_program_keys();
        let builds=self.bridge.r.core.instance_program_builds(count,enabled).saturating_add(self.bridge.actor_setting_builds(count,enabled)).saturating_add(self.bridge.static_world_lamp_builds());
        let mut items=crate::loading_work::ledger::Known::new(u32::try_from(keys.len()+self.bridge.actor_recipe_count()+self.bridge.static_world_count()).unwrap_or(u32::MAX),builds);
        for(key,id)in keys{
            items.item(self.bridge.r.core.program_builds());
            self.loading_step().await;
            self.bridge.r.core.configure_instance_program(&key,id,count,enabled)?;
        }
        self.bridge.r.core.state.reset();
        for i in 0..self.bridge.actor_recipe_count(){
            items.item(self.bridge.r.core.program_builds());
            self.loading_step().await;
            self.bridge.actor_setting(i,count,enabled)?;
        }
        self.bridge.r.core.state.reset();
        let features=self.features.clone();
        for i in 0..self.bridge.static_world_count(){
            items.item(self.bridge.r.core.program_builds());
            self.loading_step().await;
            self.bridge.static_world_setting(i,&features,&[0;L::FEATURES_LENGTH])?;
        }
        drop(items);
        self.lamp_worlds.clear();for &id in &self.near_world_ids{if self.bridge.world_uses_lamps(id){self.lamp_worlds.push(id);}}
        self.bridge.r.world.sort(false);self.bridge.r.core.state.reset();Ok(())
    }
    /// A loading step's end, if this frame's time is used up: the loading
    /// screen draws, so the scene's cached GL state is reset after it.
    pub async fn loading_step(&mut self){
        if crate::loading_work::checkpoint().await{self.bridge.r.core.state.reset();}
    }
    pub fn set_vehicle_blur(&mut self,enabled:bool)->Result<(),String>{self.vehicle_blur=enabled;self.configure_post()}
    pub fn vehicle_motion(&mut self,amount:f64,turn:f64,dt:f64)->Result<(),String>{
        use bfe_render::post_chain::layout::facts as F;
        let was=self.vehicle_blur&&self.vehicle_speed>0.0001/0.085;
        self.vehicle_speed+=(amount.clamp(0.,1.)-self.vehicle_speed)*(1.-(-4.*dt.max(0.)).exp());
        let f=&mut self.bridge.r.post_chain.input;f[F::SPEED_ENABLED]=self.vehicle_blur as u8 as f64;f[F::SPEED_AMOUNT]=self.vehicle_speed;f[F::SPEED_TURN]=turn.clamp(-2.,2.);
        if was!=(self.vehicle_blur&&self.vehicle_speed>0.0001/0.085){self.configure_post()?;}
        Ok(())
    }
    pub fn set_tree_detail(&mut self,enhanced:bool)->Result<(),String>{
        if let Some(canopies)=&mut self.canopies{
            canopies.configure(&mut self.bridge,enhanced,self.tree_sun)?;
        }Ok(())
    }
    pub(crate) fn set_ambient_occlusion(&mut self, choice: &str) {
        if let Some(world) = &mut self.modern {
            let authored = self.look.as_ref().and_then(|look| look.occlusion);
            world.set_occlusion(crate::look::Occlusion::choose(choice, authored));
        }
    }

    pub fn set_far_terrain(&mut self, reduced: bool) -> Result<(), String> {
        if self.reduced_far_terrain == reduced { return Ok(()); }
        self.reduced_far_terrain = reduced;
        if let Some(world) = self.modern.as_mut() {
            world.options.reduced_far = reduced;
        }
        if self.gl_targets_deferred {
            return Ok(());
        }
        let far = far_extent(self.render_size, self.size, reduced);
        self.bridge.r.core.state.reset();
        self.resources.source_desc(self.far_source, &frame_image(far))?;
        self.resources.resize_target(self.far_target, &frame_target(far, self.far_sample, false, self.frame.as_ref().map_or(0, |f| f.far_samples)))?;
        self.bridge.r.core.state.reset();
        Ok(())
    }

    pub fn set_shadows(&mut self,choice:&str)->Result<(),String>{
        let(count,size)=crate::shadows::quality(choice);
        // Above the window's own size a cascade texel is already finer
        // than a window pixel can show: cap the maps at the window's
        // longer side there (the preset's size at native scale stands).
        let size = if effective_scale(self.size, self.render_scale, self.adaptive_scale) > 1.0 {
            size.min(self.size[0].max(self.size[1]).max(1) as usize)
        } else { size };
        if !self.gl_targets_deferred {
            self.bridge.r.world.depth_prepass(&mut self.bridge.r.core, count > 0)?;
        }
        if self.features[L::FEATURES_SHADOWS] as usize==count&&self.shadow_size==size{return Ok(());}
        if let Some(shadows)=self.shadows.take(){shadows.dispose(&mut self.bridge,&mut self.resources)?;}
        self.features[L::FEATURES_SHADOWS]=count as u32;self.features[L::FEATURES_CSM]=(count>0) as u32;self.shadow_size=size;self.shadows_enabled=count>0;
        self.bridge.r.cameras.input[bfe_render::cameras::layout::input::CASCADE_COUNT]=count as f64;
        self.bridge.r.core.configure_instance_programs(count as u32,self.lamps.enabled)?;
        self.bridge.actor_settings(count as u32,self.lamps.enabled)?;
        self.bridge.effect_settings(count>0)?;
        self.bridge.r.foliage.configure_shadows(&mut self.bridge.r.core,count>0)?;
        self.bridge.static_world_settings(&self.features,&[0;L::FEATURES_LENGTH])?;
        if count > 0 {
            if self.gl_targets_deferred {
                crate::shadows::configure_cascades(&mut self.bridge, count, size);
            } else {
                self.create_gl_shadows()?;
            }
        }
        if let Some(l2)=self.light2_data.as_mut(){unit_shadows_live(&mut self.bridge,l2,count>0);}
        self.bridge.r.world.sort(false);self.bridge.r.core.state.reset();Ok(())
    }

    pub fn set_material_detail(&mut self, bump: bool, terrain: bool) {
        self.bump_mapping = bump;
        self.terrain_detail = terrain;
    }

    pub fn set_resolution(&mut self,base:f64,target:f64,limit:f64)->Result<(),String>{
        let base=if base.is_finite(){base.clamp(0.25,2.)}else{1.};
        let target=if target.is_finite(){target.max(0.)}else{0.};
        let limit=if limit.is_finite(){limit.max(0.)}else{0.};
        let target=if limit>0.{target.min(limit)}else{target};
        let changed=!self.resolution_configured||self.render_scale!=base||self.resolution_target!=target||self.resolution_limit!=limit;
        if !changed{return Ok(());}
        self.release_resolution_timers();
        self.modern_resolution = None;
        self.resolution_last_frame=None;self.resolution_cpu_ms=f64::NAN;self.resolution_gpu_ms=f64::NAN;self.resolution_scene_ms=f64::NAN;self.resolution_query_active=false;
        self.resolution_configured=true;self.resolution_target=target;self.resolution_limit=limit;self.render_scale=base;self.adaptive_scale=1.;
        self.resolution.run(15,target,0.,0.,0.,0.);
        let previous=self.render_size;self.resize_scene_targets()?;
        if previous == self.render_size && self.modern.is_none() {
            self.log_resolution();
        }
        Ok(())
    }
    pub(crate) fn resolution_frame_begin(&mut self) {
        self.modern_resolution = None;
        self.resolution_cpu_sample = self.resolution_enabled().then(CpuSample::now);
    }
    pub(crate) fn resolution_restarted(&self) -> bool {
        self.resolution_last_frame.is_none()
    }
    pub(crate) fn resolution_presented(&mut self,paused:bool)->Result<(),String>{
        self.resolution_gpu_end();
        if let Some(sample)=self.resolution_cpu_sample.take(){self.adapt_resolution(sample.elapsed_ms(),paused)?;}
        Ok(())
    }
    fn release_resolution_timers(&mut self) {
        self.resolution_query_active = false;
        let core = &mut self.bridge.r.core;
        core.scene_end_mark = None;
        // The scene owns the fence and all three timestamps. The core only
        // borrows the middle one for the scene boundary.
        unsafe {
            if let Some((fence, _)) = self.resolution_fence.take() { core.gl.delete_sync(fence); }
            if let Some((queries, _, _)) = self.resolution_queries.take() {
                for query in queries { core.gl.delete_query(query); }
            }
        }
    }
    fn resolution_gpu_begin(&mut self){
        if self.modern.is_some() || !self.resolution_enabled(){return;}
        let gl=&self.bridge.r.core.gl;
        // Without a working timer the controller reads the GPU from its fences instead (adapt_resolution).
        if self.resolution_queries.is_none()&&*self.resolution_timestamps.get_or_insert_with(||bfe_render::profile::gpu_timestamps(gl)){unsafe{
            let mut made=vec![];
            for _ in 0..3{if let Ok(q)=gl.create_query(){made.push(q);}}
            match <[glow::Query;3]>::try_from(made){Ok(q)=>self.resolution_queries=Some((q,false,false)),Err(made)=>for q in made{gl.delete_query(q);}}
        }}
        if let Some((q,false,_))=self.resolution_queries{
            unsafe{gl.query_counter(q[0],glow::TIMESTAMP);}
            self.bridge.r.core.scene_end_mark=Some(q[1]);
            self.resolution_query_active=true;
        }
    }
    fn resolution_gpu_end(&mut self){
        if !self.resolution_query_active{return;}
        self.resolution_query_active=false;
        let core=&mut self.bridge.r.core;
        let marked=core.scene_end_mark.take().is_none();
        if let Some((q,pending,scene))=&mut self.resolution_queries{unsafe{core.gl.query_counter(q[2],glow::TIMESTAMP);}*pending=true;*scene=marked;}
    }
    fn gl_resolution_evidence(&mut self) -> (f64, f64) {
        let gl=&self.bridge.r.core.gl;
        if let Some((q,pending,scene))=&mut self.resolution_queries{if *pending&&unsafe{gl.get_query_parameter_u32(q[2],glow::QUERY_RESULT_AVAILABLE)}!=0{
            let [start,mark,end]=q.map(|q|unsafe{gl.get_query_parameter_u64(q,glow::QUERY_RESULT)});
            let disjoint=gl.version().is_embedded&&unsafe{gl.get_parameter_i32(0x8FBB)}!=0;
            let ms=|to:u64|if disjoint||start==0{f64::NAN}else{to.saturating_sub(start)as f64/1e6};
            self.resolution_gpu_ms=ms(end);
            self.resolution_scene_ms=if *scene{ms(mark)}else{f64::NAN};
            *pending=false;
        }}
        let(behind,latency)=if let Some((fence,sent))=self.resolution_fence.take(){
            let state=unsafe{gl.client_wait_sync(fence,0,0)};
            unsafe{gl.delete_sync(fence);}
            if state==glow::WAIT_FAILED{(f64::NAN,f64::NAN)}else{((state==glow::TIMEOUT_EXPIRED) as u8 as f64,sent.elapsed().as_secs_f64()*1000.)}
        }else{(f64::NAN,f64::NAN)};
        self.resolution_fence=unsafe{gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE,0)}.ok().map(|f|(f,std::time::Instant::now()));
        (behind, latency)
    }
    pub fn resolution_enabled(&self)->bool{self.resolution_target>0.}
    pub fn adapt_resolution(&mut self,cpu_ms:f64,paused:bool)->Result<(),String>{
        if !self.resolution_enabled(){return Ok(());}
        self.resolution_cpu_ms=cpu_ms;
        let now=std::time::Instant::now();
        let interval_ms=self.resolution_last_frame.replace(now).map_or(f64::NAN,|last|now.duration_since(last).as_secs_f64()*1000.);
        let (behind, latency) = if self.modern.is_some() {
            // A GL sync object only measures interface work on this path.
            let evidence = self.modern_resolution.take().unwrap_or_default();
            self.resolution_gpu_ms = evidence.gpu_ms;
            self.resolution_scene_ms = evidence.scene_ms;
            (evidence.behind, evidence.latency_ms)
        } else {
            self.gl_resolution_evidence()
        };
        if paused{self.resolution.run(16,0.,0.,0.,0.,0.);return Ok(());}
        // When even the floor could not bring the frame under the line, the cost is not the
        // scene's size: give the controller no GPU evidence, so it holds instead of shrinking.
        // Estimate savings from the workload actually timed. An SDK preset
        // can round, clamp, or reject the controller's requested scale.
        let presented = self.modern.as_ref().and_then(|w| w.presentation);
        let canvas = presented.map_or(self.size, |p| p.output.map(|n| n as i32));
        let scale = presented.map_or_else(
            || effective_scale(canvas, self.render_scale, self.adaptive_scale),
            |p| f64::from(p.input[1]) / f64::from(p.output[1].max(1)),
        );
        let floor=effective_scale(canvas,self.render_scale,0.5);
        let (gpu,behind,latency)=if resolution_can_help(self.resolution_gpu_ms,self.resolution_scene_ms,scale,floor,1000./self.resolution_target){(self.resolution_gpu_ms,behind,latency)}else{(f64::NAN,f64::NAN,f64::NAN)};
        let scale=self.resolution.run(17,interval_ms,cpu_ms,gpu,behind,latency);
        if scale!=self.adaptive_scale{self.adaptive_scale=scale;self.resize_scene_targets()?;}
        Ok(())
    }
    pub(crate) fn log_resolution(&self) {
        // A device upscaler may adjust either dimension to meet SDK
        // requirements. In VR, report the left eye, never the mirror.
        let (input, output, scale) = if let Some(world) = &self.modern {
            let Some(p) = world.presentation else { return };
            (p.input, p.output, f64::from(p.input[0]) / f64::from(p.output[0].max(1)))
        } else {
            (
                self.world_size(),
                self.size.map(|n| n.max(1) as u32),
                effective_scale(self.size, self.render_scale, self.adaptive_scale),
            )
        };
        eprintln!(
            "battle resolution: canvas-device={}x{} renderScale={} adaptive={} effective={} scene-device={}x{} target-fps={} GPU-ms={} scene-GPU-ms={} CPU-thread-ms={}",
            output[0], output[1], self.render_scale, self.adaptive_scale, scale,
            input[0], input[1], self.resolution_target, self.resolution_gpu_ms,
            self.resolution_scene_ms, self.resolution_cpu_ms,
        );
    }

    /// The player's water choices (WATER QUALITY, OCEAN AND SKY, WATER AND
    /// STEAM), applied as the client applied them: live.
    pub fn set_water_settings(&mut self, settings: &WaterSettings) -> Result<(), String> {
        // Each Enhanced change of the sky steps aside where a mod brings that thing (`ModOwn`).
        let (enhanced, own) = (settings.ocean == "enhanced", self.mod_own);
        if let Some(world) = &mut self.modern {
            world.water_low = settings.quality == "low";
            world.join_sky_seams = enhanced && !own.sky;
        }
        if let Some(storm) = &mut self.storm { storm.enabled = enhanced; }
        if let Some(flyers) = &mut self.flyers { flyers.set_enhanced(enhanced && !own.flyers); }
        crate::static_scene::join_sky_seams(&self.static_content, &mut self.bridge, enhanced && !own.sky);
        if let Some(sun) = &mut self.sun { sun.enhanced = enhanced && !own.sun; }
        match &mut self.water {
            Some(host) => host.set_settings(&mut self.bridge, &mut self.resources, settings),
            None => Ok(()),
        }
    }
    fn resize_scene_targets(&mut self) -> Result<(), String> {
        let size=render_extent(self.size,self.render_scale,self.adaptive_scale);
        if size == self.render_size { return Ok(()); }
        // The samples follow the scale across the window's own size (see
        // set_antialiasing): the targets below are recreated with them.
        if self.aa_wanted >= 0 {
            let samples = samples_at(effective_scale(self.size, self.render_scale, self.adaptive_scale), self.effective_post_mode() == bfe_render::post_chain::layout::mode::TEMPORAL, self.aa_wanted);
            let far_samples = if self.effective_post_mode() == bfe_render::post_chain::layout::mode::TEMPORAL { 0 } else { samples };
            if let Some(frame) = &mut self.frame {
                frame.samples = samples;
                frame.far_samples = far_samples;
            }
        }
        if !self.gl_targets_deferred {
            self.resize_gl_targets(size)?;
        }
        self.render_size = size;
        if self.modern.is_none() {
            self.log_resolution();
        }
        // Crossing the window's own size changes whether the temporal
        // upscaler stands down; its images follow the mode.
        let mode = self.effective_post_mode();
        if mode != self.post_mode {
            self.post_mode = mode;
            self.configure_post()?;
        }
        Ok(())
    }
    /// Graphics.applyAntialiasing for the antialiasing setting: the near
    /// scene's target takes the setting's samples (as many as the driver
    /// has), and the far scene's the same unless the temporal upscaler is
    /// chosen, whose jittered history antialiases the far scene's few
    /// silhouettes by itself. FXAA follows every choice but "off" while
    /// the upscaler is not the temporal one (Graphics.render), so it runs
    /// over the multisampled choices too.
    pub fn set_antialiasing(&mut self, choice: &str, upscaler: &str) -> Result<(), String> {
        use bfe_render::post_chain::layout::aa;
        if let Some(world) = &mut self.modern {
            world.set_antialiasing(choice);
        }
        let Some(frame) = &mut self.frame else {
            return Ok(());
        };
        // ANTIALIASING; an unknown choice is the default's four.
        let wanted = match choice {
            "off" | "fxaa-fast" | "fxaa" => 0,
            "2x" => 2,
            "8x" => 8,
            _ => 4,
        };
        // As many as the driver takes on a colour image of the scene's kind: on a half-float
        // one some drivers take fewer than on an 8-bit one, and some none.
        let limits = self.resources.limits();
        frame.wide &= limits.half_float;
        // Above the window's own size every window pixel already holds more
        // than one scene sample: multisampling there only repeats the
        // supersampling's edge work at the full target's size (measured on
        // the office iMac at 3840x2109: antialiasing off alone took the
        // frame's p95 from 34 to 22 ms). The samples stand down there and
        // return with the scale.
        let capped = wanted.min(limits.samples_for(frame.wide));
        self.aa_wanted = capped;
        let scale = effective_scale(self.size, self.render_scale, self.adaptive_scale);
        // The mode at work, not the one the setting names: above the
        // window's size the temporal upscaler stands down (see
        // effective_post_mode), and the far scene then takes samples like
        // any other choice.
        let temporal = upscaler_mode(upscaler, limits.half_float && !self.temporal_refused) == bfe_render::post_chain::layout::mode::TEMPORAL
            && scale <= 1.0;
        // Under the temporal upscaler the near scene's samples stand down
        // too: its jittered history antialiases the frame by itself, so
        // multisampling the target it resolves only repeats that edge
        // work (measured on the office iMac at the window's own size:
        // antialiasing off alone took a frozen kas2 frame from 18.4 to
        // 13.5 ms, all of it the samples).
        let samples = samples_at(scale, temporal, capped);
        if capped > 0 && samples == 0 && scale > 1.0 {
            eprintln!("battle graphics: multisampling off above the window's size (scene {scale:.2}x)");
        } else if capped > 0 && samples == 0 && temporal {
            eprintln!("battle graphics: multisampling off under the temporal upscaler");
        }
        let far_samples = if temporal { 0 } else { samples };
        // The setting's own pass; `fxaa` leaves it out under the temporal upscaler.
        frame.aa = match choice {
            "off" => aa::OFF,
            "fxaa-fast" => aa::FAST,
            _ => aa::FXAA,
        };
        if self.gl_targets_deferred {
            frame.samples = samples;
            frame.far_samples = far_samples;
            return Ok(());
        }
        // The frame keeps what the driver completed, read back only once the target stands:
        // a count it refused at this size is never asked for again by a later resize.
        if samples != frame.samples {
            self.resources.resize_target(frame.target, &frame_target(self.render_size, frame.sample, true, samples))?;
            frame.samples = self.resources.target_samples(frame.target)?;
        }
        if far_samples != frame.far_samples {
            self.resources.resize_target(self.far_target, &frame_target(far_extent(self.render_size, self.size, self.reduced_far_terrain), self.far_sample, false, far_samples))?;
            frame.far_samples = self.resources.target_samples(self.far_target)?;
        }
        self.bridge.r.core.state.reset();
        self.configure_post()
    }
    /// Graphics.filter for the anisotropy setting: every content image takes
    /// the new value at once, with no decode and no upload. A value that is
    /// no number, or below 1, is 1.
    pub fn set_anisotropy(&mut self, value: f64) -> Result<(), String> {
        let value = if value.is_finite() { value.max(1.) } else { 1. };
        if value == self.anisotropy {
            return Ok(());
        }
        self.anisotropy = value;
        let samplers = image_sampling_modes(value);
        for &(sample, compressed, clamped) in &self.filtered {
            self.resources.sampling(sample, &samplers[usize::from(compressed)][usize::from(clamped)])?;
        }
        self.bridge.r.core.state.reset();
        Ok(())
    }
    pub fn resize(
        &mut self,
        new_size: [i32; 2],
        mut load: impl FnMut() -> glow::Context,
    ) -> Result<(), String> {
        if new_size[0] <= 0 || new_size[1] <= 0 || new_size == self.size {
            return Ok(());
        }
        self.size = new_size;
        if let Some(host) = &mut self.water { host.set_window(new_size); }
        self.render_size = [0, 0];
        self.bridge.r.core.state.reset();
        self.canvas = Canvas::new(load(), new_size)?;
        self.resources.canvas = Some(self.canvas.framebuffer);
        self.bridge.r.core.canvas_framebuffer = Some(self.canvas.framebuffer);
        if !self.gl_targets_deferred {
            self.resources.source_desc(
                self.far_source,
                &serde_json::json!({"width":new_size[0],"height":new_size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1009,"srgb":false,"renderTarget":true}).to_string(),
            )?;
            self.resources.resize_target(
                self.far_target,
                &frame_target(new_size, self.far_sample, false, self.frame.as_ref().map_or(0, |frame| frame.far_samples)),
            )?;
            if let Some(frame) = &self.frame {
                self.resources.source_desc(frame.source, &scene_image(new_size, frame.wide))?;
                self.resources.resize_target(frame.target, &frame_target(new_size, frame.sample, true, frame.samples))?;
            }
        }
        self.image_step[bfe_render::post::STEP_WIDTH] = new_size[0] as f64;
        self.image_step[bfe_render::post::STEP_HEIGHT] = new_size[1] as f64;
        let mut projection = Matrix4::default();
        let top = self.far_near * (60.0f64.to_radians() * 0.5).tan();
        let right = top * new_size[0] as f64 / new_size[1] as f64;
        projection.make_perspective(
            -right,
            right,
            top,
            -top,
            self.far_near,
            self.far_reach * self.distance_scale,
            CoordinateSystem::WebGL,
        );
        self.far_projection = projection.elements;
        self.bridge.r.hud.input[bfe_render::hud::IN_VIEWPORT..bfe_render::hud::IN_VIEWPORT + 2]
            .copy_from_slice(&[new_size[0] as f64, new_size[1] as f64]);
        if let Some(online) = &mut self.online {
            online.hud.set_size(new_size);
            online.hud.draw_reticles(&mut self.bridge, &mut self.resources);
        }
        self.resize_scene_targets()?;
        Ok(())
    }
    /// A direct join publishes all live owners together before the renderer
    /// borrows their frame banks. The window supplies only its elapsed clock.
    // Presentation borrows an already decoded session. Keeping this boundary
    // separate from socket pumping also lets recorded network sessions exercise
    // the complete native frame without constructing a transport or a World.
    pub fn present_network(&mut self, receiver:&crate::online::receiver::Receiver,
        replay:&crate::online::replay::Replay, history:&crate::online::replay::History,
        camera:&mut MapCamera,dt:f64) {
        self.present_network_timed(receiver, replay, history, camera, dt, dt);
    }

    /// A viewer can move the camera while the recorded battle's clock is paused.
    pub(crate) fn present_network_timed(&mut self, receiver:&crate::online::receiver::Receiver,
        replay:&crate::online::replay::Replay, history:&crate::online::replay::History,
        camera:&mut MapCamera,dt:f64, camera_dt:f64) {
        // Follow the displayed battle tick, including a replay seek or pause.
        if let Some(flock) = &self.static_content.bird_flock {
            flock.apply(&mut self.static_content.records, receiver.clock.shown / 60.);
        }
        // Pose static and live ground models together before either
        // infantry presentation reads building positions. Space instead
        // supplies its own interpolated placements in Buildings::frame.
        if let Some(resources) = self.online.as_mut().filter(|_| receiver.space.is_none()) {
            self.static_content.update_battle_animations(receiver.world_anim_clocks.as_deref(), receiver.clock.shown);
            if let Some(view) = &self.static_content.ground_anims {
                resources.buildings.place_ground_asteroids(&view.ground);
            }
        }
        if let Some(characters) = &mut self.characters {
            characters.set_saber_enhanced(self.saber_enhanced);
            characters.set_arrivals(self.arrivals_enhanced);
        }
        (self.infantry.present)(self, receiver, replay, history, camera, dt, camera_dt);
        self.present_fish(camera, dt, receiver.epoch);
        if let Some(resources) = &mut self.online {
            resources.rumble_feed.frame(receiver, replay, &resources.hud, dt);
        }
    }
    /// The fish of the battle's water, about the frame's final camera.
    fn present_fish(&mut self, camera: &MapCamera, dt: f64, epoch: f64) {
        struct Pond<'a>(&'a crate::water_host::WaterHost, (&'a crate::online::replay::Collision, u32));
        impl bfe_content_native::placed::fish::Water for Pond<'_> {
            fn level(&self) -> f64 {
                self.0.level()
            }
            fn bed(&mut self, x: f64, z: f64) -> Option<f64> {
                self.0.bed(self.1, x, z)
            }
        }
        let (Some(fish), Some(online), Some(water)) = (&mut self.static_content.fish, &mut self.online, &self.water) else { return };
        fish.sync_epoch(epoch);
        let (collision, world) = online.water_collision();
        let collision = collision.clone();
        let mut pond = Pond(water, (&collision, world));
        let (views, _) = camera.snapshot().values.as_chunks::<16>();
        let view = &views[1];
        let frustum = bfe_render::math::Frustum::from_matrix(&bfe_render::math::mul(&views[0], view));
        // The original draws nothing of a blast far off or out of view, its dead fish included.
        online.combat.present_water_blasts(|at, radius| {
            let away: f64 = at.iter().zip(camera.position).map(|(a, b)| (a - b).powi(2)).sum();
            if away <= 400_f64.powi(2) && frustum.sphere(&at, 60.) {
                fish.blast(at, radius, &mut pond);
            }
        });
        let level = view[2].hypot(view[10]).max(1e-9);
        fish.frame(dt, camera.position, [-view[2] / level, -view[10] / level], &mut pond, |at, radius| frustum.sphere(at, radius));
        fish.apply(&mut self.static_content.records);
    }
    fn present_classic(&mut self, receiver:&crate::online::receiver::Receiver,
        replay:&crate::online::replay::Replay, history:&crate::online::replay::History,
        camera:&mut MapCamera,dt:f64, camera_dt:f64) {
        let timer=self.bridge.r.core.profile.clock();
        if let Some(resources)=&mut self.online {
            camera.drop_lift();
            crate::bench_trace::apply_camera(camera);
            let mut world=Matrix4::default();
            world.elements.copy_from_slice(&camera.snapshot().values[16..32]);world.invert();
            resources.items.hide_piloted_remote = receiver.own.remote.is_some()
                && (camera.first_person || replay.recon.map_or(receiver.own.remote_zoom_step != 0, |d| d.zoom > 1.));
            resources.animation_view(camera);
            let replica_timer = self.bridge.r.core.profile.clock();
            resources.frame(receiver,receiver.clock.shown,dt.min(8./60.),camera.position,
                replay,history,&mut self.bridge);
            self.bridge.r.core.profile.cpu("replica presentation", replica_timer);
            let camera_timer = self.bridge.r.core.profile.clock();
            let rider_eye = resources.prepare_camera(receiver, replay, &world.elements);
            let drawn = crate::online::cameras::DrawnDeath {
                held_camera: resources.animated.held_camera(receiver.own.id as u32, receiver.own.generation as u32),
                chest: resources.drawn_chest(receiver),
                killer_feet: resources
                    .cameras
                    .killer()
                    .and_then(|(id, generation)| resources.drawn_feet(id, generation)),
            };
            resources.cameras.arms_close = resources.first_person.arms_close(receiver.own.class);
            resources.cameras.arms_bazooka = resources.first_person.drawn_is_bazooka(&resources.units);
            let cue = resources.cameras.frame(
                receiver,
                replay,
                &mut resources.hulls,
                &mut resources.turrets,
                camera,
                rider_eye,
                drawn,
                dt,
            );
            let mut piloting = false;
            resources.hidden_crew.clear();
            if let Some(characters) = &mut self.characters {
                characters.set_chair_riders(&[]);
            }
            // Energy materials pulse on every map: the Death Star's and
            // Kamino's, maps without terrain, as much as Utapau's.
            self.static_content.update_energy(&mut self.bridge, receiver.clock.shown / 60.);
            if let (Some(history), Some(fleet)) = (&receiver.space, &mut resources.space_fleet) {
                // Online: the predicted own craft or chair stands in for the
                // replicated one.
                let own_override = replay.space.as_ref().and_then(|s| s.override_pose.as_ref());
                fleet.sample(history, receiver.clock.shown, camera, dt.min(8. / 60.), own_override, None);
                if let Some((frame, alpha)) = history.sample(receiver.clock.shown) {
                    piloting = frame.mount.is_some()
                        || own_override.is_some()
                        || history.latest().is_some_and(|latest| latest.mount.is_some());
                    resources.hidden_crew.extend_from_slice(&frame.hidden_crew);
                    if let Some(latest) = history.latest() {
                        for &id in &latest.hidden_crew {
                            if !resources.hidden_crew.contains(&id) {
                                resources.hidden_crew.push(id);
                            }
                        }
                    }
                    // Online, a soldier in a craft's seat is hidden by the seats the server
                    // replicates: his soldier record stays where he boarded.
                    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
                    for row in receiver.active().filter(|row| row[r::KIND] as u32 == k::SOLDIER) {
                        let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
                        if receiver.is_space_seated(id.0) && !resources.hidden_crew.contains(&id) {
                            resources.hidden_crew.push(id);
                        }
                    }
                    if let Some(characters) = &mut self.characters {
                        characters.set_chair_riders(&frame.chair_riders);
                    }
                    let mount_class = match own_override {
                        Some(crate::local::flight_view::OwnSpaceOverride::Pilot { class, .. }) => Some(*class),
                        _ => crate::local::flight_view::mounted(frame).map(|h| h.class),
                    };
                    resources.sound.swbf2_set_own_mount(mount_class, camera.effective_first_person());
                    fleet.place_props(&mut self.static_content, frame, alpha);
                } else if own_override.is_some() {
                    piloting = true;
                }
            }
            // Fixed comparison views must select the same lights and effects
            // as their drawn camera, after the player's camera phase too.
            let fixed = if let Some(observer) = &mut self.spectator {
                observer.present(receiver, resources, replay, camera, camera_dt);
                true
            } else {
                crate::bench_trace::apply_camera(camera)
            };
            if fixed || piloting {
                resources.hulls.hidden = None;
            }
            world.elements.copy_from_slice(&camera.snapshot().values[16..32]);world.invert();
            let seat = (!fixed && !piloting && receiver.own.alive && receiver.own.remote.is_none())
                .then(|| resources.cameras.mounted_view(&resources.hulls, &resources.turrets)).flatten();
            let body = resources.cameras.mounted[0].and_then(|rig| resources.hulls.walker_body(rig));
            resources.first_person.select_cockpit(seat, &world, 1. / camera.snapshot().values[0], camera_dt, body);
            if resources.first_person.cockpit_active() {
                // The vehicle around the eye is not drawn behind its own cockpit, whether its crew shows or not.
                resources.cameras.arms = Arms::OWN;
                let [hull, turret] = resources.cameras.mounted;
                resources.hulls.hidden = hull;
                resources.turrets.hidden = turret;
            }
            resources.first_person.enabled = resources.cameras.eye_view && !piloting && self.spectator.is_none();
            if let Some(characters) = &mut self.characters {
                let scale = resources.shot_aim.borrow().classes.get(receiver.own.class)
                    .map_or(1., |class| class.scale);
                let hidden = piloting || resources.cameras.hides_infantry(receiver, camera, scale);
                characters.network(receiver, replay, resources, hidden);
                resources.present_swbf2_powers(receiver, characters, dt.min(8. / 60.));
                resources.present_swbf2_deaths(characters, dt.min(8. / 60.));
            }
            let scope_view = if receiver.own.remote.is_some() {
                camera.first_person
            } else {
                resources.cameras.eye_view
            };
            resources.hud.scope_view = scope_view;
            self.bridge.hud_model.input[bfe_render::hud_model::layout::HudFrame::SCOPE] =
                if resources.hud.scoped && scope_view {
                    resources.hud.scope as f64
                } else {
                    0.
                };
            resources.animation_view(camera);
            self.bridge.r.core.profile.cpu("camera preparation", camera_timer);
            resources.combat.map_effects.pose_attachments(&self.static_content);
            resources.finish_frame(receiver, replay, &world.elements, cue, &mut self.bridge.r.core.profile);
            resources.capture_shot_scene(receiver, replay, camera);
            // The drawn view follows the drawn body (a jump's take-off holds it on the ground for a few frames),
            // after the shot scene took the camera as the phase placed it: what a shot aims along does not move.
            if let (false, Some(characters)) = (fixed, &self.characters) {
                camera.draw_lifted(characters.take_off_lift((receiver.own.id as u32, receiver.own.generation as u32)));
                world.elements.copy_from_slice(&camera.snapshot().values[16..32]);
                world.invert();
            }
            let ordnance_timer = self.bridge.r.core.profile.clock();
            resources.present_ordnance(receiver, replay, dt.min(8./60.), &mut self.bridge);
            self.bridge.r.core.profile.cpu("ordnance presentation", ordnance_timer);
            let effects_timer = self.bridge.r.core.profile.clock();
            if let Some(characters) = &mut self.characters {
                resources.present_swbf2_arcs(
                    receiver,
                    replay,
                    characters,
                    None,
                    dt.min(8. / 60.),
                    &world,
                    &camera.snapshot().values[..16],
                    self.size[1] as f64,
                    &mut self.bridge,
                );
            } else {
                resources.present_arcs(receiver, replay, dt.min(8./60.), &world, &camera.snapshot().values[..16], self.size[1] as f64, None, &mut self.bridge);
            }
            resources.present_shields(dt.min(8./60.), camera.position, &camera.snapshot().values, self.render_size, self.depth_texture, &mut self.bridge);
            resources.set_window(self.size);
            resources.set_scene_wide(self.frame.as_ref().is_some_and(|frame| frame.wide));
            resources.present_weather(dt.min(8./60.), camera.position, &camera.snapshot().values, self.render_size, &mut self.resources, &mut self.bridge);
            if !self.stage_backdrop {
                resources.present_holograms(receiver, dt.min(8./60.), camera.position, &camera.snapshot().values, &world.elements, &mut self.bridge);
            }
            self.bridge.r.core.profile.cpu("environment effects", effects_timer);
            let hud_timer = self.bridge.r.core.profile.clock();
            resources.lights.frame(dt.min(8./60.), camera.position, camera.far());
            camera.set_lights(&resources.lights.packed, resources.lights.count);
            let mounted = resources.cameras.mounted_aim(camera).or_else(|| {
                resources
                    .space_fleet
                    .as_ref()
                    .and_then(|fleet| fleet.pilot_aim(camera))
            });
            // Seated, the target search looks from the camera along the
            // seat's view; on foot, from the gun along its aim.
            let ray = match mounted {
                Some(aim) => Some((camera.position, std::array::from_fn(|k| aim.point[k] - camera.position[k]))),
                None => resources.aim_ray(receiver, replay),
            };
            resources.hud.target(&mut self.bridge, receiver, replay, ray);
            let reticle = mounted.or_else(||
                resources.reticle_point(receiver, replay).map(|point| crate::online::hud::Aim { point, project_x: false, detached_pilot: false }));
            resources.hud.aim(&mut self.bridge, camera.snapshot(), reticle, &resources.hulls);
            if let Some((frame, alpha)) = receiver.space.as_ref().and_then(|s| s.sample(receiver.clock.shown)) {
                frame.draw_lock(alpha, camera.snapshot(), &mut self.bridge, &mut resources.hud.sight.lock);
            }
            // A mission's voice-overs play from the same view the screens read, whoever made it.
            if let Some(view) = &receiver.mission_view {
                resources.sound.swbf2_mission_voices(view);
            }
            resources.sound.bleed = [resources.hud.teams[1][3], resources.hud.teams[2][3]];
            resources.sound.own_feet = resources.own_feet(receiver);
            std::mem::swap(&mut resources.sound.turret_seats, &mut resources.hulls.sound_turrets);
            resources.sound.frame(receiver,&world.elements,dt,replay,resources.hud.audio_facts(),&resources.hulls);
            self.bridge.r.core.profile.cpu("HUD and sound presentation", hud_timer);
        }
        self.bridge.r.core.profile.cpu("presentation",timer);
    }
    pub fn set_use_hud_key(&mut self, key: &str) {
        if let Some(online) = &mut self.online {
            online.hud.set_use_key(&mut self.bridge, key);
        }
    }
    /// Whether the player looks out of a seat's cockpit or gun sight.
    pub(crate) fn in_cockpit(&self) -> bool {
        self.online.as_deref().is_some_and(|online| self.infantry.cockpit_active(online))
    }
    pub fn set_flight_hud_key(&mut self, key: &str) {
        if let Some(online) = &mut self.online {
            online.hud.set_flight_key(&mut self.bridge, key);
        }
    }
    pub fn online_frame(&mut self,client:&mut crate::online::client::Client,dt:f64){
        self.present_network(&client.receiver,&client.replay,&client.sender.history,&mut client.camera,dt);
        // The frame's publications are in the HUD's summaries now.
        if let Some(online)=&self.online {client.receiver.observe_mission(&*online.hud,&client.replay);}
        client.receiver.publications.clear();
    }
    pub(crate) fn presentation(&self, renderer: &str) -> Option<crate::graphics::Presentation> {
        use bfe_render::post_chain::layout::{aa, mode};
        if let Some(world) = &self.modern {
            return world.presentation;
        }
        let input = self.world_size();
        let output = self.size.map(|n| n.max(1) as u32);
        let method = match self.post_mode {
            mode::TEMPORAL => "Temporal",
            mode::SPATIAL if input[0] > output[0] => "SSAA",
            _ if input == output => "Native",
            mode::SPATIAL => "Spatial",
            _ => "Bilinear",
        };
        let aa = match (self.frame.as_ref().map_or(0, |f| f.samples), self.fxaa()) {
            (8, _) => "MSAA 8x",
            (4, _) => "MSAA 4x",
            (2, _) => "MSAA 2x",
            (_, aa::FAST) => "FXAA Fast",
            (_, aa::FXAA) => "FXAA",
            _ => "",
        };
        Some(crate::graphics::Presentation {
            backend: if renderer == "opengl" { "OpenGL" } else { "GL fallback" },
            input, output, method, aa,
        })
    }

    /// Use the current predicted head pose before map effects and remote
    /// animation are filtered. The body camera can still be adjusted by a
    /// mounted rider, so the final eye matrices are composed after posing.
    pub(crate) fn begin_headset_frame(&mut self, graphics: &crate::graphics::Context, base: &View) {
        let Some(online) = &mut self.online else { return };
        let active = self.modern.is_some() && graphics.frame_clock().runtime;
        let views = if active { graphics.predict_eyes(base) } else { None };
        online.begin_headset_frame(active, views.as_ref());
    }

    pub(crate) fn world_size(&self) -> [u32; 2] {
        self.render_size.map(|v| v.max(1) as u32)
    }

    /// An eye's base resolution is the runtime recommendation. Never derive
    /// its scale or aspect ratio from the size of the desktop mirror.
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn eye_scale(&self, sizes: [[u32; 2]; 2]) -> f64 {
        let smaller = sizes[0][1].min(sizes[1][1]);
        effective_scale([1, smaller as i32], self.render_scale, self.adaptive_scale)
    }

    // Both renderers select volumes from the same central view. The two
    // eye passes must not switch regional shadow maps between submissions.
    fn prepare_light_regions(&mut self, view: &View, shadow_slots: usize) -> Option<crate::shadows::RegionalShadow> {
        // The extended block carries every region and static local light of
        // the map when they fit (every stock world does), so nothing in it
        // changes as the eye moves; a world with more carries the ones
        // nearest the eye, chosen again once the eye has moved on.
        if self.is_swbf2 && (!self.static_locals.is_empty() || !self.light_regions.is_empty()) {
            let eye = [view.values[32], view.values[33], view.values[34]];
            let moved = match self.local_pack_eye {
                None => true,
                Some(e) => (e[0] - eye[0]).powi(2) + (e[1] - eye[1]).powi(2) + (e[2] - eye[2]).powi(2) > 9.0,
            };
            if moved {
                let chosen_locals = nearest_locals(&self.static_locals, eye);
                let chosen_regions = nearest_regions(&self.light_regions, eye);
                let locals_changed = self.local_slots.as_ref() != Some(&chosen_locals);
                let regions_changed = chosen_regions != self.region_slots;
                if let Some(l2) = &mut self.light2_data {
                    if locals_changed {
                        pack_locals(l2, &self.static_locals, &chosen_locals);
                    }
                    if regions_changed {
                        pack_regions(l2, &mut self.light_regions, &chosen_regions);
                        for slot in 0..SHADOW_REGION_SLOTS {
                            self.bridge.r.shadow.statics.regions[slot] = chosen_regions
                                .get(slot)
                                .map(|&i| &self.light_regions[i])
                                .filter(|r| r.shadow_dir.is_some())
                                .map(|r| r.volume());
                        }
                    }
                    if locals_changed || regions_changed {
                        self.bridge.r.core.set_light2(l2);
                    }
                }
                self.local_slots = Some(chosen_locals);
                self.region_slots = chosen_regions;
                self.local_pack_eye = Some(eye);
            }
        }
        let active_regional_shadow = if self.is_swbf2 && !self.light_regions.is_empty() {
            select_regional_shadow(&self.light_regions, [view.values[32], view.values[33], view.values[34]], shadow_slots)
        } else {
            None
        };
        let desired_shadow_slot = if self.shadows_enabled && self.shadows.is_some() {
            // The GL cache owns only its first four volumes. The modern
            // receiver publishes the packed light index in Sun::set_lights.
            active_regional_shadow.as_ref().map(|r| r.slot).filter(|&slot| slot < SHADOW_REGION_SLOTS)
        } else {
            None
        };
        if self.active_shadow_region != desired_shadow_slot {
            self.active_shadow_region = desired_shadow_slot;
            if let Some(l2) = &mut self.light2_data {
                l2[shader::LIGHT2_META + 2] = desired_shadow_slot.map_or(0.0, |s| (s + 1) as f64);
                self.bridge.r.core.set_light2(l2);
            }
        }
        active_regional_shadow
    }

    fn prepare_scenery_view(&mut self, view: &View) {
        // In the static scenery viewer, step world animations from the view's explicit time.
        // Live battles keep world animations out of the presentation clock and drive them
        // explicitly from the fixed 60 Hz simulation tick via `update_animations_sim`.
        if self.online.is_none() {
            if let Some(flock) = &self.static_content.bird_flock {
                flock.apply(&mut self.static_content.records, view.values[35]);
            }
            if !self.static_content.animations.is_empty() {
                self.static_content.update_animations(view.values[35]);
            }
            self.static_content.update_energy(&mut self.bridge, view.values[35]);
        }
        if self.static_content.portals.is_active() {
            let mut wide_proj = view.values[..16].try_into().unwrap_or([0.; 16]);
            let far = self.far_reach * self.distance_scale;
            wide_proj[10] = -(far + 0.3) / (far - 0.3);
            wide_proj[14] = -0.6 * far / (far - 0.3);
            let view_mat: [f64; 16] = view.values[16..32].try_into().unwrap();
            let wide_vp = bfe_render::math::mul(&wide_proj, &view_mat);
            let wide_frustum = bfe_render::math::Frustum::from_matrix(&wide_vp);
            self.static_content.portals.update(
                [view.values[32], view.values[33], view.values[34]],
                &wide_frustum,
                &wide_vp,
            );
        }
    }

    /// Reuse the same published game poses and HUD as an OpenGL battle.
    /// The wgpu map and actors have their own draw lists and do not submit a
    /// GL world pass. Neither predicted headset pose can affect simulation.
    pub(crate) fn prepare_modern(&mut self, view: &View, eyes: Option<&[View; 2]>) -> Result<(), String> {
        self.prepare_scenery_view(view);
        let region = self.prepare_light_regions(view, shader::MAX_LIGHT_REGIONS);
        if let Some(world) = &mut self.modern {
            world.anisotropy = self.anisotropy.clamp(1., 16.) as u16;
            world.options.bump = self.bump_mapping;
            world.options.terrain_detail = self.terrain_detail && !self.mod_own.ground;
            world.options.soft_particles = self.online.as_ref().is_some_and(|online| online.soft_particles());
            world.far_projection = Some([self.far_projection[10] as f32, self.far_projection[14] as f32]);
            let sun_casts = self.light2_data.as_ref().is_none_or(|lights| lights[shader::LIGHT2_TERRAIN_LIGHT + 1] > 0.5);
            let count = if self.shadows_enabled && (sun_casts || region.is_some()) { self.features[L::FEATURES_SHADOWS] as usize } else { 0 };
            world.set_shadow_views(eyes.filter(|_| count != 0), self.is_space);
            world.set_sun(view, count, self.shadow_size, region.as_ref(), self.light2_data.as_ref());
            world.place_scenery(
                &self.static_content, view, self.is_space.then_some(self.near_band),
                eyes.is_some(), self.floor_shadow.as_ref(), region.as_ref(),
            );
            world.set_foliage(view, eyes, self.canopies.as_ref());
            world.set_flare(view, self.sun.as_ref());
            world.set_traffic(view, self.flyers.as_mut(), self.far_reach * self.distance_scale);
            self.water_soldiers.clear();
            if let Some(online) = self.online.as_ref().filter(|_| self.water.is_some()) {
                online.soldiers_on_foot(&mut self.water_soldiers);
                if let Some(characters) = &self.characters {
                    characters.water_contacts(&mut self.water_soldiers);
                }
            }
            world.water_frame.publish(
                view, self.water.as_ref(), &self.water_soldiers,
                self.online.as_ref().map(|o| o.water_collision()),
            );
            world.set_storm(view, self.storm.as_mut(), world.water_frame.time());
            world.set_ocean(view, self.water.as_ref());
            world.set_post(self.bloom, self.bloom_downsize, self.soft_focus, self.blur_downsize, &self.bridge.r.post_chain.input);
            if let Some(online) = &mut self.online {
                online.publish_headset_weather(eyes, &mut self.resources, &mut self.bridge);
            }
            world.publish_effects(self.online.as_deref(), &self.bridge, view, if eyes.is_some() { [0; 2] } else { self.size })?;
        }
        let bridge = &mut *self.bridge;
        bridge.frame_begin_frame();
        bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        bridge.actors.fade = bridge.r.actor_fade;
        bridge.actors.set_views(eyes);
        bridge.actors.reflected = self.modern.as_ref()
            .and_then(|world| world.water_frame.reflected_eyes(view, eyes))
            .map(|views| views.map(|reflection| {
                use bfe_render::math::{mul, Frustum};
                let projection = reflection.values.first_chunk::<16>().unwrap();
                let inverse = reflection.values[16..].first_chunk::<16>().unwrap();
                Frustum::from_matrix(&mul(projection, inverse))
            }));
        bridge.actors.ship_projection = self.is_space.then_some([self.far_projection[10], self.far_projection[14]]);
        bridge.actors.ship_parts = 0..0;
        bridge.actors.asteroid_parts = 0..0;
        bridge.actors.shocks.begin();
        let (mut records, mut bones) = (0, 0);
        // Soldiers first, as in the near bank: buildings and craft filling
        // the bank must not leave a soldier undrawn.
        if let Some(characters) = &mut self.characters {
            (records, bones) = characters.append_visible(bridge, records, bones, eyes, self.online.as_ref().map(|o| &*o.arcs));
        }
        if let Some(online) = &mut self.online {
            (records, bones) = online.append_visible(bridge, records, bones, eyes);
        }
        if let Some(online) = &self.online {
            (records, bones) = online.append_asteroids(bridge, records, bones, self.shadows_enabled);
            crate::bench_trace::drawn(bridge, &view.values, 0, records, self.characters.as_ref());
        }
        let online = &self.online;
        let mut lamp_visible = |from, to| online.as_ref().is_none_or(|o| o.lamp_visible(from, to));
        let use_lamps = self.modern.as_mut().is_some_and(|world| {
            world.begin_lamps(&mut self.lamps, &self.lamp_worlds, &mut bridge.actors, &mut lamp_visible)
        });
        if use_lamps {
            self.lamps.instances(&mut bridge.r.core, records, false, &mut lamp_visible);
        }
        if self.shadows_enabled {
            if let Some(floor) = &self.floor_shadow {
                floor.apply_instances(&mut bridge.r.core, records);
            }
        }
        if self.shadows_enabled {
            let shadow_records = self.online.as_ref().map_or(records, |online| online.append_hidden_shadows(bridge, records, bones));
            bridge.actors.shadow_region = region.map(|light| light.volume);
            bridge.actors.pose_with_shadows(&bridge.r.core.input, &bridge.r.core.bones, records, shadow_records);
            bridge.actors.shadow_region = None;
        } else {
            bridge.actors.pose(&bridge.r.core.input, &bridge.r.core.bones, 0..records);
        }
        bridge.actors.reflected = None;
        bridge.actors.append_effects(&bridge.r.effects.input, &bridge.r.effects.data, &bridge.r.effects.matrices);
        if eyes.is_some() {
            if let Some(online) = self.online.as_deref_mut().filter(|o| o.first_person.enabled) {
                self.infantry.append_avatar(online, self.characters.as_mut(), bridge);
            }
        }
        if let Some(online) = &self.online {
            let (count, _) = (self.infantry.append)(&self.infantry, online, bridge);
            crate::bench_trace::drawn_arms(bridge, count);
            if use_lamps {
                self.lamps.instances(&mut bridge.r.core, count, true, &mut |from, to| online.lamp_visible(from, to));
            }
            bridge.actors.cockpit = self.infantry.cockpit_active(online);
            bridge.actors.append_view(&bridge.r.core.input, &bridge.r.core.bones, count, online.cameras.arms);
            bridge.actors.append_view_effects(&bridge.r.view.input, &bridge.r.effects.data, &bridge.r.effects.matrices);
        }
        bridge.actors.set_views(None);
        Ok(())
    }

    pub(crate) fn modern_canvas(&mut self, hud: bool) -> Result<(), String> {
        let bridge = &mut *self.bridge;
        let core = &mut bridge.r.core;
        core.begin_phase();
        let gl = &core.gl;
        // SAFETY: this scene owns a complete, current RGBA canvas. Clear
        // stale interface pixels before drawing the premultiplied HUD.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.canvas.framebuffer));
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.clear_color(0., 0., 0., 0.);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        if hud && self.online.is_some() {
            // GL may have missed several incremental updates while the HUD
            // was drawn directly on the modern surface.
            use bfe_render::hud::{IN_UPLOAD, QUADS};
            bridge.r.hud.input[IN_UPLOAD] = 0.;
            bridge.r.hud.input[IN_UPLOAD + 1] = (QUADS * 4) as f64;
            bridge.r.hud.draw(core);
        }
        core.end_phase().map(|_| ())
    }

    pub fn draw(&mut self, view: &View) -> Result<(), String> {
        self.draw_selected(view, Component::All)
    }
    /// Space in the current GL view after reserving the live draws that
    /// follow the static scenery. Mirrors do not publish hidden casters.
    fn static_record_limit(&self, shadows: bool) -> usize {
        let mut available = bfe_render::instances::MAX_RECORDS;
        if let Some(characters) = &self.characters {
            available = available.saturating_sub(characters.visible_budget(&self.bridge));
        }
        if let Some(online) = &self.online {
            if shadows {
                available = available.saturating_sub(online.hidden_shadow_budget().0);
            }
            available = available.saturating_sub(online.record_budget(&self.bridge, available));
        }
        available
    }

    fn draw_selected(&mut self, view: &View, component: Component) -> Result<(), String> {
        if self.gl_targets_deferred {
            self.activate_gl_targets()?;
        }
        if self.profile_start.is_none() && self.frame.is_some() && std::env::var_os("BFE_GRAPHICS_TRACE").is_some() {
            self.bridge.r.core.start_profile();
            self.profile_start=Some(std::time::Instant::now());
            self.profile_memory("battle start");
        }
        if !self.profile_rss_after && self.profile_start.is_some_and(|s|s.elapsed().as_secs()>=60) {
            self.profile_rss_after=true;self.profile_memory("after 60 seconds");
        }
        self.resolution_gpu_begin();
        let build_timer=self.bridge.r.core.profile.clock();
        use bfe_render::frame_plan::layout::{
            binding as b, facts as f, kind as k, meta as m, role as r, stats as t,
        };
        let mut frame_view = *view;
        let view = &mut frame_view;
        if !self.shadows_enabled { set(view, "shadowStrength", &[0.]); }
        set(view, "bump", &[self.bump_mapping as u8 as f64]);
        // The Enhanced terrain shade, but on ground a mod painted (`ModOwn`).
        set(view, "terrainShade", &[(self.terrain_detail && !self.mod_own.ground) as u8 as f64]);
        set(view, "resolution", &[self.render_size[0] as f64, self.render_size[1] as f64]);
        self.bridge.frame_begin_frame();
        // OpenGL publishes the near and distant banks separately. Cull
        // each against the active pass even after a modern frame.
        self.bridge.actors.ship_projection = None;
        self.bridge.r.frames.plan.facts.fill(0.);
        self.bridge.r.frames.plan.facts[f::MAIN] = 1.;
        if self.online.is_some(){self.bridge.r.frames.plan.facts[f::HUD_KINDS]=k::HUD as f64;}
        // Target rows are numeric facts, not a host-selected draw sequence.
        // Renderer::battle_frame owns binds, clears, composites and the tail.
        for role in [r::FAR, r::NEAR, r::IMAGE, r::TRANSPARENT, r::HUD0] {
            let row = &mut self.bridge.r.frames.bindings[role * b::LEN..(role + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = match (role, &self.frame) {
                (r::FAR, _) => self.far_target as f64,
                // The HUD draws on the canvas, where the post chain leaves
                // the frame bound.
                (r::HUD0, _) | (_, None) => -1.,
                (_, Some(frame)) => frame.target as f64,
            };
            row[b::SAMPLE] = -1.;
            let size = match role { r::HUD0 => self.size, r::FAR => far_extent(self.render_size, self.size, self.reduced_far_terrain), _ => self.render_size };
            row[b::WIDTH] = size[0] as f64;
            row[b::HEIGHT] = size[1] as f64;
            row[b::SCISSOR + 2] = size[0] as f64;
            row[b::SCISSOR + 3] = size[1] as f64;
            row[b::CLEAR..b::CLEAR + 4].copy_from_slice(&[0.04, 0.06, 0.09, 1.]);
            self.bridge.r.frames.meta[role * m::LEN + m::BOUND] = 1.;
        }
        // FountainWater.capture: the opaque scene's colour and depth, copied
        // for the basins' water before the first blend.
        if let Some((target, size)) = self.online.as_ref().and_then(|online| online.fountains.as_ref()).and_then(|f| f.scene_copy()) {
            let row = &mut self.bridge.r.frames.bindings[r::BASIN * b::LEN..(r::BASIN + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = f64::from(target);
            row[b::SAMPLE] = -1.;
            row[b::WIDTH] = f64::from(size[0]);
            row[b::HEIGHT] = f64::from(size[1]);
            row[b::SCISSOR + 2] = f64::from(size[0]);
            row[b::SCISSOR + 3] = f64::from(size[1]);
            self.bridge.r.frames.meta[r::BASIN * m::LEN + m::BOUND] = 1.;
            self.bridge.r.frames.plan.facts[f::FOUNTAIN_COPY] = 1.;
        }
        // ParticleDepth: with soft particles on, the frame plan copies the
        // opaque scene's depth into the depth target before the first blend.
        if self.temporal_motion.is_some()||self.online.as_ref().is_some_and(|online| online.soft_particles() || online.haze_drawn()) {
            let row = &mut self.bridge.r.frames.bindings[r::DEPTH * b::LEN..(r::DEPTH + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = self.depth_target as f64;
            row[b::SAMPLE] = -1.;
            let depth = particle_depth_extent(self.render_size, self.size);
            row[b::WIDTH] = depth[0] as f64;
            row[b::HEIGHT] = depth[1] as f64;
            self.bridge.r.frames.meta[r::DEPTH * m::LEN + m::BOUND] = 1.;
            self.bridge.r.frames.plan.facts[f::DEPTH_LATE] = 1.;
        }
        if let Some(frame) = &self.frame {
            use bfe_render::post_chain::layout::{facts as pf, resource as pr};
            view.values[frame.slots[0]] = frame.samples as f64;
            view.values[frame.slots[1]] = frame.far_samples as f64;
            // The scene can be smaller than the canvas; the final copy or
            // FXAA stretches it while HUD/page geometry stays full size.
            let (width, height) = (self.size[0] as f64, self.size[1] as f64);
            let fxaa = self.fxaa();
            let facts = &mut self.bridge.r.post_chain.input;
            facts[pf::MODE] = self.post_mode as f64;
            facts[pf::BLOOM] = self.bloom as u8 as f64;
            facts[pf::SOFT_FOCUS] = self.soft_focus as u8 as f64;
            facts[pf::AA] = fxaa as f64;
            facts[pf::INPUT_WIDTH] = self.render_size[0] as f64;
            facts[pf::INPUT_HEIGHT] = self.render_size[1] as f64;
            for at in [pf::OUTPUT_WIDTH, pf::CANVAS_WIDTH] {
                facts[at] = width;
                facts[at + 1] = height;
            }
            let scene = &mut facts[pf::RESOURCES + pr::SCENE * pr::STRIDE..][..pr::STRIDE];
            scene[pr::TEXTURE] = frame.texture as f64;
            scene[pr::WIDTH] = self.render_size[0] as f64;
            scene[pr::HEIGHT] = self.render_size[1] as f64;
            facts[pf::PROJECTION..pf::PROJECTION+16].copy_from_slice(&view.values[..16]);facts[pf::VIEW..pf::VIEW+16].copy_from_slice(&view.values[16..32]);
            let mut world=Matrix4::default();world.elements.copy_from_slice(&view.values[16..32]);world.invert();facts[pf::WORLD..pf::WORLD+16].copy_from_slice(&world.elements);
            facts[pf::RESOURCES+pr::DEPTH*pr::STRIDE+pr::TEXTURE]=self.depth_texture as f64;
            self.bridge.post_chain_begin_frame();
            if self.temporal_motion.is_some(){use bfe_render::post_chain::layout::state as ps;
                view.values[8]-=self.bridge.r.post_chain.state[ps::SHIFT];view.values[9]-=self.bridge.r.post_chain.state[ps::SHIFT+1];
                self.bridge.r.frames.plan.facts[f::TEMPORAL]=1.;
            }
        }
        self.prepare_scenery_view(view);
        let canopy_timer = self.bridge.r.core.profile.clock();
        if let Some(canopies)=&self.canopies{canopies.frame(&mut self.bridge,&mut self.resources,view,self.shadows_enabled)?;}
        self.bridge.r.core.profile.cpu("canopy preparation", canopy_timer);
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        let static_timer = self.bridge.r.core.profile.clock();
        crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &view.values, true);
        if let Some(sun) = &self.sun {
            if matches!(component, Component::All | Component::Sky) {
                sun.frame(&mut self.bridge, view.sun_direction());
            } else {
                sun.hide(&mut self.bridge.r.far.input);
            }
        }
        if matches!(component, Component::All | Component::Sky) {
            let far = self.far_reach * self.distance_scale;
            if let Some(flyers) = &mut self.flyers {
                if flyers.frame(&mut self.bridge, view, far) {
                    let probe = flyers.probe;
                    crate::water_host::WaterHost::camera(&mut self.bridge, &view.values, far, false, 0., [0.;2], 0.);
                    self.sky_probe(view, probe);
                }
            }
        } else if let Some(flyers) = &self.flyers { flyers.hide(&mut self.bridge.r.far.input); }
        self.lamps.begin();
        if matches!(component, Component::All | Component::Water) { self.water_frame(view)?; }
        self.bridge.r.core.profile.cpu("sky and water preparation", static_timer);
        if matches!(component, Component::All | Component::Sky) {
            // Far terrain shares the displayed lens. Its separate clipping
            // planes cannot replace a mounted or scoped camera's field of view.
            // An isolated sky capture retains these far clipping planes too.
            let mut projection = self.far_projection;
            projection[0] = view.values[0];
            projection[5] = view.values[5];
            self.bridge.r.core.input[..16].copy_from_slice(&projection);
        }
        for id in &self.near_world_ids {
            self.bridge
                .r
                .world
                .world_shown(*id, component == Component::All);
        }
        for sky in &self.static_content.skies {
            self.bridge.r.far.input[sky.slot] =
                if matches!(component, Component::All | Component::Sky) && !self.storm.as_ref().is_some_and(|storm| storm.enabled) {
                    1.
                } else {
                    0.
                };
        }
        for slot in &self.far_world_slots {
            self.bridge.r.far.input[*slot + 1] = self.reduced_far_terrain as u8 as f64;
            self.bridge.r.far.input[*slot] = if component == Component::All { 1. } else { 0. };
        }
        self.bridge.r.far.input[bfe_render::far::FAR_CLEAR..bfe_render::far::FAR_CLEAR + 4]
            .copy_from_slice(&[0.04, 0.06, 0.09, 1.]);
        self.bridge.r.far.input[bfe_render::far::FAR_DRAW] = 1.;
        if self.is_space && matches!(component, Component::All | Component::Props) {
            // The far band holds every ship part reaching past where the near
            // scene starts to fade, so nothing thins out to an empty sky.
            let live = self.online.as_ref().filter(|_| component == Component::All)
                .map_or(0, |online| online.ship_record_budget(&self.bridge, bfe_render::instances::MAX_RECORDS) + online.combat.debris.drifting_budget());
            let mut far_records = self.static_content.select_range(
                &mut self.bridge,
                bfe_render::instances::MAX_RECORDS.saturating_sub(live),
                (self.near_band[0] - 30.).max(0.),
                f64::INFINITY,
                false,
                self.static_content.portals.is_active(),
            );
            let mut far_bones = self.bridge.r.core.input[bfe_render::instances::IN_RECORDS..]
                .chunks_exact(bfe_render::instances::REC_STRIDE)
                .take(far_records)
                .map(|row| (row[bfe_render::instances::REC_BONE_AT] + row[bfe_render::instances::REC_BONES]) as usize)
                .max()
                .unwrap_or(0);
            // The ship sections, bridges, frigates and guns the mission can destroy are
            // live buildings: they get their far copy too, so a hull the near scene
            // fades out stays solid behind it.
            if component == Component::All {
                if let Some(online) = &mut self.online {
                    (far_records, far_bones) = online.append_ship_parts(&mut self.bridge, far_records, far_bones);
                }
            }
            self.publish(r::FAR, k::FAR, far_records, far_bones, 0);
        } else {
            self.publish(r::FAR, k::FAR, 0, 0, 0);
        }
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        let cull_timer=self.bridge.r.core.profile.clock();
        let mut records = if matches!(component, Component::All | Component::Props) {
            let limit = if component == Component::All {
                self.static_record_limit(self.shadows_enabled)
            } else {
                bfe_render::instances::MAX_RECORDS
            };
            if self.is_space {
                // Every ship part the near scene reaches, so a hull hides the
                // craft and shots behind it.
                self.static_content.select_range(
                    &mut self.bridge,
                    limit,
                    0.,
                    self.near_band[1],
                    true,
                    self.static_content.portals.is_active(),
                )
            } else {
                self.static_content.select_limit(&mut self.bridge, limit)
            }
        } else {
            0
        };
        self.bridge.r.core.profile.cpu("static instance selection",cull_timer);
        let append_timer=self.bridge.r.core.profile.clock();
        if matches!(component, Component::All | Component::Foliage) {
            self.prepare_foliage(view);
        } else {
            self.bridge.foliage_clear_frame();
        }
        let mut bones = self.bridge.r.core.input[bfe_render::instances::IN_RECORDS..]
            .chunks_exact(bfe_render::instances::REC_STRIDE)
            .take(records)
            .map(|row| {
                (row[bfe_render::instances::REC_BONE_AT] + row[bfe_render::instances::REC_BONES])
                    as usize
            })
            .max()
            .unwrap_or(0);
        if component == Component::All {
            let first = records;
            // Soldiers claim the shared record bank before buildings,
            // turrets and the fighter fleet: the bank's order does not set
            // draw order (the renderer packs and sorts it), and a frame
            // whose live buildings and craft overflow the bank must never
            // leave a soldier, the player's own included, undrawn.
            let characters_timer = self.bridge.r.core.profile.clock();
            if let Some(c) = &mut self.characters {
                (records, bones) = c.append(&mut self.bridge, records, bones, self.online.as_ref().map(|o| &*o.arcs));
            }
            self.bridge.r.core.profile.cpu("character instance append", characters_timer);
            let online_timer = self.bridge.r.core.profile.clock();
            if let Some(online) = &mut self.online {
                (records, bones) = online.append(&mut self.bridge, records, bones);
            }
            self.bridge.r.core.profile.cpu("replica instance append", online_timer);
            if let Some(online) = &self.online {
                (records, bones) = online.append_asteroids(&mut self.bridge, records, bones, self.shadows_enabled);
                crate::bench_trace::drawn(&self.bridge, &view.values, first, records, self.characters.as_ref());
            }
        }
        self.bridge.r.core.profile.cpu("actor instance append",append_timer);
        let lamp_timer = self.bridge.r.core.profile.clock();
        let online=&self.online;
        self.lamps.instances(&mut self.bridge.r.core,records,false,&mut |from,to|online.as_ref().is_none_or(|online|online.lamp_visible(from,to)));
        if self.shadows_enabled {
            if let Some(floor) = &self.floor_shadow {
                floor.apply_instances(&mut self.bridge.r.core, records);
            }
        }
        if !self.lamp_worlds.is_empty(){let values=self.lamps.select(crate::lamps::WORLD_KEY,[0.;3],&mut |from,to|online.as_ref().is_none_or(|online|online.lamp_visible(from,to)));for &id in &self.lamp_worlds{self.bridge.world_lamps(id,&values);}}
        self.bridge.r.core.profile.cpu("lamp selection", lamp_timer);
        let motion_timer = self.bridge.r.core.profile.clock();
        if let Some(native)=&mut self.temporal_motion{
            use bfe_render::{motion as M,post_chain::layout::{facts as pf,resource as pr,state as ps}};
            let motion=&mut self.bridge.r.motion;let f=&self.bridge.r.post_chain.input;let state=&self.bridge.r.post_chain.state;
            motion.input[M::IN_PROJECTION..M::IN_PROJECTION+16].copy_from_slice(&view.values[..16]);motion.input[M::IN_VIEW..M::IN_VIEW+16].copy_from_slice(&view.values[16..32]);
            motion.input[M::IN_VIEW_VIEW..M::IN_VIEW_VIEW+16].copy_from_slice(&view.values[16..32]);
            motion.input[M::IN_CURRENT..M::IN_CURRENT+16].copy_from_slice(&state[ps::CURRENT..ps::CURRENT+16]);motion.input[M::IN_PREVIOUS..M::IN_PREVIOUS+16].copy_from_slice(&state[ps::PREVIOUS..ps::PREVIOUS+16]);
            motion.input[M::IN_TARGET]=f[pf::RESOURCES+pr::VELOCITY*pr::STRIDE+pr::TEXTURE];motion.input[M::IN_SIZE..M::IN_SIZE+2].copy_from_slice(&self.render_size.map(|v|v as f64));motion.input[M::IN_DEPTH]=self.depth_texture as f64;motion.input[M::IN_CLEAR]=1.;
            let dropped_motion = native.prepare(&self.bridge.r.core,motion,records,state[ps::VALID]!=0.);
            if dropped_motion > 0 {
                self.bridge.r.instances.overflow.note_motion_drop(dropped_motion);
            }
        }
        self.bridge.r.core.profile.cpu("motion preparation", motion_timer);
        let shadow_timer=self.bridge.r.core.profile.clock();
        let active_regional_shadow = self.prepare_light_regions(view, SHADOW_REGION_SLOTS);
        if self.shadows_enabled { if let Some(shadows) = &mut self.shadows {
            let shadow_records = self.online.as_ref().map_or(records, |online| {
                online.append_hidden_shadows(&mut self.bridge, records, bones)
            });
            shadows.publish(&mut self.bridge, view, shadow_records, active_regional_shadow.as_ref())?;
        }}
        self.bridge.r.core.profile.cpu("shadow preparation",shadow_timer);
        let packet_timer = self.bridge.r.core.profile.clock();
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        self.publish_near(records, bones);
        self.bridge.r.post.input[..bfe_render::post::STEP].copy_from_slice(&self.image_step);
        self.bridge.r.post.states[..bfe_render::post::STATE].copy_from_slice(&self.image_state);
        self.publish(r::IMAGE, k::SCREEN, 0, 0, 1);
        if let Some(online)=&self.online{self.bridge.r.frames.meta[r::TRANSPARENT*m::LEN+m::FX_WORDS]=online.combat.particles.words as f64;}
        self.publish(r::TRANSPARENT, k::TRANSPARENT, records, bones, 0);
        if component == Component::All {
            if let Some(online) = &mut self.online {
                online.hulls.draw_tethers(&view.values, &mut self.bridge)?;
            }
        }
        if let Some(online)=&self.online{let (view_records,view_bones)=(self.infantry.append)(&self.infantry,online,&mut self.bridge);if component==Component::All{crate::bench_trace::drawn_arms(&self.bridge,view_records);}if view_records!=0{
                // Graphics.render gives the view camera the drawn camera's own
                // field of view and aspect each frame (far 10), so the
                // arms narrow with the first-person lens instead of keeping 60 degrees.
                // The player's on-foot field of view widens the scene only: the arms
                // keep the class's own angle unless the player chose to scale them too.
                // A drawn whole view brings the near plane to the eye (`Arms::whole`).
                let mut projection = Matrix4::default();
                let arms = online.cameras.arms;
                let near = arms.near();
                let top = near / (view.values[5] * arms.scale);
                let right = near / (view.values[0] * arms.scale);
                if self.infantry.cockpit_active(online) {
                    // Hull windows and wings can extend well beyond the arms' far plane.
                    projection.elements.copy_from_slice(&view.values[..16]);
                } else {
                    projection.make_perspective(-right, right, top, -top, near, 10., CoordinateSystem::WebGL);
                    projection.elements[8]=view.values[8];projection.elements[9]=view.values[9];
                }
                let source=&self.online;self.lamps.instances(&mut self.bridge.r.core,view_records,true,&mut |from,to|source.as_ref().is_none_or(|online|online.lamp_visible(from,to)));
                if let Some(native)=&mut self.temporal_motion{use bfe_render::motion as M;self.bridge.r.motion.input[M::IN_VIEW_PROJECTION..M::IN_VIEW_PROJECTION+16].copy_from_slice(&projection.elements);let dropped_view_motion = native.view(&self.bridge.r.core,&mut self.bridge.r.motion,view_records);if dropped_view_motion > 0 { self.bridge.r.instances.overflow.note_motion_drop(dropped_view_motion); }}
                self.bridge.r.core.input[..16].copy_from_slice(&projection.elements);self.bridge.r.frames.plan.facts[f::VIEW_SHOWN]=1.;
                // The view scene packs its own lights: only the copies syncViewLights makes.
                if let Some(online)=&self.online{let l=&online.lights;let n=l.view_count;self.bridge.r.core.input[shader::FRAME_LIGHT_COUNT]=n as f64;self.bridge.r.core.input[shader::FRAME_LIGHTS..shader::FRAME_LIGHTS+n*8].copy_from_slice(&l.view_packed[..n*8]);}self.publish(r::VIEW,k::VIEW,view_records,view_bones,0);}}
        if let Some(native)=&self.temporal_motion{let count=native.count;self.publish(r::MOTION,k::MOTION,count,0,0);}
        if self.online.is_some(){self.publish(r::HUD0,k::HUD,0,0,0);}
        self.water_screens(component);
        self.bridge.r.core.profile.cpu("frame packet publication", packet_timer);
        self.bridge.r.core.profile.cpu("draw list building",build_timer);
        let submit_timer=self.bridge.r.core.profile.clock();
        let gpu_frame = self.bridge.r.core.profile.begin_frame(&self.bridge.r.core.gl);
        let success = self.bridge.battle_frame(&mut self.resources);
        self.bridge.r.core.profile.end(&self.bridge.r.core.gl, "GPU frame", gpu_frame);
        if let Some(native)=&mut self.temporal_motion{native.complete(success);}
        self.bridge.r.core.profile.cpu("GL submit",submit_timer);
        self.bridge.r.core.profile.frame(&self.bridge.r.core.gl);
        if !success {
            return Err(self
                .bridge
                .frame_error_frame()
                .unwrap_or("native map frame failed".into()));
        }
        self.drawn_direct = self.direct;
        self.draws += self
            .bridge
            .r
            .frames
            .stats
            .chunks_exact(t::LEN)
            .map(|row| row[t::PASS_DRAWS..].iter().sum::<f64>() as u64)
            .sum::<u64>();
        if self.bridge.r.instances.overflow.finish_frame() {
            let o = &self.bridge.r.instances.overflow;
            eprintln!(
                "instance bank overflow (frame drops={}, interval peak={}, overflow frames={}): dropped rec={} row={} blend={} bone={} skin={} motion={} (peaks rec={}/{} row={}/{} blend={}/{} bone={}/{})",
                o.frame_drops,
                o.last_report_peak_drops,
                o.overflow_frames,
                o.dropped_records,
                o.dropped_rows,
                o.dropped_blended,
                o.dropped_bones,
                o.dropped_caster_skins,
                o.dropped_motion,
                o.peak_records,
                bfe_render::instances::MAX_RECORDS,
                o.peak_rows,
                self.bridge.r.instances.row_capacity(),
                o.peak_blended,
                bfe_render::instances::MAX_BLENDED,
                o.peak_bones,
                self.bridge.r.instances.bone_capacity(),
            );
        }
        Ok(())
    }
    // Water.update and Water.reflect for this frame: the host's rows and
    // facts, then the mirrored far scene when the water asks for a new image.
    fn water_frame(&mut self, view: &mut View) -> Result<(), String> {
        use bfe_render::frame_plan::layout::{binding as b, facts as f, kind as k, meta as m, role as r};
        let Some(host) = self.water.as_mut() else {
            return Ok(());
        };
        let clock = view.values[shader::FRAME_OFFSETS[shader::FRAME_MEMBERS.iter().position(|(n, _)| *n == "time").unwrap_or(0)]];
        // The frame step is the elapsed battle time, as the client's frame
        // delta was: capped where the client capped it.
        let dt = if self.water_time.is_nan() { 0. } else { (clock - self.water_time).clamp(0., 8. / 60.) };
        self.water_time = clock;
        // Without a battle nothing else builds the effect list.
        if self.online.is_none() {
            self.bridge.r.effects.input[bfe_render::effects::IN_DRAWS] = 0.;
        }
        let light = self.storm.as_mut().and_then(|storm| storm.frame(&mut self.bridge, view, host.time() + dt));
        host.storm_light(light);
        if let Some(online) = &self.online {
            let mut soldiers = std::mem::take(&mut self.water_soldiers);
            online.soldiers_on_foot(&mut soldiers);
            host.soldiers(dt, &soldiers);
            self.water_soldiers = soldiers;
        }
        host.frame(&mut self.bridge, &mut self.resources, &view.values, dt, self.water_data, self.online.as_ref().map(|online| online.water_collision()))?;
        if host.plan.probe {
            if let Some(probe) = host.ocean().and_then(|o| o.probe) { self.sky_probe(view, probe); }
        }
        let Some(host) = self.water.as_mut() else {
            return Ok(());
        };
        let facts = &mut self.bridge.r.frames.plan.facts;
        if let Some(target) = host.plan.surface {
            // The scene copy: the near view's colour and depth before the
            // first pass that reads them (the surface binding's target).
            facts[f::SURFACE_COPY] = f64::from(host.plan.copy);
            let row = &mut self.bridge.r.frames.bindings[r::SURFACE * b::LEN..(r::SURFACE + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = f64::from(target);
            row[b::SAMPLE] = -1.;
            row[b::WIDTH] = f64::from(self.render_size[0]);
            row[b::HEIGHT] = f64::from(self.render_size[1]);
            row[b::SCISSOR + 2] = f64::from(self.render_size[0]);
            row[b::SCISSOR + 3] = f64::from(self.render_size[1]);
            self.bridge.r.frames.meta[r::SURFACE * m::LEN + m::BOUND] = 1.;
        }
        if !host.plan.mirror {
            return Ok(());
        }
        // The reflected far scene (BattleFrame.mirror): the sky layers first,
        // through the plain projection, then the rest of the far scene over
        // it through the one clipped at the surface, into the mirror's target.
        let (target, size, near) = (host.plan.target, host.plan.size, host.plan.near);
        let (plain, clipped) = (std::mem::take(&mut host.plan.plain), std::mem::take(&mut host.plan.clipped));
        let hidden = host.hide_far(&mut self.bridge.r.far.input);
        let sky = !self.static_content.skies.is_empty();
        self.bridge.r.frames.plan.facts[f::MIRROR_SKY] = f64::from(sky);
        for role in [r::MIRROR0_SKY, r::MIRROR0_FAR] {
            let row = &mut self.bridge.r.frames.bindings[role * b::LEN..(role + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = f64::from(target);
            row[b::SAMPLE] = -1.;
            row[b::WIDTH] = f64::from(size[0]);
            row[b::HEIGHT] = f64::from(size[1]);
            row[b::SCISSOR + 2] = f64::from(size[0]);
            row[b::SCISSOR + 3] = f64::from(size[1]);
            self.bridge.r.frames.meta[role * m::LEN + m::BOUND] = 1.;
        }
        self.bridge.r.far.input[bfe_render::far::FAR_DRAW] = 1.;
        if sky {
            for layer in &self.static_content.skies {
                self.bridge.r.far.input[layer.slot] = 1.;
            }
            for &at in &self.far_world_slots {
                self.bridge.r.far.input[at] = 0.;
            }
            crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &plain, false);
            self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&plain);
            self.publish(r::MIRROR0_SKY, k::FAR, 0, 0, 0);
            for layer in &self.static_content.skies {
                self.bridge.r.far.input[layer.slot] = 0.;
            }
        }
        for &at in &self.far_world_slots {
            self.bridge.r.far.input[at] = 1.;
        }
        crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &clipped, false);
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&clipped);
        self.publish(r::MIRROR0_FAR, k::FAR, 0, 0, 0);
        if let Some((target, texture)) = near { self.water_mirror_near(&clipped, size, target, texture); }
        // The main view again.
        for layer in &self.static_content.skies {
            self.bridge.r.far.input[layer.slot] = 1.;
        }
        crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &view.values, true);
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        if let Some(host) = self.water.as_mut() {
            host.show_far(&mut self.bridge.r.far.input, hidden);
            host.plan.plain = plain;
            host.plan.clipped = clipped;
        }
        Ok(())
    }
    // Ultra's second reflected scene uses full-detail architecture and live
    // bodies. Its separate far image supplies the background and fade reads.
    fn water_mirror_near(&mut self, clipped: &[f64], size: [i32; 2], target: u32, texture: u32) {
        use bfe_render::{effects as fx, instances as i, post,
            frame_plan::layout::{binding as b, kind as k, meta as m, role as r}};
        let mut view = View { values: clipped.try_into().expect("mirror frame block") };
        set(&mut view, "resolution", &[size[0] as f64, size[1] as f64]);
        let soft = self.bridge.r.effects.input[fx::IN_SOFT];
        self.bridge.r.effects.input[fx::IN_SOFT] = 0.;
        set(&mut view, "aaSamples", &[0.]);
        set(&mut view, "farAaSamples", &[0.]);
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        self.bridge.set_far_map(texture);
        let count = self.bridge.r.effects.input[fx::IN_DRAWS] as usize;
        self.bridge.r.effects.input[fx::IN_DRAWS] = self.water.as_ref().map_or(count, |host| host.draws_before_water(count)) as f64;
        let limit = self.static_record_limit(false);
        let mut records = self.static_content.select_limit(&mut self.bridge, limit);
        let mut bones = self.bridge.r.core.input[i::IN_RECORDS..].chunks_exact(i::REC_STRIDE).take(records)
            .map(|row| (row[i::REC_BONE_AT] + row[i::REC_BONES]) as usize).max().unwrap_or(0);
        if let Some(c)=&mut self.characters{(records,bones)=c.append(&mut self.bridge,records,bones,self.online.as_ref().map(|o| &*o.arcs));}
        if let Some(online) = &mut self.online { (records, bones) = online.append(&mut self.bridge, records, bones); }
        if let Some(online) = &self.online {
            (records, bones) = online.append_asteroids(&mut self.bridge, records, bones, false);
        }
        let online = &self.online;
        self.lamps.instances(&mut self.bridge.r.core, records, false,
            &mut |from, to| online.as_ref().is_none_or(|online| online.lamp_visible(from, to)));
        self.prepare_foliage(&view);
        for role in [r::MIRROR0_NEAR, r::MIRROR0_IMAGE, r::MIRROR0_TRANSPARENT] {
            let row = &mut self.bridge.r.frames.bindings[role * b::LEN..][..b::LEN];
            row.fill(0.);
            row[b::TARGET] = target as f64;
            row[b::SAMPLE] = -1.;
            row[b::WIDTH] = size[0] as f64;
            row[b::HEIGHT] = size[1] as f64;
            row[b::SCISSOR + 2] = size[0] as f64;
            row[b::SCISSOR + 3] = size[1] as f64;
            self.bridge.r.frames.meta[role * m::LEN + m::BOUND] = 1.;
        }
        self.publish(r::MIRROR0_NEAR, k::SCENE, records, bones, 0);
        let mut image = self.image_step;
        image[post::STEP_WIDTH] = size[0] as f64;
        image[post::STEP_HEIGHT] = size[1] as f64;
        image[post::STEP_FIRST + 2] = texture as f64;
        self.bridge.r.post.input[..post::STEP].copy_from_slice(&image);
        self.bridge.r.post.states[..post::STATE].copy_from_slice(&self.image_state);
        self.publish(r::MIRROR0_IMAGE, k::SCREEN, 0, 0, 1);
        if let Some(online) = &self.online {
            self.bridge.r.frames.meta[r::MIRROR0_TRANSPARENT * m::LEN + m::FX_WORDS] = online.combat.particles.words as f64;
        }
        self.publish(r::MIRROR0_TRANSPARENT, k::TRANSPARENT, records, bones, 0);
        self.bridge.r.effects.input[fx::IN_DRAWS] = count as f64;
        self.bridge.r.effects.input[fx::IN_SOFT] = soft;
        self.bridge.set_far_map(self.image_step[post::STEP_FIRST + 2] as u32);
    }
    // SkyProbe.update's capture: the map's sky in the six faces of a cube
    // around the eye, drawn as the far scene draws it, which an Enhanced sea
    // reflects. The plan decides when one is due.
    fn sky_probe(&mut self, view: &View, probe: crate::ocean_host::Probe) {
        use bfe_render::{
            cameras::layout as cl,
            frame_plan::layout::{binding as b, kind as k, meta as m, role as r},
        };
        let (target, sample, size) = (probe.target, probe.sample, probe.size);
        self.bridge.camera_probe_frame(0);
        // The sky alone: no far scenery, no water.
        if let Some(host) = &self.water { host.hide_all_far(&mut self.bridge.r.far.input); }
        if let Some(flyers) = &self.flyers { flyers.hide(&mut self.bridge.r.far.input); }
        let mut block = [0.; shader::FRAME_FLOATS];
        for &at in &self.far_world_slots {
            self.bridge.r.far.input[at] = 0.;
        }
        for layer in &self.static_content.skies {
            self.bridge.r.far.input[layer.slot] = 1.;
        }
        self.bridge.r.far.input[bfe_render::far::FAR_CLEAR..bfe_render::far::FAR_CLEAR + 4].copy_from_slice(&[0.04, 0.06, 0.09, 1.]);
        self.bridge.r.far.input[bfe_render::far::FAR_DRAW] = 1.;
        for face in 0..6 {
            let role = r::PROBE0 + face;
            let row = &mut self.bridge.r.frames.bindings[role * b::LEN..(role + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = f64::from(target);
            row[b::FACE] = face as f64;
            row[b::SAMPLE] = f64::from(sample);
            row[b::WIDTH] = f64::from(size);
            row[b::HEIGHT] = f64::from(size);
            row[b::SCISSOR + 2] = f64::from(size);
            row[b::SCISSOR + 3] = f64::from(size);
            self.bridge.r.frames.meta[role * m::LEN + m::BOUND] = 1.;
            // The face's camera, from the camera owner's probe views.
            let at = (cl::role::PROBE0 + face) * cl::camera::LEN;
            let camera = &self.bridge.r.cameras.output[at..at + cl::camera::LEN];
            block.copy_from_slice(&view.values);
            block[0..16].copy_from_slice(&camera[cl::camera::PROJECTION..cl::camera::PROJECTION + 16]);
            block[16..32].copy_from_slice(&camera[cl::camera::INVERSE..cl::camera::INVERSE + 16]);
            // A cube face keeps its local position at zero: the eye is the
            // translation of its world matrix.
            block[32..35].copy_from_slice(&camera[cl::camera::WORLD + 12..cl::camera::WORLD + 15]);
            crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &block, true);
            self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&block);
            self.publish(role, k::FAR, 0, 0, 0);
        }
        // The main view again: its own far scene sets the far input anew.
        for &at in &self.far_world_slots {
            self.bridge.r.far.input[at] = 1.;
        }
        crate::static_scene::place_skies(&self.static_content, &mut self.bridge, &view.values, true);
        self.bridge.r.core.input[..shader::FRAME_FLOATS].copy_from_slice(&view.values);
        if let Some(flyers) = &mut self.flyers { flyers.place(&mut self.bridge, view, self.far_reach*self.distance_scale, 0.); }
    }
    // The near phase's packet. The sea's near surface is a far-pass item the
    // near phase draws (FarPass.drawNear), so that packet shows it alone.
    fn publish_near(&mut self, records: usize, bones: usize) {
        use bfe_render::frame_plan::layout::{kind as k, role as r};
        let sea = self.water.as_ref().and_then(|host| host.plan.sea.map(|slot| (host, slot)));
        let Some((host, slot)) = sea else {
            self.publish(r::NEAR, k::SCENE, records, bones, 0);
            return;
        };
        let far = &mut self.bridge.r.far.input;
        for layer in &self.static_content.skies {
            far[layer.slot] = 0.;
        }
        for &at in &self.far_world_slots {
            far[at] = 0.;
        }
        host.hide_all_far(far);
        if let Some(storm) = &self.storm { storm.hide(far); }
        if let Some(flyers) = &self.flyers { flyers.hide(far); }
        far[slot] = 1.;
        far[bfe_render::far::FAR_NEAR] = 1.;
        // The sea draws over what the phase drew: the far pass would clear it.
        far[bfe_render::far::FAR_KEEP] = 1.;
        self.publish(r::NEAR, k::SCENE, records, bones, 0);
        let far = &mut self.bridge.r.far.input;
        far[bfe_render::far::FAR_NEAR] = 0.;
        far[bfe_render::far::FAR_KEEP] = 0.;
        far[slot] = 0.;
    }
    // Water.drawUnderwater and the Enhanced underwater fog: screen packets
    // the frame plan draws after the post chain and after the transparent
    // list, when the eye is under the surface.
    fn water_screens(&mut self, component: Component) {
        use bfe_render::frame_plan::layout::{binding as b, kind as k, meta as m, role as r};
        let host = self.water.as_ref().filter(|_| matches!(component, Component::All | Component::Water));
        let tint = host.filter(|h| h.plan.underwater).map(|h| h.surface_source().4);
        let folded = self.bridge.r.post_chain.fold_underwater_tint(tint);
        let Some(host) = host else { return };
        let (underwater, fog, time) = (host.plan.underwater && !folded, host.plan.fog, host.time());
        for (role, active, with_fog) in [(r::UNDERWATER, underwater, false), (r::FOG, fog, true)] {
            if !active {
                continue;
            }
            self.water.as_ref().map(|host| host.screen(&mut self.bridge, with_fog, time));
            let row = &mut self.bridge.r.frames.bindings[role * b::LEN..(role + 1) * b::LEN];
            row.fill(0.);
            row[b::TARGET] = if with_fog { self.frame.as_ref().map_or(-1., |frame| f64::from(frame.target)) } else { -1. };
            row[b::SAMPLE] = -1.;
            let size = if with_fog { self.render_size } else { self.size };
            row[b::WIDTH] = f64::from(size[0]);
            row[b::HEIGHT] = f64::from(size[1]);
            row[b::SCISSOR + 2] = f64::from(size[0]);
            row[b::SCISSOR + 3] = f64::from(size[1]);
            self.bridge.r.frames.meta[role * m::LEN + m::BOUND] = 1.;
            self.bridge.r.post.input[bfe_render::post::STEP_WIDTH] = size[0] as f64;
            self.bridge.r.post.input[bfe_render::post::STEP_HEIGHT] = size[1] as f64;
            self.publish(role, k::SCREEN, 0, 0, 1);
        }
    }
    fn publish(&mut self, role: usize, kind: usize, records: usize, bones: usize, steps: usize) {
        use bfe_render::frame_plan::layout::meta as m;
        let row = &mut self.bridge.r.frames.meta[role * m::LEN..(role + 1) * m::LEN];
        row[m::KIND] = kind as f64;
        row[m::RECORDS] = records as f64;
        row[m::BONES] = bones as f64;
        row[m::STEPS] = steps as f64;
        // FrameBank clips a full packet and retains its fault marker, just
        // as the client producer does. Capacity never terminates the window.
        self.bridge.frame_publish_frame(role as u32);
    }
    fn prepare_foliage(&mut self, view: &View) {
        let input = &mut self.bridge.r.foliage.input;
        input[bfe_render::foliage::IN_PROJECTION..bfe_render::foliage::IN_PROJECTION + 16]
            .copy_from_slice(&view.values[..16]);
        input[bfe_render::foliage::IN_VIEW..bfe_render::foliage::IN_VIEW + 16]
            .copy_from_slice(&view.values[16..32]);
        let mut world = Matrix4::default();
        world.elements.copy_from_slice(&view.values[16..32]);
        world.invert();
        input[bfe_render::foliage::IN_WORLD..bfe_render::foliage::IN_WORLD + 16]
            .copy_from_slice(&world.elements);
        input[bfe_render::foliage::IN_EYE..bfe_render::foliage::IN_EYE + 3]
            .copy_from_slice(&view.values[32..35]);
        input[bfe_render::foliage::IN_END] = view.values[bfe_render::cameras::layout::shader_frame::FADE + 1];
        input[bfe_render::foliage::IN_TIME] = view.values[35];
        self.bridge.foliage_frame();
    }
    /// Draw the sharp deployment figure, then add only the light its held blades
    /// scatter. The battle image is already on the canvas. Its resolved scene
    /// target and bloom targets are free until the next world frame.
    pub(crate) fn draw_deployment_figure(&mut self, blades: std::ops::Range<usize>, locked: bool) -> Result<(), String> {
        use bfe_render::{interface_resource_layout::{look, raw}, interface_scene::layout as row, post};
        let renderer = &mut self.bridge.r;
        renderer.core.state.reset();
        let frame = self.frame.as_ref().filter(|f| f.wide && self.bloom);
        if locked {
            // Keep each part's geometry and alpha mask, including the equipment and cloth.
            for record in renderer.interface.input[..blades.start * row::STRIDE].chunks_exact_mut(row::STRIDE) {
                for field in [look::COLOR, look::RIM, look::CUT_GLOW] {
                    let at = row::VALUES + raw::LOOK + field;
                    record[at..at + 3].fill(0.);
                }
            }
            renderer.interface.draw(&mut renderer.core, blades.start);
            return Ok(());
        }
        let total = blades.end;
        let mask_end = total + blades.len();
        let Some(frame) = frame.filter(|_| !blades.is_empty() && mask_end <= row::MAX_DRAWS) else {
            renderer.interface.draw(&mut renderer.core, total);
            return Ok(());
        };
        // Publication expands each raw descriptor in place. Retain a copy of the
        // blade records so the HDR bloom pass reads the exact same shared emissive
        // blade and halo strips drawn onto the stage canvas.
        let input = &mut renderer.interface.input;
        input.copy_within(blades.start * row::STRIDE..total * row::STRIDE, total * row::STRIDE);
        renderer.interface.draw(&mut renderer.core, total);
        let [w, h] = self.render_size;
        self.resources.bind(frame.target as i32, 0, 0, 0, 0, w, h, 0, 0, w, h, false)?;
        post::clear(&mut renderer.core, &[0.; 4]);
        renderer.interface.draw_with_color_from(&mut renderer.core, mask_end, total);
        self.resources.resolve(frame.target)?;
        let [w, h] = self.size;
        self.resources.bind(-1, 0, 0, 0, 0, w, h, 0, 0, w, h, false)?;
        let steps = renderer.post_chain.plan_bloom_overlay(&mut renderer.post.input);
        if steps > 0 {
            let states = &mut renderer.post.states[..steps * post::STATE];
            states.fill(0.);
            let composite = &mut states[(steps - 1) * post::STATE..];
            composite[post::STATE_FLAGS] = f64::from(post::STATE_BLEND);
            composite[post::STATE_EQUATIONS..post::STATE_EQUATIONS + 2].fill(f64::from(glow::FUNC_ADD));
            composite[post::STATE_FACTORS..post::STATE_FACTORS + 4].copy_from_slice(&[1., 1., 0., 1.]);
            renderer.post.draw_screen(&mut renderer.core, steps);
        }
        renderer.core.state.reset();
        Ok(())
    }

    /// Probe visibility uses the same packets and battle_frame as the window.
    /// Only admitted object prefixes change; no alternate pass order exists.
    pub fn draw_component(&mut self, view: &View, name: &str) -> Result<(), String> {
        let component = match name {
            "all" => Component::All,
            "props" => Component::Props,
            "foliage" => Component::Foliage,
            "water" => Component::Water,
            "sky" => Component::Sky,
            _ => return Err("unknown static component".into()),
        };
        self.draw_selected(view, component)
    }
    pub fn frame_trace(&self) -> &[f64] {
        use bfe_render::frame_plan::layout::command as c;
        &self.bridge.r.frames.plan.trace[..self.bridge.r.frames.plan.count * c::LEN]
    }
    /// Cold diagnostics for the isolated-view tool; never read by the frame loop.
    pub fn bindings(&self) -> serde_json::Value {
        use bfe_render::instances as I;
        let rigs=self.static_content.records.iter().map(|r|{let start=r[I::REC_BONE_AT] as usize*16;let len=r[I::REC_BONES] as usize*16;serde_json::json!({"world":&r[I::REC_WORLD..I::REC_WORLD+16],"bind":r[I::REC_BIND_INVERSE..I::REC_BIND_INVERSE+16].iter().map(|v|*v as f32 as f64).collect::<Vec<_>>(),"bones":self.static_content.bones[start..start+len].iter().map(|v|*v as f64).collect::<Vec<_>>()})}).collect::<Vec<_>>();
        let uniforms = serde_json::Map::<String, serde_json::Value>::new();
        serde_json::json!({"rigs":rigs,"uniforms":uniforms})
    }
    pub fn hash(&self) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        Ok(format!("{:x}", Sha256::digest(self.pixels()?)))
    }
    pub fn pixels(&self) -> Result<Vec<u8>, String> {
        use crate::graphics::diagnostics::{read_rgba8, Target};
        let overlay = || read_rgba8(&self.bridge.r.core.gl, self.canvas.framebuffer, self.size, Target::Scene);
        match &self.modern {
            Some(world) => world.pixels(self.size, overlay),
            None => overlay(),
        }
    }
}

/// How far the far scene reaches. The 2004 game: the second value of the sky's
/// FarSceneRange (3000 m without one). The 2005 game reads one value `v` as
/// the range `v / 2 .. 3v / 2`, two as they are, and draws no far scene at all
/// when the range starts at 0 or before (Dagobah, Naboo, Yavin 4: the near
/// scene and the sky are all there is): the far image then holds nothing past
/// the map's own near scene. With a far scene, its low-detail ground may reach
/// further (LowResTerrain's MaxDistance).
fn far_scene_reach(map: &serde_json::Value, is_swbf2: bool) -> f64 {
    let range = &map["distance"]["farScene"];
    if !is_swbf2 {
        return range[1].as_f64().unwrap_or(3000.);
    }
    let values: Vec<f64> = range.as_array().into_iter().flatten().filter_map(serde_json::Value::as_f64).collect();
    let (start, end) = match values.as_slice() {
        [] => return 3000.,
        [v] => (v * 0.5, v * 1.5),
        [start, end, ..] => (*start, *end),
    };
    if start > 0. {
        end.max(map["distance"]["lowRes"]["maxDistance"].as_f64().unwrap_or(0.))
    } else {
        map["distance"]["nearScene"][3].as_f64().filter(|v| v.is_finite() && *v > 0.3).unwrap_or(500.)
    }
}

/// Space uses a long near scene and no low-resolution terrain. A ground
/// battle on platforms can also have no terrain collision.
pub(crate) fn space_scene(map: &serde_json::Value) -> bool {
    let distance = &map["distance"];
    distance["lowRes"].is_null()
        && distance["nearScene"][3].as_f64().is_some_and(|v| v.is_finite() && v >= 1000.)
}

/// A map's battlefield, its centre (x, z) and radius (every command post and
/// spawn point lies inside), and the far end of the map's own near scene.
/// The game never draws the near ground past that range, and outside the
/// battlefield it is unshaped filler: with a longer view distance the
/// terrain shaders still end it there, and the far ground or the sky shows
/// past it as in the game.
fn ground_reach(map: &serde_json::Value, is_swbf2: bool) -> Option<[f64; 4]> {
    // A 2005 map with flat water: the water sheets keep the same rule (water_resources'
    // groundReach), so the sheet that runs on under the ground ends with it. Not where the map
    // has no far scene (Dagobah, Naboo, Yavin 4): past its own range there is only the sky dome,
    // whose lower half would show below the horizon from high up, and the 2005 game's look there
    // is not known yet. A 2004 map with water and a sea keep the whole view distance, as before.
    let water = &map["water"];
    if !water.is_null()
        && (!is_swbf2
            || far_scene_reach(map, true) <= map["distance"]["nearScene"][3].as_f64().unwrap_or(f64::INFINITY)
            || bfe_environment::content::recipe(bfe_environment::layout::environment_recipe::WATER as u32, water)["ocean"].as_bool().unwrap_or(false))
    {
        return None;
    }
    let end = map["distance"]["nearScene"][3].as_f64().filter(|v| v.is_finite() && *v > 0.3)?;
    let posts = map["commandPosts"].as_array().into_iter().flatten().filter_map(|post| {
        Some([post["matrix"][12].as_f64()?, post["matrix"][14].as_f64()?])
    });
    let spawns = map["spawns"].as_object().into_iter().flat_map(|paths| paths.values()).filter_map(|path| path.as_array()).flatten().filter_map(|point| {
        Some([point[0].as_f64()?, point[2].as_f64()?])
    });
    let points: Vec<[f64; 2]> = posts.chain(spawns).filter(|p| p[0].is_finite() && p[1].is_finite()).collect();
    if points.is_empty() {
        return None;
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in &points {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let centre = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
    let radius = points.iter().map(|p| (p[0] - centre[0]).hypot(p[1] - centre[1])).fold(0., f64::max);
    Some([centre[0], centre[1], radius, end])
}

// Sky layers have their own admission; every nonempty world material is drawn.
fn inspectable(mesh: &bfe_content_native::loader::Mesh) -> bool {
    mesh.geometry.vertices != 0
        && !mesh.geometry.indices.is_empty()
        && mesh.material.kind != MaterialKind::Sky
}

// materials.js::setLighting/setFog read only authored map content. The inspector
// uses these values without fabricating point lights, shadow facts or actors.
fn environment(camera: &mut MapCamera, map: &serde_json::Value, swbf2: bool) {
    let view = &mut camera.view;
    let l = &map["lighting"];
    for (uniform, key) in [
        ("ambient", "ambient"),
        ("ambientTop", "top"),
        ("ambientBottom", "bottom"),
        ("characterAmbient", "character"),
        ("sunColor", "sunColor"),
    ] {
        let color = if uniform == "characterAmbient" && l[key].is_null() {
            &l["ambient"]
        } else {
            &l[key]
        };
        let values = std::array::from_fn::<_, 3, _>(|i| color[i].as_f64().unwrap_or(128.) / 255.);
        set(view, uniform, &values);
    }
    let mut sun = Vector3::new(0., -1., 0.);
    if let Ok(v) = serde_json::from_value::<[f64; 3]>(l["sunDirection"].clone()) {
        sun.set(v[0], v[1], v[2]).normalize();
    }
    set(view, "sunDirection", &[sun.x, sun.y, sun.z]);
    set(view, "shadowStrength", &[1.]);
    let (color, range) = far_fog(map, swbf2);
    if let Some(color) = color {
        set(view, "fogColor", &color);
    }
    set(view, "fogRange", &range);
    camera.extended_fog = match (swbf2, map["name"].as_str(), color, range) {
        // Scope the change to the original Hoth distance settings. Preserve custom fog.
        (false, Some("hot1"), Some(_), [30., 1000.]) => map["distance"]["nearScene"][3]
            .as_f64().filter(|end| *end > 0.3).map(|end| (end, range[1])),
        _ => None,
    };
}

/// The far scene's fog: its colour (0 to 1) when the map sets one, and its range ([1e9, 2e9]
/// when it has none). The 2004 game fogs the far scene by its low-resolution terrain's fog.
/// The 2005 game takes no fog from that block (only its pictures, scales, patch size and
/// reach): it draws both scenes in the sky's own fog, so the near scene's runs on past its end.
fn far_fog(map: &serde_json::Value, swbf2: bool) -> (Option<[f64; 3]>, [f64; 2]) {
    let (low, sky) = (&map["distance"]["lowRes"], &map["lighting"]);
    let (color, range) = if swbf2 {
        (&sky["fogColor"], [&sky["fogNear"], &sky["fogFar"]].map(|v| v.as_f64().filter(|v| v.is_finite())))
    } else {
        // Only the 2004 game asks for a start in front of the eye.
        (&low["fog"], [0, 1].map(|i| low["fogRange"][i].as_f64()))
    };
    // A 2005 colour may carry an alpha, which the game leaves out.
    let color = color.as_array().filter(|c| c.len() == 3 || (swbf2 && c.len() > 3))
        .map(|c| std::array::from_fn(|i| c[i].as_f64().unwrap_or(0.) / 255.));
    match (color, range) {
        (Some(color), [Some(near), Some(far)]) if near < far && (swbf2 || near >= 0.) => (Some(color), [near, far]),
        (color, _) => (color.filter(|_| !swbf2), [1e9, 2e9]),
    }
}

/// Whether a 2005 map's sky has the game's star field (a `Stars` block in its
/// dome settings): every Space map (the shared Space sky) and Naboo. Content
/// prepared before `stars` was recorded names Naboo by its map.
fn swbf2_star_sky(map: &serde_json::Value) -> bool {
    map["skySource"].is_string()
        || map["stars"].as_bool().unwrap_or_else(|| map["name"].as_str() == Some("nab2"))
}

/// A 2005 dome wrapped round more than once by a picture whose left and right edges do not
/// meet. The game repeats it, so each wrap is a hard vertical seam in its sky (Geonosis: the
/// pale panel the stock game also shows). Every other stock dome's picture tiles.
fn seamed_dome(
    mesh: &bfe_content_native::loader::Mesh,
    mode: crate::static_scene::SkyMode,
    textures: &bfe_content_native::textures::Library,
) -> bool {
    use crate::static_scene::SkyMode;
    if mesh.material.kind != MaterialKind::Sky
        || mesh.material.record["skyLayer"].as_f64().unwrap_or(0.) != 0.
        || !matches!(mode, SkyMode::Opaque | SkyMode::AlphaTest)
    {
        return false;
    }
    let Some(id) = mesh.material.texture else { return false };
    let Some(uv) = mesh.geometry.attributes.iter().find(|a| a.name == "uv") else { return false };
    let Some(data) = mesh.geometry.buffers.get(uv.buffer) else { return false };
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for at in (uv.offset..data.len()).step_by(uv.stride.max(1)) {
        let Some(bytes) = data.get(at..at + 4) else { break };
        let u = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        low = low.min(u);
        high = high.max(u);
    }
    if high - low <= 1.0 {
        return false;
    }
    let Some(image) = textures.images.get(id) else { return false };
    let Ok(rgba) = textures.cpu_pixels(id) else { return false };
    seams_across(&rgba, image.width as usize, image.height as usize)
}

/// Whether a picture's left and right edge columns differ far more than its two leftmost
/// columns do (mean channel difference, 0..255).
fn seams_across(rgba: &[u8], width: usize, height: usize) -> bool {
    if width < 2 || height == 0 || rgba.len() < width * height * 4 {
        return false;
    }
    let column = |a: usize, b: usize| {
        let mut sum = 0u32;
        for y in 0..height {
            for c in 0..3 {
                let p = rgba[(y * width + a) * 4 + c];
                let q = rgba[(y * width + b) * 4 + c];
                sum += u32::from(p.abs_diff(q));
            }
        }
        sum as f32 / (3 * height) as f32
    };
    let edges = column(0, width - 1);
    let inner = column(0, 1);
    edges > 8. && edges > 4. * inner
}

fn classify_swbf2_sky(
    mesh: &bfe_content_native::loader::Mesh,
    map: &serde_json::Value,
    textures: &bfe_content_native::textures::Library,
) -> crate::static_scene::SkyMode {
    use crate::static_scene::SkyMode;
    let images = &textures.images;
    let layer = mesh.material.record["skyLayer"].as_i64().unwrap_or(0);
    if layer == 0 && swbf2_star_sky(map) {
        // The stars show where the dome is black. A compressed dome is read
        // from its original image; a tiny one stands in when that is missing.
        let black_dome = mesh.material.texture.and_then(|id| images.get(id).map(|img| (id, img))).is_some_and(|(id, img)| {
            match textures.cpu_pixels(id) {
                Ok(rgba) => rgba.chunks_exact(4).all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0),
                Err(_) => img.width <= 8 && img.height <= 8,
            }
        });
        if black_dome {
            return SkyMode::Stars;
        }
    }
    if mesh.material.flags & 2 != 0 {
        return SkyMode::AlphaTest;
    }
    if mesh.material.blend != Blend::Opaque {
        return SkyMode::Blended;
    }
    if layer > 0 {
        let has_alpha = mesh.material.texture.and_then(|id| images.get(id)).is_some_and(|img| {
            if img.format == bfe_render::texture_format::Format::Rgba {
                img.data.chunks_exact(4).any(|px| px[3] < 255)
            } else {
                matches!(
                    img.format,
                    bfe_render::texture_format::Format::Bc3
                        | bfe_render::texture_format::Format::Bc7
                        | bfe_render::texture_format::Format::Astc
                        | bfe_render::texture_format::Format::Etc2Rgba
                        | bfe_render::texture_format::Format::PvrtcRgba
                )
            }
        });
        if has_alpha {
            return SkyMode::Blended;
        }
    }
    SkyMode::Opaque
}

fn parse_rgb_triplet(s: &str) -> Option<[f64; 3]> {
    let mut it = s.split(',').filter_map(|p| p.trim().parse::<f64>().ok());
    let (r, g, b) = (it.next()?, it.next()?, it.next()?);
    Some([r / 255., g / 255., b / 255.])
}

// GL caches four regional static depth lists. Modern depth is fitted to
// one active light and can use any currently packed lighting slot.
const SHADOW_REGION_SLOTS: usize = 4;

// One of the map's static local lights (a point, or a spot with its
// direction and inner/outer cone cosines), in the map's own units.
#[derive(Clone, Copy)]
struct StaticLocal {
    position: [f64; 3],
    range: f64,
    color: [f64; 3],
    direction: [f64; 3],
    cos_inner: f64,
    cos_outer: f64,
    spot: bool,
}

#[derive(Clone, Copy)]
struct LightRegionMeta {
    slot: usize,
    inverse: [f64; 16],
    half: [f64; 3],
    is_sphere: bool,
    radius: f64,
    dir0_scale: f64,
    shadow_dir: Option<[f64; 3]>,
    centre: [f64; 3],
    bound: f64,
    encoded_half: [f64; 4],
    amb_top: [f64; 4],
    amb_bot: [f64; 4],
    region_dir: [f64; 4],
    region_dir_col: [f64; 4],
}

impl LightRegionMeta {
    fn volume(&self) -> bfe_render::static_depth::Region {
        bfe_render::static_depth::Region { inverse: self.inverse, half: self.half, radius: self.is_sphere.then_some(self.radius) }
    }

    fn weight(&self, p: [f64; 3]) -> f64 {
        let m = &self.inverse;
        let lx = m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12];
        let ly = m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13];
        let lz = m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14];
        let inside = if self.is_sphere {
            self.radius - (lx * lx + ly * ly + lz * lz).sqrt()
        } else {
            (self.half[0] - lx.abs())
                .min(self.half[1] - ly.abs())
                .min(self.half[2] - lz.abs())
        };
        (inside / 2.5 + 0.5).clamp(0.0, 1.0)
    }
}

fn encode_region_bounds(built: &bfe_content::regions::BuiltRegion, band: f64) -> ([f64; 4], [f64; 3], bool, f64) {
    let is_sphere = built
        .kind
        .as_ref()
        .and_then(bfe_content::Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("sphere"));
    if is_sphere {
        ([built.radius, -1.0, 0.0, band], [built.radius, 0.0, 0.0], true, built.radius)
    } else {
        let half = [
            built.half.first().copied().unwrap_or(0.),
            built.half.get(1).copied().unwrap_or(0.),
            built.half.get(2).copied().unwrap_or(0.),
        ];
        ([half[0], half[1], half[2], band], half, false, 0.0)
    }
}

// The radius of a sphere about a region's centre that holds every point
// the region weighs (its bounds widened by half the blend band).
fn region_bound(half: [f64; 3], is_sphere: bool, radius: f64, band: f64) -> f64 {
    let r = if is_sphere {
        radius + 0.5 * band
    } else {
        let [x, y, z] = half.map(|h| h.abs() + 0.5 * band);
        (x * x + y * y + z * z).sqrt()
    };
    if r.is_finite() { r + 0.01 } else { 1.0e9 }
}

fn select_regional_shadow(
    regions: &[LightRegionMeta],
    eye: [f64; 3],
    shadow_slots: usize,
) -> Option<crate::shadows::RegionalShadow> {
    let mut dir0_scale = 1.0f64;
    for r in regions {
        if r.slot >= shader::MAX_LIGHT_REGIONS { continue; }
        let w = r.weight(eye);
        if w > 0.0 {
            dir0_scale = dir0_scale.min(1.0 + (r.dir0_scale - 1.0) * w);
        }
    }
    if dir0_scale >= 0.25 {
        return None;
    }
    for r in regions {
        if let Some(direction) = r.shadow_dir {
            if r.slot < shadow_slots && r.weight(eye) > 0.5 {
                return Some(crate::shadows::RegionalShadow {
                    slot: r.slot,
                    direction,
                    volume: r.volume(),
                });
            }
        }
    }
    None
}

/// The 2005 game's full glow brightening, 1 + a + a squared at a = 1 (read
/// from the game, not fitted to frames).
const GLOW_2005: f64 = 3.;

/// Whether a battle blooms. A 2004 battle follows the bloom and glow setting.
/// A 2005 battle follows the Light Bloom setting, as the 2005 game does; every
/// 2005 map has its bloom steps (its own values or the game's).
fn battle_bloom(swbf2: bool, map_bloom: bool, bloom: bool, light_bloom: bool) -> bool {
    if swbf2 { light_bloom && map_bloom } else { bloom }
}

/// The post chain a scene sets up while it loads, before any battle settings come
/// (`set_post_effects`): `Some(bloom)` makes its images and passes then. A 2005 still (not
/// a live battle) shows the game's bloom. A mod's look always draws its own passes, and
/// unbound they leave the window black, so a scene with a look binds them at once: the
/// look draws the same whether its battle's settings were applied yet or never.
fn post_at_load(swbf2: bool, live: bool, look: bool) -> Option<bool> {
    if swbf2 && !live { Some(true) } else if look { Some(false) } else { None }
}

fn build_light2(
    map: &serde_json::Value,
    world: &bfe_content::Value,
    shadow_intensity: Option<f64>,
) -> ([f64; shader::LIGHT2_FLOATS], Vec<LightRegionMeta>) {
    let mut out = [0.0f64; shader::LIGHT2_FLOATS];
    let mut metas = Vec::new();

    // 1. Second global directional light: explicit backDirection/backColor,
    //    or an additional non-regional directional light other than globalLights.light1.
    let lighting = &map["lighting"];
    let primary = map["globalLights"]["light1"].as_str().unwrap_or("sun");
    let secondary = map["globalLights"]["light2"].as_str();
    let is_global_dir = |l: &serde_json::Value| {
        let is_dir = l["type"].as_str() == Some("directional") || l["typeCode"].as_u64() == Some(1);
        is_dir && !l["region"].as_str().is_some_and(|r| !r.is_empty())
    };
    let mut back_static = false;
    if let (Ok(dir), Ok(col)) = (
        serde_json::from_value::<[f64; 3]>(lighting["backDirection"].clone()),
        serde_json::from_value::<[f64; 3]>(lighting["backColor"].clone()),
    ) {
        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        if len > 1e-6 {
            out[shader::LIGHT2_BACK_DIR..shader::LIGHT2_BACK_DIR + 4]
                .copy_from_slice(&[dir[0] / len, dir[1] / len, dir[2] / len, 1.0]);
            out[shader::LIGHT2_BACK_COLOR..shader::LIGHT2_BACK_COLOR + 4]
                .copy_from_slice(&[col[0] / 255., col[1] / 255., col[2] / 255., 0.35]);
            if let (Some(name), Some(lights)) = (secondary, map["lights"].as_array()) {
                back_static = lights.iter().any(|l| {
                    is_global_dir(l)
                        && l["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
                        && l["static"].as_bool() == Some(true)
                });
            }
        }
    } else if let Some(lights) = map["lights"].as_array() {
        for l in lights {
            if !is_global_dir(l) {
                continue;
            }
            if l["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(primary)) {
                continue;
            }
            if let (Ok(dir), Ok(col)) = (
                serde_json::from_value::<[f64; 3]>(l["direction"].clone()),
                serde_json::from_value::<[f64; 3]>(l["color"].clone()),
            ) {
                let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                if len > 1e-6 {
                    out[shader::LIGHT2_BACK_DIR..shader::LIGHT2_BACK_DIR + 4]
                        .copy_from_slice(&[dir[0] / len, dir[1] / len, dir[2] / len, 1.0]);
                    out[shader::LIGHT2_BACK_COLOR..shader::LIGHT2_BACK_COLOR + 4]
                        .copy_from_slice(&[col[0], col[1], col[2], 0.2]);
                    back_static = l["static"].as_bool() == Some(true);
                    break;
                }
            }
        }
    }

    // 2. World-space regions: regional directional-light volumes followed
    //    by shadow/ambient override volumes (box and sphere shapes). Every
    //    region is collected; the block carries the few nearest the eye
    //    (packed here in list order, repacked as the eye moves).
    let raw_regions = world.get("regions").and_then(bfe_content::Value::as_array);
    if let (Some(lights), Some(regions)) = (map["lights"].as_array(), raw_regions) {
        for l in lights {
            let is_dir = l["type"].as_str() == Some("directional") || l["typeCode"].as_u64() == Some(1);
            let Some(reg_name) = l["region"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if !is_dir {
                continue;
            }
            let Some(reg) = regions.iter().find(|r| {
                r.get("name")
                    .and_then(bfe_content::Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(reg_name))
            }) else {
                continue;
            };
            let (Ok(dir), Ok(col)) = (
                serde_json::from_value::<[f64; 3]>(l["direction"].clone()),
                serde_json::from_value::<[f64; 3]>(l["color"].clone()),
            ) else {
                continue;
            };
            let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            if len <= 1e-6 {
                continue;
            }
            let unit_dir = [dir[0] / len, dir[1] / len, dir[2] / len];
            let built = bfe_content::regions::build_region(reg);
            let (encoded_half, half, is_sphere, radius) = encode_region_bounds(&built, 2.5);
            metas.push(LightRegionMeta {
                slot: usize::MAX,
                inverse: built.inverse.elements,
                half,
                is_sphere,
                radius,
                dir0_scale: 1.0,
                shadow_dir: l["castShadow"].as_bool().unwrap_or(false).then_some(unit_dir),
                centre: [built.center.x, built.center.y, built.center.z],
                bound: region_bound(half, is_sphere, radius, 2.5),
                encoded_half,
                amb_top: [0., 0., 0., 1.0],
                amb_bot: [0., 0., 0., 1.0],
                region_dir: [unit_dir[0], unit_dir[1], unit_dir[2], 1.0],
                region_dir_col: [col[0], col[1], col[2], 0.0],
            });
        }
    }
    if let Some(regions) = raw_regions {
        for reg in regions {
            let Some(name) = reg.get("name").and_then(bfe_content::Value::as_str) else {
                continue;
            };
            let mut parts = name.split_ascii_whitespace();
            if !parts.next().is_some_and(|h| h.eq_ignore_ascii_case("shadow")) {
                continue;
            }
            let mut dir0 = 1.0f64;
            let mut dir1: Option<f64> = None;
            let mut top: Option<[f64; 3]> = None;
            let mut bot: Option<[f64; 3]> = None;
            for token in parts {
                if let Some((k, v)) = token.split_once('=') {
                    if k.eq_ignore_ascii_case("directional") {
                        if let Ok(x) = v.parse::<f64>() {
                            dir0 = x.clamp(0., 1.);
                        }
                    } else if k.eq_ignore_ascii_case("directional1") {
                        if let Ok(x) = v.parse::<f64>() {
                            dir1 = Some(x.clamp(0., 1.));
                        }
                    } else if k.eq_ignore_ascii_case("colortop") {
                        top = parse_rgb_triplet(v);
                    } else if k.eq_ignore_ascii_case("colorbottom") {
                        bot = parse_rgb_triplet(v);
                    }
                }
            }
            let has_amb = top.is_some() || bot.is_some();
            let amb_top = top.or(bot).unwrap_or([0.; 3]);
            let amb_bot = bot.or(top).unwrap_or([0.; 3]);
            let built = bfe_content::regions::build_region(reg);
            let (encoded_half, half, is_sphere, radius) = encode_region_bounds(&built, 2.5);
            metas.push(LightRegionMeta {
                slot: usize::MAX,
                inverse: built.inverse.elements,
                half,
                is_sphere,
                radius,
                dir0_scale: dir0,
                shadow_dir: None,
                centre: [built.center.x, built.center.y, built.center.z],
                bound: region_bound(half, is_sphere, radius, 2.5),
                encoded_half,
                amb_top: [amb_top[0], amb_top[1], amb_top[2], dir0],
                amb_bot: [amb_bot[0], amb_bot[1], amb_bot[2], dir1.unwrap_or(dir0)],
                region_dir: [0., 0., 0., 0.0],
                region_dir_col: [0., 0., 0., if has_amb { 1.0 } else { 0.0 }],
            });
        }
    }
    // Every region fills the block in list order (a world with more than
    // the block holds starts with as many as fit, then the drawn frames
    // carry the ones nearest the eye).
    let initial: Vec<usize> = (0..metas.len().min(shader::MAX_LIGHT_REGIONS)).collect();
    pack_regions(&mut out, &mut metas, &initial);

    // A 2005 glowing surface: its colour times 1 + a + a squared. The game
    // sets the glow amount a to 1 for every surface with the glow flag; a
    // cut out or blended one glows by that, an opaque one takes a from its
    // texture's alpha instead (the shaders read it there).
    out[shader::LIGHT2_META..shader::LIGHT2_META + 4].copy_from_slice(&[initial.len() as f64, GLOW_2005, 0., 0.]);

    // 3. Near-scene linear fog from the sky's fog range and colour. The game
    // enables near-scene fog whenever fogNear < fogFar (fogNear may be negative), or when the
    // sky's fog by height clears above where it is full (the range's last two values; the
    // shaders fog by the thicker of the two, as the game's vertex fog takes the smaller of
    // its two clear factors).
    let distance = lighting["fogNear"].as_f64().filter(|v| v.is_finite()).zip(lighting["fogFar"].as_f64().filter(|v| v.is_finite())).filter(|(near, far)| near < far);
    let height = lighting["fogHeight"][0].as_f64().zip(lighting["fogHeight"][1].as_f64()).filter(|(clear, full)| clear.is_finite() && full.is_finite() && clear > full);
    if distance.is_some() || height.is_some() {
        let (near, far) = distance.unwrap_or((1e9, 2e9));
        let (clear, full) = height.unwrap_or((0., 0.));
        {
            let rgb = lighting["fogColor"]
                .as_array()
                .filter(|a| a.len() >= 3)
                .and_then(|a| {
                    let r = a[0].as_f64().filter(|v| v.is_finite())?;
                    let g = a[1].as_f64().filter(|v| v.is_finite())?;
                    let b = a[2].as_f64().filter(|v| v.is_finite())?;
                    Some([r / 255., g / 255., b / 255.])
                })
                .unwrap_or([0., 0., 0.]);
            out[shader::LIGHT2_NEAR_FOG_COLOR..shader::LIGHT2_NEAR_FOG_COLOR + 4]
                .copy_from_slice(&[rgb[0], rgb[1], rgb[2], 1.0]);
            out[shader::LIGHT2_NEAR_FOG_RANGE..shader::LIGHT2_NEAR_FOG_RANGE + 4]
                .copy_from_slice(&[near, far, clear, full]);
        }
    }
    // 4. Terrain lighting flags: whether the primary sun and secondary back
    //    light are non-static (static lights are already baked into vertex
    //    colours on terrain), whether the primary sun casts shadows, and the
    //    optional world shadow intensity floor.
    let primary_light = map["lights"].as_array().and_then(|lights| {
        lights.iter().find(|l| {
            is_global_dir(l) && l["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(primary))
        })
    });
    let sun_dynamic = if primary_light.is_some_and(|l| l["static"].as_bool() == Some(true)) { 0.0 } else { 1.0 };
    let sun_casts_shadow = if primary_light.is_some_and(|l| l["castShadow"].as_bool() != Some(true)) { 0.0 } else { 1.0 };
    let back_dynamic = if out[shader::LIGHT2_BACK_DIR + 3] > 0.5 && !back_static { 1.0 } else { 0.0 };
    out[shader::LIGHT2_TERRAIN_LIGHT..shader::LIGHT2_TERRAIN_LIGHT + 4].copy_from_slice(&[
        sun_dynamic,
        sun_casts_shadow,
        back_dynamic,
        shadow_intensity.unwrap_or(-1.0),
    ]);
    (out, metas)
}

// The map's static local lights: every point and spot with a positive
// range, in map order. Colours in the map's light list are 0 to 1 a
// channel; a spot's cone is [inner, outer] in radians, each the whole
// angle across the cone (the game takes the cosine of half of each).
fn collect_static_locals(map: &serde_json::Value) -> Vec<StaticLocal> {
    let mut out = Vec::new();
    let Some(lights) = map["lights"].as_array() else {
        return out;
    };
    for l in lights {
        let is_point = l["type"].as_str() == Some("point") || l["typeCode"].as_u64() == Some(2);
        let is_spot = l["type"].as_str() == Some("spot") || l["typeCode"].as_u64() == Some(3);
        if !is_point && !is_spot {
            continue;
        }
        let (Ok(pos), Ok(col)) = (
            serde_json::from_value::<[f64; 3]>(l["position"].clone()),
            serde_json::from_value::<[f64; 3]>(l["color"].clone()),
        ) else {
            continue;
        };
        if !pos.iter().chain(col.iter()).all(|v| v.is_finite()) {
            continue;
        }
        let range = l["range"].as_f64().unwrap_or(0.);
        if !range.is_finite() || range <= 0. {
            continue;
        }
        let (mut direction, mut cos_inner, mut cos_outer) = ([0.0, -1.0, 0.0], 1.0, -2.0);
        if is_spot {
            let Ok(dir) = serde_json::from_value::<[f64; 3]>(l["direction"].clone()) else {
                continue;
            };
            let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            if !len.is_finite() || len <= 1e-6 {
                continue;
            }
            direction = [dir[0] / len, dir[1] / len, dir[2] / len];
            let cone = serde_json::from_value::<[f64; 2]>(l["cone"].clone()).unwrap_or([0.0, std::f64::consts::PI]);
            if !cone.iter().all(|v| v.is_finite()) {
                continue;
            }
            cos_inner = (0.5 * cone[0].clamp(0.0, std::f64::consts::TAU)).cos();
            cos_outer = (0.5 * cone[1].clamp(0.0, std::f64::consts::TAU)).cos();
            if cos_inner < cos_outer {
                std::mem::swap(&mut cos_inner, &mut cos_outer);
            }
        }
        out.push(StaticLocal { position: pos, range, color: col, direction, cos_inner, cos_outer, spot: is_spot });
    }
    out
}

// The indices of the static local lights nearest an eye (by distance past
// their own range, so a light that reaches the eye always counts), at most
// the block's slots, in map order among equals.
fn nearest_locals(locals: &[StaticLocal], eye: [f64; 3]) -> Vec<usize> {
    if locals.len() <= shader::MAX_LOCAL_LIGHTS {
        return (0..locals.len()).collect();
    }
    let mut ranked: Vec<(f64, usize)> = locals
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let d = ((l.position[0] - eye[0]).powi(2)
                + (l.position[1] - eye[1]).powi(2)
                + (l.position[2] - eye[2]).powi(2))
            .sqrt()
                - l.range;
            (d, i)
        })
        .collect();
    ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    ranked.truncate(shader::MAX_LOCAL_LIGHTS);
    ranked.into_iter().map(|(_, i)| i).collect()
}

// Writes the chosen regions into the extended light block's slots and
// records each chosen region's slot (others keep no slot).
fn pack_regions(l2: &mut [f64; shader::LIGHT2_FLOATS], metas: &mut [LightRegionMeta], chosen: &[usize]) {
    for m in metas.iter_mut() {
        m.slot = usize::MAX;
    }
    l2[shader::LIGHT2_META] = chosen.len() as f64;
    for (slot, &i) in chosen.iter().enumerate() {
        let m = &mut metas[i];
        m.slot = slot;
        l2[shader::LIGHT2_REGION_INV + slot * 16..shader::LIGHT2_REGION_INV + (slot + 1) * 16]
            .copy_from_slice(&m.inverse);
        l2[shader::LIGHT2_REGION_HALF + slot * 4..shader::LIGHT2_REGION_HALF + (slot + 1) * 4]
            .copy_from_slice(&m.encoded_half);
        l2[shader::LIGHT2_REGION_AMB_TOP + slot * 4..shader::LIGHT2_REGION_AMB_TOP + (slot + 1) * 4]
            .copy_from_slice(&m.amb_top);
        l2[shader::LIGHT2_REGION_AMB_BOT + slot * 4..shader::LIGHT2_REGION_AMB_BOT + (slot + 1) * 4]
            .copy_from_slice(&m.amb_bot);
        l2[shader::LIGHT2_REGION_DIR + slot * 4..shader::LIGHT2_REGION_DIR + (slot + 1) * 4]
            .copy_from_slice(&m.region_dir);
        l2[shader::LIGHT2_REGION_DIR_COL + slot * 4..shader::LIGHT2_REGION_DIR_COL + (slot + 1) * 4]
            .copy_from_slice(&m.region_dir_col);
        l2[shader::LIGHT2_REGION_SPHERE + slot * 4..shader::LIGHT2_REGION_SPHERE + (slot + 1) * 4]
            .copy_from_slice(&[m.centre[0], m.centre[1], m.centre[2], m.bound]);
    }
    // Which of them each square of the ground can see.
    shader::pack_light_grids(l2);
}

// The regions to carry for an eye: the ones it is inside first (by how
// far in), then the nearest bounding spheres (so a large adjacent room
// beats smaller regions farther away), at most the block's slots.
fn nearest_regions(metas: &[LightRegionMeta], eye: [f64; 3]) -> Vec<usize> {
    if metas.len() <= shader::MAX_LIGHT_REGIONS {
        return (0..metas.len()).collect();
    }
    let mut ranked: Vec<(f64, f64, usize)> = metas
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let d = ((m.centre[0] - eye[0]).powi(2)
                + (m.centre[1] - eye[1]).powi(2)
                + (m.centre[2] - eye[2]).powi(2))
            .sqrt()
                - m.bound;
            (-m.weight(eye), d, i)
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .then(a.2.cmp(&b.2))
    });
    ranked.truncate(shader::MAX_LIGHT_REGIONS);
    ranked.into_iter().map(|(_, _, i)| i).collect()
}

// Writes the chosen static local lights into the extended light block.
fn pack_locals(l2: &mut [f64; shader::LIGHT2_FLOATS], locals: &[StaticLocal], chosen: &[usize]) {
    l2[shader::LIGHT2_LOCAL_META] = chosen.len() as f64;
    for slot in 0..shader::MAX_LOCAL_LIGHTS {
        let sphere = shader::LIGHT2_LOCAL_SPHERE + slot * 4;
        let color = shader::LIGHT2_LOCAL_COLOR + slot * 4;
        let dir = shader::LIGHT2_LOCAL_DIR + slot * 4;
        match chosen.get(slot).map(|&i| &locals[i]) {
            Some(l) => {
                l2[sphere..sphere + 4].copy_from_slice(&[l.position[0], l.position[1], l.position[2], l.range]);
                l2[color..color + 4].copy_from_slice(&[l.color[0], l.color[1], l.color[2], if l.spot { l.cos_outer } else { -2.0 }]);
                l2[dir..dir + 4].copy_from_slice(&[l.direction[0], l.direction[1], l.direction[2], l.cos_inner]);
            }
            None => {
                l2[sphere..sphere + 4].fill(0.0);
                l2[color..color + 4].fill(0.0);
                l2[dir..dir + 4].fill(0.0);
            }
        }
    }
    // Which of them each square of the ground can see.
    shader::pack_light_grids(l2);
}

// The plain light's one shade region: a sphere over everything, its own ambient colours the
// light's, the sun and the second sun scaled away inside it.
fn plain_region(level: f64) -> LightRegionMeta {
    const REACH: f64 = 1.0e6;
    LightRegionMeta {
        slot: 0,
        inverse: Matrix4::default().elements,
        half: [REACH, 0., 0.],
        is_sphere: true,
        radius: REACH,
        dir0_scale: 0.,
        shadow_dir: None,
        centre: [0.; 3],
        bound: 2. * REACH,
        encoded_half: [REACH, -1., 0., 2.5],
        amb_top: [level, level, level, 0.],
        amb_bot: [level, level, level, 0.],
        region_dir: [0., -1., 0., 0.],
        region_dir_col: [0., 0., 0., 1.],
    }
}

/// The program a battle of a game draws its unit registry's bodies with (the 2004 game's
/// soldiers and droidekas; the 2005 game's droidekas), at so many shadow cascades: for the unit
/// light check of the renderer smoke.
pub fn unit_body_program(swbf2: bool, cascades: usize) -> Result<String, String> {
    let family = if swbf2 { bfe_family::GameFamily::Swbf2 } else { bfe_family::GameFamily::Swbf1 };
    crate::online::replicas::unit_program_key(family, cascades)
}

/// One plain ambient light and nothing else (no sun, no second sun, no static light, no fog),
/// given the way a game gives a unit its light: `level` 1 is white, 0 no light at all. The unit
/// light check draws with it: under the white one a unit shows its texture, and a unit that
/// stays black reads no light its game gives (or has no texture).
///
/// The 2004 game's light is the map's one ambient colour: the frame's ambient is `level` and
/// there is no light block. The 2005 game's is also in its shade regions, and a map may leave
/// its own ambient at nothing (Coruscant): the frame's ambient is nothing and the block holds
/// one region over everything whose own colours are `level`.
pub fn plain_light(swbf2: bool, level: f64) -> ([f64; 3], Option<[f64; shader::LIGHT2_FLOATS]>) {
    if !swbf2 {
        return ([level; 3], None);
    }
    let mut block = [0.; shader::LIGHT2_FLOATS];
    pack_regions(&mut block, &mut [plain_region(level)], &[0]);
    ([0.; 3], Some(block))
}

impl Scene {
    /// Replaces the battle's light by `plain_light` for the frames drawn from here on, in the
    /// view given (a check's own copy of the camera's). The scene keeps packing the regions
    /// nearest the eye, so its own list becomes the plain region.
    pub fn light_plain(&mut self, view: &mut View, level: f64) {
        let (ambient, _) = plain_light(self.is_swbf2, level);
        for name in ["ambient", "ambientTop", "ambientBottom", "characterAmbient"] {
            set(view, name, &ambient);
        }
        set(view, "sunColor", &[0.; 3]);
        if let Some(l2) = &mut self.light2_data {
            self.light_regions = vec![plain_region(level)];
            self.static_locals.clear();
            pack_regions(l2, &mut self.light_regions, &[0]);
            pack_locals(l2, &self.static_locals, &[]);
            l2[shader::LIGHT2_BACK_DIR + 3] = 0.;
            l2[shader::LIGHT2_NEAR_FOG_COLOR + 3] = 0.;
            l2[shader::LIGHT2_META + 2] = 0.;
            self.region_slots = vec![0];
            self.local_slots = Some(Vec::new());
            self.active_shadow_region = None;
            self.bridge.r.core.set_light2(l2);
        }
    }
}

#[cfg(test)]
mod online_scene_tests {
    use super::*;

    #[test]
    fn a_ground_scene_without_terrain_keeps_the_ground_flag_instruction() {
        let scene = |end| serde_json::json!({"distance":{"nearScene":[0, 0, 0, end]}});
        assert!(!space_scene(&scene(200)));
        assert!(space_scene(&scene(1500)));
    }

    // A 2004 battle's scene is read by the 2004 loader whatever else its query
    // carries: with no content, the refusal names the 2004 map either way.
    #[test]
    fn a_2004_query_that_carries_a_family_key_loads_the_2004_scene() {
        let root = std::env::temp_dir().join(format!("bfe-online-scene-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let textures = || TextureOptions { compressed: false, max_size: 256, capabilities: 0 };
        let refused = |query: &str| Scene::prepare_online(&root, query, textures(), "").err().unwrap();
        let released = refused("?map=kam1&side=all&ai=enhanced&seed=1");
        assert!(released.contains("kam1") && !released.contains("swbf2"), "{released}");
        assert_eq!(refused("?map=kam1&side=all&family=swbf2&ai=enhanced&seed=1"), released);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_2005_sky_with_the_games_star_field_draws_its_stars() {
        // Space reads its sky from the shared Space sky, which has the star field.
        assert!(swbf2_star_sky(&serde_json::json!({"name": "spa1", "skySource": "space sky"})));
        // Newer preparations say so for every map; Naboo's night sky has one.
        assert!(swbf2_star_sky(&serde_json::json!({"name": "nab2", "skySource": null, "stars": true})));
        assert!(!swbf2_star_sky(&serde_json::json!({"name": "tat3", "skySource": null, "stars": false})));
        // Older preparations did not record it: Naboo is the one ground map with stars on a black dome.
        assert!(swbf2_star_sky(&serde_json::json!({"name": "nab2", "skySource": null})));
        assert!(!swbf2_star_sky(&serde_json::json!({"name": "tan1", "skySource": null})));
    }
}

#[cfg(test)]
mod camera_tests {
    use super::*;

    #[test]
    fn a_drawn_lift_moves_only_the_drawn_eye_and_keeps_the_aim_and_the_placed_view() {
        use bfe_presentation::layout::camera_output as o;
        // An invented placed view: the eye at (2, 3, -4), turned half a radian about a tilted axis.
        let mut camera = MapCamera::new([0.; 3], [960, 720]).unwrap();
        let eye = three::Vector3::new(2., 3., -4.);
        let mut turn = three::Quaternion::default();
        turn.set_from_axis_angle(&three::Vector3::new(0.6, 0.8, 0.), 0.5);
        let mut world = Matrix4::default();
        world.compose(&eye, &turn, &three::Vector3::new(1., 1., 1.));
        let mut view = world;
        view.invert();
        let mut output = vec![0.; 128];
        output[o::POSITION..o::POSITION + 3].copy_from_slice(&[2., 3., -4.]);
        output[o::INVERSE..o::INVERSE + 16].copy_from_slice(&view.elements);
        output[o::PROJECTION] = 1.;
        camera.accept_camera(&output);
        assert_eq!(camera.slots[0], 16, "the view matrix is the scene's values[16..32]");
        let (placed, aim) = (camera.snapshot().values, camera.aim());
        let at = |camera: &MapCamera, p: [f64; 3]| {
            let v = &camera.snapshot().values[16..32];
            std::array::from_fn::<f64, 3, _>(|k| v[k] * p[0] + v[4 + k] * p[1] + v[8 + k] * p[2] + v[12 + k])
        };
        // Held half a metre below the simulation: only the eye moves, down, and the view still has it at its origin.
        camera.draw_lifted(-0.5);
        assert!((camera.position[1] - 2.5).abs() < 1e-12 && camera.position[0] == 2. && camera.position[2] == -4.);
        assert!(at(&camera, camera.position).iter().all(|v| v.abs() < 1e-9), "{:?}", at(&camera, camera.position));
        assert_eq!(camera.aim(), aim, "the angles a shot aims along");
        for k in [0, 1, 2, 4, 5, 6, 8, 9, 10] {
            assert_eq!(camera.snapshot().values[16 + k], placed[16 + k], "the view's turn");
        }
        // A second lift replaces the earlier one, and dropping it gives back the view the phase placed.
        camera.draw_lifted(-0.2);
        assert!((camera.position[1] - 2.8).abs() < 1e-12);
        camera.drop_lift();
        assert_eq!(camera.position, [2., 3., -4.]);
        assert!(camera.snapshot().values.iter().zip(placed.iter()).all(|(a, b)| (a - b).abs() < 1e-12));
        camera.draw_lifted(0.);
        assert!(camera.snapshot().values.iter().zip(placed.iter()).all(|(a, b)| (a - b).abs() < 1e-12));
    }

    #[test]
    fn pilot_view_in_2005_survives_reboarding_without_changing_the_view_on_foot() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        camera.separate_flight_view = true;
        for ground in [false, true] {
            camera.choose_perspective(ground);
            camera.set_flight_perspective(ground);
            camera.set_flight_mode(true);
            assert!(camera.toggle_perspective());
            camera.set_flight_mode(false);
            assert_eq!(camera.first_person, ground);
            camera.set_flight_mode(true);
            assert_eq!(camera.first_person, !ground);
            camera.choose_perspective(!ground);
            assert_eq!(camera.ground_perspective(), ground);
            camera.set_flight_mode(false);
            assert_eq!(camera.first_person, ground);
        }
    }

    #[test]
    fn saved_cockpit_perspective_applies_only_when_boarding() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        camera.set_flight_perspective(true);
        assert!(!camera.first_person);
        camera.set_flight_mode(true);
        assert!(camera.first_person);
        camera.set_flight_mode(false);
        assert!(camera.first_person);
    }

    #[test]
    fn the_next_battle_starts_in_the_view_on_foot_not_the_crafts() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        camera.choose_perspective(true);
        camera.set_flight_mode(true);
        assert!(!camera.first_person, "the craft shows its own view");
        assert!(camera.ground_perspective());
        // The perspective key's choice aboard is the craft's; VIEWPOINT's is for both.
        camera.toggle_perspective();
        camera.toggle_perspective();
        assert!(camera.ground_perspective());
        camera.choose_perspective(false);
        assert!(!camera.ground_perspective());
        camera.toggle_perspective();
        assert!(!camera.ground_perspective());
        // Leaving keeps the active view, which is then the one on foot.
        camera.set_flight_mode(false);
        assert!(camera.first_person && camera.ground_perspective());
    }

    #[test]
    fn exiting_keeps_the_view_and_ground_toggles_preserve_the_flight_setting() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        camera.set_flight_mode(true);
        camera.first_person = true;
        camera.set_flight_mode(false);
        assert!(camera.first_person);
        camera.first_person = false;
        camera.set_flight_mode(true);
        assert!(camera.first_person);
        camera.set_flight_mode(false);
        camera.first_person = true;
        camera.set_flight_mode(true);
        camera.first_person = false;
        camera.set_flight_mode(false);
        assert!(!camera.first_person);
    }

    #[test]
    fn forced_view_overrides_perspective_and_blocks_toggling_without_losing_choice() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        camera.first_person = true;
        camera.forced_view = 1;
        assert!(!camera.effective_first_person());
        assert!(!camera.toggle_perspective());
        assert!(camera.first_person);
        camera.forced_view = 2;
        assert!(camera.effective_first_person());
        assert!(!camera.toggle_perspective());
        camera.forced_view = 0;
        assert!(camera.effective_first_person());
        assert!(camera.toggle_perspective());
        assert!(!camera.effective_first_person());
    }

    #[test]
    fn following_a_subject_preserves_the_camera_phase_pose() {
        use bfe_presentation::layout::camera_output as o;
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        let mut output = [0.; o::STRIDE];
        output[o::POSITION..o::POSITION + 3].copy_from_slice(&[4., 8., 12.]);
        output[o::PROJECTION..o::PROJECTION + 16].copy_from_slice(&Matrix4::default().elements);
        let mut inverse = Matrix4::default();
        inverse.make_rotation_y(0.4);
        output[o::INVERSE..o::INVERSE + 16].copy_from_slice(&inverse.elements);
        camera.accept_camera(&output);
        let displayed = *camera.snapshot();
        camera.follow([100., 200., 300.], 0.5, -0.2, 0.1);
        camera.present(0.5);
        assert_eq!(camera.position, [4., 8., 12.]);
        assert_eq!(camera.subject_eye(), [100., 200., 300.]);
        assert_eq!(&camera.snapshot().values[..32], &displayed.values[..32]);
        assert!((camera.aim()[0] - 0.5).abs() < 1e-14);
        assert_eq!(camera.aim()[1], -0.2);
        assert_eq!(camera.snapshot().values[camera.slots[2]], 0.1);
    }
    #[test]
    fn render_scale_applies_once_to_device_pixels_and_keeps_the_adaptive_floor(){
        assert_eq!(render_extent([2512,1500],1.5,1.),[3768,2250]);
        assert_eq!(render_extent([2512,1500],1.5,0.5),[1884,1125]);
        assert_eq!(render_extent([2512,1500],0.25,0.5),[628,375]);
        // The adaptive floor: 720 lines or half the window, never below the player's own scale.
        assert_eq!(render_extent([1920,1080],1.,0.5),[1280,720]);
        assert_eq!(render_extent([1920,996],0.35,0.5),[672,349]);
        assert_eq!(render_extent([3840,2160],1.,0.5),[1920,1080]);
        assert_eq!(render_extent([1280,720],1.,0.5),[1280,720]);
    }
    #[test]
    fn dynamic_resolution_shrinks_only_when_the_scene_is_what_costs(){
        // 60 fps budget; a 1080p window drawn at full scale, floor 2/3.
        let b=1000./60.;let floor=2./3.;
        // The scene is most of a slow frame: shrinking can reach the line.
        assert!(resolution_can_help(20.,16.,1.,floor,b));
        // A slow frame made of window-size work (an interface layer, the stretch): it cannot.
        assert!(!resolution_can_help(20.,6.,1.,floor,b));
        // Sixty is out of reach, but the floor takes a third off the frame: worth it.
        assert!(resolution_can_help(28.,16.,1.,floor,b));
        // Already at the floor: nothing left to take.
        assert!(!resolution_can_help(20.,16.,floor,floor,b));
        // Under the line, or no split measured: the controller decides as before.
        assert!(resolution_can_help(10.,2.,1.,floor,b));
        assert!(resolution_can_help(20.,f64::NAN,1.,floor,b));
    }
    #[test]
    fn the_particle_depth_target_keeps_the_scene_size_up_to_the_window_and_the_window_size_above(){
        assert_eq!(particle_depth_extent([3840,2108],[2560,1405]),[2560,1405]);
        assert_eq!(particle_depth_extent([2560,1405],[2560,1405]),[2560,1405]);
        // At or below the window's size the temporal upscaler fetches it pixel by pixel.
        assert_eq!(particle_depth_extent([1280,703],[2560,1405]),[1280,703]);
        assert_eq!(particle_depth_extent([0,0],[2560,1405]),[1,1]);
    }
    #[test]
    fn the_reduced_far_image_is_half_the_scene_and_never_empty(){
        assert_eq!(far_extent([1920,1080],[1920,1080],true),[960,540]);
        assert_eq!(far_extent([3840,2160],[3840,2160],true),[1920,1080]);
        // Never fewer than 540 lines: Minimum's 960x540 scene keeps a full-size far image.
        assert_eq!(far_extent([1280,720],[1280,720],true),[960,540]);
        assert_eq!(far_extent([960,540],[960,540],true),[960,540]);
        assert_eq!(far_extent([480,270],[480,270],true),[480,270]);
        assert_eq!(far_extent([1,1],[1,1],true),[1,1]);
        assert_eq!(far_extent([1920,1080],[1920,1080],false),[1920,1080]);
        // Above the window's own size the far image stops at the window's
        // size, reduced or not; at or below it the scene's size stands.
        assert_eq!(far_extent([3840,2108],[2560,1405],false),[2560,1405]);
        assert_eq!(far_extent([3840,2108],[2560,1405],true),[1280,703]);
        assert_eq!(far_extent([1920,1080],[2560,1405],false),[1920,1080]);
    }

    #[test]
    fn a_2005_map_blooms_with_its_effect_packs_hdr_block_and_its_glow_is_threefold() {
        let pack = bfe_content::json::parse(
            r#"{"hdr":{"Enable":1,"DownSizeFactor":0.4,"NumBloomPasses":3.7,"MaxTotalWeight":1.3,"GlowThreshold":0.6,"GlowFactor":1.5}}"#,
        ).unwrap();
        let bloom = swbf2_bloom(&pack);
        assert_eq!(bloom, Swbf2Bloom { threshold: 0.6, factor: 1.5, passes: 3., weight: 1.3, downsize: 0.4 });
        // A map without its own HDR effect (Mos Eisley) blooms with the game's values, as the
        // 2005 game does; a map naming some values keeps the game's for the rest.
        let none = bfe_content::json::parse(r#"{"hdr":null,"spaceDust":{}}"#).unwrap();
        assert_eq!(swbf2_bloom(&none), SWBF2_BLOOM);
        assert_eq!(SWBF2_BLOOM, Swbf2Bloom { threshold: 0.5, factor: 1., passes: 5., weight: 1.2, downsize: 0.25 });
        let older = bfe_content::json::parse(r#"{"spaceDust":{}}"#).unwrap();
        assert_eq!(swbf2_bloom(&older), SWBF2_BLOOM);
        let partial = bfe_content::json::parse(r#"{"hdr":{"GlowThreshold":0.6}}"#).unwrap();
        assert_eq!(swbf2_bloom(&partial), Swbf2Bloom { threshold: 0.6, ..SWBF2_BLOOM });
        let (l2, _) = build_light2(&serde_json::json!({}), &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_META + 1], 3.);
    }

    #[test]
    fn a_2005_battle_blooms_by_light_bloom_and_a_2004_battle_by_bloom_and_glow() {
        // 2005: the map's bloom, by the Light Bloom setting alone.
        assert!(battle_bloom(true, true, false, true));
        assert!(!battle_bloom(true, true, true, false));
        assert!(!battle_bloom(true, false, true, true));
        // 2004: the bloom and glow setting alone, as before.
        assert!(battle_bloom(false, false, true, false));
        assert!(!battle_bloom(false, false, false, true));
        // A fresh settings folder on any computer: the 2005 map blooms whatever quality preset
        // a new install measures and picks, and the 2004 bloom keeps each preset's value.
        for (renderer, fill, bloom_2004) in [
            ("Intel(R) HD Graphics 3000", None, false),
            ("a slow card", Some(9.), false),
            ("a middle card", Some(0.9), false),
            ("a fast card", Some(0.02), true),
        ] {
            let mut store = bfe_interface::settings::Settings::new();
            store.fresh = true;
            let gpu = bfe_interface::settings::classify_gpu(renderer, "");
            store.adopt_hardware_defaults(Some(&gpu), None);
            if let Some(preset) = fill.and_then(crate::desktop_paths::measured_preset) {
                store.set("performancePreset", preset);
            }
            assert_eq!(store.get_bool("bloom"), bloom_2004, "{renderer}");
            assert!(battle_bloom(true, true, store.get_bool("bloom"), store.get_bool("bloomSwbf2")), "{renderer}");
        }
    }
    #[test]
    fn a_mods_look_has_its_passes_from_the_scenes_load() {
        // A live battle with a mod's look: bound while it loads, with no bloom of the game's, so a
        // bench frame that never applies the post settings draws the look, not a black window.
        assert_eq!(post_at_load(true, true, true), Some(false));
        // A 2005 still shows the game's bloom, look or not; a live battle without a look waits
        // for its settings, as before.
        assert_eq!(post_at_load(true, false, true), Some(true));
        assert_eq!(post_at_load(true, false, false), Some(true));
        assert_eq!(post_at_load(true, true, false), None);
        assert_eq!(post_at_load(false, true, false), None);
        assert_eq!(post_at_load(false, false, false), None);
    }
    #[test]
    fn each_enhanced_sky_and_ground_change_steps_aside_for_the_mods_own() {
        use bfe_content::mods_changes::ModChanges;
        use std::collections::BTreeSet;
        let record = |files: &[&str], keys: &[(&str, &str, Option<&[&str]>)]| {
            let mut changes = ModChanges { files: files.iter().map(|f| f.to_string()).collect(), ..Default::default() };
            for (file, key, entries) in keys {
                let entries = entries.map(|e| e.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>());
                changes.keys.entry(file.to_string()).or_default().insert(key.to_string(), entries);
            }
            changes
        };
        // Every mod off (the library has no record): nothing steps aside.
        assert_eq!(ModOwn::read(&ModChanges::default(), "abc1"), ModOwn::default());
        // A map the mod drew whole (every file its own): each Enhanced change steps aside.
        let whole = record(
            &["maps/abc1/map.json", "maps/abc1/terrain_weights.bin", "maps/abc1/sky/flyers.json", "common/sky/suns.json"],
            &[("common/sky/suns.json", "maps", Some(&["abc1", "xyz2"][..]))],
        );
        assert_eq!(ModOwn::read(&whole, "ABC1"), ModOwn { ground: true, sky: true, sun: true, flyers: true });
        // A game map the mod changed only the water of (and another map's sun): the Enhanced sky,
        // sun and ground stay.
        let water = record(
            &["maps/def3/map.json", "common/sky/suns.json"],
            &[("maps/def3/map.json", "water", None), ("common/sky/suns.json", "maps", Some(&["abc1"][..]))],
        );
        assert_eq!(ModOwn::read(&water, "def3"), ModOwn::default());
        // Its painted ground and its sky entry, each on its own.
        for path in ["maps/def3/terrain_weights.bin", "maps/def3/terrain_weights_1.bin"] {
            let ground = record(&[path], &[]);
            assert_eq!(ModOwn::read(&ground, "def3"), ModOwn { ground: true, ..Default::default() });
        }
        let sky = record(&["maps/def3/map.json"], &[("maps/def3/map.json", "sky", None)]);
        assert_eq!(ModOwn::read(&sky, "def3"), ModOwn { sky: true, ..Default::default() });
    }
    #[test]
    fn build_light2_selects_non_primary_global_directional_as_fallback() {
        let map = serde_json::json!({
            "globalLights": {"light1": "main_sun"},
            "lights": [
                {"name": "main_sun", "type": "directional", "direction": [0.0, -1.0, 0.0], "color": [1.0, 1.0, 1.0]},
                {"name": "rim_fill", "type": "directional", "direction": [0.0, 1.0, 0.0], "color": [0.25, 0.5, 0.75]}
            ]
        });
        let world = bfe_content::json::parse("{}").unwrap();
        let (l2, metas) = build_light2(&map, &world, None);
        assert_eq!(l2[shader::LIGHT2_BACK_DIR..shader::LIGHT2_BACK_DIR + 4], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(l2[shader::LIGHT2_BACK_COLOR..shader::LIGHT2_BACK_COLOR + 3], [0.25, 0.5, 0.75]);
        assert_eq!(l2[shader::LIGHT2_META], 0.0);
        assert!(metas.is_empty());
    }

    #[test]
    fn build_light2_encodes_box_and_sphere_regions_and_regional_shadow_selection() {
        let map = serde_json::json!({
            "lights": [
                {"name": "bay_lamp", "type": "directional", "direction": [0.0, -1.0, 0.0], "color": [0.6, 0.6, 0.6], "region": "bay_box", "castShadow": true}
            ]
        });
        let world = bfe_content::json::parse(r#"{"regions":[
            {"type":"box","name":"bay_box","size":[20,10,20]},
            {"type":"sphere","name":"shadow directional=0","size":[15,0,0]}
        ]}"#).unwrap();
        let (l2, metas) = build_light2(&map, &world, None);
        assert_eq!(l2[shader::LIGHT2_META], 2.0);
        // Slot 0: box with non-negative half-extents.
        assert_eq!(&l2[shader::LIGHT2_REGION_HALF..shader::LIGHT2_REGION_HALF + 3], &[20.0, 10.0, 20.0]);
        // Slot 1: sphere encoded as [radius, -1.0, 0.0].
        assert_eq!(&l2[shader::LIGHT2_REGION_HALF + 4..shader::LIGHT2_REGION_HALF + 7], &[15.0, -1.0, 0.0]);
        assert_eq!(l2[shader::LIGHT2_REGION_AMB_TOP + 4 + 3], 0.0);
        // Inside both the shadow suppression sphere and the bay box -> regional shadow activates.
        let active = select_regional_shadow(&metas, [0.0, 0.0, 0.0], SHADOW_REGION_SLOTS).expect("regional shadow inside bay");
        assert_eq!(active.slot, 0);
        assert_eq!(active.volume.half, metas[0].half);
        assert_eq!(active.volume.inverse, metas[0].inverse);
        // Outside the suppression sphere -> global sun shadows stay active.
        assert!(select_regional_shadow(&metas, [19.0, 0.0, 0.0], SHADOW_REGION_SLOTS).is_none());

        // Noncasting lights retain their lighting order even when the
        // first shadowing lamp follows the GL cache's four slots.
        let mut room = [metas[1]; SHADOW_REGION_SLOTS + 1];
        room[SHADOW_REGION_SLOTS] = metas[0];
        for (slot, r) in room.iter_mut().enumerate() { r.slot = slot; }
        let choose = |room: &[LightRegionMeta]| {
            select_regional_shadow(room, [0.; 3], shader::MAX_LIGHT_REGIONS).map(|r| r.slot)
        };
        assert!(select_regional_shadow(&room, [0.; 3], SHADOW_REGION_SLOTS).is_none());
        assert_eq!(choose(&room), Some(4));
        room[4].slot = usize::MAX;
        assert_eq!(choose(&room), None);
    }

    #[test]
    fn the_2005_far_scene_reads_one_value_as_a_range_and_a_zero_start_as_none() {
        let map = |far: serde_json::Value| serde_json::json!({"distance": {"nearScene": [20.0, 30.0, 60.0, 80.0], "farScene": far, "lowRes": {"maxDistance": 1500.0}}});
        // Dagobah, Naboo (one value 0) and Yavin 4 (0, 0): no far scene; the far image ends with the near scene.
        assert_eq!(far_scene_reach(&map(serde_json::json!([0.0])), true), 80.);
        assert_eq!(far_scene_reach(&map(serde_json::json!([0.0, 0.0])), true), 80.);
        // Mygeeto's one value 1000: 500 to 1500.
        assert_eq!(far_scene_reach(&map(serde_json::json!([1000.0])), true), 1500.);
        assert_eq!(far_scene_reach(&map(serde_json::json!([450.0, 1000.0])), true), 1500., "low-detail ground reaching further");
        assert_eq!(far_scene_reach(&map(serde_json::json!([5000.0, 5000.0])), true), 5000.);
        // The 2004 game as before.
        assert_eq!(far_scene_reach(&map(serde_json::json!([0.0])), false), 3000.);
        assert_eq!(far_scene_reach(&map(serde_json::json!([400.0, 1400.0])), false), 1400.);
    }

    #[test]
    fn ground_reach_circles_every_post_and_spawn_point() {
        let map = serde_json::json!({
            "distance": {"nearScene": [60.0, 170.0, 70.0, 220.0]},
            "commandPosts": [{"matrix": [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -100.0, 5.0, 0.0, 1.0]}],
            "spawns": {"cp1": [[100.0, 2.0, 0.0, 0.5], [0.0, 2.0, 60.0, 0.5]]},
        });
        assert_eq!(ground_reach(&map, false), Some([0.0, 30.0, (100.0f64 * 100.0 + 30.0 * 30.0).sqrt(), 220.0]));
        assert_eq!(ground_reach(&map, true), ground_reach(&map, false));
        // No near-scene range, or nothing that marks the battlefield: no rule.
        assert_eq!(ground_reach(&serde_json::json!({"commandPosts": [], "spawns": {}, "distance": {"nearScene": [60.0, 170.0, 70.0, 220.0]}}), true), None);
        assert_eq!(ground_reach(&serde_json::json!({"spawns": {"cp1": [[1.0, 2.0, 3.0]]}}), true), None);
        // A 2005 map with flat water and a far scene past its own range keeps the rule (its water
        // sheets follow it too), as Kashyyyk does.
        let mut wet = map.clone();
        wet["water"] = serde_json::json!({"height": 0.0});
        wet["distance"]["farScene"] = serde_json::json!([5000.0, 5000.0]);
        assert_eq!(ground_reach(&wet, true), ground_reach(&map, true));
        // One whose far scene does not reach past its own range (Dagobah, Felucia, Naboo, Yavin 4)
        // keeps the whole view distance, and so does a 2004 map with water.
        for far in [serde_json::json!([0.0]), serde_json::json!([0.0, 0.0]), serde_json::json!([10.0, 20.0])] {
            wet["distance"]["farScene"] = far;
            assert_eq!(ground_reach(&wet, true), None);
        }
        wet["distance"]["farScene"] = serde_json::json!([5000.0, 5000.0]);
        assert_eq!(ground_reach(&wet, false), None);
    }

    #[test]
    fn only_a_2004_sky_fogs_the_far_scene_by_its_low_resolution_terrain() {
        let map = serde_json::json!({"distance": {"lowRes": {"fog": [51.0, 102.0, 204.0], "fogRange": [300.0, 1100.0]}}});
        assert_eq!(far_fog(&map, false), (Some([0.2, 0.4, 0.8]), [300.0, 1100.0]));
        assert_eq!(far_fog(&map, true), (None, [1e9, 2e9]));
    }

    #[test]
    fn a_2005_far_scene_goes_on_in_the_near_scenes_fog() {
        let mut map = serde_json::json!({"distance": {"lowRes": {"fog": [51.0, 102.0, 204.0], "fogRange": [300.0, 1100.0]}},
            "lighting": {"fogColor": [0.0, 0.0, 51.0, 128.0], "fogNear": -100.0, "fogFar": 2700.0}});
        assert_eq!(far_fog(&map, true), (Some([0., 0., 0.2]), [-100., 2700.]));
        // The same colour at the same depth on both sides of the near scene's end.
        let (l2, _) = build_light2(&map, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_COLOR..shader::LIGHT2_NEAR_FOG_COLOR + 3], [0., 0., 0.2]);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_RANGE..shader::LIGHT2_NEAR_FOG_RANGE + 2], [-100., 2700.]);
        assert_eq!(far_fog(&map, false).1, [300., 1100.]);
        // A range that does not open is no fog.
        map["lighting"]["fogFar"] = serde_json::json!(-100.0);
        assert_eq!(far_fog(&map, true), (None, [1e9, 2e9]));
    }

    #[test]
    fn hoth_extended_distance_keeps_snow_visible_and_restores_original_fog() {
        let mut camera = MapCamera::new([0.; 3], [1280, 720]).unwrap();
        let mut map = serde_json::json!({"name": "hot1", "distance": {
            "nearScene": [90., 250., 120., 300.],
            "lowRes": {"fog": [201., 200., 206.], "fogRange": [30., 1000.]}
        }});
        let at = bfe_render::cameras::layout::shader_frame::FOG_RANGE;
        environment(&mut camera, &map, false);
        for (end, fog) in [(300., 1000.), (1200., 4000.), (1200., 4000.), (600., 2000.), (120., 1000.), (300., 1000.)] {
            camera.set_view_range([0., end], end.max(300.));
            assert_eq!(camera.snapshot().values[at..at + 2], [30., fog]);
        }
        environment(&mut camera, &map, true);
        camera.set_view_distance([1000., 1200.]);
        assert_eq!(camera.snapshot().values[at..at + 2], [1e9, 2e9]);
        map["distance"]["lowRes"]["fogRange"][1] = 800.into();
        environment(&mut camera, &map, false);
        camera.set_view_distance([1000., 1200.]);
        assert_eq!(camera.snapshot().values[at..at + 2], [30., 800.]);
    }

    #[test]
    fn build_light2_encodes_near_scene_fog_when_range_opens() {
        let off = serde_json::json!({"lighting": {"fogColor": [10.0, 20.0, 30.0], "fogNear": 0.0, "fogFar": 0.0}});
        let (l2, _) = build_light2(&off, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_COLOR + 3], 0.0);

        let ridge = serde_json::json!({"lighting": {"fogColor": [102.0, 153.0, 204.0], "fogNear": 80.0, "fogFar": 600.0}});
        let (l2, _) = build_light2(&ridge, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_COLOR..shader::LIGHT2_NEAR_FOG_COLOR + 4], [0.4, 0.6, 0.8, 1.0]);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_RANGE..shader::LIGHT2_NEAR_FOG_RANGE + 2], [80.0, 600.0]);

        let marsh = serde_json::json!({"lighting": {"fogColor": [51.0, 102.0, 51.0, 128.0], "fogNear": -15.0, "fogFar": 75.0}});
        let (l2, _) = build_light2(&marsh, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_COLOR..shader::LIGHT2_NEAR_FOG_COLOR + 4], [0.2, 0.4, 0.2, 1.0]);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_RANGE..shader::LIGHT2_NEAR_FOG_RANGE + 2], [-15.0, 75.0]);

        // Dagobah: no distance fog, fog by height (clear above -1.7, full below -5).
        let swamp = serde_json::json!({"lighting": {"fogColor": [95.0, 111.0, 126.0], "fogNear": 0.0, "fogFar": 0.0, "fogHeight": [-1.7, -5.0]}});
        let (l2, _) = build_light2(&swamp, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_COLOR + 3], 1.0);
        assert_eq!(l2[shader::LIGHT2_NEAR_FOG_RANGE..shader::LIGHT2_NEAR_FOG_RANGE + 4], [1e9, 2e9, -1.7, -5.0]);
    }

    #[test]
    fn build_light2_encodes_terrain_light_flags_and_shadow_intensity() {
        let night = serde_json::json!({
            "globalLights": {"light1": "moon", "light2": "moon_fill"},
            "lighting": {"backDirection": [0.0, 1.0, 0.0], "backColor": [60.0, 60.0, 70.0]},
            "lights": [
                {"name": "moon", "type": "directional", "direction": [0.0, -0.6, 0.8], "color": [0.4, 0.4, 0.5]},
                {"name": "moon_fill", "type": "directional", "static": true, "direction": [0.0, 1.0, 0.0], "color": [0.2, 0.2, 0.2]}
            ]
        });
        let (l2, _) = build_light2(&night, &bfe_content::Value::Null, None);
        assert_eq!(l2[shader::LIGHT2_TERRAIN_LIGHT..shader::LIGHT2_TERRAIN_LIGHT + 4], [1.0, 0.0, 0.0, -1.0]);

        let glacier = serde_json::json!({
            "globalLights": {"light1": "key"},
            "lights": [
                {"name": "key", "type": "directional", "static": true, "castShadow": true, "direction": [0.0, -0.8, 0.6], "color": [1.0, 1.0, 1.0]}
            ]
        });
        let (l2, _) = build_light2(&glacier, &bfe_content::Value::Null, Some(0.35));
        assert_eq!(l2[shader::LIGHT2_TERRAIN_LIGHT..shader::LIGHT2_TERRAIN_LIGHT + 4], [0.0, 1.0, 0.0, 0.35]);

        let pack = bfe_content::json::parse(r#"{"shadowIntensity":0.25}"#).unwrap();
        assert_eq!(swbf2_shadow_intensity(&pack), Some(0.25));
        let clamp = bfe_content::json::parse(r#"{"shadowIntensity":2.5}"#).unwrap();
        assert_eq!(swbf2_shadow_intensity(&clamp), Some(1.0));
        let none = bfe_content::json::parse(r#"{"shadowIntensity":null}"#).unwrap();
        assert_eq!(swbf2_shadow_intensity(&none), None);
    }

    #[test]
    fn a_world_whose_lights_fit_keeps_one_table_wherever_the_eye_is() {
        let light = StaticLocal { position: [0.0; 3], range: 5.0, color: [1.0; 3], direction: [0.0, -1.0, 0.0], cos_inner: 1.0, cos_outer: -2.0, spot: false };
        let mut locals = vec![light; 3];
        locals[2].position = [500.0, 0.0, 0.0];
        assert_eq!(nearest_locals(&locals, [500.0, 0.0, 0.0]), vec![0, 1, 2]);
        assert_eq!(nearest_locals(&locals, [-900.0, 3.0, 7.0]), vec![0, 1, 2]);
        let many = vec![light; shader::MAX_LOCAL_LIGHTS + 1];
        assert_eq!(nearest_locals(&many, [0.0; 3]).len(), shader::MAX_LOCAL_LIGHTS);
        // A box region's sphere holds its corners and half its band.
        let r = region_bound([3.0, 4.0, 0.0], false, 0.0, 2.0);
        assert!((r - (16.0f64 + 25.0 + 1.0).sqrt()).abs() < 0.02);
        assert!((region_bound([7.0, 0.0, 0.0], true, 7.0, 2.0) - 8.0).abs() < 0.02);
        // When a map carries more than MAX_LIGHT_REGIONS shade regions, a large
        // adjacent room whose edge is 4 m from the eye beats smaller boxes
        // whose centres happen to sit closer than the room's centre.
        let make_region = |x: f64, radius: f64| {
            let mut inv = Matrix4::default().elements;
            inv[12] = -x;
            LightRegionMeta {
                slot: usize::MAX,
                inverse: inv,
                half: [radius, 0.0, 0.0],
                is_sphere: true,
                radius,
                dir0_scale: 0.5,
                shadow_dir: None,
                centre: [x, 0.0, 0.0],
                bound: radius + 1.25,
                encoded_half: [radius, -1.0, 0.0, 2.5],
                amb_top: [0.3, 0.3, 0.3, 0.5],
                amb_bot: [0.2, 0.2, 0.2, 1.0],
                region_dir: [0.0, -1.0, 0.0, 0.0],
                region_dir_col: [0.0, 0.0, 0.0, 1.0],
            }
        };
        let mut regions: Vec<LightRegionMeta> = (0..shader::MAX_LIGHT_REGIONS)
            .map(|i| make_region(35.0 + i as f64 * 0.1, 2.0))
            .collect();
        let hangar = regions.len();
        regions.push(make_region(56.0, 50.0));
        let chosen = nearest_regions(&regions, [0.0, 0.0, 0.0]);
        assert_eq!(chosen.len(), shader::MAX_LIGHT_REGIONS);
        assert_eq!(chosen[0], hangar);
    }

    #[test]
    fn collect_static_locals_keeps_points_and_spots_with_positive_range() {
        let map = serde_json::json!({
            "lights": [
                {"name": "zero_range", "type": "point", "position": [1.0, 2.0, 3.0], "range": 0.0, "color": [1.0, 1.0, 1.0]},
                {"name": "beacon", "type": "point", "position": [-4.0, 5.0, 6.0], "range": 12.0, "color": [0.9, 0.4, 0.2]},
                {"name": "lamp", "type": "spot", "static": true, "position": [0.0, 8.0, 0.0], "direction": [0.0, -2.0, 0.0], "range": 10.0, "color": [1.0, 0.2, 0.2], "cone": [0.5, 1.0]},
                {"name": "sun", "type": "directional", "direction": [0.0, -1.0, 0.0], "color": [1.0, 1.0, 1.0]}
            ]
        });
        let locals = collect_static_locals(&map);
        assert_eq!(locals.len(), 2);
        assert_eq!(locals[0].position, [-4.0, 5.0, 6.0]);
        assert_eq!(locals[0].range, 12.0);
        assert_eq!(locals[0].color, [0.9, 0.4, 0.2]);
        assert!(!locals[0].spot);
        assert!(locals[1].spot);
        assert_eq!(locals[1].direction, [0.0, -1.0, 0.0]);
        assert!((locals[1].cos_inner - 0.25f64.cos()).abs() < 1e-12);
        assert!((locals[1].cos_outer - 0.5f64.cos()).abs() < 1e-12);
        // The beacon reaches an eye at its own position; both pack, the
        // point marked with the -2 outer cosine, unused slots zeroed.
        let chosen = nearest_locals(&locals, [-4.0, 5.0, 6.0]);
        assert_eq!(chosen, vec![0, 1]);
        let mut l2 = [0.0f64; shader::LIGHT2_FLOATS];
        pack_locals(&mut l2, &locals, &chosen);
        assert_eq!(l2[shader::LIGHT2_LOCAL_META], 2.0);
        assert_eq!(&l2[shader::LIGHT2_LOCAL_SPHERE..shader::LIGHT2_LOCAL_SPHERE + 4], &[-4.0, 5.0, 6.0, 12.0]);
        assert_eq!(&l2[shader::LIGHT2_LOCAL_COLOR..shader::LIGHT2_LOCAL_COLOR + 4], &[0.9, 0.4, 0.2, -2.0]);
        assert_eq!(l2[shader::LIGHT2_LOCAL_SPHERE + 8], 0.0);
        // A Static spot lights world surfaces too (the posts' red pools in the game).
        assert_eq!(&l2[shader::LIGHT2_LOCAL_SPHERE + 4..shader::LIGHT2_LOCAL_SPHERE + 8], &[0.0, 8.0, 0.0, 10.0]);
    }

    #[test]
    #[ignore = "requires prepared 2005 missions"]
    fn developer_scene_prepares_placed_objects_from_the_selected_family() {
        use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
        for (map, era, mode, side) in [("tat2", "gcw", "eli", "all"), ("spa6", "cw", "ass", "rep")] {
            let options = Options {
                family: bfe_content::GameFamily::Swbf2, mode: mode.into(), practice_target: None,
                map: map.into(), seed: 59, side: side.into(), unit: None, enhanced: false,
                heroes: false, name: None, bots: Bots::read("classic", "medium", "full"),
            };
            let selection = MissionSelection {
                family: bfe_content::GameFamily::Swbf2, map: map.into(), era: era.into(),
                mode: mode.into(), seed: options.seed,
            };
            let (_, journal) = crate::local::launch::Prepared::developer_mission(
                &root, &options, &selection, MissionPreferences::default(),
            ).unwrap();
            let textures = TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
            let scene = Scene::prepare_developer_mission(&root, &journal.resources, textures).unwrap();
            assert!(!scene.placed.parts.is_empty());
            let predicted = scene.content.content.battle.world.get("mission").unwrap().get("maxFlyHeight").unwrap().as_f64();
            assert_eq!(predicted, Some(journal.resources.max_fly_height));
            assert_ne!(predicted, Some(200.0));
            println!("Developer scene {map} placed parts={}", scene.placed.parts.len());
        }
    }

}
