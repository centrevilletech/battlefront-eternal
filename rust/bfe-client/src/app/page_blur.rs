//! Native compositor for PageTheme's CSS backdrop-filter. The game renderer
//! still owns the world frame; this only filters its finished colour target.
use glow::HasContext;
use std::rc::Rc;

/// Each handle belongs to its picture as soon as GL creates it. This
/// includes a partly built picture and the optional pause-menu copy.
struct Picture {
    gl: Rc<glow::Context>,
    texture: Option<glow::Texture>,
    target: Option<glow::Framebuffer>,
}

impl Picture {
    fn empty(gl: &Rc<glow::Context>) -> Self {
        Self { gl: Rc::clone(gl), texture: None, target: None }
    }

    fn storage(&mut self, [w, h]: [i32; 2]) -> Result<(), String> {
        let gl = &self.gl;
        unsafe {
            if self.texture.is_none() {
                self.texture = Some(gl.create_texture()?);
                gl.bind_texture(glow::TEXTURE_2D, self.texture);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            } else {
                gl.bind_texture(glow::TEXTURE_2D, self.texture);
            }
            gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA,
                glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None),
            );
            if self.target.is_none() {
                self.target = Some(gl.create_framebuffer()?);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.target);
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, self.texture, 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("page blur framebuffer is incomplete".into());
            }
        }
        Ok(())
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe {
            if let Some(target) = self.target { self.gl.delete_framebuffer(target); }
            if let Some(texture) = self.texture { self.gl.delete_texture(texture); }
        }
    }
}

pub(super) struct PageBlur {
    gl: Rc<glow::Context>,
    program: glow::Program,
    vao: Option<glow::VertexArray>,
    pictures: [Picture; 2],
    direction: Option<glow::UniformLocation>,
    size: [i32; 2],
    // A paused battle can keep a finished backdrop across draws.
    kept: Option<Picture>,
}
const VERTEX: &str = "out vec2 uv;void main(){vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));uv=p;gl_Position=vec4(p*2.-1.,0.,1.);}";
const FRAGMENT: &str = "in vec2 uv;out vec4 color;uniform sampler2D image;uniform vec2 direction;void main(){vec4 sum=vec4(0.);float weights=0.;for(int i=-6;i<=6;i++){float f=float(i)*.5;float weight=exp(-.5*f*f);sum+=texture(image,uv+direction*f)*weight;weights+=weight;}color=sum/weights;}";

/// The blur's vertex and fragment stage as a driver's compiler gets them.
pub(super) fn stages(es: bool) -> [String; 2] {
    [VERTEX, FRAGMENT].map(|body| format!("{}{body}", super::gpu_probe::own_prefix(es)))
}

impl PageBlur {
    pub fn new(gl: Rc<glow::Context>, size: [i32; 2]) -> Result<Self, String> {
        unsafe {
            let sources = stages(gl.get_parameter_string(glow::VERSION).contains("OpenGL ES"));
            let program = gl.create_program()?;
            // The owner survives suspension of battle loading and is dropped
            // on any early return, including errors in this constructor.
            let mut blur = Self {
                gl: Rc::clone(&gl),
                program,
                vao: None,
                pictures: std::array::from_fn(|_| Picture::empty(&gl)),
                direction: None,
                size,
                kept: None,
            };
            for (kind, source) in [glow::VERTEX_SHADER, glow::FRAGMENT_SHADER].into_iter().zip(sources) {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    return Err(error);
                }
                // The program keeps the attached stage alive through linking.
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            blur.vao = Some(gl.create_vertex_array()?);
            blur.direction = gl.get_uniform_location(program, "direction");
            for picture in &mut blur.pictures {
                picture.storage(size)?;
            }
            gl.use_program(Some(program));
            gl.uniform_1_i32(gl.get_uniform_location(program, "image").as_ref(), 0);
            gl.use_program(None);
            Ok(blur)
        }
    }

    pub fn apply(&self, target: glow::Framebuffer, sigma: f64) {
        self.draw(target, &self.pictures[0], Some(sigma));
    }

