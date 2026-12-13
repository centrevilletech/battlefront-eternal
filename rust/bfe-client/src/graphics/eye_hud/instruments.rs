//! Arrange the two HUDs by function on a common visor. Coordinates below
//! are thousandths of the viewing distance, measured right and down from
//! straight ahead. Neither the monitor's aspect nor the render scale sets
//! the size of the instruments in the headset.
use super::{panel, Frame, Screen};
use bfe_render::interface::Instrument;

#[derive(Clone, Copy)]
pub(in crate::graphics) struct Instruments {
    focal: Screen,
    // Tangent-plane units to the HUD camera's x/y coordinates at z = -1.
    step: Screen,
}

/// A bounding box in visor space. Preserve relative placement within a
/// group (glyphs, gauge fill, shadow, minimap and its moving contacts).
struct Slot {
    min: Screen,
    max: Screen,
    align: Screen,
    scale: f64,
}

impl Slot {
    fn new([l, t, r, b]: [f64; 4], align: Screen, scale: f64) -> Self {
        Self {
            min: [l, t],
            max: [r, b],
            align,
            scale,
        }
    }

    fn for_role(role: Instrument) -> Self {
        use Instrument::*;
        // Keep a clear central area for aiming. The full map only opens
        // when requested and uses the space between scores and prompts.
        match role {
            Teams => Self::new([-212., -454., 212., -344.], [0.5, 0.], 2.4),
            FriendlyScore => Self::new([-194., -454., -32., -376.], [1., 0.5], 2.55),
            OpposingScore => Self::new([32., -454., 194., -376.], [0., 0.5], 2.55),
            Clock => Self::new([-110., -322., 110., -280.], [0.5; 2], 1.8),
            Target => Self::new([-212., -270., 212., -160.], [0.5; 2], 1.5),
            Radar => Self::new([350., -410., 538., -222.], [0.5; 2], 2.0),
            TacticalMap => Self::new([-280., -280., 280., 280.], [0.5; 2], 2.0),
            Systems => Self::new([300., -424., 552., -208.], [1., 0.], 1.55),
            Flags => Self::new([316., -198., 552., -92.], [1., 0.], 1.7),
            Capture => Self::new([376., -74., 552., 120.], [1., 0.5], 1.8),
            Messages => Self::new([-552., -424., -228., -140.], [0., 0.], 1.45),
            Chat => Self::new([-548., -514., 548., -466.], [0.5; 2], 1.25),
            Stats => Self::new([-552., -128., -248., 48.], [0., 0.5], 1.55),
            Jetpack => Self::new([-552., 62., -480., 206.], [0., 1.], 1.7),
            Seating => Self::new([-470., 62., -248., 206.], [0., 1.], 1.55),
            Health => Self::new([-552., 218., -236., 420.], [0., 1.], 2.1),
            Equipment => Self::new([236., 280., 552., 420.], [1., 1.], 2.1),
            Primary => Self::new([236., 354., 552., 420.], [1., 0.5], 2.05),
            Secondary => Self::new([236., 280., 552., 346.], [1., 0.5], 2.05),
            PrimaryLabel => Self::new([236., 174., 552., 217.], [1., 1.], 1.85),
            SecondaryLabel => Self::new([236., 225., 552., 268.], [1., 0.], 1.85),
            Offer => Self::new([-220., 166., 220., 282.], [0.5; 2], 1.5),
            Prompt => Self::new([-225., 296., 225., 384.], [0.5; 2], 1.6),
            Performance => Self::new([-420., 432., 420., 492.], [0.5; 2], 2.8),
        }
    }
}

impl Frame {
    pub(super) fn instrument_fit(&self) -> Option<f64> {
        // Test a rectangle larger than the occupied area against all eight
        // side planes. Both eyes must use the *same* fit even on canted or
        // asymmetric displays. The extra margin keeps text off the rim.
        // Fit the largest selectable layout once. Capping each value
        // independently would make the last slider steps do nothing on
        // narrower lenses, and resizing would differ between devices.
        let max_scale = bfe_interface::settings::VR_HUD_RANGE[1];
        let extent = panel::GUARD.map(|v| v * max_scale);
        let guard = self.visor.map(|m| panel::scaled(m, extent));
        Some(panel::fit(&guard)? * bfe_interface::settings::vr_hud_scale(self.instrument_scale))
    }
}

impl Instruments {
    pub(super) fn new(tangent: Screen, panel_fit: f64, focal: Screen, fit: f64) -> Option<Self> {
        let step = [0, 1].map(|i| fit / (1000. * tangent[i] * panel_fit * focal[i]));
        step.iter()
            .all(|s| s.is_finite() && *s > 0.)
            .then_some(Self { focal, step })
    }

    pub(in crate::graphics) fn place(
        &self,
        vertices: &mut [[f32; 3]],
        role: Instrument,
        units: Screen,
    ) {
        if vertices.is_empty() || !units.iter().all(|v| v.is_finite() && *v > 0.) {
            return;
        }
        // Recover the group's authored dimensions after perspective divide.
        // In particular the 2004 HUD tilts its equipment and status inwards.
        let basis = [
            -0.5 * units[0] * self.focal[0],
            0.5 * units[1] * self.focal[1],
        ];
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        let bounds = if matches!(role, Instrument::Radar | Instrument::TacticalMap) {
            &vertices[..4.min(vertices.len())]
        } else {
            &vertices[..]
        };
        for vertex in bounds {
            if vertex[2] >= 0. || !vertex.iter().all(|v| v.is_finite()) {
                return;
            }
            for axis in 0..2 {
                let at = basis[axis] * f64::from(vertex[axis]) / f64::from(vertex[2]);
                lo[axis] = lo[axis].min(at);
                hi[axis] = hi[axis].max(at);
            }
        }
        let slot = Slot::for_role(role);
        let size = [0, 1].map(|i| hi[i] - lo[i]);
        let room = [0, 1].map(|i| slot.max[i] - slot.min[i]);
        let scale = slot.scale.min(room[0] / size[0]).min(room[1] / size[1]);
        let offset = [0, 1]
            .map(|i| slot.min[i] + (room[i] - size[i] * scale) * slot.align[i] - lo[i] * scale);
        // Move only the position stream and keep homogeneous depth intact.
        // The same transform also handles a replay of the retained GL HUD.
        for [x, y, z] in vertices {
            *x = (-self.step[0] * (basis[0] * f64::from(*x) * scale + offset[0] * f64::from(*z)))
                as f32;
            *y = (self.step[1] * (basis[1] * f64::from(*y) * scale + offset[1] * f64::from(*z)))
                as f32;
        }
    }
}
