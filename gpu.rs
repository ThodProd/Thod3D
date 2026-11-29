use crate::{
    commands::Project,
    model::{normal, FaceColors, Mesh, TextureImage, TextureMap, V3},
    scene::{self, Camera},
    theme::Theme,
};
use eframe::{
    egui::{self, Color32},
    egui_glow,
    glow::{self, HasContext},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

pub struct Renderer(Arc<Mutex<State>>);
struct State {
    textures_visible: bool,
    program: glow::Program,
    vao: glow::VertexArray,
    matrix: glow::UniformLocation,
    offset: glow::UniformLocation,
    tint: glow::UniformLocation,
    use_texture: glow::UniformLocation,
    sampler: glow::UniformLocation,
    selection: glow::UniformLocation,
    use_colors: glow::UniformLocation,
    buffers: HashMap<(usize, usize, usize), GeometryBuffer>,
    textures: HashMap<usize, (Arc<TextureImage>, glow::Texture, u64)>,
    scan_buffers: HashMap<usize, ScanBuffer>,
    last_scan_frame: u64,
    frame: u64,
}
type IndexedBuffers = (Arc<[f32]>, Arc<[u32]>);

struct ScanBuffer {
    _data: IndexedBuffers,
    vertices: glow::Buffer,
    elements: glow::Buffer,
    recent: u64,
}
struct GeometryBuffer {
    _mesh: Arc<Mesh>,
    _texture: Option<Arc<TextureMap>>,
    _colors: Option<Arc<FaceColors>>,
    buffer: glow::Buffer,
    vertices: i32,
    recent: u64,
}
struct PartRender {
    mesh: Arc<Mesh>,
    position: V3,
    color: [f32; 3],
    texture: Option<Arc<TextureMap>>,
    colors: Option<Arc<FaceColors>>,
    selected: bool,
    material: [f32; 3],
    highlight: Vec<std::ops::Range<usize>>,
}
const VERTEX: &str = "#version 330
layout(location=0) in vec3 position;
layout(location=1) in vec3 normal;
layout(location=2) in vec2 textureCoordinate;
layout(location=3) in vec3 vertexColor;
uniform mat4 projection;
uniform vec3 offset;
out float light;
out vec2 uv;
out vec3 colorAtVertex;
void main(){
    gl_Position=projection*vec4(position+offset,1.0);
    light=0.50+0.50*abs(dot(normal,vec3(-0.3,-0.45,0.84)));
    uv=textureCoordinate;
    colorAtVertex=vertexColor;
}";
const FRAGMENT: &str = "#version 330
in float light;
in vec2 uv;
in vec3 colorAtVertex;
uniform vec3 tint;
uniform bool useTexture;
uniform bool useColors;
uniform sampler2D albedo;
uniform float selection;
out vec4 color;
void main(){
    vec3 base=tint;
    if (useTexture) {
        vec4 tex=texture(albedo,uv);
        if (tex.a < 0.01) discard;
        base*=tex.rgb;
    }
    if (useColors) base*=colorAtVertex;
    color=vec4(mix(base,vec3(0.40,0.64,1.0),selection)*light,1.0);
}";

impl Renderer {
    pub fn set_textures_visible(&self, visible: bool) {
        self.0.lock().unwrap().textures_visible = visible;
    }

    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let program = gl.create_program()?;
            for (kind, src) in [
                (glow::VERTEX_SHADER, VERTEX),
                (glow::FRAGMENT_SHADER, FRAGMENT),
            ] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, src);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let info = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    gl.delete_program(program);
                    return Err(info);
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                let info = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(info);
            }
            let vao = gl.create_vertex_array()?;
            let uniform = |name| {
                gl.get_uniform_location(program, name)
                    .ok_or_else(|| format!("Отсутствует {name}"))
            };
            Ok(Self(Arc::new(Mutex::new(State {
                textures_visible: true,
                program,
                vao,
                matrix: uniform("projection")?,
                offset: uniform("offset")?,
                tint: uniform("tint")?,
                use_texture: uniform("useTexture")?,
                sampler: uniform("albedo")?,
                selection: uniform("selection")?,
                use_colors: uniform("useColors")?,
                buffers: HashMap::new(),
                textures: HashMap::new(),
                scan_buffers: HashMap::new(),
                last_scan_frame: 0,
                frame: 0,
            }))))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        project: &Project,
        theme: Theme,
        camera: &Camera,
        hit: Option<crate::commands::Face>,
        moving: Option<(u32, V3)>,
        highlighted: Option<(u32, &[usize])>,
    ) {
        let state = self.0.clone();
        let matrix = scene::view_projection(camera, rect);
        let parts: Vec<_> = project
            .parts
            .iter()
            .filter(|p| project.is_visible(p))
            .map(|p| {
                let color = if !p.support_for.is_empty() {
                    Color32::from_rgb(218, 152, 76)
                } else if project.selection.contains(&p.id) {
                    theme.accent
                } else if hit.is_some_and(|f| f.id == p.id) {
                    Color32::from_rgb(104, 159, 210)
                } else if let Some([r, g, b]) = p.color {
                    Color32::from_rgb(r, g, b)
                } else {
                    Color32::from_rgb(153, 164, 181)
                };
                let mut highlight: Vec<std::ops::Range<usize>> = Vec::new();
                if let Some((_, triangles)) = highlighted.filter(|(id, _)| *id == p.id) {
                    for &index in triangles {
                        match highlight.last_mut() {
                            Some(range) if range.end == index => range.end += 1,
                            _ => highlight.push(index..index + 1),
                        }
                    }
                }
                PartRender {
                    mesh: p.mesh.clone(),
                    position: moving
                        .filter(|m| m.0 == p.id)
                        .map_or(p.pos, |m| scene::add(p.pos, m.1)),
                    color: [color.r(), color.g(), color.b()].map(|v| f32::from(v) / 255.),
                    texture: p.render_texture().cloned(),
                    colors: p.render_face_colors().cloned(),
                    selected: project.selection.contains(&p.id),
                    material: p.color.unwrap_or([255; 3]).map(|v| f32::from(v) / 255.),
                    highlight,
                }
            })
            .collect();
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, paint| {
                let mut state = state.lock().unwrap();
                state.paint(paint.gl(), &matrix, &parts);
            })),
        });
    }

    pub(crate) fn draw_scan(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        camera: &Camera,
        chunks: Vec<IndexedBuffers>,
        wire: bool,
    ) {
        let state = self.0.clone();
        let matrix = scene::view_projection(camera, rect);
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, paint| {
                state
                    .lock()
                    .unwrap()
                    .paint_scan(paint.gl(), &matrix, &chunks, wire);
            })),
        });
    }

    pub fn destroy(&self, gl: &glow::Context) {
        let mut state = self.0.lock().unwrap();
        unsafe {
            for (_, mesh) in state.buffers.drain() {
                gl.delete_buffer(mesh.buffer);
            }
            for (_, (_, texture, _)) in state.textures.drain() {
                gl.delete_texture(texture);
            }
            state.clear_scan(gl);
            gl.delete_program(state.program);
            gl.delete_vertex_array(state.vao);
        }
    }
}

