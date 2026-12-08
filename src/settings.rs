use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct UserSettings {
    pub image_dimension_value: f64,
    pub selected_dimension_mode_index: usize,
    pub use_inches: bool,
    pub selected_layout_index: usize,
    pub selected_margin_index: usize,
    pub output_path: String,
    pub preview_columns: usize,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            image_dimension_value: 15.0,
            selected_dimension_mode_index: 0,
            use_inches: false,
            selected_layout_index: 0,
            selected_margin_index: 0,
            output_path: default_output_path(),
            preview_columns: 4,
        }
    }
}

pub fn default_documents_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let docs = PathBuf::from(&profile).join("Documents");
        if docs.is_dir() {
            return docs;
        }
        return PathBuf::from(profile);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn default_output_path() -> String {
    default_documents_dir()
        .join("Dokumentasi_Gambar.docx")
        .to_string_lossy()
        .into_owned()
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(default_documents_dir);
    let dir = base.join("AutoDocxGenerator");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn settings_file_path() -> PathBuf {
    app_data_dir().join("user_settings.json")
}

pub fn create_staged_file(target: &Path) -> io::Result<(PathBuf, File)> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Nama file tujuan kosong."))?;
    loop {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut staged_name = name.to_os_string();
        staged_name.push(format!(
            ".{}.{timestamp:x}-{sequence:x}.tmp",
            std::process::id()
        ));
        let path = target.with_file_name(staged_name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}

pub fn commit_staged_file(staged: &Path, target: &Path) -> io::Result<()> {
    for attempt in 0..3 {
        match fs::rename(staged, target) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

pub fn atomic_write_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let (staged_path, mut file) = create_staged_file(target)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        commit_staged_file(&staged_path, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged_path);
    }
    result
}

pub fn load_settings() -> UserSettings {
    let path = settings_file_path();
    let mut settings = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<UserSettings>(&raw).ok())
        .unwrap_or_default();

    settings.selected_dimension_mode_index = settings.selected_dimension_mode_index.min(1);
    settings.selected_layout_index = settings.selected_layout_index.min(2);
    settings.selected_margin_index = settings.selected_margin_index.min(4);
    if !(1..=6).contains(&settings.preview_columns) {
        settings.preview_columns = 4;
    }
    if settings.image_dimension_value <= 0.0 || !settings.image_dimension_value.is_finite() {
        settings.image_dimension_value = if settings.use_inches { 5.91 } else { 15.0 };
    }
    if settings.output_path.trim().is_empty() {
        settings.output_path = default_output_path();
    }
    settings
}

pub fn save_settings(settings: &UserSettings) {
    let path = settings_file_path();
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = atomic_write_file(&path, json.as_bytes());
    }
}
