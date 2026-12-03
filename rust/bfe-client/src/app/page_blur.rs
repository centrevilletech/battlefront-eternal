//! Native compositor for PageTheme's CSS backdrop-filter. The game renderer
//! still owns the world frame; this only filters its finished colour target.
use glow::HasContext;
pub(super) struct PageBlur {
    program: glow::Program,
    vao: glow::VertexArray,
    textures: [glow::Texture; 2],
    targets: [glow::Framebuffer; 2],
    direction: Option<glow::UniformLocation>,
    size: [i32; 2],
    // A finished backdrop kept while it cannot change (a paused battle), so
    // later frames show it instead of drawing and filtering it again.
    kept: Option<(glow::Texture, glow::Framebuffer)>,
}
const VERTEX: &str = "out vec2 uv;void main(){vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));uv=p;gl_Position=vec4(p*2.-1.,0.,1.);}";
const FRAGMENT: &str = "in vec2 uv;out vec4 color;uniform sampler2D image;uniform vec2 direction;void main(){vec4 sum=vec4(0.);float weights=0.;for(int i=-6;i<=6;i++){float f=float(i)*.5;float weight=exp(-.5*f*f);sum+=texture(image,uv+direction*f)*weight;weights+=weight;}color=sum/weights;}";

/// The blur's vertex and fragment stage as a driver's compiler gets them.
pub(super) fn stages(es: bool) -> [String; 2] {
    [VERTEX, FRAGMENT].map(|body| format!("{}{body}", super::gpu_probe::own_prefix(es)))
}

impl PageBlur {
    pub fn new(gl: &glow::Context, size: [i32; 2]) -> Result<Self, String> {
        unsafe {
            let [vertex, fragment] = stages(gl.get_parameter_string(glow::VERSION).contains("OpenGL ES"));
            let compile = |kind, text: &str| -> Result<glow::Shader, String> {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, text);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    return Err(error);
                }
                Ok(shader)
            };
            let vs=compile(glow::VERTEX_SHADER,&vertex)?;
            let fs=compile(glow::FRAGMENT_SHADER,&fragment)?;
            let program = gl.create_program()?;
            gl.attach_shader(program, vs);
            gl.attach_shader(program, fs);
            gl.link_program(program);
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            if !gl.get_program_link_status(program) {
                let error = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(error);
            }
            let mut blur = Self {
                program,
                vao: gl.create_vertex_array()?,
                textures: [gl.create_texture()?, gl.create_texture()?],
                targets: [gl.create_framebuffer()?, gl.create_framebuffer()?],
                direction: gl.get_uniform_location(program, "direction"),
                size,
                kept: None,
            };
            let (textures, targets) = (blur.textures, blur.targets);
            for i in 0..2 {
                gl.bind_texture(glow::TEXTURE_2D, Some(textures[i]));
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
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    size[0],
                    size[1],
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets[i]));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(textures[i]),
                    0,
                );
                if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    blur.dispose(gl);
                    return Err("page blur framebuffer is incomplete".into());
                }
            }
            gl.use_program(Some(program));
            gl.uniform_1_i32(gl.get_uniform_location(program, "image").as_ref(), 0);
            Ok(blur)
        }
    }
    pub fn apply(&self, gl: &glow::Context, target: glow::Framebuffer, sigma: f64) {
        unsafe {
            let [w, h] = self.size;
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.color_mask(true, true, true, true);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.targets[0]));
            gl.blit_framebuffer(
                0,
                0,
                w,
                h,
                0,
                0,
                w,
                h,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.viewport(0, 0, w, h);
            for pass in 0..2 {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.targets[1 - pass]));
                gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[pass]));
                gl.uniform_2_f32(
                    self.direction.as_ref(),
                    if pass == 0 {
                        sigma as f32 / w as f32
                    } else {
                        0.
                    },
                    if pass == 1 {
                        sigma as f32 / h as f32
                    } else {
                        0.
                    },
                );
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
        }
        self.show_blurred(gl, target);
    }
    /// Copies the last filtered picture to `target`.
    pub fn show_blurred(&self, gl: &glow::Context, target: glow::Framebuffer) {
        Self::copy(gl, self.targets[0], target, self.size);
    }
    /// Keeps the last filtered picture until [`Self::forget`].
    pub fn keep(&mut self, gl: &glow::Context) -> Result<(), String> {
        if self.kept.is_none() {
            unsafe {
                let texture = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, self.size[0], self.size[1], 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                let target = gl.create_framebuffer()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
                self.kept = Some((texture, target));
            }
        }
        if let Some((_, kept)) = self.kept {
            Self::copy(gl, self.targets[0], kept, self.size);
        }
        Ok(())
    }
    /// Copies the kept picture to `target`; false when nothing is kept.
    pub fn show_kept(&self, gl: &glow::Context, target: glow::Framebuffer) -> bool {
        let Some((_, kept)) = self.kept else { return false };
        Self::copy(gl, kept, target, self.size);
        true
    }
    pub fn forget(&mut self, gl: &glow::Context) {
        if let Some((texture, target)) = self.kept.take() {
            unsafe {
                gl.delete_framebuffer(target);
                gl.delete_texture(texture);
            }
        }
    }
    fn copy(gl: &glow::Context, from: glow::Framebuffer, to: glow::Framebuffer, [w, h]: [i32; 2]) {
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to));
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        }
    }
    pub fn resize(&mut self, gl: &glow::Context, size: [i32; 2]) {
        if self.size == size {
            return;
        }
        self.size = size;
        self.forget(gl);
        unsafe {
            for texture in self.textures {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    size[0],
                    size[1],
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
            }
        }
    }
    pub fn dispose(&mut self, gl: &glow::Context) {
        self.forget(gl);
        unsafe {
            for texture in self.textures {
                gl.delete_texture(texture);
            }
            for target in self.targets {
                gl.delete_framebuffer(target);
            }
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.program);
        }
    }
}
