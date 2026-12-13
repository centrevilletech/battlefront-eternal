//! A profile can travel between platforms, or survive a graphics fallback.
//! Keep its preference intact until the player actually edits the option.
use super::{active_renderer_id, ChoiceItem, CHOICES_UPSCALER};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    OnceLock,
};

/// Reconstruction paths with additional GPU requirements. The running
/// device reports which paths are available on this adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceUpscaler {
    Dlss,
    MetalFx,
    Fsr,
    XeSS,
}

impl DeviceUpscaler {
    const ALL: [Self; 4] = [Self::Dlss, Self::MetalFx, Self::Fsr, Self::XeSS];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Dlss => "dlss",
            Self::MetalFx => "metalfx",
            Self::Fsr => "fsr",
            Self::XeSS => "xess",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dlss => "NVIDIA DLSS",
            Self::MetalFx => "APPLE METALFX",
            Self::Fsr => "AMD FSR 3.1",
            Self::XeSS => "INTEL XESS",
        }
    }

    fn flag(self) -> usize {
        1 << self as usize
    }

    fn supported_platform(self) -> bool {
        match self {
            Self::Dlss => cfg!(any(windows, target_os = "linux")),
            Self::MetalFx => cfg!(target_os = "macos"),
            Self::Fsr => cfg!(any(windows, target_os = "linux", target_os = "macos")),
            Self::XeSS => cfg!(all(windows, target_arch = "x86_64")),
        }
    }

    fn offered(self) -> bool {
        offered_mask(active_renderer_id(), AVAILABLE.load(Ordering::Relaxed)) & self.flag() != 0
    }

    pub(super) fn note(self, scale: f64) -> &'static str {
        if !self.offered() {
            return "UNAVAILABLE ON THIS DEVICE. USING THE TEMPORAL UPSCALER";
        }
        if scale > 1. {
            return "SET RENDER SCALE TO 100% OR LOWER TO USE THIS UPSCALER";
        }
        match self {
            Self::Dlss => "NVIDIA RTX. USE 100% RENDER SCALE FOR DLAA",
            Self::MetalFx => "APPLE METALFX TEMPORAL UPSCALING. LOWER RENDER SCALE FOR MORE SPEED",
            Self::Fsr => "FIDELITYFX SUPER RESOLUTION. USE 100% RENDER SCALE FOR NATIVE AA",
            Self::XeSS => "INTEL XESS SUPER RESOLUTION. USE 100% RENDER SCALE FOR NATIVE AA",
        }
    }

    pub(super) fn fallback(self) -> Option<&'static str> {
        if !self.offered() {
            Some("temporal")
        } else {
            None
        }
    }
}

fn offered_mask(renderer: &str, available: usize) -> usize {
    match renderer {
        "modern" => available,
        // XR uses the runtime's Vulkan device. Only the WGSL implementation
        // has independent sessions and negotiated features on that path.
        "openxr" => available & DeviceUpscaler::Fsr.flag(),
        _ => 0,
    }
}

// Publish one coherent device snapshot. A headset never shares desktop
// history, even while its mirror uses the same GPU and display.
static AVAILABLE: AtomicUsize = AtomicUsize::new(0);

/// Replace the running device's successfully probed upscalers.
pub fn set_available_upscalers(available: impl IntoIterator<Item = DeviceUpscaler>) {
    let mask = available
        .into_iter()
        .filter(|kind| kind.supported_platform())
        .fold(0, |mask, kind| mask | kind.flag());
    AVAILABLE.store(mask, Ordering::Relaxed);
}

pub(super) fn choices() -> &'static [ChoiceItem] {
    let mask = offered_mask(active_renderer_id(), AVAILABLE.load(Ordering::Relaxed));
    if mask == 0 {
        return &CHOICES_UPSCALER;
    }
    // Menus borrow their choices for the lifetime of the program. Cache
    // each distinct combination once, including after a backend fails.
    const COUNT: usize = 1 << DeviceUpscaler::ALL.len();
    static LISTS: [OnceLock<Vec<ChoiceItem>>; COUNT] = [const { OnceLock::new() }; COUNT];
    LISTS[mask].get_or_init(|| {
        let mut choices = CHOICES_UPSCALER.to_vec();
        for kind in DeviceUpscaler::ALL {
            if mask & kind.flag() != 0 {
                choices.push(ChoiceItem::s(kind.id(), kind.label()));
            }
        }
        choices
    })
}

#[cfg(test)]
#[test]
fn runtime_only_offers_probed_providers_with_independent_eye_sessions() {
    let fsr = DeviceUpscaler::Fsr.flag();
    let all = DeviceUpscaler::ALL.into_iter().fold(0, |m, k| m | k.flag());
    assert_eq!(offered_mask("opengl", all), 0);
    assert_eq!(offered_mask("modern", all), all);
    assert_eq!(offered_mask("openxr", all), fsr);
    assert_eq!(offered_mask("openxr", all ^ fsr), 0);
}
