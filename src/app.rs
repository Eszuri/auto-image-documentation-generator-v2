use crate::docx::{generate_docx, DimensionMode, DocxError, DocxParams, LayoutMode, MarginMode};
use crate::grid_view::{render_image_grid, GridAction, GridDragState};
use crate::image_item::{
    canonical_dedup_key, collect_image_paths, load_full_preview_image, spawn_thumbnail_jobs,
    ImageItem, SeparatorState, FILTER_EXTENSIONS,
};
use crate::modals::{
    render_app_dialog, render_preview_modal, render_shortcuts_modal, AppDialog, DialogLevel,
};
use crate::project::{
    detect_project_target, format_compression_report, load_project, project_cache_root,
    project_save_target, save_project, unix_ms_to_system_time, LoadedProjectData, ProjectError,
    ProjectSaveMode, ProjectSettingsSnapshot, SaveProjectSummary, EXT_COMPRESSED,
    EXT_FOLDER_CONFIG, EXT_LIGHTWEIGHT, FOLDER_CONFIG_FILENAME,
};
use crate::registry;
use crate::session::{
    build_live_snapshot, cleanup_registered_temp_docx, clear_session_snapshot,
    is_os_shutdown_requested, load_session_snapshot, save_session_snapshot, SessionSnapshot,
};
use crate::settings::{default_documents_dir, load_settings, save_settings, UserSettings};
use crate::theme::{
    apply_dark_slate_theme, panel_card_frame, primary_button, secondary_button, ACCENT_BLUE_LIGHT,
    ACCENT_SKY, BG_HEADER, BG_WINDOW, BORDER_DEFAULT, BORDER_SUBTLE, DANGER_RED, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};
use egui::containers::scroll_area::{DragScroll, ScrollSource};
use egui::{
    Align, Color32, ColorImage, CornerRadius, DragValue, FontFamily, FontId, Key, Layout, Margin,
    Modifiers, Popup, Response, RichText, SliderClamping, Stroke, TextureHandle, TextureOptions,
    Ui, Vec2, ViewportCommand,
};
use rfd::FileDialog;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_UNDO_STEPS: usize = 50;
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(260);

enum FileDialogOutcome {
    AddFiles(Vec<PathBuf>),
    AddFolder(PathBuf),
    SaveOutput(PathBuf),
    SaveProject {
        mode: ProjectSaveMode,
        path: PathBuf,
    },
    LoadProject(PathBuf),
    Cancelled,
}

#[derive(Clone)]
struct EditSnapshot {
    images: Vec<ImageItem>,
    separators: SeparatorState,
}

#[derive(Clone)]
pub enum PendingSave {
    Docx(PathBuf),
    Project {
        mode: ProjectSaveMode,
        path: PathBuf,
    },
}

pub struct DocxApp {
    pub images: Vec<ImageItem>,
    next_id: u64,
    pub last_selected_id: Option<u64>,
    separators: SeparatorState,

    undo_stack: VecDeque<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    thumbnail_cache: HashMap<u64, TextureHandle>,

    thumb_tx: Sender<(u64, ColorImage)>,
    thumb_rx: Receiver<(u64, ColorImage)>,

    preview_tx: Sender<(u64, Option<ColorImage>)>,
    preview_rx: Receiver<(u64, Option<ColorImage>)>,

    file_dialog_rx: Option<Receiver<FileDialogOutcome>>,

    // Settings (`dimension_cm` is canonical physical size in cm to prevent unit-conversion drift)
    pub selected_dimension_mode_index: usize, // 0 = Lebar, 1 = Tinggi
    pub dimension_cm: f64,
    pub selected_unit_index: usize,   // 0 = cm, 1 = inci (")
    pub selected_layout_index: usize, // 0..=2
    pub selected_margin_index: usize, // 0..=4
    pub output_path: String,
    output_path_customized: bool,
    pub preview_columns: usize, // 1..=6

    pub is_context_menu_registered: bool,
    pub status_text: String,

    // Async background processing state (DOCX generation & Project Save/Load)
    pub is_processing: bool,
    progress_pct: Arc<AtomicU8>,
    pub cancel_flag: Arc<AtomicBool>,
    gen_rx: Option<Receiver<Result<(PathBuf, usize), DocxError>>>,
    project_save_rx: Option<Receiver<Result<SaveProjectSummary, ProjectError>>>,
    project_load_rx: Option<Receiver<Result<LoadedProjectData, ProjectError>>>,
    pub selected_save_mode: ProjectSaveMode,

    // Modals, Input, Recovery & Drag state
    pub active_dialog: Option<AppDialog>,
    pub preview_modal_id: Option<u64>,
    pub preview_full_tex: Option<TextureHandle>,
    pub is_preview_loading: bool,
    pub is_shortcuts_open: bool,
    pub grid_drag: GridDragState,
    zoom_scroll_accum: f32,
    has_unexported_work: bool,
    recoverable_session: Option<SessionSnapshot>,
    pub allow_immediate_close: bool,
    close_after_processing: bool,

    // Debounced disk persistence timestamps
    settings_dirty_at: Option<Instant>,
    session_dirty_at: Option<Instant>,
}

