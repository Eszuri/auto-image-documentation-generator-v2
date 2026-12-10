use crate::app::{DocxApp, PendingSave};
use crate::project::{
    format_compression_report, MissingProjectEntry, ProjectSaveMode, SaveProjectSummary,
};
use crate::theme::{
    primary_button, secondary_button, ACCENT_BLUE, ACCENT_BLUE_BRIGHT, ACCENT_BLUE_LIGHT,
    ACCENT_SKY, BG_HEADER, BG_HOVER, BG_PANEL, BG_SELECTED, BORDER_DEFAULT, BORDER_HOVER,
    DANGER_RED, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::tray::reveal_in_explorer;
use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Id, Key,
    Layout, Margin, Modal, Modifiers, Pos2, Rect, RichText, Sense, Shadow, Stroke, StrokeKind, Ui,
    Vec2,
};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialogLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone)]
pub enum AppDialog {
    Alert {
        level: DialogLevel,
        title: String,
        message: String,
    },
    ExportSuccess {
        path: PathBuf,
        count: usize,
    },
    SaveProjectModePicker,
    ProjectSaveSuccess(SaveProjectSummary),
    MissingProjectFiles {
        source_path: PathBuf,
        loaded_count: usize,
        total_count: usize,
        missing: Vec<MissingProjectEntry>,
        copied_feedback: bool,
    },
    ConfirmCloseWhileProcessing,
    ConfirmOverwrite {
        save: PendingSave,
        existing_path: PathBuf,
    },
}

fn modal_card_frame() -> Frame {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_DEFAULT))
        .corner_radius(CornerRadius::same(12))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(150),
        })
        .inner_margin(Margin::same(22))
}

