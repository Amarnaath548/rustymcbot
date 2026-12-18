//! Windows console tweaks.

/// Turns off Quick Edit mode so clicking or selecting text in the console window
/// cannot freeze the bot (a frozen process stops answering the server and gets
/// timed out). No-op on other platforms.
#[cfg(windows)]
pub fn disable_quick_edit() {
    use std::ffi::c_void;

    type Handle = *mut c_void;

    unsafe extern "system" {
        fn GetStdHandle(std_handle: u32) -> Handle;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: Handle, mode: u32) -> i32;
    }

    const STD_INPUT_HANDLE: u32 = -10_i32 as u32;
    const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
    const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;
    const INVALID_HANDLE: isize = -1;

    // SAFETY: plain Win32 console calls with a handle we just obtained; failures
    // (for example no attached console) are detected and ignored.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        if handle.is_null() || handle as isize == INVALID_HANDLE {
            return;
        }
        let mut mode = 0_u32;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return;
        }
        let new_mode = (mode & !ENABLE_QUICK_EDIT_MODE) | ENABLE_EXTENDED_FLAGS;
        if new_mode != mode {
            let _ = SetConsoleMode(handle, new_mode);
        }
    }
}

#[cfg(not(windows))]
pub fn disable_quick_edit() {}
