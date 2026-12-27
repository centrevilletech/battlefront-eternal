//! What a context's driver renders to and takes, asked once when a scene's resources are made.
//! No answer refuses a battle: each one names the next best thing this driver has.
use glow::HasContext;

/// Consume one error from the current context at a diagnostic checkpoint.
pub fn gl_error<C: HasContext>(gl: &C) -> u32 {
    // SAFETY: this query has no data or buffer arguments.
    unsafe { gl.get_error() }
}

/// The developer switch's name in the environment.
pub const SWITCH: &str = "BFE_DEV_DRIVER_WITHOUT";

/// The textures one fragment shader may read on every driver the game runs on: OpenGL 3.3 and
/// OpenGL ES 3.0 both promise 16 and no more.
pub const UNITS_PROMISED: i32 = 16;

/// A developer's switch: the renderer behaves as if the driver had refused what is named, so
/// each fallback can be proved on a driver that has everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Without {
    /// Half-float colour targets.
    pub half_float: bool,
    /// Multisampled half-float colour buffers.
    pub half_float_samples: bool,
    /// A texture's storage made in one call.
    pub storage: bool,
    /// More textures in one fragment shader than every driver promises.
    pub units: bool,
    /// The driver's own multi-draw call (see `multi_draw_draws`).
    pub multi_draw: bool,
    /// Worker context for preparing shared particle shaders.
    pub shared_context: bool,
}

impl Without {
    pub const NAMES: [&'static str; 6] = ["half-float", "half-float-msaa", "texture-storage", "texture-units", "multi-draw", "shared-context"];
    pub const ALL: Self = Self { half_float: true, half_float_samples: true, storage: true, units: true, multi_draw: true, shared_context: true };

    /// The switch's text: names joined by commas, or `all`.
    pub fn named(text: &str) -> Result<Self, String> {
        let mut without = Self::default();
        for name in text.split(',').map(str::trim).filter(|name| !name.is_empty()) {
            match name {
                "half-float" => without.half_float = true,
                "half-float-msaa" => without.half_float_samples = true,
                "texture-storage" => without.storage = true,
                "texture-units" => without.units = true,
                "multi-draw" => without.multi_draw = true,
                "shared-context" => without.shared_context = true,
                "all" => without = Self::ALL,
                _ => return Err(format!("{SWITCH}: \"{name}\" is none of {}, all", Self::NAMES.join(", "))),
            }
        }
        Ok(without)
    }

    /// The switch as the environment has it. A text that names anything else is said and
    /// withholds nothing, so a misspelt switch never passes for a proof.
    pub fn from_environment() -> Self {
        let Ok(text) = std::env::var(SWITCH) else {
            return Self::default();
        };
        Self::named(&text).unwrap_or_else(|error| {
            eprintln!("{error}");
            Self::default()
        })
    }

    pub fn names(self) -> Vec<&'static str> {
        let on = [self.half_float, self.half_float_samples, self.storage, self.units, self.multi_draw, self.shared_context];
        Self::NAMES.into_iter().zip(on).filter(|(_, on)| *on).map(|(name, _)| name).collect()
    }
}

/// Whether the ranges of a large mesh cut in cells (the ground, a map's big buckets of buildings,
/// their shadows and far pictures) go to the driver in one multi-draw call, or each range in a draw
/// call of its own, as every other mesh is drawn. Not on AMD's own driver (vendor "ATI Technologies
/// Inc." on Windows, "Advanced Micro Devices" for its Linux PRO driver): a Windows player on a
/// Radeon 880M saw no ground and none of the big buildings, while everything drawn one call at a
/// time was there, and the one call is all those meshes share. Mesa's driver for the same chips
/// (vendor "AMD") draws them in the one call. `without`: the developer switch's `multi-draw`, so
/// the separate calls are proved on any driver. Nor on Intel's own (`intels_own`).
pub fn multi_draw_draws(vendor: &str, without: Without) -> bool {
    let amd_own = vendor.starts_with("ATI Technologies") || vendor.starts_with("Advanced Micro Devices");
    !amd_own && !intels_own(vendor, cfg!(windows)) && !without.multi_draw
}

/// Intel's own driver, which only Windows has (Mesa's on Linux gives the same vendor). A player's
/// HD Graphics 520 faulted inside it after a battle and took the game with it, with no word of the
/// call that did it. So it is asked for nothing that has another way: no multi-draw call, and no
/// second context sharing the window's (`second_context`).
fn intels_own(vendor: &str, windows: bool) -> bool {
    windows && vendor.starts_with("Intel")
}

