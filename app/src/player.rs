//! One libmpv core per movie. Neither playback nor teardown blocks the GPUI thread.
mod matte;
mod stats;
mod tracks;
use reqwest::{
    blocking::{Client, Response},
    header, redirect,
};
#[cfg(test)]
pub use stats::{AudioCodec, DisplayOutput, HwDec, SourceHdr};
pub use stats::{Telemetry, VideoCodec};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    io::Read,
    ptr::{self, null_mut},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
pub(crate) use tracks::prepare_subtitle;
pub use tracks::{Track, Tracks};

pub struct Frame {
    pub active_aspect: f32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Default)]
pub struct Snapshot {
    pub frame: Option<Frame>,
    pub position: f64,
    pub duration: f64,
    /// False until the server honours a byte-range request.
    pub seekable: bool,
    pub paused: bool,
    pub seeking: bool,
    /// Highest `Player::seek` sequence number whose seek has completed and is
    /// reflected in `position`.
    pub seek_seq: u64,
    pub buffering: bool,
    pub ended: bool,
    pub error: Option<String>,
    pub aspect: f64,
    pub stats: Option<Telemetry>,
    pub tracks: Arc<Tracks>,
}

enum Command {
    Toggle,
    Pause,
    Resume,
    FrameStep(bool),
    Seek(f64, u64),
    Volume(f64),
    SelectSubtitle(Option<i64>),
    SelectAudio(i64),
    Speed(f64),
    SubtitleDelay(f64),
    AudioDelay(f64),
    LevelAudio,
    BoxedSubtitles(bool),
    AddSubtitle(tracks::PreparedSubtitle),
    Stop,
}
/// Upper render cap (4K UHD) and lower viewport floor (64 px) in physical pixels.
const MAX_RENDER_WIDTH: u32 = 3840;
const MAX_RENDER_HEIGHT: u32 = 2160;
const MIN_RENDER_EDGE: u32 = 64;

/// Ignore sub-threshold resize jitter (physical pixels) and coalesce smooth drag
/// resizes while snapping immediately on mode transitions (Compact <-> Normal/Fullscreen).
const VIEWPORT_RESIZE_DEADZONE_PX: u32 = 16;
const VIEWPORT_IMMEDIATE_STEP_PX: u32 = 128;
const VIEWPORT_RESIZE_DEBOUNCE: Duration = Duration::from_millis(120);

/// Maximum number of recycled frame pixel buffers kept per player.
const MAX_POOLED_FRAME_BUFFERS: usize = 2;

fn pack_viewport(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

fn unpack_viewport(packed: u64) -> Option<(u32, u32)> {
    if packed == 0 {
        return None;
    }
    let width = (packed >> 32) as u32;
    let height = (packed & 0xffff_ffff) as u32;
    (width > 0 && height > 0).then_some((width, height))
}

fn compute_render_dimensions(
    src_w: f64,
    src_h: f64,
    viewport: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0. || src_h <= 0. {
        return None;
    }
    let (max_w, max_h) = match viewport {
        Some((vp_w, vp_h)) if vp_w > 0 && vp_h > 0 => (
            f64::from(vp_w.clamp(MIN_RENDER_EDGE, MAX_RENDER_WIDTH)),
            f64::from(vp_h.clamp(MIN_RENDER_EDGE, MAX_RENDER_HEIGHT)),
        ),
        _ => (f64::from(MAX_RENDER_WIDTH), f64::from(MAX_RENDER_HEIGHT)),
    };
    let scale = (max_w / src_w).min(max_h / src_h).min(1.);
    let w = (src_w * scale).round().max(1.) as u32;
    let h = (src_h * scale).round().max(1.) as u32;
    Some((w.min(MAX_RENDER_WIDTH), h.min(MAX_RENDER_HEIGHT)))
}

#[derive(Debug, Default)]
struct ViewportTracker {
    source: Option<(f64, f64)>,
    applied: Option<(u32, u32)>,
    last_viewport: Option<(u32, u32)>,
    pending: Option<((u32, u32), Instant)>,
}

impl ViewportTracker {
    fn evaluate(
        &mut self,
        source_reconfig: Option<(f64, f64)>,
        viewport: Option<(u32, u32)>,
        now: Instant,
    ) -> Option<(u32, u32)> {
        if let Some((sw, sh)) = source_reconfig {
            self.source = Some((sw, sh));
            self.last_viewport = viewport;
            self.pending = None;
            let desired = compute_render_dimensions(sw, sh, viewport)?;
            if self.applied != Some(desired) {
                self.applied = Some(desired);
                return Some(desired);
            }
            return None;
        }
        let (sw, sh) = self.source?;
        if viewport != self.last_viewport {
            self.last_viewport = viewport;
            let desired = compute_render_dimensions(sw, sh, viewport)?;
            match self.applied {
                None => {
                    self.applied = Some(desired);
                    self.pending = None;
                    return Some(desired);
                }
                Some((aw, ah)) => {
                    let dw = desired.0.abs_diff(aw);
                    let dh = desired.1.abs_diff(ah);
                    if dw <= VIEWPORT_RESIZE_DEADZONE_PX && dh <= VIEWPORT_RESIZE_DEADZONE_PX {
                        self.pending = None;
                        return None;
                    }
                    let immediate = dw >= VIEWPORT_IMMEDIATE_STEP_PX
                        || dh >= VIEWPORT_IMMEDIATE_STEP_PX
                        || dw.saturating_mul(5) >= aw
                        || dh.saturating_mul(5) >= ah;
                    if immediate {
                        self.applied = Some(desired);
                        self.pending = None;
                        return Some(desired);
                    }
                    self.pending = Some((desired, now + VIEWPORT_RESIZE_DEBOUNCE));
                    return None;
                }
            }
        }
        if let Some((desired, due)) = self.pending
            && now >= due
        {
            self.pending = None;
            if self.applied != Some(desired) {
                self.applied = Some(desired);
                return Some(desired);
            }
        }
        None
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, due)| due)
    }
}

#[derive(Default)]
struct FramePool {
    buffers: Vec<Vec<u8>>,
}

impl FramePool {
    fn take(&mut self, byte_len: usize) -> Vec<u8> {
        if let Some(index) = self.buffers.iter().position(|buf| buf.len() == byte_len) {
            return self.buffers.swap_remove(index);
        }
        let max_cap = byte_len.saturating_mul(2).max(256 * 1024);
        if let Some(index) = self
            .buffers
            .iter()
            .position(|buf| buf.capacity() >= byte_len && buf.capacity() <= max_cap)
        {
            let mut buf = self.buffers.swap_remove(index);
            buf.resize(byte_len, 0);
            return buf;
        }
        vec![0u8; byte_len]
    }

    fn recycle(&mut self, buf: Vec<u8>) {
        if buf.capacity() == 0 {
            return;
        }
        if self.buffers.len() >= MAX_POOLED_FRAME_BUFFERS {
            self.buffers.remove(0);
        }
        self.buffers.push(buf);
    }
}

fn fill_opaque_alpha(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
}

/// Lightweight handle allowing UI paint callbacks to publish viewport physical
/// pixel sizes without locking or holding `&Player`.
#[derive(Clone)]
pub struct ViewportHandle {
    surface: Arc<Surface>,
    worker: thread::Thread,
}

impl ViewportHandle {
    pub fn set(&self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let packed = pack_viewport(width, height);
        if self.surface.viewport.swap(packed, Ordering::AcqRel) != packed {
            self.worker.unpark();
        }
    }
}

pub struct Player {
    surface: Arc<Surface>,
    commands: mpsc::Sender<Command>,
    worker: thread::Thread,
    latest: Arc<Mutex<Snapshot>>,
    seek_seq: AtomicU64,
}

enum Media {
    Movie {
        url: String,
        authorization: String,
        hold: bool,
        timeline: (f64, f64),
    },
    Trailer(crate::trailers::Trailer),
}
impl Player {
    pub fn open(url: String, authorization: String, start_seconds: f64) -> Self {
        Self::launch(
            Media::Movie {
                url,
                authorization,
                hold: false,
                timeline: (0., 0.),
            },
            start_seconds,
        )
    }
    pub fn progressive(url: String, authorization: String, offset: f64, duration: f64) -> Self {
        Self::launch(
            Media::Movie {
                url,
                authorization,
                hold: false,
                timeline: (offset, duration),
            },
            0.,
        )
    }
    pub fn prepared(url: String, authorization: String, duration: f64) -> Self {
        Self::launch(
            Media::Movie {
                url,
                authorization,
                hold: true,
                timeline: (0., duration),
            },
            0.,
        )
    }
    pub fn trailer(video: crate::trailers::Trailer) -> Self {
        Self::launch(Media::Trailer(video), 0.)
    }
    fn initial_snapshot(media: &Media, start_seconds: f64) -> Snapshot {
        let start = if start_seconds.is_finite() {
            start_seconds.clamp(0., 1e8)
        } else {
            0.
        };
        let (timeline_offset, initial_duration) = match media {
            Media::Movie {
                timeline: (offset, total),
                ..
            } => (
                if offset.is_finite() {
                    offset.max(0.)
                } else {
                    0.
                },
                if total.is_finite() && *total > 0. {
                    *total
                } else {
                    0.
                },
            ),
            Media::Trailer(_) => (0., 0.),
        };
        let initial_position = (start + timeline_offset).clamp(0., 1e8);
        Snapshot {
            position: initial_position,
            duration: initial_duration,
            aspect: 16. / 9.,
            buffering: true,
            ..Default::default()
        }
    }
    fn launch(media: Media, start_seconds: f64) -> Self {
        let (commands, rx) = mpsc::channel();
        let start = if start_seconds.is_finite() {
            start_seconds.clamp(0., 1e8)
        } else {
            0.
        };
        let latest = Arc::new(Mutex::new(Self::initial_snapshot(&media, start)));
        let state = latest.clone();
        let surface = Arc::new(Surface::default());
        let render_surface = surface.clone();
        let worker = thread::spawn(move || {
            if let Err(message) = play(media, start, rx, &state, &render_surface) {
                let mut state = state.lock().unwrap();
                state.error = Some(message.into());
                state.buffering = false;
            }
        })
        .thread()
        .clone();
        Self {
            surface,
            commands,
            worker,
            latest,
            seek_seq: AtomicU64::new(0),
        }
    }
    pub fn detect_bars(&self, enabled: bool) {
        self.surface.detect_bars.store(enabled, Ordering::Relaxed);
    }
    pub fn set_viewport(&self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let packed = pack_viewport(width, height);
        if self.surface.viewport.swap(packed, Ordering::AcqRel) != packed {
            self.worker.unpark();
        }
    }
    pub fn viewport_handle(&self) -> ViewportHandle {
        ViewportHandle {
            surface: Arc::clone(&self.surface),
            worker: self.worker.clone(),
        }
    }
    pub fn recycle_frame(&self, frame: Frame) {
        self.surface.pool.lock().unwrap().recycle(frame.pixels);
    }
    pub fn set_stats_enabled(&self, enabled: bool) {
        if self.surface.stats_enabled.swap(enabled, Ordering::AcqRel) == enabled {
            return;
        }
        if !enabled {
            self.latest.lock().unwrap().stats = None;
        }
        self.worker.unpark();
    }
    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            self.worker.unpark();
        }
    }
    pub fn toggle(&self) {
        self.send(Command::Toggle);
    }
    pub fn pause(&self) {
        self.send(Command::Pause);
    }
    pub fn resume(&self) {
        self.send(Command::Resume);
    }
    pub fn frame_step(&self, forward: bool) {
        self.send(Command::FrameStep(forward));
    }
    pub fn seek(&self, seconds: f64) {
        if seconds.is_finite() {
            let seq = self.seek_seq.fetch_add(1, Ordering::AcqRel) + 1;
            self.send(Command::Seek(seconds.max(0.), seq));
        }
    }
    pub fn seek_seq(&self) -> u64 {
        self.seek_seq.load(Ordering::Acquire)
    }
    pub fn volume(&self, percent: f64) {
        if percent.is_finite() {
            self.send(Command::Volume(percent.clamp(0., 100.)));
        }
    }
    pub fn select_subtitle(&self, id: Option<i64>) {
        match id {
            None => self.send(Command::SelectSubtitle(None)),
            Some(id) => {
                if let Some(id) = tracks::sanitize_track_id(id) {
                    self.send(Command::SelectSubtitle(Some(id)));
                }
            }
        }
    }
    pub fn select_audio(&self, id: i64) {
        if let Some(id) = tracks::sanitize_track_id(id) {
            self.send(Command::SelectAudio(id));
        }
    }
    pub fn speed(&self, speed: f64) {
        if let Some(speed) = tracks::sanitize_speed(speed) {
            self.send(Command::Speed(speed));
        }
    }
    pub fn level_audio(&self) {
        self.send(Command::LevelAudio);
    }
    pub fn audio_delay(&self, seconds: f64) {
        if seconds.is_finite() {
            self.send(Command::AudioDelay(seconds.clamp(-2., 2.)));
        }
    }
    pub fn subtitle_delay(&self, seconds: f64) {
        if let Some(seconds) = tracks::sanitize_delay(seconds) {
            self.send(Command::SubtitleDelay(seconds));
        }
    }
    pub fn boxed_subtitles(&self, boxed: bool) {
        self.send(Command::BoxedSubtitles(boxed));
    }
    pub fn attach_subtitle(&self, prepared: tracks::PreparedSubtitle) {
        self.send(Command::AddSubtitle(prepared));
    }
    #[cfg(test)]
    pub fn add_subtitle(&self, label: String, language: String, bytes: Vec<u8>) {
        if let Some(prepared) = tracks::prepare_subtitle(label, language, bytes) {
            self.send(Command::AddSubtitle(prepared));
        }
    }
    pub fn poll(&self) -> Snapshot {
        let mut s = self.latest.lock().unwrap();
        Snapshot {
            frame: s.frame.take(),
            error: s.error.clone(),
            tracks: Arc::clone(&s.tracks),
            ..*s
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.send(Command::Stop);
    }
}

