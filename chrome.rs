use crate::theme::Theme;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Shape, Stroke, WidgetInfo, WidgetType};

#[derive(Clone, Copy)]
pub enum Icon {
    Tree,
    Pointer,
    Move,
    Face,
    Hole,
    Measure,
    Snap,
    Undo,
    Redo,
    Properties,
    Sparkles,
    Fullscreen,
}

pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    name: &str,
    selected: bool,
    theme: Theme,
) -> egui::Response {
    let fill = if selected {
        theme.selection
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, theme.accent)
    } else {
        Stroke::NONE
    };
    let response = ui.add_sized(
        [40., 40.],
        egui::Button::new("")
            .fill(fill)
            .stroke(stroke)
            .rounding(8.0)
            .selected(selected),
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, name));
    let color = if selected || response.hovered() || response.has_focus() {
        theme.accent
    } else {
        theme.text
    };
    let color = if ui.is_enabled() { color } else { theme.muted };
    paint_icon(ui.painter(), response.rect.center(), icon, color);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(response.rect, 8., Stroke::new(2.0_f32, theme.accent));
    }
    response.on_hover_text(name)
}

pub fn tool_button(
    ui: &mut egui::Ui,
    icon: Icon,
    title: &str,
    selected: bool,
    theme: Theme,
) -> egui::Response {
    let response = ui.add_sized(
        [ui.available_width(), 28.],
        egui::Button::new("").selected(selected).rounding(6.),
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, title));
    let color = if !ui.is_enabled() {
        theme.muted
    } else if selected {
        theme.accent
    } else {
        theme.text
    };
    let painter = ui.painter().with_clip_rect(response.rect);
    paint_icon(
        &painter,
        response.rect.left_center() + egui::vec2(16., 0.),
        icon,
        color,
    );
    painter.text(
        response.rect.left_center() + egui::vec2(32., 0.),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(13.),
        color,
    );
    response.on_hover_text(title)
}

pub fn visibility_button(ui: &mut egui::Ui, visible: bool) -> egui::Response {
    let label = if visible {
        "Скрыть"
    } else {
        "Показать"
    };
    let response = ui.add_sized([25., 21.], egui::Button::new("").frame(false));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    let stroke = ui.style().interact(&response).fg_stroke;
    let center = response.rect.center();
    let point = |x, y| center + egui::vec2(x, y);
    if visible {
        ui.painter().add(Shape::closed_line(
            vec![
                point(-8., 0.),
                point(-4., -3.5),
                point(0., -4.5),
                point(4., -3.5),
                point(8., 0.),
                point(4., 3.5),
                point(0., 4.5),
                point(-4., 3.5),
            ],
            stroke,
        ));
        ui.painter().circle_filled(center, 1.8, stroke.color);
    } else {
        ui.painter().add(Shape::line(
            vec![
                point(-8., -2.),
                point(-4., 1.5),
                point(0., 2.5),
                point(4., 1.5),
                point(8., -2.),
            ],
            stroke,
        ));
        for x in [-4., 0., 4.] {
            ui.painter()
                .line_segment([point(x, 2.), point(x * 1.35, 5.)], stroke);
        }
    }
    response.on_hover_text(label)
}

