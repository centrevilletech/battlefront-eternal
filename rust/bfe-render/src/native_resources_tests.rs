//! Exercise the real owner through GL's name-allocation boundary. The fake
//! device tracks names only; references, cache keys and recycling stay in the
//! production GpuResources implementation and run without a GPU in CI.
use super::*;
use std::{cell::RefCell, collections::{HashMap, HashSet}, ffi::c_void};
#[derive(Default)]
struct Device {
    next: u32,
    live: HashSet<u32>,
    deleted: usize,
    double_delete: usize,
    // The device as a driver with limits of its own. What it refuses: float
    // colour targets, and more than so many samples on a float or an 8-bit
    // colour buffer (None: it takes any number).
    refuses_float: bool,
    float_samples: Option<i32>,
    plain_samples: Option<i32>,
    // What is bound, the format each texture or buffer was given (0: its
    // storage was refused), and each framebuffer's colour attachment.
    texture: u32,
    framebuffer: u32,
    renderbuffer: u32,
    formats: HashMap<u32, u32>,
    // Each texture's wrap across and down.
    wraps: HashMap<u32, [i32; 2]>,
    colours: HashMap<u32, u32>,
    // What was asked of it: storage calls, each level given by itself (level,
    // format, width, compressed), multisampled buffers (samples, format),
    // mipmap calls, and the errors raised and not yet read.
    stored: usize,
    images: Vec<(i32, u32, i32, bool)>,
    multisampled: Vec<(i32, u32)>,
    mipmaps: usize,
    errors: usize,
}
thread_local! { static DEVICE:RefCell<Device>=RefCell::default(); }
unsafe extern "system" fn string(_: u32) -> *const u8 {
    c"3.3 synthetic".as_ptr().cast()
}
unsafe extern "system" fn integer(name: u32, out: *mut i32) {
    // SAFETY: glow passes one writable integer for GetIntegerv; these queries
    // have scalar results and the stub never retains its borrowed pointer.
    unsafe {
        *out = if name == glow::MAX_TEXTURE_SIZE {
            4096
        } else {
            0
        };
    }
}
unsafe extern "system" fn generate(n: i32, out: *mut u32) {
    DEVICE.with_borrow_mut(|d| {
        for i in 0..n as usize {
            d.next += 1;
            d.live.insert(d.next);
            // SAFETY: GenTextures gives the driver exactly n writable names.
            unsafe {
                *out.add(i) = d.next;
            }
        }
    });
}
unsafe extern "system" fn delete(n: i32, names: *const u32) {
    DEVICE.with_borrow_mut(|d| {
        for i in 0..n as usize {
            // SAFETY: DeleteTextures lends exactly n initialized names. Nothing
            // retains that storage after the synchronous API returns.
            let name = unsafe { *names.add(i) };
            if !d.live.remove(&name) {
                d.double_delete += 1;
            }
            d.deleted += 1;
        }
    });
}
unsafe extern "system" fn bind(_: u32, name: u32) {
    DEVICE.with_borrow_mut(|d| d.texture = name);
}
unsafe extern "system" fn parameter(_: u32, name: u32, value: i32) {
    DEVICE.with_borrow_mut(|d| {
        let axis = match name {
            glow::TEXTURE_WRAP_S => 0,
            glow::TEXTURE_WRAP_T => 1,
            _ => return,
        };
        let texture = d.texture;
        d.wraps.entry(texture).or_default()[axis] = value;
    });
}
unsafe extern "system" fn active(_: u32) {}
unsafe extern "system" fn store(_: u32, _: i32) {}
unsafe extern "system" fn storage(_: u32, _: i32, _: u32, _: i32, _: i32) {
    DEVICE.with_borrow_mut(|d| d.stored += 1);
}
unsafe extern "system" fn sub_image(_: u32, _: i32, _: i32, _: i32, _: i32, _: i32, _: u32, _: u32, _: *const c_void) {}
// The entry points of a driver with limits. None reads or writes through a
// pointer, so each is an ordinary function with the system's calling convention.
extern "system" fn bind_framebuffer(_: u32, name: u32) {
    DEVICE.with_borrow_mut(|d| d.framebuffer = name);
}
extern "system" fn bind_renderbuffer(_: u32, name: u32) {
    DEVICE.with_borrow_mut(|d| d.renderbuffer = name);
}
extern "system" fn image_level(_: u32, level: i32, internal: i32, width: i32, _: i32, _: i32, _: u32, _: u32, _: *const c_void) {
    DEVICE.with_borrow_mut(|d| {
        d.formats.insert(d.texture, internal as u32);
        d.images.push((level, internal as u32, width, false));
    });
}
extern "system" fn compressed_level(_: u32, level: i32, internal: u32, width: i32, _: i32, _: i32, _: i32, _: *const c_void) {
    DEVICE.with_borrow_mut(|d| d.images.push((level, internal, width, true)));
}
extern "system" fn compressed_part(_: u32, _: i32, _: i32, _: i32, _: i32, _: i32, _: u32, _: i32, _: *const c_void) {}
extern "system" fn buffer_storage(_: u32, format: u32, _: i32, _: i32) {
    DEVICE.with_borrow_mut(|d| {
        d.formats.insert(d.renderbuffer, format);
    });
}
extern "system" fn buffer_storage_multisample(_: u32, samples: i32, format: u32, _: i32, _: i32) {
    DEVICE.with_borrow_mut(|d| {
        d.multisampled.push((samples, format));
        let most = if float_colour(format) { d.float_samples } else if format == glow::RGBA8 { d.plain_samples } else { None };
        // A count the format does not take is an error, and the buffer has no storage.
        let refused = most.is_some_and(|most| samples > most);
        d.errors += usize::from(refused);
        d.formats.insert(d.renderbuffer, if refused { 0 } else { format });
    });
}
extern "system" fn attach_texture(_: u32, attachment: u32, _: u32, texture: u32, _: i32) {
    DEVICE.with_borrow_mut(|d| {
        if attachment == glow::COLOR_ATTACHMENT0 {
            d.colours.insert(d.framebuffer, texture);
        }
    });
}
extern "system" fn attach_buffer(_: u32, attachment: u32, _: u32, buffer: u32) {
    DEVICE.with_borrow_mut(|d| {
        if attachment == glow::COLOR_ATTACHMENT0 {
            d.colours.insert(d.framebuffer, buffer);
        }
    });
}
extern "system" fn status(_: u32) -> u32 {
    DEVICE.with_borrow(|d| {
        let format = d.colours.get(&d.framebuffer).and_then(|colour| d.formats.get(colour)).copied().unwrap_or(0);
        if format == 0 || d.refuses_float && float_colour(format) {
            glow::FRAMEBUFFER_INCOMPLETE_ATTACHMENT
        } else {
            glow::FRAMEBUFFER_COMPLETE
        }
    })
}
extern "system" fn error() -> u32 {
    DEVICE.with_borrow_mut(|d| {
        if d.errors == 0 {
            return glow::NO_ERROR;
        }
        d.errors -= 1;
        glow::INVALID_OPERATION
    })
}
extern "system" fn mipmap(_: u32) {
    DEVICE.with_borrow_mut(|d| d.mipmaps += 1);
}
fn owner() -> GpuResources {
    DEVICE.with_borrow_mut(|d| *d = Device::default());
    // SAFETY: each provided address has the system ABI/signature expected by
    // glow. Owner tests use only these entry points, on this same test thread.
    let gl = unsafe {
        glow::Context::from_loader_function(|name| match name {
            "glGetString" => string as *const c_void,
            "glGetIntegerv" => integer as *const c_void,
            "glGenTextures" => generate as *const c_void,
            "glDeleteTextures" => delete as *const c_void,
            "glBindTexture" => bind as *const c_void,
            "glTexParameteri" => parameter as *const c_void,
            "glActiveTexture" => active as *const c_void,
            "glPixelStorei" => store as *const c_void,
            "glTexStorage2D" => storage as *const c_void,
            "glTexSubImage2D" => sub_image as *const c_void,
            "glGenFramebuffers" | "glGenRenderbuffers" => generate as *const c_void,
            "glDeleteFramebuffers" | "glDeleteRenderbuffers" => delete as *const c_void,
            "glBindFramebuffer" => bind_framebuffer as *const c_void,
            "glBindRenderbuffer" => bind_renderbuffer as *const c_void,
            "glTexImage2D" => image_level as *const c_void,
            "glCompressedTexImage2D" => compressed_level as *const c_void,
            "glCompressedTexSubImage2D" => compressed_part as *const c_void,
            "glRenderbufferStorage" => buffer_storage as *const c_void,
            "glRenderbufferStorageMultisample" => buffer_storage_multisample as *const c_void,
            "glFramebufferTexture2D" => attach_texture as *const c_void,
            "glFramebufferRenderbuffer" => attach_buffer as *const c_void,
            "glCheckFramebufferStatus" => status as *const c_void,
            "glGetError" => error as *const c_void,
            "glGenerateMipmap" => mipmap as *const c_void,
            _ => std::ptr::null(),
        })
    };
    GpuResources::new(gl)
}
fn image(r: &mut GpuResources) -> u32 {
    r.source(r#"{"width":1,"height":1,"depth":1,"target":3553,"format":1023,"dataType":1009,"srgb":false}"#).unwrap()
}
fn settings(wrap: u32) -> String {
    serde_json::json!({"wrapS":wrap,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}).to_string()
}
#[test]
fn shared_storage_retires_only_after_its_pinned_alias_and_reuses_physical_rows() {
    let mut r = owner();
    let s = image(&mut r);
    let a = r.sample(s, &settings(1001)).unwrap();
    let b = r.sample(s, &settings(1001)).unwrap();
    let pinned = r.retain_sample(a).unwrap();
    let texture = r.texture(a).unwrap();
    assert_eq!(r.texture(b).unwrap(), texture);
    r.release_source(s);
    assert!(r.texture(a).is_err());
    assert!(r.texture(b).is_err());
    assert_eq!(r.texture(pinned).unwrap(), texture);
    assert_eq!(DEVICE.with_borrow(|d| d.deleted), 0);
    r.dispose_sample(pinned).unwrap();
    r.dispose_sample(pinned).unwrap();
    assert_eq!(DEVICE.with_borrow(|d| d.deleted), 1);
    assert!(r.cache.is_empty());
    assert_eq!(r.free_physical.len(), 1);
    assert!(r.source_ref(s).is_err());
    // A long stream of births/removals must not grow physical rows. Retired
    // logical ids stay invalid even when a new source occupies their old row.
    for _ in 0..1000 {
        let source = image(&mut r);
        let next = r.sample(source, &settings(1001)).unwrap();
        assert!(next > pinned);
        assert_ne!(r.texture(next).unwrap(), texture);
        r.release_source(source);
        assert!(r.cache.is_empty());
        assert_eq!(r.physical.len(), 1);
        assert!(r.texture(pinned).is_err());
    }
    drop(r);
    DEVICE.with_borrow(|d| {
        assert!(d.live.is_empty());
        assert_eq!(d.deleted, 1001);
        assert_eq!(d.double_delete, 0);
    });
}
#[test]
fn a_clamped_copy_and_its_repeating_image_keep_their_own_edges() {
    // As a 2004 scope is uploaded beside the image it is drawn from (bfe-client's scene).
    let both = |wrap: u32, anisotropy: u32| {
        serde_json::json!({"wrapS":wrap,"wrapT":wrap,"wrapR":1000,"min":1006,"mag":1006,"anisotropy":anisotropy,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}).to_string()
    };
    let mut r = owner();
    let s = image(&mut r);
    r.source_pixels(s, &[0; 4]).unwrap();
    let samples = [1000, 1001].map(|wrap| {
        let sample = r.sample(s, &both(wrap, 1)).unwrap();
        r.upload(sample).unwrap();
        sample
    });
    r.release_pixels(s).unwrap();
    let edges = |r: &GpuResources| samples.map(|sample| DEVICE.with_borrow(|d| d.wraps[&r.texture(sample).unwrap().0.get()]));
    let expected = [[glow::REPEAT as i32; 2], [glow::CLAMP_TO_EDGE as i32; 2]];
    assert_ne!(r.texture(samples[0]).unwrap(), r.texture(samples[1]).unwrap());
    assert_eq!(edges(&r), expected);
    // The anisotropy setting changes both in place, once their pixels are gone.
    for (sample, wrap) in samples.into_iter().zip([1000, 1001]) {
        r.sampling(sample, &both(wrap, 8)).unwrap();
    }
    assert_eq!(edges(&r), expected);
}
#[test]
fn sampler_merges_release_the_old_storage_and_sole_revisions_keep_their_name() {
    let mut r = owner();
    let s = image(&mut r);
    let a = r.sample(s, &settings(1001)).unwrap();
    let b = r.sample(s, &settings(1000)).unwrap();
    let old = r.texture(a).unwrap();
    let retirement_capacity = r.free_physical.capacity();
    r.sampling(a, &settings(1000)).unwrap();
    assert_eq!(r.texture(a).unwrap(), r.texture(b).unwrap());
    assert_ne!(r.texture(a).unwrap(), old);
    assert_eq!(r.free_physical.len(), 1);
    assert_eq!(r.cache.len(), 1);
    r.dispose_sample(b).unwrap();
    let current = r.texture(a).unwrap();
    r.sampling(a, &settings(1002)).unwrap();
    assert_eq!(r.texture(a).unwrap(), current);
    r.dispose_sample(a).unwrap();
    assert!(r.cache.is_empty());
    assert_eq!(r.free_physical.len(), 2);
    assert_eq!(r.free_physical.capacity(), retirement_capacity);
    assert!(r.dispose_sample(u32::MAX).is_err());
    drop(r);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.deleted, 2);
        assert_eq!(d.double_delete, 0);
    });
}
#[test]
fn inconsistent_reference_counts_are_reported_instead_of_saturating() {
    let mut r = owner();
    let s = image(&mut r);
    let a = r.sample(s, &settings(1001)).unwrap();
    r.physical[r.samples[a as usize].physical].users = 0;
    assert!(r.dispose_sample(a).unwrap_err().contains("underflow"));
    drop(r);
    DEVICE.with_borrow(|d| assert_eq!(d.double_delete, 0));
}
#[test]
fn a_released_image_keeps_its_texture_and_changes_sampling_in_place() {
    let mut r = owner();
    let s = image(&mut r);
    r.source_pixels(s, &[1, 2, 3, 4]).unwrap();
    let a = r.sample(s, &settings(1001)).unwrap();
    let b = r.sample(s, &settings(1001)).unwrap();
    assert!(r.release_pixels(s).is_err(), "not uploaded yet");
    let version = r.source_ref(s).unwrap().version;
    r.physical[r.samples[a as usize].physical].seen = version;
    r.release_pixels(s).unwrap();
    assert!(matches!(r.source_ref(s).unwrap().pixels, Pixels::Released(_)));
    let texture = r.texture(a).unwrap();
    // Shared or not, a sampling change goes to the one uploaded texture.
    r.sampling(a, &settings(1000)).unwrap();
    assert_eq!(r.texture(a).unwrap(), texture);
    assert_eq!(r.texture(b).unwrap(), texture);
    assert!(r.upload(a).is_ok(), "nothing to upload again");
    assert!(r.sample(s, &settings(1002)).is_err());
    let mipmapped = settings(1000).replace("\"mipmaps\":false", "\"mipmaps\":true");
    assert!(r.sampling(a, &mipmapped).is_err());
    // New pixels make it an ordinary image again.
    r.source_pixels(s, &[5, 6, 7, 8]).unwrap();
    assert!(matches!(r.source_ref(s).unwrap().pixels, Pixels::Raw(_)));
    drop(r);
    DEVICE.with_borrow(|d| assert_eq!(d.double_delete, 0));
}
#[test]
fn an_image_uploaded_at_a_new_size_gets_a_new_texture_name() {
    // The rain cover shrinks from 32 to 16 cells in Classic, and a depth and
    // stencil copy follows the window. Their GL names change, so every pass
    // holding the old name must be given the new one.
    let mut r = owner();
    let desc = |n: u32| serde_json::json!({"width":n,"height":n,"depth":1,"target":3553,"format":1028,"dataType":1015,"srgb":false}).to_string();
    let s = r.source(&desc(32)).unwrap();
    r.source_pixels(s, &vec![0; 32 * 32 * 4]).unwrap();
    let a = r.sample(s, &settings(1001)).unwrap();
    r.upload(a).unwrap();
    let before = r.texture(a).unwrap();
    r.source_desc(s, &desc(16)).unwrap();
    r.source_pixels(s, &vec![0; 16 * 16 * 4]).unwrap();
    r.upload(a).unwrap();
    let after = r.texture(a).unwrap();
    assert_ne!(before, after);
    DEVICE.with_borrow(|d| assert!(!d.live.contains(&before.0.get()), "the old name was deleted"));
    drop(r);
    DEVICE.with_borrow(|d| assert_eq!(d.double_delete, 0));
}