/// Whether a battle's particle shaders may be readied in a second context while it loads. Without
/// it they are readied in the window's, as a 2004 battle's always are.
pub fn second_context(vendor: &str, without: Without) -> bool {
    !without.shared_context && !intels_own(vendor, cfg!(windows))
}

/// The next fewer samples to try for a multisampled buffer the driver did not complete: half
/// as many, and under two none.
pub fn fewer(samples: i32) -> i32 {
    let half = samples / 2;
    if half < 2 { 0 } else { half }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Whether a half-float image is a colour target here.
    pub half_float: bool,
    /// The most samples an 8-bit colour buffer takes (0: no multisampling).
    pub samples: i32,
    /// The most samples a half-float colour buffer takes.
    pub half_float_samples: i32,
    /// Whether a texture's storage is made in one call (glTexStorage).
    pub storage: bool,
    /// How many textures one fragment shader may read.
    pub fragment_units: i32,
    /// What the developer switch withholds.
    pub without: Without,
}

impl Limits {
    /// Before the driver is asked, and for a device with no driver behind it: everything.
    pub const UNASKED: Self = Self {
        half_float: true,
        samples: i32::MAX,
        half_float_samples: i32::MAX,
        storage: true,
        fragment_units: i32::MAX,
        without: Without { half_float: false, half_float_samples: false, storage: false, units: false, multi_draw: false, shared_context: false },
    };

    /// As `self`, less what the developer switch withholds.
    pub fn less(mut self, without: Without) -> Self {
        if without.half_float {
            self.half_float = false;
        }
        if without.half_float_samples || !self.half_float {
            self.half_float_samples = 0;
        }
        if without.storage {
            self.storage = false;
        }
        if without.units {
            self.fragment_units = self.fragment_units.min(UNITS_PROMISED);
        }
        self.without = without;
        self
    }

    /// The most samples a colour buffer of the kind takes.
    pub fn samples_for(&self, half_float: bool) -> i32 {
        if half_float { self.half_float_samples } else { self.samples }
    }

    /// The driver completed no more than `samples` on a buffer of the kind: remembered, so the
    /// next target of that kind asks for no more.
    pub fn lower(&mut self, half_float: bool, samples: i32) {
        let most = if half_float { &mut self.half_float_samples } else { &mut self.samples };
        *most = (*most).min(samples.max(0));
    }

    /// The driver completed no half-float colour target: every later one is 8-bit.
    pub fn refuse_half_float(&mut self) {
        self.half_float = false;
        self.half_float_samples = 0;
    }

