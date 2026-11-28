use crate::{chrome::Icon, commands::Project, model::Part, scene, theme::Theme, Tool};
use eframe::egui::{self, Color32, RichText};
use serde_json::{json, Value};

pub const INPUT_COLORS: [Color32; 2] = [
    Color32::from_rgb(72, 187, 242),
    Color32::from_rgb(250, 161, 78),
];

pub fn info(name: &str) -> (Icon, &'static str) {
    match name {
        "create_box" => (Icon::Box, "Прямоугольная деталь. Укажите размеры по X, Y и Z."),
        "create_cylinder" => (Icon::Cylinder, "Сплошная круглая деталь. Укажите радиус и высоту."),
        "create_sphere" => (Icon::Sphere, "Шар заданного радиуса."),
        "create_torus" => (Icon::Torus, "Кольцо с круглым поперечным сечением."),
        "create_prism" => (Icon::Prism, "Многоугольное основание, выдавленное на заданную высоту."),
        "make_enclosure" => (Icon::Enclosure, "Пустотелый корпус и отдельная крышка. Зазор оставляет место для посадки крышки."),
        "create_cone" => (Icon::Cone, "Конус или усечённый конус. Радиус вершины 0 образует остриё."),
        "create_tube" => (Icon::Tube, "Полый цилиндр. Разница внешнего и внутреннего радиусов задаёт стенку."),
        "create_wedge" => (Icon::Wedge, "Клин с ровным основанием и наклонной верхней гранью."),
        "extrude_sketch" => (Icon::Profile, "Замкните контур по списку точек XY. Высота откладывается вверх по Z."),
        "rotate_part" => (Icon::Rotate, "Поворачивает выбранную деталь вокруг её центра."),
        "scale_part" => (Icon::Scale, "Меняет размер по всем осям. Коэффициент 2 удваивает размеры, 0,5 уменьшает их вдвое."),
        "mirror_part" => (Icon::Mirror, "Отражает выбранную деталь через её центр по указанной оси."),
        "array_part" => (Icon::Repeat, "Создаёт копии детали через одинаковый шаг по выбранной оси."),
        "split_loose_shells" => (Icon::Split, "Разносит несвязанные части одной сетки по отдельным деталям."),
        "merge_bodies" => (Icon::Union, "Соединяет объёмы двух деталей в одну. Результат заменит основную деталь, вторая исчезнет из дерева."),
        "subtract_bodies" => (Icon::Subtract, "Вырезает из основной детали объём, занятый второй. Вторая деталь будет скрыта."),
        "intersect_bodies" => (Icon::Intersection, "Оставляет только объём, общий для двух деталей. Там, где тела не перекрываются, материал будет удалён. Вторая деталь будет скрыта."),
        "repair_mesh" => (Icon::Repair, "Удаляет повторяющиеся и вырожденные треугольники сетки."),
        "generate_supports" => (Icon::Supports, "Строит отдельные опоры под свесами. Зазор оставляет место для снятия. Включите нижний переключатель, если опоры могут начинаться на поверхности модели."),
        "measure" => (Icon::Measure, "Показывает габариты и проверяет стыки треугольников выбранной детали."),
        "align" => (Icon::Align, "Выравнивает детали по краю или центру опорной детали. Опорная деталь остаётся на месте."),
        "finish_edges" => (Icon::Chamfer, "Обрабатывает рёбра выделенных граней. Изменение видно в предпросмотре."),
        _ => (Icon::Properties, ""),
    }
}

pub fn part_name(project: &Project, part: &Part) -> String {
    if project
        .parts
        .iter()
        .filter(|other| other.name == part.name)
        .take(2)
        .count()
        < 2
    {
        return part.name.clone();
    }
    let group = part
        .group
        .and_then(|id| project.groups.iter().find(|group| group.id == id));
    match group {
        Some(group) => format!("{} · {} · №{}", part.name, group.name, part.id),
        None => format!("{} · №{}", part.name, part.id),
    }
}

pub fn id(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok())
}

