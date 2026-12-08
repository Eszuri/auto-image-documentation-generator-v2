use crate::image_item::{
    decode_oriented_image, format_file_size, is_supported_image, ImageItem,
};
use crate::session::{
    is_os_shutdown_requested, load_session_snapshot, register_active_temp_docx,
    unregister_active_temp_docx,
};
use crate::settings::{app_data_dir, atomic_write_file};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const EXT_LIGHTWEIGHT: &str = "adgl";
pub const EXT_FOLDER_CONFIG: &str = "adgc";
pub const EXT_COMPRESSED: &str = "adgp";
pub const FOLDER_CONFIG_FILENAME: &str = "proyek.adgc";

const ADGP_MAGIC: &[u8; 8] = b"ADGP\x00\x01\x00\x00";
const ADGL_HEADER: &str = "ADGL_V01\n";
const ADGC_HEADER: &str = "ADGC_V01\n";

/// Target JPEG quality for full-resolution photo compression in `.adgp` mode:
/// achieves ~65%-75% size reduction on raw camera JPEGs (e.g. 30 MB -> ~9-10 MB)
/// while keeping 100% of original pixel dimensions (`width x height` untouched).
const FULL_RES_PHOTO_JPEG_QUALITY: u8 = 74;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectSaveMode {
    /// Option 1: Stores image order, paths, and document settings only (`.adgl`).
    Lightweight,
    /// Option 2: Dedicated project folder containing `proyek.adgc` + copied original image files.
    FullFolder,
    /// Option 3: Single custom high-compression `.adgp` archive preserving 100% original resolution.
    FullCompressed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettingsSnapshot {
    pub selected_dimension_mode_index: usize,
    pub dimension_cm: f64,
    pub selected_unit_index: usize,
    pub selected_layout_index: usize,
    pub selected_margin_index: usize,
    pub preview_columns: usize,
    pub output_path: String,
    pub output_path_customized: bool,
}

impl Default for ProjectSettingsSnapshot {
    fn default() -> Self {
        Self {
            selected_dimension_mode_index: 0,
            dimension_cm: 15.0,
            selected_unit_index: 0,
            selected_layout_index: 0,
            selected_margin_index: 0,
            preview_columns: 4,
            output_path: String::new(),
            output_path_customized: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectImageEntry {
    pub order_index: usize,
    pub file_name: String,
    pub original_path: String,
    pub bundled_rel_path: Option<String>,
    pub file_time_unix_ms: u64,
    pub original_width: u32,
    pub original_height: u32,
    pub is_selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectManifest {
    pub format_version: u32,
    pub save_mode: ProjectSaveMode,
    pub saved_unix_ms: u64,
    pub settings: ProjectSettingsSnapshot,
    pub entries: Vec<ProjectImageEntry>,
}

#[derive(Debug, Clone)]
pub struct MissingProjectEntry {
    pub order_number: usize, // 1-based position in the saved project
    pub file_name: String,
    pub expected_path: String,
}

#[derive(Debug, Clone)]
pub struct SaveProjectSummary {
    pub mode: ProjectSaveMode,
    pub target_path: PathBuf,
    pub image_count: usize,
    pub original_bytes: u64,
    pub saved_bytes: u64,
    /// Updated on-disk image paths when Mode 2 overwrites/relocates into its dedicated folder
    pub relocated_paths: Option<Vec<PathBuf>>,
}

#[derive(Debug)]
pub struct LoadedProjectData {
    pub source_path: PathBuf,
    pub mode: ProjectSaveMode,
    pub settings: ProjectSettingsSnapshot,
    pub loaded_items: Vec<(PathBuf, ProjectImageEntry)>,
    pub missing_entries: Vec<MissingProjectEntry>,
    pub total_saved_count: usize,
}

#[derive(Debug)]
pub enum ProjectError {
    Cancelled,
    Io(String),
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Proses penyimpanan/pemuatan proyek dibatalkan."),
            Self::Io(msg) => write!(f, "{}", msg),
        }
    }
}

pub fn project_cache_root() -> PathBuf {
    app_data_dir().join("project_cache")
}

/// Cleans up old extracted `.adgp` cache directories from previous closed sessions,
/// while preserving any cache directory still referenced by an active crash-recovery snapshot.
pub fn cleanup_stale_project_caches() {
    let root = project_cache_root();
    if !root.is_dir() {
        return;
    }

    let mut protected_dirs: HashSet<PathBuf> = HashSet::new();
    if let Some(snap) = load_session_snapshot() {
        for raw in &snap.image_paths {
            let p = PathBuf::from(raw);
            if let Ok(rel) = p.strip_prefix(&root) {
                if let Some(first_comp) = rel.components().next() {
                    protected_dirs.insert(root.join(first_comp.as_os_str()));
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !protected_dirs.contains(&path) {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

/// Checks if `path` is a saved project file (`.adgl`, `.adgp`, `.adgc`) or a Mode-2 project folder.
pub fn detect_project_target(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            ext.as_str(),
            EXT_LIGHTWEIGHT | EXT_FOLDER_CONFIG | EXT_COMPRESSED
        ) {
            return Some(path.to_path_buf());
        }
    } else if path.is_dir() {
        let cfg = path.join(FOLDER_CONFIG_FILENAME);
        if cfg.is_file() {
            return Some(cfg);
        }
    }
    None
}

fn system_time_to_unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn unix_ms_to_system_time(ms: u64) -> Option<SystemTime> {
    (ms > 0).then(|| UNIX_EPOCH + Duration::from_millis(ms))
}

fn sanitize_filename_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "gambar".to_string()
    } else {
        trimmed.to_string()
    }
}

fn replace_ext(file_name: &str, new_ext: &str) -> String {
    let p = Path::new(file_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("gambar");
    format!("{}.{}", sanitize_filename_component(stem), new_ext)
}

pub fn save_project<F>(
    mode: ProjectSaveMode,
    target_path: &Path,
    images: &[ImageItem],
    settings: ProjectSettingsSnapshot,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<SaveProjectSummary, ProjectError>
where
    F: FnMut(u8) + Send,
{
    if images.is_empty() {
        return Err(ProjectError::Io(
            "Tidak ada gambar dalam daftar untuk disimpan.".to_string(),
        ));
    }

    match mode {
        ProjectSaveMode::Lightweight => {
            save_lightweight_project(target_path, images, settings, &mut on_progress)
        }
        ProjectSaveMode::FullFolder => {
            save_full_folder_project(target_path, images, settings, cancel_flag, &mut on_progress)
        }
        ProjectSaveMode::FullCompressed => save_compressed_archive_project(
            target_path,
            images,
            settings,
            cancel_flag,
            &mut on_progress,
        ),
    }
}

fn save_lightweight_project<F>(
    target_path: &Path,
    images: &[ImageItem],
    settings: ProjectSettingsSnapshot,
    on_progress: &mut F,
) -> Result<SaveProjectSummary, ProjectError>
where
    F: FnMut(u8),
{
    let mut final_path = target_path.to_path_buf();
    if final_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| !e.eq_ignore_ascii_case(EXT_LIGHTWEIGHT))
        .unwrap_or(true)
    {
        final_path.set_extension(EXT_LIGHTWEIGHT);
    }

    let mut original_bytes = 0u64;
    let mut entries = Vec::with_capacity(images.len());
    for (idx, item) in images.iter().enumerate() {
        if let Ok(meta) = fs::metadata(&item.file_path) {
            original_bytes += meta.len();
        }
        entries.push(ProjectImageEntry {
            order_index: idx,
            file_name: item.file_name.clone(),
            original_path: item.file_path.to_string_lossy().into_owned(),
            bundled_rel_path: None,
            file_time_unix_ms: system_time_to_unix_ms(item.file_time),
            original_width: item.original_width,
            original_height: item.original_height,
            is_selected: item.is_selected,
        });
    }

    let manifest = ProjectManifest {
        format_version: 1,
        save_mode: ProjectSaveMode::Lightweight,
        saved_unix_ms: system_time_to_unix_ms(SystemTime::now()),
        settings,
        entries,
    };

    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| ProjectError::Io(format!("Gagal membuat data proyek: {}", e)))?;
    let mut payload = String::with_capacity(ADGL_HEADER.len() + json.len());
    payload.push_str(ADGL_HEADER);
    payload.push_str(&json);

    atomic_write_file(&final_path, payload.as_bytes())
        .map_err(|e| ProjectError::Io(format!("Gagal menulis file proyek ringan: {}", e)))?;

    on_progress(100);

    Ok(SaveProjectSummary {
        mode: ProjectSaveMode::Lightweight,
        target_path: final_path,
        image_count: images.len(),
        original_bytes,
        saved_bytes: payload.len() as u64,
        relocated_paths: None,
    })
}

fn save_full_folder_project<F>(
    target_dir_raw: &Path,
    images: &[ImageItem],
    settings: ProjectSettingsSnapshot,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<SaveProjectSummary, ProjectError>
where
    F: FnMut(u8),
{
    // If user typed `NamaProyek.adgc` or `NamaProyek`, ensure we create a clean dedicated folder
    let project_dir = if target_dir_raw
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            e.eq_ignore_ascii_case(EXT_FOLDER_CONFIG)
                || e.eq_ignore_ascii_case(EXT_LIGHTWEIGHT)
                || e.eq_ignore_ascii_case(EXT_COMPRESSED)
        })
        .unwrap_or(false)
    {
        target_dir_raw.with_extension("")
    } else {
        target_dir_raw.to_path_buf()
    };

    fs::create_dir_all(&project_dir).map_err(|e| {
        ProjectError::Io(format!(
            "Gagal membuat folder proyek '{}': {}",
            project_dir.to_string_lossy(),
            e
        ))
    })?;

    // Stage into `.images_staging_<pid>` first so overwriting an already-open Mode 2 folder
    // NEVER deletes source files before copying completes!
    let staging_dir = project_dir.join(format!(".images_staging_{}", std::process::id()));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)
        .map_err(|e| ProjectError::Io(format!("Gagal menyiapkan folder staging: {}", e)))?;

    let total = images.len();
    let mut original_bytes = 0u64;
    let mut copied_bytes = 0u64;
    let mut entries = Vec::with_capacity(total);
    let mut final_rel_names = Vec::with_capacity(total);

    let copy_res: Result<(), ProjectError> = (|| {
        for (idx, item) in images.iter().enumerate() {
            if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
                return Err(ProjectError::Cancelled);
            }

            let safe_name = sanitize_filename_component(&item.file_name);
            let bundled_filename = format!("{:04}_{}", idx + 1, safe_name);
            let staged_file = staging_dir.join(&bundled_filename);

            let bytes = fs::copy(&item.file_path, &staged_file).map_err(|e| {
                ProjectError::Io(format!(
                    "Gagal menyalin gambar '{}': {}",
                    item.file_path.to_string_lossy(),
                    e
                ))
            })?;
            original_bytes += bytes;
            copied_bytes += bytes;

            let rel_path = format!("images/{}", bundled_filename);
            final_rel_names.push(bundled_filename);
            entries.push(ProjectImageEntry {
                order_index: idx,
                file_name: item.file_name.clone(),
                original_path: item.file_path.to_string_lossy().into_owned(),
                bundled_rel_path: Some(rel_path),
                file_time_unix_ms: system_time_to_unix_ms(item.file_time),
                original_width: item.original_width,
                original_height: item.original_height,
                is_selected: item.is_selected,
            });

            let pct = (((idx + 1) as f64 / total as f64) * 95.0).round() as u8;
            on_progress(pct.min(95));
        }
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let manifest = ProjectManifest {
        format_version: 1,
        save_mode: ProjectSaveMode::FullFolder,
        saved_unix_ms: system_time_to_unix_ms(SystemTime::now()),
        settings,
        entries,
    };

    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| ProjectError::Io(format!("Gagal serialisasi konfigurasi proyek: {}", e)))?;
    let mut cfg_payload = String::with_capacity(ADGC_HEADER.len() + json.len());
    cfg_payload.push_str(ADGC_HEADER);
    cfg_payload.push_str(&json);

    let final_images_dir = project_dir.join("images");
    let backup_images_dir = project_dir.join(format!(".images_old_{}", std::process::id()));
    if backup_images_dir.exists() {
        let _ = fs::remove_dir_all(&backup_images_dir);
    }

    if final_images_dir.exists() {
        if let Err(e) = fs::rename(&final_images_dir, &backup_images_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(ProjectError::Io(format!(
                "Gagal memperbarui folder gambar proyek: {}",
                e
            )));
        }
    }

    if let Err(e) = fs::rename(&staging_dir, &final_images_dir) {
        if backup_images_dir.exists() {
            let _ = fs::rename(&backup_images_dir, &final_images_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(ProjectError::Io(format!(
            "Gagal memfinalisasi folder gambar proyek: {}",
            e
        )));
    }

    let _ = fs::remove_dir_all(&backup_images_dir);

    let cfg_path = project_dir.join(FOLDER_CONFIG_FILENAME);
    atomic_write_file(&cfg_path, cfg_payload.as_bytes())
        .map_err(|e| ProjectError::Io(format!("Gagal menulis file konfigurasi proyek: {}", e)))?;

    copied_bytes += cfg_payload.len() as u64;
    let relocated: Vec<PathBuf> = final_rel_names
        .into_iter()
        .map(|n| final_images_dir.join(n))
        .collect();

    on_progress(100);

    Ok(SaveProjectSummary {
        mode: ProjectSaveMode::FullFolder,
        target_path: project_dir,
        image_count: total,
        original_bytes,
        saved_bytes: copied_bytes,
        relocated_paths: Some(relocated),
    })
}

struct CompressedBlob {
    idx: usize,
    rel_path: String,
    original_len: u64,
    actual_w: u32,
    actual_h: u32,
    bytes: Vec<u8>,
}

fn inspect_format_and_orientation(path: &Path) -> (Option<ImageFormat>, Orientation) {
    if let Ok(reader) = ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
        let fmt = reader.format();
        if let Ok(mut dec) = reader.into_decoder() {
            let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
            return (fmt, ori);
        }
        return (fmt, Orientation::NoTransforms);
    }
    (ImageFormat::from_path(path).ok(), Orientation::NoTransforms)
}

/// Multi-candidate full-resolution image compressor:
/// - 100% preserves exact pixel dimensions (`width x height` never downscaled).
/// - Transparent images: Lossless WebP (VP8L) vs raw bytes (picks smaller, 100% lossless RGBA).
/// - Opaque screenshots/PNG/BMP/WebP: evaluates BOTH Lossless WebP (VP8L) AND high-efficiency
///   full-res JPEG (`Q=74`, stripped EXIF MakerNote/thumbnail bloat), plus raw bytes, picking smallest!
/// - Camera JPEGs: compares full-res optimized JPEG (`Q=74`, upright EXIF baked) vs raw bytes,
///   shrinking typical 30 MB camera photo folders down to ~8-10 MB at full native resolution.
fn compress_single_image_full_res(idx: usize, item: &ImageItem) -> Result<CompressedBlob, String> {
    let raw_bytes = fs::read(&item.file_path).map_err(|e| {
        format!(
            "Gagal membaca gambar '{}': {}",
            item.file_path.to_string_lossy(),
            e
        )
    })?;
    let original_len = raw_bytes.len() as u64;
    let (detected_fmt, orientation) = inspect_format_and_orientation(&item.file_path);

    let orig_ext = item
        .file_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp"))
        .unwrap_or_else(|| "jpg".to_string());

    // Keep GIF untouched so animated GIF frames are never lost; solid Zlib Level-9 compresses it next
    if detected_fmt == Some(ImageFormat::Gif) {
        let bundled = format!(
            "images/{:04}_{}",
            idx + 1,
            replace_ext(&item.file_name, "gif")
        );
        return Ok(CompressedBlob {
            idx,
            rel_path: bundled,
            original_len,
            actual_w: item.original_width,
            actual_h: item.original_height,
            bytes: raw_bytes,
        });
    }

    let (dyn_img, _, _) = decode_oriented_image(&item.file_path).map_err(|e| {
        format!(
            "Gagal mendekode gambar '{}': {}",
            item.file_name, e
        )
    })?;
    let (w, h) = (dyn_img.width(), dyn_img.height());

    let has_alpha_pixels =
        dyn_img.color().has_alpha() && dyn_img.to_rgba8().pixels().any(|px| px[3] < 255);

    let mut best_ext = orig_ext.as_str();
    let mut best_bytes: Option<Vec<u8>> = None;

    // Can we keep raw_bytes as the baseline ceiling so we NEVER enlarge an already-tiny image?
    // Yes whenever orientation needs no baking and format is not uncompressed BMP!
    let can_keep_raw =
        orientation == Orientation::NoTransforms && detected_fmt != Some(ImageFormat::Bmp);

    if has_alpha_pixels {
        let rgba = dyn_img.to_rgba8();
        let mut webp_buf = Vec::new();
        if WebPEncoder::new_lossless(&mut webp_buf)
            .encode(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
            .is_ok()
            && !webp_buf.is_empty()
        {
            best_ext = "webp";
            best_bytes = Some(webp_buf);
        }
    } else {
        let rgb = dyn_img.to_rgb8();

        // Candidate 1: Full-resolution optimized JPEG (strips camera EXIF bloat + 4:2:2 DCT)
        let mut jpg_buf = Vec::new();
        let mut jpg_enc = JpegEncoder::new_with_quality(&mut jpg_buf, FULL_RES_PHOTO_JPEG_QUALITY);
        if jpg_enc.encode_image(&rgb).is_ok() && !jpg_buf.is_empty() {
            best_ext = "jpg";
            best_bytes = Some(jpg_buf);
        }

        // Candidate 2: For non-JPEG inputs (PNG screenshots, diagrams, UI, BMP, WebP),
        // also compete against 100% lossless VP8L WebP — often 2x-5x smaller than JPEG on sharp graphics!
        if detected_fmt != Some(ImageFormat::Jpeg) {
            let mut webp_buf = Vec::new();
            if WebPEncoder::new_lossless(&mut webp_buf)
                .encode(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
                .is_ok()
                && !webp_buf.is_empty()
            {
                let beats_current = best_bytes
                    .as_ref()
                    .map(|cur| webp_buf.len() <= cur.len())
                    .unwrap_or(true);
                if beats_current {
                    best_ext = "webp";
                    best_bytes = Some(webp_buf);
                }
            }
        }
    }

    let (chosen_ext, chosen_bytes) = match best_bytes {
        Some(candidate) if !can_keep_raw || candidate.len() < raw_bytes.len() => {
            (best_ext.to_string(), candidate)
        }
        _ => (orig_ext, raw_bytes),
    };

    let rel_path = format!(
        "images/{:04}_{}",
        idx + 1,
        replace_ext(&item.file_name, &chosen_ext)
    );

    Ok(CompressedBlob {
        idx,
        rel_path,
        original_len,
        actual_w: w,
        actual_h: h,
        bytes: chosen_bytes,
    })
}

fn save_compressed_archive_project<F>(
    target_path_raw: &Path,
    images: &[ImageItem],
    settings: ProjectSettingsSnapshot,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<SaveProjectSummary, ProjectError>
where
    F: FnMut(u8) + Send,
{
    let mut final_path = target_path_raw.to_path_buf();
    if final_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| !e.eq_ignore_ascii_case(EXT_COMPRESSED))
        .unwrap_or(true)
    {
        final_path.set_extension(EXT_COMPRESSED);
    }

    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| ProjectError::Io(e.to_string()))?;
        }
    }

    let total = images.len();
    let done_counter = AtomicUsize::new(0);
    let progress_cb = std::sync::Mutex::new(&mut *on_progress);

    // Phase 1 (0% .. 90%): Parallel full-resolution multi-candidate image compression across all CPU cores
    let par_results: Vec<Result<CompressedBlob, ProjectError>> = images
        .par_iter()
        .enumerate()
        .map(|(idx, item)| {
            if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
                return Err(ProjectError::Cancelled);
            }
            let blob = compress_single_image_full_res(idx, item).map_err(ProjectError::Io)?;
            if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
                return Err(ProjectError::Cancelled);
            }
            let finished = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
            let pct = (((finished as f64) / (total as f64)) * 90.0).round() as u8;
            if let Ok(mut cb) = progress_cb.lock() {
                cb(pct.min(90));
            }
            Ok(blob)
        })
        .collect();

    let mut blobs = Vec::with_capacity(total);
    for res in par_results {
        blobs.push(res?);
    }
    blobs.sort_by_key(|b| b.idx);

    let original_bytes: u64 = blobs.iter().map(|b| b.original_len).sum();
    let mut entries = Vec::with_capacity(total);
    for (item, blob) in images.iter().zip(blobs.iter()) {
        entries.push(ProjectImageEntry {
            order_index: blob.idx,
            file_name: item.file_name.clone(),
            original_path: item.file_path.to_string_lossy().into_owned(),
            bundled_rel_path: Some(blob.rel_path.clone()),
            file_time_unix_ms: system_time_to_unix_ms(item.file_time),
            original_width: blob.actual_w,
            original_height: blob.actual_h,
            is_selected: item.is_selected,
        });
    }

    let manifest = ProjectManifest {
        format_version: 1,
        save_mode: ProjectSaveMode::FullCompressed,
        saved_unix_ms: system_time_to_unix_ms(SystemTime::now()),
        settings,
        entries,
    };
    let manifest_bytes =
        serde_json::to_vec(&manifest).map_err(|e| ProjectError::Io(e.to_string()))?;

    // Phase 2 (90% .. 100%): Pack into custom `ADGP\x00\x01\x00\x00` solid Level-9 Zlib stream atomically
    let tmp_path = final_path.with_extension("adgp.tmp");
    register_active_temp_docx(&tmp_path);

    let write_res: Result<(), ProjectError> = (|| {
        let file = File::create(&tmp_path).map_err(|e| ProjectError::Io(e.to_string()))?;
        let mut buf_writer = BufWriter::with_capacity(256 * 1024, file);

        buf_writer
            .write_all(ADGP_MAGIC)
            .map_err(|e| ProjectError::Io(e.to_string()))?;
        buf_writer
            .write_all(&original_bytes.to_le_bytes())
            .map_err(|e| ProjectError::Io(e.to_string()))?;

        let mut encoder = ZlibEncoder::new(buf_writer, Compression::best());

        let manifest_len = manifest_bytes.len() as u32;
        encoder
            .write_all(&manifest_len.to_le_bytes())
            .map_err(|e| ProjectError::Io(e.to_string()))?;
        encoder
            .write_all(&manifest_bytes)
            .map_err(|e| ProjectError::Io(e.to_string()))?;

        let count_u32 = blobs.len() as u32;
        encoder
            .write_all(&count_u32.to_le_bytes())
            .map_err(|e| ProjectError::Io(e.to_string()))?;

        for (i, blob) in blobs.iter().enumerate() {
            if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
                return Err(ProjectError::Cancelled);
            }
            let name_bytes = blob.rel_path.as_bytes();
            encoder
                .write_all(&(name_bytes.len() as u32).to_le_bytes())
                .map_err(|e| ProjectError::Io(e.to_string()))?;
            encoder
                .write_all(name_bytes)
                .map_err(|e| ProjectError::Io(e.to_string()))?;
            encoder
                .write_all(&(blob.bytes.len() as u64).to_le_bytes())
                .map_err(|e| ProjectError::Io(e.to_string()))?;
            encoder
                .write_all(&blob.bytes)
                .map_err(|e| ProjectError::Io(e.to_string()))?;

            let pct = 90 + (((i + 1) as f64 / total as f64) * 9.0).round() as u8;
            on_progress(pct.min(99));
        }

        let mut finished_writer = encoder
            .finish()
            .map_err(|e| ProjectError::Io(e.to_string()))?;
        finished_writer
            .flush()
            .map_err(|e| ProjectError::Io(e.to_string()))?;
        if let Ok(inner_file) = finished_writer.into_inner() {
            let _ = inner_file.sync_all();
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        unregister_active_temp_docx();
        return Err(err);
    }

    if final_path.exists() {
        if let Err(e) = fs::remove_file(&final_path) {
            let _ = fs::remove_file(&tmp_path);
            unregister_active_temp_docx();
            return Err(ProjectError::Io(format!(
                "Gagal menimpa file proyek tujuan: {}",
                e
            )));
        }
    }

    if let Err(e) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        unregister_active_temp_docx();
        return Err(ProjectError::Io(e.to_string()));
    }
    unregister_active_temp_docx();

    let saved_bytes = fs::metadata(&final_path)
        .map(|m| m.len())
        .unwrap_or(0);
    on_progress(100);

    Ok(SaveProjectSummary {
        mode: ProjectSaveMode::FullCompressed,
        target_path: final_path,
        image_count: total,
        original_bytes,
        saved_bytes,
        relocated_paths: None,
    })
}

pub fn load_project(path: &Path) -> Result<LoadedProjectData, ProjectError> {
    if path.is_dir() {
        let cfg_inside = path.join(FOLDER_CONFIG_FILENAME);
        if cfg_inside.is_file() {
            return load_text_manifest_project(&cfg_inside);
        }
        return Err(ProjectError::Io(format!(
            "Folder '{}' tidak berisi file proyek '{}'.",
            path.to_string_lossy(),
            FOLDER_CONFIG_FILENAME
        )));
    }

    if !path.is_file() {
        return Err(ProjectError::Io(format!(
            "File proyek tidak ditemukan: {}",
            path.to_string_lossy()
        )));
    }

    // Detect binary `ADGP` magic header first (works regardless of file extension)
    let mut head = [0u8; 8];
    if let Ok(mut f) = File::open(path) {
        if f.read_exact(&mut head).is_ok() && &head == ADGP_MAGIC {
            return load_compressed_archive_project(path);
        }
    }

    load_text_manifest_project(path)
}

fn load_text_manifest_project(cfg_path: &Path) -> Result<LoadedProjectData, ProjectError> {
    let raw = fs::read_to_string(cfg_path).map_err(|e| {
        ProjectError::Io(format!(
            "Gagal membaca file proyek '{}': {}",
            cfg_path.to_string_lossy(),
            e
        ))
    })?;

    let trimmed = raw.trim_start_matches('\u{FEFF}').trim_start();
    let json_slice = trimmed
        .strip_prefix(ADGL_HEADER)
        .or_else(|| trimmed.strip_prefix("ADGL_V01\r\n"))
        .or_else(|| trimmed.strip_prefix(ADGC_HEADER))
        .or_else(|| trimmed.strip_prefix("ADGC_V01\r\n"))
        .unwrap_or(trimmed);

    let mut manifest: ProjectManifest = serde_json::from_str(json_slice).map_err(|e| {
        ProjectError::Io(format!(
            "Format file proyek tidak valid atau rusak: {}",
            e
        ))
    })?;

    manifest.entries.sort_by_key(|e| e.order_index);
    let base_dir = cfg_path.parent().unwrap_or_else(|| Path::new("."));
    let total_saved_count = manifest.entries.len();

    let mut loaded_items = Vec::with_capacity(total_saved_count);
    let mut missing_entries = Vec::new();

    for (idx, entry) in manifest.entries.into_iter().enumerate() {
        let mut resolved: Option<PathBuf> = None;

        if let Some(ref rel) = entry.bundled_rel_path {
            let candidate = base_dir.join(rel);
            if candidate.is_file() && is_supported_image(&candidate) {
                resolved = Some(candidate);
            }
        }

        if resolved.is_none() && !entry.original_path.trim().is_empty() {
            let orig = PathBuf::from(&entry.original_path);
            if orig.is_file() && is_supported_image(&orig) {
                resolved = Some(orig);
            }
        }

        if let Some(valid_path) = resolved {
            loaded_items.push((valid_path, entry));
        } else {
            let expected = if manifest.save_mode == ProjectSaveMode::FullFolder {
                entry
                    .bundled_rel_path
                    .as_ref()
                    .map(|r| base_dir.join(r).to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.original_path.clone())
            } else {
                entry.original_path.clone()
            };
            missing_entries.push(MissingProjectEntry {
                order_number: idx + 1,
                file_name: entry.file_name,
                expected_path: expected,
            });
        }
    }

    Ok(LoadedProjectData {
        source_path: cfg_path.to_path_buf(),
        mode: manifest.save_mode,
        settings: manifest.settings,
        loaded_items,
        missing_entries,
        total_saved_count,
    })
}

fn read_exact_u32<R: Read>(r: &mut R) -> Result<u32, ProjectError> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| ProjectError::Io(format!("Arsip proyek terpotong/rusak: {}", e)))?;
    Ok(u32::from_le_bytes(b))
}

