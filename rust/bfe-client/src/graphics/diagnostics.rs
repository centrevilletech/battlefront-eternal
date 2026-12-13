//! Bottom-up RGBA8 captures from the native shell and scene canvases.

use glow::HasContext;

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Scene,
    Shell,
}

fn rgba8_len([width, height]: [i32; 2]) -> Option<usize> {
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
    let len = rgba8_len(size).ok_or_else(|| format!("invalid {label} capture size {size:?}"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|e| format!("{label} capture allocation: {e}"))?;
    bytes.resize(len, 0);
    read(
        gl,
        Some(framebuffer),
        size,
        &mut bytes,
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
    pixels.resize(rgba8_len(size).ok_or("invalid overlay dimensions")?, 0);
    read(gl, framebuffer, size, pixels, true)
}

fn read(
    gl: &glow::Context,
    framebuffer: Option<glow::Framebuffer>,
    size: [i32; 2],
    bytes: &mut [u8],
    preserve: bool,
) -> Result<(), String> {
    // SAFETY: glow passes only a pointer to the driver. Require host memory
    // with no offset or row stride, and pack width * 4 bytes into each row.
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
            0,
            size[0],
            size[1],
            glow::RGBA,
            glow::UNSIGNED_BYTE,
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
    fn capture_size_is_tightly_packed_and_fits_a_byte_slice() {
        assert_eq!(rgba8_len([3, 7]), Some(84));
        assert_eq!(rgba8_len([0, 1]), None);
        assert_eq!(rgba8_len([1, -1]), None);
        assert_eq!(rgba8_len([i32::MAX; 2]), None);
    }
}