    /// Asks the driver: its version and extensions for texture storage, its own table for the
    /// samples each kind of buffer takes where it has one, and for the half-float target and
    /// each sample count a small target made and checked, which is the answer that counts.
    pub fn ask(gl: &glow::Context, without: Without) -> Self {
        let version = gl.version();
        let has = |name: &str| gl.supported_extensions().contains(name);
        let since = |major: u32, minor: u32| !version.is_embedded && (version.major, version.minor) >= (major, minor);
        let storage = version.is_embedded || since(4, 2) || has("GL_ARB_texture_storage");
        let tells_samples = version.is_embedded || since(4, 2) || has("GL_ARB_internalformat_query");
        // SAFETY: the context is current on this thread. Every object a probe makes it deletes,
        // the framebuffer bindings it changes are put back, and the errors a refused probe
        // raises are read off so no later check finds them.
        let (half_float, samples, half_float_samples, fragment_units) = unsafe {
            let draw = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let read = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
            // Whether a texture of the format is a complete colour target.
            let draws_into = |internal: u32, kind: u32| {
                let (Ok(target), Ok(texture)) = (gl.create_framebuffer(), gl.create_texture()) else {
                    return false;
                };
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, 4, 4, 0, glow::RGBA, kind, glow::PixelUnpackData::Slice(None));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
                let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.delete_framebuffer(target);
                gl.delete_texture(texture);
                complete
            };
            // Whether a multisampled colour buffer of the format with so many samples is one.
            let takes = |internal: u32, samples: i32| {
                let (Ok(target), Ok(buffer)) = (gl.create_framebuffer(), gl.create_renderbuffer()) else {
                    return false;
                };
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
                gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, internal, 4, 4);
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(buffer));
                let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
                gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                gl.delete_framebuffer(target);
                gl.delete_renderbuffer(buffer);
                complete
            };
            let most = gl.get_parameter_i32(glow::MAX_SAMPLES).max(0);
            // The driver's own table of sample counts for the format, where it keeps one.
            let stated = |internal: u32| {
                if !tells_samples {
                    return most;
                }
                let mut counts = [0];
                gl.get_internal_format_i32_slice(glow::RENDERBUFFER, internal, glow::NUM_SAMPLE_COUNTS, &mut counts);
                if counts[0] < 1 {
                    return 0;
                }
                // The counts come highest first.
                let mut highest = [0];
                gl.get_internal_format_i32_slice(glow::RENDERBUFFER, internal, glow::SAMPLES, &mut highest);
                highest[0].clamp(0, most)
            };
            let taken = |internal: u32| {
                let mut samples = stated(internal);
                while samples > 0 && !takes(internal, samples) {
                    samples = fewer(samples);
                }
                samples
            };
            let half_float = draws_into(glow::RGBA16F, glow::HALF_FLOAT);
            let samples = taken(glow::RGBA8);
            let half_float_samples = if half_float { taken(glow::RGBA16F) } else { 0 };
            let fragment_units = gl.get_parameter_i32(glow::MAX_TEXTURE_IMAGE_UNITS);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, read);
            for _ in 0..16 {
                if gl.get_error() == glow::NO_ERROR {
                    break;
                }
            }
            (half_float, samples, half_float_samples, fragment_units)
        };
        Self { half_float, samples, half_float_samples, storage, fragment_units, without }.less(without)
    }

    /// One line for the log.
    pub fn line(&self) -> String {
        let yes = |on: bool| if on { "yes" } else { "no" };
        let mut line = format!(
            "half-float targets {}, samples {} (half-float {}), texture storage {}, {} textures in a fragment shader",
            yes(self.half_float),
            self.samples,
            self.half_float_samples,
            yes(self.storage),
            self.fragment_units
        );
        let names = self.without.names();
        if !names.is_empty() {
            line.push_str(&format!("; {SWITCH}: without {}", names.join(", ")));
        }
        line
    }
}

/// Whether an active uniform's type is a sampler: one texture read by its stage (an array
/// reads one for each element).
pub fn is_sampler(kind: u32) -> bool {
    matches!(
        kind,
        glow::SAMPLER_2D
            | glow::SAMPLER_3D
            | glow::SAMPLER_CUBE
            | glow::SAMPLER_2D_SHADOW
            | glow::SAMPLER_2D_ARRAY
            | glow::SAMPLER_2D_ARRAY_SHADOW
            | glow::SAMPLER_CUBE_SHADOW
            | glow::INT_SAMPLER_2D
            | glow::INT_SAMPLER_3D
            | glow::INT_SAMPLER_CUBE
            | glow::INT_SAMPLER_2D_ARRAY
            | glow::UNSIGNED_INT_SAMPLER_2D
            | glow::UNSIGNED_INT_SAMPLER_3D
            | glow::UNSIGNED_INT_SAMPLER_CUBE
            | glow::UNSIGNED_INT_SAMPLER_2D_ARRAY
    )
}