#[test]
fn multisampled_copy_splits_mismatched_colour_and_depth_formats() {
    let both = glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT;
    // Invented distinct internal format ids: MSAA colour+depth mismatch must
    // resolve colour through the source format and copy depth separately.
    assert_eq!(
        copy_plan(0x881A, 0x8058, both, true),
        CopyPlan::ResolveColorThenBlit {
            depth_mask: glow::DEPTH_BUFFER_BIT,
        }
    );
    assert_eq!(
        copy_plan(0x881A, 0x8058, glow::COLOR_BUFFER_BIT, true),
        CopyPlan::ResolveColorThenBlit { depth_mask: 0 }
    );
    // Matching formats, non-MSAA copies, and depth-only copies stay a single blit.
    assert_eq!(copy_plan(0x881A, 0x881A, both, true), CopyPlan::Direct(both));
    assert_eq!(copy_plan(0x8058, 0x8058, both, true), CopyPlan::Direct(both));
    assert_eq!(copy_plan(0x881A, 0x8058, both, false), CopyPlan::Direct(both));
    assert_eq!(
        copy_plan(0x881A, 0x8058, glow::DEPTH_BUFFER_BIT, true),
        CopyPlan::Direct(glow::DEPTH_BUFFER_BIT)
    );
}

// A colour image a target draws into, and a target over it with a depth and
// stencil buffer, as the scene's own are described.
fn colour(r: &mut GpuResources, half_float: bool) -> u32 {
    let kind = if half_float { 1016 } else { 1009 };
    let source = r
        .source(&serde_json::json!({"width":8,"height":8,"depth":1,"target":3553,"format":1023,"dataType":kind,"srgb":false,"renderTarget":true}).to_string())
        .unwrap();
    r.sample(source, &settings(1001)).unwrap()
}
fn target_of(colour: u32, samples: i32) -> String {
    serde_json::json!({"width":8,"height":8,"color":colour,"depth":null,"depthBuffer":true,"stencil":true,"samples":samples,"resolveDepth":false,"resolveStencil":false,"cube":false}).to_string()
}
fn format_of(r: &GpuResources, sample: u32) -> u32 {
    let name = r.texture(sample).unwrap().0.get();
    DEVICE.with_borrow(|d| d.formats[&name])
}
// The sample counts asked of the driver for colour buffers of a format, in order.
fn asked(format: u32) -> Vec<i32> {
    DEVICE.with_borrow(|d| d.multisampled.iter().filter(|(_, f)| *f == format).map(|(samples, _)| *samples).collect())
}
fn nothing_left(r: GpuResources) {
    drop(r);
    DEVICE.with_borrow(|d| {
        assert!(d.live.is_empty(), "every texture, framebuffer and buffer was deleted");
        assert_eq!((d.double_delete, d.errors), (0, 0));
    });
}

