use crate::image_item::{
    canonical_dedup_key, decode_oriented_image, format_file_size, is_supported_image, ImageItem,
};
use crate::session::{
    is_os_shutdown_requested, process_is_running, protected_session_image_paths,
    register_active_temp_docx, unregister_active_temp_docx,
};
use crate::settings::{app_data_dir, commit_staged_file, create_staged_file};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const EXT_LIGHTWEIGHT: &str = "adgl";
pub const EXT_FOLDER_CONFIG: &str = "adgc";
pub const EXT_COMPRESSED: &str = "adgp";
pub const FOLDER_CONFIG_FILENAME: &str = "proyek.adgc";

const ADGP_MAGIC: &[u8; 8] = b"ADGP\x00\x01\x00\x00";
const ADGL_HEADER: &str = "ADGL_V01\n";
const ADGC_HEADER: &str = "ADGC_V01\n";
const MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_COUNT: usize = 50_000;
const MAX_BLOB_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_BLOB_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_BLOB_NAME_BYTES: usize = 4096;
const STREAM_CHUNK_BYTES: usize = 128 * 1024;
static DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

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
    pub image_separators: Vec<usize>,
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
            image_separators: Vec::new(),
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
    /// Stable item IDs and updated on-disk paths for Mode 2 relocation.
    pub relocated_paths: Option<Vec<(u64, PathBuf)>>,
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

impl From<io::Error> for ProjectError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn check_cancel(cancel_flag: &AtomicBool) -> Result<(), ProjectError> {
    if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
        Err(ProjectError::Cancelled)
    } else {
        Ok(())
    }
}

/// Owns only a newly created directory, never a pre-existing cache or generation.
struct OwnedDirectory {
    path: PathBuf,
    keep: bool,
}

