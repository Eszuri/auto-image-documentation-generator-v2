use crate::image_item::{ImageItem, SeparatorState};
use crate::settings::{app_data_dir, atomic_write_file};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static GLOBAL_SHUTDOWN_SIGNAL: AtomicBool = AtomicBool::new(false);
static ACTIVE_TEMP_DOCX: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static RECOVERY_SOURCE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSnapshot {
    pub unclean_exit: bool,
    pub has_unexported_work: bool,
    pub image_paths: Vec<String>,
    pub selected_paths: Vec<String>,
    pub output_path: String,
    pub output_path_customized: bool,
    pub image_separators: Vec<usize>,
}

fn session_file_path() -> PathBuf {
    app_data_dir().join(format!("session_state.{}.json", std::process::id()))
}

fn temp_docx_journal_path() -> PathBuf {
    app_data_dir().join(format!("active_export.{}.tmp.path", std::process::id()))
}

fn crash_log_path() -> PathBuf {
    app_data_dir().join("crash.log")
}

fn active_temp_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_TEMP_DOCX.get_or_init(|| Mutex::new(None))
}

fn recovery_source() -> &'static Mutex<Option<PathBuf>> {
    RECOVERY_SOURCE.get_or_init(|| Mutex::new(None))
}

pub fn process_is_running(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, STILL_ACTIVE,
        };
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut exit_code = 0;
        let queried = GetExitCodeProcess(process, &mut exit_code);
        CloseHandle(process);
        queried == 0 || exit_code == STILL_ACTIVE as u32
    }
    #[cfg(not(windows))]
    {
        true
    }
}

pub fn is_os_shutdown_requested() -> bool {
    GLOBAL_SHUTDOWN_SIGNAL.load(Ordering::Relaxed)
}

pub fn signal_os_shutdown() {
    GLOBAL_SHUTDOWN_SIGNAL.store(true, Ordering::SeqCst);
}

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
    let path = fs::canonicalize(tmp_path).unwrap_or_else(|_| tmp_path.to_path_buf());
    if let Ok(mut guard) = active_temp_slot().lock() {
        *guard = Some(path.clone());
    }
    let _ = atomic_write_file(&temp_docx_journal_path(), path.to_string_lossy().as_bytes());
}

pub fn unregister_active_temp_docx() {
    if let Ok(mut guard) = active_temp_slot().lock() {
        *guard = None;
    }
    let _ = fs::remove_file(temp_docx_journal_path());
}

pub fn cleanup_registered_temp_docx() {
    if let Ok(mut guard) = active_temp_slot().lock() {
        if let Some(p) = guard.as_ref() {
            if fs::remove_file(p).is_err() && p.exists() {
                return;
            }
        }
        *guard = None;
        let _ = fs::remove_file(temp_docx_journal_path());
    }
}

fn temporary_path_owned_by(path: &Path, pid: u32) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    let mut parts = stem.rsplitn(3, '.');
    let nonce = parts.next().unwrap_or_default();
    let owner = parts.next().and_then(|s| s.parse::<u32>().ok());
    !nonce.is_empty()
        && nonce.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && owner == Some(pid)
        && parts.next().is_some_and(|s| !s.is_empty())
}

fn cleanup_stale_temp_docx_from_previous_run() {
    let Ok(entries) = fs::read_dir(app_data_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|s| s.strip_prefix("active_export."))
            .and_then(|s| s.strip_suffix(".tmp.path"))
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if process_is_running(pid) {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(entry.path()) {
            let path = PathBuf::from(raw.trim());
            if temporary_path_owned_by(&path, pid)
                && fs::remove_file(&path).is_err()
                && path.exists()
            {
                continue;
            }
        }
        let _ = fs::remove_file(entry.path());
    }
}

fn snapshot_owner(path: &Path) -> Option<Option<u32>> {
    let name = path.file_name()?.to_str()?;
    if name == "session_state.json" {
        return Some(None);
    }
    name.strip_prefix("session_state.")?
        .strip_suffix(".json")?
        .parse::<u32>()
        .ok()
        .map(Some)
}

fn snapshot_paths() -> Vec<PathBuf> {
    fs::read_dir(app_data_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| snapshot_owner(path).is_some())
        .collect()
}

pub fn protected_session_image_paths() -> Vec<PathBuf> {
    snapshot_paths()
        .into_iter()
        .filter_map(|path| fs::read(path).ok())
        .filter_map(|bytes| serde_json::from_slice::<SessionSnapshot>(&bytes).ok())
        .flat_map(|snap| snap.image_paths.into_iter().map(PathBuf::from))
        .collect()
}

pub fn load_session_snapshot() -> Option<SessionSnapshot> {
    let mut paths: Vec<_> = snapshot_paths()
        .into_iter()
        .filter(|path| {
            snapshot_owner(path)
                .is_some_and(|owner| owner.is_none_or(|pid| !process_is_running(pid)))
        })
        .collect();
    paths.sort_by_cached_key(|path| {
        std::cmp::Reverse(fs::metadata(path).and_then(|m| m.modified()).ok())
    });
    for path in paths {
        let Some(snap) = fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<SessionSnapshot>(&raw).ok())
        else {
            continue;
        };
        if let Ok(mut source) = recovery_source().lock() {
            *source = Some(path);
        }
        return Some(snap);
    }
    None
}

fn clear_recovery_source() {
    if let Ok(mut source) = recovery_source().lock() {
        if let Some(path) = source.as_ref() {
            if snapshot_owner(path)
                .is_some_and(|owner| owner.is_none_or(|pid| !process_is_running(pid)))
                && fs::remove_file(path).is_err()
                && path.exists()
            {
                return;
            }
        }
        *source = None;
    }
}

pub fn save_session_snapshot(snapshot: &SessionSnapshot) {
    if let Ok(json) = serde_json::to_vec_pretty(snapshot) {
        if atomic_write_file(&session_file_path(), &json).is_ok() {
            clear_recovery_source();
        }
    }
}

pub fn clear_session_snapshot() {
    let _ = fs::remove_file(session_file_path());
    clear_recovery_source();
}

pub fn build_live_snapshot(
    images: &[ImageItem],
    has_unexported_work: bool,
    output_path: &str,
    output_path_customized: bool,
    separators: &SeparatorState,
) -> SessionSnapshot {
    SessionSnapshot {
        unclean_exit: !images.is_empty(),
        has_unexported_work: !images.is_empty() && has_unexported_work,
        image_paths: images
            .iter()
            .map(|i| i.file_path.to_string_lossy().into_owned())
            .collect(),
        selected_paths: images
            .iter()
            .filter(|i| i.is_selected)
            .map(|i| i.file_path.to_string_lossy().into_owned())
            .collect(),
        output_path: output_path.to_owned(),
        output_path_customized,
        image_separators: separators.snapshot(),
    }
}