pub fn render_app_dialog(app: &mut DocxApp, ctx: &Context) {
    let Some(dialog) = app.active_dialog.clone() else {
        return;
    };

    let enter_pressed = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let mut dismiss = false;
    let mut open_explorer_target: Option<PathBuf> = None;
    let mut confirm_abort_and_close = false;
    let mut confirm_overwrite: Option<PendingSave> = None;
    let mut proceed_save_mode: Option<ProjectSaveMode> = None;
    let mut reload_project_target: Option<PathBuf> = None;
    let mut mark_copied_feedback = false;

    let modal_resp = Modal::new(Id::unique("app_system_dialog_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x11, 0x20, 205))
        .frame(modal_card_frame())
        .show(ctx, |ui| match &dialog {
            AppDialog::Alert {
                level,
                title,
                message,
            } => {
                let max_w = 430.0f32.min(ctx.content_rect().width() - 48.0).max(260.0);
                ui.set_width(max_w);

                let (icon, accent) = match level {
                    DialogLevel::Info => ("💡", ACCENT_SKY),
                    DialogLevel::Success => ("✨", Color32::from_rgb(0x34, 0xD3, 0x99)),
                    DialogLevel::Warning => ("⚠", Color32::from_rgb(0xFB, 0xBF, 0x24)),
                    DialogLevel::Error => ("❌", DANGER_RED),
                };

                ui.label(
                    RichText::new(format!("{} {}", icon, title))
                        .size(16.0)
                        .strong()
                        .color(accent),
                );
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(RichText::new(message).size(13.0).color(TEXT_PRIMARY));
                ui.add_space(18.0);

                if primary_button(
                    ui,
                    "btn_dialog_alert_ok",
                    "OK",
                    Vec2::new(ui.available_width(), 36.0),
                    true,
                )
                .clicked()
                    || enter_pressed
                {
                    dismiss = true;
                }
            }
            AppDialog::ExportSuccess { path, count } => {
                let max_w = 450.0f32.min(ctx.content_rect().width() - 48.0).max(260.0);
                ui.set_width(max_w);

                ui.label(
                    RichText::new("✨ Dokumen Word Berhasil Dibuat!")
                        .size(16.0)
                        .strong()
                        .color(Color32::from_rgb(0x34, 0xD3, 0x99)),
                );
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);

                ui.label(
                    RichText::new(format!(
                        "Berhasil mengekspor {} gambar ke file dokumen Word:",
                        count
                    ))
                    .size(13.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);

                Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(path.to_string_lossy())
                                .size(12.0)
                                .color(ACCENT_SKY),
                        );
                    });

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    let half_w = ((ui.available_width() - 8.0) * 0.5).max(100.0);
                    if primary_button(
                        ui,
                        "btn_export_open_folder",
                        "📂 Buka Folder Tujuan",
                        Vec2::new(half_w + 18.0, 36.0),
                        true,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        open_explorer_target = Some(path.clone());
                        dismiss = true;
                    }

                    if secondary_button(
                        ui,
                        "btn_export_close_modal",
                        "Tutup",
                        Vec2::new((half_w - 18.0).max(80.0), 36.0),
                        true,
                        None,
                    )
                    .clicked()
                    {
                        dismiss = true;
                    }
                });
            }
            AppDialog::SaveProjectModePicker => {
                let max_w = 510.0f32.min(ctx.content_rect().width() - 48.0).max(300.0);
                ui.set_width(max_w);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("💾 Simpan Proyek Dokumentasi")
                            .size(16.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary_button(
                            ui,
                            "btn_close_save_picker_x",
                            "✕",
                            Vec2::new(28.0, 28.0),
                            true,
                            None,
                        )
                        .clicked()
                        {
                            dismiss = true;
                        }
                    });
                });

                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Pilih metode penyimpanan untuk {} gambar beserta urutan & pengaturan dokumen:",
                        app.images.len()
                    ))
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
                ui.add_space(10.0);

                let options = [
                    (
                        ProjectSaveMode::Lightweight,
                        "save_opt_light",
                        "⚡ 1. Ringan — Hanya Urutan & Path Gambar (.adgl)",
                        "Ukuran sangat kecil (~KB). Menyimpan urutan posisi gambar, pengaturan dokumen, dan path asli tanpa menyalin file gambar.",
                    ),
                    (
                        ProjectSaveMode::FullFolder,
                        "save_opt_folder",
                        "📁 2. Lengkap — 1 Folder Khusus (Config + Copy Gambar)",
                        "Menyatukan file konfigurasi custom (proyek.adgc) beserta salinan utuh seluruh file gambar ke dalam 1 folder khusus.",
                    ),
                    (
                        ProjectSaveMode::FullCompressed,
                        "save_opt_compressed",
                        "🗜 3. Lengkap + Compress — Arsip Custom Terkompresi (.adgp)",
                        "Menyimpan konfigurasi dan gambar dalam arsip .adgp dengan dimensi piksel asli tetap, tetapi kompresi JPEG dapat mengurangi kualitas gambar.",
                    ),
                ];

                for (mode, salt, title, desc) in options {
                    let selected = app.selected_save_mode == mode;
                    if save_mode_option_card(ui, salt, title, desc, selected) {
                        app.selected_save_mode = mode;
                    }
                    ui.add_space(8.0);
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let total_w = ui.available_width();
                    let cancel_w = 105.0;
                    let save_w = (total_w - cancel_w - 8.0).max(150.0);

                    if primary_button(
                        ui,
                        "btn_confirm_save_mode",
                        "💾 Pilih Lokasi & Simpan",
                        Vec2::new(save_w, 38.0),
                        true,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        proceed_save_mode = Some(app.selected_save_mode);
                        dismiss = true;
                    }

                    if secondary_button(
                        ui,
                        "btn_cancel_save_mode",
                        "Batal",
                        Vec2::new(cancel_w, 38.0),
                        true,
                        None,
                    )
                    .clicked()
                    {
                        dismiss = true;
                    }
                });
            }
            AppDialog::ProjectSaveSuccess(summary) => {
                let max_w = 475.0f32.min(ctx.content_rect().width() - 48.0).max(280.0);
                ui.set_width(max_w);

                ui.label(
                    RichText::new("✨ Proyek Berhasil Disimpan!")
                        .size(16.0)
                        .strong()
                        .color(Color32::from_rgb(0x34, 0xD3, 0x99)),
                );
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);

                let stats = format_compression_report(summary);
                Frame::new()
                    .fill(Color32::from_rgb(0x17, 0x25, 0x54))
                    .stroke(Stroke::new(1.0, ACCENT_BLUE_LIGHT))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(stats)
                                .size(12.5)
                                .strong()
                                .color(Color32::WHITE),
                        );
                    });

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Lokasi penyimpanan proyek:")
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(4.0);

                Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(summary.target_path.to_string_lossy())
                                .size(12.0)
                                .color(ACCENT_SKY),
                        );
                    });

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    let half_w = ((ui.available_width() - 8.0) * 0.5).max(100.0);
                    if primary_button(
                        ui,
                        "btn_proj_save_open_explorer",
                        "📂 Buka Lokasi Proyek",
                        Vec2::new(half_w + 18.0, 36.0),
                        true,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        open_explorer_target = Some(summary.target_path.clone());
                        dismiss = true;
                    }

                    if secondary_button(
                        ui,
                        "btn_proj_save_close",
                        "Tutup",
                        Vec2::new((half_w - 18.0).max(80.0), 36.0),
                        true,
                        None,
                    )
                    .clicked()
                    {
                        dismiss = true;
                    }
                });
            }
            AppDialog::MissingProjectFiles {
                source_path,
                loaded_count,
                total_count,
                missing,
                copied_feedback,
            } => {
                let screen = ctx.content_rect();
                let max_w = 560.0f32.min(screen.width() - 48.0).max(300.0);
                let list_max_h = (screen.height() - 290.0).clamp(130.0, 270.0);
                ui.set_width(max_w);

                ui.label(
                    RichText::new(format!(
                        "⚠ {} dari {} Gambar Tidak Ditemukan",
                        missing.len(),
                        total_count
                    ))
                    .size(16.0)
                    .strong()
                    .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                );
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(8.0);

                ui.label(
                    RichText::new(format!(
                        "{} gambar yang ditemukan telah dimuat sesuai urutan. Salin manual file gambar yang hilang ke lokasi (path) di bawah ini, lalu klik 'Muat Ulang Proyek' agar terload lengkap:",
                        loaded_count
                    ))
                    .size(12.5)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(10.0);

                Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("missing_paths_scroll")
                            .max_height(list_max_h)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for (i, item) in missing.iter().enumerate() {
                                    if i > 0 {
                                        ui.add_space(4.0);
                                        ui.separator();
                                        ui.add_space(4.0);
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "Urutan #{} — {}",
                                            item.order_number, item.file_name
                                        ))
                                        .size(12.0)
                                        .strong()
                                        .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                                    );
                                    ui.label(
                                        RichText::new(&item.expected_path)
                                            .size(11.5)
                                            .monospace()
                                            .color(ACCENT_SKY),
                                    );
                                }
                            });
                    });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if primary_button(
                        ui,
                        "btn_missing_reload_proj",
                        "🔄 Muat Ulang Proyek",
                        Vec2::new(186.0, 36.0),
                        true,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        reload_project_target = Some(source_path.clone());
                        dismiss = true;
                    }

                    let copy_label = if *copied_feedback {
                        "✓ Path Tersalin!"
                    } else {
                        "📋 Salin Semua Path"
                    };
                    if secondary_button(
                        ui,
                        "btn_missing_copy_paths",
                        copy_label,
                        Vec2::new(155.0, 36.0),
                        true,
                        if *copied_feedback {
                            Some(Color32::from_rgb(0x34, 0xD3, 0x99))
                        } else {
                            None
                        },
                    )
                    .clicked()
                    {
                        let text = missing
                            .iter()
                            .map(|m| format!("[Urutan #{}] {}", m.order_number, m.expected_path))
                            .collect::<Vec<_>>()
                            .join("\r\n");
                        ctx.copy_text(text);
                        mark_copied_feedback = true;
                    }

                    let rem = ui.available_width().max(76.0);
                    if secondary_button(
                        ui,
                        "btn_missing_close",
                        "Tutup",
                        Vec2::new(rem, 36.0),
                        true,
                        None,
                    )
                    .clicked()
                    {
                        dismiss = true;
                    }
                });
            }
            AppDialog::ConfirmOverwrite {
                save,
                existing_path,
            } => {
                let max_w = 475.0f32.min(ctx.content_rect().width() - 48.0).max(280.0);
                ui.set_width(max_w);
                ui.label(
                    RichText::new("⚠ File Sudah Ada")
                        .size(16.0)
                        .strong()
                        .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                );
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "Lokasi berikut sudah berisi file atau folder proyek. Melanjutkan akan menggantinya:",
                    )
                    .size(13.0)
                    .color(TEXT_PRIMARY),
                );
                ui.add_space(8.0);
                Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(existing_path.to_string_lossy())
                                .size(12.0)
                                .color(ACCENT_SKY),
                        );
                    });
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "Pilih Batal untuk mempertahankan yang sudah ada, lalu gunakan nama atau lokasi lain.",
                    )
                    .size(12.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let half_w = ((ui.available_width() - 8.0) * 0.5).max(110.0);
                    if secondary_button(
                        ui,
                        "btn_overwrite_cancel",
                        "Batal",
                        Vec2::new(half_w, 36.0),
                        true,
                        None,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        dismiss = true;
                    }
                    if primary_button(
                        ui,
                        "btn_overwrite_replace",
                        "Ganti",
                        Vec2::new(half_w, 36.0),
                        true,
                    )
                    .clicked()
                    {
                        confirm_overwrite = Some(save.clone());
                        dismiss = true;
                    }
                });
            }
            AppDialog::ConfirmCloseWhileProcessing => {
                let max_w = 435.0f32.min(ctx.content_rect().width() - 48.0).max(260.0);
                ui.set_width(max_w);

                ui.label(
                    RichText::new("⚠ Proses Sedang Berjalan")
                        .size(16.0)
                        .strong()
                        .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                );
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "Proses ekspor / penyimpanan proyek sedang berlangsung.\n\nApakah Anda yakin ingin membatalkan proses dan menutup aplikasi?",
                    )
                    .size(13.0)
                    .color(TEXT_PRIMARY),
                );
                ui.add_space(18.0);

                ui.horizontal(|ui| {
                    let half_w = ((ui.available_width() - 8.0) * 0.5).max(110.0);
                    if primary_button(
                        ui,
                        "btn_confirm_continue_proc",
                        "Lanjutkan Proses",
                        Vec2::new(half_w, 36.0),
                        true,
                    )
                    .clicked()
                        || enter_pressed
                    {
                        dismiss = true;
                    }

                    if secondary_button(
                        ui,
                        "btn_confirm_abort_close",
                        "⛔ Batalkan & Tutup",
                        Vec2::new(half_w, 36.0),
                        true,
                        Some(DANGER_RED),
                    )
                    .clicked()
                    {
                        confirm_abort_and_close = true;
                    }
                });
            }
        });

    if confirm_abort_and_close {
        app.cancel_and_close(ctx);
        return;
    }

    if mark_copied_feedback {
        if let Some(AppDialog::MissingProjectFiles {
            ref mut copied_feedback,
            ..
        }) = app.active_dialog
        {
            *copied_feedback = true;
        }
    }

    if let Some(target) = open_explorer_target {
        reveal_in_explorer(&target);
    }

    let should_close = modal_resp.should_close();
    if dismiss || should_close {
        app.active_dialog = None;
    }

    if let Some(save) = confirm_overwrite {
        app.confirm_overwrite(save, ctx);
    } else if let Some(mode) = proceed_save_mode {
        app.prompt_save_project_destination(mode, ctx);
    } else if let Some(proj_path) = reload_project_target {
        app.start_load_project(proj_path, ctx);
    }
}

