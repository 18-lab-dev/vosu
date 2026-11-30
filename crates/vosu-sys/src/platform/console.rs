//! Console lifecycle without changing the executable's console subsystem.
use std::io;
use windows_sys::Win32::System::{
    Console::{FreeConsole, GetConsoleProcessList},
    LibraryLoader::{GetModuleHandleA, GetProcAddress},
};

/// Older Windows versions create a private console on graphical launches.
/// Never detach an inherited console: its shell owns waiting and Ctrl-C.
/// Returns `true` only when this call detached a private GUI console.
pub fn detach_private_console() -> bool {
    let mut processes = [0u32; 2];
    // SAFETY: the array is writable for the supplied element count.
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if count == 1 {
        // SAFETY: detaching the calling process requires no borrowed resources.
        unsafe { FreeConsole() != 0 }
    } else {
        false
    }
}

/// Displays a modal error dialog for graphical launches where the private
/// console was detached and startup failed before the tray/dashboard started.
pub fn show_startup_error_dialog(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK};
    show_message_box(title, message, MB_OK | MB_ICONERROR);
}

/// Displays a modal informational dialog for graphical launches (for example,
/// when a second instance detects an already-running daemon with dashboard off).
pub fn show_startup_info_dialog(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK};
    show_message_box(title, message, MB_OK | MB_ICONINFORMATION);
}

fn show_message_box(title: &str, message: &str, flags: u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW;

    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let message_wide: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `title_wide` and `message_wide` are valid NUL-terminated UTF-16
    // buffers that outlive the synchronous `MessageBoxW` call; a null owner
    // window is explicitly documented as valid.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message_wide.as_ptr(),
            title_wide.as_ptr(),
            flags,
        );
    }
}

#[repr(C)]
struct AllocConsoleOptions {
    mode: i32,
    use_show_window: i32,
    show_window: u16,
}

type AllocConsoleWithOptions =
    unsafe extern "system" fn(*const AllocConsoleOptions, *mut i32) -> i32;

/// Explicitly requests a visible console, overriding the detached manifest.
/// On older Windows, the tray's CREATE_NEW_CONSOLE already supplied it.
pub fn open_log_console() -> io::Result<()> {
    // SAFETY: kernel32 is loaded for the process lifetime; name is NUL terminated.
    let module = unsafe { GetModuleHandleA(c"kernel32.dll".as_ptr().cast()) };
    if module.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: module is live and the export name is NUL terminated.
    let Some(address) =
        (unsafe { GetProcAddress(module, c"AllocConsoleWithOptions".as_ptr().cast()) })
    else {
        return Ok(());
    };
    // SAFETY: the named Windows export has the documented ABI and signature.
    let allocate: AllocConsoleWithOptions = unsafe { std::mem::transmute(address) };
    let options = AllocConsoleOptions {
        mode: 1,
        use_show_window: 0,
        show_window: 0,
    };
    // SAFETY: options has the documented C layout; optional output is null.
    let result = unsafe { allocate(&options, std::ptr::null_mut()) };
    if result < 0 {
        return Err(io::Error::other(format!(
            "AllocConsoleWithOptions failed: {result:#x}"
        )));
    }
    Ok(())
}
