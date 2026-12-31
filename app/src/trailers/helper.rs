use super::{Cut, Diagnostics, Duration, Failure, Instant, Media, Screening, Site, selection};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
};

#[cfg(not(all(windows, portable)))]
static INSTALLED_CACHE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(any(test, not(all(windows, portable))))]
fn cached_helper_valid(path: &Path) -> bool {
    path.is_file()
}

#[cfg(any(test, not(all(windows, portable))))]
fn resolve_installed_cached(
    cache: &Mutex<Option<PathBuf>>,
    locate: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = guard.as_ref() {
        if cached_helper_valid(path) {
            return Some(path.clone());
        }
        *guard = None;
    }
    let path = locate()?;
    *guard = Some(path.clone());
    Some(path)
}

#[cfg(not(all(windows, portable)))]
fn locate_installed() -> Option<PathBuf> {
    use std::env;
    let mut roots = Vec::new();
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
    }
    if let Some(path) = env::var_os("PATH") {
        roots.extend(env::split_paths(&path).filter(|p| p.is_absolute()));
    }
    #[cfg(target_os = "macos")]
    roots.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    for dir in roots {
        let names: &[&str] = if cfg!(windows) {
            &["yt-dlp.exe"]
        } else if cfg!(target_os = "macos") {
            &["yt-dlp", "yt-dlp_macos"]
        } else {
            &["yt-dlp"]
        };
        for name in names {
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(all(windows, portable))]
pub(super) fn installed() -> Option<PathBuf> {
    crate::portable::trailers().ok()
}

#[cfg(not(all(windows, portable)))]
pub(super) fn installed() -> Option<PathBuf> {
    resolve_installed_cached(&INSTALLED_CACHE, locate_installed)
}

pub(super) fn invalidate_installed() {
    #[cfg(all(windows, portable))]
    crate::portable::invalidate_trailers();
    #[cfg(not(all(windows, portable)))]
    {
        let mut guard = INSTALLED_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

const FORMAT_SELECTOR: &str = "bv[height<=1080][vcodec^=avc1]+ba[ext=m4a]/b[height<=1080][ext=mp4]/bv[height<=1080]+ba/b[height<=1080]";
const MAX_CACHE_BYTES: u64 = 500 * 1024 * 1024;
const MIN_CACHED_BYTES: u64 = 16 * 1024;

pub(super) fn cache_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let dir = {
        #[cfg(windows)]
        {
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("com.1ps3.finseerr")
                .join("cache")
                .join("trailers")
        }
        #[cfg(target_os = "macos")]
        {
            PathBuf::from(std::env::var_os("HOME")?)
                .join("Library")
                .join("Caches")
                .join("com.1ps3.finseerr")
                .join("trailers")
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
                .join("finseerr")
                .join("trailers")
        }
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn complete(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() >= MIN_CACHED_BYTES)
}

pub(super) fn cached(media: &Media) -> bool {
    matches!(media, Media::Files{video, audio} if complete(video) && audio.as_deref().is_none_or(complete))
}

/// Mark a reused clip as recent, so pruning after a later download in the same
/// programme keeps it.
pub(super) fn touch(media: &Media) {
    if let Media::Files { video, audio } = media {
        for path in std::iter::once(video).chain(audio) {
            if let Ok(file) = std::fs::File::options().write(true).open(path) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
        }
    }
}

/// `keep` clips from the last hour survive even over budget. A whole programme
/// is downloaded before its first trailer ends, so they may still be queued.
pub(super) fn prune_cache(dir: &Path, max_bytes: u64, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut files = std::collections::HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if meta.is_dir() {
            if name.starts_with(".tmp")
                && now.duration_since(modified).unwrap_or_default() > Duration::from_secs(3600)
            {
                let _ = std::fs::remove_dir_all(&path);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if name.contains(".tmp.") || name.ends_with(".part") || name.ends_with(".ytdl") {
            if now.duration_since(modified).unwrap_or_default() > Duration::from_secs(3600) {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        // A split clip is one eviction unit. Never leave an orphaned audio track.
        let key = name.split('.').next().unwrap_or_default().to_owned();
        let group = files.entry(key).or_insert((modified, 0u64, Vec::new()));
        group.0 = group.0.max(modified);
        group.1 = group.1.saturating_add(meta.len());
        group.2.push(path);
    }
    // Keep newest trailers first; evict oldest once total exceeds budget.
    let mut files: Vec<_> = files.into_values().collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut total = 0u64;
    for (index, (modified, size, paths)) in files.into_iter().enumerate() {
        total = total.saturating_add(size);
        let queued = index < keep
            && now.duration_since(modified).unwrap_or_default() < Duration::from_secs(3600);
        if total > max_bytes && !queued {
            for path in paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}
fn base(path: &Path, workdir: Option<&Path>) -> Command {
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
    if let Some(dir) = workdir.or_else(|| path.parent().filter(|p| p.is_absolute()))
        && dir.is_dir()
    {
        cmd.current_dir(dir);
    }
    cmd.args(["--no-js-runtimes", "--no-remote-components"]);
    if let Some(dir) = path.parent().filter(|p| p.is_absolute()) {
        let deno = dir.join(if cfg!(windows) { "deno.exe" } else { "deno" });
        if deno
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_file())
        {
            let mut runtime = std::ffi::OsString::from("deno:");
            runtime.push(deno);
            cmd.arg("--js-runtimes").arg(runtime);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-warnings",
            "--retries",
            "0",
            "--extractor-retries",
            "0",
            "--fragment-retries",
            "0",
            "--abort-on-unavailable-fragments",
        ]);
    cmd
}
fn command(path: &Path, cut: &Cut, dir: Option<&Path>) -> Option<Command> {
    let key = &cut.key;
    let site = match cut.site {
        Site::Youtube => "YouTube",
        Site::Vimeo => "Vimeo",
    };
    selection::site(Some(site), key)?;
    let url = match cut.site {
        Site::Youtube => format!("https://www.youtube.com/watch?v={key}"),
        Site::Vimeo => format!("https://vimeo.com/{key}"),
    };
    let mut cmd = base(path, dir);
    cmd.args(["--no-playlist", "-f", FORMAT_SELECTOR]);
    if let Some(dir) = dir {
        // Use the empty staging directory for ffmpeg discovery. yt-dlp then
        // leaves the two requested formats separate even on developer Macs.
        cmd.args([
            "--no-simulate",
            "--no-mtime",
            "--match-filter",
            "!is_live & duration >=? 30 & duration <=? 300",
            "--max-filesize",
            "300M",
            "--print",
            "before_dl:%()j",
            "--fixup",
            "never",
            "--no-progress",
            "--downloader",
            "native",
            "--ffmpeg-location",
        ])
        .arg(dir)
        .arg("-P")
        .arg(dir)
        .args(["-o", "media.%(ext)s"]);
    } else {
        cmd.arg("-J");
    }
    cmd.arg("--").arg(url);
    Some(cmd)
}

// Only move complete regular files with the exact names yt-dlp generates.
// The private staging directory and all partial fragments drop together.
fn publish(dir: &Path, stage: &Path, cut: &Cut, data: &Value) -> Option<Media> {
    let key = match cut.site {
        Site::Youtube => cut.key.clone(),
        Site::Vimeo => format!("vimeo-{}", cut.key),
    };
    let split = data["requested_formats"].as_array();
    let paths = |format: &Value, suffix: &str| {
        let ext = format["ext"].as_str()?;
        if !matches!(ext, "mp4" | "m4a" | "webm" | "mov" | "mkv" | "opus") {
            return None;
        }
        let name = if split.is_some() {
            let id = format["format_id"].as_str()?;
            if !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            {
                return None;
            }
            format!("media.f{id}.{ext}")
        } else {
            format!("media.{ext}")
        };
        let src = stage.join(name);
        complete(&src).then(|| (src, dir.join(format!("{key}{suffix}.{ext}"))))
    };
    let (video, audio) = if let Some(formats) = split {
        let [v, a] = formats.as_slice() else {
            return None;
        };
        if a["vcodec"] != "none" || v["acodec"] != "none" {
            return None;
        }
        (paths(v, ".v")?, Some(paths(a, ".a")?))
    } else {
        (paths(data, "")?, None)
    };
    std::fs::rename(video.0, &video.1).ok()?;
    let audio = if let Some((src, dest)) = audio {
        if std::fs::rename(src, &dest).is_err() {
            let _ = std::fs::remove_file(video.1);
            return None;
        }
        Some(dest)
    } else {
        None
    };
    prune_cache(dir, MAX_CACHE_BYTES, super::MAX_CLIPS);
    let media = Media::Files {
        video: video.1,
        audio,
    };
    cached(&media).then_some(media)
}

pub(super) fn download(
    cut: &Cut,
    film: &super::Film,
    screening: &Screening<'_>,
    diagnostics: &Diagnostics,
) -> Option<((u8, u64), super::Trailer)> {
    // Fast cached check before creating a staging directory.
    installed()?;
    let cache = cache_dir();
    let stage = cache
        .as_ref()
        .and_then(|dir| tempfile::tempdir_in(dir).ok());
    let stage_path = stage.as_ref().map(|d| d.path());
    let (data, success) = run_with_helper(
        |path| command(path, cut, stage_path),
        cut.site,
        screening,
        diagnostics,
        36,
        installed,
        invalidate_installed,
    )?;
    // Keep unvalidated media in temporary storage. A rejected title,
    // language, duration or upload must not replace a validated cache hit.
    selection::resolve(&data, film, cut, screening.opening, || {
        if success && let (Some(dir), Some(stage)) = (cache, stage) {
            publish(&dir, stage.path(), cut, &data)
        } else {
            None
        }
    })
}

pub(super) fn search(
    film: &super::Film,
    screening: &Screening<'_>,
    diagnostics: &Diagnostics,
) -> Option<Value> {
    let title: String = film
        .title
        .chars()
        .filter(|c| !c.is_control() && *c != '"')
        .take(90)
        .collect();
    if title.trim().is_empty() {
        return None;
    }
    installed()?;
    let workdir = cache_dir();
    let query = format!(
        "ytsearch3:{} {} official trailer",
        title.trim(),
        film.release.year
    );
    run_with_helper(
        |path| {
            let mut cmd = base(path, workdir.as_deref());
            cmd.args(["--flat-playlist", "-J", "--"]).arg(&query);
            Some(cmd)
        },
        Site::Youtube,
        screening,
        diagnostics,
        12,
        installed,
        invalidate_installed,
    )
    .map(|(data, _)| data)
}

fn category(bytes: &[u8]) -> Failure {
    let message = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if message.contains("sign in to confirm") && message.contains("not a bot") {
        Failure::BotCheck
    } else if message.contains("403") {
        Failure::Forbidden
    } else if message.contains("timed out") || message.contains("timeout") {
        Failure::Timeout
    } else if message.contains("format is not available") || message.contains("no video formats") {
        Failure::FormatMissing
    } else {
        Failure::Helper
    }
}

#[cfg(windows)]
mod containment {
    use std::{
        ffi::c_void,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::{ChildExt, CommandExt},
        },
        process::{Child, Command},
        ptr,
    };

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct BasicLimitInfo {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ExtendedLimitInfo {
        basic: BasicLimitInfo,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn ResumeThread(thread: *mut c_void) -> u32;
    }

    pub(super) struct Guard {
        job: OwnedHandle,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `job` is exclusively owned by this Guard and contains only this child tree.
            unsafe {
                TerminateJobObject(self.job.as_raw_handle(), 1);
            }
        }
    }

    impl Guard {
        pub(super) fn prepare(cmd: &mut Command) -> Option<Self> {
            // SAFETY: null parameters create an unnamed, non-inheritable Job Object.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return None;
            }
            // SAFETY: handle is freshly created and exclusively owned here.
            let job = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut info = ExtendedLimitInfo::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: info matches JOBOBJECT_EXTENDED_LIMIT_INFORMATION layout and size.
            if unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    ptr::from_ref(&info).cast(),
                    std::mem::size_of::<ExtendedLimitInfo>() as u32,
                )
            } == 0
            {
                return None;
            }
            cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
            Some(Self { job })
        }

        pub(super) fn attach(&mut self, child: &mut Child) -> bool {
            // SAFETY: child was spawned with CREATE_SUSPENDED and both handles are live.
            let assigned = unsafe {
                AssignProcessToJobObject(self.job.as_raw_handle(), child.as_raw_handle()) != 0
            };
            if !assigned {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            // SAFETY: main_thread_handle belongs to the suspended child.
            if unsafe { ResumeThread(child.main_thread_handle().as_raw_handle()) } == u32::MAX {
                self.terminate(child);
                return false;
            }
            true
        }

        pub(super) fn terminate(&mut self, child: &mut Child) {
            // SAFETY: job is owned by this Guard and contains only this child tree.
            unsafe {
                TerminateJobObject(self.job.as_raw_handle(), 1);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
mod containment {
    use std::{
        os::unix::process::CommandExt,
        process::{Child, Command},
    };

    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    pub(super) struct Guard {
        pgid: Option<i32>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            const SIGKILL: i32 = 9;
            if let Some(pgid) = self.pgid.take() {
                // SAFETY: child leads its own process group created via process_group(0).
                unsafe {
                    kill(-pgid, SIGKILL);
                }
            }
        }
    }

    impl Guard {
        pub(super) fn prepare(cmd: &mut Command) -> Option<Self> {
            cmd.process_group(0);
            Some(Self { pgid: None })
        }

        pub(super) fn attach(&mut self, child: &mut Child) -> bool {
            self.pgid = i32::try_from(child.id()).ok().filter(|&pgid| pgid > 0);
            self.pgid.is_some()
        }

        pub(super) fn terminate(&mut self, child: &mut Child) {
            const SIGKILL: i32 = 9;
            if let Some(pgid) = self
                .pgid
                .take()
                .or_else(|| i32::try_from(child.id()).ok().filter(|&p| p > 0))
            {
                // SAFETY: child leads its own process group created via process_group(0).
                unsafe {
                    kill(-pgid, SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod containment {
    use std::process::{Child, Command};
    pub(super) struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {}
    }
    impl Guard {
        pub(super) fn prepare(_cmd: &mut Command) -> Option<Self> {
            Some(Self)
        }
        pub(super) fn attach(&mut self, _child: &mut Child) -> bool {
            true
        }
        pub(super) fn terminate(&mut self, child: &mut Child) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

enum RunOutcome {
    Done(Option<(Value, bool)>),
    SpawnFailed,
}

fn run_with_helper(
    mut build: impl FnMut(&Path) -> Option<Command>,
    site: Site,
    screening: &Screening<'_>,
    diagnostics: &Diagnostics,
    seconds: u64,
    mut get_helper: impl FnMut() -> Option<PathBuf>,
    mut invalidate_helper: impl FnMut(),
) -> Option<(Value, bool)> {
    let path = get_helper()?;
    let cmd = build(&path)?;
    match run_once(cmd, site, screening, diagnostics, seconds) {
        RunOutcome::Done(result) => result,
        RunOutcome::SpawnFailed => {
            invalidate_helper();
            let Some(fresh) = get_helper() else {
                diagnostics.record(Failure::Helper);
                return None;
            };
            let Some(cmd) = build(&fresh) else {
                diagnostics.record(Failure::Helper);
                return None;
            };
            match run_once(cmd, site, screening, diagnostics, seconds) {
                RunOutcome::Done(result) => result,
                RunOutcome::SpawnFailed => {
                    diagnostics.record(Failure::Helper);
                    None
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
fn run(
    cmd: Command,
    site: Site,
    screening: &Screening<'_>,
    diagnostics: &Diagnostics,
    seconds: u64,
) -> Option<(Value, bool)> {
    match run_once(cmd, site, screening, diagnostics, seconds) {
        RunOutcome::Done(result) => result,
        RunOutcome::SpawnFailed => {
            diagnostics.record(Failure::Helper);
            None
        }
    }
}

fn run_once(
    mut cmd: Command,
    site: Site,
    screening: &Screening<'_>,
    diagnostics: &Diagnostics,
    seconds: u64,
) -> RunOutcome {
    use std::sync::atomic::Ordering;
    // Retries and overlapping screens share the process slot, but the
    // sign-in breaker belongs only to the current screening.
    static YOUTUBE: Mutex<Option<Instant>> = Mutex::new(None);
    let mut slot = None;
    let mut prev_youtube = None;
    if site == Site::Youtube {
        while !screening.stopped() && !screening.verification_required.load(Ordering::Acquire) {
            if let Ok(mut lock) = YOUTUBE.try_lock()
                && lock.is_none_or(|at| at.elapsed() >= Duration::from_secs(3))
            {
                prev_youtube = *lock;
                *lock = Some(Instant::now());
                slot = Some(lock);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if slot.is_none() || screening.verification_required.load(Ordering::Acquire) {
            if let Some(mut lock) = slot {
                *lock = prev_youtube;
            }
            return RunOutcome::Done(None);
        }
    }
    if screening.stopped() {
        if let Some(mut lock) = slot {
            *lock = prev_youtube;
        }
        return RunOutcome::Done(None);
    }
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let Some(mut guard) = containment::Guard::prepare(&mut cmd) else {
        if let Some(mut lock) = slot {
            *lock = prev_youtube;
        }
        diagnostics.record(Failure::Helper);
        return RunOutcome::Done(None);
    };
    let Ok(mut child) = cmd.spawn() else {
        if let Some(mut lock) = slot {
            *lock = prev_youtube;
        }
        return RunOutcome::SpawnFailed;
    };
    if !guard.attach(&mut child) {
        diagnostics.record(Failure::Helper);
        return RunOutcome::Done(None);
    }
    let Some(pipe) = child.stdout.take() else {
        return RunOutcome::Done(None);
    };
    let Some(stderr) = child.stderr.take() else {
        return RunOutcome::Done(None);
    };
    let (signal, errors) = mpsc::sync_channel(1);
    let drain = thread::Builder::new()
        .name("trailer-status".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.take(32 * 1024).read_to_end(&mut bytes);
            let _ = signal.send(category(&bytes));
        });
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = thread::Builder::new()
        .name("trailer-metadata".into())
        .spawn(move || {
            const LIMIT: u64 = 6 << 20;
            let mut bytes = Vec::new();
            if let Ok(n) = pipe.take(LIMIT + 1).read_to_end(&mut bytes)
                && n <= LIMIT as usize
            {
                let _ = tx.send(bytes);
            }
        });
    let mut timed_out = false;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None)
                if reader.is_ok()
                    && drain.is_ok()
                    && !screening.stopped()
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(40));
            }
            _ => {
                guard.terminate(&mut child);
                if screening.cancel.load(Ordering::Relaxed) {
                    return RunOutcome::Done(None);
                }
                timed_out = screening.stopped() || Instant::now() >= deadline;
                break false;
            }
        }
    };
    // Always terminate any surviving descendant processes (e.g. deno) so pipe
    // writers close promptly and bounded channel reads never hang the caller.
    drop(guard);
    let failure = errors
        .recv_timeout(Duration::from_millis(300))
        .unwrap_or(Failure::Helper);
    if !success || failure == Failure::BotCheck {
        diagnostics.record(if timed_out && failure == Failure::Helper {
            Failure::Timeout
        } else {
            failure
        });
        if failure == Failure::BotCheck && site == Site::Youtube {
            screening
                .verification_required
                .store(true, Ordering::Release);
        }
        if matches!(
            failure,
            Failure::BotCheck | Failure::Forbidden | Failure::FormatMissing
        ) {
            return RunOutcome::Done(None);
        }
    }
    // before_dl emits metadata on the same invocation even when a local
    // write fails. Only validated public streams can fall back to mpv.
    let Ok(bytes) = rx.recv_timeout(Duration::from_millis(300)) else {
        return RunOutcome::Done(None);
    };
    let Ok(value) = serde_json::from_slice(&bytes) else {
        return RunOutcome::Done(None);
    };
    RunOutcome::Done(Some((value, success)))
}
#[test]
fn runtime_is_found_next_to_the_packaged_helper() {
    let dir = std::env::temp_dir().join(format!("FinSeerr helper {}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let runtime = dir.join(if cfg!(windows) { "deno.exe" } else { "deno" });
    std::fs::write(&runtime, []).unwrap();
    let cmd = base(&dir.join("yt-dlp"), None);
    let args: Vec<_> = cmd.get_args().collect();
    assert_eq!(args[0], "--no-js-runtimes");
    assert_eq!(args[1], "--no-remote-components");
    assert_eq!(args[2], "--js-runtimes");
    assert_eq!(
        args[3].to_string_lossy(),
        format!("deno:{}", runtime.display())
    );
    std::fs::remove_file(runtime).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn only_explicit_verification_challenges_set_the_status() {
    let verification_required = |bytes: &[u8]| category(bytes) == Failure::BotCheck;
    assert!(verification_required(
        "ERROR: Sign in to confirm you’re not a bot.".as_bytes()
    ));
    assert!(!verification_required(b"Sign in to confirm your age."));
    assert!(!verification_required(b"HTTP Error 403: Forbidden"));
}

#[test]
fn helper_only_receives_a_public_video_id() {
    let cut = Cut {
        site: Site::Youtube,
        key: "abC0123_4-5".into(),
        name: String::new(),
        advertised_height: 0,
    };
    let cmd = command(Path::new("yt-dlp"), &cut, Some(Path::new("stage"))).unwrap();
    let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
    assert!(
        args.contains(&"--ignore-config")
            && !args.contains(&"-J")
            && args.contains(&"before_dl:%()j")
            && args.contains(&FORMAT_SELECTOR)
    );
    assert_eq!(
        args.last(),
        Some(&"https://www.youtube.com/watch?v=abC0123_4-5")
    );
    assert_eq!(args.iter().filter(|s| s.contains("://")).count(), 1);
}

#[test]
fn cache_lookup_and_lru_pruning_enforce_budget() {
    let dir = std::env::temp_dir().join(format!("FinSeerr-trailer-cache-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("abC0123_4-5.mp4");
    let newer = dir.join("xyZ9876_5-4.mp4");
    std::fs::write(&old, vec![1u8; 20_000]).unwrap();
    std::thread::sleep(Duration::from_millis(25));
    std::fs::write(&newer, vec![2u8; 20_000]).unwrap();
    assert!(complete(&old));
    assert!(selection::site(Some("Vimeo"), "../escape").is_none());
    prune_cache(&dir, 25_000, 2);
    assert!(old.exists() && newer.exists(), "queued clips must survive");
    prune_cache(&dir, 25_000, 0);
    assert!(!old.exists());
    assert!(newer.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn split_cache_requires_both_files_and_invalidates_them_together() {
    let dir = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir_in(dir.path()).unwrap();
    let cut = Cut {
        site: Site::Youtube,
        key: "abC0123_4-5".into(),
        name: String::new(),
        advertised_height: 1080,
    };
    let data = serde_json::json!({"requested_formats":[
        {"format_id":"137","ext":"mp4","acodec":"none","vcodec":"avc1"},
        {"format_id":"140","ext":"m4a","acodec":"aac","vcodec":"none"}
    ]});
    std::fs::write(stage.path().join("media.f137.mp4"), vec![1; 20000]).unwrap();
    assert!(publish(dir.path(), stage.path(), &cut, &data).is_none());
    std::fs::write(stage.path().join("media.f140.m4a"), vec![2; 20000]).unwrap();
    let media = publish(dir.path(), stage.path(), &cut, &data).unwrap();
    assert!(cached(&media));
    let video = dir.path().join("abC0123_4-5.v.mp4");
    let audio = dir.path().join("abC0123_4-5.a.m4a");
    assert!(video.is_file() && audio.is_file());
    super::Trailer::new("Test".into(), media).invalidate();
    assert!(!video.exists() && !audio.exists());
}

#[test]
fn diagnostic_counts_are_opt_in_redacted_and_cleared_when_disabled() {
    let diagnostics = Diagnostics::default();
    diagnostics.record(Failure::Mpv);
    assert!(diagnostics.report().is_empty());
    diagnostics.enable(true);
    for msg in [
        "HTTP 403 https://secret",
        "Timed out: private",
        "Requested format is not available",
    ] {
        diagnostics.record(category(msg.as_bytes()));
    }
    let report = diagnostics.report();
    for field in ["403 1", "timeout 1", "format-missing 1", "mpv-error 0"] {
        assert!(report.contains(field));
    }
    assert!(!report.contains("secret") && !report.contains("private"));
    diagnostics.enable(false);
    diagnostics.enable(true);
    assert!(diagnostics.report().contains("403 0"));
}

#[cfg(unix)]
#[test]
fn challenge_blocks_further_youtube_jobs_but_allows_vimeo() {
    use super::Day;
    let day = Day::parse("2024-01-01").unwrap();
    let screen = Screening {
        verification_required: Default::default(),
        region: "AU",
        opening: day,
        until: day.offset(10),
        deadline: super::Deadline::after(Duration::from_secs(6)),
        cancel: &std::sync::atomic::AtomicBool::new(false),
    };
    let diagnostics = Diagnostics::default();
    diagnostics.enable(true);
    let shell = |code: &str| {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", code])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    };
    let blocked = shell("echo 'Sign in to confirm you’re not a bot' >&2; exit 1");
    assert!(run(blocked, Site::Youtube, &screen, &diagnostics, 2).is_none());
    assert!(diagnostics.report().contains("bot-check 1"));
    assert!(run(shell("echo '{}'"), Site::Youtube, &screen, &diagnostics, 2).is_none());
    assert!(run(shell("echo '{}'"), Site::Vimeo, &screen, &diagnostics, 2).is_some());
}

#[test]
fn installed_cache_reuses_valid_path_and_revalidates_after_removal_or_invalidation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    });
    let deno = dir.path().join("deno.exe");
    let cache = Mutex::new(None);
    let calls = AtomicUsize::new(0);

    // Missing helper (`None`) is never cached.
    assert!(
        resolve_installed_cached(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        })
        .is_none()
    );
    assert!(
        resolve_installed_cached(&cache, || {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        })
        .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let locate = || {
        calls.fetch_add(1, Ordering::SeqCst);
        std::fs::write(&bin, b"helper").unwrap();
        std::fs::write(&deno, b"deno").unwrap();
        Some(bin.clone())
    };
    assert_eq!(resolve_installed_cached(&cache, locate), Some(bin.clone()));
    assert_eq!(resolve_installed_cached(&cache, locate), Some(bin.clone()));
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // Removing the cached binary forces re-verification on next lookup.
    std::fs::remove_file(&bin).unwrap();
    assert_eq!(resolve_installed_cached(&cache, locate), Some(bin.clone()));
    assert_eq!(calls.load(Ordering::SeqCst), 4);

    // Clearing the cache forces re-verification even when the file still exists.
    *cache.lock().unwrap() = None;
    assert_eq!(resolve_installed_cached(&cache, locate), Some(bin.clone()));
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn spawn_failure_invalidates_cached_helper_and_retries_once() {
    use super::Day;
    let day = Day::parse("2024-01-01").unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let screen = Screening {
        verification_required: Default::default(),
        region: "AU",
        opening: day,
        until: day.offset(10),
        deadline: super::Deadline::after(Duration::from_secs(6)),
        cancel: &cancel,
    };
    let diagnostics = Diagnostics::default();
    diagnostics.enable(true);
    let missing =
        std::env::temp_dir().join(format!("finseerr-missing-helper-{}", uuid::Uuid::new_v4()));
    let mut lookups = 0usize;
    let mut invalidations = 0usize;
    let result = run_with_helper(
        |path| {
            let mut cmd = Command::new(path);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            Some(cmd)
        },
        Site::Vimeo,
        &screen,
        &diagnostics,
        2,
        || {
            lookups += 1;
            Some(missing.clone())
        },
        || {
            invalidations += 1;
        },
    );
    assert!(result.is_none());
    assert_eq!(invalidations, 1);
    assert_eq!(lookups, 2);
    assert!(diagnostics.report().contains("helper-error 1"));
}