#[test]
fn a_half_float_target_takes_the_samples_the_driver_completes() {
    let mut r = owner();
    DEVICE.with_borrow_mut(|d| d.float_samples = Some(2));
    let image = colour(&mut r, true);
    let target = r.target(&target_of(image, 8)).unwrap();
    // Eight asked for, eight and four refused, two made: the colour stays half-float.
    assert_eq!(r.target_samples(target).unwrap(), 2);
    assert_eq!(format_of(&r, image), glow::RGBA16F);
    assert_eq!(asked(glow::RGBA16F), [8, 4, 2]);
    assert_eq!((r.limits().half_float, r.limits().half_float_samples), (true, 2));
    // The errors the refused buffers raised were read off.
    DEVICE.with_borrow(|d| assert_eq!(d.errors, 0));
    // The next target of the kind asks for what is known to work, at once.
    DEVICE.with_borrow_mut(|d| d.multisampled.clear());
    let image = colour(&mut r, true);
    let again = r.target(&target_of(image, 8)).unwrap();
    assert_eq!(r.target_samples(again).unwrap(), 2);
    assert_eq!(asked(glow::RGBA16F), [2]);
    // An 8-bit target keeps the samples of its own kind, and a resize keeps the answer.
    let plain = colour(&mut r, false);
    let eight = r.target(&target_of(plain, 8)).unwrap();
    assert_eq!(r.target_samples(eight).unwrap(), 8);
    r.resize_target(target, &target_of(image, 8)).unwrap();
    assert_eq!(r.target_samples(target).unwrap(), 2);
    nothing_left(r);
}

