use crate::{
    commands::Project,
    model::{normal, Mesh, V3},
    scene::{self, Camera},
    theme::Theme,
};
use eframe::{
    egui::{self, Color32},
    egui_glow,
    glow::{self, HasContext},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

pub struct Renderer(Arc<Mutex<State>>);
struct State {
    program: glow::Program,
    vao: glow::VertexArray,
    matrix: glow::UniformLocation,
    offset: glow::UniformLocation,
    tint: glow::UniformLocation,
    buffers: HashMap<usize, (Arc<Mesh>, glow::Buffer, i32)>,
}
struct PartRender {
    mesh: Arc<Mesh>,
    position: V3,
    color: [f32; 3],
    highlight: Vec<std::ops::Range<usize>>,
}
const VERTEX: &str = "#version 330
layout(location=0) in vec3 position;
layout(location=1) in vec3 normal;
uniform mat4 projection;
uniform vec3 offset;
out float light;
void main(){
    gl_Position=projection*vec4(position+offset,1.0);
    light=0.50+0.50*abs(dot(normal,vec3(-0.3,-0.45,0.84)));
}";
const FRAGMENT: &str = "#version 330
in float light;
uniform vec3 tint;
out vec4 color;
void main(){color=vec4(tint*light,1.0);}";

impl Renderer {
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
                program,
                vao,
                matrix: uniform("projection")?,
                offset: uniform("offset")?,
                tint: uniform("tint")?,
                buffers: HashMap::new(),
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

    pub fn destroy(&self, gl: &glow::Context) {
        let mut state = self.0.lock().unwrap();
        unsafe {
            for (_, (_, buf, _)) in state.buffers.drain() {
                gl.delete_buffer(buf);
            }
            gl.delete_program(state.program);
            gl.delete_vertex_array(state.vao);
        }
    }
}

impl State {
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
            let mut used = HashSet::new();
            for p in parts {
                let key = Arc::as_ptr(&p.mesh) as usize;
                used.insert(key);
                let (_, buffer, count) = self.buffers.entry(key).or_insert_with(|| {
                    let buffer = gl.create_buffer().expect("scene buffer");
                    let mut vertices = Vec::<f32>::with_capacity(p.mesh.tris.len() * 18);
                    for tri in &p.mesh.tris {
                        let n = normal(tri);
                        for v in tri {
                            vertices.extend(v);
                            vertices.extend(n);
                        }
                    }
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                    gl.buffer_data_u8_slice(
                        glow::ARRAY_BUFFER,
                        bytemuck::cast_slice(&vertices),
                        glow::STATIC_DRAW,
                    );
                    (p.mesh.clone(), buffer, (vertices.len() / 6) as i32)
                });
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(*buffer));
                for (attr, offset) in [(0, 0), (1, 12)] {
                    gl.enable_vertex_attrib_array(attr);
                    gl.vertex_attrib_pointer_f32(attr, 3, glow::FLOAT, false, 24, offset);
                }
                gl.uniform_3_f32_slice(Some(&self.offset), &p.position);
                gl.uniform_3_f32_slice(Some(&self.tint), &p.color);
                gl.draw_arrays(glow::TRIANGLES, 0, *count);
                if !p.highlight.is_empty() {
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
            self.buffers.retain(|key, (_, buffer, _)| {
                let retain = used.contains(key);
                if !retain {
                    gl.delete_buffer(*buffer);
                }
                retain
            });
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.use_program(None);
        }
    }
}
