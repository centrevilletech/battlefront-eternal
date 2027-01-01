//! RGBA8 images as clamped, linear-filtered OpenGL textures: the menu's art and the battle's
//! pictures alike.
use glow::HasContext;

/// Creates a linear-filtered `CLAMP_TO_EDGE` 2D OpenGL texture from raw RGBA8 bytes.
pub(crate) fn upload_rgba(
    gl: &glow::Context,
    width: i32,
    height: i32,
    rgba: &[u8],
) -> Result<glow::Texture, String> {
    write_rgba(gl, None, width, height, rgba)
}

/// Replace a live HUD atlas in place, or create a new clamped image.
pub(crate) fn write_rgba(
    gl: &glow::Context,
    existing: Option<glow::Texture>,
    width: i32,
    height: i32,
    rgba: &[u8],
) -> Result<glow::Texture, String> {
    unsafe {
        let tex = match existing {
            Some(texture) => texture,
            None => gl.create_texture().map_err(|e| e.to_string())?,
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(rgba)),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);
        Ok(tex)
    }
}