fn read_exact_u64<R: Read>(r: &mut R) -> Result<u64, ProjectError> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)
        .map_err(|e| ProjectError::Io(format!("Arsip proyek terpotong/rusak: {}", e)))?;
    Ok(u64::from_le_bytes(b))
}

fn load_compressed_archive_project(archive_path: &Path) -> Result<LoadedProjectData, ProjectError> {
    let file = File::open(archive_path).map_err(|e| {
        ProjectError::Io(format!(
            "Gagal membuka arsip proyek '{}': {}",
            archive_path.to_string_lossy(),
            e
        ))
    })?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);

    let mut magic = [0u8; 8];
    reader
        .read_exact(&mut magic)
        .map_err(|_| ProjectError::Io("Header arsip proyek (.adgp) tidak valid.".to_string()))?;
    if &magic != ADGP_MAGIC {
        return Err(ProjectError::Io(
            "File bukan arsip proyek AutoDocxGenerator (.adgp) yang valid.".to_string(),
        ));
    }

    let _orig_total_hint = read_exact_u64(&mut reader)?;
    let mut decoder = ZlibDecoder::new(reader);

    let manifest_len = read_exact_u32(&mut decoder)? as usize;
    if manifest_len == 0 || manifest_len > 64 * 1024 * 1024 {
        return Err(ProjectError::Io(
            "Ukuran metadata arsip proyek tidak valid atau rusak.".to_string(),
        ));
    }
    let mut manifest_buf = vec![0u8; manifest_len];
    decoder
        .read_exact(&mut manifest_buf)
        .map_err(|e| ProjectError::Io(format!("Gagal mengekstrak metadata proyek: {}", e)))?;

    let mut manifest: ProjectManifest = serde_json::from_slice(&manifest_buf)
        .map_err(|e| ProjectError::Io(format!("Metadata arsip proyek rusak: {}", e)))?;
    manifest.entries.sort_by_key(|e| e.order_index);

    let blob_count = read_exact_u32(&mut decoder)? as usize;
    if blob_count > 50_000 {
        return Err(ProjectError::Io(
            "Jumlah gambar dalam arsip melebihi batas aman.".to_string(),
        ));
    }

    let unique_cache_dir = project_cache_root().join(format!(
        "proj_{}_{}",
        system_time_to_unix_ms(SystemTime::now()),
        std::process::id()
    ));
    let extract_images_dir = unique_cache_dir.join("images");
    fs::create_dir_all(&extract_images_dir)
        .map_err(|e| ProjectError::Io(format!("Gagal membuat direktori ekstraksi: {}", e)))?;

    let mut extracted_map = std::collections::HashMap::with_capacity(blob_count);

    let extract_res: Result<(), ProjectError> = (|| {
        for _ in 0..blob_count {
            let name_len = read_exact_u32(&mut decoder)? as usize;
            if name_len == 0 || name_len > 4096 {
                return Err(ProjectError::Io(
                    "Nama file dalam arsip proyek tidak valid.".to_string(),
                ));
            }
            let mut name_buf = vec![0u8; name_len];
            decoder
                .read_exact(&mut name_buf)
                .map_err(|e| ProjectError::Io(format!("Arsip proyek rusak: {}", e)))?;
            let rel_str = String::from_utf8(name_buf)
                .map_err(|_| ProjectError::Io("Encoding nama file arsip tidak valid.".to_string()))?;

            let data_len = read_exact_u64(&mut decoder)?;
            if data_len > 512 * 1024 * 1024 {
                return Err(ProjectError::Io(
                    "Ukuran gambar dalam arsip melebihi batas maksimum (512 MB).".to_string(),
                ));
            }

            // Security: strictly extract basename only into `extract_images_dir` (blocks `..` traversal)
            let safe_leaf = Path::new(&rel_str)
                .file_name()
                .and_then(|n| n.to_str())
                .map(sanitize_filename_component)
                .unwrap_or_else(|| "gambar.jpg".to_string());
            let dest_path = extract_images_dir.join(safe_leaf);

            {
                let out_file =
                    File::create(&dest_path).map_err(|e| ProjectError::Io(e.to_string()))?;
                let mut out_writer = BufWriter::with_capacity(128 * 1024, out_file);
                let mut take_stream = (&mut decoder).take(data_len);
                let copied = std::io::copy(&mut take_stream, &mut out_writer)
                    .map_err(|e| ProjectError::Io(format!("Gagal mengekstrak gambar: {}", e)))?;
                if copied != data_len {
                    return Err(ProjectError::Io(
                        "Data gambar dalam arsip proyek terpotong.".to_string(),
                    ));
                }
                out_writer
                    .flush()
                    .map_err(|e| ProjectError::Io(e.to_string()))?;
            }

            extracted_map.insert(rel_str, dest_path);
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&unique_cache_dir);
        return Err(err);
    }

    let total_saved_count = manifest.entries.len();
    let mut loaded_items = Vec::with_capacity(total_saved_count);
    let mut missing_entries = Vec::new();

    for (idx, entry) in manifest.entries.into_iter().enumerate() {
        let found = entry
            .bundled_rel_path
            .as_ref()
            .and_then(|rel| extracted_map.get(rel).cloned())
            .filter(|p| p.is_file());

        if let Some(extracted_path) = found {
            loaded_items.push((extracted_path, entry));
        } else {
            missing_entries.push(MissingProjectEntry {
                order_number: idx + 1,
                file_name: entry.file_name,
                expected_path: entry.original_path,
            });
        }
    }

    Ok(LoadedProjectData {
        source_path: archive_path.to_path_buf(),
        mode: ProjectSaveMode::FullCompressed,
        settings: manifest.settings,
        loaded_items,
        missing_entries,
        total_saved_count,
    })
}

