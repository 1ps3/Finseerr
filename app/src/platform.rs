//! FinSeerr's opt-in desktop behaviour. HIK owns the window and status item.
use gpui::{App, Window, px, size};
use hik_gpui::backend::{lifecycle::Lifecycle, system};
use std::io;

// macOS can enter either fullscreen mode through native window controls.
pub fn fullscreen(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    if window.is_simple_fullscreen() {
        return true;
    }
    window.is_fullscreen()
}

pub fn toggle_fullscreen(window: &mut Window) {
    #[cfg(target_os = "macos")]
    if window.is_simple_fullscreen() {
        window.toggle_simple_fullscreen();
        return;
    }
    window.toggle_fullscreen();
}

#[cfg(windows)]
pub use windows::{
    cursor_over_window, harden_dll_search_order, register_main_window, show_existing,
};

#[cfg(not(windows))]
pub fn harden_dll_search_order() {}

#[cfg(not(windows))]
pub fn register_main_window(_: &Window) {}

#[cfg(not(windows))]
pub fn cursor_over_window(_: &Window) -> bool {
    false
}

/// Balanced OS-level pointer hiding for idle video playback.
/// Always restores cursor visibility on drop so the pointer can never get stuck hidden.
#[derive(Default)]
pub struct CursorHider {
    hidden: bool,
}

