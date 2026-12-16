//! Scoped display sleep prevention while visible video playback is active.
//! Windows uses handle-scoped Power Requests (`PowerCreateRequest`); macOS uses
//! IOKit `PreventUserIdleDisplaySleep` assertions. Tests never touch the real OS.

trait Backend: Default {
    type Hold;
    fn acquire(&mut self) -> Option<Self::Hold>;
    fn release(&mut self, hold: Self::Hold);
}

struct State<B: Backend> {
    active: bool,
    hold: Option<B::Hold>,
    backend: B,
}

impl<B: Backend> Default for State<B> {
    fn default() -> Self {
        Self {
            active: false,
            hold: None,
            backend: B::default(),
        }
    }
}

impl<B: Backend> State<B> {
    #[cfg(test)]
    fn with_backend(backend: B) -> Self {
        Self {
            active: false,
            hold: None,
            backend,
        }
    }

    fn set(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active {
            self.hold = self.backend.acquire();
        } else if let Some(hold) = self.hold.take() {
            self.backend.release(hold);
        }
    }
}

impl<B: Backend> Drop for State<B> {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Prevents idle display sleep while visible video playback is active.
/// Calling `set` with the current state is a no-op; dropping releases any active hold.
#[derive(Default)]
pub(super) struct Awake {
    state: State<PlatformBackend>,
}

impl Awake {
    pub(super) fn set(&mut self, active: bool) {
        self.state.set(active);
    }

    #[cfg(test)]
    pub(super) fn is_active(&self) -> bool {
        self.state.active
    }
}

#[cfg(all(not(test), windows))]
type PlatformGuard = windows::Guard;

#[cfg(all(not(test), target_os = "macos"))]
type PlatformGuard = macos::Guard;

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
struct PlatformGuard;

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
impl PlatformGuard {
    fn acquire() -> Option<Self> {
        Some(Self)
    }
}

#[cfg(not(test))]
#[derive(Default)]
struct PlatformBackend;

#[cfg(not(test))]
impl Backend for PlatformBackend {
    type Hold = PlatformGuard;

    fn acquire(&mut self) -> Option<Self::Hold> {
        PlatformGuard::acquire()
    }

    fn release(&mut self, _hold: Self::Hold) {}
}

#[cfg(test)]
#[derive(Default)]
struct PlatformBackend;

#[cfg(test)]
impl Backend for PlatformBackend {
    type Hold = ();

    fn acquire(&mut self) -> Option<Self::Hold> {
        Some(())
    }