impl DocxApp {
    pub fn new(cc: &eframe::CreationContext<'_>, startup_project: Option<PathBuf>) -> Self {
        apply_dark_slate_theme(&cc.egui_ctx);

        let settings = load_settings();
        let (thumb_tx, thumb_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();

        let initial_cm = if settings.use_inches {
            (settings.image_dimension_value * 2.54).clamp(0.5, 20.32)
        } else {
            settings.image_dimension_value.clamp(0.5, 20.32)
        };

        let mut app = Self {
            images: Vec::new(),
            next_id: 1,
            last_selected_id: None,
            separators: SeparatorState::default(),
            undo_stack: VecDeque::with_capacity(MAX_UNDO_STEPS),
            redo_stack: Vec::new(),
            thumbnail_cache: HashMap::new(),
            thumb_tx,
            thumb_rx,
            preview_tx,
            preview_rx,
            file_dialog_rx: None,
            selected_dimension_mode_index: settings.selected_dimension_mode_index,
            dimension_cm: initial_cm,
            selected_unit_index: if settings.use_inches { 1 } else { 0 },
            selected_layout_index: settings.selected_layout_index,
            selected_margin_index: settings.selected_margin_index,
            output_path: settings.output_path,
            output_path_customized: false,
            preview_columns: settings.preview_columns.clamp(1, 6),
            is_context_menu_registered: registry::is_registered(),
            status_text: "Siap memasukkan file gambar.".to_string(),
            is_processing: false,
            progress_pct: Arc::new(AtomicU8::new(0)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            gen_rx: None,
            project_save_rx: None,
            project_load_rx: None,
            selected_save_mode: ProjectSaveMode::Lightweight,
            active_dialog: None,
            preview_modal_id: None,
            preview_full_tex: None,
            is_preview_loading: false,
            is_shortcuts_open: false,
            grid_drag: GridDragState::default(),
            zoom_scroll_accum: 0.0,
            has_unexported_work: false,
            recoverable_session: None,
            allow_immediate_close: false,
            close_after_processing: false,
            settings_dirty_at: None,
            session_dirty_at: None,
        };

        if let Some(proj_path) = startup_project {
            app.start_load_project(proj_path, &cc.egui_ctx);
        } else {
            app.check_previous_session_on_startup(&cc.egui_ctx);
        }
        app
    }

    fn check_previous_session_on_startup(&mut self, ctx: &egui::Context) {
        let Some(snap) = load_session_snapshot() else {
            return;
        };

        if !snap.image_paths.iter().any(|p| {
            let path = Path::new(p);
            crate::image_item::is_supported_image(path) && path.is_file()
        }) {
            clear_session_snapshot();
            return;
        }

        if snap.unclean_exit {
            let count = self.restore_from_snapshot(&snap, ctx, false);
            if count > 0 {
                self.status_text = format!(
                    "🔄 Sesi dipulihkan otomatis ({} gambar) setelah aplikasi tertutup tiba-tiba.",
                    count
                );
            }
        } else if snap.has_unexported_work {
            self.recoverable_session = Some(snap);
        } else {
            clear_session_snapshot();
        }
    }

    pub fn restore_from_snapshot(
        &mut self,
        snap: &SessionSnapshot,
        ctx: &egui::Context,
        record_undo: bool,
    ) -> usize {
        if self.is_processing {
            return 0;
        }
        let previous = self.edit_snapshot();
        let selected_keys: HashSet<String> = snap
            .selected_paths
            .iter()
            .map(|s| canonical_dedup_key(Path::new(s)))
            .collect();

        let cache_root = project_cache_root();
        let mut restored = Vec::with_capacity(snap.image_paths.len());
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();
        let mut restored_indices = Vec::new();

        for (index, raw) in snap.image_paths.iter().enumerate() {
            let path = PathBuf::from(raw);
            if !path.is_file() || !crate::image_item::is_supported_image(&path) {
                continue;
            }
            let key = canonical_dedup_key(&path);
            if !seen.insert(key.clone()) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            if let Some(mut item) = ImageItem::from_path_fast(id, path.clone()) {
                if is_bundled_project_image_path(&path, &cache_root) {
                    item.file_name = strip_order_prefix(&item.file_name).to_owned();
                }
                item.is_selected = selected_keys.contains(&key);
                jobs.push((id, path));
                restored.push(item);
                restored_indices.push(index);
            }
        }

        if restored.is_empty() {
            clear_session_snapshot();
            return 0;
        }

        if record_undo {
            if self.undo_stack.len() >= MAX_UNDO_STEPS {
                self.undo_stack.pop_front();
            }
            self.undo_stack.push_back(previous);
            self.redo_stack.clear();
        }

        let restored_count = restored.len();
        self.images = restored;
        self.separators = SeparatorState::from_saved(
            &snap.image_separators,
            &restored_indices,
            snap.image_paths.len(),
        );
        self.grid_drag.reset();
        self.last_selected_id = self.images.iter().find(|i| i.is_selected).map(|i| i.id);
        if !snap.output_path.trim().is_empty() {
            self.output_path = snap.output_path.clone();
            self.output_path_customized = snap.output_path_customized;
        }
        self.has_unexported_work = true;
        self.recoverable_session = None;

        spawn_thumbnail_jobs(jobs, self.thumb_tx.clone(), ctx.clone());
        self.persist_live_session();
        restored_count
    }

    pub fn persist_live_session(&mut self) {
        self.session_dirty_at = None;
        if self.images.is_empty() {
            if self.recoverable_session.is_none() {
                clear_session_snapshot();
            }
            return;
        }
        let snap = build_live_snapshot(
            &self.images,
            self.has_unexported_work,
            &self.output_path,
            self.output_path_customized,
            &self.separators,
        );
        save_session_snapshot(&snap);
    }

    pub fn persist_settings(&mut self) {
        self.settings_dirty_at = None;
        let use_inches = self.selected_unit_index == 1;
        let stored_val = if use_inches {
            ((self.dimension_cm / 2.54) * 1_000_000.0).round() / 1_000_000.0
        } else {
            (self.dimension_cm * 1_000_000.0).round() / 1_000_000.0
        };
        let s = UserSettings {
            image_dimension_value: stored_val,
            selected_dimension_mode_index: self.selected_dimension_mode_index,
            use_inches,
            selected_layout_index: self.selected_layout_index,
            selected_margin_index: self.selected_margin_index,
            output_path: self.output_path.clone(),
            preview_columns: self.preview_columns,
        };
        save_settings(&s);
    }

    fn schedule_settings_save(&mut self) {
        self.settings_dirty_at = Some(Instant::now());
    }

    fn schedule_session_save(&mut self) {
        self.session_dirty_at = Some(Instant::now());
    }

    fn flush_pending_persistence(&mut self, ctx: &egui::Context, force: bool) {
        let now = Instant::now();
        if let Some(t) = self.settings_dirty_at {
            if force || now.saturating_duration_since(t) >= PERSIST_DEBOUNCE {
                self.persist_settings();
            } else {
                ctx.request_repaint_after(PERSIST_DEBOUNCE);
            }
        }
        if let Some(t) = self.session_dirty_at {
            if force || now.saturating_duration_since(t) >= PERSIST_DEBOUNCE {
                self.persist_live_session();
            } else {
                ctx.request_repaint_after(PERSIST_DEBOUNCE);
            }
        }
    }

    fn current_project_settings_snapshot(&self) -> ProjectSettingsSnapshot {
        ProjectSettingsSnapshot {
            selected_dimension_mode_index: self.selected_dimension_mode_index,
            dimension_cm: self.dimension_cm,
            selected_unit_index: self.selected_unit_index,
            selected_layout_index: self.selected_layout_index,
            selected_margin_index: self.selected_margin_index,
            preview_columns: self.preview_columns,
            output_path: self.output_path.clone(),
            output_path_customized: self.output_path_customized,
            image_separators: self.separators.snapshot(),
        }
    }

    fn preferred_project_directory(&self) -> PathBuf {
        Path::new(&self.output_path)
            .parent()
            .filter(|p| p.is_dir())
            .map(|p| p.to_path_buf())
            .or_else(|| {
                self.images
                    .first()
                    .and_then(|i| i.file_path.parent())
                    .filter(|p| p.is_dir())
                    .map(|p| p.to_path_buf())
            })
            .unwrap_or_else(default_documents_dir)
    }

    pub fn open_save_project_modal(&mut self) {
        if self.is_processing || self.file_dialog_rx.is_some() {
            return;
        }
        self.grid_drag.reset();
        if self.images.is_empty() {
            self.active_dialog = Some(AppDialog::Alert {
                level: DialogLevel::Warning,
                title: "Belum Ada Gambar".to_string(),
                message:
                    "Silakan tambahkan minimal 1 gambar terlebih dahulu sebelum menyimpan proyek."
                        .to_string(),
            });
            return;
        }
        self.active_dialog = Some(AppDialog::SaveProjectModePicker);
    }

    pub fn prompt_save_project_destination(&mut self, mode: ProjectSaveMode, ctx: &egui::Context) {
        if self.file_dialog_rx.is_some() || self.is_processing {
            return;
        }
        self.grid_drag.reset();
        let start_dir = self.preferred_project_directory();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        self.file_dialog_rx = Some(rx);

        std::thread::spawn(move || {
            let dialog = match mode {
                ProjectSaveMode::Lightweight => FileDialog::new()
                    .set_title("Simpan Proyek Ringan (.adgl)")
                    .set_directory(&start_dir)
                    .add_filter("Proyek Ringan (*.adgl)", &[EXT_LIGHTWEIGHT])
                    .set_file_name("Proyek_Dokumentasi.adgl"),
                ProjectSaveMode::FullFolder => FileDialog::new()
                    .set_title("Buat Folder Proyek Lengkap (Ketik Nama Folder Proyek)")
                    .set_directory(&start_dir)
                    .set_file_name("Proyek_Dokumentasi"),
                ProjectSaveMode::FullCompressed => FileDialog::new()
                    .set_title("Simpan Proyek Terkompresi Tinggi (.adgp)")
                    .set_directory(&start_dir)
                    .add_filter("Arsip Proyek Terkompresi (*.adgp)", &[EXT_COMPRESSED])
                    .set_file_name("Proyek_Dokumentasi.adgp"),
            };

            let outcome = match dialog.save_file() {
                Some(path) => FileDialogOutcome::SaveProject { mode, path },
                None => FileDialogOutcome::Cancelled,
            };
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    pub fn open_load_project_dialog(&mut self, ctx: &egui::Context) {
        if self.file_dialog_rx.is_some() || self.is_processing {
            return;
        }
        self.grid_drag.reset();
        let start_dir = self.preferred_project_directory();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        self.file_dialog_rx = Some(rx);

        std::thread::spawn(move || {
            let dialog = FileDialog::new()
                .set_title("Muat Proyek Dokumentasi (.adgp / .adgl / proyek.adgc)")
                .set_directory(&start_dir)
                .add_filter(
                    "Semua Proyek Dokumentasi (*.adgp, *.adgl, *.adgc)",
                    &[EXT_COMPRESSED, EXT_LIGHTWEIGHT, EXT_FOLDER_CONFIG],
                )
                .add_filter("Arsip Proyek Terkompresi (*.adgp)", &[EXT_COMPRESSED])
                .add_filter("Proyek Ringan (*.adgl)", &[EXT_LIGHTWEIGHT])
                .add_filter("Konfigurasi Folder Proyek (*.adgc)", &[EXT_FOLDER_CONFIG]);

            let outcome = match dialog.pick_file() {
                Some(path) => FileDialogOutcome::LoadProject(path),
                None => FileDialogOutcome::Cancelled,
            };
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    fn request_save_project(
        &mut self,
        mode: ProjectSaveMode,
        target_path: PathBuf,
        ctx: &egui::Context,
    ) {
        if self.is_processing || self.images.is_empty() {
            return;
        }
        let target = project_save_target(mode, &target_path);
        let existing_path = if mode == ProjectSaveMode::FullFolder {
            target.is_dir().then(|| target.clone())
        } else {
            target.is_file().then(|| target.clone())
        };
        if let Some(existing_path) = existing_path {
            self.active_dialog = Some(AppDialog::ConfirmOverwrite {
                save: PendingSave::Project {
                    mode,
                    path: target_path,
                },
                existing_path,
            });
            return;
        }
        self.start_save_project(mode, target_path, ctx);
    }

    pub fn confirm_overwrite(&mut self, save: PendingSave, ctx: &egui::Context) {
        self.active_dialog = None;
        match save {
            PendingSave::Docx(path) => {
                self.output_path = path.to_string_lossy().into_owned();
                self.start_generate_docx_confirmed(ctx);
            }
            PendingSave::Project { mode, path } => self.start_save_project(mode, path, ctx),
        }
    }

    fn start_save_project(
        &mut self,
        mode: ProjectSaveMode,
        target_path: PathBuf,
        ctx: &egui::Context,
    ) {
        if self.is_processing || self.images.is_empty() {
            return;
        }
        self.is_processing = true;
        self.progress_pct.store(0, Ordering::Relaxed);
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.status_text = match mode {
            ProjectSaveMode::Lightweight => "Menyimpan proyek ringan (.adgl)...".to_string(),
            ProjectSaveMode::FullFolder => {
                "Menyalin gambar & konfigurasi ke folder proyek khusus...".to_string()
            }
            ProjectSaveMode::FullCompressed => {
                "Mengompresi proyek resolusi penuh (.adgp)...".to_string()
            }
        };

        let items_snapshot = self.images.clone();
        let settings_snap = self.current_project_settings_snapshot();
        let progress_clone = Arc::clone(&self.progress_pct);
        let cancel_clone = Arc::clone(&self.cancel_flag);
        let ctx_clone = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.project_save_rx = Some(rx);

        std::thread::spawn(move || {
            let res = save_project(
                mode,
                &target_path,
                &items_snapshot,
                settings_snap,
                &cancel_clone,
                |pct| {
                    progress_clone.store(pct, Ordering::Relaxed);
                    ctx_clone.request_repaint();
                },
            );
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    pub fn start_load_project(&mut self, source_path: PathBuf, ctx: &egui::Context) {
        if self.is_processing {
            return;
        }
        self.grid_drag.reset();
        self.is_processing = true;
        self.progress_pct.store(0, Ordering::Relaxed);
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.status_text = format!(
            "Memuat proyek '{}'...",
            source_path
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        );

        let ctx_clone = ctx.clone();
        let progress_clone = Arc::clone(&self.progress_pct);
        let cancel_clone = Arc::clone(&self.cancel_flag);
        let (tx, rx) = mpsc::channel();
        self.project_load_rx = Some(rx);

        std::thread::spawn(move || {
            let res = load_project(&source_path, &cancel_clone, |pct| {
                progress_clone.store(pct, Ordering::Relaxed);
                ctx_clone.request_repaint();
            });
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn apply_loaded_project(&mut self, data: LoadedProjectData, ctx: &egui::Context) {
        if !self.images.is_empty() {
            self.save_state_for_undo();
        }

        // Apply saved document & layout settings
        self.selected_dimension_mode_index = data.settings.selected_dimension_mode_index.min(1);
        if data.settings.dimension_cm.is_finite() && data.settings.dimension_cm > 0.0 {
            self.dimension_cm = data.settings.dimension_cm.clamp(0.50, 20.32);
        }
        self.selected_unit_index = data.settings.selected_unit_index.min(1);
        self.selected_layout_index = data.settings.selected_layout_index.min(2);
        self.selected_margin_index = data.settings.selected_margin_index.min(4);
        if (1..=6).contains(&data.settings.preview_columns) {
            self.preview_columns = data.settings.preview_columns;
        }
        if !data.settings.output_path.trim().is_empty() {
            self.output_path = data.settings.output_path;
            self.output_path_customized = data.settings.output_path_customized;
        }
        self.persist_settings();

        // Build ordered ImageItem list while preserving original display names & capture timestamps
        let mut loaded = Vec::with_capacity(data.loaded_items.len());
        let mut jobs = Vec::with_capacity(data.loaded_items.len());
        let mut restored_indices = Vec::new();

        for (disk_path, entry) in data.loaded_items {
            let id = self.next_id;
            self.next_id += 1;
            if let Some(mut item) = ImageItem::from_path_fast(id, disk_path.clone()) {
                if !entry.file_name.trim().is_empty() {
                    item.file_name = entry.file_name;
                }
                if let Some(orig_time) = unix_ms_to_system_time(entry.file_time_unix_ms) {
                    item.file_time = orig_time;
                }
                item.is_selected = entry.is_selected;
                jobs.push((id, disk_path));
                loaded.push(item);
                restored_indices.push(entry.order_index);
            }
        }

        let loaded_count = loaded.len();
        self.images = loaded;
        self.separators = SeparatorState::from_saved(
            &data.settings.image_separators,
            &restored_indices,
            data.total_saved_count,
        );
        self.grid_drag.reset();
        self.last_selected_id = self.images.iter().find(|i| i.is_selected).map(|i| i.id);
        self.recoverable_session = None;
        self.has_unexported_work = !self.images.is_empty();
        spawn_thumbnail_jobs(jobs, self.thumb_tx.clone(), ctx.clone());
        self.persist_live_session();

        let mode_name = match data.mode {
            ProjectSaveMode::Lightweight => "Ringan (.adgl)",
            ProjectSaveMode::FullFolder => "Lengkap (Folder)",
            ProjectSaveMode::FullCompressed => "Terkompresi (.adgp)",
        };

        if !data.missing_entries.is_empty() {
            self.status_text = format!(
                "⚠ Proyek {} dimuat sebagian: {} dari {} gambar ditemukan ({} hilang).",
                mode_name,
                loaded_count,
                data.total_saved_count,
                data.missing_entries.len()
            );
            self.active_dialog = Some(AppDialog::MissingProjectFiles {
                source_path: data.source_path,
                loaded_count,
                total_count: data.total_saved_count,
                missing: data.missing_entries,
                copied_feedback: false,
            });
        } else {
            self.status_text = format!(
                "✨ Proyek {} berhasil dimuat lengkap ({} gambar).",
                mode_name, loaded_count
            );
        }
    }

    pub fn card_height_for_columns(cols: usize) -> f32 {
        match cols {
            1 => 420.0,
            2 => 300.0,
            3 => 240.0,
            4 => 190.0,
            5 => 165.0,
            6 => 145.0,
            _ => 190.0,
        }
    }

    fn slider_limits(&self) -> (f64, f64, f64) {
        if self.selected_unit_index == 1 {
            (0.20, 8.00, 0.10)
        } else {
            (0.50, 20.00, 0.50)
        }
    }

    fn current_unit_value(&self) -> f64 {
        if self.selected_unit_index == 1 {
            self.dimension_cm / 2.54
        } else {
            self.dimension_cm
        }
    }

    fn mark_document_settings_changed(&mut self) {
        if !self.is_processing && !self.images.is_empty() {
            self.has_unexported_work = true;
            self.schedule_session_save();
        }
    }

    fn set_from_unit_value(&mut self, unit_val: f64) {
        if self.is_processing || !unit_val.is_finite() {
            return;
        }
        let previous_cm = self.dimension_cm;
        if self.selected_unit_index == 1 {
            let clean_in = ((unit_val * 100.0).round() / 100.0).clamp(0.20, 8.00);
            self.dimension_cm = (clean_in * 2.54).clamp(0.50, 20.32);
        } else {
            let clean_cm = ((unit_val * 100.0).round() / 100.0).clamp(0.50, 20.32);
            self.dimension_cm = clean_cm;
        }
        if self.dimension_cm != previous_cm {
            self.mark_document_settings_changed();
        }
    }

    fn adjust_dimension(&mut self, delta_dir: f64) {
        if self.is_processing {
            return;
        }
        let (min_v, max_v, step) = self.slider_limits();
        let raw_cur = self.current_unit_value();
        let shown = (raw_cur * 100.0).round() / 100.0;

        if delta_dir > 0.0 {
            let target = (((shown / step) + 1e-6).floor() + 1.0) * step;
            let clamped = target.min(max_v);
            if clamped > raw_cur + 1e-6 {
                self.set_from_unit_value(clamped);
                self.persist_settings();
            }
        } else {
            let target = (((shown / step) - 1e-6).ceil() - 1.0) * step;
            let clamped = target.max(min_v);
            if clamped < raw_cur - 1e-6 {
                self.set_from_unit_value(clamped);
                self.persist_settings();
            }
        }
    }

    pub fn zoom_in(&mut self) {
        if !self.is_processing && self.preview_columns > 1 {
            self.preview_columns -= 1;
            self.schedule_settings_save();
        }
    }

    pub fn zoom_out(&mut self) {
        if !self.is_processing && self.preview_columns < 6 {
            self.preview_columns += 1;
            self.schedule_settings_save();
        }
    }

    pub fn set_preview_columns(&mut self, cols: usize) {
        if self.is_processing {
            return;
        }
        let clamped = cols.clamp(1, 6);
        if self.preview_columns != clamped {
            self.preview_columns = clamped;
            self.persist_settings();
        }
    }

    fn edit_snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            images: self.images.clone(),
            separators: self.separators.clone(),
        }
    }

    pub fn save_state_for_undo(&mut self) {
        if self.is_processing {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(self.edit_snapshot());
        self.redo_stack.clear();
        self.prune_unused_textures();
    }

    pub fn push_explicit_undo_snapshot(&mut self, snapshot: Vec<ImageItem>) -> bool {
        self.push_edit_undo_snapshot(snapshot, self.separators.clone())
    }

    fn push_edit_undo_snapshot(
        &mut self,
        snapshot: Vec<ImageItem>,
        separators: SeparatorState,
    ) -> bool {
        if self.is_processing {
            return false;
        }
        let unchanged = separators == self.separators
            && snapshot.len() == self.images.len()
            && snapshot
                .iter()
                .zip(self.images.iter())
                .all(|(a, b)| a.id == b.id);
        if unchanged {
            return false;
        }
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(EditSnapshot {
            images: snapshot,
            separators,
        });
        self.redo_stack.clear();
        self.prune_unused_textures();
        true
    }

    fn hydrate_thumbnails(&mut self) {
        for item in &mut self.images {
            if item.thumbnail.is_none() {
                if let Some(tex) = self.thumbnail_cache.get(&item.id) {
                    item.thumbnail = Some(tex.clone());
                }
            }
        }
    }

    fn prune_unused_textures(&mut self) {
        if self.thumbnail_cache.len() <= 200 {
            return;
        }
        let mut live_ids = HashSet::new();
        for item in &self.images {
            live_ids.insert(item.id);
        }
        for snap in &self.undo_stack {
            for item in &snap.images {
                live_ids.insert(item.id);
            }
        }
        for snap in &self.redo_stack {
            for item in &snap.images {
                live_ids.insert(item.id);
            }
        }
        self.thumbnail_cache.retain(|id, _| live_ids.contains(id));
    }

    pub fn undo(&mut self) {
        if self.is_processing {
            return;
        }
        let Some(prev) = self.undo_stack.pop_back() else {
            return;
        };
        self.redo_stack.push(self.edit_snapshot());
        self.images = prev.images;
        self.separators = prev.separators;
        self.grid_drag.reset();
        self.has_unexported_work = !self.images.is_empty();
        self.hydrate_thumbnails();
        self.sync_last_selected_after_restore();
        self.persist_live_session();
        self.status_text = "Batal tindakan (Undo) berhasil.".to_string();
    }

    pub fn redo(&mut self) {
        if self.is_processing {
            return;
        }
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(self.edit_snapshot());
        self.images = next.images;
        self.separators = next.separators;
        self.grid_drag.reset();
        self.has_unexported_work = !self.images.is_empty();
        self.hydrate_thumbnails();
        self.sync_last_selected_after_restore();
        self.persist_live_session();
        self.status_text = "Ulangi tindakan (Redo) berhasil.".to_string();
    }

    fn add_separator(&mut self, position: usize) {
        if self.is_processing || self.file_dialog_rx.is_some() || position > self.images.len() {
            return;
        }
        self.save_state_for_undo();
        self.grid_drag.reset();
        self.separators.insert(position);
        self.has_unexported_work = true;
        self.persist_live_session();
        self.status_text =
            "Separator ditambahkan. Urutan gambar dan format DOCX tidak berubah.".to_owned();
    }

    fn remove_separator(&mut self, id: u64) {
        if self.is_processing
            || self.file_dialog_rx.is_some()
            || !self
                .separators
                .items
                .iter()
                .any(|separator| separator.id == id)
        {
            return;
        }
        self.save_state_for_undo();
        self.grid_drag.reset();
        self.separators.remove(id);
        self.has_unexported_work = true;
        self.persist_live_session();
        self.status_text = "Separator dihapus tanpa menghapus atau memindahkan gambar.".to_owned();
    }

    fn sync_last_selected_after_restore(&mut self) {
        if let Some(last_id) = self.last_selected_id {
            if !self.images.iter().any(|i| i.id == last_id && i.is_selected) {
                self.last_selected_id = self.images.iter().find(|i| i.is_selected).map(|i| i.id);
            }
        } else {
            self.last_selected_id = self.images.iter().find(|i| i.is_selected).map(|i| i.id);
        }
    }

    pub fn sort_by_time(&mut self, descending: bool) {
        if self.is_processing || self.images.len() < 2 {
            return;
        }

        let snapshot = self.images.clone();
        if descending {
            self.images
                .sort_by_key(|item| std::cmp::Reverse(item.file_time));
        } else {
            self.images.sort_by_key(|item| item.file_time);
        }

        if self.push_explicit_undo_snapshot(snapshot) {
            self.has_unexported_work = true;
            self.persist_live_session();
            self.status_text = if descending {
                "Gambar diurutkan berdasarkan waktu: terbaru → terlama.".to_string()
            } else {
                "Gambar diurutkan berdasarkan waktu: terlama → terbaru.".to_string()
            };
        }
    }

    pub fn add_files_dialog(&mut self, ctx: &egui::Context) {
        if self.file_dialog_rx.is_some() || self.is_processing {
            return;
        }
        self.grid_drag.reset();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        self.file_dialog_rx = Some(rx);

        std::thread::spawn(move || {
            let outcome = match FileDialog::new()
                .set_title("Pilih File Gambar")
                .add_filter("File Gambar", FILTER_EXTENSIONS)
                .pick_files()
            {
                Some(files) if !files.is_empty() => FileDialogOutcome::AddFiles(files),
                _ => FileDialogOutcome::Cancelled,
            };
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    pub fn add_folder_dialog(&mut self, ctx: &egui::Context) {
        if self.file_dialog_rx.is_some() || self.is_processing {
            return;
        }
        self.grid_drag.reset();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        self.file_dialog_rx = Some(rx);

        std::thread::spawn(move || {
            let outcome = match FileDialog::new()
                .set_title("Pilih Folder Berisi Gambar")
                .pick_folder()
            {
                Some(folder) => FileDialogOutcome::AddFolder(folder),
                None => FileDialogOutcome::Cancelled,
            };
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    pub fn add_image_paths(&mut self, raw_paths: Vec<PathBuf>, ctx: &egui::Context) {
        if self.is_processing {
            return;
        }
        let valid_paths = collect_image_paths(raw_paths);
        if valid_paths.is_empty() {
            self.status_text = "Tidak ada file gambar baru yang ditemukan.".to_string();
            return;
        }

        let mut existing: HashSet<String> = self
            .images
            .iter()
            .map(|i| canonical_dedup_key(&i.file_path))
            .collect();

        let was_empty = self.images.is_empty();
        let snapshot = self.images.clone();
        let mut added_count = 0usize;
        let mut first_folder: Option<PathBuf> = None;
        let mut jobs = Vec::new();

        for path in valid_paths {
            if first_folder.is_none() {
                first_folder = path.parent().map(|p| p.to_path_buf());
            }
            let key = canonical_dedup_key(&path);
            if !existing.insert(key) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;

            if let Some(item) = ImageItem::from_path_fast(id, path.clone()) {
                jobs.push((id, path));
                self.images.push(item);
                added_count += 1;
            }
        }

        if added_count > 0 {
            self.recoverable_session = None;
            self.has_unexported_work = true;
            self.push_explicit_undo_snapshot(snapshot);
            spawn_thumbnail_jobs(jobs, self.thumb_tx.clone(), ctx.clone());

            if was_empty && !self.output_path_customized {
                if let Some(folder) = first_folder {
                    self.output_path = folder
                        .join("Dokumentasi_Gambar.docx")
                        .to_string_lossy()
                        .into_owned();
                    self.persist_settings();
                }
            }
            self.persist_live_session();
        }

        self.status_text = format!(
            "Berhasil menambahkan {} gambar. Total: {} gambar.",
            added_count,
            self.images.len()
        );
    }

    pub fn select_all(&mut self) {
        if self.images.is_empty() {
            return;
        }
        for item in &mut self.images {
            item.is_selected = true;
        }
        if self.last_selected_id.is_none() {
            self.last_selected_id = self.images.first().map(|i| i.id);
        }
        self.schedule_session_save();
        self.status_text = format!("Semua gambar dipilih ({} gambar).", self.images.len());
    }

    pub fn deselect_all(&mut self) {
        let mut had_any = false;
        for item in &mut self.images {
            if item.is_selected {
                item.is_selected = false;
                had_any = true;
            }
        }
        self.last_selected_id = None;
        if had_any {
            self.schedule_session_save();
        }
    }

    pub fn select_only(&mut self, target_id: u64) {
        for item in &mut self.images {
            item.is_selected = item.id == target_id;
        }
        self.last_selected_id = Some(target_id);
    }

    pub fn remove_selected(&mut self) {
        if self.is_processing {
            return;
        }
        let selected_indices: Vec<usize> = self
            .images
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.is_selected.then_some(i))
            .collect();

        if selected_indices.is_empty() {
            return;
        }

        self.save_state_for_undo();
        let first_idx = selected_indices[0];
        let removed_count = selected_indices.len();

        let removed = self
            .images
            .iter()
            .filter(|image| image.is_selected)
            .map(|image| image.id)
            .collect();
        self.separators.remove_images(&self.images, &removed);
        self.images.retain(|item| !item.is_selected);
        if self.images.is_empty() {
            self.separators.items.clear();
        }

        if !self.images.is_empty() {
            let next_idx = first_idx.min(self.images.len() - 1);
            self.images[next_idx].is_selected = true;
            self.last_selected_id = Some(self.images[next_idx].id);
            self.has_unexported_work = true;
        } else {
            self.last_selected_id = None;
            self.has_unexported_work = false;
        }
        self.persist_live_session();

        self.status_text = if removed_count > 1 {
            format!(
                "{} gambar dihapus. Total: {} gambar.",
                removed_count,
                self.images.len()
            )
        } else {
            format!("Gambar dihapus. Total: {} gambar.", self.images.len())
        };
    }

    pub fn clear_all(&mut self) {
        if self.is_processing || self.images.is_empty() {
            return;
        }
        self.save_state_for_undo();
        self.images.clear();
        self.separators.items.clear();
        self.last_selected_id = None;
        self.output_path_customized = false;
        self.has_unexported_work = false;
        self.recoverable_session = None;
        self.session_dirty_at = None;
        clear_session_snapshot();
        self.status_text = "Daftar gambar dikosongkan.".to_string();
    }

    pub fn move_up(&mut self) {
        if self.is_processing {
            return;
        }
        let selected_ids: Vec<u64> = self
            .images
            .iter()
            .filter(|i| i.is_selected)
            .map(|i| i.id)
            .collect();
        if selected_ids.is_empty() {
            return;
        }
        if self.images.first().map(|i| i.is_selected).unwrap_or(false) {
            return;
        }

        self.save_state_for_undo();
        let first_name = self
            .images
            .iter()
            .find(|i| i.is_selected)
            .map(|i| i.file_name.clone())
            .unwrap_or_default();

        for id in &selected_ids {
            if let Some(idx) = self.images.iter().position(|i| i.id == *id) {
                if idx > 0 {
                    self.images.swap(idx, idx - 1);
                }
            }
        }

        self.has_unexported_work = true;
        self.persist_live_session();

        self.status_text = if selected_ids.len() > 1 {
            format!("{} gambar dipindahkan naik.", selected_ids.len())
        } else {
            format!("Gambar '{}' dipindahkan naik.", first_name)
        };
    }

    pub fn move_down(&mut self) {
        if self.is_processing {
            return;
        }
        let selected_ids: Vec<u64> = self
            .images
            .iter()
            .filter(|i| i.is_selected)
            .map(|i| i.id)
            .collect();
        if selected_ids.is_empty() {
            return;
        }
        if self.images.last().map(|i| i.is_selected).unwrap_or(false) {
            return;
        }

        self.save_state_for_undo();
        let first_name = self
            .images
            .iter()
            .find(|i| i.is_selected)
            .map(|i| i.file_name.clone())
            .unwrap_or_default();

        for id in selected_ids.iter().rev() {
            if let Some(idx) = self.images.iter().position(|i| i.id == *id) {
                if idx + 1 < self.images.len() {
                    self.images.swap(idx, idx + 1);
                }
            }
        }

        self.has_unexported_work = true;
        self.persist_live_session();

        self.status_text = if selected_ids.len() > 1 {
            format!("{} gambar dipindahkan turun.", selected_ids.len())
        } else {
            format!("Gambar '{}' dipindahkan turun.", first_name)
        };
    }

    pub fn browse_output_path(&mut self, ctx: &egui::Context) {
        if self.file_dialog_rx.is_some() || self.is_processing {
            return;
        }
        self.grid_drag.reset();
        let current = PathBuf::from(&self.output_path);
        let default_name = current
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Dokumentasi_Gambar.docx")
            .to_owned();
        let start_dir = current
            .parent()
            .filter(|p| p.is_dir())
            .map(|p| p.to_path_buf());

        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();
        self.file_dialog_rx = Some(rx);

        std::thread::spawn(move || {
            let mut dialog = FileDialog::new()
                .set_title("Simpan File Dokumen Word")
                .add_filter("Dokumen Word (*.docx)", &["docx"])
                .set_file_name(&default_name);

            if let Some(parent) = start_dir {
                dialog = dialog.set_directory(parent);
            }

            let outcome = match dialog.save_file() {
                Some(chosen) => FileDialogOutcome::SaveOutput(chosen),
                None => FileDialogOutcome::Cancelled,
            };
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    pub fn toggle_context_menu(&mut self) {
        if self.is_processing {
            return;
        }
        self.grid_drag.reset();
        if self.is_context_menu_registered {
            if registry::unregister_context_menu() {
                self.is_context_menu_registered = false;
                self.status_text = "Menu klik-kanan Windows Explorer berhasil dihapus.".to_string();
                self.active_dialog = Some(AppDialog::Alert {
                    level: DialogLevel::Info,
                    title: "Menu Klik-Kanan Dihapus".to_string(),
                    message: "Menu klik-kanan 'Buat Dokumentasi DOCX' telah dihapus dari Windows Explorer.".to_string(),
                });
            } else {
                self.active_dialog = Some(AppDialog::Alert {
                    level: DialogLevel::Error,
                    title: "Gagal Menghapus Menu".to_string(),
                    message: "Gagal menghapus menu klik-kanan dari Windows Registry.".to_string(),
                });
            }
        } else if registry::register_context_menu() {
            self.is_context_menu_registered = true;
            self.status_text = "Menu klik-kanan Windows Explorer berhasil didaftarkan!".to_string();
            self.active_dialog = Some(AppDialog::Alert {
                level: DialogLevel::Success,
                title: "Menu Klik-Kanan Aktif".to_string(),
                message: "Menu klik-kanan 'Buat Dokumentasi DOCX' berhasil didaftarkan di Windows Explorer!".to_string(),
            });
        } else {
            self.active_dialog = Some(AppDialog::Alert {
                level: DialogLevel::Error,
                title: "Gagal Mendaftarkan Menu".to_string(),
                message: "Gagal mendaftarkan menu klik-kanan di Windows Explorer.".to_string(),
            });
        }
    }

    pub fn start_generate_docx(&mut self, ctx: &egui::Context) {
        if self.is_processing || self.file_dialog_rx.is_some() {
            return;
        }
        self.grid_drag.reset();

        if self.images.is_empty() {
            self.active_dialog = Some(AppDialog::Alert {
                level: DialogLevel::Warning,
                title: "Belum Ada Gambar".to_string(),
                message: "Silakan tambahkan setidaknya 1 file gambar terlebih dahulu.".to_string(),
            });
            return;
        }

        let trimmed_out = self.output_path.trim();
        if trimmed_out.is_empty() {
            self.active_dialog = Some(AppDialog::Alert {
                level: DialogLevel::Warning,
                title: "Lokasi Simpan Kosong".to_string(),
                message: "Silakan pilih lokasi penyimpanan file .docx terlebih dahulu.".to_string(),
            });
            return;
        }

        let mut out_path = PathBuf::from(trimmed_out);
        if out_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("docx"))
            .unwrap_or(true)
        {
            out_path.set_extension("docx");
            self.output_path = out_path.to_string_lossy().into_owned();
        }
        self.persist_settings();

        if out_path.is_file() {
            self.active_dialog = Some(AppDialog::ConfirmOverwrite {
                save: PendingSave::Docx(out_path.clone()),
                existing_path: out_path,
            });
            return;
        }
        self.start_generate_docx_confirmed(ctx);
    }

    fn start_generate_docx_confirmed(&mut self, ctx: &egui::Context) {
        if self.is_processing || self.file_dialog_rx.is_some() || self.images.is_empty() {
            return;
        }
        let out_path = PathBuf::from(self.output_path.trim());
        self.is_processing = true;
        self.progress_pct.store(0, Ordering::Relaxed);
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.status_text = "Memproses pembuatan file .docx...".to_string();

        let items_snapshot = self.images.clone();
        let params = DocxParams {
            dimension_value: self.dimension_cm,
            dimension_mode: DimensionMode::from_index(self.selected_dimension_mode_index),
            use_inches: false,
            layout_mode: LayoutMode::from_index(self.selected_layout_index),
            margin_mode: MarginMode::from_index(self.selected_margin_index),
        };

        let progress_clone = Arc::clone(&self.progress_pct);
        let cancel_clone = Arc::clone(&self.cancel_flag);
        let ctx_clone = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.gen_rx = Some(rx);

        std::thread::spawn(move || {
            let total = items_snapshot.len();
            let res = generate_docx(&items_snapshot, &out_path, &params, &cancel_clone, |pct| {
                progress_clone.store(pct, Ordering::Relaxed);
                ctx_clone.request_repaint();
            })
            .map(|()| (out_path, total));

            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    pub fn open_preview_modal(&mut self, target_id: u64, ctx: &egui::Context) {
        let Some(idx) = self.images.iter().position(|i| i.id == target_id) else {
            return;
        };
        self.grid_drag.reset();
        if !self.images[idx].is_selected {
            self.select_only(target_id);
        }
        let path = self.images[idx].file_path.clone();
        self.preview_modal_id = Some(target_id);
        self.preview_full_tex = None;
        self.is_preview_loading = true;

        let tx = self.preview_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let decoded = load_full_preview_image(&path);
            let _ = tx.send((target_id, decoded));
            ctx_clone.request_repaint();
        });
    }

    pub fn close_preview_modal(&mut self) {
        self.preview_modal_id = None;
        self.preview_full_tex = None;
        self.is_preview_loading = false;
    }

    pub fn step_preview_modal(&mut self, delta: isize, ctx: &egui::Context) {
        let Some(curr_id) = self.preview_modal_id else {
            return;
        };
        if self.images.len() <= 1 {
            return;
        }
        let Some(curr_idx) = self.images.iter().position(|i| i.id == curr_id) else {
            return;
        };
        let len = self.images.len() as isize;
        let next_idx = (curr_idx as isize + delta).rem_euclid(len) as usize;
        let next_id = self.images[next_idx].id;
        self.select_only(next_id);
        self.open_preview_modal(next_id, ctx);
    }

    pub fn cancel_and_close(&mut self, ctx: &egui::Context) {
        self.active_dialog = None;
        if self.is_processing {
            self.close_after_processing = true;
            self.cancel_flag.store(true, Ordering::SeqCst);
            self.status_text = "Membatalkan proses sebelum menutup aplikasi...".to_string();
            ctx.request_repaint();
        } else {
            self.allow_immediate_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn finish_processing(&mut self, ctx: &egui::Context) -> bool {
        self.is_processing = false;
        self.cancel_flag.store(false, Ordering::SeqCst);
        self.grid_drag.reset();
        if matches!(
            self.active_dialog,
            Some(AppDialog::ConfirmCloseWhileProcessing)
        ) {
            self.active_dialog = None;
        }
        if self.close_after_processing {
            self.close_after_processing = false;
            self.active_dialog = None;
            self.allow_immediate_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return true;
        }
        false
    }

    fn rebase_project_image_paths(&mut self, target_path: &Path, new_paths: &[(u64, PathBuf)]) {
        let target_images_dir = target_path.join("images");
        let paths_by_id: HashMap<_, _> = new_paths.iter().map(|(id, path)| (*id, path)).collect();
        let mut missing_relocations = HashMap::new();
        let mut updated_any = false;
        for item in &mut self.images {
            let Some(&new_path) = paths_by_id.get(&item.id) else {
                continue;
            };
            let missing = !item.file_path.is_file();
            if (missing || item.file_path.starts_with(&target_images_dir))
                && item.file_path != *new_path
            {
                if missing {
                    missing_relocations.insert(item.id, (item.file_path.clone(), new_path.clone()));
                }
                item.file_path = new_path.clone();
                updated_any = true;
            }
        }
        // Retained generations keep history valid; only repair references to missing originals.
        for snapshot in self.undo_stack.iter_mut().chain(self.redo_stack.iter_mut()) {
            for item in &mut snapshot.images {
                if let Some((old_path, new_path)) = missing_relocations.get(&item.id) {
                    if item.file_path == *old_path {
                        item.file_path = new_path.clone();
                    }
                }
            }
        }
        if updated_any {
            self.persist_live_session();
        }
    }

    fn poll_background_channels(&mut self, ctx: &egui::Context) {
        while let Ok((id, color_img)) = self.thumb_rx.try_recv() {
            let tex = ctx.load_texture(format!("thumb_{}", id), color_img, TextureOptions::LINEAR);
            self.thumbnail_cache.insert(id, tex.clone());
            if let Some(item) = self.images.iter_mut().find(|i| i.id == id) {
                item.thumbnail = Some(tex);
            }
        }

        while let Ok((id, img_opt)) = self.preview_rx.try_recv() {
            if self.preview_modal_id == Some(id) {
                self.is_preview_loading = false;
                self.preview_full_tex = img_opt.map(|img| {
                    ctx.load_texture(format!("full_preview_{}", id), img, TextureOptions::LINEAR)
                });
            }
        }

        if let Some(rx) = self.file_dialog_rx.take() {
            match rx.try_recv() {
                Ok(_) if self.is_processing => {}
                Ok(outcome) => match outcome {
                    FileDialogOutcome::AddFiles(files) => {
                        if files.len() == 1 {
                            if let Some(proj) = detect_project_target(&files[0]) {
                                self.start_load_project(proj, ctx);
                            } else {
                                self.add_image_paths(files, ctx);
                            }
                        } else {
                            self.add_image_paths(files, ctx);
                        }
                    }
                    FileDialogOutcome::AddFolder(folder) => {
                        if let Some(proj) = detect_project_target(&folder) {
                            self.start_load_project(proj, ctx);
                        } else {
                            let collected = collect_image_paths([folder]);
                            self.add_image_paths(collected, ctx);
                        }
                    }
                    FileDialogOutcome::SaveOutput(chosen) => {
                        let mut final_path = chosen;
                        if final_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| !e.eq_ignore_ascii_case("docx"))
                            .unwrap_or(true)
                        {
                            final_path.set_extension("docx");
                        }
                        self.output_path = final_path.to_string_lossy().into_owned();
                        self.output_path_customized = true;
                        self.persist_settings();
                        self.persist_live_session();
                    }
                    FileDialogOutcome::SaveProject { mode, path } => {
                        self.request_save_project(mode, path, ctx);
                    }
                    FileDialogOutcome::LoadProject(path) => {
                        self.start_load_project(path, ctx);
                    }
                    FileDialogOutcome::Cancelled => {}
                },
                Err(mpsc::TryRecvError::Empty) => {
                    self.file_dialog_rx = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }

        if let Some(result) = poll_worker_result(&mut self.gen_rx) {
            let outcome = result.unwrap_or_else(|_| {
                Err(DocxError::Io(
                    "Proses ekspor berhenti tanpa mengirim hasil.".to_string(),
                ))
            });
            if self.finish_processing(ctx) {
                return;
            }
            match outcome {
                Ok((path, count)) => {
                    self.has_unexported_work = false;
                    self.persist_live_session();
                    self.progress_pct.store(100, Ordering::Relaxed);
                    self.status_text = format!(
                        "Selesai! Berhasil menyimpan file .docx di: {}",
                        path.to_string_lossy()
                    );
                    self.active_dialog = Some(AppDialog::ExportSuccess { path, count });
                }
                Err(DocxError::Cancelled) => {
                    self.status_text = "Proses dibatalkan oleh pengguna.".to_string();
                }
                Err(DocxError::Io(msg)) => {
                    self.status_text = format!("Terjadi kesalahan: {}", msg);
                    self.active_dialog = Some(AppDialog::Alert {
                        level: DialogLevel::Error,
                        title: "Gagal Membuat Dokumen".to_string(),
                        message: format!("Gagal membuat dokumen Word:\n{}", msg),
                    });
                }
            }
        }

        if let Some(result) = poll_worker_result(&mut self.project_save_rx) {
            let outcome = result.unwrap_or_else(|_| {
                Err(ProjectError::Io(
                    "Proses penyimpanan berhenti tanpa mengirim hasil.".to_string(),
                ))
            });
            if self.finish_processing(ctx) {
                return;
            }
            match outcome {
                Ok(summary) => {
                    self.progress_pct.store(100, Ordering::Relaxed);
                    if let Some(ref new_paths) = summary.relocated_paths {
                        self.rebase_project_image_paths(&summary.target_path, new_paths);
                    }
                    self.status_text =
                        format!("Proyek disimpan — {}", format_compression_report(&summary));
                    self.active_dialog = Some(AppDialog::ProjectSaveSuccess(summary));
                }
                Err(ProjectError::Cancelled) => {
                    self.status_text = "Penyimpanan proyek dibatalkan.".to_string();
                }
                Err(ProjectError::Io(msg)) => {
                    self.status_text = format!("Gagal menyimpan proyek: {}", msg);
                    self.active_dialog = Some(AppDialog::Alert {
                        level: DialogLevel::Error,
                        title: "Gagal Menyimpan Proyek".to_string(),
                        message: msg,
                    });
                }
            }
        }

        if let Some(result) = poll_worker_result(&mut self.project_load_rx) {
            let outcome = result.unwrap_or_else(|_| {
                Err(ProjectError::Io(
                    "Proses pemuatan berhenti tanpa mengirim hasil.".to_string(),
                ))
            });
            let cancelled = self.cancel_flag.load(Ordering::SeqCst);
            if self.finish_processing(ctx) {
                return;
            }
            match outcome {
                Ok(_) if cancelled => {
                    self.status_text = "Pemuatan proyek dibatalkan.".to_string();
                }
                Ok(loaded_data) => {
                    self.apply_loaded_project(loaded_data, ctx);
                }
                Err(ProjectError::Cancelled) => {
                    self.status_text = "Pemuatan proyek dibatalkan.".to_string();
                }
                Err(ProjectError::Io(msg)) => {
                    self.status_text = format!("Gagal memuat proyek: {}", msg);
                    self.active_dialog = Some(AppDialog::Alert {
                        level: DialogLevel::Error,
                        title: "Gagal Memuat Proyek".to_string(),
                        message: msg,
                    });
                }
            }
        }
    }

    fn surrender_focused_input(ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            if let Some(focused_id) = m.focused() {
                m.surrender_focus(focused_id);
            }
        });
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        // OS external drag-and-drop files / folders / projects
        let dropped_paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|df| df.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped_paths.is_empty()
            && self.active_dialog.is_none()
            && self.file_dialog_rx.is_none()
            && !Popup::is_any_open(ctx)
            && !self.is_processing
        {
            if let Some(proj_target) = dropped_paths.iter().find_map(|p| detect_project_target(p)) {
                self.start_load_project(proj_target, ctx);
                return;
            }
            self.add_image_paths(dropped_paths, ctx);
        }

        if self.active_dialog.is_some()
            || self.file_dialog_rx.is_some()
            || Popup::is_any_open(ctx)
            || self.grid_drag.is_dragging
        {
            return;
        }

        if self.is_shortcuts_open {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
                self.is_shortcuts_open = false;
            }
            return;
        }

        if self.preview_modal_id.is_some() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
                self.step_preview_modal(-1, ctx);
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                self.step_preview_modal(1, ctx);
            }
            return;
        }

        if self.is_processing {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
                self.is_shortcuts_open = true;
            }
            return;
        }

        let keyboard_input_focused = ctx.egui_wants_keyboard_input();

        let mut do_add_files = false;
        let mut do_add_folder = false;
        let mut do_save_project = false;
        let mut do_load_project = false;
        let mut do_generate = false;
        let mut do_browse = false;
        let mut do_select_all = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_delete = false;
        let mut do_clear = false;
        let mut do_move_up = false;
        let mut do_move_down = false;
        let mut do_zoom_in = false;
        let mut do_zoom_out = false;
        let mut set_cols: Option<usize> = None;
        let mut release_focus = false;

        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::F1) {
                self.is_shortcuts_open = !self.is_shortcuts_open;
            }
            // Check Ctrl + Shift + S BEFORE Ctrl + S
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::S) {
                do_save_project = true;
            } else if i.consume_key(Modifiers::CTRL, Key::S) {
                do_generate = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::L) {
                do_load_project = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::O) {
                do_add_files = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::F) {
                do_add_folder = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::B) {
                do_browse = true;
            }

            if keyboard_input_focused {
                if i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter) {
                    release_focus = true;
                }
            } else {
                if i.consume_key(Modifiers::CTRL, Key::A) {
                    do_select_all = true;
                }
                if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Z)
                    || i.consume_key(Modifiers::CTRL, Key::Y)
                {
                    do_redo = true;
                } else if i.consume_key(Modifiers::CTRL, Key::Z) {
                    do_undo = true;
                }
                if i.consume_key(Modifiers::CTRL, Key::Delete) {
                    do_clear = true;
                } else if i.consume_key(Modifiers::NONE, Key::Delete) {
                    do_delete = true;
                }
                if i.consume_key(Modifiers::ALT, Key::ArrowUp) {
                    do_move_up = true;
                }
                if i.consume_key(Modifiers::ALT, Key::ArrowDown) {
                    do_move_down = true;
                }
                if i.consume_key(Modifiers::CTRL, Key::Plus)
                    || i.consume_key(Modifiers::CTRL, Key::Equals)
                {
                    do_zoom_in = true;
                }
                if i.consume_key(Modifiers::CTRL, Key::Minus) {
                    do_zoom_out = true;
                }
                for (n, key) in [
                    (1, Key::Num1),
                    (2, Key::Num2),
                    (3, Key::Num3),
                    (4, Key::Num4),
                    (5, Key::Num5),
                    (6, Key::Num6),
                ] {
                    if i.consume_key(Modifiers::CTRL, key) {
                        set_cols = Some(n);
                    }
                }
            }

            let zoom_d = i.zoom_delta();
            if (zoom_d - 1.0).abs() > 0.002 {
                let step_val = zoom_d.ln();
                if (step_val > 0.0 && self.zoom_scroll_accum < 0.0)
                    || (step_val < 0.0 && self.zoom_scroll_accum > 0.0)
                {
                    self.zoom_scroll_accum = 0.0;
                }
                self.zoom_scroll_accum += step_val;
                if self.zoom_scroll_accum >= 0.09 {
                    do_zoom_in = true;
                    self.zoom_scroll_accum = 0.0;
                } else if self.zoom_scroll_accum <= -0.09 {
                    do_zoom_out = true;
                    self.zoom_scroll_accum = 0.0;
                }
            } else if i.modifiers.ctrl && i.smooth_scroll_delta.y.abs() > 0.1 {
                let dy = i.smooth_scroll_delta.y;
                if (dy > 0.0 && self.zoom_scroll_accum < 0.0)
                    || (dy < 0.0 && self.zoom_scroll_accum > 0.0)
                {
                    self.zoom_scroll_accum = 0.0;
                }
                self.zoom_scroll_accum += dy / 400.0;
                if self.zoom_scroll_accum >= 0.09 {
                    do_zoom_in = true;
                    self.zoom_scroll_accum = 0.0;
                } else if self.zoom_scroll_accum <= -0.09 {
                    do_zoom_out = true;
                    self.zoom_scroll_accum = 0.0;
                }
                i.smooth_scroll_delta.y = 0.0;
            }
        });

        if release_focus {
            Self::surrender_focused_input(ctx);
        }
        if do_save_project {
            self.open_save_project_modal();
        }
        if do_load_project {
            self.open_load_project_dialog(ctx);
        }
        if do_add_files {
            self.add_files_dialog(ctx);
        }
        if do_add_folder {
            self.add_folder_dialog(ctx);
        }
        if do_generate {
            self.start_generate_docx(ctx);
        }
        if do_browse {
            self.browse_output_path(ctx);
        }
        if do_select_all {
            self.select_all();
        }
        if do_undo {
            self.undo();
        }
        if do_redo {
            self.redo();
        }
        if do_clear {
            self.clear_all();
        } else if do_delete {
            self.remove_selected();
        }
        if do_move_up {
            self.move_up();
        }
        if do_move_down {
            self.move_down();
        }
        if do_zoom_in {
            self.zoom_in();
        }
        if do_zoom_out {
            self.zoom_out();
        }
        if let Some(c) = set_cols {
            self.set_preview_columns(c);
        }
    }

    fn render_header(&mut self, ui: &mut Ui, hit_interactive: &mut bool) {
        egui::Panel::top("header_banner")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(BG_HEADER)
                    .inner_margin(Margin::symmetric(24, 15))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new("📄 Dokumentasi Gambar Generator v1.0.1")
                                .font(FontId::new(19.0, FontFamily::Proportional))
                                .strong()
                                .color(Color32::WHITE),
                        );
                        ui.label(
                            RichText::new(
                                "Konversi & tata letak banyak gambar ke dokumen Microsoft Word secara otomatis",
                            )
                            .font(FontId::new(12.0, FontFamily::Proportional))
                            .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn = secondary_button(
                            ui,
                            "btn_shortcuts",
                            "⌨ Pintasan (F1)",
                            Vec2::new(124.0, 32.0),
                            true,
                            None,
                        )
                        .on_hover_text("Buka Daftar Pintasan Keyboard (F1)");
                        mark_interactive(&btn, hit_interactive);
                        if btn.clicked() {
                            self.is_shortcuts_open = true;
                        }
                    });
                });
            });
    }

    fn render_footer(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("status_footer")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(BG_HEADER)
                    .inner_margin(Margin::symmetric(16, 8))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.is_processing {
                        let pct = self.progress_pct.load(Ordering::Relaxed) as f32 / 100.0;
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_sized(
                                [180.0, 12.0],
                                egui::ProgressBar::new(pct)
                                    .fill(ACCENT_BLUE_LIGHT)
                                    .corner_radius(CornerRadius::same(4)),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "🔍 {} gambar / baris (Ctrl + Scroll)",
                                    self.preview_columns
                                ))
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&self.status_text)
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    } else {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "🔍 {} gambar / baris (Ctrl + Scroll)",
                                    self.preview_columns
                                ))
                                .size(11.0)
                                .color(TEXT_MUTED),
                            )
                            .on_hover_text(
                                "Ukuran Grid: Ctrl + Scroll Wheel (1 s/d 6 gambar per baris)",
                            );

                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&self.status_text)
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    }
                });
            });
    }

    fn render_sidebar(
        &mut self,
        ui: &mut Ui,
        hit_interactive: &mut bool,
        hit_text_input: &mut bool,
    ) {
        let ctx = ui.ctx().clone();
        let busy = self.file_dialog_rx.is_some() || self.is_processing;

        egui::Panel::right("settings_sidebar")
            .resizable(false)
            .show_separator_line(false)
            .default_size(368.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_WINDOW)
                    .inner_margin(Margin {
                        left: 8,
                        right: 16,
                        top: 16,
                        bottom: 16,
                    }),
            )
            .show(ui, |ui| {
                panel_card_frame().show(ui, |ui| {
                    let outer_sb_rect = ui.available_rect_before_wrap();
                    let sb_out = egui::ScrollArea::vertical()
                        .id_salt("sidebar_scroll")
                        .scroll_source(ScrollSource {
                            scroll_bar: true,
                            drag: DragScroll::Never,
                            mouse_wheel: true,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let inner_clip = ui.clip_rect();

                            ui.add_enabled_ui(!busy, |ui| {
                            ui.label(
                                RichText::new("⚙ Pengaturan Dokumen")
                                    .size(15.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.add_space(10.0);

                            // 1. Dimension Mode
                            ui.label(
                                RichText::new("📐 Mode Acuan Ukuran Gambar:")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_SECONDARY),
                            );
                            let dim_modes = [
                                "📏 Berdasarkan Lebar Gambar",
                                "📐 Berdasarkan Tinggi Gambar",
                            ];
                            let prev_dim_mode = self.selected_dimension_mode_index;
                            let cb_dim = egui::ComboBox::from_id_salt("combo_dim_mode")
                                .width(ui.available_width())
                                .selected_text(dim_modes[self.selected_dimension_mode_index])
                                .show_ui(ui, |ui| {
                                    for (idx, label) in dim_modes.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.selected_dimension_mode_index,
                                            idx,
                                            *label,
                                        );
                                    }
                                });
                            mark_interactive(&cb_dim.response, hit_interactive);
                            if self.selected_dimension_mode_index != prev_dim_mode {
                                self.mark_document_settings_changed();
                                self.persist_settings();
                            }
                            ui.add_space(8.0);

                            // 2. Dimension Value & Unit
                            ui.horizontal(|ui| {
                                let dim_label = if self.selected_dimension_mode_index == 1 {
                                    "📐 Tinggi Gambar:"
                                } else {
                                    "📏 Lebar Gambar:"
                                };
                                ui.label(
                                    RichText::new(dim_label)
                                        .size(12.0)
                                        .strong()
                                        .color(TEXT_SECONDARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let units = ["cm", "inci (\")"];
                                    let old_unit = self.selected_unit_index;
                                    let cb_unit = egui::ComboBox::from_id_salt("combo_unit")
                                        .width(88.0)
                                        .selected_text(units[self.selected_unit_index])
                                        .show_ui(ui, |ui| {
                                            for (idx, label) in units.iter().enumerate() {
                                                ui.selectable_value(
                                                    &mut self.selected_unit_index,
                                                    idx,
                                                    *label,
                                                );
                                            }
                                        });
                                    mark_interactive(&cb_unit.response, hit_interactive);
                                    if self.selected_unit_index != old_unit {
                                        self.persist_settings();
                                    }
                                });
                            });

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                let dec_btn = secondary_button(
                                    ui,
                                    "btn_dec_dim",
                                    "➖",
                                    Vec2::new(30.0, 30.0),
                                    true,
                                    None,
                                )
                                .on_hover_text("Kurangi Ukuran Gambar");
                                mark_interactive(&dec_btn, hit_interactive);
                                if dec_btn.clicked() {
                                    self.adjust_dimension(-1.0);
                                }

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;

                                    let is_inch = self.selected_unit_index == 1;
                                    let mut edit_val =
                                        (self.current_unit_value() * 100.0).round() / 100.0;
                                    let (dv_range, dv_speed, dv_suffix, dv_decimals) = if is_inch {
                                        (0.20..=8.00, 0.02, "\"", 2)
                                    } else {
                                        let tenths_clean =
                                            (((edit_val * 10.0) - (edit_val * 10.0).round()).abs())
                                                < 1e-4;
                                        (
                                            0.50..=20.32,
                                            0.05,
                                            " cm",
                                            if tenths_clean { 1 } else { 2 },
                                        )
                                    };

                                    let dv_resp = ui
                                        .scope(|ui| {
                                            ui.visuals_mut().widgets.inactive.fg_stroke.color =
                                                ACCENT_SKY;
                                            ui.add_sized(
                                                [66.0, 30.0],
                                                DragValue::new(&mut edit_val)
                                                    .range(dv_range)
                                                    .speed(dv_speed)
                                                    .fixed_decimals(dv_decimals)
                                                    .suffix(dv_suffix),
                                            )
                                        })
                                        .inner
                                        .on_hover_text(
                                            "Klik untuk ketik angka ukuran secara langsung, atau geser",
                                        );
                                    mark_interactive(&dv_resp, hit_interactive);
                                    mark_interactive(&dv_resp, hit_text_input);
                                    if dv_resp.changed() {
                                        self.set_from_unit_value(edit_val);
                                        self.schedule_settings_save();
                                    }

                                    let inc_btn = secondary_button(
                                        ui,
                                        "btn_inc_dim",
                                        "➕",
                                        Vec2::new(30.0, 30.0),
                                        true,
                                        None,
                                    )
                                    .on_hover_text("Tambah Ukuran Gambar");
                                    mark_interactive(&inc_btn, hit_interactive);
                                    if inc_btn.clicked() {
                                        self.adjust_dimension(1.0);
                                    }

                                    let (min_v, max_v, step) = self.slider_limits();
                                    let mut slider_val = self.current_unit_value();
                                    let rem_w = ui.available_width().max(52.0);
                                    ui.spacing_mut().slider_width = rem_w;
                                    let slider_resp = ui.add(
                                        egui::Slider::new(&mut slider_val, min_v..=max_v)
                                            .clamping(SliderClamping::Edits)
                                            .step_by(step)
                                            .show_value(false),
                                    );
                                    mark_interactive(&slider_resp, hit_interactive);
                                    if slider_resp.changed() {
                                        self.set_from_unit_value(slider_val);
                                        self.schedule_settings_save();
                                    }
                                    if slider_resp.drag_stopped() {
                                        self.persist_settings();
                                    }
                                });
                            });
                            ui.add_space(8.0);

                            // 3. Layout Mode
                            ui.label(
                                RichText::new("📐 Tata Letak Gambar:")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_SECONDARY),
                            );
                            let layouts = [
                                "Kiri ke Kanan (Alur Otomatis)",
                                "1 Gambar per Baris (Rata Tengah)",
                                "1 Gambar per Halaman (Ganti Halaman)",
                            ];
                            let prev_layout = self.selected_layout_index;
                            let cb_layout = egui::ComboBox::from_id_salt("combo_layout")
                                .width(ui.available_width())
                                .selected_text(layouts[self.selected_layout_index])
                                .show_ui(ui, |ui| {
                                    for (idx, label) in layouts.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.selected_layout_index,
                                            idx,
                                            *label,
                                        );
                                    }
                                });
                            mark_interactive(&cb_layout.response, hit_interactive);
                            if self.selected_layout_index != prev_layout {
                                self.mark_document_settings_changed();
                                self.persist_settings();
                            }
                            ui.add_space(8.0);

                            // 4. Margin Mode
                            ui.label(
                                RichText::new("📄 Margin Dokumen:")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_SECONDARY),
                            );
                            let margins = [
                                "Normal — 2.54 cm (1\")",
                                "Sempit — 1.27 cm (0.5\")",
                                "Sedang — 1.91 cm (0.75\")",
                                "Lebar — 5.08 cm (2\")",
                                "Tanpa Margin — 0 cm",
                            ];
                            let prev_margin = self.selected_margin_index;
                            let cb_margin = egui::ComboBox::from_id_salt("combo_margin")
                                .width(ui.available_width())
                                .selected_text(margins[self.selected_margin_index])
                                .show_ui(ui, |ui| {
                                    for (idx, label) in margins.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.selected_margin_index,
                                            idx,
                                            *label,
                                        );
                                    }
                                });
                            mark_interactive(&cb_margin.response, hit_interactive);
                            if self.selected_margin_index != prev_margin {
                                self.mark_document_settings_changed();
                                self.persist_settings();
                            }

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);

                            // 5. Output Path
                            ui.label(
                                RichText::new("📂 Lokasi Simpan (.docx):")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_SECONDARY),
                            );
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 32.0),
                                Layout::right_to_left(Align::Center),
                                |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                let browse_btn = secondary_button(
                                    ui,
                                    "btn_browse_out",
                                    "Telusuri...",
                                    Vec2::new(82.0, 32.0),
                                    !busy,
                                    None,
                                )
                                .on_hover_text("Pilih Lokasi Simpan (Ctrl+B)");
                                mark_interactive(&browse_btn, hit_interactive);
                                if browse_btn.clicked() {
                                    self.browse_output_path(&ctx);
                                }

                                let text_w = ui.available_width().max(70.0);
                                let prev_out = self.output_path.clone();
                                let resp = ui.add_sized(
                                    [text_w, 32.0],
                                    egui::TextEdit::singleline(&mut self.output_path),
                                );
                                mark_interactive(&resp, hit_interactive);
                                mark_interactive(&resp, hit_text_input);
                                if resp.changed() && self.output_path != prev_out {
                                    self.output_path_customized = true;
                                    self.schedule_settings_save();
                                    self.schedule_session_save();
                                }
                            });
                            ui.add_space(8.0);

                            // 6. Summary Card
                            egui::Frame::new()
                                .fill(BG_HEADER)
                                .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Jumlah Gambar:")
                                                .size(12.0)
                                                .color(TEXT_MUTED),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} file",
                                                    self.images.len()
                                                ))
                                                .size(12.0)
                                                .strong()
                                                .color(ACCENT_SKY),
                                            );
                                        });
                                    });
                                });
                            ui.add_space(8.0);

                            // 7. Context Menu Toggle
                            let ctx_label = if self.is_context_menu_registered {
                                "❌ Nonaktifkan Menu Klik-Kanan Windows"
                            } else {
                                "📌 Aktifkan Menu Klik-Kanan Windows"
                            };
                            let ctx_btn = secondary_button(
                                ui,
                                "btn_ctx_menu",
                                ctx_label,
                                Vec2::new(ui.available_width(), 36.0),
                                true,
                                None,
                            );
                            mark_interactive(&ctx_btn, hit_interactive);
                            if ctx_btn.clicked() {
                                self.toggle_context_menu();
                            }
                            });
                            ui.add_space(8.0);

                            // 8. Generate CTA Button
                            let gen_btn = primary_button(
                                ui,
                                "btn_generate_docx",
                                "✨ Buat Dokumen Word (.docx)",
                                Vec2::new(ui.available_width(), 44.0),
                                !busy,
                            )
                            .on_hover_text("Ekspor ke Dokumen Word (Ctrl+S)");
                            mark_interactive(&gen_btn, hit_interactive);
                            if gen_btn.clicked() {
                                self.start_generate_docx(&ctx);
                            }

                            if self.is_processing {
                                ui.add_space(4.0);
                                let cancel_btn = secondary_button(
                                    ui,
                                    "btn_cancel_proc",
                                    "⛔ Batal Proses",
                                    Vec2::new(ui.available_width(), 34.0),
                                    true,
                                    Some(DANGER_RED),
                                );
                                mark_interactive(&cancel_btn, hit_interactive);
                                if cancel_btn.clicked() {
                                    self.cancel_flag.store(true, Ordering::Relaxed);
                                }
                            }

                            inner_clip
                        });

                    if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                        if outer_sb_rect.contains(p) && p.x >= sb_out.inner.right() - 4.0 {
                            *hit_interactive = true;
                        }
                    }
                });
            });
    }

    fn render_separator_controls(&mut self, ui: &mut Ui, hit_interactive: &mut bool) {
        let enabled = !self.is_processing
            && self.file_dialog_rx.is_none()
            && self.active_dialog.is_none()
            && self.preview_modal_id.is_none()
            && !self.is_shortcuts_open
            && !self.grid_drag.is_dragging;
        let selected: Vec<usize> = self
            .images
            .iter()
            .enumerate()
            .filter_map(|(index, image)| image.is_selected.then_some(index))
            .collect();
        ui.horizontal_wrapped(|ui| {
            let add = secondary_button(ui, "add_separator", "Tambah Separator",
                Vec2::new(0.0, 30.0), enabled && !self.images.is_empty(), Some(ACCENT_SKY))
                .on_hover_text("Tambah setelah gambar terpilih terakhir; tanpa pilihan, tambah di akhir. Bisa ditambahkan berulang kali.");
            mark_interactive(&add, hit_interactive);
            if add.clicked() {
                self.add_separator(selected.last().map_or(self.images.len(), |index| index + 1));
            }
            let before = secondary_button(ui, "add_separator_before", "Sebelum Pilihan",
                Vec2::new(0.0, 30.0), enabled && !selected.is_empty(), None)
                .on_hover_text("Tambah separator sebelum gambar terpilih pertama");
            mark_interactive(&before, hit_interactive);
            if before.clicked() {
                self.add_separator(selected[0]);
            }
            ui.label(RichText::new(format!("{} separator · {} terpilih", self.separators.items.len(), selected.len()))
                .small().color(TEXT_MUTED));
        });
        ui.label(RichText::new("Geser garis untuk memindahkan separator; klik Hapus pada garis untuk menghapusnya.")
            .small().color(TEXT_MUTED));
        ui.add_space(6.0);
    }

    fn render_main_area(&mut self, ui: &mut Ui, input_blocked: bool, hit_interactive: &mut bool) {
        let ctx = ui.ctx().clone();
        let busy = self.file_dialog_rx.is_some() || self.is_processing;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_WINDOW)
                    .inner_margin(Margin {
                        left: 16,
                        right: 8,
                        top: 16,
                        bottom: 16,
                    }),
            )
            .show(ui, |ui| {
                let has_selection = self.images.iter().any(|i| i.is_selected);
                let has_items = !self.images.is_empty();
                let can_reorder = !busy;
                let can_sort = self.images.len() >= 2 && can_reorder;
                let can_move_up = can_reorder
                    && has_selection
                    && !self.images.first().map(|i| i.is_selected).unwrap_or(false);
                let can_move_down = can_reorder
                    && has_selection
                    && !self.images.last().map(|i| i.is_selected).unwrap_or(false);

                // Row 1: Primary Image List Toolbar
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

                    let b = secondary_button(
                        ui,
                        "tb_add_files",
                        "➕ Tambah File",
                        Vec2::new(0.0, 30.0),
                        !busy,
                        None,
                    )
                    .on_hover_text("Tambah File Gambar (Ctrl+O)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.add_files_dialog(&ctx);
                    }

                    let b = secondary_button(
                        ui,
                        "tb_add_folder",
                        "📁 Tambah Folder",
                        Vec2::new(0.0, 30.0),
                        !busy,
                        None,
                    )
                    .on_hover_text("Tambah Folder Gambar (Ctrl+F)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.add_folder_dialog(&ctx);
                    }

                    let b = secondary_button(
                        ui,
                        "tb_undo",
                        "↩ Undo",
                        Vec2::new(0.0, 30.0),
                        !busy && !self.undo_stack.is_empty(),
                        None,
                    )
                    .on_hover_text("Batal Tindakan Terakhir (Ctrl+Z)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.undo();
                    }

                    let b = secondary_button(
                        ui,
                        "tb_redo",
                        "↪ Redo",
                        Vec2::new(0.0, 30.0),
                        !busy && !self.redo_stack.is_empty(),
                        None,
                    )
                    .on_hover_text("Ulangi Tindakan (Ctrl+Y)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.redo();
                    }

                    let b = secondary_button(
                        ui,
                        "tb_up",
                        "⬆ Naik",
                        Vec2::new(0.0, 30.0),
                        can_move_up,
                        None,
                    )
                    .on_hover_text("Pindahkan Gambar Naik (Alt+↑)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.move_up();
                    }

                    let b = secondary_button(
                        ui,
                        "tb_down",
                        "⬇ Turun",
                        Vec2::new(0.0, 30.0),
                        can_move_down,
                        None,
                    )
                    .on_hover_text("Pindahkan Gambar Turun (Alt+↓)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.move_down();
                    }

                    let b = secondary_button(
                        ui,
                        "tb_delete",
                        "🗑 Hapus",
                        Vec2::new(0.0, 30.0),
                        !busy && has_selection,
                        None,
                    )
                    .on_hover_text("Hapus Gambar Terpilih (Delete)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.remove_selected();
                    }

                    let b = secondary_button(
                        ui,
                        "tb_clear",
                        "🧹 Kosongkan",
                        Vec2::new(0.0, 30.0),
                        !busy && has_items,
                        None,
                    )
                    .on_hover_text("Kosongkan Seluruh Daftar (Ctrl+Delete)");
                    mark_interactive(&b, hit_interactive);
                    if b.clicked() {
                        self.clear_all();
                    }
                });

                ui.add_space(6.0);

                // Row 2: Project Save/Load & Sort by Time Toolbar
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

                    let b_save_proj = secondary_button(
                        ui,
                        "tb_save_project",
                        "💾 Simpan Proyek",
                        Vec2::new(0.0, 30.0),
                        !busy && has_items,
                        Some(ACCENT_SKY),
                    )
                    .on_hover_text(
                        "Simpan urutan & gambar proyek: Ringan (.adgl), Folder Lengkap, atau Arsip Terkompresi Tinggi (.adgp) (Ctrl+Shift+S)",
                    );
                    mark_interactive(&b_save_proj, hit_interactive);
                    if b_save_proj.clicked() {
                        self.open_save_project_modal();
                    }

                    let b_load_proj = secondary_button(
                        ui,
                        "tb_load_project",
                        "📂 Muat Proyek",
                        Vec2::new(0.0, 30.0),
                        !busy,
                        Some(Color32::from_rgb(0x34, 0xD3, 0x99)),
                    )
                    .on_hover_text(
                        "Muat file proyek (.adgp / .adgl / proyek.adgc) beserta urutan gambar & pengaturannya (Ctrl+L)",
                    );
                    mark_interactive(&b_load_proj, hit_interactive);
                    if b_load_proj.clicked() {
                        self.open_load_project_dialog(&ctx);
                    }

                    let b_asc = secondary_button(
                        ui,
                        "tb_sort_time_asc",
                        "🕒 Urutkan Waktu: Terlama → Terbaru",
                        Vec2::new(0.0, 30.0),
                        can_sort,
                        None,
                    )
                    .on_hover_text(
                        "Urutkan gambar berdasarkan waktu file, dari paling awal ke paling akhir",
                    );
                    mark_interactive(&b_asc, hit_interactive);
                    if b_asc.clicked() {
                        self.sort_by_time(false);
                    }

                    let b_desc = secondary_button(
                        ui,
                        "tb_sort_time_desc",
                        "🕘 Urutkan Waktu: Terbaru → Terlama",
                        Vec2::new(0.0, 30.0),
                        can_sort,
                        None,
                    )
                    .on_hover_text(
                        "Urutkan gambar berdasarkan waktu file, dari paling akhir ke paling awal",
                    );
                    mark_interactive(&b_desc, hit_interactive);
                    if b_desc.clicked() {
                        self.sort_by_time(true);
                    }
                });

                ui.add_space(8.0);

                self.render_separator_controls(ui, hit_interactive);

                // Optional Recovery Banner if previous session was closed before exporting
                if let Some(snap) = self.recoverable_session.clone() {
                    let mut do_restore = false;
                    let mut do_dismiss = false;
                    egui::Frame::new()
                        .fill(Color32::from_rgb(0x17, 0x25, 0x54))
                        .stroke(Stroke::new(1.0, ACCENT_BLUE_LIGHT))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "💡 Sesi sebelumnya belum sempat diekspor ({} gambar).",
                                        snap.image_paths.len()
                                    ))
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let btn_dismiss = secondary_button(
                                        ui,
                                        "btn_dismiss_rec",
                                        "✕ Abaikan",
                                        Vec2::new(78.0, 26.0),
                                        !busy,
                                        None,
                                    );
                                    mark_interactive(&btn_dismiss, hit_interactive);
                                    if btn_dismiss.clicked() {
                                        do_dismiss = true;
                                    }

                                    let btn_restore = primary_button(
                                        ui,
                                        "btn_restore_rec",
                                        "🔄 Pulihkan Sesi",
                                        Vec2::new(126.0, 26.0),
                                        !busy,
                                    );
                                    mark_interactive(&btn_restore, hit_interactive);
                                    if btn_restore.clicked() {
                                        do_restore = true;
                                    }
                                });
                            });
                        });
                    if do_restore {
                        let count = self.restore_from_snapshot(&snap, &ctx, true);
                        self.status_text = format!(
                            "🔄 Berhasil memulihkan {} gambar dari sesi sebelumnya.",
                            count
                        );
                    } else if do_dismiss {
                        self.recoverable_session = None;
                        clear_session_snapshot();
                    }
                    ui.add_space(8.0);
                }

                // Row 3: Image Grid Container
                let avail = ui.available_size();
                egui::Frame::new()
                    .fill(crate::theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, BORDER_DEFAULT))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(
                            (avail.x - 18.0).max(100.0),
                            (avail.y - 18.0).max(100.0),
                        ));

                        let blocked = input_blocked || self.is_processing || self.active_dialog.is_some()
                            || Popup::is_any_open(&ctx);
                        let grid_res = render_image_grid(
                            ui,
                            &mut self.images,
                            &mut self.last_selected_id,
                            self.preview_columns,
                            &mut self.grid_drag,
                            blocked,
                            &mut self.separators,
                        );

                        if grid_res.pointer_over_interactive {
                            *hit_interactive = true;
                        }

                        match grid_res.action {
                            GridAction::None => {}
                            GridAction::SelectionInteracted => {
                                Self::surrender_focused_input(&ctx);
                                self.schedule_session_save();
                            }
                            GridAction::OpenPreview(id) => {
                                Self::surrender_focused_input(&ctx);
                                self.open_preview_modal(id, &ctx);
                            }
                            GridAction::AddSeparator(position) => self.add_separator(position),
                            GridAction::RemoveSeparator(id) => self.remove_separator(id),
                            GridAction::CommitBatchDrag {
                                initial_snapshot,
                                initial_separators,
                                moved_count,
                                anchor_name,
                            } => {
                                Self::surrender_focused_input(&ctx);
                                if self.push_edit_undo_snapshot(initial_snapshot, initial_separators) {
                                    self.has_unexported_work = true;
                                    self.persist_live_session();
                                    self.status_text = if moved_count == 0 {
                                        "Separator dipindahkan. Urutan gambar dan format DOCX tidak berubah.".to_owned()
                                    } else if moved_count > 1 {
                                        format!(
                                            "Urutan {} gambar berhasil dipindahkan.",
                                            moved_count
                                        )
                                    } else {
                                        format!(
                                            "Urutan gambar '{}' berhasil dipindahkan.",
                                            anchor_name
                                        )
                                    };
                                }
                            }
                        }
                    });
            });
    }
}