/// Whether a stage's text declares the sampler `name` (`uniform ... sampler2D name;`, with or
/// without an array size): the stage a program's active sampler belongs to.
pub fn declares_sampler(source: &str, name: &str) -> bool {
    source.match_indices(name).any(|(at, _)| {
        let before = &source[..at];
        let after = &source[at + name.len()..];
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if before.chars().next_back().is_some_and(word) || after.chars().next().is_some_and(word) {
            return false;
        }
        let statement = before.rfind([';', '{', '}', '\n']).map_or(before, |start| &before[start + 1..]);
        let mut words = statement.split_whitespace();
        words.next() == Some("uniform") && words.any(|word| word.contains("sampler"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_each_refusal_alone_and_together() {
        assert_eq!(Without::named("").unwrap(), Without::default());
        assert_eq!(Without::named("half-float").unwrap(), Without { half_float: true, ..Without::default() });
        assert_eq!(Without::named(" half-float-msaa , texture-units ").unwrap(), Without { half_float_samples: true, units: true, ..Without::default() });
        assert_eq!(Without::named("texture-storage").unwrap().names(), ["texture-storage"]);
        assert_eq!(Without::named("all").unwrap(), Without::ALL);
        assert_eq!(Without::ALL.names(), Without::NAMES);
        // A misspelt switch is an error, never a quiet "nothing withheld".
        assert!(Without::named("half-floats").unwrap_err().contains("half-floats"));
    }

    #[test]
    fn amds_own_driver_draws_each_range_of_a_cut_mesh_by_itself() {
        let none = Without::default();
        // The vendor strings the reports name: AMD's Windows driver, then Mesa's and NVIDIA's.
        assert!(!multi_draw_draws("ATI Technologies Inc.", none));
        assert!(!multi_draw_draws("Advanced Micro Devices, Inc.", none));
        assert!(multi_draw_draws("AMD", none) && multi_draw_draws("Mesa", none) && multi_draw_draws("NVIDIA Corporation", none));
        assert!(!multi_draw_draws("NVIDIA Corporation", Without::named("multi-draw").unwrap()));
    }

    #[test]
    fn intels_windows_driver_gets_neither_multi_draw_nor_a_second_context() {
        assert!(intels_own("Intel", true));
        assert!(!intels_own("Intel", false), "Mesa's driver on Linux");
        assert!(!intels_own("NVIDIA Corporation", true));
        assert_eq!(multi_draw_draws("Intel", Without::default()), !cfg!(windows));
        assert_eq!(second_context("Intel", Without::default()), !cfg!(windows));
        assert!(second_context("NVIDIA Corporation", Without::default()));
        let single = Without::named("multi-draw,shared-context").unwrap();
        assert!(!second_context("Mesa", single));
        assert!(!multi_draw_draws("Mesa", single));
    }

    #[test]
    fn a_driver_without_a_feature_is_given_the_next_best_thing() {
        let driver = Limits { half_float: true, samples: 8, half_float_samples: 8, storage: true, fragment_units: 32, without: Without::default() };
        assert_eq!(driver.less(Without::default()), driver);
        // No half-float targets: no multisampled ones either; 8-bit keeps its samples.
        let plain = driver.less(Without::named("half-float").unwrap());
        assert_eq!((plain.half_float, plain.half_float_samples, plain.samples), (false, 0, 8));
        assert_eq!((plain.samples_for(true), plain.samples_for(false)), (0, 8));
        // Half-float targets, none multisampled.
        let single = driver.less(Without::named("half-float-msaa").unwrap());
        assert_eq!((single.half_float, single.half_float_samples, single.samples), (true, 0, 8));
        let mutable = driver.less(Without::named("texture-storage").unwrap());
        assert!(!mutable.storage && mutable.half_float);
        assert_eq!(driver.less(Without::named("texture-units").unwrap()).fragment_units, UNITS_PROMISED);
        // A driver that promises fewer keeps its own number.
        assert_eq!(Limits { fragment_units: 8, ..driver }.less(Without::ALL).fragment_units, 8);
        assert!(driver.less(Without::ALL).line().ends_with("without half-float, half-float-msaa, texture-storage, texture-units, multi-draw, shared-context"));
        assert_eq!(driver.line(), "half-float targets yes, samples 8 (half-float 8), texture storage yes, 32 textures in a fragment shader");
    }

    #[test]
    fn samples_step_down_by_halves_to_none() {
        assert_eq!([fewer(16), fewer(8), fewer(4), fewer(2), fewer(1), fewer(0)], [8, 4, 2, 0, 0, 0]);
        assert_eq!(fewer(6), 3);
        let mut limits = Limits::UNASKED;
        limits.lower(true, 2);
        limits.lower(true, 4);
        assert_eq!((limits.half_float_samples, limits.samples), (2, i32::MAX));
        limits.refuse_half_float();
        assert_eq!((limits.half_float, limits.samples_for(true)), (false, 0));
    }

    #[test]
    fn a_stage_declares_the_samplers_it_names() {
        let stage = "uniform highp sampler2DShadow cascadeMaps[ 4 ];\nuniform sampler2D map;\n  uniform sampler2D layerMap0; uniform vec4 mapScale;\nvoid main() { vec4 a = texture(farMap, uv); }";
        assert!(declares_sampler(stage, "cascadeMaps"));
        assert!(declares_sampler(stage, "map"));
        assert!(declares_sampler(stage, "layerMap0"));
        // Read but declared elsewhere, a longer name, and a uniform that is no sampler.
        assert!(!declares_sampler(stage, "farMap"));
        assert!(!declares_sampler(stage, "layerMap"));
        assert!(!declares_sampler(stage, "mapScale"));
        assert!(is_sampler(glow::SAMPLER_2D_SHADOW) && is_sampler(glow::SAMPLER_3D) && !is_sampler(glow::FLOAT_VEC4));
    }
}
