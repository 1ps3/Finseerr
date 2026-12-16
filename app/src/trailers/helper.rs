use super::{Duration, Instant, Screening};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

#[cfg(all(windows, portable))]
pub(super) fn installed() -> Option<PathBuf> {
    crate::portable::trailers().ok()
}

#[cfg(not(all(windows, portable)))]
pub(super) fn installed() -> Option<PathBuf> {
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

const FORMAT_SELECTOR: &str = "bestvideo[width<=1920][height>=720][vcodec^=avc1]+bestaudio[ext=m4a]/bestvideo[width<=1920][vcodec^=avc1]+bestaudio/bestvideo[width<=1920]+bestaudio/best[width<=1920]/best";
const FORMAT_SELECTOR_BROAD: &str = "best[height<=1080][ext=mp4]/bestvideo[width<=1920]+bestaudio/best[width<=1920]/best";
const FORMAT_DOWNLOAD_MUXED: &str = "best[height<=1080][ext=mp4][vcodec!=none][acodec!=none]/best[height<=1080][vcodec!=none][acodec!=none]/best[height<=1080]/best";
const FORMAT_DOWNLOAD_MERGE: &str = "bestvideo[height<=1080][vcodec^=avc1]+bestaudio[ext=m4a]/best[height<=1080][ext=mp4][vcodec!=none][acodec!=none]/bestvideo[height<=1080]+bestaudio/best[height<=1080]/best";
const MAX_CACHE_BYTES: u64 = 500 * 1024 * 1024;
const MIN_CACHED_BYTES: u64 = 16 * 1024;

fn has_ffmpeg(yt_dlp: &Path) -> bool {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(dir) = yt_dlp.parent()
        && dir.join(name).is_file()
    {
        return true;
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.is_absolute() && dir.join(name).is_file() {
                return true;
            }
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        if Path::new(dir).join(name).is_file() {
            return true;
        }
    }
    false
}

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

pub(super) fn cached_file(dir: &Path, key: &str) -> Option<PathBuf> {
    if !super::selection::valid_key(key) {
        return None;
    }
    for ext in ["mp4", "webm", "mkv", "mov"] {
        let candidate = dir.join(format!("{key}.{ext}"));
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && meta.len() >= MIN_CACHED_BYTES
        {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn prune_cache(dir: &Path, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if name.contains(".tmp.") || name.ends_with(".part") || name.ends_with(".ytdl") {
            if now.duration_since(modified).unwrap_or_default() > Duration::from_secs(3600) {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        files.push((modified, meta.len(), path));
    }
    // Keep newest trailers first; evict oldest once total exceeds budget.
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut total = 0u64;
    for (_, size, path) in files {
        total = total.saturating_add(size);
        if total > max_bytes {
            let _ = std::fs::remove_file(path);
        }
    }
}
fn base(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if let Some(dir) = path.parent().filter(|p| p.is_absolute()) {
        let deno = dir.join(if cfg!(windows) { "deno.exe" } else { "deno" });
        if deno.is_file() {
            let mut runtime = std::ffi::OsString::from("deno:");
            runtime.push(deno);
            cmd.arg("--js-runtimes").arg(runtime);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["--ignore-config", "--no-plugin-dirs", "--no-warnings"]);
    cmd
}
fn command(path: &Path, key: &str) -> Command {
    let mut cmd = base(path);
    cmd.args(["--no-playlist", "-f", FORMAT_SELECTOR, "-J", "--"])
        .arg(format!("https://www.youtube.com/watch?v={key}"));
    cmd
}
fn command_with_clients(path: &Path, key: &str, clients: &str) -> Command {
    let mut cmd = base(path);
    cmd.args([
        "--no-playlist",
        "--extractor-args",
        &format!("youtube:player_client={clients}"),
        "-f",
        FORMAT_SELECTOR_BROAD,
        "-J",
        "--",
    ])
    .arg(format!("https://www.youtube.com/watch?v={key}"));
    cmd
}
pub(super) fn search(path: &Path, film: &super::Film, screening: &Screening<'_>) -> Option<Value> {
    let title: String = film
        .title
        .chars()
        .filter(|c| !c.is_control() && *c != '"')
        .take(90)
        .collect();
    if title.trim().is_empty() {
        return None;
    }
    let mut cmd = base(path);
    cmd.args(["--flat-playlist", "-J", "--"]).arg(format!(
        "ytsearch7:{} {} official trailer",
        title.trim(),
        film.release.year
    ));
    run(cmd, screening, 16)
}
pub(super) fn probe(path: &Path, key: &str, screening: &Screening<'_>) -> Option<Value> {
    if !super::selection::valid_key(key) || screening.stopped() {
        return None;
    }
    if let Some(val) = run(command(path, key), screening, 18) {
        return Some(val);
    }
    for clients in ["tv,web,android", "ios,mweb,web"] {
        if screening.stopped() {
            return None;
        }
        if let Some(val) = run(command_with_clients(path, key, clients), screening, 16) {
            return Some(val);
        }
    }
    None
}

fn cleanup_temp_prefix(dir: &Path, prefix: &str) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn find_downloaded_temp(dir: &Path, prefix: &str) -> Option<(PathBuf, String)> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(prefix) || name.ends_with(".part") || name.ends_with(".ytdl") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() < MIN_CACHED_BYTES {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| matches!(e.as_str(), "mp4" | "webm" | "mkv" | "mov"))?;
        return Some((path, ext));
    }
    None
}

/// Downloads and caches a trailer locally using yt-dlp only so libmpv can play
/// and scrub it reliably from disk without ephemeral CDN failures.
pub(super) fn download(
    path: &Path,
    key: &str,
    dir: &Path,
    screening: &Screening<'_>,
) -> Option<PathBuf> {
    if !super::selection::valid_key(key) || screening.stopped() {
        return None;
    }
    if let Some(existing) = cached_file(dir, key) {
        return Some(existing);
    }
    let ffmpeg = has_ffmpeg(path);
    let url = format!("https://www.youtube.com/watch?v={key}");
    let strategies: &[(&str, Option<&str>, u64)] = if ffmpeg {
        &[
            (FORMAT_DOWNLOAD_MERGE, None, 32),
            (FORMAT_DOWNLOAD_MERGE, Some("tv,web,android"), 28),
            (FORMAT_DOWNLOAD_MUXED, Some("ios,mweb,web"), 24),
        ]
    } else {
        &[
            (FORMAT_DOWNLOAD_MUXED, None, 32),
            (FORMAT_DOWNLOAD_MUXED, Some("tv,web,android"), 28),
            ("best[height<=1080]/best", Some("ios,mweb,web"), 24),
        ]
    };
    for &(format_spec, clients, timeout_secs) in strategies {
        if screening.stopped() {
            return None;
        }
        let token = uuid::Uuid::new_v4();
        let prefix = format!("{key}.tmp.{token}.");
        let template = dir.join(format!("{prefix}%(ext)s"));
        let mut cmd = base(path);
        cmd.args([
            "--no-playlist",
            "--no-part",
            "--retries",
            "2",
            "--fragment-retries",
            "2",
            "-f",
            format_spec,
        ]);
        if ffmpeg {
            cmd.args(["--merge-output-format", "mp4"]);
        }
        if let Some(clients) = clients {
            cmd.args([
                "--extractor-args",
                &format!("youtube:player_client={clients}"),
            ]);
        }
        cmd.arg("-o").arg(&template).arg("--").arg(&url);
        let ok = run_status(cmd, screening, timeout_secs);
        if ok
            && let Some((temp_path, ext)) = find_downloaded_temp(dir, &prefix)
        {
            let final_path = dir.join(format!("{key}.{ext}"));
            if std::fs::rename(&temp_path, &final_path).is_ok() {
                cleanup_temp_prefix(dir, &prefix);
                prune_cache(dir, MAX_CACHE_BYTES);
                return Some(final_path);
            }
            if final_path.is_file() {
                cleanup_temp_prefix(dir, &prefix);
                return Some(final_path);
            }
        }
        cleanup_temp_prefix(dir, &prefix);
    }
    None
}
fn verification_required(bytes: &[u8]) -> bool {
    let message = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    message.contains("sign in to confirm") && message.contains("not a bot")
}

fn run_status(mut cmd: Command, screening: &Screening<'_>, timeout_secs: u64) -> bool {
    if screening.stopped() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let drain_out = thread::Builder::new()
        .name("trailer-dl-out".into())
        .spawn(move || {
            let _ = std::io::copy(&mut stdout.take(512 * 1024), &mut std::io::sink());
        });
    let (signal, challenge) = mpsc::sync_channel(1);
    let drain_err = thread::Builder::new()
        .name("trailer-dl-err".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.take(32 * 1024).read_to_end(&mut bytes);
            let _ = signal.send(verification_required(&bytes));
        });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return true,
            Ok(Some(_)) => {
                if challenge.recv_timeout(Duration::from_millis(300)) == Ok(true) {
                    screening
                        .verification_required
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                return false;
            }
            Ok(None)
                if drain_out.is_ok()
                    && drain_err.is_ok()
                    && !screening.stopped()
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn run(mut cmd: Command, screening: &Screening<'_>, timeout_secs: u64) -> Option<Value> {
    if screening.stopped() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut child = cmd.spawn().ok()?;
    let pipe = child.stdout.take()?;
    // Parse only the challenge signal. Do not log or forward helper output.
    let stderr = child.stderr.take()?;
    let (signal, challenge) = mpsc::sync_channel(1);
    let errors = thread::Builder::new()
        .name("trailer-status".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.take(32 * 1024).read_to_end(&mut bytes);
            let _ = signal.send(verification_required(&bytes));
        });
    let (tx, rx) = mpsc::sync_channel(1);
    // Drain concurrently. Oversized responses close the pipe, and a helper's
    // descendants cannot hold the pre-show open by retaining stdout.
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
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let bytes = rx.recv_timeout(Duration::from_millis(300)).ok()?;
                return serde_json::from_slice(&bytes).ok();
            }
            Ok(Some(_)) => {
                if challenge.recv_timeout(Duration::from_millis(300)) == Ok(true) {
                    screening
                        .verification_required
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                return None;
            }
            Ok(None)
                if reader.is_ok()
                    && errors.is_ok()
                    && !screening.stopped()
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(40));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[test]
fn runtime_is_found_next_to_the_packaged_helper() {
    let dir = std::env::temp_dir().join(format!("FinSeerr helper {}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let runtime = dir.join(if cfg!(windows) { "deno.exe" } else { "deno" });
    std::fs::write(&runtime, []).unwrap();
    let cmd = base(&dir.join("yt-dlp"));
    let args: Vec<_> = cmd.get_args().collect();
    assert_eq!(args[0], "--js-runtimes");
    assert_eq!(
        args[1].to_string_lossy(),
        format!("deno:{}", runtime.display())
    );
    std::fs::remove_file(runtime).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn only_explicit_verification_challenges_set_the_status() {
    assert!(verification_required(
        "ERROR: Sign in to confirm you’re not a bot.".as_bytes()
    ));
    assert!(!verification_required(b"Sign in to confirm your age."));
    assert!(!verification_required(b"HTTP Error 403: Forbidden"));
}

#[test]
fn helper_only_receives_a_public_video_id() {
    let cmd = command(Path::new("yt-dlp"), "abC0123_4-5");
    let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
    assert!(
        args.contains(&"--ignore-config")
            && args.contains(&"-J")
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
    assert_eq!(cached_file(&dir, "abC0123_4-5"), Some(old.clone()));
    assert_eq!(cached_file(&dir, "../escape"), None);
    prune_cache(&dir, 25_000);
    assert!(!old.exists());
    assert!(newer.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
