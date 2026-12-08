use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak,
    Margin, Pos2, Response, Sense, Shadow, Stroke, StrokeKind, TextStyle, Ui, Vec2, Visuals,
};
use std::fs;
use std::sync::Arc;

pub const BG_WINDOW: Color32 = Color32::from_rgb(0x0B, 0x11, 0x20);
pub const BG_HEADER: Color32 = Color32::from_rgb(0x0F, 0x17, 0x2A);
pub const BG_PANEL: Color32 = Color32::from_rgb(0x1E, 0x29, 0x3B);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);
pub const BG_SELECTED: Color32 = Color32::from_rgb(0x17, 0x25, 0x54);
pub const BG_SELECTED_HOVER: Color32 = Color32::from_rgb(0x1E, 0x3A, 0x8A);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x1E, 0x29, 0x3B);
pub const BORDER_DEFAULT: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);
pub const BORDER_HOVER: Color32 = Color32::from_rgb(0x47, 0x55, 0x69);

pub const ACCENT_BLUE: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
pub const ACCENT_BLUE_HOVER: Color32 = Color32::from_rgb(0x1D, 0x4E, 0xD8);
pub const ACCENT_BLUE_PRESSED: Color32 = Color32::from_rgb(0x1E, 0x40, 0xAF);
pub const ACCENT_BLUE_LIGHT: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
pub const ACCENT_BLUE_BRIGHT: Color32 = Color32::from_rgb(0x60, 0xA5, 0xFA);
pub const ACCENT_SKY: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xF8, 0xFA, 0xFC);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xCB, 0xD5, 0xE1);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x94, 0xA3, 0xB8);
pub const DANGER_RED: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);

pub fn apply_dark_slate_theme(ctx: &Context) {
    setup_windows_fonts(ctx);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.scroll.bar_width = 8.0;
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(18.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.0, FontFamily::Proportional),
    );

    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_WINDOW;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_HEADER;
    visuals.faint_bg_color = BG_HEADER;
    visuals.selection.bg_fill = ACCENT_BLUE;
    visuals.selection.stroke = Stroke::new(1.5, Color32::WHITE);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_DEFAULT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_HEADER;
    visuals.widgets.inactive.weak_bg_fill = BG_HEADER;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_DEFAULT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_LIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = ACCENT_BLUE;
    visuals.widgets.active.weak_bg_fill = ACCENT_BLUE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.widgets.open.bg_fill = BG_PANEL;
    visuals.widgets.open.weak_bg_fill = BG_PANEL;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_LIGHT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    visuals.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(130),
    };

    style.visuals = visuals;
    ctx.set_global_style(style);
}

fn setup_windows_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();

    #[cfg(windows)]
    {
        // Priority order:
        // 1. Segoe UI (crisp primary Latin/UI text & standard symbols)
        // 2. Segoe UI Emoji (full-color COLR Windows 10/11 emojis via epaint/color_fonts)
        // 3. Segoe UI Symbol (monochrome technical symbols fallback)
        // 4. Built-in Ubuntu-Light + egui-icons + NotoEmoji + emoji-icon-font (universal fallback)
        let candidates: [(&str, &str, Option<f32>); 3] = [
            ("segoe_ui", r"C:\Windows\Fonts\segoeui.ttf", None),
            ("segoe_emj", r"C:\Windows\Fonts\seguiemj.ttf", Some(0.92)),
            ("segoe_sym", r"C:\Windows\Fonts\seguisym.ttf", None),
        ];

        let mut insert_idx = 0usize;
        for (name, path, scale_opt) in candidates {
            if let Ok(bytes) = fs::read(path) {
                let mut data = FontData::from_owned(bytes);
                if let Some(scale) = scale_opt {
                    data = data.tweak(FontTweak {
                        scale,
                        ..Default::default()
                    });
                }
                fonts.font_data.insert(name.to_owned(), Arc::new(data));
                if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
                    prop.insert(insert_idx.min(prop.len()), name.to_owned());
                    insert_idx += 1;
                }
                if name != "segoe_ui" {
                    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                        mono.push(name.to_owned());
                    }
                }
            }
        }
    }

    ctx.set_fonts(fonts);
}

pub fn primary_button(
    ui: &mut Ui,
    id_salt: &str,
    label: &str,
    desired_size: Vec2,
    enabled: bool,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(desired_size, sense);

    let hover_t = ui
        .ctx()
        .animate_bool_responsive(id.with("hover"), enabled && response.hovered());
    let lift_y = -2.0 * hover_t;
    let draw_rect = rect.translate(Vec2::new(0.0, lift_y));

    if ui.is_rect_visible(draw_rect) {
        let bg = if !enabled {
            BG_HOVER
        } else if response.is_pointer_button_down_on() {
            ACCENT_BLUE_PRESSED
        } else if response.hovered() {
            ACCENT_BLUE_HOVER
        } else {
            ACCENT_BLUE
        };

        if enabled {
            let glow_alpha = (70.0 + 45.0 * hover_t) as u8;
            let glow_rect = draw_rect.expand(1.5 + hover_t);
            ui.painter().rect_filled(
                glow_rect.translate(Vec2::new(0.0, 2.0)),
                CornerRadius::same(9),
                Color32::from_rgba_unmultiplied(0x25, 0x63, 0xEB, glow_alpha),
            );
        }

        ui.painter()
            .rect_filled(draw_rect, CornerRadius::same(8), bg);

        let fg = if enabled { Color32::WHITE } else { TEXT_MUTED };
        ui.painter().text(
            draw_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            FontId::new(14.0, FontFamily::Proportional),
            fg,
        );
    }

    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    response
}

pub fn secondary_button(
    ui: &mut Ui,
    id_salt: &str,
    label: &str,
    min_size: Vec2,
    enabled: bool,
    text_override: Option<Color32>,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    let font_id = FontId::new(12.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font_id.clone(),
        text_override.unwrap_or(TEXT_PRIMARY),
    );

    let pad_x = if min_size.x > 0.0 && galley.size().x + 10.0 <= min_size.x {
        10.0
    } else {
        22.0
    };
    let width = (galley.size().x + pad_x).max(min_size.x);
    let height = (galley.size().y + 12.0).max(min_size.y);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    let hover_t = ui
        .ctx()
        .animate_bool_responsive(id.with("hover"), enabled && response.hovered());
    let draw_rect = rect.translate(Vec2::new(0.0, -1.5 * hover_t));

    if ui.is_rect_visible(draw_rect) {
        let bg = if !enabled {
            Color32::from_rgba_unmultiplied(0x1E, 0x29, 0x3B, 110)
        } else if response.is_pointer_button_down_on() {
            BG_HEADER
        } else if response.hovered() {
            BG_HOVER
        } else {
            BG_PANEL
        };

        let border_col = if !enabled {
            BORDER_SUBTLE
        } else if response.hovered() {
            ACCENT_BLUE_LIGHT
        } else {
            BORDER_DEFAULT
        };

        ui.painter()
            .rect_filled(draw_rect, CornerRadius::same(6), bg);
        ui.painter().rect_stroke(
            draw_rect,
            CornerRadius::same(6),
            Stroke::new(1.0, border_col),
            StrokeKind::Inside,
        );

        let fg = if !enabled {
            TEXT_MUTED
        } else if let Some(custom) = text_override {
            custom
        } else if response.hovered() {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        };

        ui.painter().text(
            Pos2::new(draw_rect.center().x, draw_rect.center().y),
            egui::Align2::CENTER_CENTER,
            label,
            font_id,
            fg,
        );
    }

    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    response
}

pub fn panel_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_DEFAULT))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}