// libmpv 0.42 client.h, render.h and stream_cb.h. The library outlives
// the core and the separate render worker.
type Ptr = *mut c_void;
type Text = *const c_char;
type Wake = extern "C" fn(Ptr);
type Open = unsafe extern "C" fn(Ptr, Text, *mut StreamInfo) -> i32;
#[repr(C)]
struct Event {
    id: i32,
    error: i32,
    userdata: u64,
    data: Ptr,
}
#[repr(C)]
struct Param(i32, Ptr);
const MPV_FORMAT_STRING: i32 = 1;
const MPV_FORMAT_NODE: i32 = 6;
const MPV_FORMAT_NODE_ARRAY: i32 = 7;

#[repr(C)]
union MpvNodeValue {
    string: *mut c_char,
    list: *mut MpvNodeList,
    _int64: i64,
}

#[repr(C)]
struct MpvNode {
    u: MpvNodeValue,
    format: i32,
}

#[repr(C)]
struct MpvNodeList {
    num: i32,
    values: *mut MpvNode,
    keys: *mut *mut c_char,
}

fn set_string_list_option(api: &Api, handle: Ptr, name: &CStr, values: &[String]) -> bool {
    let Ok(owned) = values
        .iter()
        .map(|value| CString::new(value.as_str()))
        .collect::<std::result::Result<Vec<_>, _>>()
    else {
        return false;
    };
    let mut nodes: Vec<MpvNode> = owned
        .iter()
        .map(|value| MpvNode {
            u: MpvNodeValue {
                string: value.as_ptr().cast_mut(),
            },
            format: MPV_FORMAT_STRING,
        })
        .collect();
    let Ok(num) = i32::try_from(nodes.len()) else {
        return false;
    };
    let mut list = MpvNodeList {
        num,
        values: nodes.as_mut_ptr(),
        keys: null_mut(),
    };
    let mut root = MpvNode {
        u: MpvNodeValue {
            list: ptr::from_mut(&mut list),
        },
        format: MPV_FORMAT_NODE_ARRAY,
    };
    // SAFETY: `owned`, `nodes`, `list`, and `root` remain alive for the entire synchronous call.
    unsafe {
        (api.set_option)(
            handle,
            name.as_ptr(),
            MPV_FORMAT_NODE,
            ptr::from_mut(&mut root).cast(),
        ) >= 0
    }
}
#[repr(C)]
struct StreamInfo {
    cookie: Ptr,
    read: unsafe extern "C" fn(Ptr, *mut u8, u64) -> i64,
    seek: unsafe extern "C" fn(Ptr, i64) -> i64,
    size: unsafe extern "C" fn(Ptr) -> i64,
    close: unsafe extern "C" fn(Ptr),
    cancel: unsafe extern "C" fn(Ptr),
}
type Result<T> = std::result::Result<T, &'static str>;
macro_rules! mpv_api {
    ($($name:ident : ($($arg:ty),*) $(-> $ret:ty)?),* $(,)?) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: libloading::Library,
        }
        impl Api {
            fn load() -> Result<&'static Self> {
                // Pin the verified library, never just its path. A failed
                // extraction or load can be retried on the next playback.
                static API: std::sync::OnceLock<Api> = std::sync::OnceLock::new();
                if let Some(api) = API.get() { return Ok(api); }
                let api = Self::open_library()?;
                Ok(API.get_or_init(|| api))
            }
            fn open_library() -> Result<Self> {
                let file = if cfg!(windows) { "libmpv-2.dll" } else { "libmpv.2.dylib" };
                #[cfg(all(windows,portable))]
                let path = crate::portable::player().map_err(|_| "Could not prepare FinSeerr's player. Check available space in Local AppData.")?;
                #[cfg(not(all(windows,portable)))]
                let path = std::env::current_exe().map_err(|_| "Cannot locate FinSeerr.")?.with_file_name(file);
                #[cfg(all(windows,portable))]
                let _ = file;
                // SAFETY: load the app-local libmpv distribution using its C ABI.
                // On Windows, restrict dependency resolution to System32 so portable
                // launches from Downloads cannot be hijacked by side-by-side DLLs.
                unsafe {
                    #[cfg(windows)]
                    let library = {
                        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
                        libloading::os::windows::Library::load_with_flags(
                            &path,
                            LOAD_LIBRARY_SEARCH_SYSTEM32,
                        )
                        .map(libloading::Library::from)
                        .map_err(|_| "The native player could not load. Check the FinSeerr package.")?
                    };
                    #[cfg(not(windows))]
                    let library = libloading::Library::new(path)
                        .map_err(|_| "The native player could not load. Check the FinSeerr package.")?;
                    Ok(Self {
                        $($name: *library.get(concat!("mpv_", stringify!($name)).as_bytes()).map_err(|_| "This copy of libmpv is incompatible.")?,)*
                        _library: library,
                    })
                }
            }
        }
    };
}
mpv_api! {
    create: () -> Ptr,
    initialize: (Ptr) -> i32,
    terminate_destroy: (Ptr),
    set_option: (Ptr,Text,i32,Ptr) -> i32,
    set_option_string: (Ptr,Text,Text) -> i32,
    get_property: (Ptr,Text,i32,Ptr) -> i32,
    observe_property: (Ptr,u64,Text,i32) -> i32,
    unobserve_property: (Ptr,u64) -> i32,
    free: (Ptr),
    command: (Ptr,*const Text) -> i32,
    wait_event: (Ptr,f64) -> *const Event,
    set_wakeup_callback: (Ptr, Wake, Ptr),
    stream_cb_add_ro: (Ptr,Text,Ptr,Open) -> i32,
    render_context_create: (*mut Ptr,Ptr,*mut Param) -> i32,
    render_context_set_update_callback: (Ptr,Wake,Ptr),
    render_context_update: (Ptr) -> u64,
    render_context_render: (Ptr,*mut Param) -> i32,
    render_context_free: (Ptr),
}
struct Core<'a> {
    api: &'a Api,
    handle: Ptr,
}
impl Drop for Core<'_> {
    fn drop(&mut self) {
        // SAFETY: unique ownership, including partial initialization. Termination
        // synchronously retires every stream callback before Source is dropped.
        unsafe {
            (self.api.terminate_destroy)(self.handle);
        }
    }
}
extern "C" fn wake(data: Ptr) {
    // SAFETY: thread remains alive until the core is fully destroyed.
    unsafe { (&*data.cast::<thread::Thread>()).unpark() }
}
impl Core<'_> {
    fn command(&self, args: &[&CStr]) -> bool {
        let mut list: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
        list.push(ptr::null());
        unsafe { (self.api.command)(self.handle, list.as_ptr()) >= 0 }
    }
    fn observe(&self, id: u64, name: &CStr) -> bool {
        // MPV_FORMAT_NONE
        unsafe { (self.api.observe_property)(self.handle, id, name.as_ptr(), 0) >= 0 }
    }
    fn unobserve(&self, id: u64) -> bool {
        unsafe { (self.api.unobserve_property)(self.handle, id) >= 0 }
    }
    fn number(&self, name: &CStr) -> Option<f64> {
        let mut value = 0f64;
        // MPV_FORMAT_DOUBLE
        let status = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                5,
                ptr::from_mut(&mut value).cast(),
            )
        };
        (status >= 0 && value.is_finite() && value >= 0.).then_some(value)
    }
    fn flag(&self, name: &CStr) -> bool {
        let mut value = 0i32;
        // MPV_FORMAT_FLAG
        unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                3,
                ptr::from_mut(&mut value).cast(),
            ) >= 0
                && value != 0
        }
    }
    fn signed_number(&self, name: &CStr) -> Option<f64> {
        let mut value = 0f64;
        // MPV_FORMAT_DOUBLE
        let status = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                5,
                ptr::from_mut(&mut value).cast(),
            )
        };
        (status >= 0 && value.is_finite()).then_some(value)
    }
    fn count(&self, name: &CStr) -> Option<u64> {
        let mut value = 0i64;
        // MPV_FORMAT_INT64
        let status = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                4,
                ptr::from_mut(&mut value).cast(),
            )
        };
        if status >= 0 {
            u64::try_from(value).ok()
        } else {
            None
        }
    }
    fn with_text<T>(&self, name: &CStr, parse: impl FnOnce(&str) -> T) -> Option<T> {
        struct MpvText<'a>(&'a Api, *mut c_char);
        impl Drop for MpvText<'_> {
            fn drop(&mut self) {
                // SAFETY: libmpv allocated this string for MPV_FORMAT_STRING.
                unsafe {
                    (self.0.free)(self.1.cast());
                }
            }
        }
        let mut raw: *mut c_char = null_mut();
        // MPV_FORMAT_STRING
        let status = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                1,
                ptr::from_mut(&mut raw).cast(),
            )
        };
        if status < 0 || raw.is_null() {
            return None;
        }
        let guard = MpvText(self.api, raw);
        // SAFETY: libmpv guarantees a NUL-terminated string until mpv_free on drop.
        unsafe { CStr::from_ptr(guard.1) }.to_str().ok().map(parse)
    }
}
/// Disable every built-in mpv Lua script before `mpv_initialize`.
/// `load-scripts=no` only skips user scripts; built-in scripts like `console`
/// and `auto_profiles` still invoke LuaJIT and crash under macOS Hardened
/// Runtime without `allow-jit`. Newer options absent in older libmpv builds
/// return `MPV_ERROR_OPTION_NOT_FOUND` (-5) and are safely ignored.
const MPV_ERROR_OPTION_NOT_FOUND: i32 = -5;
const BUILTIN_SCRIPT_OPTIONS: [&CStr; 9] = [
    c"osc",
    c"load-auto-profiles",
    c"load-commands",
    c"load-console",
    c"load-osd-console",
    c"load-context-menu",
    c"load-positioning",
    c"load-select",
    c"load-stats-overlay",
];

