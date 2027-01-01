use crate::preview::{PreviewModel, PreviewPixels, PreviewTexture, PreviewVertex};
use crate::texture::{TexFormat, decode_rgba8};
use anyhow::{Result, anyhow};
use glow::HasContext;
use std::num::NonZeroU32;

const FOV_Y: f32 = 35.0 * std::f32::consts::PI / 180.0;
const MAX_PITCH: f32 = 1.5;
const ROTATE_SPEED: f32 = 0.003;
const ZOOM_SPEED: f32 = 0.002;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 3.0;
const FRAMING: f32 = 1.05;
const SAMPLES: i32 = 4;
const CLEAR: [f32; 4] = [0.09, 0.09, 0.11, 1.0];

const VERTEX_SHADER: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_nrm;
layout(location = 2) in vec2 a_uv;
uniform mat4 u_mvp;
out vec3 v_nrm;
out vec2 v_uv;
void main() {
    v_nrm = a_nrm;
    v_uv = a_uv;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const FRAGMENT_SHADER: &str = r#"
uniform sampler2D u_tex;
uniform float u_has_tex;
uniform float u_clip;
uniform vec3 u_light;
in vec3 v_nrm;
in vec2 v_uv;
out vec4 o_color;
void main() {
    vec4 c = u_has_tex > 0.5 ? texture(u_tex, v_uv) : vec4(0.6, 0.6, 0.6, 1.0);
    if (c.a < u_clip) discard;
    vec3 n = normalize(v_nrm);
    if (!gl_FrontFacing) n = -n;
    float d = max(dot(n, u_light), 0.0);
    vec3 col = c.rgb * (0.55 + 0.45 * d);
    o_color = vec4(pow(col, vec3(1.0 / 2.2)), 1.0);
}
"#;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitCamera {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub pan: [f32; 3],
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.15,
            zoom: 1.0,
            pan: [0.0; 3],
        }
    }
}

impl OrbitCamera {
    pub fn rotate(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * ROTATE_SPEED;
        self.pitch = (self.pitch + dy * ROTATE_SPEED).clamp(-MAX_PITCH, MAX_PITCH);
    }