pub fn pair(tool: &Tool) -> Option<[Option<u32>; 2]> {
    let args = tool.args.as_object()?;
    Some([id(args.get("id")?), id(args.get("tool")?)])
}

fn available(project: &Project, part: &Part, locked_allowed: bool) -> bool {
    project.is_visible(part) && (!part.locked || locked_allowed)
}

fn choose_part(
    ui: &mut egui::Ui,
    label: &str,
    project: &Project,
    selected: &mut Value,
    excluded: Option<u32>,
    locked_allowed: bool,
    color: Color32,
) -> bool {
    let before = id(selected);
    let display = before
        .and_then(|id| project.part(id).ok())
        .map_or_else(|| "Выберите деталь".into(), |part| part_name(project, part));
    ui.label(RichText::new(label).color(color));
    egui::ComboBox::from_id_salt(label)
        .width(ui.available_width().clamp(140., 310.))
        .selected_text(display)
        .show_ui(ui, |ui| {
            for part in project.parts.iter().filter(|part| {
                Some(part.id) != excluded && available(project, part, locked_allowed)
            }) {
                ui.selectable_value(selected, json!(part.id), part_name(project, part));
            }
        });
    let valid = id(selected)
        .and_then(|id| project.part(id).ok())
        .is_some_and(|part| Some(part.id) != excluded && available(project, part, locked_allowed));
    if !valid {
        *selected = Value::Null;
    }
    before != id(selected)
}