fn save_mode_option_card(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    desc: &str,
    selected: bool,
) -> bool {
    let avail_w = ui.available_width();
    let card_id = ui.make_persistent_id(id_salt);

    let bg = if selected { BG_SELECTED } else { BG_HEADER };
    let border = if selected {
        Stroke::new(2.0, ACCENT_BLUE_BRIGHT)
    } else {
        Stroke::new(1.0, BORDER_DEFAULT)
    };

    let frame_resp = Frame::new()
        .fill(bg)
        .stroke(border)
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width((avail_w - 30.0).max(180.0));
            ui.horizontal(|ui| {
                // Custom crisp radio indicator circle
                let (radio_rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
                let center = radio_rect.center();
                if selected {
                    ui.painter().circle_filled(center, 8.0, ACCENT_BLUE);
                    ui.painter()
                        .circle_stroke(center, 8.0, Stroke::new(1.5, ACCENT_BLUE_BRIGHT));
                    ui.painter().circle_filled(center, 3.5, Color32::WHITE);
                } else {
                    ui.painter()
                        .circle_stroke(center, 7.5, Stroke::new(1.5, TEXT_MUTED));
                }

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(RichText::new(title).size(13.0).strong().color(if selected {
                        Color32::WHITE
                    } else {
                        TEXT_PRIMARY
                    }));
                    ui.label(RichText::new(desc).size(11.5).color(TEXT_SECONDARY));
                });
            });
        });

    let interact = ui.interact(frame_resp.response.rect, card_id, Sense::click());
    if interact.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if !selected {
            ui.painter().rect_stroke(
                frame_resp.response.rect,
                CornerRadius::same(9),
                Stroke::new(1.5, ACCENT_BLUE_LIGHT),
                StrokeKind::Inside,
            );
            ui.painter().rect_filled(
                frame_resp.response.rect,
                CornerRadius::same(9),
                Color32::from_rgba_unmultiplied(BG_HOVER.r(), BG_HOVER.g(), BG_HOVER.b(), 40),
            );
        }
    }

    interact.clicked()
}

