use std::path::Path;

#[cfg(windows)]
pub struct TrayNotifier {
    inner: windows_tray::Win32Tray,
}

#[cfg(not(windows))]
pub struct TrayNotifier;

impl TrayNotifier {
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: windows_tray::Win32Tray::new(),
            }
        }
        #[cfg(not(windows))]
        {
            Self
        }
    }

    pub fn show_start(&mut self, total_images: usize) {
        #[cfg(windows)]
        self.inner.show_start(total_images);
        #[cfg(not(windows))]
        let _ = total_images;
    }

    pub fn update_progress(&mut self, pct: u8) {
        #[cfg(windows)]
        self.inner.update_progress(pct);
        #[cfg(not(windows))]
        let _ = pct;
    }

    pub fn show_completion_and_wait(&mut self, output_path: &Path, total_images: usize) {
        #[cfg(windows)]
        self.inner
            .show_completion_and_wait(output_path, total_images);
        #[cfg(not(windows))]
        let _ = (output_path, total_images);
    }

    pub fn show_error_and_wait(&mut self, message: &str) {
        #[cfg(windows)]
        self.inner.show_error_and_wait(message);
        #[cfg(not(windows))]
        let _ = message;
    }
}

pub fn reveal_in_explorer(file_path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let target = if file_path.is_dir() {
            format!("\"{}\"", file_path.to_string_lossy())
        } else {
            format!("/select,\"{}\"", file_path.to_string_lossy())
        };
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(target)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = file_path;
    }
}