#[test]
fn a_driver_with_no_multisampled_half_float_keeps_the_half_float_colour() {
    let mut r = owner();
    DEVICE.with_borrow_mut(|d| d.float_samples = Some(0));
    let image = colour(&mut r, true);
    let target = r.target(&target_of(image, 4)).unwrap();
    assert_eq!(r.target_samples(target).unwrap(), 0);
    assert_eq!(format_of(&r, image), glow::RGBA16F);
    assert_eq!(asked(glow::RGBA16F), [4, 2]);
    assert_eq!((r.limits().half_float, r.limits().half_float_samples, r.limits().samples), (true, 0, i32::MAX));
    nothing_left(r);
}

#[test]
fn a_driver_with_no_half_float_target_is_given_an_eight_bit_one_with_its_samples() {
    let mut r = owner();
    DEVICE.with_borrow_mut(|d| d.refuses_float = true);
    let image = colour(&mut r, true);
    let target = r.target(&target_of(image, 4)).unwrap();
    // The plain half-float framebuffer was not complete, so no sample count
    // was tried on it: the image became 8-bit and took the four asked for.
    assert_eq!(format_of(&r, image), glow::RGBA8);
    assert_eq!(r.target_samples(target).unwrap(), 4);
    assert_eq!((asked(glow::RGBA16F), asked(glow::RGBA8)), (vec![], vec![4]));
    assert!(!r.limits().half_float);
    // From here on a half-float colour image is 8-bit before anything is tried.
    DEVICE.with_borrow_mut(|d| d.images.clear());
    let image = colour(&mut r, true);
    r.target(&target_of(image, 0)).unwrap();
    assert_eq!(DEVICE.with_borrow(|d| d.images.clone()), [(0, glow::RGBA8, 8, false)]);
    nothing_left(r);
}