fn disable_builtin_scripts(api: &Api, handle: Ptr) -> bool {
    for key in BUILTIN_SCRIPT_OPTIONS {
        // SAFETY: `handle` is live and `key`/`"no"` are static NUL-terminated strings.
        let status = unsafe { (api.set_option_string)(handle, key.as_ptr(), c"no".as_ptr()) };
        if status < 0 && status != MPV_ERROR_OPTION_NOT_FOUND {
            return false;
        }
    }
    true
}

/// The original curtain cue is an in-memory WAV. A separate audio-only core
/// never touches Jellyfin credentials, the video surface or playback reports.
pub(crate) fn play_intro(cue: &CStr, stopped: &AtomicBool) -> Result<()> {
    const FAILED: &str = "Cannot play the cinema introduction.";
    let api = Api::load()?;
    let worker = thread::current();
    // SAFETY: Core owns this handle and tears down callbacks before the
    // worker goes out of scope, just like the feature player below.
    let handle = unsafe { (api.create)() };
    if handle.is_null() {
        return Err(FAILED);
    }
    let core = Core { api, handle };
    for (key, val) in [
        (c"config", c"no"),
        (c"terminal", c"no"),
        (c"load-scripts", c"no"),
        (c"ytdl", c"no"),
        (c"vid", c"no"),
        (c"sub-auto", c"no"),
        (c"audio-file-auto", c"no"),
        (c"ordered-chapters", c"no"),
        (c"autoload-files", c"no"),
        (c"cover-art-auto", c"no"),
        (c"access-references", c"no"),
        (c"load-unsafe-playlists", c"no"),
        (c"cookies", c"no"),
        #[cfg(test)]
        (c"ao", c"null"),
    ] {
        if unsafe { (api.set_option_string)(handle, key.as_ptr(), val.as_ptr()) } < 0 {
            return Err(FAILED);
        }
    }
    if !disable_builtin_scripts(api, handle) {
        return Err(FAILED);
    }
    unsafe {
        if (api.initialize)(handle) < 0 {
            return Err(FAILED);
        }
        (api.set_wakeup_callback)(handle, wake, ptr::from_ref(&worker).cast_mut().cast());
    }
    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    if !core.command(&[c"loadfile", cue]) {
        return Err(FAILED);
    }
    let mut loaded = false;
    while !stopped.load(Ordering::Acquire) {
        // SAFETY: the borrowed event lasts until the next wait_event call.
        let event = unsafe { &*(api.wait_event)(handle, 0.) };
        match event.id {
            0 => thread::park(),
            1 => return Err(FAILED),
            7 => {
                // MPV_EVENT_END_FILE, with MPV_END_FILE_REASON_EOF.
                return if loaded
                    && !event.data.is_null()
                    && unsafe { *event.data.cast::<i32>() } == 0
                {
                    Ok(())
                } else {
                    Err(FAILED)
                };
            }
            8 => loaded = true, // MPV_EVENT_FILE_LOADED
            _ => {}
        }
    }
    Ok(())
}

struct Renderer<'a> {
    api: &'a Api,
    renderer: Ptr,
    prefer_bgra: bool,
}
// SAFETY: libmpv permits moving the software renderer between threads,
// provided that only one thread at a time makes render calls. It is never
// shared. The controller cannot wait on a renderer that needs a client call.
unsafe impl Send for Renderer<'_> {}
impl Drop for Renderer<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.render_context_free)(self.renderer);
        }
    }
}
#[derive(Default)]
struct Surface {
    detect_bars: AtomicBool,
    stats_enabled: AtomicBool,
    viewport: AtomicU64,
    dimensions: Mutex<Option<(u32, u32)>>,
    pool: Mutex<FramePool>,
    rendered: AtomicBool,
    stop: AtomicBool,
}
impl Renderer<'_> {
    fn run(self, surface: &Surface, state: &Mutex<Snapshot>) -> Result<()> {
        let worker = thread::current();
        // Locals drop in reverse order, even on a draw error. Free the context
        // before the update callback's pointer to `worker` expires.
        let mut renderer = self;
        unsafe {
            (renderer.api.render_context_set_update_callback)(
                renderer.renderer,
                wake,
                ptr::from_ref(&worker).cast_mut().cast(),
            );
        }
        let mut detector = matte::Detector::default();
        let mut last_rendered_size: Option<(u32, u32)> = None;
        while !surface.stop.load(Ordering::Acquire) {
            // Wait for the controller to publish the viewport-clamped render dimensions.
            let dimensions = *surface.dimensions.lock().unwrap();
            if let Some((w, h)) = dimensions {
                let update = unsafe { (renderer.api.render_context_update)(renderer.renderer) };
                let resized =
                    surface.rendered.load(Ordering::Acquire) && last_rendered_size != Some((w, h));
                if (update & 1) != 0 || resized {
                    let mut frame = renderer.draw(w, h, &surface.pool)?;
                    if surface.detect_bars.load(Ordering::Relaxed) {
                        frame.active_aspect =
                            detector.active_aspect_at(w, h, &frame.pixels, Instant::now());
                    } else {
                        detector = Default::default();
                    }
                    let replaced = {
                        let mut s = state.lock().unwrap();
                        s.aspect = frame.width as f64 / frame.height as f64;
                        s.frame.replace(frame)
                    };
                    if let Some(dropped) = replaced {
                        surface.pool.lock().unwrap().recycle(dropped.pixels);
                    }
                    last_rendered_size = Some((w, h));
                    surface.rendered.store(true, Ordering::Release);
                }
            }
            thread::park();
        }
        Ok(())
    }
    fn render_sw(
        &self,
        width: u32,
        height: u32,
        stride: usize,
        format: &CStr,
        pixels: &mut [u8],
    ) -> bool {
        let mut size = [width as i32, height as i32];
        let mut stride = stride;
        // SW_SIZE, SW_FORMAT, SW_STRIDE and SW_POINTER. The pointers remain
        // valid through the synchronous render call, including the last row.
        let mut params = [
            Param(17, size.as_mut_ptr().cast()),
            Param(18, format.as_ptr().cast_mut().cast()),
            Param(19, ptr::from_mut(&mut stride).cast()),
            Param(20, pixels.as_mut_ptr().cast()),
            Param(0, null_mut()),
        ];
        unsafe { (self.api.render_context_render)(self.renderer, params.as_mut_ptr()) >= 0 }
    }
    fn draw(&mut self, width: u32, height: u32, pool: &Mutex<FramePool>) -> Result<Frame> {
        let Some(stride) = (width as usize).checked_mul(4) else {
            return Err("Video dimensions out of range.");
        };
        let Some(byte_len) = stride.checked_mul(height as usize) else {
            return Err("Video dimensions out of range.");
        };
        let mut pixels = pool.lock().unwrap().take(byte_len);
        if pixels.as_ptr().align_offset(4) != 0 {
            return Err("Video surface alignment failed.");
        }
        // Prefer `bgra` so libswscale writes opaque alpha=255 in its SIMD
        // conversion pass and skips a separate full-frame alpha rewrite.
        // Fall back transparently to `bgr0` + alpha fill if unsupported.
        if self.prefer_bgra {
            if self.render_sw(width, height, stride, c"bgra", &mut pixels) {
                return Ok(Frame {
                    active_aspect: width as f32 / height as f32,
                    width,
                    height,
                    pixels,
                });
            }
            self.prefer_bgra = false;
        }
        if !self.render_sw(width, height, stride, c"bgr0", &mut pixels) {
            pool.lock().unwrap().recycle(pixels);
            return Err("Cannot render this video.");
        }
        // bgr0's last byte is unspecified. GPUI wants opaque BGRA.
        fill_opaque_alpha(&mut pixels);
        Ok(Frame {
            active_aspect: width as f32 / height as f32,
            width,
            height,
            pixels,
        })
    }
}