    pub fn zoom(&mut self, delta: f32) {
        self.zoom = (self.zoom * (-delta * ZOOM_SPEED).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let scale = 2.0 * (FOV_Y * 0.5).tan() * self.distance();
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let right = [cos_yaw, 0.0, -sin_yaw];
        let up = [-sin_pitch * sin_yaw, cos_pitch, -sin_pitch * cos_yaw];
        for i in 0..3 {
            self.pan[i] += (up[i] * dy - right[i] * dx) * scale;
        }
    }

    fn distance(&self) -> f32 {
        FRAMING / (FOV_Y * 0.5).sin() * self.zoom
    }
}

struct Draw {
    first_index: u32,
    index_count: u32,
    texture: Option<glow::NativeTexture>,
    alpha_clip: f32,
}

struct Mesh {
    vao: glow::NativeVertexArray,
    vbo: glow::NativeBuffer,
    ebo: glow::NativeBuffer,
    textures: Vec<glow::NativeTexture>,
    draws: Vec<Draw>,
    center: [f32; 3],
    radius: f32,
}

struct Target {
    width: u32,
    height: u32,
    msaa_fbo: glow::NativeFramebuffer,
    msaa_color: glow::NativeRenderbuffer,
    msaa_depth: glow::NativeRenderbuffer,
    resolve_fbo: glow::NativeFramebuffer,
    texture: glow::NativeTexture,
}

pub struct GlPreview {
    program: glow::NativeProgram,
    u_mvp: Option<glow::NativeUniformLocation>,
    u_tex: Option<glow::NativeUniformLocation>,
    u_has_tex: Option<glow::NativeUniformLocation>,
    u_clip: Option<glow::NativeUniformLocation>,
    u_light: Option<glow::NativeUniformLocation>,
    s3tc: bool,
    bptc: bool,
    mesh: Option<Mesh>,
    target: Option<Target>,
}

impl GlPreview {
    pub fn new(gl: &glow::Context) -> Result<Self> {
        let header = if gl.version().is_embedded {
            "#version 300 es\nprecision highp float;\n"
        } else {
            "#version 330 core\n"
        };
        unsafe {
            let program = gl.create_program().map_err(|e| anyhow!(e))?;
            let mut shaders = Vec::new();
            for (kind, source) in [
                (glow::VERTEX_SHADER, VERTEX_SHADER),
                (glow::FRAGMENT_SHADER, FRAGMENT_SHADER),
            ] {
                let shader = gl.create_shader(kind).map_err(|e| anyhow!(e))?;
                gl.shader_source(shader, &format!("{header}{source}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let log = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    gl.delete_program(program);
                    return Err(anyhow!("shader compile failed: {log}"));
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.link_program(program);
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if !gl.get_program_link_status(program) {
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(anyhow!("program link failed: {log}"));
            }
            let has = |extension: &str| gl.supported_extensions().contains(extension);
            
            Ok(Self {
                u_mvp: gl.get_uniform_location(program, "u_mvp"),
                u_tex: gl.get_uniform_location(program, "u_tex"),
                u_has_tex: gl.get_uniform_location(program, "u_has_tex"),
                u_clip: gl.get_uniform_location(program, "u_clip"),
                u_light: gl.get_uniform_location(program, "u_light"),
                program,
                s3tc: has("GL_EXT_texture_compression_s3tc")
                    && (has("GL_EXT_texture_sRGB") || has("GL_EXT_texture_compression_s3tc_srgb")),
                bptc: has("GL_ARB_texture_compression_bptc")
                    || has("GL_EXT_texture_compression_bptc"),
                mesh: None,
                target: None,
            })
        }
    }

    pub fn has_model(&self) -> bool {
        self.mesh.is_some()
    }

    pub fn upload(&mut self, gl: &glow::Context, model: &PreviewModel) -> Result<()> {
        let saved = SavedState::capture(gl);
        let result = self.upload_inner(gl, model);
        saved.restore(gl);
        result
    }

    fn upload_inner(&mut self, gl: &glow::Context, model: &PreviewModel) -> Result<()> {
        if let Some(old) = self.mesh.take() {
            delete_mesh(gl, old);
        }
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            gl.active_texture(glow::TEXTURE0);
            let mut textures = Vec::with_capacity(model.textures.len());
            for t in &model.textures {
                let tex = gl.create_texture().map_err(|e| anyhow!(e))?;
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                self.upload_pixels(gl, t)?;
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MIN_FILTER,
                    glow::LINEAR_MIPMAP_LINEAR as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::LINEAR as i32,
                );
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
                textures.push(tex);
            }

            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                as_bytes(&model.vertices),
                glow::STATIC_DRAW,
            );
            let ebo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                as_bytes(&model.indices),
                glow::STATIC_DRAW,
            );
            let stride = size_of::<PreviewVertex>() as i32;
            for (index, size, offset) in [(0, 3, 0), (1, 3, 12), (2, 2, 24)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, stride, offset);
            }
            gl.bind_vertex_array(None);

            let index_total = model.indices.len() as u64;
            let draws = model
                .draws
                .iter()
                .filter(|d| u64::from(d.first_index) + u64::from(d.index_count) <= index_total)
                .map(|d| Draw {
                    first_index: d.first_index,
                    index_count: d.index_count,
                    texture: d.texture.and_then(|i| textures.get(i).copied()),
                    alpha_clip: d.alpha_clip.unwrap_or(-1.0),
                })
                .collect();

            let b = model.bounds;
            let center = [
                (b.min[0] + b.max[0]) * 0.5,
                (b.min[1] + b.max[1]) * 0.5,
                (b.min[2] + b.max[2]) * 0.5,
            ];
            let radius = (0..3)
                .map(|i| (b.max[i] - b.min[i]) * 0.5)
                .map(|h| h * h)
                .sum::<f32>()
                .sqrt()
                .max(0.01);