#[test]
fn a_driver_that_was_asked_is_never_given_what_it_refuses() {
    let mut r = owner();
    // Refusing what the limits say it refuses would raise errors: none may come.
    DEVICE.with_borrow_mut(|d| {
        d.refuses_float = true;
        d.plain_samples = Some(4);
    });
    r.assume(crate::driver::Limits { half_float: false, half_float_samples: 0, samples: 4, ..crate::driver::Limits::UNASKED });
    let image = colour(&mut r, true);
    let target = r.target(&target_of(image, 8)).unwrap();
    assert_eq!((r.target_samples(target).unwrap(), format_of(&r, image)), (4, glow::RGBA8));
    assert_eq!((asked(glow::RGBA16F), asked(glow::RGBA8)), (vec![], vec![4]));
    assert_eq!(DEVICE.with_borrow(|d| d.images.clone()), [(0, glow::RGBA8, 8, false)]);
    nothing_left(r);
}

#[test]
fn only_a_plain_eight_bit_target_the_driver_does_not_complete_is_an_error() {
    let mut r = owner();
    // A buffer no count of samples completes, on a format every driver draws into.
    DEVICE.with_borrow_mut(|d| d.plain_samples = Some(-1));
    let image = colour(&mut r, false);
    let target = r.target(&target_of(image, 4)).unwrap();
    assert_eq!((r.target_samples(target).unwrap(), asked(glow::RGBA8)), (0, vec![4, 2]));
    // An image with no storage at all: nothing less is left to make.
    let broken = colour(&mut r, false);
    r.upload(broken).unwrap();
    let name = r.texture(broken).unwrap().0.get();
    DEVICE.with_borrow_mut(|d| {
        d.formats.insert(name, 0);
    });
    let error = r.target(&target_of(broken, 0)).unwrap_err();
    assert!(error.starts_with("incomplete native render target"), "{error}");
    nothing_left(r);
}