pub fn format_compression_report(summary: &SaveProjectSummary) -> String {
    match summary.mode {
        ProjectSaveMode::Lightweight => format!(
            "Mode Ringan (.adgl) • {} gambar • Ukuran file proyek: {}",
            summary.image_count,
            format_file_size(summary.saved_bytes)
        ),
        ProjectSaveMode::FullFolder => format!(
            "Mode Lengkap (Folder) • {} gambar disalin • Total ukuran: {}",
            summary.image_count,
            format_file_size(summary.saved_bytes)
        ),
        ProjectSaveMode::FullCompressed => {
            if summary.original_bytes > 0 && summary.saved_bytes < summary.original_bytes {
                let saved_pct = ((summary.original_bytes - summary.saved_bytes) as f64
                    / summary.original_bytes as f64)
                    * 100.0;
                format!(
                    "Ukuran asli: {} → Terkompresi: {} (Hemat {:.1}% • Resolusi asli 100% utuh)",
                    format_file_size(summary.original_bytes),
                    format_file_size(summary.saved_bytes),
                    saved_pct
                )
            } else {
                format!(
                    "Arsip Terkompresi (.adgp) • {} gambar • Ukuran: {} (Resolusi asli 100% utuh)",
                    summary.image_count,
                    format_file_size(summary.saved_bytes)
                )
            }
        }
    }
}
