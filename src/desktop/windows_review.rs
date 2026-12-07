use gtk::{gdk, glib::translate::ToGlibPtr, prelude::*};
use std::{mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint, MonitorFromWindow,
    },
    System::Threading::AttachThreadInput,
    UI::{
        Input::KeyboardAndMouse::SetFocus,
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
            HWND_TOPMOST, IsHungAppWindow, IsIconic, IsWindowVisible, SWP_NOACTIVATE, SWP_NOSIZE,
            SetForegroundWindow, SetWindowPos,
        },
    },
};

unsafe extern "C" {
    fn gdk_win32_surface_get_handle(surface: *mut gdk::ffi::GdkSurface) -> HWND;
}

fn handle(window: &impl IsA<gtk::Native>) -> Option<HWND> {
    let surface = window.surface()?;
    // The Windows GTK bundle ships the Win32 backend.
    let window = unsafe { gdk_win32_surface_get_handle(surface.to_glib_none().0) };
    (!window.is_null()).then_some(window)
}

fn window_rect(window: HWND) -> Option<RECT> {
    let mut bounds = RECT::default();
    let valid = unsafe { GetWindowRect(window, &mut bounds) } != 0
        && bounds.right > bounds.left
        && bounds.bottom > bounds.top;
    valid.then_some(bounds)
}

#[derive(Clone, Copy)]
pub struct ReviewPlacement {
    reference: RECT,
    work_area: RECT,
}

impl ReviewPlacement {
    pub fn new(editor_window: Option<usize>) -> Option<Self> {
        let editor = editor_window
            .map(|window| window as HWND)
            .and_then(|window| {
                let visible = unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 };
                if !visible {
                    return None;
                }
                Some((window, window_rect(window)?))
            });
        let monitor = unsafe {
            if let Some((window, _)) = editor {
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut cursor = POINT::default();
                GetCursorPos(&mut cursor);
                MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
            }
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        Some(Self {
            reference: editor.map_or(info.rcMonitor, |(_, bounds)| bounds),
            work_area: info.rcWork,
        })
    }

    pub fn place(self, window: &impl IsA<gtk::Native>) {
        let Some(window) = handle(window) else {
            return;
        };
        let Some(bounds) = window_rect(window) else {
            return;
        };
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let left = self.reference.left + (self.reference.right - self.reference.left - width) / 2;
        let top = self.reference.top + (self.reference.bottom - self.reference.top - height) / 2;
        let left = left.clamp(
            self.work_area.left,
            (self.work_area.right - width).max(self.work_area.left),
        );
        let top = top.clamp(
            self.work_area.top,
            (self.work_area.bottom - height).max(self.work_area.top),
        );
        unsafe {
            SetWindowPos(
                window,
                HWND_TOPMOST,
                left,
                top,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE,
            );
        }
    }
}

pub fn activate_review(window: &impl IsA<gtk::Native>) {
    let Some(window) = handle(window) else {
        return;
    };
    unsafe {
        if SetForegroundWindow(window) != 0 {
            SetFocus(window);
            return;
        }
        // The editor received the synthetic copy keystroke just before this request.
        // Share its input queue briefly if Windows refused the normal activation.
        let foreground = GetForegroundWindow();
        let current_thread = GetWindowThreadProcessId(window, ptr::null_mut());
        let foreground_thread = GetWindowThreadProcessId(foreground, ptr::null_mut());
        if foreground_thread != 0
            && current_thread != foreground_thread
            && IsHungAppWindow(foreground) == 0
            && AttachThreadInput(current_thread, foreground_thread, 1) != 0
        {
            if SetForegroundWindow(window) != 0 {
                SetFocus(window);
            }
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
    }
}