fn play(
    media: Media,
    start: f64,
    commands: mpsc::Receiver<Command>,
    state: &Mutex<Snapshot>,
    surface: &Surface,
) -> Result<()> {
    let api = Api::load()?;
    let subtitles = tracks::SubtitleStore::default();
    let mut trailer = None;
    let is_trailer = matches!(media, Media::Trailer(_));
    let mut trailer_local = false;
    let mut split_audio = false;
    let source = match media {
        Media::Movie {
            url,
            authorization,
            hold,
            timeline,
        } => {
            let mut s = Source::new(url, authorization, start > 0.)?;
            s.hold = hold;
            s.timeline = timeline;
            Some(s)
        }
        Media::Trailer(t) => match t.media {
            crate::trailers::Media::Jellyfin(stream) => {
                // Only the private, redirect-disabled callback sees this header.
                Some(Source::new(stream.url, stream.authorization, false)?)
            }
            public => {
                trailer = Some(public);
                None
            }
        },
    };
    let worker = thread::current();
    let thread_ptr = ptr::from_ref(&worker).cast_mut().cast();
    let handle = unsafe { (api.create)() };
    const INIT: &str = "Cannot initialise the native player.";
    if handle.is_null() {
        return Err(INIT);
    }
    let core = Core { api, handle };
    let mut context = null_mut();
    let offset = CString::new(format!("{start:.3}")).unwrap();
    for (key, val) in [
        (c"config", c"no"),
        (c"terminal", c"no"),
        (c"load-scripts", c"no"),
        (c"ytdl", c"no"),
        (c"sub-auto", c"no"),
        (c"audio-file-auto", c"no"),
        (c"ordered-chapters", c"no"),
        (c"cover-art-auto", c"no"),
        (c"load-unsafe-playlists", c"no"),
        (c"cookies", c"no"),
        // Rely on the TLS backend's own system trust (Schannel on Windows;
        // Secure Transport or OpenSSL's OPENSSLDIR roots on macOS).
        // Do NOT set `tls-ca-file`: FFmpeg's Secure Transport backend opens
        // that path through `ffio_open_whitelist`, which fails when
        // `protocol_whitelist` excludes `file` for HTTPS trailer streams.
        (c"tls-verify", c"yes"),
        (c"vo", c"libmpv"),
        // Under `vo=libmpv` software rendering (`"sw"`), `auto-safe` disables
        // `*-copy` hardware decoders and forces pure CPU decoding. `auto-copy-safe`
        // keeps mpv's safe decoder allowlist while enabling D3D11VA/VideoToolbox
        // hardware decode copy-back.
        (c"hwdec", c"auto-copy-safe"),
        // Render target dimensions are already clamped to `dwidth`/`dheight`;
        // disabling mpv's internal aspect padding avoids 1 px transparent letterbox
        // borders on sub-pixel aspect rounding when rendering directly to `bgra`.
        (c"keepaspect", c"no"),
        (c"cache", c"yes"),
        (c"alang", c"eng,en"),
        (c"sid", c"no"),
        (c"start", &offset),
    ] {
        if unsafe { (api.set_option_string)(handle, key.as_ptr(), val.as_ptr()) } < 0 {
            return Err(INIT);
        }
    }
    if !disable_builtin_scripts(api, handle) {
        return Err(INIT);
    }
    let mut target = c"finseerr://video".to_owned();
    if source.as_ref().is_some_and(|s| s.hold)
        && unsafe { (api.set_option_string)(handle, c"pause".as_ptr(), c"yes".as_ptr()) } < 0
    {
        return Err(INIT);
    }
    let option = |name: &CStr, value: &str| -> Result<()> {
        let value = CString::new(value).map_err(|_| INIT)?;
        if unsafe { (api.set_option_string)(handle, name.as_ptr(), value.as_ptr()) } < 0 {
            return Err(INIT);
        }
        Ok(())
    };
    if let Some(media) = trailer {
        use crate::trailers::Media as Preview;
        let (video, audio) = match media {
            Preview::Files { video, audio } => {
                if !video.is_file() || audio.as_ref().is_some_and(|a| !a.is_file()) {
                    return Err("The cached trailer is incomplete.");
                }
                option(c"access-references", "no")?;
                trailer_local = true;
                (
                    video.to_string_lossy().into_owned(),
                    audio.map(|a| a.to_string_lossy().into_owned()),
                )
            }
            Preview::Public {
                url,
                audio,
                headers,
            } => {
                option(c"network-timeout", "20")?;
                // Omit `reconnect_streamed=1`: FFmpeg 9.1 loops with zlib
                // `inflate: -3` when reconnecting mid-stream on gzip-compressed
                // HLS playlists (e.g. Apple TV previews). `reconnect=1` plus
                // `reconnect_on_network_error=1` still recovers transient drops.
                if url.starts_with("https://") {
                    option(
                        c"stream-lavf-o",
                        "reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=4,protocol_whitelist=\"https,tls,tcp,crypto\"",
                    )?;
                    option(
                        c"demuxer-lavf-o",
                        "protocol_whitelist=\"https,tls,tcp,crypto\"",
                    )?;
                } else {
                    option(
                        c"stream-lavf-o",
                        "reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=4",
                    )?;
                }
                let mut header_fields = Vec::new();
                for (name, value) in headers {
                    if name.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                        || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                    {
                        return Err(INIT);
                    }
                    if name.eq_ignore_ascii_case("user-agent") {
                        option(c"user-agent", &value)?;
                    } else {
                        header_fields.push(format!("{name}: {value}"));
                    }
                }
                if !header_fields.is_empty()
                    && !set_string_list_option(api, handle, c"http-header-fields", &header_fields)
                {
                    return Err(INIT);
                }
                (url, audio)
            }
            Preview::Jellyfin(_) => unreachable!("private stream already registered"),
        };
        target = CString::new(video).map_err(|_| INIT)?;
        if let Some(audio) = audio {
            if !set_string_list_option(api, handle, c"audio-files", &[audio]) {
                return Err(INIT);
            }
            split_audio = true;
        }
    } else {
        // Private Jellyfin streams (finseerr://video) must never follow external
        // playlist or container references out of the redirect-disabled Rust client.
        option(c"access-references", "no")?;
    }
    let mut params = [
        Param(1, c"sw".as_ptr().cast_mut().cast()),
        Param(0, null_mut()),
    ];
    // SAFETY: worker, subtitles and source stay in this scope until after Core::drop.
    unsafe {
        if (api.initialize)(handle) < 0
            || source.as_ref().is_some_and(|source| {
                (api.stream_cb_add_ro)(
                    handle,
                    c"finseerr".as_ptr(),
                    ptr::from_ref(source).cast_mut().cast(),
                    open_stream,
                ) < 0
            })
            || (api.stream_cb_add_ro)(
                handle,
                c"finseerr-sub".as_ptr(),
                ptr::from_ref(&subtitles).cast_mut().cast(),
                tracks::open_subtitle_stream,
            ) < 0
            || (api.render_context_create)(&mut context, handle, params.as_mut_ptr()) < 0
        {
            return Err(INIT);
        }
        (api.set_wakeup_callback)(handle, wake, thread_ptr);
    }
    let renderer = Renderer {
        api,
        renderer: context,
        prefer_bgra: true,
    };
    thread::scope(|scope| {
        let thread = scope.spawn(|| renderer.run(surface, state));
        struct StopGuard<'a> {
            surface: &'a Surface,
            thread: thread::Thread,
        }
        impl Drop for StopGuard<'_> {
            fn drop(&mut self) {
                self.surface.stop.store(true, Ordering::Release);
                self.thread.unpark();
            }
        }
        let guard = StopGuard {
            surface,
            thread: thread.thread().clone(),
        };
        let result = control(
            &core,
            commands,
            state,
            source.as_ref(),
            is_trailer,
            trailer_local,
            split_audio,
            &subtitles,
            &target,
            surface,
            &thread,
        );
        drop(guard);
        thread.join().map_err(|_| "The video renderer stopped.")??;
        result
    })
}
enum StatsUpdate {
    Keep,
    Clear,
    Set(Telemetry),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum SeekPhase {
    #[default]
    Idle,
    Queued(Instant),
    Seeking,
}

/// Serializes native `libmpv` seeks so at most one `seek` command is in flight
/// inside mpv at a time, while coalescing newer UI seeks into a single pending
/// target. This guarantees events from an earlier seek can never complete a
/// newer `seek_seq`.
#[derive(Debug, Default)]
struct SeekTracker {
    active_seek: Option<u64>,
    queued_seek: Option<(f64, u64)>,
    completed_seek_seq: u64,
    phase: SeekPhase,
}

impl SeekTracker {
    fn enqueue(&mut self, seconds: f64, seq: u64) {
        self.queued_seek = Some((seconds, seq));
    }

    fn on_seek_event(&mut self) {
        if self.active_seek.is_some() && matches!(self.phase, SeekPhase::Queued(_)) {
            self.phase = SeekPhase::Seeking;
        }
    }

    fn on_playback_restart(&mut self) {
        if self.active_seek.is_some() && self.phase == SeekPhase::Seeking {
            self.phase = SeekPhase::Idle;
        }
    }

    fn on_queue_overflow(&mut self, mpv_seeking: bool) {
        if self.active_seek.is_some() && self.phase == SeekPhase::Seeking && !mpv_seeking {
            self.phase = SeekPhase::Idle;
        }
    }

    fn settle_active(&mut self, mpv_seeking: bool, has_position: bool, now: Instant) {
        let Some(active_seq) = self.active_seek else {
            return;
        };
        let done = has_position
            && !mpv_seeking
            && match self.phase {
                SeekPhase::Idle | SeekPhase::Seeking => true,
                SeekPhase::Queued(queued_at) => {
                    now.saturating_duration_since(queued_at) >= Duration::from_millis(250)
                }
            };
        if done {
            self.active_seek = None;
            self.phase = SeekPhase::Idle;
            self.completed_seek_seq = active_seq;
        }
    }

    fn next_native_seek(&mut self) -> Option<(f64, u64)> {
        if self.active_seek.is_none() {
            self.queued_seek.take()
        } else {
            None
        }
    }

    fn mark_dispatched(&mut self, seq: u64, accepted: bool, now: Instant) {
        if accepted {
            self.active_seek = Some(seq);
            self.phase = SeekPhase::Queued(now);
        } else {
            self.completed_seek_seq = seq;
            self.phase = SeekPhase::Idle;
        }
    }

    fn completed_seek_seq(&self) -> u64 {
        self.completed_seek_seq
    }