#[cfg(windows)]
mod windows_tray {
    use super::reveal_in_explorer;
    use std::mem::zeroed;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        ExtractAssociatedIconW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP,
        NIIF_ERROR, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONHIDE,
        NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, LoadIconW,
        PeekMessageW, RegisterClassW, TranslateMessage, HICON, IDI_APPLICATION, MSG, PM_REMOVE,
        WM_APP, WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_POPUP,
    };

    const WM_TRAY_CALLBACK: u32 = WM_APP + 42;
    const TRAY_UID: u32 = 1001;

    static BALLOON_CLICKED: AtomicBool = AtomicBool::new(false);
    static BALLOON_CLOSED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TRAY_CALLBACK {
            let event = (lparam as u32) & 0xFFFF;
            if event == NIN_BALLOONUSERCLICK {
                BALLOON_CLICKED.store(true, Ordering::SeqCst);
            } else if event == NIN_BALLOONTIMEOUT || event == NIN_BALLOONHIDE {
                BALLOON_CLOSED.store(true, Ordering::SeqCst);
            }
            return 0;
        }
        if msg == WM_QUERYENDSESSION {
            crate::session::signal_os_shutdown();
            BALLOON_CLOSED.store(true, Ordering::SeqCst);
            return 1;
        }
        if msg == WM_ENDSESSION || msg == WM_CLOSE {
            crate::session::signal_os_shutdown();
            BALLOON_CLOSED.store(true, Ordering::SeqCst);
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Safely copies UTF-8 `text` into a fixed-size UTF-16 buffer without ever splitting
    /// a 2-unit UTF-16 surrogate pair (such as emoji characters) across the boundary.
    fn copy_wide_fixed<const N: usize>(dest: &mut [u16; N], text: &str) {
        dest.fill(0);
        if N <= 1 {
            return;
        }
        let max_units = N - 1;
        let mut pos = 0usize;
        let mut scratch = [0u16; 2];
        for ch in text.chars() {
            let units = ch.encode_utf16(&mut scratch);
            if pos + units.len() > max_units {
                break;
            }
            dest[pos..pos + units.len()].copy_from_slice(units);
            pos += units.len();
        }
    }

    pub struct Win32Tray {
        hwnd: HWND,
        nid: NOTIFYICONDATAW,
        owned_icon: HICON,
        added: bool,
        target_file: Option<PathBuf>,
    }

    impl Win32Tray {
        pub fn new() -> Self {
            BALLOON_CLICKED.store(false, Ordering::SeqCst);
            BALLOON_CLOSED.store(false, Ordering::SeqCst);

            unsafe {
                let hinstance = GetModuleHandleW(std::ptr::null());
                let class_name: Vec<u16> = "AutoDocxRustTrayClass\0".encode_utf16().collect();

                let mut wc: WNDCLASSW = zeroed();
                wc.lpfnWndProc = Some(tray_wnd_proc);
                wc.hInstance = hinstance;
                wc.lpszClassName = class_name.as_ptr();
                let _ = RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                );

                // Extract associated icon directly from current .exe (works regardless of resource ID name)
                let mut owned_icon: HICON = std::ptr::null_mut();
                if let Ok(exe_path) = std::env::current_exe() {
                    let mut path_buf = [0u16; 260];
                    copy_wide_fixed(&mut path_buf, &exe_path.to_string_lossy());
                    let mut icon_idx: u16 = 0;
                    let extracted =
                        ExtractAssociatedIconW(hinstance, path_buf.as_mut_ptr(), &mut icon_idx);
                    if !extracted.is_null() {
                        owned_icon = extracted;
                    }
                }

                let mut hicon = owned_icon;
                if hicon.is_null() {
                    // Win32 encodes integer resource IDs in the pointer value.
                    hicon = LoadIconW(hinstance, std::ptr::without_provenance(1));
                }
                if hicon.is_null() {
                    hicon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
                }

                let mut nid: NOTIFYICONDATAW = zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = TRAY_UID;
                nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
                nid.uCallbackMessage = WM_TRAY_CALLBACK;
                nid.hIcon = hicon;
                copy_wide_fixed(&mut nid.szTip, "Dokumentasi Gambar Auto Generator");

                let added = !hwnd.is_null() && Shell_NotifyIconW(NIM_ADD, &nid) != 0;

                Self {
                    hwnd,
                    nid,
                    owned_icon,
                    added,
                    target_file: None,
                }
            }
        }

        pub fn show_start(&mut self, total_images: usize) {
            if !self.added {
                return;
            }
            self.nid.uFlags = NIF_TIP | NIF_INFO;
            self.nid.dwInfoFlags = NIIF_INFO;
            copy_wide_fixed(
                &mut self.nid.szTip,
                &format!("Dokumentasi Gambar (0% - {} file)", total_images),
            );
            copy_wide_fixed(&mut self.nid.szInfoTitle, "📄 Memproses Dokumentasi DOCX");
            copy_wide_fixed(
                &mut self.nid.szInfo,
                &format!(
                    "Sedang mengolah {} gambar di latar belakang...",
                    total_images
                ),
            );
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.nid);
            }
            self.pump_messages_once();
        }

        pub fn update_progress(&mut self, pct: u8) {
            if !self.added {
                return;
            }
            self.nid.uFlags = NIF_TIP;
            copy_wide_fixed(
                &mut self.nid.szTip,
                &format!("Dokumentasi Gambar ({}%)", pct),
            );
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.nid);
            }
            self.pump_messages_once();
        }

        pub fn show_completion_and_wait(&mut self, output_path: &Path, total_images: usize) {
            if !self.added {
                return;
            }
            self.target_file = Some(output_path.to_path_buf());
            BALLOON_CLICKED.store(false, Ordering::SeqCst);
            BALLOON_CLOSED.store(false, Ordering::SeqCst);

            let filename = output_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Dokumentasi_Gambar.docx".to_string());

            self.nid.uFlags = NIF_TIP | NIF_INFO;
            self.nid.dwInfoFlags = NIIF_INFO;
            copy_wide_fixed(&mut self.nid.szTip, "Dokumentasi DOCX Selesai ✨");
            copy_wide_fixed(
                &mut self.nid.szInfoTitle,
                "✨ Dokumen Word Berhasil Dibuat!",
            );
            copy_wide_fixed(
                &mut self.nid.szInfo,
                &format!(
                    "Telah menyimpan {} gambar ke:\n{}\n\nKlik di sini untuk membuka folder.",
                    total_images, filename
                ),
            );

            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.nid);
            }

            self.wait_for_interaction(Duration::from_millis(4200));
        }

        pub fn show_error_and_wait(&mut self, message: &str) {
            if !self.added {
                return;
            }
            BALLOON_CLICKED.store(false, Ordering::SeqCst);
            BALLOON_CLOSED.store(false, Ordering::SeqCst);

            self.nid.uFlags = NIF_INFO;
            self.nid.dwInfoFlags = NIIF_ERROR;
            copy_wide_fixed(&mut self.nid.szInfoTitle, "❌ Gagal Membuat Dokumen Word");
            copy_wide_fixed(&mut self.nid.szInfo, message);

            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.nid);
            }

            self.wait_for_interaction(Duration::from_millis(3500));
        }

        fn wait_for_interaction(&self, timeout: Duration) {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                self.pump_messages_once();
                if BALLOON_CLICKED.load(Ordering::SeqCst) {
                    if let Some(ref target) = self.target_file {
                        reveal_in_explorer(target);
                    }
                    break;
                }
                if BALLOON_CLOSED.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }

        fn pump_messages_once(&self) {
            unsafe {
                let mut msg: MSG = zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    impl Drop for Win32Tray {
        fn drop(&mut self) {
            unsafe {
                if self.added {
                    Shell_NotifyIconW(NIM_DELETE, &self.nid);
                }
                if !self.owned_icon.is_null() {
                    DestroyIcon(self.owned_icon);
                }
                if !self.hwnd.is_null() {
                    DestroyWindow(self.hwnd);
                }
            }
        }
    }
}
