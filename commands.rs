//! Типизированные команды и транзакции редактора.
use crate::supports::Options as SupportArgs;
use crate::{geometry, import, model::*, project_file};
use anyhow::{bail, ensure, Context, Result};
use schemars::{gen::SchemaSettings, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub parts: Vec<Part>,
    pub groups: Vec<Group>,
    pub selection: Vec<u32>,
    pub face: Option<Face>,
    pub bed_target: Option<V3>,
    pub next_id: u32,
    pub units: Units,
    pub operations: Vec<String>,
    pub measurements: Vec<[MeasureAnchor; 2]>,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct MeasureAnchor {
    pub id: u32,
    pub point: V3,
}

impl MeasureAnchor {
    pub fn from_face(project: &Project, face: Face) -> Option<Self> {
        let part = project.part(face.id).ok()?;
        let point = mat_vec(&mat_inverse(&part.xf)?, face.point);
        Some(Self { id: face.id, point })
    }

    pub fn world(self, project: &Project) -> Option<V3> {
        let part = project
            .part(self.id)
            .ok()
            .filter(|part| project.is_visible(part))?;
        Some(crate::scene::add(part.pos, mat_vec(&part.xf, self.point)))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    #[default]
    Mm,
    Cm,
    Inch,
}
impl Units {
    pub fn mm(self) -> f32 {
        match self {
            Self::Mm => 1.,
            Self::Cm => 10.,
            Self::Inch => 25.4,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Mm => "мм",
            Self::Cm => "см",
            Self::Inch => "дюйм",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: u32,
    pub name: String,
    pub parent: Option<u32>,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Face {
    pub id: u32,
    pub triangle: usize,
    pub point: V3,
}

impl Project {
    pub fn group_visible(&self, mut group: Option<u32>) -> bool {
        for _ in 0..=32 {
            let Some(id) = group else { return true };
            let Some(current) = self.groups.iter().find(|g| g.id == id) else {
                return false;
            };
            if current.hidden {
                return false;
            }
            group = current.parent;
        }
        false
    }

    pub fn is_visible(&self, part: &Part) -> bool {
        part.visible && self.group_visible(part.group)
    }

    pub fn add(&mut self, name: &str, kind: Kind, pos: V3) -> u32 {
        self.next_id += 1;
        self.parts.push(Part {
            id: self.next_id,
            name: name.into(),
            kind,
            pos,
            visible: true,
            locked: false,
            gizmos: Default::default(),
            mesh: Default::default(),
            group: None,
            color: None,
            texture: None,
            face_colors: None,
            base: None,
            source: None,
            texture_sources: None,
            has_animation: None,
            animation_edits: Default::default(),
            holes: Vec::new(),
            edge_finishes: Vec::new(),
            support_for: Vec::new(),
            credit: None,
            xf: IDENTITY,
        });
        self.next_id
    }

    pub fn add_group(&mut self, name: &str, parent: Option<u32>) -> u32 {
        self.next_id += 1;
        self.groups.push(Group {
            hidden: false,
            id: self.next_id,
            name: name.into(),
            parent,
        });
        self.next_id
    }

    pub fn get(&mut self, id: u32) -> Result<&mut Part> {
        self.parts
            .iter_mut()
            .find(|p| p.id == id)
            .with_context(|| format!("Деталь #{id} не найдена"))
    }

    pub fn part(&self, id: u32) -> Result<&Part> {
        self.parts
            .iter()
            .find(|p| p.id == id)
            .with_context(|| format!("Деталь #{id} не найдена"))
    }

    fn edit(&mut self, id: u32) -> Result<&mut Part> {
        let p = self.get(id)?;
        ensure!(!p.locked, "Деталь «{}» заблокирована", p.name);
        Ok(p)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.next_id < u32::MAX - 100_000,
            "Исчерпаны номера деталей"
        );
        let mut ids = HashSet::new();
        for id in self
            .parts
            .iter()
            .map(|p| p.id)
            .chain(self.groups.iter().map(|g| g.id))
        {
            ensure!(
                id > 0 && id <= self.next_id && ids.insert(id),
                "Повреждённые номера деталей или групп"
            );
        }
        for p in &self.parts {
            p.mesh.ensure_finite()?;
            ensure!(
                p.pos.iter().all(|v| v.is_finite() && v.abs() <= 1e8),
                "Некорректное положение детали"
            );
            ensure!(
                p.group
                    .is_none_or(|id| self.groups.iter().any(|g| g.id == id)),
                "Не найдена группа детали"
            );
        }
        for group in &self.groups {
            let mut parent = group.parent;
            let mut depth = 0;
            while let Some(id) = parent {
                depth += 1;
                ensure!(
                    depth <= 32 && id != group.id,
                    "Циклическая или слишком глубокая вложенность групп"
                );
                parent = self
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .context("Отсутствует родительская группа")?
                    .parent;
            }
        }
        Ok(())
    }

    fn create(&mut self, name: &str, kind: Kind, pos: V3) -> Result<u32> {
        let id = self.add(name, kind, pos);
        self.get(id)?.rebuild()?;
        self.select(vec![id])?;
        Ok(id)
    }

    fn select(&mut self, ids: Vec<u32>) -> Result<()> {
        let mut unique = HashSet::new();
        for &id in &ids {
            self.part(id)?;
            ensure!(unique.insert(id), "Повторяющийся номер детали");
        }
        self.selection = ids;
        self.face = None;
        Ok(())
    }

    pub fn inspect(&self) -> Value {
        let parts: Vec<_> = self.parts.iter().map(|p| {
            let (lo, hi) = p.mesh.bounds();
            json!({ "id":p.id, "name":p.name, "group":p.group, "position":p.pos, "size_mm":p.mesh.size(),
                "min_mm":std::array::from_fn::<_,3,_>(|i|lo[i]+p.pos[i]), "max_mm":std::array::from_fn::<_,3,_>(|i|hi[i]+p.pos[i]),
                "visible":self.is_visible(p),"locked":p.locked,"parameters":p.kind,"holes":p.holes })
        }).collect();
        let face = self.face.and_then(|f| {
            let p = self.part(f.id).ok()?;
            let tri = p.mesh.tris.get(f.triangle)?;
            Some(
                json!({"id":f.id,"triangle":f.triangle,"local_point":f.point,
                       "world_point":crate::scene::add(f.point,p.pos),"normal":normal(tri)}),
            )
        });
        let recent = &self.operations[self.operations.len().saturating_sub(12)..];
        json!({"parts":parts,"groups":self.groups,"selection":self.selection,"face":face,"bed_target":self.bed_target,"display_units":self.units,"geometry_units":"mm","recent_operations":recent})
    }
}

pub fn world_mesh(part: &Part) -> Mesh {
    Mesh {
        tris: part
            .mesh
            .tris
            .iter()
            .map(|t| t.map(|v| std::array::from_fn(|i| v[i] + part.pos[i])))
            .collect(),
    }
}

pub fn bounds_of(parts: &[Part]) -> Option<(V3, V3)> {
    let mut bounds = None;
    for part in parts {
        let (lo, hi) = part.mesh.bounds();
        let (lo, hi) = (
            crate::scene::add(lo, part.pos),
            crate::scene::add(hi, part.pos),
        );
        bounds = Some(bounds.map_or((lo, hi), |(min, max): (V3, V3)| {
            (
                std::array::from_fn(|i| min[i].min(lo[i])),
                std::array::from_fn(|i| max[i].max(hi[i])),
            )
        }));
    }
    bounds
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub name: String,
    pub args: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    Selection,
    Edit,
    File,
}

pub struct Command {
    pub name: &'static str,
    description: &'static str,
    pub effect: Effect,
    schema: fn() -> Value,
    pub defaults: Option<fn(Option<u32>) -> Value>,
    execute: fn(&mut Project, Value) -> Result<String>,
}

macro_rules! args {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct $name { $($field: $ty),* }
    };
}
args!(Empty {});
args!(Id { id: u32 });
args!(Ids {ids:Vec<u32>});
args!(Dimensions {w:f32,d:f32,h:f32,name:Option<String>});
args!(Cylinder {r:f32,h:f32,name:Option<String>,segments:Option<u32>});
args!(Radius {r:f32,segments:Option<u32>});
args!(Torus {major:f32,minor:f32,segments:Option<u32>});
args!(Prism {
    r: f32,
    h: f32,
    sides: u32
});
args!(Enclosure {w:f32,d:f32,h:f32,wall:f32,gap:Option<f32>});
args!(Wall { id: u32, wall: f32 });
args!(Position {
    id: u32,
    x: f32,
    y: f32,
    z: f32
});
args!(Move {id:u32,dx:Option<f32>,dy:Option<f32>,dz:Option<f32>});
args!(Rename {
    id: u32,
    name: String
});
args!(Visible {
    id: u32,
    visible: bool
});
args!(Locked {
    id: u32,
    locked: bool
});
args!(Array {id:u32,count:u32,step:f32,axis:Option<usize>});
args!(Axis {
    id: u32,
    axis: usize
});
args!(Rotate {
    id: u32,
    axis: usize,
    degrees: f32,
    centered: Option<bool>
});
args!(Rotation { id: u32, x: f32, y: f32, z: f32 });
args!(Factor {
    id: u32,
    factor: f32
});
args!(GroupArgs {name:String,ids:Vec<u32>,parent:Option<u32>});
args!(MoveGroup {ids:Vec<u32>,group:Option<u32>});
args!(Parent {id:u32,parent:Option<u32>});
args!(Extrude {points:Vec<[f64;2]>,height:f32});
args!(Drill {id:u32,diameter:f32,depth:Option<f32>,limit:Option<geometry::CutLimit>,point:Option<V3>,inward:Option<V3>});
args!(HoleEdit {id:u32,index:usize,diameter:f32,depth:Option<f32>,point:Option<V3>});
args!(Resize {id:u32,w:Option<f32>,d:Option<f32>,h:Option<f32>,proportional:Option<bool>});
args!(ConeArgs {r1:f32,r2:f32,h:f32,name:Option<String>});
args!(TubeArgs {r_out:f32,r_in:f32,h:f32,name:Option<String>});
args!(Pocket {id:u32,width:f32,height:f32,depth:Option<f32>,limit:Option<geometry::CutLimit>,point:Option<V3>,inward:Option<V3>});
args!(ProfileArgs {id:u32,point:Option<V3>,inward:Option<V3>,surface_inward:Option<V3>,depth:Option<f32>,limit:Option<geometry::CutLimit>,cut:geometry::ProfileCut});
args!(ProfileEdit {id:u32,index:usize,depth:Option<f32>,cut:geometry::ProfileCut});
args!(CutLayer {
    id: u32,
    index: usize,
    enabled: bool
});
args!(Plane {
    id: u32,
    normal: V3,
    offset: f32
});
args!(Separate {id:u32,normal:V3,offset:f32,keep_positive:Option<bool>});
args!(Trim {
    id: u32,
    normal: V3,
    offset: f32,
    keep_positive: bool
});
args!(FinishEdges {id:u32,triangles:Vec<usize>,size:f32,rounded:bool});
args!(Boolean { id: u32, tool: u32 });
args!(Align {ids:Vec<u32>,axis:usize,anchor:String});
args!(FaceArgs {
    id: u32,
    triangle: usize,
    point: V3
});
args!(Points { a: V3, b: V3 });
args!(PinMeasurement {
    anchors: [MeasureAnchor; 2]
});
args!(UnitsArgs { units: Units });
args!(Target { point: Option<V3> });
args!(Import {path:PathBuf,scale:Option<f32>,center:Option<bool>,textures:Option<import::TextureSources>});
args!(Export {path:PathBuf,ids:Option<Vec<u32>>,format:Option<String>,separate:Option<bool>,units:Option<Units>});

pub fn registry() -> Vec<Command> {
    use Effect::*;
    macro_rules! cmd {
        ($name:literal,$desc:literal,$effect:ident,$args:ident,$p:ident,$a:ident,$body:block $(, $defaults:expr)?) => {
            Command {
                name:$name, description:$desc, effect:$effect,
                schema:|| {
                    let mut settings = SchemaSettings::draft07();
                    settings.inline_subschemas = true;
                    serde_json::to_value(settings.into_generator().into_root_schema_for::<$args>())
                        .expect("command schema")
                },
                defaults: cmd!(@defaults $($defaults)?),
                execute: |$p, raw| {
                    let $a: $args = serde_json::from_value(raw).context("Проверьте параметры команды")?;
                    $body
                },
            }
        };
        (@defaults) => { None };
        (@defaults $defaults:expr) => { Some($defaults) };
    }
    vec![
        cmd!("set_units","Задать единицы отображения проекта: mm, cm, inch. Аргументы геометрических команд задаются в мм",Edit,UnitsArgs,p,a,{
            p.units=a.units;
            Ok(format!("Единицы проекта: {}",a.units.label()))
        }),
        cmd!("inspect_project","Дерево, габариты, параметры, выделение и выбранная точка",Read,Empty,p,_a,{Ok(p.inspect().to_string())}),
        cmd!("select_part","Выбрать детали по списку ids",Selection,Ids,p,a,{p.select(a.ids)?;Ok("Выделение обновлено".into())}),
        cmd!("select_face","Выбрать треугольник и точку в локальных координатах детали",Selection,FaceArgs,p,a,{
            let part = p.part(a.id)?;
            ensure!(p.is_visible(part) && a.triangle < part.mesh.tris.len() && a.point.iter().all(|x| x.is_finite()), "Грань недоступна");
            p.select(vec![a.id])?;
            p.bed_target = None;
            p.face = Some(Face {id:a.id,triangle:a.triangle,point:a.point});
            Ok("Грань выбрана".into())
        }),
        cmd!("set_bed_target","Отметить мировую точку на столе Z=0; null очищает отметку",Selection,Target,p,a,{
            ensure!(a.point.is_none_or(|pt|pt[2]==0. && pt.iter().all(|v|v.is_finite() && v.abs()<=1e8)), "Некорректная точка стола");
            p.bed_target=a.point;
            p.face=None;
            Ok("Точка стола обновлена".into())
        }),
        cmd!("create_box","Создать параллелепипед в миллиметрах",Edit,Dimensions,p,a,{
            positive(&[a.w,a.d,a.h])?;
            let id = p.create(a.name.as_deref().unwrap_or("Бокс"),Kind::Box{w:a.w,d:a.d,h:a.h},[0.;3])?;
            Ok(format!("Создан бокс #{id}"))
        }, |_|json!({"w":40,"d":30,"h":20})),
        cmd!("create_cylinder","Создать цилиндр по радиусу и высоте в мм",Edit,Cylinder,p,a,{
            positive(&[a.r,a.h])?;
            let id=p.create(a.name.as_deref().unwrap_or("Цилиндр"),Kind::Cylinder{r:a.r,h:a.h,seg:segments(a.segments,64)?},[0.;3])?;
            Ok(format!("Создан цилиндр #{id}"))
        }, |_|json!({"r":10,"h":20,"segments":64})),
        cmd!("create_sphere","Создать сферу по радиусу в мм",Edit,Radius,p,a,{
            positive(&[a.r])?;
            let id=p.create("Сфера",Kind::Sphere{radius:a.r,segments:a.segments.map(|n| segments(Some(n),48)).transpose()?},[0.;3])?;
            p.get(id)?.pos[2] = a.r;
            Ok(format!("Создана сфера #{id}"))
        }, |_|json!({"r":10,"segments":48})),
        cmd!("create_torus","Создать тор. major — радиус до оси трубки, minor — радиус трубки, оба в мм",Edit,Torus,p,a,{
            positive(&[a.major,a.minor])?;
            ensure!(a.major>a.minor,"Большой радиус должен превышать радиус трубки");
            let id=p.create("Тор",Kind::Torus{major:a.major,minor:a.minor,segments:segments(a.segments,64)?},[0.;3])?;
            Ok(format!("Создан тор #{id}"))
        }, |_|json!({"major":18,"minor":4,"segments":64})),
        cmd!("create_prism","Создать правильную призму по радиусу описанной окружности, высоте и числу сторон",Edit,Prism,p,a,{
            positive(&[a.r,a.h])?;
            let id=p.create("Призма",Kind::Cylinder{r:a.r,h:a.h,seg:segments(Some(a.sides),6)?},[0.;3])?;
            Ok(format!("Создана призма #{id}"))
        }, |_|json!({"r":12,"h":20,"sides":6})),
        cmd!("create_cone","Создать конус или усечённый конус: r1 — нижний радиус, r2 — верхний, h — высота в мм",Edit,ConeArgs,p,a,{
            ensure!(a.r1.is_finite() && a.r2.is_finite() && a.r1>=0. && a.r2>=0.,"Радиусы не могут быть отрицательными");
            positive(&[a.h,a.r1.max(a.r2)])?;
            let id=p.create(a.name.as_deref().unwrap_or("Конус"),Kind::Cone{r1:a.r1,r2:a.r2,h:a.h},[0.;3])?;
            Ok(format!("Создан конус #{id}"))
        }, |_|json!({"r1":15,"r2":0,"h":30})),
        cmd!("create_tube","Создать трубу: r_out — внешний радиус, r_in — внутренний, h — высота в мм",Edit,TubeArgs,p,a,{
            positive(&[a.r_out,a.r_in,a.h])?;
            ensure!(a.r_in<a.r_out,"Внутренний радиус должен быть меньше внешнего");
            let id=p.create(a.name.as_deref().unwrap_or("Труба"),Kind::Tube{r_out:a.r_out,r_in:a.r_in,h:a.h},[0.;3])?;
            Ok(format!("Создана труба #{id}"))
        }, |_|json!({"r_out":15,"r_in":12,"h":40})),
        cmd!("create_wedge","Создать клин (пандус): w — длина по X, d — ширина по Y, h — высота в мм",Edit,Dimensions,p,a,{
            positive(&[a.w,a.d,a.h])?;
            let id=p.create(a.name.as_deref().unwrap_or("Клин"),Kind::Wedge{w:a.w,d:a.d,h:a.h},[0.;3])?;
            Ok(format!("Создан клин #{id}"))
        }, |_|json!({"w":40,"d":30,"h":15})),
        cmd!("make_enclosure","Создать корпус и отдельную крышку с посадочным бортиком, размеры и зазор в мм",Edit,Enclosure,p,a,{
            let (w,d,h,wall)=(a.w,a.d,a.h,a.wall);
            positive(&[w,d,h,wall])?;
            let gap=a.gap.unwrap_or(0.25);
            let lip=(h-wall).min(3.)*0.75;
            ensure!(gap>=0. && 2.*(wall+gap)<w.min(d) && h>wall, "Стенка и зазор должны помещаться внутри корпуса");
            let b=p.create("Корпус",Kind::Body{w,d,h,wall},[0.;3])?;
            let l=p.create("Крышка",Kind::Cap{w,d,thickness:wall,wall,gap,lip,body:b},[w+10.,0.,0.])?;
            let group=p.add_group("Коробка",None);
            p.get(b)?.group=Some(group);p.get(l)?.group=Some(group);
            p.select(vec![b])?;
            Ok(format!("Корпус #{b}, крышка #{l}. {w} × {d} × {h} мм, стенка {wall} мм, зазор на сторону {gap} мм"))
        }, |_|json!({"w":80,"d":50,"h":25,"wall":2,"gap":0.25})),
        cmd!("set_wall","Задать толщину стенки корпуса и подогнать его крышку. Наружные размеры сохраняются",Edit,Wall,p,a,{
            let part=p.edit(a.id)?;
            let Kind::Body{w,d,h,wall}= &mut part.kind else {bail!("У детали нет параметра «Стенка»")};
            positive(&[a.wall])?;
            ensure!(a.wall*2.<w.min(*d) && a.wall<*h,"Стенка не помещается внутри корпуса");
            let cavity=*h-a.wall;
            *wall=a.wall;
            part.rebuild()?;
            for lid in &mut p.parts {
                if let Kind::Cap{w,d,wall,gap,lip,body,..}=&mut lid.kind {
                    if *body==a.id {
                        ensure!(!lid.locked && 2.*(a.wall+*gap)<w.min(*d),"Связанная крышка заблокирована или не помещается");
                        *wall=a.wall; *lip=cavity.min(3.)*0.75;
                        lid.rebuild()?;
                    }
                }
            }
            p.face=None;
            Ok(format!("Стенка #{}: {} мм",a.id,a.wall))
        }, |id|json!({"id":id,"wall":3})),
        cmd!("move_part","Сдвинуть деталь по осям на указанное число мм",Edit,Move,p,a,{
            let part=p.edit(a.id)?;
            let delta=[a.dx.unwrap_or_default(),a.dy.unwrap_or_default(),a.dz.unwrap_or_default()];
            part.pos=std::array::from_fn(|i|part.pos[i]+delta[i]);
            if delta[2]!=0. {part.pos[2]=part.pos[2].max(-part.mesh.bounds().0[2]);}
            Ok(format!("Положение #{}: {:?} мм",a.id,part.pos))
        }, |id|json!({"id":id,"dx":10})),
        cmd!("set_position","Задать точное положение детали в мм",Edit,Position,p,a,{
            let part=p.edit(a.id)?;
            let z=if a.z==part.pos[2] {a.z} else {a.z.max(-part.mesh.bounds().0[2])};
            part.pos=[a.x,a.y,z];
            Ok(format!("Положение #{}: {}, {}, {} мм",a.id,a.x,a.y,z))
        }),
        cmd!("set_visible","Показать или скрыть деталь",Edit,Visible,p,a,{
            p.get(a.id)?.visible=a.visible;
            Ok(format!("Видимость детали #{} изменена",a.id))
        }),
        cmd!("set_group_visible","Показать или скрыть группу и её содержимое",Edit,Visible,p,a,{
            p.groups.iter_mut().find(|group| group.id == a.id).context("Группа не найдена")?.hidden = !a.visible;
            Ok("Видимость группы изменена".into())
        }),
        cmd!("set_locked","Заблокировать или разблокировать деталь",Edit,Locked,p,a,{
            p.get(a.id)?.locked=a.locked;
            Ok(format!("Блокировка детали #{} изменена",a.id))
        }),
        cmd!("rename_part","Переименовать деталь",Edit,Rename,p,a,{
            name(&a.name)?;
            p.edit(a.id)?.name=a.name;
            Ok(format!("Деталь #{} переименована",a.id))
        }),
        cmd!("delete_part","Удалить деталь из проекта. Доступна отмена",Edit,Id,p,a,{
            p.edit(a.id)?; remove(p,a.id); Ok(format!("Деталь #{} удалена",a.id))
        }),
        cmd!("duplicate_part","Создать копию детали рядом с оригиналом",Edit,Id,p,a,{
            let src=p.part(a.id)?.clone();
            let id = duplicate(p,&src,0,src.mesh.size()[0]+10.," (копия)");
            p.select(vec![id])?;
            Ok(format!("Создана копия #{id}"))
        }, |id|json!({"id":id})),
        cmd!("array_part","Создать линейный массив: count включает оригинал, axis 0=X 1=Y 2=Z",Edit,Array,p,a,{
            let ax = axis(a.axis.unwrap_or(0))?;
            ensure!((2..=200).contains(&a.count) && a.step!=0.,"Укажите 2–200 деталей и ненулевой шаг");
            let src=p.part(a.id)?.clone();
            let mut ids=vec![a.id];
            for i in 1..a.count { ids.push(duplicate(p,&src,ax,a.step*i as f32,&format!(" {}",i+1))); }
            p.select(ids)?;
            Ok(format!("Массив: {} деталей, шаг {} мм",a.count,a.step))
        }, |id|json!({"id":id,"count":3,"step":20,"axis":0})),
        cmd!("mirror_part","Отразить деталь по оси: 0=X (лево-право), 1=Y (вперёд-назад), 2=Z (верх-низ). Параметры и отверстия сохраняются",Edit,Axis,p,a,{
            let k=axis(a.axis)?;
            let mut m=IDENTITY; m[k][k]=-1.;
            transform(p.edit(a.id)?,m)?; p.face=None;
            Ok("Деталь отражена".into())
        }, |id|json!({"id":id,"axis":0})),
        cmd!("scale_part","Масштабировать деталь на factor вокруг её центра",Edit,Factor,p,a,{
            positive(&[a.factor])?;
            let mut m=IDENTITY; for i in 0..3 { m[i][i]=a.factor; }
            transform(p.edit(a.id)?,m)?; p.face=None;
            Ok(format!("Масштаб ×{}",a.factor))
        }, |id|json!({"id":id,"factor":1.5})),
        cmd!("resize_part","Задать размеры детали в мм: w — по X, d — по Y, h — по Z. proportional=true сохраняет пропорции",Edit,Resize,p,a,{
            let part=p.edit(a.id)?;
            let size=part.mesh.size();
            let want=[a.w,a.d,a.h];
            for v in want.iter().flatten() { positive(&[*v])?; }
            let mut f=[1.;3];
            for k in 0..3 {
                if let Some(t)=want[k] {
                    ensure!(size[k]>1e-6,"Размер детали по этой оси равен нулю");
                    f[k]=t/size[k];
                }
            }
            if a.proportional.unwrap_or(false) {
                let k=want.iter().position(|o|o.is_some()).context("Укажите хотя бы один размер")?;
                f=[f[k];3];
            }
            let mut m=IDENTITY; for i in 0..3 { m[i][i]=f[i]; }
            transform(part,m)?; p.face=None;
            let s=p.part(a.id)?.mesh.size();
            Ok(format!("Размер #{}: {:.2} × {:.2} × {:.2} мм",a.id,s[0],s[1],s[2]))
        }, |id|json!({"id":id,"w":50,"proportional":true})),
        cmd!("rotate_part","Повернуть деталь вокруг её центра на degrees: 0=X 1=Y 2=Z. Параметры и отверстия сохраняются",Edit,Rotate,p,a,{
            let k=axis(a.axis)?;
            ensure!(a.degrees.is_finite(),"Некорректный угол");
            let part=p.edit(a.id)?;
            let pivot=a.centered.unwrap_or(false).then(|| part_center(part));
            transform(part,axis_rotation(k,a.degrees))?;
            if let Some(pivot)=pivot { restore_center(part,pivot); }
            p.face=None;
            Ok(format!("Поворот на {}°",a.degrees))
        }, |id|json!({"id":id,"axis":2,"degrees":90})),
        cmd!("set_part_rotation","Задать углы поворота детали по X, Y и Z в градусах",Edit,Rotation,p,a,{
            ensure!([a.x,a.y,a.z].iter().all(|x|x.is_finite()),"Некорректные углы");
            let part=p.edit(a.id)?;
            let [x,y,z]=[a.x,a.y,a.z].map(f32::to_radians);
            let target=glam::Quat::from_euler(glam::EulerRot::XYZ,x,y,z);
            let delta=target * part_orientation(part).inverse();
            let rotation=glam::Mat3::from_quat(delta).transpose().to_cols_array_2d();
            let pivot=part_center(part);
            transform(part,rotation)?;
            restore_center(part,pivot);
            p.face=None;
            Ok("Углы поворота изменены".into())
        }),
        cmd!("drop_to_bed","Уложить деталь на Z=0",Edit,Id,p,a,{
            let part=p.edit(a.id)?;
            part.pos[2] = -part.mesh.bounds().0[2];
            Ok("Деталь уложена на стол".into())
        }, |id|json!({"id":id})),
        cmd!("lay_flat_center","Уложить деталь опорной плоскостью на Z=0 и центрировать по X и Y",Edit,Id,p,a,{
            let part=p.edit(a.id)?;
            if let Some(rotation) = bed_rotation(&part.mesh) {
                transform(part,rotation)?;
            }
            let (lo,hi)=part.mesh.bounds();
            part.pos=[-(lo[0]+hi[0])*0.5,-(lo[1]+hi[1])*0.5,-lo[2]];
            p.face=None;
            Ok("Деталь выровнена и центрирована на столе".into())
        }, |id|json!({"id":id})),
        cmd!("place_at_target","Поставить деталь нижней стороной на отмеченную точку стола, совместив с ней центр основания",Edit,Id,p,a,{
            let target=p.bed_target.context("Сначала отметьте точку на сетке")?;
            let part=p.edit(a.id)?;
            let (lo,hi)=part.mesh.bounds();
            part.pos=[target[0]-(lo[0]+hi[0])*0.5,target[1]-(lo[1]+hi[1])*0.5,-lo[2]];
            Ok(format!("Деталь #{} поставлена в отмеченную точку",a.id))
        }),
        cmd!("isolate","Показать только выбранные детали",Edit,Ids,p,a,{
            ensure!(!a.ids.is_empty(),"Выберите детали");
            for id in &a.ids { p.part(*id)?; }
            for part in &mut p.parts { part.visible=a.ids.contains(&part.id); }
            for group in &mut p.groups { group.hidden=false; }
            p.select(a.ids)?;
            Ok("Выделение изолировано".into())
        }),
        cmd!("show_all","Показать все детали",Edit,Empty,p,_a,{
            for part in &mut p.parts { part.visible=true; }
            for group in &mut p.groups { group.hidden=false; }
            Ok("Показаны все детали".into())
        }),
        cmd!("group","Создать группу и поместить в неё детали. parent — родительская группа",Edit,GroupArgs,p,a,{
            name(&a.name)?; valid_group(p,a.parent)?;
            let group=p.add_group(&a.name,a.parent);
            for id in a.ids { p.edit(id)?.group=Some(group); }
            Ok(format!("Группа «{}» #{group}",a.name))
        }),
        cmd!("move_to_group","Перенести детали в группу или в корень при group=null",Edit,MoveGroup,p,a,{
            valid_group(p,a.group)?;
            for id in a.ids { p.edit(id)?.group=a.group; }
            Ok("Детали перемещены в дереве".into())
        }),
        cmd!("move_group","Перенести группу под другую группу или в корень",Edit,Parent,p,a,{
            valid_group(p,a.parent)?;
            p.groups.iter_mut().find(|g|g.id==a.id).context("Группа не найдена")?.parent=a.parent;
            Ok("Группа перемещена".into())
        }),
        cmd!("ungroup","Удалить группу с переносом её содержимого к родителю",Edit,Id,p,a,{
            let parent=p.groups.iter().find(|g|g.id==a.id).context("Группа не найдена")?.parent;
            for part in &mut p.parts { if part.group==Some(a.id) {part.group=parent;} }
            for group in &mut p.groups { if group.parent==Some(a.id) {group.parent=parent;} }
            p.groups.retain(|g|g.id!=a.id);
            Ok("Группа раскрыта".into())
        }),
        cmd!("align","Выровнять ids по первой детали. anchor: min, center, max. axis: 0=X, 1=Y, 2=Z",Edit,Align,p,a,{
            let axis=axis(a.axis)?;
            let anchor=|part:&Part| -> Result<f32> {
                let (lo,hi)=part.mesh.bounds();
                let x=match a.anchor.as_str() {"min"=>lo[axis],"max"=>hi[axis],"center"=>(lo[axis]+hi[axis])*0.5,_=>bail!("Допустимы min, center, max")};
                Ok(part.pos[axis]+x)
            };
            let first=*a.ids.first().context("Выберите опорную деталь")?;
            let target=anchor(p.part(first)?)?;
            for id in a.ids.into_iter().skip(1) { let part=p.edit(id)?;part.pos[axis]+=target-anchor(part)?; }
            Ok("Детали выровнены".into())
        }),
        cmd!("extrude_sketch","Выдавить замкнутый XY-контур по высоте (мм); повторять первую точку не нужно",Edit,Extrude,p,a,{
            let m=geometry::extrusion(&a.points,a.height)?;
            let id=p.add("Эскиз",Kind::Extrusion{points:a.points,height:a.height},[0.;3]);
            p.get(id)?.mesh=m.into();p.select(vec![id])?;
            Ok(format!("Контур выдавлен, деталь #{id}"))
        }, |_|json!({"points":[[0,0],[30,0],[30,20],[0,20]],"height":10})),
        cmd!("drill","Круглое отверстие diameter в мм. point и inward независимо переопределяют точку и направление выбранной грани. point в координатах сетки детали. depth в мм, null для сквозного, либо limit: {remaining_mm:0.5}, {remaining_percent:10} или \"to_opposite\"",Edit,Drill,p,a,{
            let face=p.face.filter(|face|face.id==a.id);
            let part=p.edit(a.id)?;
            let (point,inward)=cut_placement(part, face, a.point, a.inward)?;
            let circle=geometry::ProfileCut{profile:geometry::Profile::Ellipse{width:a.diameter,height:a.diameter},angle:0.,pull:None};
            let depth=resolve_cut_depth(part, point, inward, a.depth, a.limit, &circle, None)?;
            add_cut(part, point, inward, depth, a.diameter, None, None)?;
            p.face=None;
            Ok(format!("Деталь #{}: отверстие Ø{} мм, {}",a.id,a.diameter,depth.map_or_else(||"сквозное".into(),|d|format!("глубина {d} мм"))))
        }, |id|json!({"id":id,"diameter":5,"depth":null})),
        cmd!("cut_pocket","Вырезать прямоугольник width×height мм в выбранной точке грани. Для сквозного depth=null, иначе глубина мм",Edit,Pocket,p,a,{
            let face=p.face.filter(|face|face.id==a.id);
            let part=p.edit(a.id)?;
            let (point,inward)=cut_placement(part, face, a.point, a.inward)?;
            let cut=geometry::ProfileCut{profile:geometry::Profile::Rectangle{width:a.width,height:a.height,radius:0.},angle:0.,pull:None};
            let depth=resolve_cut_depth(part, point, inward, a.depth, a.limit, &cut, None)?;
            add_cut(part,point,inward,depth,0.,Some(cut),None)?; p.face=None;
            Ok(format!("Деталь #{}: прямоугольный вырез {}×{} мм, {}",a.id,a.width,a.height,depth.map_or_else(||"сквозной".into(),|d|format!("глубина {d} мм"))))
        }, |id|json!({"id":id,"width":20,"height":10,"depth":null})),
        cmd!("cut_profile","Вырез по профилю, для овала cut.profile={shape:ellipse,width:12,height:6}. point и inward независимо переопределяют размещение на выбранной грани. depth в мм, null для сквозного, либо limit: {remaining_mm:0.5}, {remaining_percent:10} или \"to_opposite\". cut.pull задаёт ход профиля: положительный наружу, отрицательный внутрь",Edit,ProfileArgs,p,a,{
            let face=p.face.filter(|face|face.id==a.id);
            let part=p.edit(a.id)?;
            let (point,inward)=cut_placement(part,face,a.point,a.inward)?;
            let surface_inward=a.surface_inward.map(geometry::unit).transpose()?;
            let depth=resolve_cut_depth(part,point,inward,a.depth,a.limit,&a.cut,surface_inward)?;
            let additive=a.cut.pull.as_ref().is_some_and(|pull|pull.distance>0.);
            add_cut(part,point,inward,depth,0.,Some(a.cut),surface_inward)?;
            p.face=None;
            Ok(format!("Деталь #{}: {}",a.id,if additive {"выдавливание профиля"} else {"вырез по профилю"}))
        }),
        cmd!("edit_profile_cut","Изменить форму, угол или глубину сохранённого выреза. index начинается с 0",Edit,ProfileEdit,p,a,{
            let part=p.edit(a.id)?;
            let cut=part.holes.get(a.index).context("Вырез не найден")?;
            let old=cut.profile.as_ref().context("Для круглого отверстия используйте edit_hole")?;
            if let Some(index)=cut.mirror_peer {
                let angle_delta=a.cut.angle-old.angle;
                let peer=part.holes.get_mut(index).context("Связанный вырез не найден")?;
                let angle=peer.profile.as_ref().context("Связанный профиль не найден")?.angle-angle_delta;
                peer.profile=Some(a.cut.reflected(angle));
                peer.depth=a.depth;
            }
            part.holes[a.index].profile=Some(a.cut);
            part.holes[a.index].depth=a.depth;
            part.rebuild()?;p.face=None;
            Ok("Вырез обновлён".into())
        }),
        cmd!("link_profile_cuts","Связать два последних зеркальных профильных выреза детали",Edit,Id,p,a,{
            let part=p.edit(a.id)?;
            let first=part.holes.len().checked_sub(2).context("Нужны два профильных выреза")?;
            let second=first+1;
            ensure!(part.holes[first..].iter().all(|hole| hole.profile.is_some() && hole.mirror_peer.is_none()), "Оба профиля должны быть без связи");
            part.holes[first].mirror_peer=Some(second);
            part.holes[second].mirror_peer=Some(first);
            Ok("Зеркальные профили связаны".into())
        }),
        cmd!("set_cut_layer","Включить или отключить отдельный слой выреза и пересобрать деталь",Edit,CutLayer,p,a,{
            let part=p.edit(a.id)?;
            let hole=part.holes.get_mut(a.index).context("Слой выреза не найден")?;
            hole.enabled=a.enabled;
            if let Some(peer)=hole.mirror_peer {
                part.holes.get_mut(peer).context("Связанный вырез не найден")?.enabled=a.enabled;
            }
            part.rebuild()?;p.face=None;
            Ok(if a.enabled { "Слой включён" } else { "Слой скрыт" }.into())
        }),
        cmd!("edit_hole","Изменить параметры сохранённого отверстия. index начинается с 0",Edit,HoleEdit,p,a,{
            let part=p.edit(a.id)?;
            let hole=part.holes.get_mut(a.index).context("Отверстие не найдено")?;
            ensure!(hole.profile.is_none(), "Для профильного выреза используйте edit_profile_cut");
            hole.diameter=a.diameter;hole.depth=a.depth;
            if let Some(point)=a.point {hole.point=point;}
            part.rebuild()?;p.face=None;
            Ok("Отверстие обновлено".into())
        }),
        cmd!("cut_by_plane","Разрезать деталь мировой плоскостью dot(normal,p)=offset и сохранить обе половины",Edit,Plane,p,a,{
            let part=p.edit(a.id)?;
            let n=geometry::unit(a.normal)?;
            let solid=geometry::solid(&part.mesh)?;
            let (a_half,b_half)=solid.split_by_plane(n.map(f64::from),f64::from(a.offset-geometry::dot(n,part.pos)));
            let (left,right)=(geometry::mesh(&a_half)?,geometry::mesh(&b_half)?);
            let src=part.clone();
            bake(part,left);
            let id=duplicate(p,&src,0,0.," (разрез)");
            bake(p.get(id)?,right);
            p.select(vec![a.id,id])?;
            Ok(format!("Разрез: детали #{} и #{id}",a.id))
        }, |id|json!({"id":id,"normal":[0,0,1],"offset":5})),
        cmd!("separate_face","Разделить деталь плоскостью, сохранив исходную деталь скрытой. Замкнутые детали получают крышки на срезе. keep_positive=null сохраняет обе стороны",Edit,Separate,p,a,{
            let part=p.edit(a.id)?;
            let n=geometry::unit(a.normal)?;
            ensure!(a.offset.is_finite(),"Некорректное положение плоскости");
            let offset=a.offset-geometry::dot(n,part.pos);
            let section=geometry::solid(&part.mesh).or_else(|error| {
                let repaired=geometry::repair(&part.mesh).map_err(|_| error)?;
                geometry::solid(&repaired)
            });
            let (inside,outside,kind)=match section {
                Ok(solid) => {
                    let (inside,outside)=solid.split_by_plane(n.map(f64::from), f64::from(offset));
                    let inside=geometry::mesh(&inside).context("Плоскость должна проходить сквозь деталь")?;
                    let outside=geometry::mesh(&outside).context("Плоскость должна проходить сквозь деталь")?;
                    (inside,outside,"Замкнутый срез")
                }
                Err(_) => {
                    let (inside,outside)=geometry::split_surface(&part.mesh,n,offset)?;
                    (inside,outside,"Срез поверхности с открытыми краями")
                }
            };
            part.visible=false;
            let original=part.clone();
            if let Some(positive)=a.keep_positive {
                let id=duplicate(p,&original,0,0.," · срез");
                let side=p.get(id)?;
                bake(side,if positive {inside} else {outside});
                side.has_animation=Some(false);
                side.animation_edits.clear();
                side.visible=true;
                p.select(vec![id])?;
                return Ok(format!("{kind} · деталь #{id}"));
            }
            let first=duplicate(p,&original,0,0.," · сторона");
            let second=duplicate(p,&original,0,0.," · основа");
            for (id,mesh) in [(first,outside),(second,inside)] {
                let side=p.get(id)?;
                bake(side,mesh);
                side.has_animation=Some(false);
                side.animation_edits.clear();
                side.visible=true;
            }
            p.select(vec![first])?;
            Ok(format!("{kind} · детали #{first} и #{second}"))
        }),
        cmd!("merge_bodies","Объединить два замкнутых тела id и tool",Edit,Boolean,p,a,{
            boolean(p,a.id,a.tool,BooleanMode::Union)
        }, |id|json!({"id":id,"tool":null})),
        cmd!("subtract_bodies","Вычесть замкнутое тело tool из id. Инструмент скрывается",Edit,Boolean,p,a,{
            boolean(p,a.id,a.tool,BooleanMode::Difference)
        }, |id|json!({"id":id,"tool":null})),
        cmd!("intersect_bodies","Сохранить общий объём двух тел. Тело tool скрывается",Edit,Boolean,p,a,{
            boolean(p,a.id,a.tool,BooleanMode::Intersection)
        }, |id|json!({"id":id,"tool":null})),
        cmd!("finish_edges","Обработать рёбра выбранных граней параллелепипеда. size в мм, rounded=true для скругления",Edit,FinishEdges,p,a,{
            let part=p.edit(a.id)?;
            ensure!(matches!(part.kind,Kind::Box { .. }) && part.holes.is_empty(), "Для обработки рёбер нужен параллелепипед без вырезов");
            let (result,marks)=geometry::finish_box_edges(&part.mesh,&a.triangles,a.size,a.rounded)?;
            bake(part,result);
            part.edge_finishes=marks;
            p.face=None;
            Ok(if a.rounded { "Рёбра скруглены" } else { "Фаски построены" }.into())
        }),
        cmd!("trim_by_plane","Оставить только одну сторону мировой плоскости на замкнутой детали",Edit,Trim,p,a,{
            let part=p.edit(a.id)?;
            let n=geometry::unit(a.normal)?;
            ensure!(a.offset.is_finite(),"Некорректное положение плоскости");
            let solid=geometry::solid(&part.mesh)?;
            let (positive,negative)=solid.split_by_plane(n.map(f64::from),f64::from(a.offset-geometry::dot(n,part.pos)));
            let keep=if a.keep_positive {positive} else {negative};
            let result=geometry::mesh(&keep)?;
            ensure!(keep.volume()<solid.volume()-1e-5,"Плоскость не срезает объём");
            bake(part,result);p.face=None;
            Ok(format!("Деталь #{}: выполнен плоский срез",a.id))
        }, |id|json!({"id":id,"normal":[0,0,1],"offset":5,"keep_positive":false})),
        cmd!("split_loose_shells","Разбить сетку на несвязанные оболочки",Edit,Id,p,a,{
            let part=p.edit(a.id)?;
            let pieces=geometry::shells(&part.mesh);
            ensure!(pieces.len()>1 && pieces.len()<=20000,"Нужны 2–20 000 несвязанных оболочек");
            let src=part.clone();
            let mut ids=Vec::with_capacity(pieces.len());
            for (i,piece) in pieces.into_iter().enumerate() {
                let id=if i==0 {a.id} else {duplicate(p,&src,0,0.,&format!(" ({})",i+1))};
                bake(p.get(id)?,piece);ids.push(id);
            }
            let count=ids.len();p.select(ids)?;
            Ok(format!("Выделено оболочек: {count}"))
        }, |id|json!({"id":id})),
        cmd!("repair_mesh","Удалить повторные и вырожденные треугольники с предпросмотром",Edit,Id,p,a,{
            let part=p.edit(a.id)?;
            let m=geometry::repair(&part.mesh)?;
            let count=part.mesh.tris.len()-m.tris.len();bake(part,m);p.face=None;
            Ok(format!("Удалено треугольников: {count}"))
        }, |id|json!({"id":id})),
        cmd!("generate_supports","Создать опоры для печати ниже нависающих поверхностей. overhang — угол от вертикали, spacing/radius/gap в мм",Edit,SupportArgs,p,a,{
            let mut a=a;
            a.ids.sort_unstable();a.ids.dedup();
            let (mesh,count)=crate::supports::build(p,&a)?;
            ensure!(count > 0,"Для выбранных деталей и этих параметров не найдено участков для опор.");
            let old:Vec<_>=p.parts.iter().filter(|part|part.support_for==a.ids).map(|part|part.id).collect();
            for id in old { remove(p,id); }
            let label=if let [id]=a.ids.as_slice() { format!("Опоры · {}",p.part(*id)?.name) } else { "Опоры печати".into() };
            let id=p.add(&label,Kind::Imported,[0.;3]);
            let part=p.get(id)?;part.mesh=mesh.into();part.color=Some([218,152,76]);part.support_for=a.ids.clone();
            a.ids.push(id);p.select(a.ids)?;
            Ok(format!("Построено опор: {count}. Опоры находятся в отдельной детали."))
        }, |id|json!({"ids":id.into_iter().collect::<Vec<_>>(),"overhang":50,"spacing":4,"radius":0.8,"gap":0.22,"from_model":false})),
        cmd!("measure","Габариты, число оболочек и проверка рёбер детали",Read,Id,p,a,{
            Ok(report(p.part(a.id)?))
        }, |id|json!({"id":id})),
        cmd!("measure_distance","Расстояние между двумя мировыми точками в мм",Read,Points,_p,a,{
            let d:V3=std::array::from_fn(|i| a.b[i]-a.a[i]);
            Ok(format!("Расстояние: {:.3} мм",geometry::dot(d,d).sqrt()))
        }),
        cmd!("pin_measurement","Закрепить измерение между локальными опорными точками деталей",Edit,PinMeasurement,p,a,{
            ensure!(p.measurements.len()<256,"Можно закрепить до 256 измерений");
            let [a_point,b_point]=a.anchors.map(|anchor|anchor.world(p));
            let delta=crate::scene::sub(a_point.context("Первая точка недоступна")?,b_point.context("Вторая точка недоступна")?);
            let length=geometry::dot(delta,delta).sqrt();
            ensure!(length.is_finite(),"Некорректные точки измерения");
            p.measurements.push(a.anchors);
            Ok(format!("Расстояние: {:.4} {}",length/p.units.mm(),p.units.label()))
        }),
        cmd!("clear_measurements","Снять все закреплённые измерения",Edit,Empty,p,_a,{
            p.measurements.clear();
            Ok("Измерения сняты".into())
        }),
        cmd!("validate_for_print","Проверить сетки перед экспортом: замкнутость, согласованность и размеры",Read,Ids,p,a,{
            Ok(a.ids.into_iter().map(|id|p.part(id).map(print_report)).collect::<Result<Vec<_>>>()?.join("\n"))
        }),
        cmd!("import","Импортировать STL, OBJ или 3MF из указанного пользователем пути. scale задаёт число мм в единице STL и OBJ",Edit,Import,p,a,{
            let start = p.parts.len();
            let note = import::import_with_textures(p,&a.path,a.scale.unwrap_or(1.),&a.textures.unwrap_or_default())?;
            p.face = None;
            if a.center.unwrap_or(false) {
                let (lo,hi)=bounds_of(&p.parts[start..]).context("В файле нет деталей")?;
                let delta=[-(lo[0]+hi[0])*0.5,-(lo[1]+hi[1])*0.5,-lo[2]];
                for part in &mut p.parts[start..] {
                    part.pos=crate::scene::add(part.pos,delta);
                }
            }
            Ok(note)
        }),
        cmd!("export","Экспортировать ids (по умолчанию видимые) в выбранный путь. separate=true: путь к папке и format stl, obj или 3mf. units по умолчанию mm",File,Export,p,a,{
            export(p,a)
        }),
        cmd!("save_project","Сохранить редактируемый проект в указанный пользователем файл. Требуется подтверждение",File,Import,p,a,{
            ensure!(a.path.extension().is_some_and(|s|s.eq_ignore_ascii_case("thod3d")),"Нужно расширение .thod3d");
            project_file::save(&a.path,p)?;
            Ok(format!("Проект сохранён: {}",a.path.display()))
        }),
    ]
}

fn positive(numbers: &[f32]) -> Result<()> {
    ensure!(
        numbers
            .iter()
            .all(|x| x.is_finite() && (0.0001..=1e6).contains(x)),
        "Размеры должны быть от 0,0001 до 1 000 000 мм"
    );
    Ok(())
}
fn segments(value: Option<u32>, default: u32) -> Result<u32> {
    let count = value.unwrap_or(default);
    ensure!(
        (3..=256).contains(&count),
        "Число сегментов должно быть от 3 до 256"
    );
    Ok(count)
}
fn name(s: &str) -> Result<()> {
    ensure!(
        !s.trim().is_empty() && s.chars().count() <= 160 && !s.chars().any(char::is_control),
        "Введите название длиной до 160 символов"
    );
    Ok(())
}
fn axis(k: usize) -> Result<usize> {
    ensure!(k < 3, "Ось: 0 = X, 1 = Y, 2 = Z");
    Ok(k)
}
fn valid_group(p: &Project, group: Option<u32>) -> Result<()> {
    ensure!(
        group.is_none_or(|id| p.groups.iter().any(|g| g.id == id)),
        "Группа не найдена"
    );
    Ok(())
}
fn duplicate(p: &mut Project, src: &Part, axis: usize, delta: f32, suffix: &str) -> u32 {
    let mut copy = src.clone();
    p.next_id += 1;
    copy.id = p.next_id;
    copy.name.push_str(suffix);
    copy.pos[axis] += delta;
    p.parts.push(copy);
    p.next_id
}
fn remove(p: &mut Project, id: u32) {
    p.measurements
        .retain(|anchors| anchors.iter().all(|anchor| anchor.id != id));
    p.parts.retain(|part| part.id != id);
    p.selection.retain(|&selected| selected != id);
    if p.face.is_some_and(|face| face.id == id) {
        p.face = None;
    }
}
fn bake(part: &mut Part, mesh: Mesh) {
    part.kind = Kind::Imported;
    part.mesh = mesh.into();
    part.base = None;
    part.holes.clear();
    part.edge_finishes.clear();
    part.xf = IDENTITY;
}
fn cut_placement(
    part: &Part,
    face: Option<Face>,
    point: Option<V3>,
    inward: Option<V3>,
) -> Result<(V3, V3)> {
    let point = point
        .or_else(|| face.map(|face| face.point))
        .context("Выберите поверхность или укажите точку выреза point")?;
    ensure!(
        point.into_iter().all(f32::is_finite),
        "Некорректная точка выреза"
    );
    let direction = match inward {
        Some(direction) => direction,
        None => {
            let face = face.context("Выберите поверхность или укажите направление inward")?;
            let triangle = part
                .mesh
                .tris
                .get(face.triangle)
                .context("Грань уже изменилась")?;
            normal(triangle).map(|component| -component)
        }
    };
    Ok((point, geometry::unit(direction)?))
}

fn resolve_cut_depth(
    part: &Part,
    point: V3,
    inward: V3,
    depth: Option<f32>,
    limit: Option<geometry::CutLimit>,
    cut: &geometry::ProfileCut,
    surface_inward: Option<V3>,
) -> Result<Option<f32>> {
    match limit {
        None => Ok(depth),
        Some(limit) => {
            ensure!(
                depth.is_none(),
                "Задайте либо глубину, либо ограничение по толщине"
            );
            Ok(Some(limit.resolve(
                part.mesh.clone(),
                point,
                inward,
                surface_inward,
                cut,
            )?))
        }
    }
}
fn add_cut(
    part: &mut Part,
    point: V3,
    inward: V3,
    depth: Option<f32>,
    diameter: f32,
    profile: Option<geometry::ProfileCut>,
    surface_inward: Option<V3>,
) -> Result<()> {
    let hole = geometry::Hole {
        point,
        inward,
        surface_inward,
        diameter,
        depth,
        frame: part.xf,
        profile,
        enabled: true,
        mirror_peer: None,
    };
    let result = geometry::drill(&part.mesh, &hole)?;
    if matches!(part.kind, Kind::Imported) && part.base.is_none() {
        part.base = Some(part.mesh.clone());
    }
    part.holes.push(hole);
    part.mesh = result.into();
    Ok(())
}
fn part_orientation(part: &Part) -> glam::Quat {
    use glam::{Mat3, Quat, Vec3};
    let axes = Mat3::from_cols_array_2d(&part.xf).transpose();
    let x = axes.x_axis.normalize_or(Vec3::X);
    let y = (axes.y_axis - x * axes.y_axis.dot(x)).normalize_or_zero();
    if y == Vec3::ZERO {
        return Quat::IDENTITY;
    }
    Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y))).normalize()
}

