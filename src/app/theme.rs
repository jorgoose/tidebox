use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, TextStyle, vec2};
use std::sync::Arc;

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub(super) struct Palette {
    pub canvas: Color32,
    pub surface: Color32,
    pub chrome: Color32,
    pub field: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub line: Color32,
    pub subtle: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub selection: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub code: Color32,
    pub punctuation: Color32,
    pub comment: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub call: Color32,
    pub number: Color32,
    tracks: [Color32; 8],
}

impl Palette {
    pub(super) fn track(&self, i: usize) -> Color32 {
        self.tracks[i % self.tracks.len()]
    }
}

const DARK: Palette = Palette {
    canvas: rgb(0x28, 0x2c, 0x33),
    surface: rgb(0x2f, 0x34, 0x3e),
    chrome: rgb(0x3b, 0x41, 0x4d),
    field: rgb(0x24, 0x28, 0x30),
    hover: rgb(0x36, 0x3c, 0x46),
    pressed: rgb(0x45, 0x4a, 0x56),
    line: rgb(0x46, 0x4b, 0x57),
    subtle: rgb(0x36, 0x3c, 0x46),
    text: rgb(0xdc, 0xe0, 0xe5),
    muted: rgb(0xa9, 0xaf, 0xbc),
    accent: rgb(0x74, 0xad, 0xe8),
    on_accent: rgb(0x18, 0x20, 0x2a),
    selection: rgb(0x35, 0x4d, 0x6a),
    success: rgb(0xa1, 0xc1, 0x81),
    warning: rgb(0xe5, 0xc0, 0x7b),
    danger: rgb(0xf1, 0x8a, 0x91),
    code: rgb(0xac, 0xb2, 0xbe),
    punctuation: rgb(0xab, 0xb2, 0xbf),
    comment: rgb(0x8e, 0x98, 0xa8),
    keyword: rgb(0xc5, 0x86, 0xdf),
    string: rgb(0xa1, 0xc1, 0x81),
    call: rgb(0x73, 0xad, 0xe9),
    number: rgb(0xe3, 0xae, 0x78),
    tracks: [
        rgb(0x74, 0xad, 0xe8),
        rgb(0xb6, 0x9a, 0xde),
        rgb(0xe5, 0xb1, 0x79),
        rgb(0x7f, 0xc0, 0xa0),
        rgb(0xdf, 0x91, 0xae),
        rgb(0xaf, 0xc8, 0x7f),
        rgb(0x72, 0xbc, 0xc9),
        rgb(0xda, 0xc6, 0x81),
    ],
};

const LIGHT: Palette = Palette {
    canvas: rgb(0xfa, 0xfa, 0xfa),
    surface: rgb(0xeb, 0xeb, 0xec),
    chrome: rgb(0xdc, 0xdc, 0xdd),
    field: rgb(0xff, 0xff, 0xff),
    hover: rgb(0xdf, 0xdf, 0xe0),
    pressed: rgb(0xca, 0xca, 0xca),
    line: rgb(0xc9, 0xc9, 0xca),
    subtle: rgb(0xdf, 0xdf, 0xe0),
    text: rgb(0x24, 0x25, 0x29),
    muted: rgb(0x58, 0x58, 0x5a),
    accent: rgb(0x34, 0x57, 0xb4),
    on_accent: rgb(0xff, 0xff, 0xff),
    selection: rgb(0xca, 0xd9, 0xfa),
    success: rgb(0x38, 0x6b, 0x32),
    warning: rgb(0x82, 0x57, 0x00),
    danger: rgb(0xac, 0x33, 0x2d),
    code: rgb(0x24, 0x25, 0x29),
    punctuation: rgb(0x4d, 0x4f, 0x52),
    comment: rgb(0x67, 0x6b, 0x73),
    keyword: rgb(0x91, 0x37, 0x9a),
    string: rgb(0x39, 0x72, 0x37),
    call: rgb(0x32, 0x5c, 0xba),
    number: rgb(0x95, 0x57, 0x16),
    tracks: [
        rgb(0x34, 0x57, 0xad),
        rgb(0x79, 0x49, 0x9e),
        rgb(0x94, 0x53, 0x16),
        rgb(0x26, 0x70, 0x4d),
        rgb(0xa6, 0x38, 0x67),
        rgb(0x52, 0x6d, 0x24),
        rgb(0x15, 0x69, 0x79),
        rgb(0x80, 0x5f, 0x10),
    ],
};

pub(super) fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