#[test]
fn a_driver_without_texture_storage_is_given_each_level_by_itself() {
    let mipmapped = serde_json::json!({"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1008,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":true,"compare":null}).to_string();
    let blocks = r#"[{"width":8,"height":8,"offset":0,"length":16},{"width":4,"height":4,"offset":16,"length":8}]"#;
    let upload = |storage: bool| {
        let mut r = owner();
        r.assume(crate::driver::Limits { storage, ..crate::driver::Limits::UNASKED });
        // An image with its pixels and a mipmap chain the driver makes.
        let plain = r.source(r#"{"width":4,"height":4,"depth":1,"target":3553,"format":1023,"dataType":1009,"srgb":false}"#).unwrap();
        r.source_pixels(plain, &[0; 64]).unwrap();
        let sample = r.sample(plain, &mipmapped).unwrap();
        r.upload(sample).unwrap();
        // A compressed image that brings each of its levels.
        let packed = r.source(r#"{"width":8,"height":8,"depth":1,"target":3553,"format":33777,"dataType":1009,"srgb":false}"#).unwrap();
        r.source_blocks(packed, &[0; 24], blocks).unwrap();
        let sample = r.sample(packed, &settings(1001)).unwrap();
        r.upload(sample).unwrap();
        // A second upload of the same image gives its levels again, at the same sizes.
        r.source_blocks(packed, &[1; 24], blocks).unwrap();
        r.upload(sample).unwrap();
        let seen = DEVICE.with_borrow(|d| (d.stored, d.images.clone(), d.mipmaps));
        nothing_left(r);
        seen
    };
    // With storage: one call for each image, and no level given a size by itself.
    assert_eq!(upload(true), (2, vec![], 1));
    assert_eq!(
        upload(false),
        (0, vec![(0, glow::RGBA8, 4, false), (0, 33777, 8, true), (1, 33777, 4, true), (0, 33777, 8, true), (1, 33777, 4, true)], 1)
    );
}