pub fn part_angles(part: &Part) -> V3 {
    let (x, y, z) = part_orientation(part).to_euler(glam::EulerRot::XYZ);
    [x, y, z].map(f32::to_degrees)
}

fn part_center(part: &Part) -> V3 {
    let (lo, hi) = part.mesh.bounds();
    std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5 + part.pos[i])
}

fn restore_center(part: &mut Part, pivot: V3) {
    let center = part_center(part);
    for i in 0..3 {
        part.pos[i] += pivot[i] - center[i];
    }
}

pub fn rotation_preview(project: &Project, id: u32, axis: usize, degrees: f32) -> Option<Project> {
    let mut display = project.clone();
    let part = display.edit(id).ok()?;
    let pivot = part_center(part);
    std::sync::Arc::make_mut(&mut part.mesh).transform(&axis_rotation(axis, degrees));
    restore_center(part, pivot);
    display.face = None;
    Some(display)
}

fn bed_rotation(mesh: &Mesh) -> Option<M3> {
    use glam::{Mat3, Quat, Vec3};

    let (lo, hi) = mesh.bounds();
    let center = (Vec3::from(lo) + Vec3::from(hi)) * 0.5;
    let tolerance = (Vec3::from(hi).distance(Vec3::from(lo)) * 0.00005).max(0.001);
    let mut planes = HashMap::<[i32; 4], (Vec3, f32, f64)>::new();
    for triangle in &mesh.tris {
        let [a, b, c] = triangle.map(Vec3::from);
        let cross = (b - a).cross(c - a);
        let area = cross.length();
        if !area.is_finite() || area <= 1e-8 {
            continue;
        }
        let mut normal = cross / area;
        if normal[normal.abs().max_position()] < 0. {
            normal = -normal;
        }
        let offset = normal.dot(a - center);
        let [x, y, z] = (normal * 2000.).round().as_ivec3().to_array();
        let key = [x, y, z, (offset / tolerance).round() as i32];
        planes.entry(key).or_insert((normal, offset, 0.)).2 += f64::from(area);
    }
    let mut candidates: Vec<_> = planes.into_iter().collect();
    candidates.sort_unstable_by(|(ka, a), (kb, b)| {
        b.2.total_cmp(&a.2)
            .then_with(|| b.0.z.abs().total_cmp(&a.0.z.abs()))
            .then_with(|| ka.cmp(kb))
    });
    for (_, (normal, offset, _)) in candidates.into_iter().take(24) {
        let mut below = false;
        let mut above = false;
        for vertex in mesh.tris.iter().flatten() {
            let distance = normal.dot(Vec3::from(*vertex) - center) - offset;
            below |= distance < -tolerance;
            above |= distance > tolerance;
            if above && below { break; }
        }
        if below && above { continue; }
        let outward = if above || (!below && normal.z > 0.) { -normal } else { normal };
        let rotation = Mat3::from_quat(Quat::from_rotation_arc(outward, Vec3::NEG_Z)).transpose();
        return Some(rotation.to_cols_array_2d());
    }
    None
}