            self.mesh = Some(Mesh {
                vao,
                vbo,
                ebo,
                textures,
                draws,
                center,
                radius,
            });
        }
        Ok(())
    }

    fn block_format(&self, format: TexFormat, srgb: bool) -> Option<u32> {
        match (format, srgb) {
            (TexFormat::Bc1, true) if self.s3tc => Some(glow::COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT),
            (TexFormat::Bc1, false) if self.s3tc => Some(glow::COMPRESSED_RGBA_S3TC_DXT1_EXT),
            (TexFormat::Bc3, true) if self.s3tc => Some(glow::COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT),
            (TexFormat::Bc3, false) if self.s3tc => Some(glow::COMPRESSED_RGBA_S3TC_DXT5_EXT),
            (TexFormat::Bc7, true) if self.bptc => Some(glow::COMPRESSED_SRGB_ALPHA_BPTC_UNORM),
            (TexFormat::Bc7, false) if self.bptc => Some(glow::COMPRESSED_RGBA_BPTC_UNORM),
            _ => None,
        }
    }

    fn upload_pixels(&self, gl: &glow::Context, t: &PreviewTexture) -> Result<()> {
        let decoded;
        let rgba = match &t.pixels {
            PreviewPixels::Rgba8(rgba) => rgba,
            PreviewPixels::Blocks(format, mips) => {
                if let Some(internal) = self.block_format(*format, t.srgb) {
                    for (level, m) in mips.iter().enumerate() {
                        unsafe {
                            gl.compressed_tex_image_2d(
                                glow::TEXTURE_2D,
                                level as i32,
                                internal as i32,
                                m.width as i32,
                                m.height as i32,
                                0,
                                m.data.len() as i32,
                                &m.data,
                            );
                        }
                    }
                    return Ok(());
                }
                
                decoded = decode_rgba8(*format, &mips[0])?;
                &decoded
            }
        };
        
        let internal = if t.srgb {
            glow::SRGB8_ALPHA8
        } else {
            glow::RGBA8
        };
        unsafe {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal as i32,
                t.width as i32,
                t.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
            gl.generate_mipmap(glow::TEXTURE_2D);
        }
        
        Ok(())
    }

    pub fn render(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        camera: &OrbitCamera,
    ) -> Result<NonZeroU32> {
        let saved = SavedState::capture(gl);
        let result = self.render_inner(gl, width.max(1), height.max(1), camera);
        saved.restore(gl);
        result
    }

    fn render_inner(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        camera: &OrbitCamera,
    ) -> Result<NonZeroU32> {
        if self
            .target
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height)
        {
            if let Some(old) = self.target.take() {
                delete_target(gl, old);
            }
            self.target = Some(create_target(gl, width, height)?);
        }
        let Some(target) = self.target.as_ref() else {
            return Err(anyhow!("no render target"));
        };
        let (w, h) = (width as i32, height as i32);
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.msaa_fbo));
            gl.viewport(0, 0, w, h);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LESS);
            gl.depth_mask(true);
            gl.color_mask(true, true, true, true);
            gl.clear_color(CLEAR[0], CLEAR[1], CLEAR[2], CLEAR[3]);
            gl.clear_depth_f32(1.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);

            if let Some(mesh) = &self.mesh {
                let dir = [
                    camera.pitch.cos() * camera.yaw.sin(),
                    camera.pitch.sin(),
                    camera.pitch.cos() * camera.yaw.cos(),
                ];
                let distance = mesh.radius * camera.distance();
                let target: [f32; 3] =
                    std::array::from_fn(|i| mesh.center[i] + camera.pan[i] * mesh.radius);
                let reach =
                    mesh.radius * (1.5 + camera.pan.iter().map(|p| p * p).sum::<f32>().sqrt());
                let eye = [
                    target[0] + dir[0] * distance,
                    target[1] + dir[1] * distance,
                    target[2] + dir[2] * distance,
                ];
                let near = (distance - reach).max(distance * 0.01);
                let far = distance + reach;
                let view = look_at(eye, target, [0.0, 1.0, 0.0]);
                let proj = perspective(FOV_Y, w as f32 / h as f32, near, far);
                let mvp = mul(&proj, &view);
                let right = normalize(cross([0.0, 1.0, 0.0], dir));
                let light = normalize([
                    dir[0] + right[0] * 0.4,
                    dir[1] + 0.6,
                    dir[2] + right[2] * 0.4,
                ]);

                gl.use_program(Some(self.program));
                gl.uniform_matrix_4_f32_slice(self.u_mvp.as_ref(), false, mvp.as_flattened());
                gl.uniform_3_f32(self.u_light.as_ref(), light[0], light[1], light[2]);
                gl.uniform_1_i32(self.u_tex.as_ref(), 0);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_vertex_array(Some(mesh.vao));
                for d in &mesh.draws {
                    gl.bind_texture(glow::TEXTURE_2D, d.texture);
                    gl.uniform_1_f32(
                        self.u_has_tex.as_ref(),
                        if d.texture.is_some() { 1.0 } else { 0.0 },
                    );
                    gl.uniform_1_f32(self.u_clip.as_ref(), d.alpha_clip);
                    gl.draw_elements(
                        glow::TRIANGLES,
                        d.index_count as i32,
                        glow::UNSIGNED_INT,
                        (d.first_index * 4) as i32,
                    );
                }
            }

            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.msaa_fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.resolve_fbo));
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
        }
        Ok(target.texture.0)
    }

    pub fn destroy(mut self, gl: &glow::Context) {
        if let Some(mesh) = self.mesh.take() {
            delete_mesh(gl, mesh);
        }
        if let Some(target) = self.target.take() {
            delete_target(gl, target);
        }
        unsafe { gl.delete_program(self.program) };
    }
}

