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
    run(cmd, screening)
}
pub(super) fn probe(path: &Path, key: &str, screening: &Screening<'_>) -> Option<Value> {
    if !super::selection::valid_key(key) || screening.stopped() {
        return None;
    }
    run(command(path, key), screening)
}
fn verification_required(bytes: &[u8]) -> bool {
    let message = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    message.contains("sign in to confirm") && message.contains("not a bot")
}

fn run(mut cmd: Command, screening: &Screening<'_>) -> Option<Value> {
    if screening.stopped() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(16);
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