    fn has_pending(&self) -> bool {
        self.active_seek.is_some() || self.queued_seek.is_some()
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep renderer and subtitle callback lifetimes scoped to the native playback worker"
)]
fn drain_mpv_events(
    core: &Core,
    source: Option<&Source>,
    is_trailer: bool,
    split_audio: bool,
    subtitles: &tracks::SubtitleStore,
    surface: &Surface,
    state: &Mutex<Snapshot>,
    total: f64,
    tracker: &mut tracks::Tracker,
    sampler: &mut stats::Sampler,
    configure: &mut bool,
    seek_tracker: &mut SeekTracker,
) -> Result<bool> {
    const FAILED: &str = "Cannot play this copy. Check your connection or choose another source.";
    loop {
        // SAFETY: event data belongs to this handle until the next wait.
        let event = unsafe { &*(core.api.wait_event)(core.handle, 0.) };
        match event.id {
            0 => return Ok(true),
            7 => {
                // MPV_EVENT_END_FILE, reason is the first i32.
                if source.is_some_and(Source::resume_blocked) {
                    return Err(
                        "This server doesn’t support byte ranges, so FinSeerr can’t resume this copy. Your saved position is unchanged.",
                    );
                }
                if event.data.is_null()
                    || unsafe { *event.data.cast::<i32>() } != 0
                    || source.is_some_and(|s| s.failed.load(Ordering::Acquire))
                    || !surface.rendered.load(Ordering::Acquire)
                {
                    if is_trailer {
                        // mpv_event_end_file begins with reason and error (two C ints).
                        let code = if event.data.is_null() {
                            0
                        } else {
                            // SAFETY: valid until the next mpv_wait_event on this handle.
                            unsafe { *event.data.cast::<i32>().add(1) }
                        };
                        return Err(match code {
                            -13 => "Couldn’t open the trailer stream.",
                            -14 => "Couldn’t start audio output for this trailer.",
                            -15 => "Couldn’t start video output for this trailer.",
                            -16 => "This trailer has no playable tracks.",
                            -17 | -18 => "The trailer format is unsupported.",
                            _ => "Trailer playback was interrupted.",
                        });
                    }
                    return Err(FAILED);
                }
                let mut s = state.lock().unwrap();
                // A chunked transcode can close cleanly when its upstream
                // encoder fails. Keep the last real frame for recovery.
                if source.is_some_and(|source| !source.seekable())
                    && premature_eof(s.position, total)
                {
                    return Err(FAILED);
                }
                s.ended = true;
                s.buffering = false;
                if s.duration > 0. {
                    s.position = s.duration;
                }
                return Ok(false);
            }
            8 => {
                // MPV_EVENT_FILE_LOADED
                // An inaccessible external audio stream can otherwise
                // look like successful video-only playback.
                if split_audio && core.count(c"aid").is_none() {
                    return Err("Couldn’t load the trailer audio.");
                }
                tracker.on_file_loaded(core, subtitles);
                sampler.invalidate();
            }
            17 => {
                *configure = true; // MPV_EVENT_VIDEO_RECONFIG
                sampler.invalidate();
            }
            18 => {
                // MPV_EVENT_AUDIO_RECONFIG
                tracker.mark_tracks_dirty();
                sampler.invalidate();
            }
            20 => {
                // MPV_EVENT_SEEK
                tracker.mark_text_dirty();
                seek_tracker.on_seek_event();
            }
            21 => {
                // MPV_EVENT_PLAYBACK_RESTART
                tracker.mark_text_dirty();
                seek_tracker.on_playback_restart();
            }
            22 => {
                // MPV_EVENT_PROPERTY_CHANGE
                tracker.on_property_change(event.userdata);
            }
            24 => {
                // MPV_EVENT_QUEUE_OVERFLOW
                tracker.on_queue_overflow();
                seek_tracker.on_queue_overflow(core.flag(c"seeking"));
            }
            _ => {}
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep renderer and subtitle callback lifetimes scoped to the native playback worker"
)]
fn control(
    core: &Core,
    commands: mpsc::Receiver<Command>,
    state: &Mutex<Snapshot>,
    source: Option<&Source>,
    is_trailer: bool,
    trailer_local: bool,
    split_audio: bool,
    subtitles: &tracks::SubtitleStore,
    target_url: &CStr,
    surface: &Surface,
    renderer: &thread::ScopedJoinHandle<Result<()>>,
) -> Result<()> {
    const FAILED: &str = "Cannot play this copy. Check your connection or choose another source.";
    let (offset, total) = source.map_or((0., 0.), |s| s.timeline);
    let mut tracker = tracks::Tracker::new();
    tracker.timeline_offset = offset;
    tracker.attach(core);
    if !core.command(&[c"loadfile", target_url]) {
        return Err(FAILED);
    }
    let mut configure = true;
    let mut viewport_tracker = ViewportTracker::default();
    let mut sampler = stats::Sampler::default();
    let mut seek_tracker = SeekTracker::default();
    loop {
        if renderer.is_finished() {
            return Err(FAILED);
        }
        // Collapse drag updates to avoid queuing a decoder seek at every
        // intermediate position while the user is still moving the slider.
        let mut speed_target = None;
        let mut delay_target = None;
        let can_seek = if is_trailer {
            trailer_local || core.flag(c"seekable")
        } else {
            offset == 0. && source.is_some_and(Source::seekable)
        };
        for command in commands.try_iter() {
            match command {
                Command::Stop => return Ok(()),
                Command::Toggle => {
                    core.command(&[c"cycle", c"pause"]);
                    tracker.on_resume(core);
                }
                Command::Pause => {
                    core.command(&[c"set", c"pause", c"yes"]);
                }
                Command::Resume => {
                    core.command(&[c"set", c"pause", c"no"]);
                    tracker.on_resume(core);
                }
                Command::FrameStep(forward) => {
                    if core.flag(c"pause") && (forward || can_seek) {
                        core.command(&[if forward {
                            c"frame-step"
                        } else {
                            c"frame-back-step"
                        }]);
                        tracker.mark_text_dirty();
                    }
                }
                Command::Seek(s, seq) => seek_tracker.enqueue(s, seq),
                Command::Volume(v) => {
                    core.command(&[c"set", c"volume", &CString::new(v.to_string()).unwrap()]);
                }
                Command::SelectSubtitle(id) => tracker.select_subtitle(core, id),
                Command::SelectAudio(id) => {
                    if tracker.select_audio(core, id) {
                        sampler.invalidate();
                    }
                }
                Command::Speed(speed) => speed_target = Some(speed),
                Command::SubtitleDelay(seconds) => delay_target = Some(seconds),
                Command::LevelAudio => {
                    core.command(&[c"af",c"set",c"lavfi=[acompressor=threshold=0.125:ratio=3:attack=15:release=250:makeup=2,alimiter=limit=0.95:level=false:latency=true]"]);
                }
                Command::AudioDelay(seconds) => {
                    if let Ok(value) = CString::new(format!("{seconds:.3}")) {
                        core.command(&[c"set", c"audio-delay", &value]);
                    }
                }
                Command::BoxedSubtitles(boxed) => tracker.set_boxed(core, boxed),
                Command::AddSubtitle(sub) => tracker.add_subtitle(core, subtitles, sub),
            }
        }
        if let Some(speed) = speed_target {
            tracker.set_speed(core, speed);
        }
        if let Some(seconds) = delay_target {
            tracker.set_delay(core, seconds);
        }
        if !drain_mpv_events(
            core,
            source,
            is_trailer,
            split_audio,
            subtitles,
            surface,
            state,
            total,
            &mut tracker,
            &mut sampler,
            &mut configure,
            &mut seek_tracker,
        )? {
            return Ok(());
        }
        let now = Instant::now();
        let source_reconfig = if configure
            && let (Some(w), Some(h)) = (core.number(c"dwidth"), core.number(c"dheight"))
            && w > 0.
            && h > 0.
        {
            configure = false;
            Some((w, h))
        } else {
            None
        };
        let requested_viewport = unpack_viewport(surface.viewport.load(Ordering::Acquire));
        if let Some(dims) = viewport_tracker.evaluate(source_reconfig, requested_viewport, now) {
            *surface.dimensions.lock().unwrap() = Some(dims);
            renderer.thread().unpark();
        }
        // Read `seeking` before `time-pos` so a `false` seeking flag guarantees
        // `position` already reflects the completed seek.
        let mpv_seeking = core.flag(c"seeking");
        let position = core.number(c"time-pos");
        let duration = core.number(c"duration");
        let paused = core.flag(c"pause");
        seek_tracker.settle_active(mpv_seeking, position.is_some(), now);
        // Only issue the next coalesced seek once no native seek is active in libmpv.
        if let Some((s, seq)) = seek_tracker.next_native_seek() {
            let accepted = can_seek
                && core.command(&[
                    c"seek",
                    &CString::new(format!("{s:.3}")).unwrap(),
                    c"absolute+exact",
                ]);
            if accepted {
                sampler.invalidate();
                tracker.mark_text_dirty();
            }
            seek_tracker.mark_dispatched(seq, accepted, Instant::now());
        }
        // time-pos can already show the requested time before the new frame
        // is decoded. SyncPlay must wait for the paused seek to finish.
        let seeking = paused && (mpv_seeking || seek_tracker.has_pending());
        let rendered = surface.rendered.load(Ordering::Acquire);
        let paused_for_cache = rendered && core.flag(c"paused-for-cache");
        let buffering = !rendered || paused_for_cache;
        let stats_update = if surface.stats_enabled.load(Ordering::Acquire) {
            if sampler.sample_due(now) {
                StatsUpdate::Set(stats::sample(core, position, rendered, paused_for_cache))
            } else {
                StatsUpdate::Keep
            }
        } else if sampler.reset_if_active() {
            StatsUpdate::Clear
        } else {
            StatsUpdate::Keep
        };
        let tracks_update = tracker.refresh(core, !paused);
        {
            let mut s = state.lock().unwrap();
            s.seekable = if is_trailer {
                trailer_local || core.flag(c"seekable")
            } else {
                offset == 0. && source.is_some_and(Source::seekable)
            };
            if let Some(p) = position {
                s.position = p + offset;
            }
            if total > offset {
                s.duration = total;
            } else if let Some(d) = duration {
                s.duration = d + offset;
            }
            s.paused = paused;
            s.seeking = seeking;
            s.seek_seq = seek_tracker.completed_seek_seq();
            s.buffering = buffering;
            match stats_update {
                StatsUpdate::Set(telemetry) if surface.stats_enabled.load(Ordering::Acquire) => {
                    s.stats = Some(telemetry);
                }
                StatsUpdate::Clear | StatsUpdate::Set(_) => {
                    s.stats = None;
                }
                StatsUpdate::Keep => {}
            }
            if let Some(tracks) = tracks_update {
                s.tracks = tracks;
            }
        }
        // Render and event callbacks wake us immediately. A delayed first
        // frame is never treated as a failure, even with a zero-length cache.
        if let Some(due) = viewport_tracker.next_deadline() {
            let remaining = due.saturating_duration_since(Instant::now());
            let cap = if seek_tracker.has_pending() {
                Duration::from_millis(20)
            } else {
                Duration::from_millis(150)
            };
            thread::park_timeout(remaining.min(cap));
        } else if paused && !buffering && !seeking && !seek_tracker.has_pending() {
            thread::park();
        } else if seek_tracker.has_pending() {
            thread::park_timeout(Duration::from_millis(20));
        } else {
            thread::park_timeout(Duration::from_millis(150));
        }
    }
}

fn premature_eof(position: f64, duration: f64) -> bool {
    duration > 0. && duration - position > (duration * 0.05).clamp(15., 120.)
}

#[test]
fn interrupted_conversion_preserves_progress_before_credits() {
    assert!(premature_eof(6., 7200.));
    assert!(premature_eof(3606., 7200.));
    assert!(!premature_eof(7198., 7200.));
    assert!(!premature_eof(0., 0.));
}

// The URL and token stay in the HTTP client. mpv receives only finseerr://video.
// Redirects, embedded playlist entries and external subtitles cannot inherit
// the Jellyfin header. reqwest timeouts apply to individual blocked reads.
#[derive(Clone)]
struct Source {
    url: String,
    authorization: String,
    client: Client,
    failed: Arc<AtomicBool>,
    supports_range: Arc<OnceLock<bool>>,
    resuming: bool,
    hold: bool,
    timeline: (f64, f64),
}
impl Source {
    fn new(url: String, authorization: String, resuming: bool) -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(7))
            .tcp_keepalive(Duration::from_secs(30))
            // The blocking client applies this separately to each blocked read.
            .timeout(Duration::from_secs(20))
            .redirect(redirect::Policy::none())
            .no_gzip()
            .no_deflate()
            .build()
            .map_err(|_| "Cannot start the video connection.")?;
        Ok(Self {
            url,
            authorization,
            client,
            failed: Arc::default(),
            supports_range: Arc::default(),
            resuming,
            timeline: (0., 0.),
            hold: false,
        })
    }
    fn seekable(&self) -> bool {
        self.supports_range.get() == Some(&true)
    }
    fn resume_blocked(&self) -> bool {
        self.resuming && self.supports_range.get() == Some(&false)
    }
    fn range(&self, offset: u64) -> Option<(Response, Option<u64>, bool)> {
        let response = self
            .client
            .get(&self.url)
            .header(header::AUTHORIZATION, &self.authorization)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, format!("bytes={offset}-"))
            .send()
            .ok()?;
        if let Some(encoding) = response.headers().get(header::CONTENT_ENCODING)
            && !encoding
                .to_str()
                .is_ok_and(|value| value.trim().eq_ignore_ascii_case("identity"))
        {
            return None;
        }
        match response.status().as_u16() {
            200 if offset == 0 => {
                let length = response.content_length();
                Some((response, length, false))
            }
            206 => {
                let content = response
                    .headers()
                    .get(header::CONTENT_RANGE)?
                    .to_str()
                    .ok()?;
                let (range, total) = content.strip_prefix("bytes ")?.split_once('/')?;
                let (first, last) = range.split_once('-')?;
                let length = total.parse::<u64>().ok()?;
                if first.parse::<u64>().ok()? != offset
                    || last.parse::<u64>().ok()?.checked_add(1)? != length
                    || offset >= length
                    || length > i64::MAX as u64
                {
                    return None;
                }
                Some((response, Some(length), true))
            }
            _ => None,
        }
    }
}
struct Stream {
    source: Source,
    cancelled: AtomicBool,
    length: Option<u64>,
    seekable: bool,
    cursor: Mutex<Cursor>,
}
struct Cursor {
    response: Option<Response>,
    position: u64,
}