fn create_target(gl: &glow::Context, width: u32, height: u32) -> Result<Target> {
    let (w, h) = (width as i32, height as i32);
    unsafe {
        let texture = gl.create_texture().map_err(|e| anyhow!(e))?;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            w,
            h,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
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

        let resolve_fbo = gl.create_framebuffer().map_err(|e| anyhow!(e))?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolve_fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );

        let msaa_color = gl.create_renderbuffer().map_err(|e| anyhow!(e))?;
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(msaa_color));
        gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, SAMPLES, glow::RGBA8, w, h);
        let msaa_depth = gl.create_renderbuffer().map_err(|e| anyhow!(e))?;
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(msaa_depth));
        gl.renderbuffer_storage_multisample(
            glow::RENDERBUFFER,
            SAMPLES,
            glow::DEPTH_COMPONENT24,
            w,
            h,
        );
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        let msaa_fbo = gl.create_framebuffer().map_err(|e| anyhow!(e))?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(msaa_fbo));
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::RENDERBUFFER,
            Some(msaa_color),
        );
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::RENDERBUFFER,
            Some(msaa_depth),
        );
        let target = Target {
            width,
            height,
            msaa_fbo,
            msaa_color,
            msaa_depth,
            resolve_fbo,
            texture,
        };
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            delete_target(gl, target);
            return Err(anyhow!("preview framebuffer is incomplete"));
        }
        Ok(target)
    }
}

fn delete_target(gl: &glow::Context, t: Target) {
    unsafe {
        gl.delete_framebuffer(t.msaa_fbo);
        gl.delete_framebuffer(t.resolve_fbo);
        gl.delete_renderbuffer(t.msaa_color);
        gl.delete_renderbuffer(t.msaa_depth);
        gl.delete_texture(t.texture);
    }
}

fn delete_mesh(gl: &glow::Context, m: Mesh) {
    unsafe {
        gl.delete_vertex_array(m.vao);
        gl.delete_buffer(m.vbo);
        gl.delete_buffer(m.ebo);
        for t in m.textures {
            gl.delete_texture(t);
        }
    }
}

struct SavedState {
    draw_fbo: i32,
    read_fbo: i32,
    viewport: [i32; 4],
    program: i32,
    vao: i32,
    array_buffer: i32,
    unpack_buffer: i32,
    renderbuffer: i32,
    active_texture: i32,
    texture: i32,
    unpack_alignment: i32,
    unpack_row_length: i32,
    depth_test: bool,
    cull_face: bool,
    blend: bool,
    scissor: bool,
    stencil: bool,
    depth_mask: bool,
    color_mask: [bool; 4],
    clear_color: [f32; 4],
}

