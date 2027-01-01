//! Keep the saved video setting independent of the adapter used this launch.
//! Choose a sample count supported by every attachment, including HDR scenes.
use super::{bloom::WIDE, materials::COLOR, world::DEPTH};
use wgpu::{Adapter, Device, Features, TextureFormat};

#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Filter {
    Off,
    Fast,
    #[default]
    Quality,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Setting {
    filter: Filter,
    requested: u32,
}

impl Setting {
    pub fn parse(name: &str) -> Self {
        let (filter, requested) = match name {
            "off" => (Filter::Off, 1),
            "fxaa-fast" => (Filter::Fast, 1),
            "fxaa" => (Filter::Quality, 1),
            "2x" => (Filter::Quality, 2),
            "8x" => (Filter::Quality, 8),
            _ => (Filter::Quality, 4),
        };
        Self { filter, requested }
    }

    pub fn screen(self, reconstructed: bool) -> Filter {
        if reconstructed {
            Filter::Off
        } else {
            self.filter
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Support([bool; 3]);

impl Support {
    pub fn read(adapter: &Adapter, device: &Device) -> Self {
        let features = device.features();
        let formats = [COLOR, WIDE, TextureFormat::Rg16Float, DEPTH].map(|format| {
            if features.contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
                adapter.get_texture_format_features(format)
            } else {
                format.guaranteed_format_features(features)
            }
        });
        Self([2, 4, 8].map(|n| formats.iter().all(|f| f.flags.sample_count_supported(n))))
    }

    pub fn samples(self, choice: Setting) -> u32 {
        // Some Vulkan implementations only expose 4x. Never double the
        // player's requested sample budget on a 2x setting.
        [2, 4, 8]
            .into_iter()
            .zip(self.0)
            .rev()
            .find_map(|(n, supported)| (supported && n <= choice.requested).then_some(n))
            .unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adapter_caps_preserve_fxaa_and_never_increase_requested_work() {
        let portable = Support([false, true, false]);
        let all = Support([true; 3]);
        for (name, requested, actual, filter) in [
            ("off", 1, 1, Filter::Off),
            ("fxaa-fast", 1, 1, Filter::Fast),
            ("fxaa", 1, 1, Filter::Quality),
            ("2x", 2, 1, Filter::Quality),
            ("4x", 4, 4, Filter::Quality),
            ("8x", 8, 4, Filter::Quality),
        ] {
            let choice = Setting::parse(name);
            assert_eq!(all.samples(choice), requested);
            assert_eq!(portable.samples(choice), actual);
            assert_eq!(choice.screen(false), filter);
            assert_eq!(choice.screen(true), Filter::Off);
        }
    }
}
