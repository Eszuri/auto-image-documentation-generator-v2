use crate::app::DocxApp;
use crate::image_item::ImageItem;
use crate::theme::{
    ACCENT_BLUE, ACCENT_BLUE_BRIGHT, ACCENT_BLUE_HOVER, ACCENT_BLUE_LIGHT, BG_HEADER, BG_PANEL,
    BG_SELECTED, BG_SELECTED_HOVER, BORDER_DEFAULT, BORDER_HOVER, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use egui::containers::scroll_area::{DragScroll, ScrollSource};
use egui::style::ScrollAnimation;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Order, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};
use std::collections::HashSet;

const AUTO_SCROLL_ZONE: f32 = 58.0;
const MAX_AUTO_SCROLL_SPEED: f32 = 16.0;
const DRAG_THRESHOLD: f32 = 6.0;

pub enum GridAction {
    None,
    OpenPreview(u64),
    SelectionInteracted,
    CommitBatchDrag {
        initial_snapshot: Vec<ImageItem>,
        moved_count: usize,
        anchor_name: String,
    },
}

pub struct GridRenderResult {
    pub action: GridAction,
    pub pointer_over_interactive: bool,
}

#[derive(Default)]
pub struct GridDragState {
    pub press_origin: Option<Pos2>,
    pub pressed_card_id: Option<u64>,
    pub pressed_zoom_id: Option<u64>,
    pub deferred_single_select_id: Option<u64>,
    pub is_dragging: bool,
    pub anchor_id: Option<u64>,
    pub anchor_name: String,
    pub dragged_ids: HashSet<u64>,
    pub initial_snapshot: Option<Vec<ImageItem>>,
}

impl GridDragState {
    pub fn reset(&mut self) {
        self.press_origin = None;
        self.pressed_card_id = None;
        self.pressed_zoom_id = None;
        self.deferred_single_select_id = None;
        self.is_dragging = false;
        self.anchor_id = None;
        self.anchor_name.clear();
        self.dragged_ids.clear();
        self.initial_snapshot = None;
    }
}

