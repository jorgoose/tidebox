use eframe::egui::{self, Color32, FontId, Stroke, TextStyle, vec2};

pub(super) const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
pub(super) const BG: Color32 = rgb(18, 23, 28);
pub(super) const WELL: Color32 = rgb(14, 19, 23);
pub(super) const PANEL: Color32 = rgb(27, 34, 41);
pub(super) const RAIL: Color32 = rgb(37, 47, 56);
pub(super) const CONTROL: Color32 = rgb(50, 63, 73);
pub(super) const LINE: Color32 = rgb(64, 78, 89);
pub(super) const TEXT: Color32 = rgb(228, 236, 241);
pub(super) const MUTED: Color32 = rgb(167, 184, 197);
pub(super) const TEAL: Color32 = rgb(96, 226, 190);
pub(super) const GOLD: Color32 = rgb(255, 193, 107);
pub(super) const RED: Color32 = rgb(255, 137, 134);

pub(super) fn accent(i: usize) -> Color32 {
    [
        TEAL,
        rgb(193, 170, 255),
        rgb(255, 177, 126),
        rgb(136, 191, 255),
        rgb(255, 151, 190),
        rgb(188, 224, 128),
        rgb(106, 218, 239),
        rgb(236, 204, 105),
    ][i % 8]
}
pub(super) fn install(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = WELL;
    v.faint_bg_color = RAIL;
    v.window_stroke = Stroke::new(1., LINE);
    v.window_corner_radius = 4.into();
    v.weak_text_color = Some(MUTED);
    v.hyperlink_color = TEAL;
    v.error_fg_color = RED;
    v.warn_fg_color = GOLD;
    v.disabled_alpha = 0.58;
    v.selection.bg_fill = rgb(34, 90, 87);
    v.selection.stroke = Stroke::new(2., TEAL);
    for (widget, fill, border) in [
        (&mut v.widgets.noninteractive, PANEL, Stroke::new(1., LINE)),
        (&mut v.widgets.inactive, CONTROL, Stroke::NONE),
        (&mut v.widgets.hovered, LINE, Stroke::new(1., MUTED)),
        (&mut v.widgets.active, WELL, Stroke::new(2., GOLD)),
        (&mut v.widgets.open, RAIL, Stroke::new(1., TEAL)),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = border;
        widget.fg_stroke = Stroke::new(1., TEXT);
        widget.corner_radius = 4.into();
        widget.expansion = 0.;
    }
    ctx.set_visuals(v);
    ctx.on_end_pass(
        "keyboard outline",
        std::sync::Arc::new(|ctx| {
            if let Some(id) = ctx.memory(|m| m.focused())
                && let Some(r) = ctx.read_response(id)
                && !r.hovered()
                && !r.is_pointer_button_down_on()
                && r.rect != egui::Rect::NOTHING
            {
                ctx.layer_painter(r.layer_id)
                    .with_clip_rect(r.interact_rect.expand(2.))
                    .rect_stroke(r.rect, 4., Stroke::new(2., GOLD), egui::StrokeKind::Outside);
            }
        }),
    );
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut_of(ctx.theme(), |s| {
        for (style, size) in [
            (TextStyle::Body, 14.),
            (TextStyle::Button, 14.),
            (TextStyle::Small, 12.),
            (TextStyle::Heading, 18.),
        ] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(15.));
        s.spacing.item_spacing = vec2(8., 4.);
        s.spacing.interact_size.y = 28.;
        s.spacing.button_padding = vec2(8., 4.);
        s.spacing.slider_width = 110.;
    });
}