impl OwnedDirectory {
    fn create(parent: &Path, prefix: &str) -> Result<Self, ProjectError> {
        fs::create_dir_all(parent)?;
        loop {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let sequence = DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                "{}_{}_{}_{}",
                prefix,
                nanos,
                sequence,
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, keep: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Drop for OwnedDirectory {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct StagedProjectFile {
    path: PathBuf,
    committed: bool,
    registered: bool,
}

impl StagedProjectFile {
    fn create(target: &Path, registered: bool) -> Result<(Self, File), ProjectError> {
        let (path, file) = create_staged_file(target)?;
        if registered {
            register_active_temp_docx(&path);
        }
        Ok((
            Self {
                path,
                committed: false,
                registered,
            },
            file,
        ))
    }

    fn commit(mut self, target: &Path, cancel_flag: &AtomicBool) -> Result<(), ProjectError> {
        check_cancel(cancel_flag)?;
        commit_staged_file(&self.path, target)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedProjectFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
        if self.registered {
            unregister_active_temp_docx();
        }
    }
}

fn copy_cancellable<R: Read, W: Write, F: FnMut(u64)>(
    reader: &mut R,
    writer: &mut W,
    limit: u64,
    cancel_flag: &AtomicBool,
    mut on_bytes: F,
) -> Result<u64, ProjectError> {
    let mut buffer = [0u8; STREAM_CHUNK_BYTES];
    let mut copied = 0u64;
    loop {
        check_cancel(cancel_flag)?;
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        copied = copied
            .checked_add(count as u64)
            .filter(|&n| n <= limit)
            .ok_or_else(|| ProjectError::Io("Ukuran data proyek melebihi batas aman.".into()))?;
        writer.write_all(&buffer[..count])?;
        on_bytes(copied);
    }
    check_cancel(cancel_flag)?;
    Ok(copied)
}

fn read_exact_cancellable<R: Read>(
    reader: &mut R,
    bytes: &mut [u8],
    cancel_flag: &AtomicBool,
) -> Result<(), ProjectError> {
    for chunk in bytes.chunks_mut(STREAM_CHUNK_BYTES) {
        check_cancel(cancel_flag)?;
        reader.read_exact(chunk)?;
    }
    check_cancel(cancel_flag)
}

fn read_bounded_file<F: FnMut(u64)>(
    path: &Path,
    limit: u64,
    cancel_flag: &AtomicBool,
    on_bytes: F,
) -> Result<Vec<u8>, ProjectError> {
    check_cancel(cancel_flag)?;
    let mut file = File::open(path)?;
    if file.metadata()?.len() > limit {
        return Err(ProjectError::Io(
            "Ukuran file proyek/gambar melebihi batas aman.".into(),
        ));
    }
    let mut bytes = Vec::new();
    copy_cancellable(&mut file, &mut bytes, limit, cancel_flag, on_bytes)?;
    Ok(bytes)
}

fn commit_payload(
    target: &Path,
    payload: &[u8],
    cancel_flag: &AtomicBool,
) -> Result<(), ProjectError> {
    check_cancel(cancel_flag)?;
    let (staged, mut file) = StagedProjectFile::create(target, false)?;
    copy_cancellable(
        &mut &payload[..],
        &mut file,
        MAX_METADATA_BYTES as u64,
        cancel_flag,
        |_| {},
    )?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    staged.commit(target, cancel_flag)
}

pub fn project_cache_root() -> PathBuf {
    app_data_dir().join("project_cache")
}

fn cache_owner_pid(name: &str) -> Option<u32> {
    let (nonce, pid) = name.strip_prefix("proj_")?.rsplit_once('_')?;
    let parts: Vec<_> = nonce.split('_').collect();
    if !(1..=2).contains(&parts.len())
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()))
        || !pid.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    pid.parse::<u32>().ok().filter(|&pid| pid != 0)
}

/// Preserve all recovery snapshots and every live process's load/spool caches.
pub fn cleanup_stale_project_caches() {
    let root = project_cache_root();
    let mut protected_dirs = HashSet::new();
    for path in protected_session_image_paths() {
        let resolved = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        for ancestor in path.ancestors().chain(resolved.ancestors()) {
            protected_dirs.insert(canonical_dedup_key(ancestor));
        }
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(pid) = entry.file_name().to_str().and_then(cache_owner_pid) else {
                continue;
            };
            if entry
                .file_type()
                .map(|t| t.is_dir() && !t.is_symlink())
                .unwrap_or(false)
                && !protected_dirs.contains(&canonical_dedup_key(&path))
                && !process_is_running(pid)
            {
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
    if ms == 0 {
        None
    } else {
        UNIX_EPOCH.checked_add(Duration::from_millis(ms))
    }
}

fn sanitize_filename_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
    if trimmed.is_empty() {
        return "gambar".to_string();
    }
    // Windows device names remain special even with an extension.
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(*prefix)
            .map(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
            .unwrap_or(false)
    }) {
        format!("_{}", trimmed)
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

fn bundled_leaf(rel: &str) -> Result<String, ProjectError> {
    let parts: Vec<_> = rel.split(['/', '\\']).collect();
    if rel.len() > MAX_BLOB_NAME_BYTES
        || parts.len() < 2
        || parts[0] != "images"
        || parts.iter().any(|part| {
            part.is_empty() || *part == "." || *part == ".." || part.contains([':', '\0'])
        })
    {
        return Err(ProjectError::Io(
            "Nama/path gambar bundel tidak valid.".into(),
        ));
    }
    Ok(sanitize_filename_component(parts.last().unwrap()))
}

fn validate_manifest(manifest: &ProjectManifest) -> Result<(), ProjectError> {
    if manifest.format_version != 1 {
        return Err(ProjectError::Io(
            "Versi format proyek tidak didukung.".into(),
        ));
    }
    if manifest.entries.len() > MAX_IMAGE_COUNT {
        return Err(ProjectError::Io(
            "Jumlah gambar proyek melebihi batas aman.".into(),
        ));
    }
    let mut names = HashSet::new();
    let mut leaves = HashSet::new();
    for entry in &manifest.entries {
        match &entry.bundled_rel_path {
            Some(rel) => {
                let leaf = bundled_leaf(rel)?;
                if manifest.save_mode == ProjectSaveMode::FullCompressed
                    && (!names.insert(rel) || !leaves.insert(leaf.to_lowercase()))
                {
                    return Err(ProjectError::Io(
                        "Nama gambar bundel duplikat/bertabrakan.".into(),
                    ));
                }
            }
            None if manifest.save_mode != ProjectSaveMode::Lightweight => {
                return Err(ProjectError::Io(
                    "Path gambar bundel tidak ditemukan dalam metadata.".into(),
                ));
            }
            None => {}
        }
    }
    Ok(())
}

fn serialize_manifest(manifest: &ProjectManifest, header: &str) -> Result<Vec<u8>, ProjectError> {
    validate_manifest(manifest)?;
    let mut payload = header.as_bytes().to_vec();
    // Bound serialization as well as deserialization, including any text header.
    struct LimitedMetadata<'a>(&'a mut Vec<u8>);
    impl Write for LimitedMetadata<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > MAX_METADATA_BYTES.saturating_sub(self.0.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Metadata proyek terlalu besar.",
                ));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(&mut LimitedMetadata(&mut payload), manifest)
        .map_err(|e| ProjectError::Io(format!("Gagal membuat metadata proyek: {}", e)))?;
    Ok(payload)
}

fn add_blob_size(total: u64, data_len: u64) -> Result<u64, ProjectError> {
    if data_len > MAX_BLOB_BYTES {
        return Err(ProjectError::Io(
            "Ukuran gambar dalam arsip melebihi batas maksimum (512 MiB).".into(),
        ));
    }
    total
        .checked_add(data_len)
        .filter(|&n| n <= MAX_TOTAL_BLOB_BYTES)
        .ok_or_else(|| {
            ProjectError::Io("Total gambar dalam arsip melebihi batas maksimum (8 GiB).".into())
        })
}

pub fn project_save_target(mode: ProjectSaveMode, target_path: &Path) -> PathBuf {
    match mode {
        ProjectSaveMode::Lightweight => {
            let mut path = target_path.to_path_buf();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| !e.eq_ignore_ascii_case(EXT_LIGHTWEIGHT))
                .unwrap_or(true)
            {
                path.set_extension(EXT_LIGHTWEIGHT);
            }
            path
        }
        ProjectSaveMode::FullFolder => {
            if target_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| {
                    e.eq_ignore_ascii_case(EXT_FOLDER_CONFIG)
                        || e.eq_ignore_ascii_case(EXT_LIGHTWEIGHT)
                        || e.eq_ignore_ascii_case(EXT_COMPRESSED)
                })
                .unwrap_or(false)
            {
                target_path.with_extension("")
            } else {
                target_path.to_path_buf()
            }
        }
        ProjectSaveMode::FullCompressed => {
            let mut path = target_path.to_path_buf();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| !e.eq_ignore_ascii_case(EXT_COMPRESSED))
                .unwrap_or(true)
            {
                path.set_extension(EXT_COMPRESSED);
            }
            path
        }
    }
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
    check_cancel(cancel_flag)?;
    if images.is_empty() || images.len() > MAX_IMAGE_COUNT {
        return Err(ProjectError::Io(
            "Jumlah gambar proyek harus antara 1 dan 50.000.".to_string(),
        ));
    }

    match mode {
        ProjectSaveMode::Lightweight => {
            save_lightweight_project(target_path, images, settings, cancel_flag, &mut on_progress)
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
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<SaveProjectSummary, ProjectError>
where
    F: FnMut(u8),
{
    let final_path = project_save_target(ProjectSaveMode::Lightweight, target_path);

    let mut original_bytes = 0u64;
    let mut entries = Vec::with_capacity(images.len());
    for (idx, item) in images.iter().enumerate() {
        check_cancel(cancel_flag)?;
        if let Ok(meta) = fs::metadata(&item.file_path) {
            original_bytes = original_bytes.saturating_add(meta.len());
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

    let payload = serialize_manifest(&manifest, ADGL_HEADER)?;
    on_progress(95);
    commit_payload(&final_path, &payload, cancel_flag)?;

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
    let project_dir = project_save_target(ProjectSaveMode::FullFolder, target_dir_raw);

    check_cancel(cancel_flag)?;
    let mut generation = OwnedDirectory::create(&project_dir.join("images"), "gen")?;
    let generation_name = generation
        .path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let total = images.len();
    let mut copied_bytes = 0u64;
    let mut entries = Vec::with_capacity(total);
    let mut relocated = Vec::with_capacity(total);

    for (idx, item) in images.iter().enumerate() {
        check_cancel(cancel_flag)?;
        let bundled_filename = format!(
            "{:04}_{}",
            idx + 1,
            sanitize_filename_component(&item.file_name)
        );
        let rel_path = format!("images/{}/{}", generation_name, bundled_filename);
        bundled_leaf(&rel_path)?;
        let dest = generation.path.join(&bundled_filename);
        let mut source = File::open(&item.file_path)?;
        let source_len = source.metadata()?.len().max(1);
        let mut output = File::options().write(true).create_new(true).open(&dest)?;
        let bytes = copy_cancellable(&mut source, &mut output, u64::MAX, cancel_flag, |copied| {
            let fraction = (copied as f64 / source_len as f64).min(1.0);
            on_progress((((idx as f64 + fraction) / total as f64) * 95.0) as u8);
        })?;
        output.flush()?;
        output.sync_all()?;
        copied_bytes = copied_bytes
            .checked_add(bytes)
            .ok_or_else(|| ProjectError::Io("Total ukuran gambar terlalu besar.".into()))?;
        relocated.push((item.id, dest));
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
        on_progress((((idx + 1) as f64 / total as f64) * 95.0) as u8);
    }

    let manifest = ProjectManifest {
        format_version: 1,
        save_mode: ProjectSaveMode::FullFolder,
        saved_unix_ms: system_time_to_unix_ms(SystemTime::now()),
        settings,
        entries,
    };
    let cfg_payload = serialize_manifest(&manifest, ADGC_HEADER)?;
    commit_payload(
        &project_dir.join(FOLDER_CONFIG_FILENAME),
        &cfg_payload,
        cancel_flag,
    )?;
    // Retain older generations/legacy images: undo and concurrent readers may still reference them.
    generation.keep = true;
    on_progress(100);

    Ok(SaveProjectSummary {
        mode: ProjectSaveMode::FullFolder,
        target_path: project_dir,
        image_count: total,
        original_bytes: copied_bytes,
        saved_bytes: copied_bytes.saturating_add(cfg_payload.len() as u64),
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
/// - Opaque screenshots/PNG/BMP/WebP: evaluates lossless WebP, lossy full-resolution
///   JPEG (`Q=74`, stripped EXIF), and raw bytes, choosing the smallest candidate.
/// - Camera JPEGs: compares lossy full-resolution JPEG (`Q=74`, upright EXIF baked) vs raw bytes.
fn compress_single_image_full_res(
    idx: usize,
    item: &ImageItem,
    cancel_flag: &AtomicBool,
) -> Result<CompressedBlob, ProjectError> {
    let raw_bytes = read_bounded_file(&item.file_path, MAX_BLOB_BYTES, cancel_flag, |_| {})?;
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

    check_cancel(cancel_flag)?;
    let (dyn_img, _, _) = decode_oriented_image(&item.file_path).map_err(|e| {
        ProjectError::Io(format!(
            "Gagal mendekode gambar '{}': {}",
            item.file_name, e
        ))
    })?;
    check_cancel(cancel_flag)?;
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

        check_cancel(cancel_flag)?;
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

    check_cancel(cancel_flag)?;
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
    let final_path = project_save_target(ProjectSaveMode::FullCompressed, target_path_raw);

    check_cancel(cancel_flag)?;
    let spool = OwnedDirectory::create(&project_cache_root(), "proj")?;
    struct SpooledBlob {
        rel_path: String,
        path: PathBuf,
        data_len: u64,
    }
    let total = images.len();
    let mut original_bytes = 0u64;
    let mut total_blob_bytes = 0u64;
    let mut blobs = Vec::with_capacity(total);
    let mut entries = Vec::with_capacity(total);

    // Compress/spool one image at a time: memory scales with an image, not the collection.
    for (idx, item) in images.iter().enumerate() {
        check_cancel(cancel_flag)?;
        let blob = compress_single_image_full_res(idx, item, cancel_flag)?;
        check_cancel(cancel_flag)?;
        bundled_leaf(&blob.rel_path)?;
        let data_len = blob.bytes.len() as u64;
        total_blob_bytes = add_blob_size(total_blob_bytes, data_len)?;
        original_bytes = original_bytes
            .checked_add(blob.original_len)
            .ok_or_else(|| ProjectError::Io("Total ukuran gambar terlalu besar.".into()))?;
        let path = spool.path.join(format!("{}.blob", idx));
        let mut file = File::options().write(true).create_new(true).open(&path)?;
        copy_cancellable(
            &mut blob.bytes.as_slice(),
            &mut file,
            MAX_BLOB_BYTES,
            cancel_flag,
            |_| {},
        )?;
        file.flush()?;
        file.sync_all()?;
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
        blobs.push(SpooledBlob {
            rel_path: blob.rel_path,
            path,
            data_len,
        });
        on_progress((((idx + 1) as f64 / total as f64) * 90.0) as u8);
    }

    let manifest = ProjectManifest {
        format_version: 1,
        save_mode: ProjectSaveMode::FullCompressed,
        saved_unix_ms: system_time_to_unix_ms(SystemTime::now()),
        settings,
        entries,
    };
    let manifest_bytes = serialize_manifest(&manifest, "")?;
    check_cancel(cancel_flag)?;
    let (staged, file) = StagedProjectFile::create(&final_path, true)?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    writer.write_all(ADGP_MAGIC)?;
    writer.write_all(&original_bytes.to_le_bytes())?;
    let mut encoder = ZlibEncoder::new(writer, Compression::best());
    encoder.write_all(&(manifest_bytes.len() as u32).to_le_bytes())?;
    copy_cancellable(
        &mut manifest_bytes.as_slice(),
        &mut encoder,
        MAX_METADATA_BYTES as u64,
        cancel_flag,
        |_| {},
    )?;
    encoder.write_all(&(blobs.len() as u32).to_le_bytes())?;

    for (idx, blob) in blobs.iter().enumerate() {
        check_cancel(cancel_flag)?;
        let name_bytes = blob.rel_path.as_bytes();
        encoder.write_all(&(name_bytes.len() as u32).to_le_bytes())?;
        encoder.write_all(name_bytes)?;
        encoder.write_all(&blob.data_len.to_le_bytes())?;
        let mut source = File::open(&blob.path)?;
        let copied = copy_cancellable(
            &mut source,
            &mut encoder,
            blob.data_len,
            cancel_flag,
            |copied| {
                let fraction = copied as f64 / blob.data_len.max(1) as f64;
                on_progress(90 + (((idx as f64 + fraction) / total as f64) * 9.0) as u8);
            },
        )?;
        if copied != blob.data_len {
            return Err(ProjectError::Io("Data spool gambar terpotong.".into()));
        }
    }
    check_cancel(cancel_flag)?;
    let mut writer = encoder.finish()?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    let saved_bytes = writer.get_ref().metadata()?.len();
    drop(writer);
    on_progress(99);
    staged.commit(&final_path, cancel_flag)?;
    drop(spool);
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

pub fn load_project<F: FnMut(u8)>(
    path: &Path,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<LoadedProjectData, ProjectError> {
    check_cancel(cancel_flag)?;
    on_progress(0);
    check_cancel(cancel_flag)?;
    if path.is_dir() {
        let cfg_inside = path.join(FOLDER_CONFIG_FILENAME);
        if cfg_inside.is_file() {
            return load_text_manifest_project(&cfg_inside, cancel_flag, &mut on_progress);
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

    // Detect binary ADGP magic regardless of extension.
    let mut head = [0u8; 8];
    let mut file = File::open(path)?;
    let compressed = file.read_exact(&mut head).is_ok() && &head == ADGP_MAGIC;
    drop(file);
    check_cancel(cancel_flag)?;
    if compressed {
        load_compressed_archive_project(path, cancel_flag, &mut on_progress)
    } else {
        load_text_manifest_project(path, cancel_flag, &mut on_progress)
    }
}

fn load_text_manifest_project<F: FnMut(u8)>(
    cfg_path: &Path,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<LoadedProjectData, ProjectError> {
    let file_len = fs::metadata(cfg_path)?.len().max(1);
    let bytes = read_bounded_file(cfg_path, MAX_METADATA_BYTES as u64, cancel_flag, |read| {
        on_progress(((read as f64 / file_len as f64).min(1.0) * 20.0) as u8);
    })?;
    let raw = String::from_utf8(bytes)
        .map_err(|e| ProjectError::Io(format!("Encoding metadata proyek tidak valid: {}", e)))?;

    let trimmed = raw.trim_start_matches('\u{FEFF}').trim_start();
    let json_slice = trimmed
        .strip_prefix(ADGL_HEADER)
        .or_else(|| trimmed.strip_prefix("ADGL_V01\r\n"))
        .or_else(|| trimmed.strip_prefix(ADGC_HEADER))
        .or_else(|| trimmed.strip_prefix("ADGC_V01\r\n"))
        .unwrap_or(trimmed);

    let mut manifest: ProjectManifest = serde_json::from_str(json_slice).map_err(|e| {
        ProjectError::Io(format!("Format file proyek tidak valid atau rusak: {}", e))
    })?;

    check_cancel(cancel_flag)?;
    validate_manifest(&manifest)?;
    if manifest.save_mode == ProjectSaveMode::FullCompressed {
        return Err(ProjectError::Io(
            "Metadata arsip harus dimuat dari berkas ADGP.".into(),
        ));
    }
    manifest.entries.sort_by_key(|e| e.order_index);
    let base_dir = cfg_path.parent().unwrap_or_else(|| Path::new("."));
    let total_saved_count = manifest.entries.len();

    let mut loaded_items = Vec::with_capacity(total_saved_count);
    let mut missing_entries = Vec::new();

    for (idx, entry) in manifest.entries.into_iter().enumerate() {
        check_cancel(cancel_flag)?;
        let mut resolved: Option<PathBuf> = None;

        if let Some(ref rel) = entry.bundled_rel_path {
            let candidate = base_dir.join(rel.replace('\\', "/"));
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
        on_progress(20 + (((idx + 1) as f64 / total_saved_count as f64) * 79.0) as u8);
    }
    on_progress(100);
    check_cancel(cancel_flag)?;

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

fn load_compressed_archive_project<F: FnMut(u8)>(
    archive_path: &Path,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<LoadedProjectData, ProjectError> {
    check_cancel(cancel_flag)?;
    let file = File::open(archive_path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut magic = [0u8; 8];
    read_exact_cancellable(&mut reader, &mut magic, cancel_flag)?;
    if &magic != ADGP_MAGIC {
        return Err(ProjectError::Io(
            "Header arsip proyek (.adgp) tidak valid.".into(),
        ));
    }
    let _orig_total_hint = read_exact_u64(&mut reader)?;
    let mut decoder = ZlibDecoder::new(reader);
    let manifest_len = read_exact_u32(&mut decoder)? as usize;
    if manifest_len == 0 || manifest_len > MAX_METADATA_BYTES {
        return Err(ProjectError::Io(
            "Ukuran metadata arsip proyek tidak valid.".into(),
        ));
    }
    let mut manifest_buf = vec![0u8; manifest_len];
    read_exact_cancellable(&mut decoder, &mut manifest_buf, cancel_flag)?;
    let mut manifest: ProjectManifest = serde_json::from_slice(&manifest_buf)
        .map_err(|e| ProjectError::Io(format!("Metadata arsip proyek rusak: {}", e)))?;
    drop(manifest_buf);
    check_cancel(cancel_flag)?;
    validate_manifest(&manifest)?;
    if manifest.save_mode != ProjectSaveMode::FullCompressed {
        return Err(ProjectError::Io(
            "Mode metadata arsip proyek tidak sesuai.".into(),
        ));
    }
    manifest.entries.sort_by_key(|e| e.order_index);
    let expected_names: HashSet<String> = manifest
        .entries
        .iter()
        .filter_map(|entry| entry.bundled_rel_path.clone())
        .collect();
    let blob_count = read_exact_u32(&mut decoder)? as usize;
    if blob_count > MAX_IMAGE_COUNT || blob_count != expected_names.len() {
        return Err(ProjectError::Io(
            "Jumlah gambar arsip tidak sesuai metadata/batas aman.".into(),
        ));
    }
    on_progress(10);
    check_cancel(cancel_flag)?;
    let mut cache = OwnedDirectory::create(&project_cache_root(), "proj")?;
    let extract_images_dir = cache.path.join("images");
    fs::create_dir(&extract_images_dir)?;
    let mut extracted_map = HashMap::with_capacity(blob_count);
    let mut extracted_leaves = HashSet::with_capacity(blob_count);
    let mut total_bytes = 0u64;

    for idx in 0..blob_count {
        check_cancel(cancel_flag)?;
        let name_len = read_exact_u32(&mut decoder)? as usize;
        if name_len == 0 || name_len > MAX_BLOB_NAME_BYTES {
            return Err(ProjectError::Io(
                "Nama file dalam arsip proyek tidak valid.".into(),
            ));
        }
        let mut name_buf = vec![0u8; name_len];
        read_exact_cancellable(&mut decoder, &mut name_buf, cancel_flag)?;
        let rel = String::from_utf8(name_buf)
            .map_err(|_| ProjectError::Io("Encoding nama file arsip tidak valid.".into()))?;
        let safe_leaf = bundled_leaf(&rel)?;
        if !expected_names.contains(&rel)
            || extracted_map.contains_key(&rel)
            || !extracted_leaves.insert(safe_leaf.to_lowercase())
        {
            return Err(ProjectError::Io(
                "Gambar arsip duplikat, bertabrakan, atau tidak direferensikan.".into(),
            ));
        }
        let data_len = read_exact_u64(&mut decoder)?;
        total_bytes = add_blob_size(total_bytes, data_len)?;
        let dest = extract_images_dir.join(safe_leaf);
        let output = File::options().write(true).create_new(true).open(&dest)?;
        let mut writer = BufWriter::with_capacity(STREAM_CHUNK_BYTES, output);
        let copied = copy_cancellable(
            &mut (&mut decoder).take(data_len),
            &mut writer,
            data_len,
            cancel_flag,
            |copied| {
                let fraction = copied as f64 / data_len.max(1) as f64;
                on_progress(10 + (((idx as f64 + fraction) / blob_count as f64) * 85.0) as u8);
            },
        )?;
        if copied != data_len {
            return Err(ProjectError::Io(
                "Data gambar dalam arsip proyek terpotong.".into(),
            ));
        }
        writer.flush()?;
        writer.get_ref().sync_all()?;
        extracted_map.insert(rel, dest);
    }
    check_cancel(cancel_flag)?;
    // Read through the zlib trailer so corrupt checksums/trailing payload cannot look successful.
    if decoder.read(&mut [0u8; 1])? != 0 {
        return Err(ProjectError::Io(
            "Arsip proyek berisi data tambahan yang tidak direferensikan.".into(),
        ));
    }
    let total_saved_count = manifest.entries.len();
    let mut loaded_items = Vec::with_capacity(total_saved_count);
    for entry in manifest.entries {
        check_cancel(cancel_flag)?;
        let path = entry
            .bundled_rel_path
            .as_ref()
            .and_then(|rel| extracted_map.remove(rel))
            .ok_or_else(|| {
                ProjectError::Io("Gambar metadata tidak ditemukan dalam arsip.".into())
            })?;
        loaded_items.push((path, entry));
    }
    on_progress(100);
    check_cancel(cancel_flag)?;
    cache.keep = true;
    Ok(LoadedProjectData {
        source_path: archive_path.to_path_buf(),
        mode: ProjectSaveMode::FullCompressed,
        settings: manifest.settings,
        loaded_items,
        missing_entries: Vec::new(),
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