fn poll_worker_result<T>(rx: &mut Option<Receiver<T>>) -> Option<Result<T, mpsc::TryRecvError>> {
    let outcome = rx.as_ref()?.try_recv();
    if matches!(outcome, Err(mpsc::TryRecvError::Empty)) {
        return None;
    }
    *rx = None;
    Some(outcome)
}

fn is_bundled_project_image_path(path: &Path, cache_root: &Path) -> bool {
    if path.starts_with(cache_root) {
        return true;
    }
    path.ancestors().skip(1).take(2).any(|p| {
        p.file_name().and_then(|n| n.to_str()) == Some("images")
            && p.parent()
                .map(|proj_dir| proj_dir.join(FOLDER_CONFIG_FILENAME).is_file())
                .unwrap_or(false)
    })
}

fn strip_order_prefix(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() > 5 && bytes[0..4].iter().all(|b| b.is_ascii_digit()) && bytes[4] == b'_' {
        &name[5..]
    } else {
        name
    }
}

fn mark_interactive(resp: &Response, flag: &mut bool) {
    if resp.hovered() || resp.clicked() || resp.is_pointer_button_down_on() {
        *flag = true;
    }
}

impl eframe::App for DocxApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Non-blocking guard against accidental close while DOCX export or Project Save/Load is running
        if ctx.input(|i| i.viewport().close_requested())
            && self.is_processing
            && !self.allow_immediate_close
            && !is_os_shutdown_requested()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if !self.close_after_processing {
                self.active_dialog = Some(AppDialog::ConfirmCloseWhileProcessing);
            }
        }

        self.poll_background_channels(&ctx);
        if self.allow_immediate_close {
            return;
        }
        self.handle_shortcuts_and_drops(&ctx);
        self.flush_pending_persistence(&ctx, false);

        let popup_open = Popup::is_any_open(&ctx);
        let modal_open = self.active_dialog.is_some()
            || self.preview_modal_id.is_some()
            || self.is_shortcuts_open
            || self.file_dialog_rx.is_some();
        let input_blocked = modal_open || popup_open;

        let mut hit_interactive = false;
        let mut hit_text_input = false;

        self.render_header(ui, &mut hit_interactive);
        self.render_footer(ui);
        self.render_sidebar(ui, &mut hit_interactive, &mut hit_text_input);
        self.render_main_area(ui, input_blocked, &mut hit_interactive);

        if !input_blocked
            && !ctx.egui_is_using_pointer()
            && ctx.input(|i| i.pointer.primary_pressed())
        {
            if !hit_text_input {
                Self::surrender_focused_input(&ctx);
            }
            if !hit_interactive {
                self.deselect_all();
            }
        }

        render_preview_modal(self, &ctx);
        render_shortcuts_modal(self, &ctx);
        render_app_dialog(self, &ctx);
        if self.is_processing {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        cleanup_registered_temp_docx();

        if self.settings_dirty_at.is_some() {
            self.persist_settings();
        }

        if !self.images.is_empty() && self.has_unexported_work {
            let mut snap = build_live_snapshot(
                &self.images,
                true,
                &self.output_path,
                self.output_path_customized,
                &self.separators,
            );
            snap.unclean_exit = is_os_shutdown_requested();
            save_session_snapshot(&snap);
        } else if self.recoverable_session.is_none() {
            clear_session_snapshot();
        }
    }
}

pub fn load_embedded_window_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../app_icon.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}
