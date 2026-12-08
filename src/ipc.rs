use crate::image_item::collect_image_paths;
use std::path::PathBuf;

pub enum IpcOutcome {
    SecondaryForwarded,
    Primary(Vec<PathBuf>),
}

pub fn collect_batch_paths(args: &[String]) -> IpcOutcome {
    let raw_inputs: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.trim().is_empty() && !a.starts_with('-'))
        .map(|a| PathBuf::from(a.trim_matches('"')))
        .collect();

    let initial_paths = collect_image_paths(&raw_inputs);

    #[cfg(windows)]
    {
        windows_impl::coordinate_batch(initial_paths)
    }

    #[cfg(not(windows))]
    {
        IpcOutcome::Primary(initial_paths)
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::IpcOutcome;
    use crate::image_item::collect_image_paths;
    use std::fs::{File, OpenOptions};
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::io::FromRawHandle;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
        ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, ReleaseMutex, WaitForSingleObject,
    };

    // Use `Local\` session namespace so restricted Windows accounts never fail with ERROR_ACCESS_DENIED
    const MUTEX_NAME: &str = "Local\\AutoDocxGenerator_SingleInstance_Mutex";
    const PIPE_PATH: &str = r"\\.\pipe\AutoDocxGenerator_BatchPipe";

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_inbound_pipe(pipe_wide: &[u16]) -> HANDLE {
        unsafe {
            CreateNamedPipeW(
                pipe_wide.as_ptr(),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                65536,
                250,
                std::ptr::null(),
            )
        }
    }

    pub fn coordinate_batch(initial_paths: Vec<PathBuf>) -> IpcOutcome {
        let mutex_wide = to_wide(MUTEX_NAME);
        let mutex_handle = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_wide.as_ptr()) };
        let last_err = unsafe { GetLastError() };

        if last_err == ERROR_ALREADY_EXISTS
            || (mutex_handle.is_null() && last_err == ERROR_ACCESS_DENIED)
        {
            if initial_paths.is_empty() {
                if !mutex_handle.is_null() {
                    unsafe {
                        CloseHandle(mutex_handle);
                    }
                }
                return IpcOutcome::SecondaryForwarded;
            }

            if forward_to_primary(&initial_paths) {
                if !mutex_handle.is_null() {
                    unsafe {
                        CloseHandle(mutex_handle);
                    }
                }
                return IpcOutcome::SecondaryForwarded;
            }

            // Primary instance crashed or was killed mid-batch! Try taking over ownership
            // (including WAIT_ABANDONED when the previous holder died abruptly).
            let took_over = if !mutex_handle.is_null() {
                let wait_res = unsafe { WaitForSingleObject(mutex_handle, 350) };
                wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED
            } else {
                false
            };

            if !took_over {
                if !mutex_handle.is_null() {
                    unsafe {
                        CloseHandle(mutex_handle);
                    }
                }
                return IpcOutcome::SecondaryForwarded;
            }
        }

        let pipe_wide = to_wide(PIPE_PATH);
        // Pre-create first Named Pipe instance immediately on primary thread so fast secondary
        // instances never encounter ERROR_FILE_NOT_FOUND before the listener thread starts.
        let first_pipe = create_inbound_pipe(&pipe_wide) as usize;

        let start = Instant::now();
        let last_activity_ms = Arc::new(AtomicU64::new(0));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let collected = Arc::new(Mutex::new(initial_paths));

        let last_activity_clone = Arc::clone(&last_activity_ms);
        let stop_clone = Arc::clone(&stop_flag);
        let collected_clone = Arc::clone(&collected);
        let start_clone = start;

        let server_thread = std::thread::spawn(move || {
            let mut next_pipe_raw = first_pipe;
            let mut reader_handles = Vec::new();

            while !stop_clone.load(Ordering::SeqCst) {
                let pipe_handle = if next_pipe_raw != 0 {
                    let h = next_pipe_raw as HANDLE;
                    next_pipe_raw = 0;
                    h
                } else {
                    create_inbound_pipe(&pipe_wide)
                };

                if pipe_handle == INVALID_HANDLE_VALUE || pipe_handle.is_null() {
                    break;
                }

                let connected = unsafe {
                    ConnectNamedPipe(pipe_handle, std::ptr::null_mut()) != 0
                        || GetLastError() == ERROR_PIPE_CONNECTED
                };

                if connected && !stop_clone.load(Ordering::SeqCst) {
                    // Immediately allocate the next standby pipe instance BEFORE reading from the
                    // connected pipe, ensuring 0-gap availability for concurrent Explorer processes.
                    next_pipe_raw = create_inbound_pipe(&pipe_wide) as usize;

                    last_activity_clone
                        .store(start_clone.elapsed().as_millis() as u64, Ordering::SeqCst);

                    let pipe_usize = pipe_handle as usize;
                    let act_ref = Arc::clone(&last_activity_clone);
                    let col_ref = Arc::clone(&collected_clone);
                    let t0 = start_clone;

                    reader_handles.push(std::thread::spawn(move || {
                        let file = unsafe { File::from_raw_handle(pipe_usize as _) };
                        let reader = BufReader::new(file);
                        for line in reader.lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let candidate = PathBuf::from(trimmed);
                            if candidate.exists() {
                                act_ref.store(t0.elapsed().as_millis() as u64, Ordering::SeqCst);
                                if let Ok(mut guard) = col_ref.lock() {
                                    guard.push(candidate);
                                }
                            }
                        }
                    }));
                } else {
                    unsafe {
                        DisconnectNamedPipe(pipe_handle);
                        CloseHandle(pipe_handle);
                    }
                }
            }

            if next_pipe_raw != 0 {
                let h = next_pipe_raw as HANDLE;
                if h != INVALID_HANDLE_VALUE && !h.is_null() {
                    unsafe {
                        CloseHandle(h);
                    }
                }
            }

            for rh in reader_handles {
                let _ = rh.join();
            }
        });

        // Sliding window: wait at least 450ms initially for Explorer to spawn sibling processes,
        // then finish once 350ms passes without new pipe activity (capped at 5s total).
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let now_ms = start.elapsed().as_millis() as u64;
            let last_ms = last_activity_ms.load(Ordering::SeqCst);
            if (now_ms >= 450 && now_ms.saturating_sub(last_ms) >= 350) || now_ms >= 5000 {
                break;
            }
        }

        stop_flag.store(true, Ordering::SeqCst);
        let _ = OpenOptions::new().write(true).open(PIPE_PATH);
        let _ = server_thread.join();

        if !mutex_handle.is_null() {
            unsafe {
                ReleaseMutex(mutex_handle);
                CloseHandle(mutex_handle);
            }
        }

        let raw_list = collected
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        IpcOutcome::Primary(collect_image_paths(&raw_list))
    }

    fn forward_to_primary(paths: &[PathBuf]) -> bool {
        let pipe_wide = to_wide(PIPE_PATH);
        let deadline = Instant::now() + Duration::from_millis(1200);

        while Instant::now() < deadline {
            unsafe {
                WaitNamedPipeW(pipe_wide.as_ptr(), 200);
            }
            if let Ok(mut client) = OpenOptions::new().write(true).open(PIPE_PATH) {
                let mut ok = true;
                for p in paths {
                    if writeln!(client, "{}", p.to_string_lossy()).is_err() {
                        ok = false;
                        break;
                    }
                }
                if ok && client.flush().is_ok() {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}
