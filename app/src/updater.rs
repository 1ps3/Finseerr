//! Stable portable updates. GitHub supplies release notes, never the trust root.
use hik_gpui::backend::{
    distribution::{Fetch, GitHubReleases, Package},
    updates::{UpdateVerifier, VerifiedUpdate},
};
use reqwest::{Url, blocking::Client, redirect::Policy};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const PACKAGE: Package = Package::MacArm64;
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
const PACKAGE: Package = Package::WindowsX64;

#[cfg(test)]
mod tests;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if macos.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    if bundle.extension().and_then(|e| e.to_str()) != Some("app") {
        return None;
    }
    Some(bundle.to_path_buf())
}

#[cfg(windows)]
pub fn enabled() -> bool {
    cfg!(all(portable, target_arch = "x86_64"))
        && std::env::current_exe().is_ok_and(|exe| !exe.with_file_name("unins000.exe").exists())
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn enabled() -> bool {
    current_app_bundle().is_some()
}
#[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
pub fn enabled() -> bool {
    false
}

fn channel() -> io::Result<GitHubReleases> {
    let (owner, repo) = env!("CARGO_PKG_REPOSITORY")
        .strip_prefix("https://github.com/")
        .and_then(|slug| slug.split_once('/'))
        .ok_or(io::ErrorKind::InvalidInput)?;
    GitHubReleases::new(owner, repo, "FinSeerr", PACKAGE)
}

fn verifier(version: &str) -> io::Result<UpdateVerifier> {
    let mut key = [0; 32];
    hex::decode_to_slice(include_str!("../update-public-key.hex").trim(), &mut key)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    UpdateVerifier::new(key, crate::ID.product, PACKAGE.target(), version)
}

#[derive(Default)]
pub struct Progress {
    pub percent: AtomicU64,
    pub cancelled: AtomicBool,
}
impl Progress {
    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        Ok(())
    }
}

fn trusted_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

struct Http(Client);
impl Http {
    fn new() -> io::Result<Self> {
        Client::builder()
            .user_agent("FinSeerr")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(900))
            .redirect(Policy::custom(|r| {
                if r.previous().len() <= 5 && trusted_url(r.url()) {
                    r.follow()
                } else {
                    r.stop()
                }
            }))
            .build()
            .map(Self)
            .map_err(|_| io::Error::other("Cannot initialise update transport"))
    }
}
impl Fetch for Http {
    fn get(&mut self, url: &str, limit: u64, sink: &mut dyn io::Write) -> io::Result<()> {
        let url = Url::parse(url).map_err(|_| io::ErrorKind::InvalidInput)?;
        if !trusted_url(&url) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let response = self
            .0
            .get(url)
            .send()
            .map_err(|_| io::Error::other("Update unavailable"))?;
        if response.status() != reqwest::StatusCode::OK
            || response.content_length().is_some_and(|len| len > limit)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // HIK bounds both sinks, including responses without Content-Length.
        io::copy(&mut response.take(limit + 1), sink)?;
        Ok(())
    }
}

pub struct Ready {
    file: tempfile::TempPath,
    _dir: tempfile::TempDir,
    verifier: UpdateVerifier,
    proof: VerifiedUpdate,
}

pub fn download(tag: &str, progress: &Progress) -> io::Result<Ready> {
    if !enabled() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let dir = current_app_bundle()
        .and_then(|bundle| bundle.parent().map(Path::to_path_buf))
        .ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    let dir = std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or(io::ErrorKind::InvalidInput)?;
    stage(
        tag,
        progress,
        &dir,
        verifier(env!("CARGO_PKG_VERSION"))?,
        &mut Http::new()?,
    )
}