    fn release(&mut self, _hold: Self::Hold) {}
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod windows {
    use windows_sys::{
        Win32::Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE},
        core::{BOOL, PWSTR},
    };

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
    const POWER_REQUEST_CONTEXT_SIMPLE_STRING: u32 = 1;
    const POWER_REQUEST_DISPLAY_REQUIRED: i32 = 0;
    const POWER_REQUEST_SYSTEM_REQUIRED: i32 = 1;
    const REASON: &str = "FinSeerr video playback";

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct DetailedReason {
        localized_reason_module: HMODULE,
        localized_reason_id: u32,
        reason_string_count: u32,
        reason_strings: *mut PWSTR,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union ReasonUnion {
        #[allow(dead_code)]
        detailed: DetailedReason,
        simple_reason_string: PWSTR,
    }

    #[repr(C)]
    pub(super) struct ReasonContext {
        version: u32,
        flags: u32,
        reason: ReasonUnion,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PowerCreateRequest(context: *const ReasonContext) -> HANDLE;
        fn PowerSetRequest(power_request: HANDLE, request_type: i32) -> BOOL;
        fn PowerClearRequest(power_request: HANDLE, request_type: i32) -> BOOL;
    }

    pub(super) struct Guard {
        handle: HANDLE,
        display: bool,
        system: bool,
    }

    impl Guard {
        pub(super) fn acquire() -> Option<Self> {
            if cfg!(test) {
                return None;
            }
            let mut reason: Vec<u16> = REASON.encode_utf16().chain(std::iter::once(0)).collect();
            let context = ReasonContext {
                version: POWER_REQUEST_CONTEXT_VERSION,
                flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                reason: ReasonUnion {
                    simple_reason_string: reason.as_mut_ptr(),
                },
            };
            // SAFETY: `context` matches Win32 `REASON_CONTEXT` layout and `reason`
            // stays alive and NUL-terminated for this synchronous call.
            let handle = unsafe { PowerCreateRequest(&context) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return None;
            }
            // SAFETY: `handle` is a valid power request handle owned exclusively here.
            let (display, system) = unsafe {
                (
                    PowerSetRequest(handle, POWER_REQUEST_DISPLAY_REQUIRED) != 0,
                    PowerSetRequest(handle, POWER_REQUEST_SYSTEM_REQUIRED) != 0,
                )
            };
            if !display && !system {
                // SAFETY: `handle` is valid and must be closed when no request was set.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return None;
            }
            Some(Self {
                handle,
                display,
                system,
            })
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` is a valid, uniquely owned power request handle
            // and is cleared and closed exactly once here.
            unsafe {
                if self.display {
                    let _ = PowerClearRequest(self.handle, POWER_REQUEST_DISPLAY_REQUIRED);
                }
                if self.system {
                    let _ = PowerClearRequest(self.handle, POWER_REQUEST_SYSTEM_REQUIRED);
                }
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod macos {
    use std::{ffi::c_void, ptr};

    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFIndex = isize;
    type IOReturn = i32;
    type IOPMAssertionLevel = u32;
    type IOPMAssertionID = u32;

    const UTF8_ENCODING: u32 = 0x0800_0100;
    const K_IO_RETURN_SUCCESS: IOReturn = 0;
    const K_IOPM_ASSERTION_LEVEL_ON: IOPMAssertionLevel = 255;
    const K_IOPM_NULL_ASSERTION_ID: IOPMAssertionID = 0;
    // `kIOPMAssertionTypePreventUserIdleDisplaySleep` is a C preprocessor macro
    // in `IOPMLib.h` expanding to `CFSTR("PreventUserIdleDisplaySleep")`.
    pub(super) const ASSERTION_TYPE: &str = "PreventUserIdleDisplaySleep";
    // `IOPMAssertionCreateWithName` caps `AssertionName` at 128 characters.
    pub(super) const ASSERTION_NAME: &str = "FinSeerr video playback";

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            assertion_level: IOPMAssertionLevel,
            assertion_name: CFStringRef,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;
        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    }

    struct CfString(CFStringRef);

    impl CfString {
        fn new(text: &str) -> Option<Self> {
            let len = CFIndex::try_from(text.len()).ok()?;
            // SAFETY: `text` is valid UTF-8 for `len` bytes; null uses the default allocator.
            let raw = unsafe {
                CFStringCreateWithBytes(ptr::null(), text.as_ptr(), len, UTF8_ENCODING, 0)
            };
            if raw.is_null() { None } else { Some(Self(raw)) }
        }

        fn as_ptr(&self) -> CFStringRef {
            self.0
        }
    }

    impl Drop for CfString {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned `CFStringRef` created by `CFStringCreateWithBytes`.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    pub(super) struct Guard {
        id: IOPMAssertionID,
    }

    impl Guard {
        pub(super) fn acquire() -> Option<Self> {
            if cfg!(test) {
                return None;
            }
            let kind = CfString::new(ASSERTION_TYPE)?;
            let name = CfString::new(ASSERTION_NAME)?;
            let mut id: IOPMAssertionID = K_IOPM_NULL_ASSERTION_ID;
            // SAFETY: Both `CFStringRef`s stay alive across the synchronous call,
            // and `id` is a valid writable out-pointer.
            let status = unsafe {
                IOPMAssertionCreateWithName(
                    kind.as_ptr(),
                    K_IOPM_ASSERTION_LEVEL_ON,
                    name.as_ptr(),
                    &mut id,
                )
            };
            if status == K_IO_RETURN_SUCCESS && id != K_IOPM_NULL_ASSERTION_ID {
                Some(Self { id })
            } else {
                None
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.id` is an active assertion ID owned exclusively here.
            unsafe {
                let _ = IOPMAssertionRelease(self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Event {
        Acquire(bool),
        Release,
    }

    #[derive(Default)]
    struct SpyBackend {
        events: Rc<RefCell<Vec<Event>>>,
        fail_acquire: Rc<Cell<bool>>,
    }

    impl Backend for SpyBackend {
        type Hold = ();

        fn acquire(&mut self) -> Option<Self::Hold> {
            let ok = !self.fail_acquire.get();
            self.events.borrow_mut().push(Event::Acquire(ok));
            ok.then_some(())
        }

        fn release(&mut self, _hold: Self::Hold) {
            self.events.borrow_mut().push(Event::Release);
        }
    }

    type Spy = (State<SpyBackend>, Rc<RefCell<Vec<Event>>>, Rc<Cell<bool>>);
    fn spy() -> Spy {
        let events = Rc::new(RefCell::new(Vec::new()));
        let fail_acquire = Rc::new(Cell::new(false));
        let state = State::with_backend(SpyBackend {
            events: Rc::clone(&events),
            fail_acquire: Rc::clone(&fail_acquire),
        });
        (state, events, fail_acquire)
    }

    #[test]
    fn transitions_invoke_backend_only_on_changes() {
        let (mut state, events, _) = spy();
        assert!(events.borrow().is_empty());

        state.set(false);
        assert!(events.borrow().is_empty());

        state.set(true);
        state.set(true);
        state.set(true);
        assert_eq!(*events.borrow(), vec![Event::Acquire(true)]);

        state.set(false);
        state.set(false);
        assert_eq!(*events.borrow(), vec![Event::Acquire(true), Event::Release]);

        state.set(true);
        drop(state);
        assert_eq!(
            *events.borrow(),
            vec![
                Event::Acquire(true),
                Event::Release,
                Event::Acquire(true),
                Event::Release,
            ]
        );
    }

    #[test]
    fn drop_while_inactive_makes_no_backend_calls() {
        let (state, events, _) = spy();
        drop(state);
        assert!(events.borrow().is_empty());

        let (mut state, events, _) = spy();
        state.set(true);
        state.set(false);
        drop(state);
        assert_eq!(*events.borrow(), vec![Event::Acquire(true), Event::Release]);
    }

    #[test]
    fn failed_acquire_does_not_spam_or_spurious_release() {
        let (mut state, events, fail_acquire) = spy();
        fail_acquire.set(true);

        state.set(true);
        state.set(true);
        assert_eq!(*events.borrow(), vec![Event::Acquire(false)]);

        state.set(false);
        assert_eq!(*events.borrow(), vec![Event::Acquire(false)]);

        fail_acquire.set(false);
        state.set(true);
        drop(state);
        assert_eq!(
            *events.borrow(),
            vec![Event::Acquire(false), Event::Acquire(true), Event::Release]
        );
    }

    #[test]
    fn awake_in_tests_tracks_state_without_touching_os() {
        let mut awake = Awake::default();
        assert!(!awake.is_active());
        awake.set(false);
        assert!(!awake.is_active());
        awake.set(true);
        assert!(awake.is_active());
        awake.set(true);
        assert!(awake.is_active());
        awake.set(false);
        assert!(!awake.is_active());
        awake.set(true);
        assert!(awake.is_active());
        drop(awake);
    }

    #[cfg(windows)]
    #[test]
    fn windows_guard_is_disabled_in_tests_and_layout_matches_win32() {
        assert!(windows::Guard::acquire().is_none());
        assert_eq!(
            std::mem::size_of::<windows::ReasonContext>(),
            16 + 2 * std::mem::size_of::<usize>()
        );
        assert_eq!(
            std::mem::align_of::<windows::ReasonContext>(),
            std::mem::align_of::<usize>()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_guard_is_disabled_in_tests_and_constants_valid() {
        assert!(macos::Guard::acquire().is_none());
        assert_eq!(macos::ASSERTION_TYPE, "PreventUserIdleDisplaySleep");
        assert!(macos::ASSERTION_NAME.len() <= 128);
    }
}
