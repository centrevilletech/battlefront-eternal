//! One OpenXR session on the window's Vulkan device. The game renders the same
//! simulation snapshot twice. Only these view poses, never the tracking space
//! or the headset's frame clock, cross into the scene.
mod binding;
mod target;

use openxr as xr;
use target::Target;

const STEREO: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;

#[derive(Clone, Copy, Debug)]
pub struct Eye {
    /// Local-space rotation, xyzw.
    pub orientation: [f32; 4],
    /// Local-space eye position in metres, including the eye offset.
    pub position: [f32; 3],
    /// Signed left, right, up and down angles in radians.
    pub fov: [f32; 4],
}

impl From<xr::View> for Eye {
    fn from(view: xr::View) -> Self {
        let p = view.pose.position;
        let q = view.pose.orientation;
        let f = view.fov;
        Self {
            orientation: [q.x, q.y, q.z, q.w],
            position: [p.x, p.y, p.z],
            fov: [f.angle_left, f.angle_right, f.angle_up, f.angle_down],
        }
    }
}

/// An early game-camera sample and the final draw share one wait/begin/end
/// sequence. A VIEW quad remains legal when LOCAL tracking is unavailable.
#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    Skipped,
    Untracked(xr::Time),
    Located {
        time: xr::Time,
        views: [xr::View; 2],
    },
}

impl Pending {
    fn eyes(&self) -> Option<[Eye; 2]> {
        match self {
            Self::Located { views, .. } => Some(views.map(Eye::from)),
            _ => None,
        }
    }
    fn time(&self) -> Option<xr::Time> {
        match self {
            Self::Untracked(time) | Self::Located { time, .. } => Some(*time),
            _ => None,
        }
    }
}

// LOCAL can change between the event and the next predicted display time.
// Keep future changes separate and latch a due reset through menus and skips.
#[derive(Default)]
struct LocalChanges {
    pending: Vec<xr::Time>,
    reset: bool,
}

impl LocalChanges {
    fn schedule(&mut self, space: xr::ReferenceSpaceType, time: xr::Time) {
        if space == xr::ReferenceSpaceType::LOCAL {
            self.pending.push(time);
        }
    }

    fn advance(&mut self, time: xr::Time) {
        let before = self.pending.len();
        self.pending
            .retain(|change| change.as_nanos() > time.as_nanos());
        self.reset |= self.pending.len() != before;
    }

    fn take_reset(&mut self) -> bool {
        std::mem::take(&mut self.reset)
    }
}

pub struct Xr {
    session: xr::Session<xr::Vulkan>,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<xr::Vulkan>,
    local: xr::Space,
    head: xr::Space,
    targets: [Target; 2],
    blend: xr::EnvironmentBlendMode,
    device: wgpu::Device,
    pub(super) running: bool,
    submitted_stereo: bool,
    state: xr::SessionState,
    local_changes: LocalChanges,
    pending: Pending,
}

fn error(step: &'static str) -> impl FnOnce(xr::sys::Result) -> String {
    move |e| format!("OpenXR {step} failed ({e})")
}

impl Xr {
    /// Create the desktop and headset together. Run frame calls, queue
    /// submissions and desktop presentation on the same render thread.
    pub fn new() -> Result<
        (
            wgpu::Instance,
            wgpu::Adapter,
            wgpu::Device,
            wgpu::Queue,
            Self,
        ),
        String,
    > {
        let (instance, system) = binding::headset()?;
        let views = instance
            .enumerate_view_configuration_views(system, STEREO)
            .map_err(error("stereo configuration"))?;
        let [left, right] = views.as_slice() else {
            return Err("OpenXR requires a stereo headset".into());
        };
        let modes = instance
            .enumerate_environment_blend_modes(system, STEREO)
            .map_err(error("environment blend modes"))?;
        let blend = modes
            .iter()
            .find(|&&mode| mode == xr::EnvironmentBlendMode::OPAQUE)
            .or(modes.first())
            .copied()
            .ok_or("OpenXR reported no environment blend modes")?;

        let (graphics, adapter) = binding::adapter(&instance, system)?;
        let (device, queue) = binding::device(&instance, system, &adapter)?;
        let (session, waiter, stream) = binding::connect(&instance, system, &device)?;
        let space = |kind| {
            session
                .create_reference_space(kind, xr::Posef::IDENTITY)
                .map_err(error("reference space"))
        };
        let local = space(xr::ReferenceSpaceType::LOCAL)?;
        let head = space(xr::ReferenceSpaceType::VIEW)?;
        let format = target::format(&session)?;
        let targets = [
            Target::new(&session, &device, left, format)?,
            Target::new(&session, &device, right, format)?,
        ];
        eprintln!(
            "OpenXR stereo {format:?}, left {:?}, right {:?}",
            targets[0].size, targets[1].size
        );
        let headset = Self {
            session,
            waiter,
            stream,
            local,
            head,
            targets,
            blend,
            device: device.clone(),
            running: false,
            submitted_stereo: false,
            state: xr::SessionState::IDLE,
            local_changes: LocalChanges::default(),
            pending: Pending::Idle,
        };
        Ok((graphics, adapter, device, queue, headset))
    }

