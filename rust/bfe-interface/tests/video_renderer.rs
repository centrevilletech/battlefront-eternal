//! The active window device is global. Exercise availability changes in isolation.
use bfe_interface::{
    format_option_value, option_entry, option_note,
    options::{
        active_renderer_id, choices_of, set_active_renderer, set_available_upscalers,
        set_renderer_session, DeviceUpscaler,
    },
    step_option, Settings,
};

#[test]
fn device_upscalers_follow_the_running_renderer_and_preserve_preferences() {
    let mut settings = Settings::new();
    settings.set("renderer", "modern");
    settings.set("upscaler", "dlss");
    let spec = option_entry("upscaler").unwrap();
    let strings = Default::default();
    let shown = |s: &Settings| format_option_value(spec, s, &strings);
    assert_eq!(active_renderer_id(), "opengl");
    assert_eq!(shown(&settings), "TEMPORAL");
    assert_eq!(settings.to_desktop_snapshot().values["upscaler"], "dlss");
    let mut fallback = settings.clone();
    step_option(spec, &mut fallback, 1);
    assert_eq!(shown(&fallback), "OFF");

    set_active_renderer("modern");
    assert_eq!(active_renderer_id(), "modern");
    assert_eq!(shown(&settings), "TEMPORAL");
    settings.set("renderer", "opengl");
    let note = option_note("renderer", &settings, &strings, false, None);
    assert!(note.contains("USING WGPU"));
    assert!(note.ends_with("RESTART TO SWITCH TO OPENGL"));
    settings.set("renderer", "modern");
    let current = option_note("renderer", &settings, &strings, false, None);
    assert!(current.contains("USING WGPU"));
    assert!(current.ends_with("RESTART THE GAME TO SWITCH RENDERERS"));
    set_renderer_session("modern", "opengl");
    let failed = option_note("renderer", &settings, &strings, false, None);
    assert!(failed.contains("UNAVAILABLE. USING OPENGL"));
    assert_eq!(settings.get_string("renderer"), "modern");
    #[cfg(any(windows, target_os = "linux"))]
    {
        set_renderer_session("openxr", "modern");
        settings.set("renderer", "openxr");
        let lost = option_note("renderer", &settings, &strings, true, None);
        assert!(lost.starts_with("OPENXR UNAVAILABLE. USING WGPU VULKAN (EXPERIMENTAL)"));
        settings.set("renderer", "opengl");
        let next = option_note("renderer", &settings, &strings, true, None);
        assert!(next.ends_with("RESTART TO SWITCH TO OPENGL"));
        settings.set("renderer", "modern");
    }
    set_active_renderer("modern");
    use DeviceUpscaler::*;
    let technologies = [
        (Dlss, cfg!(any(windows, target_os = "linux"))),
        (MetalFx, cfg!(target_os = "macos")),
        (
            Fsr,
            cfg!(any(windows, target_os = "macos", target_os = "linux")),
        ),
        (XeSS, cfg!(all(windows, target_arch = "x86_64"))),
    ];
    for (kind, supported) in technologies {
        settings.set("upscaler", kind.id());
        assert_eq!(DeviceUpscaler::from_id(kind.id()), Some(kind));
        assert_eq!(shown(&settings), "TEMPORAL");
        set_available_upscalers([kind]);
        assert_eq!(choices_of(spec).len(), 4 + usize::from(supported));
        if supported {
            assert_eq!(shown(&settings), kind.label());
            assert!(!option_note("upscaler", &settings, &strings, false, None).is_empty());
            step_option(spec, &mut settings, -1);
            assert_eq!(shown(&settings), "TEMPORAL");
            step_option(spec, &mut settings, 1);
            assert_eq!(settings.get_string("upscaler"), kind.id());
            if cfg!(any(windows, target_os = "linux")) {
                // A headset offers only the upscaler it can run for each eye.
                // Any other saved choice shows the temporal fallback it uses.
                set_active_renderer("openxr");
                let headset = kind == Fsr;
                assert_eq!(shown(&settings), if headset { kind.label() } else { "TEMPORAL" });
                assert_eq!(choices_of(spec).len(), 4 + usize::from(headset));
            }
            set_active_renderer("opengl");
            assert_eq!(shown(&settings), "TEMPORAL");
            assert_eq!(choices_of(spec).len(), 4);
            set_active_renderer("modern");
            assert_eq!(shown(&settings), kind.label());
        } else {
            assert_eq!(shown(&settings), "TEMPORAL");
        }
        set_available_upscalers([]);
        assert_eq!(shown(&settings), "TEMPORAL");
        assert_eq!(settings.to_desktop_snapshot().values["upscaler"], kind.id());
    }
    // Removing one failed runtime must leave the others available.
    set_available_upscalers([Dlss, Fsr, MetalFx, XeSS, Fsr]);
    let supported = technologies
        .into_iter()
        .filter(|(_, supported)| *supported)
        .count();
    assert_eq!(choices_of(spec).len(), 4 + supported);
    set_available_upscalers([Fsr]);
    settings.set("upscaler", "temporal");
    step_option(spec, &mut settings, 1);
    assert_eq!(shown(&settings), "AMD FSR 3.1");
    set_available_upscalers([]);
    assert_eq!(shown(&settings), "TEMPORAL");
    set_active_renderer("unknown");
    assert_eq!(active_renderer_id(), "opengl");
}