pub fn render_preview_modal(app: &mut DocxApp, ctx: &Context) {
    let Some(target_id) = app.preview_modal_id else {
        return;
    };
    let Some(idx) = app.images.iter().position(|i| i.id == target_id) else {
        app.close_preview_modal();
        return;
    };

    let screen = ctx.content_rect();
    let total_images = app.images.len();
    let can_step = total_images > 1;
    let title = app.images[idx].file_name.clone();
    let loading_suffix = if app.preview_full_tex.is_none() && app.is_preview_loading {
        " • Memuat resolusi penuh…"
    } else {
        ""
    };
    let info_text = format!(
        "Gambar {} dari {} • {}×{} • {}{}",
        idx + 1,
        total_images,
        app.images[idx].original_width,
        app.images[idx].original_height,
        app.images[idx].file_size_text,
        loading_suffix
    );
    let tex_opt = app
        .preview_full_tex
        .clone()
        .or_else(|| app.images[idx].thumbnail.clone());

    let mut do_close = false;
    let mut step_dir: Option<isize> = None;

    let modal_resp = Modal::new(Id::unique("fullscreen_preview_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 242))
        .frame(Frame::NONE.inner_margin(Margin::same(24)))
        .show(ctx, |ui| {
            let content_size = Vec2::new(
                (screen.width() - 48.0).max(240.0),
                (screen.height() - 48.0).max(200.0),
            );
            ui.set_min_size(content_size);
            ui.set_max_size(content_size);

            let mut interacted_control = false;

            // Top Header Bar
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("🔍 {}", title))
                        .size(16.0)
                        .strong()
                        .color(Color32::WHITE),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close_resp = secondary_button(
                        ui,
                        "modal_preview_close",
                        "✕ Tutup (Esc)",
                        Vec2::new(114.0, 32.0),
                        true,
                        Some(Color32::WHITE),
                    );
                    if close_resp.hovered()
                        || close_resp.clicked()
                        || close_resp.is_pointer_button_down_on()
                    {
                        interacted_control = true;
                    }
                    if close_resp.clicked() {
                        do_close = true;
                    }
                });
            });

            ui.add_space(12.0);

            // Middle Area (Prev Button | Full Image | Next Button)
            let mid_h = (ui.available_height() - 52.0).max(120.0);
            let mid_w = ui.available_width();
            let (mid_rect, mid_bg_resp) =
                ui.allocate_exact_size(Vec2::new(mid_w, mid_h), Sense::click());

            let prev_rect = Rect::from_center_size(
                Pos2::new(mid_rect.left() + 26.0, mid_rect.center().y),
                Vec2::new(48.0, 64.0),
            );
            let next_rect = Rect::from_center_size(
                Pos2::new(mid_rect.right() - 26.0, mid_rect.center().y),
                Vec2::new(48.0, 64.0),
            );
            let img_bounds = Rect::from_min_max(
                Pos2::new(prev_rect.right() + 16.0, mid_rect.top()),
                Pos2::new(next_rect.left() - 16.0, mid_rect.bottom()),
            );

            if let Some(tex) = tex_opt {
                let ts = tex.resolution_vec2();
                if ts.x > 0.0 && ts.y > 0.0 {
                    let scale = (img_bounds.width() / ts.x).min(img_bounds.height() / ts.y);
                    let fitted = Vec2::new(ts.x * scale, ts.y * scale);
                    let draw_img_rect = Rect::from_center_size(img_bounds.center(), fitted);
                    let img_resp = ui.interact(
                        draw_img_rect,
                        Id::unique("modal_full_image_hit"),
                        Sense::click(),
                    );
                    if img_resp.hovered()
                        || img_resp.clicked()
                        || img_resp.is_pointer_button_down_on()
                    {
                        interacted_control = true;
                    }
                    ui.painter().image(
                        tex.id(),
                        draw_img_rect,
                        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            }

            // Prev & Next Navigation Buttons
            for (btn_id, rect, symbol, dir, tip) in [
                (
                    "modal_prev_btn",
                    prev_rect,
                    "◀",
                    -1isize,
                    "Gambar Sebelumnya (←)",
                ),
                (
                    "modal_next_btn",
                    next_rect,
                    "▶",
                    1isize,
                    "Gambar Selanjutnya (→)",
                ),
            ] {
                let sense = if can_step {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let resp = ui.interact(rect, Id::unique(btn_id), sense);
                if resp.hovered() || resp.clicked() || resp.is_pointer_button_down_on() {
                    interacted_control = true;
                }
                let bg = if !can_step {
                    Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 55)
                } else if resp.hovered() {
                    Color32::from_rgba_unmultiplied(0x25, 0x63, 0xEB, 210)
                } else {
                    Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 115)
                };
                let stroke_col = if !can_step {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 45)
                } else if resp.hovered() {
                    Color32::WHITE
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 110)
                };
                let fg_col = if can_step {
                    Color32::WHITE
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 90)
                };
                ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, stroke_col),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    symbol,
                    FontId::new(20.0, FontFamily::Proportional),
                    fg_col,
                );
                if can_step && resp.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                let resp = resp.on_hover_text(tip);
                if can_step && resp.clicked() {
                    step_dir = Some(dir);
                }
            }

            ui.add_space(10.0);

            // Bottom Info Pill
            ui.vertical_centered(|ui| {
                let pill = Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 210))
                    .stroke(Stroke::new(1.0, BORDER_HOVER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(info_text)
                                .size(13.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                if pill.response.hovered() || pill.response.clicked() {
                    interacted_control = true;
                }
            });

            if mid_bg_resp.clicked() && !interacted_control {
                do_close = true;
            }
        });

    if do_close || modal_resp.should_close() {
        app.close_preview_modal();
    } else if let Some(d) = step_dir {
        app.step_preview_modal(d, ctx);
    }
}