impl State {
    unsafe fn clear_scan(&mut self, gl: &glow::Context) {
        for (_, buffer) in self.scan_buffers.drain() {
            gl.delete_buffer(buffer.vertices);
            gl.delete_buffer(buffer.elements);
        }
    }

    fn paint_scan(
        &mut self,
        gl: &glow::Context,
        matrix: &[[f32; 4]; 4],
        chunks: &[IndexedBuffers],
        wire: bool,
    ) {
        unsafe {
            self.frame = self.frame.wrapping_add(1);
            let frame = self.frame;
            self.last_scan_frame = frame;
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
            gl.depth_func(glow::LEQUAL);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_matrix_4_f32_slice(Some(&self.matrix), false, matrix.as_flattened());
            gl.uniform_3_f32_slice(Some(&self.offset), &[0.; 3]);
            gl.uniform_3_f32_slice(Some(&self.tint), &[1.; 3]);
            gl.uniform_1_f32(Some(&self.selection), 0.);
            gl.uniform_1_i32(Some(&self.use_texture), 0);
            gl.uniform_1_i32(Some(&self.use_colors), 1);
            if wire {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::LINE);
            }
            for (vertices, elements) in chunks {
                let key = Arc::as_ptr(vertices) as *const f32 as usize;
                let entry = self.scan_buffers.entry(key);
                let buffer = match entry {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let Ok(vbo) = gl.create_buffer() else {
                            continue;
                        };
                        let Ok(ebo) = gl.create_buffer() else {
                            gl.delete_buffer(vbo);
                            continue;
                        };
                        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
                        gl.buffer_data_u8_slice(
                            glow::ARRAY_BUFFER,
                            bytemuck::cast_slice(vertices),
                            glow::STATIC_DRAW,
                        );
                        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
                        gl.buffer_data_u8_slice(
                            glow::ELEMENT_ARRAY_BUFFER,
                            bytemuck::cast_slice(elements),
                            glow::STATIC_DRAW,
                        );
                        entry.insert(ScanBuffer {
                            _data: (vertices.clone(), elements.clone()),
                            vertices: vbo,
                            elements: ebo,
                            recent: frame,
                        })
                    }
                };
                buffer.recent = frame;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer.vertices));
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffer.elements));
                scan_attributes(gl);
                gl.draw_elements(
                    glow::TRIANGLES,
                    elements.len() as i32,
                    glow::UNSIGNED_INT,
                    0,
                );
            }
            self.scan_buffers.retain(|_, buffer| {
                let keep = frame.wrapping_sub(buffer.recent) <= 2;
                if !keep {
                    gl.delete_buffer(buffer.vertices);
                    gl.delete_buffer(buffer.elements);
                }
                keep
            });
            if wire {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
            }
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.use_program(None);
        }
    }

    fn paint(&mut self, gl: &glow::Context, matrix: &[[f32; 4]; 4], parts: &[PartRender]) {
        unsafe {
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
            gl.depth_func(glow::LEQUAL);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_matrix_4_f32_slice(Some(&self.matrix), false, matrix.as_flattened());
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(Some(&self.sampler), 0);
            self.frame = self.frame.wrapping_add(1);
            let frame = self.frame;
            if frame.wrapping_sub(self.last_scan_frame) > 8 {
                self.clear_scan(gl);
            }
            for p in parts {
                let key = (
                    Arc::as_ptr(&p.mesh) as usize,
                    p.texture
                        .as_ref()
                        .map_or(0, |map| Arc::as_ptr(map) as usize),
                    p.colors
                        .as_ref()
                        .map_or(0, |colors| Arc::as_ptr(colors) as usize),
                );
                let geometry = self.buffers.entry(key).or_insert_with(|| {
                    let buffer = gl.create_buffer().expect("scene buffer");
                    let mut vertices = Vec::<f32>::with_capacity(p.mesh.tris.len() * 33);
                    for (index, tri) in p.mesh.tris.iter().enumerate() {
                        let n = normal(tri);
                        let coordinates = p
                            .texture
                            .as_ref()
                            .map_or([[0.; 2]; 3], |map| map.faces[index]);
                        let colors = p
                            .colors
                            .as_ref()
                            .map_or([[255; 3]; 3], |colors| colors[index]);
                        for ((v, uv), color) in tri.iter().zip(coordinates).zip(colors) {
                            vertices.extend(v);
                            vertices.extend(n);
                            vertices.extend(uv);
                            vertices.extend(color.map(|channel| f32::from(channel) / 255.));
                        }
                    }
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                    gl.buffer_data_u8_slice(
                        glow::ARRAY_BUFFER,
                        bytemuck::cast_slice(&vertices),
                        glow::STATIC_DRAW,
                    );
                    GeometryBuffer {
                        _mesh: p.mesh.clone(),
                        _texture: p.texture.clone(),
                        _colors: p.colors.clone(),
                        buffer,
                        vertices: (vertices.len() / 11) as i32,
                        recent: frame,
                    }
                });
                geometry.recent = frame;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(geometry.buffer));
                scan_attributes(gl);
                gl.uniform_3_f32_slice(Some(&self.offset), &p.position);
                if let Some(map) = p.texture.as_ref().filter(|_| self.textures_visible) {
                    let pixels = &map.image;
                    let key = Arc::as_ptr(pixels) as usize;
                    let (_, texture, recent) = self.textures.entry(key).or_insert_with(|| {
                        let texture = gl.create_texture().expect("scene texture");
                        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                        gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            glow::RGBA8 as i32,
                            pixels.width as i32,
                            pixels.height as i32,
                            0,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            Some(&pixels.rgba),
                        );
                        gl.tex_parameter_i32(
                            glow::TEXTURE_2D,
                            glow::TEXTURE_MAG_FILTER,
                            glow::LINEAR as i32,
                        );
                        gl.tex_parameter_i32(
                            glow::TEXTURE_2D,
                            glow::TEXTURE_MIN_FILTER,
                            glow::LINEAR_MIPMAP_LINEAR as i32,
                        );
                        gl.generate_mipmap(glow::TEXTURE_2D);
                        (pixels.clone(), texture, frame)
                    });
                    *recent = frame;
                    gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                    gl.uniform_1_i32(Some(&self.use_texture), 1);
                } else {
                    gl.uniform_1_i32(Some(&self.use_texture), 0);
                }
                let appearance =
                    (self.textures_visible && p.texture.is_some()) || p.colors.is_some();
                gl.uniform_1_i32(Some(&self.use_colors), i32::from(p.colors.is_some()));
                gl.uniform_1_f32(
                    Some(&self.selection),
                    if p.selected && appearance { 0.25 } else { 0. },
                );
                if appearance {
                    gl.uniform_3_f32_slice(Some(&self.tint), &p.material);
                } else {
                    gl.uniform_3_f32_slice(Some(&self.tint), &p.color);
                }
                gl.draw_arrays(glow::TRIANGLES, 0, geometry.vertices);
                if !p.highlight.is_empty() {
                    gl.uniform_1_i32(Some(&self.use_texture), 0);
                    gl.uniform_1_i32(Some(&self.use_colors), 0);
                    gl.uniform_1_f32(Some(&self.selection), 0.);
                    gl.uniform_3_f32_slice(Some(&self.tint), &[0.98, 0.72, 0.25]);
                    for range in &p.highlight {
                        gl.draw_arrays(
                            glow::TRIANGLES,
                            (range.start * 3) as i32,
                            (range.len() * 3) as i32,
                        );
                    }
                }
            }
            self.buffers.retain(|_, mesh| {
                let retain = frame.wrapping_sub(mesh.recent) <= 2;
                if !retain {
                    gl.delete_buffer(mesh.buffer);
                }
                retain
            });
            self.textures.retain(|_, (_, texture, recent)| {
                let retain = frame.wrapping_sub(*recent) <= 8;
                if !retain {
                    gl.delete_texture(*texture);
                }
                retain
            });
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.use_program(None);
        }
    }
}

unsafe fn scan_attributes(gl: &glow::Context) {
    for (attr, size, offset) in [(0, 3, 0), (1, 3, 12), (2, 2, 24), (3, 3, 32)] {
        gl.enable_vertex_attrib_array(attr);
        gl.vertex_attrib_pointer_f32(attr, size, glow::FLOAT, false, 44, offset);
    }
}