impl CursorHider {
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub fn set_hidden(&mut self, window: Option<&Window>, hidden: bool) {
        if self.hidden == hidden {
            return;
        }
        #[cfg(all(windows, not(test)))]
        {
            if hidden {
                if !window.is_some_and(windows::cursor_over_window) {
                    return;
                }
                windows::set_cursor_hidden(true);
            } else {
                windows::set_cursor_hidden(false);
            }
            self.hidden = hidden;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        {
            let _ = window;
            objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(hidden);
            self.hidden = hidden;
        }
        #[cfg(any(test, not(any(windows, target_os = "macos"))))]
        {
            let _ = window;
            self.hidden = hidden;
        }
    }
}

impl Drop for CursorHider {
    fn drop(&mut self) {
        self.set_hidden(None, false);
    }
}

#[cfg(target_os = "macos")]
pub fn show_existing() -> io::Result<()> {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    use objc2_foundation::NSString;
    let id = NSString::from_str(crate::ID.mac_bundle);
    let current = NSRunningApplication::currentApplication();
    // Two Objective-C wrappers can represent the same running app.
    // A second launch can precede registration of the first window.
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&id);
        let expected_bundle = current.bundleURL();
        for index in 0..apps.count() {
            let app = apps.objectAtIndex(index);
            if *app != *current
                && !app.isTerminated()
                && (expected_bundle.is_none() || app.bundleURL() == expected_bundle)
                && app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
            {
                return Ok(());
            }
        }
    }
    Err(io::Error::other(
        "Could not activate the existing FinSeerr window",
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show_existing() -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Called only after an explicit Minimise choice. Arm the hide policy for this
/// one request so a second close (including via the Dock) asks again.
pub fn hide(window: &mut Window, cx: &mut App) -> io::Result<()> {
    fn shown(window: &mut Window, cx: &mut App) {
        // HIK restores visibility before this callback and guards tray Quit
        // with the same Lifecycle::guard_exit as the main window.
        let _ = system::set_resident(false, crate::TITLE, window, cx);
        window.refresh();
    }

    system::set_resident(true, crate::TITLE, window, cx)?;
    if let Err(err) = system::set_tray_show_handler(window, Some(shown), cx) {
        let _ = system::set_resident(false, crate::TITLE, window, cx);
        return Err(err);
    }
    if let Err(err) = system::set_close_to_tray(true, cx) {
        let _ = system::set_resident(false, crate::TITLE, window, cx);
        return Err(err);
    }
    let close = Lifecycle::should_close(window, cx);
    let _ = system::set_close_to_tray(false, cx);
    if close || !system::resident(cx) {
        let _ = system::set_resident(false, crate::TITLE, window, cx);
        return Err(io::Error::other("The system status item is unavailable."));
    }
    Ok(())
}

/// One instance per window. Input is the video's display aspect (including
/// pixel shape and rotation), independent of the render buffer resolution.
#[derive(Default)]
pub struct AspectLock {
    active: Option<f32>,
    #[cfg(target_os = "macos")]
    original: Option<(objc2_foundation::NSSize, objc2_foundation::NSSize)>,
}

impl AspectLock {
    /// Pass `shell.is_compact() && locked` on every render. Native constraints
    /// change only on actual transitions. HIK still owns minimums and Expand.
    pub fn update(&mut self, window: &mut Window, enabled: bool, aspect: f64) -> io::Result<()> {
        let requested = (enabled && aspect != 0.).then_some(aspect as f32);
        if self.active == requested {
            return Ok(());
        }
        // Don't turn corrupt or missing metadata into an enormous OS window.
        if requested.is_some_and(|r| !(0.25..=4.).contains(&r)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.apply(window, requested)?;
        self.active = requested;
        if let Some(ratio) = requested
            && !fullscreen(window)
            && !window.is_maximized()
        {
            let viewport = window.viewport_size();
            let fitted = fit(viewport.width.as_f32(), viewport.height.as_f32(), ratio);
            if fitted.to_device_pixels(window.scale_factor())
                != viewport.to_device_pixels(window.scale_factor())
            {
                window.resize(fitted);
            }
        }
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn apply(&mut self, _: &Window, _: Option<f32>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(target_os = "macos")]
    fn apply(&mut self, window: &Window, ratio: Option<f32>) -> io::Result<()> {
        use objc2_app_kit::NSView;
        use objc2_foundation::NSSize;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let handle =
            HasWindowHandle::window_handle(window).map_err(|_| io::ErrorKind::Unsupported)?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        // SAFETY: update runs on GPUI's main thread. The borrowed handle keeps
        // the content view alive, and no native object outlives this call.
        let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let owner = view.window().ok_or(io::ErrorKind::NotConnected)?;
        if let Some(ratio) = ratio {
            self.original.get_or_insert_with(|| {
                (owner.contentAspectRatio(), owner.contentResizeIncrements())
            });
            owner.setContentAspectRatio(NSSize::new(f64::from(ratio), 1.));
        } else if let Some((aspect, increments)) = self.original.take() {
            // AppKit makes these two constraints mutually exclusive.
            if aspect.width > 0. && aspect.height > 0. {
                owner.setContentAspectRatio(aspect);
            } else {
                owner.setContentResizeIncrements(increments);
            }
        }
        Ok(())
    }
}

fn fit(width: f32, height: f32, ratio: f32) -> gpui::Size<gpui::Pixels> {
    let min = crate::COMPACT_SIZE;
    let height = height
        .min(width / ratio)
        .max(min.height.as_f32())
        .max(min.width.as_f32() / ratio);
    size(px(height * ratio), px(height))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[cfg(not(test))]
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{GetCursorPos, ShowCursor, WindowFromPoint},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GetClientRect, GetWindowRect, WM_NCDESTROY, WM_SIZING, WMSZ_BOTTOM,
                WMSZ_BOTTOMLEFT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
            },
        },
    };

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetPropW, IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, SetPropW,
        ShowWindowAsync,
    };

    // Locate the owner of this app's profile without matching a window title,
    // starting an IPC service or keeping a background timer alive.
    #[cfg(not(test))]
    const OWNER: *const u16 = windows_sys::core::w!("com.1ps3.finseerr.MainWindow");
    #[cfg(test)]
    const OWNER: *const u16 = windows_sys::core::w!("com.1ps3.finseerr.TestWindow");

    pub fn register_main_window(window: &Window) {
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let hwnd = handle.hwnd.get() as HWND;
            // SAFETY: GPUI owns this live window. The property stores only its HWND.
            unsafe { SetPropW(hwnd, OWNER, hwnd) };
        }
    }

    pub fn cursor_over_window(window: &Window) -> bool {
        #[cfg(test)]
        {
            let _ = window;
            false
        }
        #[cfg(not(test))]
        {
            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return false;
            };
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return false;
            };
            let hwnd = handle.hwnd.get() as HWND;
            let mut pt = POINT::default();
            // SAFETY: GetCursorPos writes to a valid stack POINT; WindowFromPoint reads it.
            unsafe { GetCursorPos(&mut pt) != 0 && WindowFromPoint(pt) == hwnd }
        }
    }

    #[cfg(not(test))]
    pub(super) fn set_cursor_hidden(hidden: bool) {
        // SAFETY: ShowCursor updates the calling UI thread's cursor display counter.
        // CursorHider guarantees balanced 1:1 hide/show calls, including on Drop.
        unsafe {
            ShowCursor(if hidden { 0 } else { 1 });
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
        fn SetDllDirectoryW(path_name: *const u16) -> i32;
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut core::ffi::c_void;
        fn QueryFullProcessImageNameW(
            process: *mut core::ffi::c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    pub fn harden_dll_search_order() {
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        // SAFETY: Process-wide kernel32 configuration with a constant flag / static empty UTF-16 string.
        unsafe {
            if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) == 0 {
                let _ = SetDllDirectoryW(windows_sys::core::w!(""));
            }
        }
    }

    fn matches_current_executable(hwnd: HWND, expected: &std::path::Path) -> bool {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let mut pid = 0u32;
        // SAFETY: GetWindowThreadProcessId writes a u32 pid for a live HWND; OpenProcess
        // returns either NULL or a handle closed before returning.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return false;
            }
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut buf = vec![0u16; 4096];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(handle);
            if !ok || len == 0 {
                return false;
            }
            use std::os::windows::ffi::OsStringExt;
            let actual =
                std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
            actual == expected
                || actual
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.to_string_lossy())
        }
    }

    pub fn show_existing() -> io::Result<()> {
        struct Search<'a> {
            expected: &'a std::path::Path,
            owner: HWND,
        }
        unsafe extern "system" fn locate(hwnd: HWND, output: isize) -> i32 {
            // SAFETY: EnumWindows visits live window handles synchronously and
            // output points to the caller's Search for the duration of the call.
            unsafe {
                let search = &mut *(output as *mut Search<'_>);
                if GetPropW(hwnd, OWNER) == hwnd
                    && matches_current_executable(hwnd, search.expected)
                {
                    search.owner = hwnd;
                    return 0;
                }
            }
            1
        }
        let expected = std::env::current_exe()?;
        let mut search = Search {
            expected: &expected,
            owner: std::ptr::null_mut(),
        };
        // A simultaneous launch may see the lock a moment before window creation.
        for _ in 0..20 {
            // SAFETY: All calls use handles only, never memory from the other process.
            unsafe {
                EnumWindows(Some(locate), (&mut search as *mut Search<'_>) as isize);
                if !search.owner.is_null() {
                    ShowWindowAsync(
                        search.owner,
                        if IsIconic(search.owner) != 0 {
                            SW_RESTORE
                        } else {
                            SW_SHOW
                        },
                    );
                    SetForegroundWindow(search.owner);
                    return Ok(());
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err(io::Error::other(
            "Could not find the existing FinSeerr window",
        ))
    }

    impl AspectLock {
        pub(super) fn apply(&mut self, window: &Window, ratio: Option<f32>) -> io::Result<()> {
            let handle =
                HasWindowHandle::window_handle(window).map_err(|_| io::ErrorKind::Unsupported)?;
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return Err(io::ErrorKind::Unsupported.into());
            };
            let hwnd = handle.hwnd.get() as HWND;
            // SAFETY: GPUI owns the HWND on the calling thread. The callback
            // stores only the ratio bits, never a pointer into the view.
            let changed = unsafe {
                match ratio {
                    Some(r) => SetWindowSubclass(hwnd, Some(sizing), 0, r.to_bits() as usize),
                    None => RemoveWindowSubclass(hwnd, Some(sizing), 0),
                }
            };
            if changed == 0 {
                return Err(io::Error::other("Could not change the aspect lock."));
            }
            Ok(())
        }
    }

    unsafe extern "system" fn sizing(
        hwnd: HWND,
        msg: u32,
        edge: usize,
        data: isize,
        id: usize,
        bits: usize,
    ) -> isize {
        // SAFETY: WM_SIZING provides a writable drag rectangle for this call.
        // Never intercept programmatic size requests such as HIK's Expand.
        unsafe {
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(sizing), id);
            } else if msg == WM_SIZING && data != 0 {
                let mut outer = RECT::default();
                let mut client = RECT::default();
                let dpi = GetDpiForWindow(hwnd);
                if dpi != 0
                    && GetWindowRect(hwnd, &mut outer) != 0
                    && GetClientRect(hwnd, &mut client) != 0
                {
                    let frame = (
                        outer.right - outer.left - client.right,
                        outer.bottom - outer.top - client.bottom,
                    );
                    constrain(
                        &mut *(data as *mut RECT),
                        edge as u32,
                        frame,
                        dpi as f32 / 96.,
                        f32::from_bits(bits as u32),
                    );
                    return 1;
                }
            }
            DefSubclassProc(hwnd, msg, edge, data)
        }
    }

    fn constrain(r: &mut RECT, edge: u32, frame: (i32, i32), scale: f32, ratio: f32) {
        let w = r.right as f32 - r.left as f32 - frame.0 as f32;
        let h = r.bottom as f32 - r.top as f32 - frame.1 as f32;
        // A single edge drives its own axis. For corners project the proposed
        // client size onto the aspect line, keeping the opposite corner fixed.
        let height = match edge {
            WMSZ_TOP | WMSZ_BOTTOM => h,
            WMSZ_LEFT | WMSZ_RIGHT => w / ratio,
            _ => (ratio * w + h) / (ratio * ratio + 1.),
        };
        let fitted = fit(height * ratio / scale, height / scale, ratio).to_device_pixels(scale);
        let w = fitted.width.0.saturating_add(frame.0);
        let h = fitted.height.0.saturating_add(frame.1);
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right.saturating_sub(w);
        } else {
            r.right = r.left.saturating_add(w);
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom.saturating_sub(h);
        } else {
            r.bottom = r.top.saturating_add(h);
        }
    }

    #[test]
    fn drag_preserves_opposite_corner_and_uses_client_pixels_at_high_dpi() {
        let mut rect = RECT {
            left: -1000,
            right: -16,
            top: 0,
            bottom: 600,
        };
        constrain(&mut rect, WMSZ_LEFT, (24, 12), 1.5, 16. / 9.);
        assert_eq!((rect.right, rect.top), (-16, 0));
        assert_eq!((rect.right - rect.left, rect.bottom - rect.top), (984, 552));
        rect.left = -100;
        rect.top = 500;
        constrain(&mut rect, WMSZ_TOPLEFT, (24, 12), 1.5, 4. / 3.);
        assert_eq!((rect.right, rect.bottom), (-16, 552));
        let min = crate::COMPACT_SIZE.to_device_pixels(1.5);
        assert_eq!(rect.right - rect.left - 24, min.width.0);
        assert_eq!(
            rect.bottom - rect.top - 12,
            (min.width.0 as f32 * 0.75).round() as i32
        );
    }
}

#[test]
fn locked_size_respects_both_compact_minimums() {
    for ratio in [9. / 16., 4. / 3., 16. / 9., 2.39] {
        let fitted = fit(250., 120., ratio);
        assert!(fitted.width >= crate::COMPACT_SIZE.width);
        assert!(fitted.height >= crate::COMPACT_SIZE.height);
        assert!((fitted.width.as_f32() / fitted.height.as_f32() - ratio).abs() < 0.001);
    }
}
