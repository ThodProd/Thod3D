use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Rounding, Stroke, Vec2};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub main: Color32,
    pub panel: Color32,
    pub field: Color32,
    pub scene: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub selection: Color32,
}

pub fn load_font(ctx: &egui::Context) {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:/Windows".into());
    let dir = std::path::PathBuf::from(root).join("Fonts");
    for file in ["SegUIVar.ttf", "segoeui.ttf"] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("Segoe UI".into(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "Segoe UI".into());
            ctx.set_fonts(fonts);
            break;
        }
    }
}
impl Theme {
    pub fn new(dark: bool) -> Self {
        let [main, panel, field, scene, text, muted, border, accent, selection] = if dark {
            [
                0x1c1d20, 0x17181b, 0x25262a, 0x151619, 0xecedf0, 0x989ca5, 0x303136, 0x81aaff,
                0x29384f,
            ]
        } else {
            [
                0xffffff, 0xf5f5f7, 0xf7f8fa, 0xe9ebee, 0x24262b, 0x626772, 0xe0e2e8, 0x2865c8,
                0xeaf1ff,
            ]
        }
        .map(|c| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
        Self {
            dark,
            main,
            panel,
            field,
            scene,
            text,
            muted,
            border,
            accent,
            selection,
        }
    }
    fn visuals(self) -> egui::Visuals {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = self.panel;
        v.window_fill = self.main;
        v.extreme_bg_color = self.field;
        v.override_text_color = Some(self.text);
        v.selection.bg_fill = self.selection;
        v.selection.stroke = Stroke::new(1.0_f32, self.accent);
        v.window_rounding = Rounding::same(12.);
        v.window_stroke = Stroke::new(1.0_f32, self.border);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
        ] {
            w.rounding = Rounding::same(8.);
            w.bg_fill = self.field;
            w.weak_bg_fill = self.field;
            w.bg_stroke = Stroke::new(1.0_f32, self.border);
        }
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent);
        v.widgets.hovered.bg_fill = self.selection;
        v.widgets.hovered.weak_bg_fill = self.selection;
        v.widgets.active.weak_bg_fill = self.selection;
        v.widgets.active.bg_stroke = Stroke::new(1.5_f32, self.accent);
        v
    }
    pub fn apply_to_ui(self, ui: &mut egui::Ui) {
        ui.style_mut().visuals = self.visuals();
    }
    pub fn apply(self, ctx: &egui::Context) {
        ctx.set_visuals(self.visuals());
        ctx.style_mut(|s| {
            s.spacing.item_spacing = Vec2::new(8., 8.);
            s.spacing.button_padding = Vec2::new(10., 5.);
            s.spacing.interact_size.y = 36.;
            s.text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.));
            s.text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(14.));
            s.text_styles
                .insert(egui::TextStyle::Heading, egui::FontId::proportional(18.));
        });
    }
}