pub fn render_shortcuts_modal(app: &mut DocxApp, ctx: &Context) {
    if !app.is_shortcuts_open {
        return;
    }

    let screen = ctx.content_rect();
    let dialog_w = 470.0f32.min(screen.width() - 48.0).max(280.0);
    let max_scroll_h = (screen.height() - 190.0).clamp(150.0, 390.0);
    let mut should_close = false;

    let modal_resp = Modal::new(Id::unique("shortcuts_help_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 208))
        .frame(modal_card_frame())
        .show(ctx, |ui| {
            ui.set_width(dialog_w);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("⌨ Pintasan Keyboard (Shortcuts)")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary_button(
                        ui,
                        "btn_close_shortcuts_x",
                        "✕",
                        Vec2::new(28.0, 28.0),
                        true,
                        None,
                    )
                    .clicked()
                    {
                        should_close = true;
                    }
                });
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            let blue = Color32::from_rgb(0x60, 0xA5, 0xFA);
            let emerald = Color32::from_rgb(0x34, 0xD3, 0x99);
            let purple = Color32::from_rgb(0xA7, 0x8B, 0xFA);
            let red = Color32::from_rgb(0xF8, 0x71, 0x71);
            let sky = Color32::from_rgb(0x38, 0xBD, 0xF8);
            let muted = TEXT_MUTED;
            let amber = Color32::from_rgb(0xFB, 0xBF, 0x24);

            egui::ScrollArea::vertical()
                .id_salt("shortcuts_modal_scroll")
                .max_height(max_scroll_h)
                .show(ui, |ui| {
                    shortcut_row(ui, "Ctrl + O", "Tambah File Gambar", blue);
                    shortcut_row(ui, "Ctrl + F", "Tambah Folder Gambar", blue);
                    shortcut_row(ui, "Ctrl + Shift + S", "Simpan Proyek (3 Mode)", emerald);
                    shortcut_row(
                        ui,
                        "Ctrl + L",
                        "Muat Proyek (.adgp / .adgl / Folder)",
                        emerald,
                    );
                    shortcut_row(ui, "Ctrl + S", "Buat Dokumen Word (.docx)", blue);
                    shortcut_row(ui, "Ctrl + B", "Pilih Lokasi Simpan (.docx)", blue);

                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);

                    shortcut_row(ui, "Ctrl + A", "Pilih Semua Gambar", purple);
                    shortcut_row(ui, "Ctrl + Z", "Batal Tindakan (Undo)", purple);
                    shortcut_row(ui, "Ctrl + Y", "Ulangi Tindakan (Redo)", purple);
                    shortcut_row(ui, "Delete", "Hapus Gambar Terpilih", red);
                    shortcut_row(ui, "Ctrl + Delete", "Kosongkan Semua Gambar", red);
                    shortcut_row(ui, "Alt + ↑ / ↓", "Pindahkan Gambar Naik / Turun", sky);

                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);

                    shortcut_row(
                        ui,
                        "Klik Gambar",
                        "Pilih Gambar (Ctrl/Shift Multi-Pilih)",
                        emerald,
                    );
                    shortcut_row(ui, "Klik Ikon 🔍", "Pratinjau Zoom Resolusi Penuh", emerald);
                    shortcut_row(ui, "Esc", "Tutup Pratinjau / Dialog Modal", muted);
                    shortcut_row(ui, "← / →", "Navigasi Gambar Sebelum / Sesudah", emerald);

                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);

                    shortcut_row(
                        ui,
                        "Ctrl + Scroll",
                        "Zoom Grid (1 s/d 6 Gambar/Baris)",
                        amber,
                    );
                    shortcut_row(
                        ui,
                        "Ctrl + [ + / - ]",
                        "Perbesar / Perkecil Ukuran Grid",
                        amber,
                    );
                    shortcut_row(ui, "Ctrl + 1 .. 6", "Atur 1 s/d 6 Kolom per Baris", amber);
                });

            ui.add_space(12.0);
            if primary_button(
                ui,
                "btn_close_shortcuts_bottom",
                "Tutup",
                Vec2::new(ui.available_width(), 36.0),
                true,
            )
            .clicked()
            {
                should_close = true;
            }
        });

    if should_close || modal_resp.should_close() {
        app.is_shortcuts_open = false;
    }
}

fn shortcut_row(ui: &mut egui::Ui, key_label: &str, desc: &str, key_color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [135.0, 20.0],
            egui::Label::new(
                RichText::new(key_label)
                    .size(12.0)
                    .strong()
                    .color(key_color),
            ),
        );
        ui.label(RichText::new(desc).size(12.0).color(TEXT_SECONDARY));
    });
}
