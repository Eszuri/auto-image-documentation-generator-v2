use crate::image_item::ImageItem;
use crate::settings::{app_data_dir, atomic_write_file};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static GLOBAL_SHUTDOWN_SIGNAL: AtomicBool = AtomicBool::new(false);
static ACTIVE_TEMP_DOCX: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSnapshot {
    /// `true` while the app is alive; set to `false` only on graceful window close.
    /// If still `true` on next startup, the app was killed (End Task) or PC lost power!
    pub unclean_exit: bool,
    /// `true` if the user had not yet exported the current image arrangement before closing.
    pub has_unexported_work: bool,
    pub image_paths: Vec<String>,
    pub selected_paths: Vec<String>,
    pub output_path: String,
    pub output_path_customized: bool,
    pub active_temp_docx: Option<String>,
}

fn session_file_path() -> PathBuf {
    app_data_dir().join("session_state.json")
}

fn temp_docx_journal_path() -> PathBuf {
    app_data_dir().join("active_export.tmp.path")
}

fn crash_log_path() -> PathBuf {
    app_data_dir().join("crash.log")
}

fn active_temp_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_TEMP_DOCX.get_or_init(|| Mutex::new(None))
}

pub fn is_os_shutdown_requested() -> bool {
    GLOBAL_SHUTDOWN_SIGNAL.load(Ordering::Relaxed)
}

pub fn signal_os_shutdown() {
    GLOBAL_SHUTDOWN_SIGNAL.store(true, Ordering::SeqCst);
    cleanup_registered_temp_docx();
}

/// Installs panic hook + Win32 shutdown/kill signal handler, and cleans up any orphaned
/// `.docx.tmp` left behind by a previous power outage or forced kill.
pub fn init_crash_and_shutdown_guards() {
    cleanup_stale_temp_docx_from_previous_run();

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        cleanup_registered_temp_docx();
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(crash_log_path())
        {
            let _ = writeln!(f, "[PANIC] {}", panic_info);
            let _ = f.sync_all();
        }
        prev_hook(panic_info);
    }));

    #[cfg(windows)]
    {
        unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
            // Triggered on CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT
            signal_os_shutdown();
            0
        }

        unsafe {
            let _ =
                windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(ctrl_handler), 1);
        }
    }
}

pub fn register_active_temp_docx(tmp_path: &Path) {
    if let Ok(mut guard) = active_temp_slot().lock() {
        *guard = Some(tmp_path.to_path_buf());
    }
    let _ = atomic_write_file(
        &temp_docx_journal_path(),
        tmp_path.to_string_lossy().as_bytes(),
    );
}

pub fn unregister_active_temp_docx() {
    if let Ok(mut guard) = active_temp_slot().lock() {
        *guard = None;
    }
    let _ = fs::remove_file(temp_docx_journal_path());
}

pub fn cleanup_registered_temp_docx() {
    if let Ok(mut guard) = active_temp_slot().lock() {
        if let Some(p) = guard.take() {
            let _ = fs::remove_file(p);
        }
    }
    let _ = fs::remove_file(temp_docx_journal_path());
}

fn cleanup_stale_temp_docx_from_previous_run() {
    // 1. Check dedicated export journal (covers both CLI --silent and GUI modes)
    let journal = temp_docx_journal_path();
    if let Ok(raw) = fs::read_to_string(&journal) {
        let p = PathBuf::from(raw.trim());
        if p.extension().and_then(|e| e.to_str()) == Some("tmp") && p.exists() {
            let _ = fs::remove_file(&p);
        }
        let _ = fs::remove_file(&journal);
    }

    // 2. Also check session_state.json `active_temp_docx` if present
    if let Some(mut snap) = load_session_snapshot() {
        if let Some(ref tmp_str) = snap.active_temp_docx {
            let p = PathBuf::from(tmp_str);
            if p.extension().and_then(|e| e.to_str()) == Some("tmp") && p.exists() {
                let _ = fs::remove_file(&p);
            }
            snap.active_temp_docx = None;
            save_session_snapshot(&snap);
        }
    }
}

pub fn load_session_snapshot() -> Option<SessionSnapshot> {
    let raw = fs::read_to_string(session_file_path()).ok()?;
    serde_json::from_str::<SessionSnapshot>(&raw).ok()
}

pub fn save_session_snapshot(snapshot: &SessionSnapshot) {
    if let Ok(json) = serde_json::to_string_pretty(snapshot) {
        let _ = atomic_write_file(&session_file_path(), json.as_bytes());
    }
}

pub fn clear_session_snapshot() {
    let _ = fs::remove_file(session_file_path());
}

pub fn build_live_snapshot(
    images: &[ImageItem],
    has_unexported_work: bool,
    output_path: &str,
    output_path_customized: bool,
) -> SessionSnapshot {
    let image_paths = images
        .iter()
        .map(|i| i.file_path.to_string_lossy().into_owned())
        .collect();
    let selected_paths = images
        .iter()
        .filter(|i| i.is_selected)
        .map(|i| i.file_path.to_string_lossy().into_owned())
        .collect();

    SessionSnapshot {
        unclean_exit: !images.is_empty(),
        has_unexported_work: !images.is_empty() && has_unexported_work,
        image_paths,
        selected_paths,
        output_path: output_path.to_owned(),
        output_path_customized,
        active_temp_docx: None,
    }
}
