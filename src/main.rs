#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cli;
mod docx;
mod grid_view;
mod image_item;
mod ipc;
mod modals;
mod project;
mod registry;
mod session;
mod settings;
mod theme;
mod tray;

fn main() {
    session::init_crash_and_shutdown_guards();
    project::cleanup_stale_project_caches();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut startup_project: Option<std::path::PathBuf> = None;
    if !args.is_empty() {
        if args.len() == 1 && !args[0].starts_with('-') {
            let candidate = std::path::PathBuf::from(args[0].trim_matches('"'));
            startup_project = project::detect_project_target(&candidate);
        }
        if startup_project.is_none() {
            let exit_code = cli::handle_cli_args(&args);
            std::process::exit(exit_code);
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Dokumentasi Gambar Generator v1.0.1")
        .with_inner_size([1140.0, 790.0])
        .with_min_inner_size([940.0, 700.0])
        .with_drag_and_drop(true);

    if let Some(icon) = app::load_embedded_window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    let _ = eframe::run_native(
        "Dokumentasi Gambar Generator v1.0.1",
        options,
        Box::new(move |cc| Ok(Box::new(app::DocxApp::new(cc, startup_project)))),
    );
}