    /// Filter the canvas if requested, then put the selected picture on it.
    fn draw(&self, target: glow::Framebuffer, picture: &Picture, sigma: Option<f64>) {
        let gl = &self.gl;
        let [w, h] = self.size;
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            if let Some(sigma) = sigma {
                gl.disable(glow::BLEND);
                gl.disable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                gl.color_mask(true, true, true, true);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.pictures[0].target);
                gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                gl.use_program(Some(self.program));
                gl.bind_vertex_array(self.vao);
                gl.active_texture(glow::TEXTURE0);
                gl.viewport(0, 0, w, h);
                for pass in 0..2 {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, self.pictures[1 - pass].target);
                    gl.bind_texture(glow::TEXTURE_2D, self.pictures[pass].texture);
                    gl.uniform_2_f32(
                        self.direction.as_ref(),
                        if pass == 0 { sigma as f32 / w as f32 } else { 0. },
                        if pass == 1 { sigma as f32 / h as f32 } else { 0. },
                    );
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
                gl.use_program(None);
            }
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, picture.target);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        }
    }

    pub fn show_blurred(&self, target: glow::Framebuffer) {
        self.draw(target, &self.pictures[0], None);
    }

    /// Keeps the last filtered picture until [`Self::forget`].
    pub fn keep(&mut self) -> Result<(), String> {
        if self.kept.is_none() {
            let mut picture = Picture::empty(&self.gl);
            picture.storage(self.size)?;
            self.kept = Some(picture);
        }
        if let Some(target) = self.kept.as_ref().and_then(|picture| picture.target) {
            self.show_blurred(target);
        }
        Ok(())
    }

    pub fn show_kept(&self, target: glow::Framebuffer) -> bool {
        let Some(kept) = &self.kept else { return false };
        self.draw(target, kept, None);
        true
    }

    pub fn forget(&mut self) {
        self.kept = None;
    }

    pub fn resize(&mut self, size: [i32; 2]) -> Result<(), String> {
        if self.size != size {
            self.forget();
            for picture in &mut self.pictures {
                picture.storage(size)?;
            }
            self.size = size;
        }
        Ok(())
    }
}

impl Drop for PageBlur {
    fn drop(&mut self) {
        unsafe {
            if let Some(vao) = self.vao { self.gl.delete_vertex_array(vao); }
            self.gl.delete_program(self.program);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::Future, task::{Context, Waker}};

    #[test]
    #[ignore = "requires a headless OpenGL or GLES context"]
    fn page_blur_releases_partial_and_cancelled_admissions() -> Result<(), String> {
        let context = crate::headless::headless()?;
        let canvas = crate::canvas::Canvas::new(context.gl(), [8, 8])?;
        let gl = canvas.shared_gl();
        let names = |picture: &Picture| (picture.texture.unwrap(), picture.target.unwrap());

        // A zero-sized attachment is legal storage but cannot complete
        // a framebuffer. Exercise the error after both names were created.
        let mut partial = Picture::empty(&gl);
        assert!(partial.storage([0, 8]).is_err());
        let (texture, target) = names(&partial);
        drop(partial);
        assert!(PageBlur::new(Rc::clone(&gl), [0, 8]).is_err());

        // SAFETY: all names and queries belong to the current test context.
        unsafe {
            assert!(!gl.is_texture(texture));
            assert!(!gl.is_framebuffer(target));
            for _ in 0..3 {
                let mut blur = PageBlur::new(Rc::clone(&gl), [8, 8])?;
                blur.apply(canvas.framebuffer, 2.);
                blur.keep()?;
                let (saved_texture, saved_target) = names(blur.kept.as_ref().unwrap());
                blur.forget();
                blur.forget();
                assert!(!gl.is_texture(saved_texture));
                assert!(!gl.is_framebuffer(saved_target));
                blur.keep()?;
                let pictures = [names(&blur.pictures[0]), names(&blur.pictures[1]), names(blur.kept.as_ref().unwrap())];
                let program = blur.program;
                assert!(gl.is_program(program));
                assert_ne!(gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING), 0);
                for (texture, target) in pictures {
                    assert!(gl.is_texture(texture));
                    assert!(gl.is_framebuffer(target));
                }

                // Battle loading can be cancelled at the next yield, before
                // a BattleController exists to run its teardown.
                let mut loading = Box::pin(async move {
                    std::future::pending::<()>().await;
                    drop(blur);
                });
                assert!(loading.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
                drop(loading);
                assert!(!gl.is_program(program));
                assert_eq!(gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING), 0);
                for (texture, target) in pictures {
                    assert!(!gl.is_texture(texture));
                    assert!(!gl.is_framebuffer(target));
                }
                assert!(gl.is_framebuffer(canvas.framebuffer));
                assert_eq!(gl.get_error(), glow::NO_ERROR);
            }
        }
        Ok(())
    }
}
