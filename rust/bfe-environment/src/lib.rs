#![forbid(unsafe_code)]

//! The destruction and weather presentation phase. The client writes scalar
//! commands (a birth, an arc), the world matrices of the objects arcs hang
//! from and the frame's time into fixed blocks; one call per frame advances
//! the pooled state and leaves instance records the renderer draws, in
//! the frame buffer.

pub mod atmosphere;
pub mod common;
pub mod content;
pub mod admission;
pub mod publication;
#[allow(dead_code)]
mod effect_layout;
pub mod cover;
pub mod destruction;
pub mod debris;
pub mod environment;
pub mod fx;
pub mod layout;
pub mod random;
pub mod sky;
pub mod solver;
pub mod weather;
pub mod snow;
pub mod surfaces;
pub mod surface_policy;
pub mod water_draw;
pub mod shore;
pub mod surface_math;
pub mod wakes;
pub mod storm;
pub mod lightning;

pub use destruction::Destruction;
pub use fx::Fx;

/// The atmosphere phase and the blocks it shares with the client.
// The atmosphere phase and the blocks it shares with the client: the client writes
// the configuration (once) and the camera (each frame) and reads each batch's
// records and the camera axes.
pub struct AtmospherePhase {
    pub config: Vec<f64>,
    pub instances: Vec<f64>,
    pub view: Vec<f64>,
    pub result: Vec<f64>,
    pub camera: common::Camera,
    pub atmosphere: Option<atmosphere::Atmosphere>,
}

impl AtmospherePhase {
    /// Blocks for a fog (or not) and `classes` dust classes with `instances`
    /// objects in all; the client fills config and instances, then `start`s.
    pub fn new(classes: usize, instances: usize, fog: bool) -> AtmospherePhase {
        let batches = classes + usize::from(fog);
        AtmospherePhase {
            config: vec![0.0; layout::atmosphere_config::STRIDE + classes * layout::dust_config::STRIDE],
            instances: vec![0.0; instances * 3],
            view: vec![0.0; layout::view::STRIDE],
            result: vec![0.0; layout::atmosphere_stats::STRIDE + batches * layout::square_batch::STRIDE],
            camera: common::Camera::new(),
            atmosphere: None,
        }
    }

    pub fn start(&mut self) {
        self.atmosphere = Some(atmosphere::Atmosphere::new(&self.config, &self.instances));
    }

    /// The frame's phase (Atmosphere.update). `ground` answers the terrain's
    /// height under a point of the grid (NaN for none).
    pub fn update(&mut self, ground: &mut dyn FnMut(f64, f64) -> f64) {
        self.camera.read(&self.view);
        self.atmosphere.as_mut().expect("start first").update(&self.camera, ground, &mut self.result);
    }
}

/// The snow phase and the blocks it shares with the client.
// The snow phase and its blocks.
pub struct SnowPhase {
    pub config: Vec<f64>,
    pub view: Vec<f64>,
    pub result: Vec<f64>,
    pub camera: common::Camera,
    pub snow: Option<snow::Snow>,
}

impl SnowPhase {
    pub fn new() -> SnowPhase {
        SnowPhase {
            config: vec![0.0; layout::snow_config::STRIDE],
            view: vec![0.0; layout::view::STRIDE],
            result: vec![0.0; layout::snow_result::STRIDE],
            camera: common::Camera::new(),
            snow: None,
        }
    }

    pub fn start(&mut self) {
        self.snow = Some(snow::Snow::new(&self.config));
    }

    /// The frame's phase (Snow.update). `cast` answers a cover cell's height.
    pub fn update(&mut self, cast: &mut dyn FnMut(f64, f64, f64) -> f64) {
        self.camera.read(&self.view);
        let position = self.camera.position;
        self.snow.as_mut().expect("start first").update(&self.camera, position, cast, &mut self.result);
    }
}

impl Default for SnowPhase {
    fn default() -> Self {
        Self::new()
    }
}

/// The sky's flyers phase and the blocks it shares with the client.
// The sky's flyers phase and its blocks.
pub struct SkyPhase {
    time: f64,
    pub config: Vec<f64>,
    pub frame: Vec<f64>,
    pub result: Vec<f64>,
    pub sky: Option<sky::Sky>,
}

impl SkyPhase {
    pub fn new(classes: usize) -> SkyPhase {
        SkyPhase {
            time: 0.0,
            config: vec![0.0; layout::sky_config::STRIDE + classes * layout::sky_class::STRIDE],
            frame: vec![0.0; layout::sky_frame::STRIDE],
            result: vec![0.0; classes * layout::sky_result::STRIDE],
            sky: None,
        }
    }

    pub fn start(&mut self) {
        self.sky = Some(sky::Sky::new(&self.config));
    }

    pub fn update(&mut self) {
        if self.frame[layout::sky_frame::DT] > 0.0 { self.time += self.frame[layout::sky_frame::DT]; }
        self.sky.as_mut().expect("start first").update(&self.frame, &mut self.result);
        for row in self.result.as_chunks_mut::<{ layout::sky_result::STRIDE }>().0 { row[layout::sky_result::TIME] = self.time; }
    }
}

