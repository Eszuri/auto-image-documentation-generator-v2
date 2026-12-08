use crate::docx::{generate_docx, DimensionMode, DocxParams, LayoutMode, MarginMode};
use crate::image_item::ImageItem;
use crate::ipc::{collect_batch_paths, IpcOutcome};
use crate::registry;
use crate::settings::{default_documents_dir, load_settings};
use crate::tray::TrayNotifier;
use std::sync::atomic::AtomicBool;

pub fn handle_cli_args(args: &[String]) -> i32 {
    if args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--register-context-menu"))
    {
        return if registry::register_context_menu() {
            0
        } else {
            1
        };
    }

    if args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--unregister-context-menu"))
    {
        return if registry::unregister_context_menu() {
            0
        } else {
            1
        };
    }

    // Coordinate Explorer multi-file right-click BEFORE creating any tray icon
    let paths = match collect_batch_paths(args) {
        IpcOutcome::SecondaryForwarded => return 0,
        IpcOutcome::Primary(list) => list,
    };

    let mut tray = TrayNotifier::new();

    if paths.is_empty() {
        tray.show_error_and_wait("Tidak ada file gambar valid yang dipilih.");
        return 1;
    }

    let mut items = Vec::with_capacity(paths.len());
    for (idx, p) in paths.iter().enumerate() {
        if let Some(item) = ImageItem::from_path_fast((idx + 1) as u64, p.clone()) {
            items.push(item);
        }
    }

    if items.is_empty() {
        tray.show_error_and_wait("Gagal membaca file gambar yang dipilih.");
        return 1;
    }

    tray.show_start(items.len());

    let user_settings = load_settings();
    let parent_dir = paths[0]
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.to_path_buf())
        .unwrap_or_else(default_documents_dir);

    let output_filename = format!("Dokumentasi_Gambar_{}.docx", local_timestamp_compact());
    let output_path = parent_dir.join(output_filename);

    let params = DocxParams {
        dimension_value: user_settings.image_dimension_value,
        dimension_mode: DimensionMode::from_index(user_settings.selected_dimension_mode_index),
        use_inches: user_settings.use_inches,
        layout_mode: LayoutMode::from_index(user_settings.selected_layout_index),
        margin_mode: MarginMode::from_index(user_settings.selected_margin_index),
    };

    let cancel = AtomicBool::new(false);
    let mut last_pct = 0u8;

    match generate_docx(&items, &output_path, &params, &cancel, |pct| {
        if pct != last_pct {
            last_pct = pct;
            tray.update_progress(pct);
        }
    }) {
        Ok(()) => {
            tray.show_completion_and_wait(&output_path, items.len());
            0
        }
        Err(err) => {
            tray.show_error_and_wait(&format!("Terjadi kesalahan: {}", err));
            1
        }
    }
}

fn local_timestamp_compact() -> String {
    #[cfg(windows)]
    {
        use std::mem::zeroed;
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        unsafe {
            let mut st: SYSTEMTIME = zeroed();
            GetLocalTime(&mut st);
            format!(
                "{:04}{:02}{:02}_{:02}{:02}{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
            )
        }
    }
    #[cfg(not(windows))]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{}", secs)
    }
}
