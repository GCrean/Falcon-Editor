//! Release builds on Windows use the GUI subsystem (no console window). When started from a terminal
//! with command-line flags, attach to the parent's console so `--help`, `--version`, parse errors
//! and `--mcp-stdio` have a stdout/stdin to use. Redirected (piped) handles are left untouched.

/// Attach to the parent console only when the command line has flags; a plain launch never attaches,
/// so Ctrl+C in the launching terminal cannot kill a normally started IDE.
pub fn attach_for_cli() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        if std::env::args_os().skip(1).any(|a| a.to_string_lossy().starts_with('-')) {
            windows_impl::attach_parent_console();
        }
    }
}

#[cfg(all(windows, not(debug_assertions)))]
mod windows_impl {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(std_handle: u32) -> isize;
        fn SetStdHandle(std_handle: u32, handle: isize) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: isize,
        ) -> isize;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn attach_parent_console() {
        // SAFETY: plain Win32 calls with valid arguments; failures simply leave the handles as they were.
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return; // no parent console (launched by a GUI, or all handles are pipes)
            }
            for (std_handle, device, access) in [
                (STD_INPUT_HANDLE, "CONIN$", GENERIC_READ),
                (STD_OUTPUT_HANDLE, "CONOUT$", GENERIC_READ | GENERIC_WRITE),
                (STD_ERROR_HANDLE, "CONOUT$", GENERIC_READ | GENERIC_WRITE),
            ] {
                let current = GetStdHandle(std_handle);
                if current == 0 || current == INVALID_HANDLE_VALUE {
                    let name = wide(device);
                    let h = CreateFileW(name.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, 0);
                    if h != INVALID_HANDLE_VALUE {
                        SetStdHandle(std_handle, h);
                    }
                }
            }
        }
    }
}