impl SavedState {
    fn capture(gl: &glow::Context) -> Self {
        unsafe {
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let mut clear_color = [0.0; 4];
            gl.get_parameter_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear_color);
            let active_texture = gl.get_parameter_i32(glow::ACTIVE_TEXTURE);
            gl.active_texture(glow::TEXTURE0);
            let state = Self {
                draw_fbo: gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                read_fbo: gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
                viewport,
                program: gl.get_parameter_i32(glow::CURRENT_PROGRAM),
                vao: gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING),
                array_buffer: gl.get_parameter_i32(glow::ARRAY_BUFFER_BINDING),
                unpack_buffer: gl.get_parameter_i32(glow::PIXEL_UNPACK_BUFFER_BINDING),
                renderbuffer: gl.get_parameter_i32(glow::RENDERBUFFER_BINDING),
                active_texture,
                texture: gl.get_parameter_i32(glow::TEXTURE_BINDING_2D),
                unpack_alignment: gl.get_parameter_i32(glow::UNPACK_ALIGNMENT),
                unpack_row_length: gl.get_parameter_i32(glow::UNPACK_ROW_LENGTH),
                depth_test: gl.is_enabled(glow::DEPTH_TEST),
                cull_face: gl.is_enabled(glow::CULL_FACE),
                blend: gl.is_enabled(glow::BLEND),
                scissor: gl.is_enabled(glow::SCISSOR_TEST),
                stencil: gl.is_enabled(glow::STENCIL_TEST),
                depth_mask: gl.get_parameter_bool(glow::DEPTH_WRITEMASK),
                color_mask: gl.get_parameter_bool_array::<4>(glow::COLOR_WRITEMASK),
                clear_color,
            };
            gl.active_texture(active_texture as u32);
            state
        }
    }

    fn restore(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(
                glow::DRAW_FRAMEBUFFER,
                id(self.draw_fbo).map(glow::NativeFramebuffer),
            );
            gl.bind_framebuffer(
                glow::READ_FRAMEBUFFER,
                id(self.read_fbo).map(glow::NativeFramebuffer),
            );
            let [x, y, w, h] = self.viewport;
            gl.viewport(x, y, w, h);
            gl.use_program(id(self.program).map(glow::NativeProgram));
            gl.bind_vertex_array(id(self.vao).map(glow::NativeVertexArray));
            gl.bind_buffer(
                glow::ARRAY_BUFFER,
                id(self.array_buffer).map(glow::NativeBuffer),
            );
            gl.bind_buffer(
                glow::PIXEL_UNPACK_BUFFER,
                id(self.unpack_buffer).map(glow::NativeBuffer),
            );
            gl.bind_renderbuffer(
                glow::RENDERBUFFER,
                id(self.renderbuffer).map(glow::NativeRenderbuffer),
            );
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, id(self.texture).map(glow::NativeTexture));
            gl.active_texture(self.active_texture as u32);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, self.unpack_alignment);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, self.unpack_row_length);
            for (cap, on) in [
                (glow::DEPTH_TEST, self.depth_test),
                (glow::CULL_FACE, self.cull_face),
                (glow::BLEND, self.blend),
                (glow::SCISSOR_TEST, self.scissor),
                (glow::STENCIL_TEST, self.stencil),
            ] {
                if on {
                    gl.enable(cap);
                } else {
                    gl.disable(cap);
                }
            }
            gl.depth_mask(self.depth_mask);
            let [r, g, b, a] = self.color_mask;
            gl.color_mask(r, g, b, a);
            let [r, g, b, a] = self.clear_color;
            gl.clear_color(r, g, b, a);
        }
    }
}

fn id(raw: i32) -> Option<NonZeroU32> {
    NonZeroU32::new(raw as u32)
}

fn as_bytes<T: Copy>(data: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

type Mat4 = [[f32; 4]; 4];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, (far + near) / (near - far), -1.0],
        [0.0, 0.0, 2.0 * far * near / (near - far), 0.0],
    ]
}

fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let f = normalize(sub(target, eye));
    let s = normalize(cross(f, up));
    let u = cross(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot(s, eye), -dot(u, eye), dot(f, eye), 1.0],
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt();
    if len > 0.0 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        v
    }
}