/// The rain phase and the blocks it shares with the client.
// The rain phase and its blocks: the drops' seeds and the sheets' texture are
// made here once.
pub struct WeatherPhase {
    pub weather: weather::Weather,
    pub frame: Vec<f64>,
    pub result: Vec<f64>,
    /// The drops' seeds (`capacity` of them), the mist's, and the sheets'
    /// streak texture.
    pub seeds: Vec<f32>,
    pub mist: Vec<f32>,
    pub streaks: Vec<u8>,
}

impl WeatherPhase {
    pub fn new(capacity: usize, enhanced: bool, range: f64, size: usize) -> WeatherPhase {
        let mut phase = WeatherPhase {
            weather: weather::Weather::new(enhanced, range, size),
            frame: vec![0.0; layout::weather_frame::STRIDE],
            result: vec![0.0; layout::weather_result::STRIDE],
            seeds: vec![0.0; capacity * 4],
            mist: vec![0.0; layout::rain::MIST * 4],
            streaks: vec![0; layout::rain::STREAK_SIZE * layout::rain::STREAK_SIZE * 4],
        };
        weather::seeds(&mut phase.seeds);
        weather::seeds(&mut phase.mist);
        weather::streaks(&mut phase.streaks);
        phase
    }

    pub fn update(&mut self, height: &mut dyn FnMut(f64, f64, f64) -> f64, cast: &mut dyn FnMut(f64, f64, f64) -> weather::Impact) {
        self.weather.update(&self.frame, height, cast, &mut self.result);
    }
}

/// The placed effects' visibility phase and the blocks it shares with the client.
// The placed effects' visibility phase and its blocks.
pub struct EnvironmentPhase {
    pub wakes: wakes::Wakes,
    time: f64,
    mode: Option<bool>,
    pub handles: Vec<f64>,
    pub config: Vec<f64>,
    pub view: Vec<f64>,
    pub frame: Vec<f64>,
    pub result: Vec<f64>,
    pub camera: common::Camera,
    pub visibility: Option<environment::Visibility>,
    count: usize,
}

impl EnvironmentPhase {
    pub fn new(count: usize) -> EnvironmentPhase {
        EnvironmentPhase {
            wakes: wakes::Wakes::new(), time: 0.0, mode: None, handles: vec![0.0; count],
            config: vec![0.0; count * layout::environment_instance::STRIDE],
            view: vec![0.0; layout::view::STRIDE],
            frame: vec![0.0; layout::environment_frame::STRIDE],
            result: vec![0.0; layout::environment_result::STRIDE + count * 4],
            camera: common::Camera::new(),
            visibility: None,
            count,
        }
    }

    pub fn start(&mut self) {
        self.visibility = Some(environment::Visibility::new(&self.config, self.count));
    }

    pub fn update(&mut self) {
        self.camera.read(&self.view);
        let dt = self.frame[layout::environment_frame::DT].clamp(0.0, 0.1);
        self.time += dt;
        let (reach, enhanced) = (v8math::max(90.,self.frame[layout::environment_frame::REACH]), self.frame[layout::environment_frame::ENHANCED] != 0.0);
        self.visibility.as_ref().expect("start first").update(&self.camera, reach, enhanced, &mut self.result);
        let changed = self.mode != Some(enhanced);
        if changed { self.wakes.clear(); }
        let visibility = self.visibility.as_ref().expect("start first");
        self.wakes.frame[layout::wake_frame::DT] = dt;
        if !enhanced { self.wakes.frame[layout::wake_frame::ACTORS] = 0.0; }
        self.wakes.update(|p| visibility.positions.iter().any(|v| {
            let (x,y,z) = (v[0]-p[0],v[1]-p[1],v[2]-p[2]); x*x+y*y+z*z < 144.0
        }));
        self.mode = Some(enhanced);
        // EnvironmentEffects.update's play/kill decisions are records. The client
        // applies them to required particle resources in authored source order.
        for i in 0..self.count {
            let classic = self.config[i*layout::environment_instance::STRIDE + layout::environment_instance::CLASSIC] != 0.0;
            let reset = changed && !classic;
            let playing = self.handles[i] != 0.0 && !reset;
            let eligible = !enhanced || classic;
            let visible = self.result[layout::environment_result::STRIDE+i] != 0.0;
            self.result[layout::environment_result::STRIDE+3*self.count+i] =
                if eligible && visible && !playing { if reset { 2.0 } else { 1.0 } }
                else if (eligible && !visible && playing) || (reset && self.handles[i] != 0.0) { -1.0 } else { 0.0 };
        }
        // FountainWater.update derives its ambient sky in the enclosing phase.
        for (i,bias) in [0.15,0.16,0.2].into_iter().enumerate() {
            self.result[layout::environment_result::SKY+i]=v8math::min(1.,self.frame[layout::environment_frame::AMBIENT_TOP+i]*1.4+bias);
        }
        self.result[layout::environment_result::TIME] = self.time;
        self.result[layout::environment_result::DT] = dt;
        self.result[layout::environment_result::MODE_CHANGED] = f64::from(changed);
        self.result[layout::environment_result::ENHANCED]=f64::from(enhanced);
    }
}