fn stage(
    tag: &str,
    progress: &Progress,
    parent: &Path,
    verifier: UpdateVerifier,
    fetch: &mut impl Fetch,
) -> io::Result<Ready> {
    let channel = channel()?;
    progress.check()?;
    let proof = channel.check(&verifier, fetch)?;
    if format!("v{}", proof.manifest().version) != tag {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let dir = tempfile::Builder::new()
        .prefix(".finseerr-update-")
        .tempdir_in(parent)?;
    let file =
        channel.download_with_progress(&verifier, &proof, fetch, dir.path(), |done, total| {
            progress.check()?;
            progress
                .percent
                .store(done.saturating_mul(100) / total.max(1), Ordering::Relaxed);
            Ok(())
        })?;
    progress.check()?;
    Ok(Ready {
        file: file.into_temp_path(),
        _dir: dir,
        verifier,
        proof,
    })
}

impl Ready {
    pub fn install(self) -> io::Result<()> {
        if !enabled() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.verifier.verify_artifact(&self.proof, &self.file)?;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            install_macos_dmg(&self.file, self._dir.path())
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let current = std::env::current_exe()?;
            replace(&current, &self.file, |path| {
                // Deny writes and renames until the OS has opened the verified image.
                #[cfg(windows)]
                let _lock = {
                    use std::os::windows::fs::OpenOptionsExt;
                    fs::OpenOptions::new().read(true).share_mode(1).open(path)?
                };
                self.verifier.verify_artifact(&self.proof, path)?;
                std::process::Command::new(path)
                    .arg("--finish-update")
                    .spawn()?;
                Ok(())
            })?;
            Ok(())
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
struct MountedDmg(PathBuf);

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl Drop for MountedDmg {
    fn drop(&mut self) {
        let _ = std::process::Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_macos_dmg(dmg: &Path, work_dir: &Path) -> io::Result<()> {
    use std::process::Command;
    let current_bundle = current_app_bundle().ok_or(io::ErrorKind::Unsupported)?;
    let parent = current_bundle.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mount_point = work_dir.join("mnt");
    fs::create_dir(&mount_point)?;
    let attach = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-quiet", "-mountpoint"])
        .arg(&mount_point)
        .arg(dmg)
        .status()?;
    if !attach.success() {
        return Err(io::Error::other("Could not mount update disk image"));
    }
    let mounted = MountedDmg(mount_point.clone());
    let candidate = mount_point.join("FinSeerr.app");
    let meta = fs::symlink_metadata(&candidate)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Missing FinSeerr.app in disk image",
        ));
    }
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&candidate)
        .status()?;
    if !verify.success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Update bundle failed code signature verification",
        ));
    }
    let id_out = Command::new("/usr/bin/defaults")
        .arg("read")
        .arg(candidate.join("Contents/Info"))
        .arg("CFBundleIdentifier")
        .output()?;
    if !id_out.status.success()
        || String::from_utf8_lossy(&id_out.stdout).trim() != crate::ID.product
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update bundle identifier mismatch",
        ));
    }
    let staged_app = parent.join(format!(
        ".FinSeerr-update-{}.app",
        uuid::Uuid::new_v4().simple()
    ));
    let copy = Command::new("/usr/bin/ditto")
        .arg(&candidate)
        .arg(&staged_app)
        .status()?;
    drop(mounted);
    if !copy.success() {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(io::Error::other("Could not stage updated app bundle"));
    }
    if let Err(err) = replace_bundle(&current_bundle, &staged_app, |bundle| {
        let recheck = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle)
            .status()?;
        if !recheck.success() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Staged bundle failed verification",
            ));
        }
        let launch = Command::new("/usr/bin/open")
            .arg("-n")
            .arg(bundle)
            .args(["--args", "--finish-update"])
            .status()?;
        if !launch.success() {
            return Err(io::Error::other("Could not launch updated FinSeerr.app"));
        }
        Ok(())
    }) {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(err);
    }
    Ok(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn replace_bundle(
    current: &Path,
    staged: &Path,
    start: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let previous = current.with_file_name(format!(
        "FinSeerr-previous-v{}-{}.app",
        env!("CARGO_PKG_VERSION"),
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(current, &previous)?;
    if let Err(e) = fs::rename(staged, current) {
        let _ = fs::rename(&previous, current);
        return Err(e);
    }
    if let Err(e) = start(current) {
        let _ = fs::rename(current, staged);
        let _ = fs::rename(&previous, current);
        return Err(e);
    }
    Ok(previous)
}

// Both files are on the same volume. Windows permits renaming a running EXE.
// A failed replacement or launch puts the previous executable back in place.
#[cfg(any(test, not(all(target_os = "macos", target_arch = "aarch64"))))]
fn replace(
    current: &Path,
    staged: &Path,
    start: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let previous = current.with_file_name(format!(
        "FinSeerr-previous-v{}-{}.exe",
        env!("CARGO_PKG_VERSION"),
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(current, &previous)?;
    if let Err(e) = fs::rename(staged, current) {
        fs::rename(&previous, current)?;
        return Err(e);
    }
    if let Err(e) = start(current) {
        fs::rename(current, staged)?;
        fs::rename(&previous, current)?;
        return Err(e);
    }
    Ok(previous)
}
