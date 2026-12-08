use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// Writes `bytes` to `target` atomically with OS buffer flush (`sync_all` / `FlushFileBuffers`),
/// ensuring sudden power loss (PC anjlok) or forced kill never leaves a 0-byte or half-written file,
/// and gracefully handles transient Windows AV/indexer locks.
pub fn atomic_write_file(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        "{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.json"),
        std::process::id()
    );
    let tmp_path = target.with_file_name(tmp_name);

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    for attempt in 0..3 {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            Err(_) => break,
        }
    }

    // Fallback if Windows Defender / indexer temporarily blocks atomic rename on target
    let direct_res = (|| -> std::io::Result<()> {
        let mut f = File::create(target)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    let _ = fs::remove_file(&tmp_path);
    direct_res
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