pub fn fields(ui: &mut egui::Ui, tool: &mut Tool, project: &Project, theme: Theme) -> bool {
    let (_, help) = info(&tool.name);
    if !help.is_empty() {
        ui.label(help);
        ui.separator();
    }
    let Some(args) = tool.args.as_object_mut() else {
        return false;
    };
    let pair = args.contains_key("tool");
    let label_colors = if theme.dark {
        INPUT_COLORS
    } else {
        [
            Color32::from_rgb(21, 106, 159),
            Color32::from_rgb(147, 79, 20),
        ]
    };
    let fixed = matches!(
        tool.name.as_str(),
        "finish_edges" | "edit_profile_cut" | "edit_hole"
    );
    let base = if let Some(primary) = args.get_mut("id") {
        let changed = if fixed {
            if let Some(part) = id(primary).and_then(|id| project.part(id).ok()) {
                ui.label(RichText::new(part_name(project, part)).strong());
            }
            false
        } else {
            choose_part(
                ui,
                if pair {
                    "Основная деталь"
                } else {
                    "Деталь"
                },
                project,
                primary,
                None,
                tool.name == "measure",
                if pair { label_colors[0] } else { theme.text },
            )
        };
        let current = id(primary).and_then(|id| project.part(id).ok());
        if changed {
            if let Some(part) = current {
                match tool.name.as_str() {
                    "rename_part" => {
                        args.insert("name".into(), json!(part.name));
                    }
                    "set_position" => {
                        for (key, value) in ["x", "y", "z"].into_iter().zip(part.pos) {
                            args.insert(key.into(), json!(value));
                        }
                    }
                    "set_wall" => {
                        if let crate::model::Kind::Body { wall, .. } = part.kind {
                            args.insert("wall".into(), json!(wall));
                        }
                    }
                    _ => {}
                }
            }
        }
        current.map(|part| part.id)
    } else {
        None
    };
    if let Some(secondary) = args.get_mut("tool") {
        choose_part(
            ui,
            if tool.name == "subtract_bodies" {
                "Чем вырезать"
            } else {
                "Вторая деталь"
            },
            project,
            secondary,
            base,
            tool.name == "subtract_bodies",
            label_colors[1],
        );
    }
    if let Some(ids) = args.get_mut("ids") {
        let allowed = |part: &Part| {
            available(project, part, tool.name == "generate_supports")
                && (tool.name != "generate_supports" || part.support_for.is_empty())
        };
        let mut selected: Vec<_> = ids
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(id)
            .filter(|&id| project.part(id).is_ok_and(allowed))
            .collect();
        if ui.small_button("Взять выделенные на сцене").clicked() {
            selected = project
                .selection
                .iter()
                .copied()
                .filter(|&id| project.part(id).is_ok_and(allowed))
                .collect();
        }
        egui::ComboBox::from_id_salt("tool-parts")
            .selected_text(format!("Детали · выбрано {}", selected.len()))
            .show_ui(ui, |ui| {
                for part in project.parts.iter().filter(|p| allowed(p)) {
                    let mut checked = selected.contains(&part.id);
                    if ui
                        .checkbox(&mut checked, part_name(project, part))
                        .changed()
                    {
                        if checked {
                            selected.push(part.id);
                        } else {
                            selected.retain(|&id| id != part.id);
                        }
                    }
                }
            });
        if tool.name == "align" {
            if let Some(first) = selected.first_mut() {
                let mut anchor = json!(*first);
                ui.label("Опорная деталь");
                egui::ComboBox::from_id_salt("anchor-part")
                    .selected_text(part_name(project, project.part(*first).unwrap()))
                    .show_ui(ui, |ui| {
                        for &id in &selected {
                            ui.selectable_value(
                                &mut anchor,
                                json!(id),
                                part_name(project, project.part(id).unwrap()),
                            );
                        }
                    });
                if let Some(index) = selected
                    .iter()
                    .position(|&candidate| Some(candidate) == id(&anchor))
                {
                    selected.swap(0, index);
                }
            }
        }
        *ids = json!(selected);
    }
    let mut possible = true;
    if let Some((first, second)) = base.and_then(|id| project.part(id).ok()).zip(
        args.get("tool")
            .and_then(id)
            .and_then(|id| project.part(id).ok()),
    ) {
        ui.separator();
        if tool.name == "intersect_bodies" {
            let (lo_a, hi_a) = first.mesh.bounds();
            let (lo_b, hi_b) = second.mesh.bounds();
            if (0..3).any(|axis| {
                lo_a[axis] + first.pos[axis] >= hi_b[axis] + second.pos[axis]
                    || lo_b[axis] + second.pos[axis] >= hi_a[axis] + first.pos[axis]
            }) {
                possible = false;
                ui.colored_label(
                    theme.muted,
                    "Детали не перекрываются. Сдвиньте одну из них для получения общего объёма.",
                );
            }
        }
    }
    for (key, value) in args.iter_mut() {
        if matches!(key.as_str(), "id" | "tool" | "ids")
            || fixed && matches!(key.as_str(), "triangles" | "rounded" | "index")
        {
            continue;
        }
        ui.push_id(key, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(crate::argument_label(key));
                crate::edit_value(ui, value, key);
            });
        });
    }
    possible
        && (!args.contains_key("id") || base.is_some())
        && (!pair || id(&args["tool"]).is_some())
        && (!matches!(tool.name.as_str(), "align" | "group" | "generate_supports")
            || args["ids"]
                .as_array()
                .is_some_and(|ids| ids.len() >= if tool.name == "align" { 2 } else { 1 }))
}

pub fn draw_operands(
    tool: &Tool,
    project: &Project,
    painter: &egui::Painter,
    rect: egui::Rect,
    camera: &scene::Camera,
) {
    let Some(inputs) = pair(tool) else {
        return;
    };
    for (id, color) in inputs.into_iter().zip(INPUT_COLORS) {
        let Some(part) = id
            .and_then(|id| project.part(id).ok())
            .filter(|p| project.is_visible(p))
        else {
            continue;
        };
        let (lo, hi) = part.mesh.bounds();
        let corners: [_; 8] = std::array::from_fn(|corner| {
            camera.project(
                rect,
                std::array::from_fn(|axis| {
                    part.pos[axis]
                        + if corner & (1 << axis) == 0 {
                            lo[axis]
                        } else {
                            hi[axis]
                        }
                }),
            )
        });
        let stroke = egui::Stroke::new(1.4_f32, color);
        for (index, &(a, d)) in corners.iter().enumerate() {
            for axis in 0..3 {
                if index & (1 << axis) == 0 {
                    let (b, e) = corners[index | (1 << axis)];
                    if d > 0.01 && e > 0.01 {
                        painter.line_segment([a, b], stroke);
                    }
                }
            }
        }
    }
}