    /// Native [width, height] of the left and right render attachments.
    pub fn sizes(&self) -> [[u32; 2]; 2] {
        self.targets.each_ref().map(|target| target.size)
    }

    fn poll(&mut self) -> Result<(), String> {
        let mut events = xr::EventDataBuffer::new();
        while let Some(event) = self
            .session
            .instance()
            .poll_event(&mut events)
            .map_err(error("events"))?
        {
            match event {
                xr::Event::SessionStateChanged(e) if e.session() == self.session.as_raw() => {
                    self.state = e.state();
                    match e.state() {
                        xr::SessionState::READY if !self.running => {
                            self.session.begin(STEREO).map_err(error("session start"))?;
                            self.running = true;
                            self.submitted_stereo = false;
                            self.local_changes.reset = true;
                        }
                        xr::SessionState::STOPPING if self.running => {
                            self.running = false;
                            self.session.end().map_err(error("session stop"))?;
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                            self.running = false;
                            return Err("OpenXR session ended".into());
                        }
                        _ => {}
                    }
                }
                xr::Event::ReferenceSpaceChangePending(e)
                    if e.session() == self.session.as_raw() =>
                {
                    self.local_changes
                        .schedule(e.reference_space_type(), e.change_time());
                }
                xr::Event::InstanceLossPending(_) => {
                    self.running = false;
                    return Err("OpenXR runtime disconnected".into());
                }
                xr::Event::EventsLost(e) => {
                    eprintln!("OpenXR lost {} runtime events", e.lost_event_count());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn visible(&self) -> bool {
        self.running
            && matches!(
                self.state,
                xr::SessionState::VISIBLE | xr::SessionState::FOCUSED
            )
    }

    /// None means the desktop remains usable while the headset is idle,
    /// skipping a frame or unable to locate its eyes.
    fn start(&mut self) -> Result<Option<xr::Time>, String> {
        self.cancel()?;
        self.poll()?;
        if !self.running {
            return Ok(None);
        }
        let state = self.waiter.wait().map_err(error("wait for frame"))?;
        self.stream.begin().map_err(error("frame start"))?;
        let time = state.predicted_display_time;
        self.local_changes.advance(time);
        if state.should_render {
            return Ok(Some(time));
        }
        self.empty(time)?;
        Ok(None)
    }

    /// Reserve this display time before the simulation publishes visibility.
    /// The world camera can still move when the rider's pose becomes known.
    pub(super) fn predict(&mut self) -> Result<Option<[Eye; 2]>, String> {
        let Some(time) = self.start()? else {
            self.pending = Pending::Skipped;
            return Ok(None);
        };
        self.pending = match self.session.locate_views(STEREO, time, &self.local) {
            Ok((flags, views)) => match stereo_views(flags, &views) {
                Some(views) => Pending::Located { time, views },
                None => Pending::Untracked(time),
            },
            Err(e) => {
                self.empty(time)?;
                return Err(error("locating views")(e));
            }
        };
        Ok(self.pending.eyes())
    }

    pub fn begin(&mut self) -> Result<Option<[Eye; 2]>, String> {
        if matches!(self.pending, Pending::Idle) {
            self.predict()?;
        }
        let eyes = self.pending.eyes();
        if eyes.is_none() {
            self.cancel()?;
        }
        Ok(eyes)
    }

    pub(super) fn needs_tracking_reset(&self) -> bool {
        self.local_changes.reset
    }

    /// Consume only when a located pair is going to drive the world camera.
    pub(super) fn take_tracking_reset(&mut self) -> bool {
        self.local_changes.take_reset()
    }

    fn empty(&mut self, time: xr::Time) -> Result<(), String> {
        self.stream
            .end(time, self.blend, &[])
            .map_err(error("empty frame"))
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        if let Some(time) = std::mem::take(&mut self.pending).time() {
            self.empty(time)?;
        }
        Ok(())
    }

    /// Render into each attachment and submit its commands before returning.
    /// Only use the view within the callback while its image is acquired.
    pub fn submit(
        &mut self,
        draw: impl FnMut(usize, &wgpu::TextureView, wgpu::TextureFormat, [u32; 2]) -> Result<(), String>,
    ) -> Result<(), String> {
        let pending = std::mem::take(&mut self.pending);
        let Pending::Located { time, views } = pending else {
            if let Some(time) = pending.time() {
                self.empty(time)?;
            }
            return Err("OpenXR has no located frame to submit".into());
        };
        self.write_targets(time, 2, draw)?;
        let left = self.targets[0].chain();
        let right = self.targets[1].chain();
        let views = [(0, &left), (1, &right)].map(|(eye, chain)| {
            let view = views[eye];
            xr::CompositionLayerProjectionView::new()
                .pose(view.pose)
                .fov(view.fov)
                .sub_image(self.targets[eye].sub_image(chain))
        });
        let layer = xr::CompositionLayerProjection::new()
            .space(&self.local)
            .views(&views);
        self.stream
            .end(time, self.blend, &[&layer])
            .map_err(error("frame submission"))?;
        // A runtime can open, display menus and then never locate the eyes.
        // Only report a stereo frame after both projection views were accepted.
        if !self.submitted_stereo {
            self.submitted_stereo = true;
            eprintln!("graphics: OpenXR stereo battle frame submitted");
        }
        Ok(())
    }

    /// Reuse the first eye's swapchain for a single view-locked menu. Rescale
    /// the quad in metres so the desktop UI keeps its aspect in both eyes.
    pub fn submit_ui(
        &mut self,
        draw: impl FnMut(usize, &wgpu::TextureView, wgpu::TextureFormat, [u32; 2]) -> Result<(), String>,
        aspect: f32,
    ) -> Result<(), String> {
        // The quad is head-relative. It does not require a valid LOCAL pose.
        let time = match std::mem::take(&mut self.pending) {
            Pending::Idle => self.start()?,
            pending => pending.time(),
        };
        let Some(time) = time else { return Ok(()) };
        let eyes = match self.session.locate_views(STEREO, time, &self.head) {
            Ok((flags, views)) => stereo_views(flags, &views).map(|pair| pair.map(Eye::from)),
            Err(e) => {
                self.empty(time)?;
                return Err(error("locating menu views")(e));
            }
        };
        let [width, height] = super::stereo::menu_extent(aspect, eyes);
        self.write_targets(time, 1, draw)?;
        let left = self.targets[0].chain();
        let layer = xr::CompositionLayerQuad::new()
            .space(&self.head)
            .eye_visibility(xr::EyeVisibility::BOTH)
            .sub_image(self.targets[0].sub_image(&left))
            .pose(xr::Posef {
                position: xr::Vector3f {
                    x: 0.,
                    y: 0.,
                    z: -super::eye_hud::panel::DISTANCE as f32,
                },
                ..xr::Posef::IDENTITY
            })
            .size(xr::Extent2Df { width, height });
        self.stream
            .end(time, self.blend, &[&layer])
            .map_err(error("menu submission"))
    }

    fn write_targets(
        &mut self,
        time: xr::Time,
        count: usize,
        mut draw: impl FnMut(
            usize,
            &wgpu::TextureView,
            wgpu::TextureFormat,
            [u32; 2],
        ) -> Result<(), String>,
    ) -> Result<(), String> {
        for (eye, target) in self.targets[..count].iter().enumerate() {
            if let Err(e) = target.write(|view, format, size| draw(eye, view, format, size)) {
                self.empty(time)?;
                return Err(e);
            }
        }
        Ok(())
    }
}

impl Drop for Xr {
    fn drop(&mut self) {
        let _ = self.cancel();
        if self.running && self.session.request_exit().is_ok() {
            // End a stopping session when possible. Never block the window
            // indefinitely on a disconnected runtime during teardown.
            let _ = self.poll();
        }
        // Retire all work using imported views before closing the session.
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

fn stereo_views(flags: xr::ViewStateFlags, views: &[xr::View]) -> Option<[xr::View; 2]> {
    let valid = xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID;
    if !flags.contains(valid) {
        return None;
    }
    views.try_into().ok()
}

#[cfg(test)]
mod tests;