/// Применить поворот/отражение/масштаб `m` в мировых осях вокруг центра детали.
/// Параметры, отверстия, центр по X/Y и нижняя точка по Z остаются на месте.
fn transform(part: &mut Part, m: M3) -> Result<()> {
    let anchor = |p: &Part| {
        let (lo, hi) = p.mesh.bounds();
        [
            (lo[0] + hi[0]) * 0.5 + p.pos[0],
            (lo[1] + hi[1]) * 0.5 + p.pos[1],
            lo[2] + p.pos[2],
        ]
    };
    let before = anchor(part);
    if matches!(part.kind, Kind::Imported) && part.base.is_none() {
        part.base = Some(part.mesh.clone());
    }
    part.xf = mat_mul(&m, &part.xf);
    part.rebuild()?;
    let after = anchor(part);
    for i in 0..3 {
        part.pos[i] += before[i] - after[i];
    }
    Ok(())
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum BooleanMode {
    Union,
    Difference,
    Intersection,
}

fn boolean(p: &mut Project, id: u32, tool: u32, mode: BooleanMode) -> Result<String> {
    ensure!(id != tool, "Выберите две разные детали");
    let b = p.part(tool)?;
    ensure!(
        !b.locked || mode == BooleanMode::Difference,
        "Инструмент заблокирован"
    );
    let b = geometry::solid(&world_mesh(b))?;
    let a = p.edit(id)?;
    let [x, y, z] = a.pos.map(f64::from);
    let b = b.translate(-x, -y, -z);
    let original = geometry::solid(&a.mesh)?;
    let output = match mode {
        BooleanMode::Union => original.union(&b),
        BooleanMode::Difference => original.difference(&b),
        BooleanMode::Intersection => original.intersection(&b),
    };
    ensure!(
        mode != BooleanMode::Intersection || output.volume() > 1e-5,
        "У выбранных деталей нет общего объёма. Сдвиньте одну из них, чтобы детали перекрылись."
    );
    let m = geometry::mesh(&output)?;
    ensure!(
        mode != BooleanMode::Difference || output.volume() < original.volume() - 1e-5,
        "Тела не пересекаются"
    );
    bake(a, m);
    if mode == BooleanMode::Union {
        remove(p, tool);
    } else {
        p.get(tool)?.visible = false;
    }
    p.select(vec![id])?;
    Ok(match mode {
        BooleanMode::Union => "Тела объединены",
        BooleanMode::Difference => "Инструмент вычтен",
        BooleanMode::Intersection => "Сохранено пересечение тел",
    }
    .into())
}
pub fn report(part: &Part) -> String {
    let [x, y, z] = part.mesh.size();
    let (open, nonmanifold, winding, degenerate) = part.mesh.topology();
    format!("{} (#{}): {x:.2} × {y:.2} × {z:.2} мм · открытые рёбра: {open}, неманифолдные: {nonmanifold}, несогласованные: {winding}, вырожденные грани: {degenerate}",part.name,part.id)
}
pub fn print_report(part: &Part) -> String {
    use crate::intersection::Diagnostic;
    let intersection = match crate::intersection::check(&part.mesh) {
        Diagnostic::Found => "обнаружены признаки самопересечения",
        Diagnostic::Clear => "самопересечения между несмежными треугольниками не обнаружены",
        Diagnostic::Limit => "проверка самопересечений достигла лимита",
    };
    format!("{} · {intersection}", report(part))
}
fn save_export(
    path: &Path,
    format: &str,
    parts: &[&Part],
    overwrite: bool,
    units: Units,
) -> Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(folder)?;
    let scale = units.mm();
    match format {
        "stl" => {
            let tris = parts.iter().flat_map(|p| world_mesh(p).tris).collect();
            let mut mesh = Mesh { tris };
            mesh.scale([scale.recip(); 3]);
            mesh.write_stl("Thod3D", temp.path())?;
        }
        "obj" => write_obj(parts, temp.path(), scale)?,
        _ => {
            let objects: Vec<_> = parts
                .iter()
                .map(|part| (part.name.clone(), world_mesh(part), part.color))
                .collect();
            crate::export3mf::write_3mf(&objects, temp.path(), units)?;
        }
    }
    if overwrite {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(())
}
fn write_obj(parts: &[&Part], path: &Path, scale: f32) -> Result<()> {
    use std::{
        collections::HashMap,
        io::{BufWriter, Write},
    };
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    writeln!(file, "# Thod3D")?;
    let mut next = 1;
    for part in parts {
        let name = part.name.replace(['\r', '\n', '#'], "_");
        writeln!(file, "o {name}")?;
        let mut vertices = HashMap::new();
        for tri in &part.mesh.tris {
            let mut indices = [0; 3];
            for (index, &point) in indices.iter_mut().zip(tri) {
                let key = geometry::vertex_key(point);
                if let Some(&previous) = vertices.get(&key) {
                    *index = previous;
                } else {
                    let [x, y, z] = crate::scene::add(point, part.pos).map(|v| v / scale);
                    writeln!(file, "v {x} {y} {z}")?;
                    *index = next;
                    vertices.insert(key, next);
                    next += 1;
                }
            }
            let [a, b, c] = indices;
            writeln!(file, "f {a} {b} {c}")?;
        }
    }
    file.flush()?;
    Ok(())
}
fn export(p: &Project, a: Export) -> Result<String> {
    let parts: Vec<_> = match a.ids {
        Some(ids) => ids
            .into_iter()
            .map(|id| p.part(id))
            .collect::<Result<_>>()?,
        None => p.parts.iter().filter(|part| p.is_visible(part)).collect(),
    };
    ensure!(!parts.is_empty(), "Нет деталей для экспорта");
    let separate = a.separate.unwrap_or(false);
    let format = if separate {
        a.format.as_deref().unwrap_or("stl")
    } else {
        a.path.extension().and_then(|s| s.to_str()).unwrap_or("")
    }
    .to_ascii_lowercase();
    ensure!(
        ["stl", "obj", "3mf"].contains(&format.as_str()),
        "Доступен экспорт STL, OBJ и 3MF"
    );
    let units = a.units.unwrap_or_default();
    let diagnostics = parts
        .iter()
        .map(|part| print_report(part))
        .collect::<Vec<_>>()
        .join("\n");
    let quantity = if separate {
        ensure!(a.path.is_dir(), "Выберите существующую папку");
        let mut targets = Vec::<PathBuf>::new();
        for part in parts {
            let file: String = part
                .name
                .chars()
                .take(75)
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == ' ' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let path = a
                .path
                .join(format!("{}-{}.{}", part.id, file.trim(), format));
            if let Err(e) = save_export(&path, &format, &[part], false, units) {
                for target in &targets {
                    let _ = std::fs::remove_file(target);
                }
                return Err(e).context(format!("Не удалось записать {}", path.display()));
            }
            targets.push(path);
        }
        targets.len()
    } else {
        if let Ok(target) = a.path.canonicalize() {
            ensure!(
                !p.parts
                    .iter()
                    .any(|part| part.source.as_ref() == Some(&target)),
                "Выберите новое имя для экспорта. Этот файл использован при импорте."
            );
        }
        save_export(&a.path, &format, &parts, true, units)?;
        1
    };
    Ok(format!(
        "Сохранено файлов: {quantity}. {}\n{diagnostics}",
        a.path.display()
    ))
}

pub fn call(p: &mut Project, command: &Call) -> Result<String> {
    let spec = registry()
        .into_iter()
        .find(|c| c.name == command.name)
        .with_context(|| format!("Неизвестная команда «{}»", command.name))?;
    let mut candidate = p.clone();
    let note = (spec.execute)(&mut candidate, command.args.clone())?;
    if spec.effect == Effect::Edit {
        candidate.operations.push(note.clone());
        candidate.validate()?;
    }
    if matches!(spec.effect, Effect::Edit | Effect::Selection) {
        *p = candidate;
    }
    Ok(note)
}

pub fn effect(name: &str) -> Result<Effect> {
    registry()
        .into_iter()
        .find(|cmd| cmd.name == name)
        .map(|cmd| cmd.effect)
        .with_context(|| format!("Неизвестная команда «{name}»"))
}
pub fn command_schema(name: &str) -> Option<Value> {
    registry()
        .into_iter()
        .find(|c| c.name == name)
        .map(|c| (c.schema)())
}
pub fn tools_prompt() -> String {
    registry()
        .iter()
        .map(|c| {
            let schema = (c.schema)();
            let properties = &schema["properties"];
            format!(
                "{}: {}. Аргументы: {}. Обязательные: {}",
                c.name, c.description, properties, schema["required"]
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