// SAFETY: libmpv calls open with the registered Source and writable StreamInfo.
// Each success transfers a unique Box to mpv until close. The cancel callback
// may race a blocking read, so it touches only the atomic flag.
unsafe extern "C" fn open_stream(data: Ptr, uri: Text, info: *mut StreamInfo) -> i32 {
    let source = unsafe { &*data.cast::<Source>() };
    if unsafe { CStr::from_ptr(uri) } != c"finseerr://video" {
        return -13;
    }
    let Some((response, length, seekable)) = source.range(0) else {
        return -13;
    };
    // Fail before handing a non-seekable body to libmpv on Resume. Otherwise
    // playback can silently restart at zero and overwrite the saved position.
    if *source.supports_range.get_or_init(|| seekable) != seekable || source.resume_blocked() {
        return -13;
    }
    let stream = Box::new(Stream {
        source: source.clone(),
        cancelled: AtomicBool::new(false),
        length,
        seekable,
        cursor: Mutex::new(Cursor {
            response: Some(response),
            position: 0,
        }),
    });
    unsafe {
        info.write(StreamInfo {
            cookie: Box::into_raw(stream).cast(),
            read: read_stream,
            seek: seek_stream,
            size: stream_size,
            close: close_stream,
            cancel: cancel_stream,
        });
    }
    0
}
unsafe extern "C" fn read_stream(data: Ptr, buffer: *mut u8, size: u64) -> i64 {
    let stream = unsafe { &*data.cast::<Stream>() };
    if stream.cancelled.load(Ordering::Relaxed) {
        return -1;
    }
    let Ok(mut cursor) = stream.cursor.lock() else {
        return -1;
    };
    if size == 0 || stream.length.is_some_and(|total| cursor.position >= total) {
        return 0;
    }
    // mpv supplies writable, potentially uninitialized storage. Read::read
    // requires an initialized slice, even for short reads.
    let remaining = stream
        .length
        .map_or(size, |total| total.saturating_sub(cursor.position));
    let len = size.min(remaining).min(128 * 1024) as usize;
    let bytes = unsafe {
        ptr::write_bytes(buffer, 0, len);
        std::slice::from_raw_parts_mut(buffer, len)
    };
    // Only retry the exact unread offset of a known-length, seekable stream.
    // Replaying earlier bytes would corrupt the decoder's input. A recovered
    // interruption must not turn a later real EOF into a playback error.
    const RETRIES: usize = 2;
    for attempt in 0..=RETRIES {
        if stream.cancelled.load(Ordering::Relaxed) || stream.source.failed.load(Ordering::Acquire)
        {
            return -1;
        }
        if cursor.response.is_none() {
            cursor.response = stream
                .source
                .range(cursor.position)
                .filter(|(_, len, ranges)| *ranges && *len == stream.length)
                .map(|(body, ..)| body);
        }
        if stream.cancelled.load(Ordering::Relaxed) {
            return -1;
        }
        let count = cursor.response.as_mut().and_then(|r| r.read(bytes).ok());
        if stream.cancelled.load(Ordering::Relaxed) {
            return -1;
        }
        if let Some(n) = count
            && (n > 0 || stream.length.is_none())
        {
            cursor.position += n as u64;
            return n as i64;
        }
        cursor.response = None;
        if !stream.seekable || attempt == RETRIES {
            break;
        }
        thread::sleep(Duration::from_millis(100 << attempt));
    }
    stream.source.failed.store(true, Ordering::Release);
    -1
}
unsafe extern "C" fn seek_stream(data: Ptr, offset: i64) -> i64 {
    let stream = unsafe { &*data.cast::<Stream>() };
    if !stream.seekable {
        return -18;
    }
    if offset < 0
        || stream.length.is_some_and(|len| offset as u64 > len)
        || stream.cancelled.load(Ordering::Relaxed)
    {
        return -20;
    }
    let Ok(mut cursor) = stream.cursor.lock() else {
        return -20;
    };
    if cursor.position != offset as u64 {
        cursor.position = offset as u64;
        cursor.response = None;
    }
    offset
}
unsafe extern "C" fn stream_size(data: Ptr) -> i64 {
    unsafe { &*data.cast::<Stream>() }
        .length
        .and_then(|v| i64::try_from(v).ok())
        .unwrap_or(-18)
}
unsafe extern "C" fn cancel_stream(data: Ptr) {
    unsafe { &*data.cast::<Stream>() }
        .cancelled
        .store(true, Ordering::Relaxed);
}
unsafe extern "C" fn close_stream(data: Ptr) {
    unsafe {
        drop(Box::from_raw(data.cast::<Stream>()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    fn wait(player: &Player, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let start = Instant::now();
        loop {
            let s = player.poll();
            if done(&s) {
                return s;
            }
            assert!(
                s.error.is_none() && !s.ended && start.elapsed() < Duration::from_secs(10),
                "Position {} duration {} paused {} ended {} error {:?}",
                s.position,
                s.duration,
                s.paused,
                s.ended,
                s.error
            );
            thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn reject_redirect_and_incorrect_range() {
        for status in [
            "302 Found\r\nLocation: /next",
            "206 Partial Content\r\nContent-Range: bytes 0-2/3",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let source = Source::new(
                format!("http://{}/stream", listener.local_addr().unwrap()),
                "test".into(),
                false,
            )
            .unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                for line in BufReader::new(&socket).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: 3\r\nConnection: close\r\n\r\nfoo"
                )
                .unwrap();
            });
            assert!(source.range(1).is_none());
            server.join().unwrap();
        }
    }

    #[test]
    fn interrupted_range_retries_exactly_the_unread_bytes() {
        for recover in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let source = Source::new(
                format!("http://{}/stream", listener.local_addr().unwrap()),
                "test".into(),
                false,
            )
            .unwrap();
            assert!(!source.seekable());
            let server = thread::spawn(move || {
                // Truncate the original response after three bytes. Drop the
                // first retry too, then either recover or exhaust the budget.
                for (attempt, offset) in [0, 3, 3].into_iter().enumerate() {
                    let (mut socket, _) = listener.accept().unwrap();
                    let headers = BufReader::new(&socket)
                        .lines()
                        .map_while(|l| l.ok())
                        .take_while(|l| !l.is_empty())
                        .collect::<Vec<_>>();
                    assert!(
                        headers
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case(&format!("range: bytes={offset}-")))
                    );
                    let body = match attempt {
                        0 => "abc",
                        2 if recover => "def",
                        _ => "",
                    };
                    write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-5/6\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",6-offset).unwrap();
                }
            });
            let mut info = std::mem::MaybeUninit::<StreamInfo>::uninit();
            let mut bytes = [0u8; 6];
            // Exercise the actual callback ABI without starting a player.
            unsafe {
                assert_eq!(
                    open_stream(
                        ptr::from_ref(&source).cast_mut().cast(),
                        c"finseerr://video".as_ptr(),
                        info.as_mut_ptr()
                    ),
                    0
                );
                let info = info.assume_init();
                assert!(source.seekable());
                assert_eq!((info.read)(info.cookie, bytes.as_mut_ptr(), 6), 3);
                let n = (info.read)(info.cookie, bytes.as_mut_ptr().add(3), 3);
                assert_eq!(n, if recover { 3 } else { -1 });
                if recover {
                    assert_eq!(&bytes, b"abcdef");
                }
                assert_eq!(
                    (info.read)(info.cookie, bytes.as_mut_ptr(), 6),
                    if recover { 0 } else { -1 }
                );
                (info.close)(info.cookie);
            }
            assert_eq!(source.failed.load(Ordering::Acquire), !recover);
            server.join().unwrap();
        }
    }

    #[test]
    fn stats_sampling_defaults_off_with_empty_snapshot() {
        assert!(!Surface::default().stats_enabled.load(Ordering::Relaxed));
        let snap = Snapshot::default();
        assert!(snap.stats.is_none());
        assert_eq!(*snap.tracks, Tracks::default());
        assert_eq!(snap.tracks.speed, 1.0);
        assert_eq!(snap.tracks.delay, 0.0);
        assert!(!snap.tracks.boxed);
    }

    #[test]
    fn player_poll_clones_tracks_arc_and_rejects_invalid_commands() {
        let (commands, rx) = mpsc::channel();
        let shared = Arc::new(Tracks {
            loaded: true,
            subtitles: vec![Track {
                id: 1,
                language: "eng".into(),
                label: "English".into(),
                english: true,
                bitmap: false,
                selected: true,
            }],
            audio: vec![],
            speed: 1.25,
            delay: -0.5,
            text: "Hello".into(),
            boxed: true,
        });
        let player = Player {
            surface: Arc::new(Surface::default()),
            commands,
            worker: thread::current(),
            latest: Arc::new(Mutex::new(Snapshot {
                frame: Some(Frame {
                    active_aspect: 16. / 9.,
                    width: 2,
                    height: 2,
                    pixels: vec![0; 16],
                }),
                error: Some("notice".into()),
                tracks: Arc::clone(&shared),
                seek_seq: 7,
                ..Default::default()
            })),
            seek_seq: AtomicU64::new(7),
        };

        let first = player.poll();
        assert!(first.frame.is_some());
        assert_eq!(first.error.as_deref(), Some("notice"));
        assert_eq!(first.seek_seq, 7);
        assert!(Arc::ptr_eq(&first.tracks, &shared));
        let second = player.poll();
        assert!(second.frame.is_none());
        assert_eq!(second.seek_seq, 7);
        assert!(Arc::ptr_eq(&second.tracks, &shared));

        // Monotonic seek_seq ignores non-finite seeks and increments on finite seeks.
        player.seek(f64::NAN);
        player.seek(f64::INFINITY);
        assert_eq!(player.seek_seq(), 7);
        player.seek(12.5);
        assert_eq!(player.seek_seq(), 8);
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Seek(pos, 8)) if (pos - 12.5).abs() < 1e-6
        ));

        // SeekTracker serializes native libmpv seeks while coalescing newer targets so
        // an earlier seek's SEEK/PLAYBACK_RESTART can never complete a newer seek_seq.
        let t0 = Instant::now();
        let mut st = SeekTracker::default();
        st.enqueue(3000.0, 1);
        assert_eq!(st.next_native_seek(), Some((3000.0, 1)));
        st.mark_dispatched(1, true, t0);
        // Newer seeks arrive while seek 1 is still active: coalesced, NOT dispatched yet.
        st.enqueue(2600.0, 2);
        st.enqueue(2697.0, 3);
        assert_eq!(st.next_native_seek(), None);
        // Queue overflow while Queued must NOT prematurely settle seek 1.
        st.on_queue_overflow(false);
        st.settle_active(false, true, t0 + Duration::from_millis(5));
        assert_eq!(st.completed_seek_seq(), 0);
        // Seek 1 emits SEEK + PLAYBACK_RESTART at time-pos = 3000: completes ONLY seq 1,
        // then immediately dispatches the coalesced seek 3 (skipping seq 2).
        st.on_seek_event();
        st.on_playback_restart();
        st.settle_active(false, true, t0 + Duration::from_millis(10));
        assert_eq!(st.completed_seek_seq(), 1);
        assert_eq!(st.next_native_seek(), Some((2697.0, 3)));
        st.mark_dispatched(3, true, t0 + Duration::from_millis(10));
        assert_eq!(st.completed_seek_seq(), 1);
        // Seek 3 completes: now completed_seek_seq advances to 3.
        st.on_seek_event();
        st.on_playback_restart();
        st.settle_active(false, true, t0 + Duration::from_millis(20));
        assert_eq!(st.completed_seek_seq(), 3);
        assert!(!st.has_pending());
        // No-op seek fallback (no SEEK event) settles after 250ms when !mpv_seeking.
        st.enqueue(2697.0, 4);
        assert_eq!(st.next_native_seek(), Some((2697.0, 4)));
        st.mark_dispatched(4, true, t0 + Duration::from_millis(30));
        st.settle_active(false, true, t0 + Duration::from_millis(279));
        assert_eq!(st.completed_seek_seq(), 3);
        st.settle_active(false, true, t0 + Duration::from_millis(280));
        assert_eq!(st.completed_seek_seq(), 4);
        // Rejected / non-seekable seek advances immediately so callers never strand.
        st.enqueue(10.0, 5);
        assert_eq!(st.next_native_seek(), Some((10.0, 5)));
        st.mark_dispatched(5, false, t0 + Duration::from_millis(300));
        assert_eq!(st.completed_seek_seq(), 5);
        assert!(!st.has_pending());

        // Progressive streams initialize Snapshot.position from timeline offset
        // so preload ticks never temporarily report 0s before the first frame.
        // Test the pure initializer deterministically without racing a live worker thread.
        let prog_media = Media::Movie {
            url: "http://127.0.0.1:1/unused.mp4".into(),
            authorization: String::new(),
            hold: false,
            timeline: (2702., 5400.),
        };
        let initial = Player::initial_snapshot(&prog_media, 0.);
        assert_eq!(initial.position, 2702.);
        assert_eq!(initial.duration, 5400.);
        assert!(initial.buffering);
        let open_media = Media::Movie {
            url: "http://127.0.0.1:1/unused.mp4".into(),
            authorization: String::new(),
            hold: false,
            timeline: (0., 0.),
        };
        let opened = Player::initial_snapshot(&open_media, 120.);
        assert_eq!(opened.position, 120.);
        assert_eq!(opened.duration, 0.);
        assert!(opened.buffering);

        // Invalid values are dropped before enqueueing.
        player.select_subtitle(Some(0));
        player.select_subtitle(Some(-2));
        player.select_audio(0);
        player.select_audio(-1);
        player.speed(f64::NAN);
        player.speed(f64::INFINITY);
        player.speed(0.0);
        player.speed(-1.0);
        player.subtitle_delay(f64::NAN);
        player.audio_delay(f64::NAN);
        player.subtitle_delay(f64::NEG_INFINITY);
        player.add_subtitle("Bad".into(), "eng".into(), b"not a subtitle".to_vec());
        assert!(rx.try_recv().is_err());

        // Valid values enqueue cleanly and clamp to documented bounds.
        player.select_subtitle(None);
        player.select_subtitle(Some(2));
        player.select_audio(1);
        player.speed(5.0);
        player.subtitle_delay(-20.0);
        player.boxed_subtitles(true);
        player.add_subtitle(
            "English".into(),
            "eng".into(),
            b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHi\n".to_vec(),
        );
        player.frame_step(true);
        player.frame_step(false);
        assert!(matches!(rx.try_recv(), Ok(Command::SelectSubtitle(None))));
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::SelectSubtitle(Some(2)))
        ));
        assert!(matches!(rx.try_recv(), Ok(Command::SelectAudio(1))));
        assert!(matches!(rx.try_recv(), Ok(Command::Speed(v)) if (v - 3.0).abs() < 1e-9));
        assert!(matches!(rx.try_recv(), Ok(Command::SubtitleDelay(v)) if (v + 10.0).abs() < 1e-9));
        assert!(matches!(rx.try_recv(), Ok(Command::BoxedSubtitles(true))));
        assert!(matches!(rx.try_recv(), Ok(Command::AddSubtitle(_))));
        assert!(matches!(rx.try_recv(), Ok(Command::FrameStep(true))));
        assert!(matches!(rx.try_recv(), Ok(Command::FrameStep(false))));
        drop(player);
        assert!(matches!(rx.try_recv(), Ok(Command::Stop)));
    }

    #[test]
    fn viewport_clamping_preserves_aspect_floor_and_source_cap() {
        // 4K source rendered into Compact 480x270 (64x fewer pixels) and 720p (9x fewer).
        assert_eq!(
            compute_render_dimensions(3840., 2160., Some((480, 270))),
            Some((480, 270))
        );
        assert_eq!(
            compute_render_dimensions(3840., 2160., Some((960, 540))),
            Some((960, 540))
        );
        assert_eq!(
            compute_render_dimensions(3840., 2160., Some((1280, 720))),
            Some((1280, 720))
        );
        // Never upscale past source resolution even on a 4K viewport.
        assert_eq!(
            compute_render_dimensions(1920., 1080., Some((3840, 2160))),
            Some((1920, 1080))
        );
        // Without a viewport, clamp only to the 4K ceiling (backwards-compatible headless path).
        assert_eq!(
            compute_render_dimensions(7680., 4320., None),
            Some((3840, 2160))
        );
        assert_eq!(compute_render_dimensions(160., 90., None), Some((160, 90)));
        // Preserve aspect ratio for 2.39:1 scope, 4:3 academy, and 9:16 portrait frames.
        assert_eq!(
            compute_render_dimensions(3840., 1606., Some((1280, 720))),
            Some((1280, 535))
        );
        assert_eq!(
            compute_render_dimensions(1440., 1080., Some((1280, 720))),
            Some((960, 720))
        );
        assert_eq!(
            compute_render_dimensions(1080., 1920., Some((1280, 720))),
            Some((405, 720))
        );
        // Enforce 64 px floor for tiny/glitched viewports while preserving aspect ratio,
        // and never upscale tiny sources above native resolution.
        assert_eq!(
            compute_render_dimensions(1920., 1080., Some((20, 20))),
            Some((64, 36))
        );
        assert_eq!(
            compute_render_dimensions(32., 18., Some((20, 20))),
            Some((32, 18))
        );
        // Invalid source dimensions return None; zero viewport falls back to source cap.
        assert_eq!(
            compute_render_dimensions(0., 1080., Some((1280, 720))),
            None
        );
        assert_eq!(
            compute_render_dimensions(f64::NAN, 1080., Some((1280, 720))),
            None
        );
        assert_eq!(
            compute_render_dimensions(1920., 1080., Some((0, 0))),
            Some((1920, 1080))
        );
    }

    #[test]
    fn viewport_tracker_debounces_drags_ignores_jitter_and_snaps_mode_switches() {
        let mut tracker = ViewportTracker::default();
        let t0 = Instant::now();

        // Viewport updates before source video dimensions arrive are held cleanly.
        assert_eq!(tracker.evaluate(None, Some((1280, 720)), t0), None);
        assert!(tracker.next_deadline().is_none());

        // Initial source config applies the viewport immediately (no 4K first frame).
        assert_eq!(
            tracker.evaluate(Some((3840., 2160.)), Some((1280, 720)), t0),
            Some((1280, 720))
        );
        assert!(tracker.next_deadline().is_none());

        // Small jitter within deadzone (<= 16 px) is ignored completely.
        assert_eq!(
            tracker.evaluate(None, Some((1292, 727)), t0 + Duration::from_millis(10)),
            None
        );
        assert!(tracker.next_deadline().is_none());

        // Moderate drag resize (> 16 px, < 128 px / < 20%) is debounced and coalesced.
        let t_drag1 = t0 + Duration::from_millis(20);
        assert_eq!(tracker.evaluate(None, Some((1320, 742)), t_drag1), None);
        assert_eq!(
            tracker.next_deadline(),
            Some(t_drag1 + VIEWPORT_RESIZE_DEBOUNCE)
        );

        let t_drag2 = t0 + Duration::from_millis(60);
        assert_eq!(tracker.evaluate(None, Some((1360, 765)), t_drag2), None);
        assert_eq!(
            tracker.next_deadline(),
            Some(t_drag2 + VIEWPORT_RESIZE_DEBOUNCE)
        );

        // Before the debounce deadline elapses, nothing changes.
        assert_eq!(
            tracker.evaluate(
                None,
                Some((1360, 765)),
                t_drag2 + VIEWPORT_RESIZE_DEBOUNCE - Duration::from_millis(1)
            ),
            None
        );
        // Once the drag settles, the final coalesced size applies once.
        assert_eq!(
            tracker.evaluate(None, Some((1360, 765)), t_drag2 + VIEWPORT_RESIZE_DEBOUNCE),
            Some((1360, 765))
        );
        assert!(tracker.next_deadline().is_none());

        // Large mode-switch jump (Normal -> Compact 480x270) applies immediately.
        let t_compact = t_drag2 + Duration::from_millis(200);
        assert_eq!(
            tracker.evaluate(None, Some((480, 270)), t_compact),
            Some((480, 270))
        );
        // Expanding back to Fullscreen applies immediately too.
        assert_eq!(
            tracker.evaluate(
                None,
                Some((1920, 1080)),
                t_compact + Duration::from_millis(20)
            ),
            Some((1920, 1080))
        );
        // Source reconfig (e.g., adaptive stream resolution switch) applies immediately.
        assert_eq!(
            tracker.evaluate(
                Some((1280., 720.)),
                Some((1920, 1080)),
                t_compact + Duration::from_millis(40)
            ),
            Some((1280, 720))
        );
    }

    #[test]
    fn frame_pool_reuses_buffers_caps_oversized_slack_and_alpha_fallback_preserves_bgr() {
        let mut pool = FramePool::default();
        let buf = pool.take(1024);
        assert_eq!(buf.len(), 1024);
        let ptr = buf.as_ptr();
        pool.recycle(buf);

        // Exact-size reuse returns the identical allocation without reallocating.
        let reused = pool.take(1024);
        assert_eq!(reused.as_ptr(), ptr);
        assert_eq!(reused.len(), 1024);

        // Slightly smaller request within 2x slack reuses and truncates cleanly.
        pool.recycle(reused);
        let shrunk = pool.take(768);
        assert_eq!(shrunk.as_ptr(), ptr);
        assert_eq!(shrunk.len(), 768);

        // Oversized 4K buffer is NOT pinned for a tiny Compact frame.
        let huge = vec![0u8; 4 * 1024 * 1024];
        let huge_ptr = huge.as_ptr();
        pool.recycle(huge);
        let compact = pool.take(518_400);
        assert_ne!(compact.as_ptr(), huge_ptr);
        assert_eq!(compact.len(), 518_400);

        // Pool capacity stays strictly bounded.
        for _ in 0..8 {
            pool.recycle(vec![0u8; 64]);
        }
        assert_eq!(pool.buffers.len(), MAX_POOLED_FRAME_BUFFERS);

        // Viewport packing round-trips and ignores zero dimensions.
        assert_eq!(unpack_viewport(0), None);
        assert_eq!(
            unpack_viewport(pack_viewport(1920, 1080)),
            Some((1920, 1080))
        );
        let (commands, _rx) = mpsc::channel();
        let player = Player {
            surface: Arc::new(Surface::default()),
            commands,
            worker: thread::current(),
            latest: Arc::new(Mutex::new(Snapshot::default())),
            seek_seq: AtomicU64::new(0),
        };
        let handle = player.viewport_handle();
        player.set_viewport(0, 720);
        assert_eq!(
            unpack_viewport(player.surface.viewport.load(Ordering::Acquire)),
            None
        );
        handle.set(1280, 720);
        assert_eq!(
            unpack_viewport(player.surface.viewport.load(Ordering::Acquire)),
            Some((1280, 720))
        );
        player.recycle_frame(Frame {
            active_aspect: 16. / 9.,
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 10, 11, 12, 0],
        });
        assert_eq!(player.surface.pool.lock().unwrap().buffers.len(), 1);

        // Fallback bgr0 alpha fill sets byte 3 to 255 while keeping B, G, R intact.
        let mut bgr0 = vec![10, 20, 30, 0, 40, 50, 60, 123, 70, 80, 90, 255];
        fill_opaque_alpha(&mut bgr0);
        assert_eq!(
            bgr0,
            vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255]
        );
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_https_and_list_options_accepted_by_libmpv() {
        let api = Api::load().unwrap();
        let handle = unsafe { (api.create)() };
        assert!(!handle.is_null());
        let _core = Core { api, handle };
        let set_str =
            |k: &CStr, v: &CStr| unsafe { (api.set_option_string)(handle, k.as_ptr(), v.as_ptr()) };
        assert!(set_str(c"hwdec", c"auto-copy-safe") >= 0 && set_str(c"keepaspect", c"no") >= 0);
        assert!(
            set_str(
                c"stream-lavf-o",
                c"reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=4,protocol_whitelist=\"https,tls,tcp,crypto\"",
            ) >= 0
        );
        assert!(
            set_str(
                c"demuxer-lavf-o",
                c"protocol_whitelist=\"https,tls,tcp,crypto\""
            ) >= 0
        );
        assert!(set_string_list_option(
            api,
            handle,
            c"http-header-fields",
            &[
                "Referer: https://example.com/a,b".into(),
                "Accept-Language: en-US,en;q=0.9".into(),
            ],
        ));
        assert!(set_string_list_option(
            api,
            handle,
            c"audio-files",
            &[if cfg!(windows) {
                "clip;audio.wav".into()
            } else {
                "clip:audio.wav".into()
            }],
        ));
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_https_trailer_reaches_tls_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let (tx, rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !quit.load(Ordering::Relaxed) && Instant::now() < deadline {
                let Ok((mut socket, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                socket.set_nonblocking(false).unwrap();
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 5];
                let n = socket.read(&mut buf).unwrap_or(0);
                let _ = tx.send(buf[..n].to_vec());
                return;
            }
        });
        let player = Player::trailer(crate::trailers::Trailer::new(
            "HTTPS".into(),
            crate::trailers::Media::Public {
                url: format!("https://{addr}/trailer.m3u8"),
                audio: None,
                headers: vec![
                    ("User-Agent".into(), "FinSeerr test".into()),
                    ("Accept-Language".into(), "en-US,en;q=0.9".into()),
                ],
            },
        ));
        let received = rx.recv_timeout(Duration::from_secs(10));
        drop(player);
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        let bytes = received.expect("expected libmpv to connect to the HTTPS trailer endpoint");
        assert!(
            bytes.len() >= 3 && bytes[0] == 0x16 && bytes[1] == 0x03,
            "expected TLS ClientHello after TCP connect (not pre-handshake protocol_whitelist rejection), got {bytes:02x?}"
        );
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_stream_split_cache() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("trailer.v.y4m");
        let audio = dir.path().join(if cfg!(windows) {
            "clip;audio.wav"
        } else {
            "clip:audio.wav"
        });
        let mut movie = b"YUV4MPEG2 W160 H90 F24:1 Ip A1:1 C420jpeg\n".to_vec();
        for frame in 0..144 {
            movie.extend(b"FRAME\n");
            movie.extend([frame + 16; 160 * 90]);
            movie.extend([128; 160 * 90 / 2]);
        }
        std::fs::write(&video, movie).unwrap();
        let mut wav = b"RIFF".to_vec();
        wav.extend(96036u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8000u32.to_le_bytes());
        wav.extend(16000u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(96000u32.to_le_bytes());
        wav.resize(96044, 0);
        std::fs::write(&audio, wav).unwrap();
        let player = Player::trailer(crate::trailers::Trailer::new(
            "Split".into(),
            crate::trailers::Media::Files {
                video,
                audio: Some(audio),
            },
        ));
        let state = wait(&player, |s| {
            s.frame.is_some() && s.tracks.audio.iter().any(|a| a.selected)
        });
        assert!(state.seekable);
        player.seek(3.);
        wait(&player, |s| s.position >= 2.9);
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let server = thread::spawn(move || {
            let mut movie = b"YUV4MPEG2 W160 H90 F24:1 Ip A1:1 C420jpeg\n".to_vec();
            for frame in 0..144 {
                movie.extend(b"FRAME\n");
                movie.extend([frame + 16; 160 * 90]);
                movie.extend([128; 160 * 90 / 2]);
            }
            listener.set_nonblocking(true).unwrap();
            while !quit.load(Ordering::Relaxed) {
                let Ok((mut socket, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                socket.set_nonblocking(false).unwrap();
                let request: Vec<_> = BufReader::new(&socket)
                    .lines()
                    .map_while(|l| l.ok())
                    .take_while(|l| !l.is_empty())
                    .collect();
                if request[0].contains("/preview") {
                    assert!(
                        request
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case("accept-language: en-US,en;q=0.8"))
                    );
                    assert!(
                        request
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case("user-agent: FinSeerr test"))
                    );
                    assert!(
                        !request
                            .iter()
                            .any(|l| l.to_lowercase().starts_with("authorization:"))
                    );
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Type: video/x-yuv4mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        movie.len()
                    );
                    let _ = socket.write_all(&movie);
                    continue;
                }
                assert!(
                    request
                        .iter()
                        .any(|l| l.eq_ignore_ascii_case("authorization: test"))
                );
                if request[0].contains("/missing") {
                    let _ = write!(
                        socket,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    continue;
                }
                if request[0].contains("/whole") {
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        movie.len()
                    );
                    let _ = socket.write_all(&movie);
                    continue;
                }
                let start: usize = request
                    .iter()
                    .find_map(|line| line.split_once("bytes="))
                    .unwrap()
                    .1
                    .trim_end_matches('-')
                    .parse()
                    .unwrap();
                let n = movie.len();
                let _ = write!(
                    socket,
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    n - 1,
                    n,
                    n - start
                );
                let _ = socket.write_all(&movie[start..]);
            }
        });
        let missing = Player::open(format!("{base}/missing"), "test".into(), 0.);
        let error = wait(&missing, |s| s.error.is_some());
        assert!(!error.ended);
        let blocked = Player::open(format!("{base}/whole"), "test".into(), 2.25);
        let error = wait(&blocked, |s| s.error.is_some());
        assert!(error.error.as_deref().unwrap().contains("byte ranges"));
        assert!(!error.ended && !error.seekable && error.frame.is_none());
        assert_eq!(error.position, 2.25);
        let linear = Player::open(format!("{base}/whole"), "test".into(), 0.);
        let initial = wait(&linear, |s| s.frame.is_some());
        assert!(!initial.seekable);
        drop(linear);
        let converted = Player::progressive(
            format!("{base}/whole?StartTimeTicks=420000000"),
            "test".into(),
            42.,
            100.,
        );
        let resumed = wait(&converted, |s| {
            s.frame.is_some() && s.position >= 42. && s.tracks.loaded
        });
        assert!(!resumed.seekable && resumed.position < 45.);
        assert_eq!(resumed.duration, 100.);
        assert!(resumed.tracks.delay.abs() < 0.001);
        drop(converted);
        let held = Player::prepared(format!("{base}/stream"), "test".into(), 0.);
        let first = wait(&held, |s| s.frame.is_some());
        assert!(first.paused);
        let trailer = Player::trailer(crate::trailers::Trailer::new(
            "Sample".into(),
            crate::trailers::Media::Public {
                url: format!("{base}/preview"),
                audio: None,
                headers: vec![
                    ("user-agent".into(), "FinSeerr test".into()),
                    ("accept-language".into(), "en-US,en;q=0.8".into()),
                ],
            },
        ));
        wait(&trailer, |s| s.frame.is_some() && s.position >= 0.2);
        drop(trailer);
        assert!(held.poll().paused && held.poll().position < 0.1);
        held.resume();
        wait(&held, |s| s.position > 0.2);
        drop(held);
        let player = Player::open(format!("{base}/stream"), "test".into(), 0.25);
        let s = wait(&player, |s| s.frame.is_some() && s.position >= 0.25);
        assert!(s.seekable);
        assert!(s.stats.is_none());
        let frame = s.frame.unwrap();
        assert_eq!((frame.width, frame.height), (160, 90));
        assert!(
            frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        player.pause();
        wait(&player, |s| s.paused);
        player.set_stats_enabled(true);
        let sampled = wait(&player, |s| s.stats.is_some());
        let stats = sampled.stats.unwrap();
        assert_eq!(stats.resolution, Some((160, 90)));
        assert!(stats.frame_rate.is_some_and(|fps| (fps - 24.0).abs() < 0.1));
        player.set_stats_enabled(false);
        assert!(player.poll().stats.is_none());
        player.pause();
        player.volume(25.);
        player.speed(1.5);
        player.subtitle_delay(-0.5);
        player.boxed_subtitles(true);
        player.add_subtitle(
            "English".into(),
            "eng".into(),
            b"1\n00:00:00,000 --> 00:00:10,000\nBoxed line\n".to_vec(),
        );
        player.seek(1.0);
        let tracks_snap = wait(&player, |s| {
            s.tracks.boxed
                && (s.tracks.speed - 1.5).abs() < 0.01
                && (s.tracks.delay + 0.5).abs() < 0.01
                && s.tracks
                    .subtitles
                    .iter()
                    .any(|t| t.english && t.selected && !t.bitmap)
                && s.tracks.text == "Boxed line"
        });
        assert!(!tracks_snap.tracks.subtitles.is_empty());
        player.boxed_subtitles(false);
        wait(&player, |s| !s.tracks.boxed && s.tracks.text.is_empty());
        player.select_subtitle(None);
        wait(&player, |s| s.tracks.subtitles.iter().all(|t| !t.selected));
        player.speed(1.0);
        player.subtitle_delay(0.0);
        player.seek(4.5);
        wait(&player, |s| s.paused && (s.position - 4.5).abs() < 0.05);
        player.toggle();
        wait(&player, |s| !s.paused && s.position > 4.7);
        wait(&player, |s| s.ended);
        drop(player);
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_subtitles_survive_intermission_pause_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("feature.y4m");
        let mut movie = b"YUV4MPEG2 W160 H90 F24:1 Ip A1:1 C420jpeg\n".to_vec();
        for frame in 0..144u8 {
            movie.extend(b"FRAME\n");
            movie.extend([frame.wrapping_add(16); 160 * 90]);
            movie.extend([128; 160 * 90 / 2]);
        }
        std::fs::write(&video, movie).unwrap();
        let player = Player::trailer(crate::trailers::Trailer::new(
            "Intermission".into(),
            crate::trailers::Media::Files { video, audio: None },
        ));
        wait(&player, |s| s.frame.is_some() && s.tracks.loaded);
        player.boxed_subtitles(true);
        player.add_subtitle(
            "English".into(),
            "eng".into(),
            b"1\n00:00:00,000 --> 00:00:02,000\nBefore break\n\n2\n00:00:02,100 --> 00:00:05,800\nAfter break\n".to_vec(),
        );
        wait(&player, |s| s.tracks.text == "Before break");
        player.pause();
        wait(&player, |s| s.paused);
        thread::sleep(Duration::from_millis(600));
        player.resume();
        wait(&player, |s| !s.paused && s.tracks.text == "After break");
    }

    #[test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_viewport_downscales_and_resizes_while_paused() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("scaled.y4m");
        let mut movie = b"YUV4MPEG2 W640 H360 F24:1 Ip A1:1 C420jpeg\n".to_vec();
        for frame in 0..72u8 {
            movie.extend(b"FRAME\n");
            movie.extend([frame.wrapping_add(40); 640 * 360]);
            movie.extend([128; 640 * 360 / 2]);
        }
        std::fs::write(&video, movie).unwrap();
        let player = Player::trailer(crate::trailers::Trailer::new(
            "Scaled".into(),
            crate::trailers::Media::Files { video, audio: None },
        ));
        player.set_viewport(160, 90);
        let initial = wait(&player, |s| s.frame.is_some());
        let first_frame = initial.frame.unwrap();
        assert_eq!((first_frame.width, first_frame.height), (160, 90));
        assert!(
            first_frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        player.pause();
        wait(&player, |s| s.paused);
        // Large viewport jump while paused re-renders the paused frame immediately.
        player.set_viewport(640, 360);
        let expanded = wait(&player, |s| {
            s.frame
                .as_ref()
                .is_some_and(|f| (f.width, f.height) == (640, 360))
        });
        let expanded_frame = expanded.frame.unwrap();
        assert!(
            expanded_frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
    }
}
