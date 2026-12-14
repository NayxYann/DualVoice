//! Showing and hiding the main window by the operating system itself.
//!
//! A window that is hidden stops drawing, so a request made through the UI
//! library is never processed and the window can no longer be brought back.
//! On Windows the window is therefore shown and hidden natively, from any
//! thread. Elsewhere these calls do nothing and report it.

/// The main window, as known to the operating system.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeWindow(isize);

impl NativeWindow {
    /// Wraps a Win32 window handle (0 when there is none).
    pub fn from_handle(handle: isize) -> Self {
        Self(handle)
    }

    /// Shows, restores and focuses the window. False when not handled here.
    pub fn show(self) -> bool {
        imp::show(self.0)
    }

    /// Hides the window. False when not handled here.
    pub fn hide(self) -> bool {
        imp::hide(self.0)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindow, SW_HIDE, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };

    pub fn show(handle: isize) -> bool {
        if handle == 0 {
            return false;
        }
        // SAFETY: plain value arguments; a stale handle only makes IsWindow
        // answer false, and the calls are valid from any thread.
        unsafe {
            let hwnd = handle as *mut core::ffi::c_void;
            if IsWindow(hwnd) == 0 {
                return false;
            }
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
        true
    }

    pub fn hide(handle: isize) -> bool {
        if handle == 0 {
            return false;
        }
        // SAFETY: as in `show`.
        unsafe {
            let hwnd = handle as *mut core::ffi::c_void;
            if IsWindow(hwnd) == 0 {
                return false;
            }
            ShowWindow(hwnd, SW_HIDE);
        }
        true
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn show(_handle: isize) -> bool {
        false
    }

    pub fn hide(_handle: isize) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::NativeWindow;

    #[test]
    fn without_a_window_nothing_is_handled() {
        assert!(!NativeWindow::default().show());
        assert!(!NativeWindow::default().hide());
    }
}