pub fn render_image_grid(
    ui: &mut Ui,
    images: &mut Vec<ImageItem>,
    last_selected_id: &mut Option<u64>,
    columns: usize,
    drag: &mut GridDragState,
    input_blocked: bool,
) -> GridRenderResult {
    if input_blocked
        && (drag.is_dragging || drag.pressed_card_id.is_some() || drag.pressed_zoom_id.is_some())
    {
        drag.reset();
    }

    if images.is_empty() {
        let avail = ui.available_size();
        let (empty_rect, _) = ui.allocate_exact_size(avail, Sense::hover());

        let center = empty_rect.center();
        ui.painter().text(
            Pos2::new(center.x, center.y - 34.0),
            Align2::CENTER_CENTER,
            "📥",
            FontId::new(42.0, FontFamily::Proportional),
            TEXT_SECONDARY,
        );
        ui.painter().text(
            Pos2::new(center.x, center.y + 10.0),
            Align2::CENTER_CENTER,
            "Tarik & Lepaskan (Drag & Drop) File / Folder Gambar ke Sini",
            FontId::new(14.0, FontFamily::Proportional),
            TEXT_SECONDARY,
        );
        ui.painter().text(
            Pos2::new(center.x, center.y + 32.0),
            Align2::CENTER_CENTER,
            "Atau klik 'Tambah File', 'Tambah Folder', maupun 'Muat Proyek' di atas",
            FontId::new(12.0, FontFamily::Proportional),
            TEXT_MUTED,
        );
        return GridRenderResult {
            action: GridAction::None,
            pointer_over_interactive: false,
        };
    }

    let cols = columns.clamp(1, 6);
    let card_height = DocxApp::card_height_for_columns(cols);
    let gap = 8.0f32;

    let mut card_hit_rects: Vec<(u64, Rect)> = Vec::with_capacity(images.len());
    let mut pressed_zoom_id: Option<u64> = None;
    let mut released_zoom_id: Option<u64> = None;
    let mut pressed_card_idx: Option<usize> = None;
    let mut released_on_card_id: Option<u64> = None;
    let mut any_card_or_zoom_hovered = false;

    let pointer_pos = if input_blocked {
        None
    } else {
        ui.ctx().input(|i| i.pointer.interact_pos())
    };
    let primary_down = !input_blocked && ui.ctx().input(|i| i.pointer.primary_down());
    let primary_pressed = !input_blocked && ui.ctx().input(|i| i.pointer.primary_pressed());
    let primary_released = !input_blocked && ui.ctx().input(|i| i.pointer.primary_released());
    let modifiers = ui.ctx().input(|i| i.modifiers);

    let outer_scroll_rect = ui.available_rect_before_wrap();

    let scroll_out = egui::ScrollArea::vertical()
        .id_salt("image_grid_scroll_area")
        .scroll_source(ScrollSource {
            scroll_bar: true,
            drag: DragScroll::Never,
            mouse_wheel: true,
        })
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let viewport_clip = ui.clip_rect();

            // Immediate non-drifting edge auto-scroll during active drag
            if drag.is_dragging {
                if let Some(pos) = pointer_pos {
                    let mut scroll_delta_y = 0.0f32;
                    if pos.x >= viewport_clip.left() - 24.0 && pos.x <= viewport_clip.right() + 24.0
                    {
                        if pos.y < viewport_clip.top() + AUTO_SCROLL_ZONE
                            && pos.y >= viewport_clip.top() - 32.0
                        {
                            let prox = ((viewport_clip.top() + AUTO_SCROLL_ZONE - pos.y)
                                / AUTO_SCROLL_ZONE)
                                .clamp(0.2, 1.0);
                            scroll_delta_y = prox * MAX_AUTO_SCROLL_SPEED;
                        } else if pos.y > viewport_clip.bottom() - AUTO_SCROLL_ZONE
                            && pos.y <= viewport_clip.bottom() + 32.0
                        {
                            let prox = ((pos.y - (viewport_clip.bottom() - AUTO_SCROLL_ZONE))
                                / AUTO_SCROLL_ZONE)
                                .clamp(0.2, 1.0);
                            scroll_delta_y = -prox * MAX_AUTO_SCROLL_SPEED;
                        }
                    }

                    if scroll_delta_y.abs() > 0.01 {
                        ui.scroll_with_delta_animation(
                            Vec2::new(0.0, scroll_delta_y),
                            ScrollAnimation::none(),
                        );
                        ui.ctx().request_repaint();
                    }
                }
            }

            let total_w = (ui.available_width() - 6.0).max(120.0);
            let card_width = ((total_w - gap * (cols as f32 - 1.0)) / cols as f32).max(90.0);

            ui.spacing_mut().item_spacing = Vec2::new(gap, gap);

            let total_items = images.len();
            let row_count = total_items.div_ceil(cols);

            for row in 0..row_count {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                    let start_idx = row * cols;
                    let end_idx = (start_idx + cols).min(total_items);

                    for (idx, item) in images.iter().enumerate().take(end_idx).skip(start_idx) {
                        let card_id = Id::unique(("img_card", item.id));
                        let sense = if input_blocked {
                            Sense::hover()
                        } else {
                            Sense::click_and_drag()
                        };
                        let (card_rect, card_resp) =
                            ui.allocate_exact_size(Vec2::new(card_width, card_height), sense);

                        card_hit_rects.push((item.id, card_rect));

                        // Top-right Zoom Button Rect
                        let zoom_rect = Rect::from_min_size(
                            Pos2::new(card_rect.right() - 38.0, card_rect.top() + 8.0),
                            Vec2::new(30.0, 30.0),
                        );

                        let pointer_in_viewport = pointer_pos
                            .map(|p| viewport_clip.contains(p))
                            .unwrap_or(false);

                        let zoom_hovered = !input_blocked
                            && !drag.is_dragging
                            && pointer_in_viewport
                            && pointer_pos.map(|p| zoom_rect.contains(p)).unwrap_or(false);

                        let card_hovered = !input_blocked
                            && !zoom_hovered
                            && pointer_in_viewport
                            && pointer_pos.map(|p| card_rect.contains(p)).unwrap_or(false);

                        if card_hovered || zoom_hovered {
                            any_card_or_zoom_hovered = true;
                        }

                        if zoom_hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            if primary_pressed {
                                pressed_zoom_id = Some(item.id);
                            }
                            if primary_released {
                                released_zoom_id = Some(item.id);
                            }
                        } else if card_hovered {
                            ui.ctx().set_cursor_icon(if drag.is_dragging {
                                CursorIcon::Grabbing
                            } else {
                                CursorIcon::PointingHand
                            });
                            if primary_pressed {
                                pressed_card_idx = Some(idx);
                            }
                            if primary_released {
                                released_on_card_id = Some(item.id);
                            }
                        }

                        let hover_t = ui.ctx().animate_bool_responsive(
                            card_id.with("hover"),
                            card_hovered && !drag.is_dragging,
                        );
                        let is_being_dragged =
                            drag.is_dragging && drag.dragged_ids.contains(&item.id);
                        let lift_y = if is_being_dragged {
                            -2.0
                        } else {
                            -3.0 * hover_t
                        };
                        let draw_rect = card_rect.translate(Vec2::new(0.0, lift_y));

                        if ui.is_rect_visible(draw_rect) {
                            paint_card(
                                ui,
                                item,
                                draw_rect,
                                zoom_rect.translate(Vec2::new(0.0, lift_y)),
                                card_hovered,
                                zoom_hovered,
                                is_being_dragged,
                            );
                        }

                        if card_hovered && !drag.is_dragging {
                            card_resp.on_hover_text(
                                "Geser & lepas (Drag & Drop) untuk mengubah urutan (bisa pilih banyak dengan Ctrl/Shift) | Klik ikon 🔍 untuk pratinjau | Klik untuk memilih",
                            );
                        } else if zoom_hovered && !drag.is_dragging {
                            card_resp.on_hover_text("Buka Pratinjau Resolusi Penuh");
                        }
                    }
                });
            }

            viewport_clip
        });

    let viewport_clip = scroll_out.inner;
    // ScrollArea shrinks `viewport_clip` horizontally to reserve the scrollbar gutter;
    // detect clicks in the outer gutter `[viewport_clip.right() .. outer_scroll_rect.right()]`
    // or active pointer grabs (scrollbar thumb drag) so scrolling never clears selection.
    let pointer_on_scrollbar = pointer_pos
        .map(|p| outer_scroll_rect.contains(p) && p.x >= (viewport_clip.right() - 4.0))
        .unwrap_or(false)
        || ui.ctx().egui_is_using_pointer();

    let pointer_over_interactive =
        any_card_or_zoom_hovered || pointer_on_scrollbar || drag.is_dragging;

    if input_blocked {
        return GridRenderResult {
            action: GridAction::None,
            pointer_over_interactive: false,
        };
    }

    let mut action = GridAction::None;

    // 1. Handle press on Zoom Button (must BOTH press and release on the same 🔍 button)
    if let Some(zid) = pressed_zoom_id {
        drag.reset();
        drag.pressed_zoom_id = Some(zid);
        return GridRenderResult {
            action: GridAction::SelectionInteracted,
            pointer_over_interactive: true,
        };
    }

    if primary_released {
        if let Some(pressed_zid) = drag.pressed_zoom_id.take() {
            drag.reset();
            if released_zoom_id == Some(pressed_zid) {
                return GridRenderResult {
                    action: GridAction::OpenPreview(pressed_zid),
                    pointer_over_interactive: true,
                };
            }
            return GridRenderResult {
                action: GridAction::None,
                pointer_over_interactive,
            };
        }
    }

    // 2. Pointer Down on a Card: setup selection or drag origin
    if let Some(idx) = pressed_card_idx {
        let item_id = images[idx].id;
        drag.press_origin = pointer_pos;
        drag.pressed_card_id = Some(item_id);
        drag.pressed_zoom_id = None;
        drag.deferred_single_select_id = None;

        let selected_count = images.iter().filter(|i| i.is_selected).count();
        let is_already_selected = images[idx].is_selected;

        if modifiers.shift {
            apply_shift_range_selection(images, *last_selected_id, idx);
        } else if modifiers.ctrl || modifiers.command {
            images[idx].is_selected = !images[idx].is_selected;
            *last_selected_id = if images[idx].is_selected {
                Some(item_id)
            } else {
                images.iter().find(|i| i.is_selected).map(|i| i.id)
            };
        } else if is_already_selected && selected_count > 1 {
            // Defer collapsing multi-selection until mouse-up so user can batch-drag all selected cards
            drag.deferred_single_select_id = Some(item_id);
        } else {
            for (i, img) in images.iter_mut().enumerate() {
                img.is_selected = i == idx;
            }
            *last_selected_id = Some(item_id);
        }
        action = GridAction::SelectionInteracted;
    }

    // 3. Pointer Move while held: initiate or update Live Batch Drag & Drop
    if primary_down && drag.pressed_zoom_id.is_none() {
        if let (Some(origin), Some(pressed_id), Some(curr_pos)) =
            (drag.press_origin, drag.pressed_card_id, pointer_pos)
        {
            if !drag.is_dragging && origin.distance(curr_pos) >= DRAG_THRESHOLD {
                drag.is_dragging = true;
                drag.deferred_single_select_id = None;
                drag.anchor_id = Some(pressed_id);
                drag.initial_snapshot = Some(images.clone());

                let mut sel_ids: HashSet<u64> = images
                    .iter()
                    .filter(|i| i.is_selected)
                    .map(|i| i.id)
                    .collect();
                if !sel_ids.contains(&pressed_id) {
                    for img in images.iter_mut() {
                        img.is_selected = img.id == pressed_id;
                    }
                    sel_ids.clear();
                    sel_ids.insert(pressed_id);
                }
                drag.anchor_name = images
                    .iter()
                    .find(|i| i.id == pressed_id)
                    .map(|i| i.file_name.clone())
                    .unwrap_or_default();
                drag.dragged_ids = sel_ids;
            }

            if drag.is_dragging {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);

                // Only reorder against cards visible inside the scroll viewport after crossing edge deadzone
                if viewport_clip.contains(curr_pos) {
                    if let Some(anchor_id) = drag.anchor_id {
                        if let Some((dest_id, _)) = card_hit_rects.iter().find(|(cid, r)| {
                            if drag.dragged_ids.contains(cid) {
                                return false;
                            }
                            let pad_x = (r.width() * 0.12).min(24.0);
                            let pad_y = (r.height() * 0.12).min(36.0);
                            r.shrink2(Vec2::new(pad_x, pad_y)).contains(curr_pos)
                        }) {
                            if live_reorder_batch(images, &drag.dragged_ids, anchor_id, *dest_id) {
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                }

                paint_drag_cursor_badge(
                    ui.ctx(),
                    curr_pos,
                    drag.dragged_ids.len(),
                    &drag.anchor_name,
                );
            }
        }
    }

    // 4. Pointer Released: commit batch drag or finish deferred click selection
    if primary_released {
        if drag.is_dragging {
            if let Some(initial_snapshot) = drag.initial_snapshot.take() {
                let moved_count = drag.dragged_ids.len();
                let anchor_name = drag.anchor_name.clone();
                for img in images.iter_mut() {
                    if drag.dragged_ids.contains(&img.id) {
                        img.is_selected = true;
                    }
                }
                action = GridAction::CommitBatchDrag {
                    initial_snapshot,
                    moved_count,
                    anchor_name,
                };
            }
        } else if let Some(single_id) = drag.deferred_single_select_id.take() {
            if released_on_card_id == Some(single_id) {
                for img in images.iter_mut() {
                    img.is_selected = img.id == single_id;
                }
                *last_selected_id = Some(single_id);
                action = GridAction::SelectionInteracted;
            }
        }
        drag.reset();
    }

    GridRenderResult {
        action,
        pointer_over_interactive,
    }
}

fn apply_shift_range_selection(
    images: &mut [ImageItem],
    anchor_id: Option<u64>,
    target_idx: usize,
) {
    let start_idx = anchor_id
        .and_then(|id| images.iter().position(|i| i.id == id))
        .unwrap_or(target_idx);
    let lo = start_idx.min(target_idx);
    let hi = start_idx.max(target_idx);
    for (i, img) in images.iter_mut().enumerate() {
        img.is_selected = i >= lo && i <= hi;
    }
}

fn live_reorder_batch(
    images: &mut Vec<ImageItem>,
    dragged_ids: &HashSet<u64>,
    anchor_id: u64,
    dest_id: u64,
) -> bool {
    if dragged_ids.is_empty() || dragged_ids.contains(&dest_id) {
        return false;
    }

    let Some(anchor_idx) = images.iter().position(|i| i.id == anchor_id) else {
        return false;
    };
    let Some(dest_idx) = images.iter().position(|i| i.id == dest_id) else {
        return false;
    };
    let before_ids: Vec<u64> = images.iter().map(|i| i.id).collect();
    let moving_down = dest_idx > anchor_idx;

    let mut ordered_dragged = Vec::with_capacity(dragged_ids.len());
    let mut remaining = Vec::with_capacity(images.len());

    for item in images.drain(..) {
        if dragged_ids.contains(&item.id) {
            ordered_dragged.push(item);
        } else {
            remaining.push(item);
        }
    }

    if let Some(dest_in_rem) = remaining.iter().position(|i| i.id == dest_id) {
        let insert_idx = if moving_down {
            dest_in_rem + 1
        } else {
            dest_in_rem
        };
        remaining.splice(insert_idx..insert_idx, ordered_dragged);
    } else {
        remaining.extend(ordered_dragged);
    }

    let changed = remaining.iter().map(|i| i.id).ne(before_ids);
    *images = remaining;
    changed
}

fn paint_card(
    ui: &mut Ui,
    item: &ImageItem,
    card_rect: Rect,
    zoom_rect: Rect,
    card_hovered: bool,
    zoom_hovered: bool,
    is_being_dragged: bool,
) {
    let painter = ui.painter();

    let (bg_color, border_color, border_width) = if item.is_selected && card_hovered {
        (BG_SELECTED_HOVER, ACCENT_BLUE_BRIGHT, 2.5)
    } else if item.is_selected {
        (BG_SELECTED, ACCENT_BLUE_LIGHT, 2.5)
    } else if card_hovered {
        (BG_PANEL, BORDER_HOVER, 1.5)
    } else {
        (BG_HEADER, BORDER_DEFAULT, 1.5)
    };

    painter.rect_filled(card_rect, CornerRadius::same(8), bg_color);
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(8),
        Stroke::new(border_width, border_color),
        StrokeKind::Inside,
    );

    if is_being_dragged {
        painter.rect_filled(
            card_rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(0x3B, 0x82, 0xF6, 28),
        );
    }

    let inner = card_rect.shrink2(Vec2::new(8.0, 8.0));
    let text_area_h = 36.0;
    let img_area = Rect::from_min_max(
        inner.min,
        Pos2::new(
            inner.max.x,
            (inner.max.y - text_area_h).max(inner.min.y + 20.0),
        ),
    );

    // Paint Thumbnail (Uniform aspect fit)
    if let Some(ref tex) = item.thumbnail {
        let tex_size = tex.resolution_vec2();
        if tex_size.x > 0.0 && tex_size.y > 0.0 {
            let scale = (img_area.width() / tex_size.x).min(img_area.height() / tex_size.y);
            let fitted = Vec2::new(tex_size.x * scale, tex_size.y * scale);
            let target_rect = Rect::from_center_size(img_area.center(), fitted);
            let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
            painter.image(tex.id(), target_rect, uv, Color32::WHITE);
        }
    } else {
        painter.rect_filled(img_area, CornerRadius::same(5), BG_PANEL);
        painter.text(
            img_area.center(),
            Align2::CENTER_CENTER,
            "🖼",
            FontId::new(24.0, FontFamily::Proportional),
            TEXT_MUTED,
        );
    }

    // Top-left Selected Checkmark Badge
    if item.is_selected {
        let badge_rect = Rect::from_min_size(
            Pos2::new(card_rect.left() + 8.0, card_rect.top() + 8.0),
            Vec2::new(22.0, 20.0),
        );
        painter.rect_filled(badge_rect, CornerRadius::same(5), ACCENT_BLUE);
        painter.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            "✓",
            FontId::new(12.0, FontFamily::Proportional),
            Color32::WHITE,
        );
    }

    // Top-right Zoom Button (🔍)
    let zoom_bg = if zoom_hovered {
        ACCENT_BLUE
    } else {
        Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 205)
    };
    let zoom_border = if zoom_hovered {
        ACCENT_BLUE_BRIGHT
    } else {
        BORDER_HOVER
    };
    painter.rect_filled(zoom_rect, CornerRadius::same(6), zoom_bg);
    painter.rect_stroke(
        zoom_rect,
        CornerRadius::same(6),
        Stroke::new(1.0, zoom_border),
        StrokeKind::Inside,
    );
    painter.text(
        zoom_rect.center(),
        Align2::CENTER_CENTER,
        "🔍",
        FontId::new(14.5, FontFamily::Proportional),
        TEXT_PRIMARY,
    );

    // Filename (truncated cleanly to inner width)
    let name_y = img_area.bottom() + 5.0;
    let max_text_w = inner.width().max(20.0);
    let truncated_name = truncate_text_to_width(
        painter,
        &item.file_name,
        FontId::new(11.5, FontFamily::Proportional),
        max_text_w,
    );
    painter.text(
        Pos2::new(inner.left() + 2.0, name_y),
        Align2::LEFT_TOP,
        truncated_name,
        FontId::new(11.5, FontFamily::Proportional),
        TEXT_PRIMARY,
    );

    // Specs (Width x Height • File Size)
    let specs = format!(
        "{}×{} • {}",
        item.original_width, item.original_height, item.file_size_text
    );
    let truncated_specs = truncate_text_to_width(
        painter,
        &specs,
        FontId::new(10.0, FontFamily::Proportional),
        max_text_w,
    );
    painter.text(
        Pos2::new(inner.left() + 2.0, name_y + 16.0),
        Align2::LEFT_TOP,
        truncated_specs,
        FontId::new(10.0, FontFamily::Proportional),
        TEXT_MUTED,
    );
}

fn truncate_text_to_width(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    max_width: f32,
) -> String {
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
    if full.size().x <= max_width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 3 {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        let gal = painter.layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE);
        if gal.size().x <= max_width {
            return candidate;
        }
    }
    "…".to_owned()
}

fn paint_drag_cursor_badge(ctx: &egui::Context, pos: Pos2, count: usize, anchor_name: &str) {
    let label = if count > 1 {
        format!("📦 Memindahkan {} gambar", count)
    } else {
        format!("📦 {}", anchor_name)
    };

    egui::Area::new(Id::unique("drag_floating_badge"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos + Vec2::new(14.0, 14.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(ACCENT_BLUE_HOVER)
                .stroke(Stroke::new(1.0, ACCENT_BLUE_BRIGHT))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(label)
                            .size(11.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                });
        });
}