pub(super) fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (family, name, bytes) in [
        (
            FontFamily::Proportional,
            "IBM Plex Sans",
            include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf").as_slice(),
        ),
        (
            FontFamily::Monospace,
            "Lilex",
            include_bytes!("../../assets/fonts/lilex/Lilex-Regular.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
        fonts
            .families
            .get_mut(&family)
            .unwrap()
            .insert(0, name.into());
    }
    ctx.set_fonts(fonts);
    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
        o.fallback_theme = egui::Theme::Dark;
    });
    ctx.set_theme(egui::ThemePreference::System);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let mut v = theme.default_visuals();
        let p = palette(v.dark_mode);
        let line = Stroke::new(1., p.line);
        let focus = Stroke::new(1., p.accent);
        v.panel_fill = p.surface;
        v.window_fill = p.surface;
        v.extreme_bg_color = p.field;
        v.text_edit_bg_color = Some(p.field);
        v.faint_bg_color = p.hover;
        v.window_stroke = line;
        v.window_corner_radius = 8.into();
        v.weak_text_color = Some(p.muted);
        v.hyperlink_color = p.accent;
        v.error_fg_color = p.danger;
        v.warn_fg_color = p.warning;
        v.disabled_alpha = 0.58;
        v.selection.bg_fill = p.selection;
        v.selection.stroke = focus;
        for (widget, fill, weak, border) in [
            (&mut v.widgets.noninteractive, p.surface, p.surface, line),
            (
                &mut v.widgets.inactive,
                p.field,
                Color32::TRANSPARENT,
                Stroke::NONE,
            ),
            (&mut v.widgets.hovered, p.hover, p.hover, line),
            (&mut v.widgets.active, p.pressed, p.pressed, focus),
            (&mut v.widgets.open, p.selection, p.selection, focus),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = weak;
            widget.bg_stroke = border;
            widget.fg_stroke = Stroke::new(1., p.text);
            widget.corner_radius = 4.into();
            widget.expansion = 0.;
        }
        ctx.style_mut_of(theme, |s| {
            s.visuals = v;
            for (style, size) in [
                (TextStyle::Body, 13.),
                (TextStyle::Button, 13.),
                (TextStyle::Small, 12.),
                (TextStyle::Heading, 16.),
            ] {
                s.text_styles.insert(style, FontId::proportional(size));
            }
            s.text_styles
                .insert(TextStyle::Monospace, FontId::monospace(15.));
            s.spacing.item_spacing = vec2(6., 4.);
            s.spacing.interact_size.y = 24.;
            s.spacing.button_padding = vec2(6., 3.);
            s.spacing.slider_width = 110.;
        });
    }
    ctx.on_end_pass(
        "keyboard outline",
        Arc::new(|ctx| {
            if let Some(id) = ctx.memory(|m| m.focused())
                && let Some(r) = ctx.read_response(id)
                && !r.hovered()
                && !r.is_pointer_button_down_on()
                && r.rect != egui::Rect::NOTHING
            {
                let p = palette(ctx.theme() == egui::Theme::Dark);
                ctx.layer_painter(r.layer_id)
                    .with_clip_rect(r.interact_rect.expand(2.))
                    .rect_stroke(
                        r.rect,
                        4.,
                        Stroke::new(1., p.accent),
                        egui::StrokeKind::Outside,
                    );
            }
        }),
    );
}

pub(super) fn pane_header(
    ui: &mut egui::Ui,
    title: &str,
    actions: impl FnOnce(&mut egui::Ui),
) -> egui::Id {
    let p = palette(ui.visuals().dark_mode);
    let gap = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), egui::Sense::hover());
    ui.spacing_mut().item_spacing.y = gap;
    let painter = ui.painter().clone();
    painter.rect_filled(row, 0., p.surface);
    let mut header = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row.shrink2(vec2(8., 0.)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let background = painter.add(egui::Shape::Noop);
    let (icon, _) = header.allocate_exact_size(vec2(14., 14.), egui::Sense::hover());
    let c = icon.center();
    let stroke = Stroke::new(1.4, p.muted);
    match title {
        "Score" => {
            for side in [-1., 1.] {
                let tip = c + vec2(side * 6., 0.);
                for y in [-4., 4.] {
                    painter.line_segment([tip, c + vec2(side * 2., y)], stroke);
                }
            }
        }
        "Mixer" => {
            for x in [-3., 3.] {
                painter.vline(c.x + x, icon.y_range(), stroke);
                painter.rect_filled(
                    egui::Rect::from_center_size(c + vec2(x, x), vec2(6., 3.)),
                    1.,
                    p.muted,
                );
            }
        }
        _ => {
            for (x, y) in [(-6., -4.), (-2., 0.), (-4., 4.)] {
                painter.hline(c.x + x..=c.x + x + 8., c.y + y, Stroke::new(2., p.muted));
            }
        }
    }
    let label = header.label(egui::RichText::new(title).size(13.));
    let mut tab = row;
    tab.set_right(label.rect.right() + 8.);
    painter.set(background, egui::Shape::rect_filled(tab, 0., p.canvas));
    painter.vline(tab.right(), tab.y_range(), Stroke::new(1., p.line));
    painter.hline(tab.x_range(), tab.top() + 1., Stroke::new(2., p.accent));
    header.add_space(16. - header.spacing().item_spacing.x);
    actions(&mut header);
    label.id
}

pub(super) fn active_button(text: egui::RichText, ink: Color32) -> egui::Button<'static> {
    egui::Button::new(text.color(ink))
        .fill(ink.gamma_multiply(0.15))
        .stroke(Stroke::new(1., ink))
}