fn paint_icon(painter: &egui::Painter, center: Pos2, icon: Icon, color: Color32) {
    let stroke = Stroke::new(1.65_f32, color);
    let point = |[x, y]: [f32; 2]| center + egui::vec2(x, y);
    let line = |pts: &[[f32; 2]]| {
        painter.add(Shape::line(
            pts.iter().copied().map(point).collect(),
            stroke,
        ));
    };
    let rect = |a, b, r| {
        painter.rect_stroke(Rect::from_min_max(point(a), point(b)), r, stroke);
    };
    match icon {
        Icon::Tree => {
            rect([-8., -8.], [8., 8.], 2.);
            line(&[[-3., -8.], [-3., 8.]]);
            line(&[[0., -4.], [5., -4.]]);
            line(&[[0., 0.], [5., 0.]]);
            line(&[[0., 4.], [5., 4.]]);
        }
        Icon::Pointer => line(&[
            [-6., -8.],
            [-6., 7.],
            [-2., 3.],
            [1., 8.],
            [4., 6.],
            [1., 1.],
            [7., 0.],
            [-6., -8.],
        ]),
        Icon::Move => {
            line(&[[-8., 0.], [8., 0.]]);
            line(&[[0., -8.], [0., 8.]]);
            for pts in [
                [[-5., -3.], [-8., 0.], [-5., 3.]],
                [[5., -3.], [8., 0.], [5., 3.]],
                [[-3., -5.], [0., -8.], [3., -5.]],
                [[-3., 5.], [0., 8.], [3., 5.]],
            ] {
                line(&pts);
            }
        }
        Icon::Face => {
            line(&[
                [-8., -4.],
                [0., -8.],
                [8., -4.],
                [8., 5.],
                [0., 9.],
                [-8., 5.],
                [-8., -4.],
                [0., 0.],
                [8., -4.],
            ]);
            line(&[[0., 0.], [0., 9.]]);
        }
        Icon::Hole => {
            rect([-8., -8.], [8., 8.], 3.);
            painter.circle_stroke(center, 4., stroke);
            line(&[[0., -9.], [0., -5.]]);
            line(&[[0., 5.], [0., 9.]]);
        }
        Icon::Measure => {
            line(&[[-9., 3.], [3., -9.], [9., -3.], [-3., 9.], [-9., 3.]]);
            for n in 0..3 {
                let a = n as f32 * 3.;
                line(&[[-6. + a, -a], [-4. + a, 2. - a]]);
            }
        }
        Icon::Snap => {
            line(&[
                [-7., -6.],
                [-7., 2.],
                [-5., 6.],
                [-2., 8.],
                [2., 8.],
                [5., 6.],
                [7., 2.],
                [7., -6.],
            ]);
            line(&[
                [-3., -6.],
                [-3., 2.],
                [-1., 4.],
                [1., 4.],
                [3., 2.],
                [3., -6.],
            ]);
            line(&[[-7., -2.], [-3., -2.]]);
            line(&[[3., -2.], [7., -2.]]);
        }
        Icon::Undo | Icon::Redo => {
            let dir = if matches!(icon, Icon::Undo) { 1. } else { -1. };
            line(&[[-3. * dir, -7.], [-8. * dir, -2.], [-3. * dir, 3.]]);
            line(&[
                [-8. * dir, -2.],
                [3. * dir, -2.],
                [6. * dir, 0.],
                [7. * dir, 3.],
                [7. * dir, 6.],
            ]);
        }
        Icon::Properties => {
            for (i, x) in [-2., 3., -4.].into_iter().enumerate() {
                let y = -6. + 6. * i as f32;
                line(&[[-8., y], [x - 2., y]]);
                line(&[[x + 2., y], [8., y]]);
                painter.circle_stroke(point([x, y]), 2., stroke);
            }
        }
        Icon::Sparkles => {
            line(&[
                [0., -8.],
                [2., -2.],
                [8., 0.],
                [2., 2.],
                [0., 8.],
                [-2., 2.],
                [-8., 0.],
                [-2., -2.],
                [0., -8.],
            ]);
            line(&[[7., -9.], [7., -4.]]);
            line(&[[4.5, -6.5], [9.5, -6.5]]);
        }
        Icon::Fullscreen => {
            for (x, y) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
                line(&[[x * 3., y * 8.], [x * 8., y * 8.], [x * 8., y * 3.]]);
            }
        }
    }
}

pub fn primary<'a>(text: &'a str, theme: Theme) -> egui::Button<'a> {
    let ink = if theme.dark {
        Color32::from_rgb(16, 19, 26)
    } else {
        Color32::WHITE
    };
    egui::Button::new(RichText::new(text).color(ink).strong())
        .fill(theme.accent)
        .min_size(egui::vec2(0., 36.))
}
