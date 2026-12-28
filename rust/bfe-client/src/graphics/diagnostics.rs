//! Bottom-up canvas captures and small samples of the battle's intermediate images.

use glow::HasContext;

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Scene,
    Shell,
}

fn rgba_len([width, height]: [i32; 2]) -> Option<usize> {
    if width <= 0 || height <= 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
        .filter(|&len| len <= isize::MAX as usize)
}

/// Leave the canvas bound for the next pass. The shell keeps byte alignment
/// after a capture, while a scene capture preserves its caller's alignment.
pub(crate) fn read_rgba8(
    gl: &glow::Context,
    framebuffer: glow::Framebuffer,
    size: [i32; 2],
    target: Target,
) -> Result<Vec<u8>, String> {
    let label = match target {
        Target::Scene => "native scene",
        Target::Shell => "shell",
    };
    let len = rgba_len(size).ok_or_else(|| format!("invalid {label} capture size {size:?}"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|e| format!("{label} capture allocation: {e}"))?;
    bytes.resize(len, 0);
    read(
        gl,
        Some(framebuffer),
        size,
        0,
        &mut Pixels::Bytes(&mut bytes),
        matches!(target, Target::Scene),
    )?;
    let error = crate::headless::gl_error(gl);
    if error != glow::NO_ERROR {
        return Err(format!("{label} GL error {error}"));
    }
    Ok(bytes)
}

/// Reuse the upload scratch allocation while the window size is steady.
pub(crate) fn read_overlay(
    gl: &glow::Context,
    size: [u32; 2],
    pixels: &mut Vec<u8>,
) -> Result<(), String> {
    read_canvas(gl, None, size, pixels)
}

pub(super) fn read_canvas(
    gl: &glow::Context,
    framebuffer: Option<glow::Framebuffer>,
    size: [u32; 2],
    pixels: &mut Vec<u8>,
) -> Result<(), String> {
    let size = size.map(|v| v as i32);
    pixels.resize(rgba_len(size).ok_or("invalid overlay dimensions")?, 0);
    read(gl, framebuffer, size, 0, &mut Pixels::Bytes(pixels), true)
}

/// Read just the middle scanline before the pause screenshot binds the canvas.
/// Float attachments need RGBA/FLOAT on ES. Keep NaNs visible in the counts.
pub(crate) fn sample_row(
    gl: &glow::Context,
    framebuffer: glow::Framebuffer,
    [width, height]: [i32; 2],
    wide: bool,
) -> String {
    let Some(len) = rgba_len([width, 1]).filter(|_| height > 0) else {
        return "no image".into();
    };
    let sample = |mut row: Pixels<'_>| {
        if let Err(error) = read(gl, Some(framebuffer), [width, 1], height / 2, &mut row, true) {
            return error;
        }
        let error = crate::headless::gl_error(gl);
        if error != glow::NO_ERROR {
            return format!("GL error {error:#x}");
        }
        match row {
            Pixels::Floats(row) => row_summary(row, 255.),
            Pixels::Bytes(row) => row_summary(row, 1.),
        }
    };
    if wide {
        sample(Pixels::Floats(&mut vec![0.; len]))
    } else {
        sample(Pixels::Bytes(&mut vec![0; len]))
    }
}

pub(crate) fn row_summary<T: Into<f32> + Copy>(row: &[T], scale: f32) -> String {
    let mut dark = 0;
    let mut invalid = 0;
    let mut sum = 0.;
    for rgba in row.as_chunks::<4>().0 {
        let rgb: [f32; 3] = [rgba[0], rgba[1], rgba[2]].map(Into::into);
        if rgb.iter().any(|v| !v.is_finite()) {
            invalid += 1;
            continue;
        }
        let mean = rgb.iter().map(|v| (v * scale).clamp(0., 255.)).sum::<f32>() / 3.;
        sum += mean;
        dark += usize::from(mean < 10.);
    }
    let pixels = row.len() / 4;
    format!("mean {:.1}, dark {dark}/{pixels}, nonfinite {invalid}", sum / (pixels - invalid).max(1) as f32)
}

enum Pixels<'a> {
    Bytes(&'a mut [u8]),
    Floats(&'a mut [f32]),
}

fn read(
    gl: &glow::Context,
    framebuffer: Option<glow::Framebuffer>,
    size: [i32; 2],
    y: i32,
    pixels: &mut Pixels<'_>,
    preserve: bool,
) -> Result<(), String> {
    let len = rgba_len(size).ok_or("invalid read dimensions")?;
    let (format, bytes): (_, &mut [u8]) = match pixels {
        Pixels::Bytes(row) if row.len() >= len => (glow::UNSIGNED_BYTE, row),
        Pixels::Floats(row) if row.len() >= len => (glow::FLOAT, bytemuck::cast_slice_mut::<f32, u8>(row)),
        _ => return Err("short pixel buffer".into()),
    };
    // SAFETY: glow passes only a pointer to the driver. Require host memory
    // with no offset or row stride and room for four bytes or floats per pixel.
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer);
        if gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) != 0
            || gl.get_parameter_i32(glow::PACK_ROW_LENGTH) != 0
            || gl.get_parameter_i32(glow::PACK_SKIP_PIXELS) != 0
            || gl.get_parameter_i32(glow::PACK_SKIP_ROWS) != 0
        {
            return Err("canvas requires tightly packed pixels in host memory".into());
        }
        let alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.read_pixels(
            0,
            y,
            size[0],
            size[1],
            glow::RGBA,
            format,
            glow::PixelPackData::Slice(Some(bytes)),
        );
        if preserve {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dark_row_distinguishes_bad_rgb_from_black_and_ignores_alpha() {
        let row = [0., 0., 0., 1., 2., 1., 1., f32::NAN, 0., f32::INFINITY, 0., 1.];
        assert_eq!(row_summary(&row, 255.), "mean 127.5, dark 1/3, nonfinite 1");
    }

    #[test]
    fn capture_size_is_tightly_packed_and_fits_a_byte_slice() {
        assert_eq!(rgba_len([3, 7]), Some(84));
        assert_eq!(rgba_len([0, 1]), None);
        assert_eq!(rgba_len([1, -1]), None);
        assert_eq!(rgba_len([i32::MAX; 2]), None);
    }
}
