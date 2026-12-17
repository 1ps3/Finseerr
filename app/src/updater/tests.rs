use super::*;
use hik_gpui::backend::distribution::{release_manifest, signed_envelope};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};

struct Mock {
    envelope: Vec<u8>,
    exe: Vec<u8>,
    requests: usize,
}
impl Fetch for Mock {
    fn get(&mut self, url: &str, _: u64, sink: &mut dyn io::Write) -> io::Result<()> {
        self.requests += 1;
        let root = "https://github.com/1ps3/Finseerr/releases";
        let releases = channel().unwrap();
        if self.requests == 1 {
            assert_eq!(
                url,
                format!("{root}/latest/download/{}", releases.feed_name())
            );
            sink.write_all(&self.envelope)
        } else {
            assert_eq!(
                url,
                format!("{root}/download/v1.1.1/{}", releases.asset_name())
            );
            sink.write_all(&self.exe)
        }
    }
}

fn fixture(root: &Path, installed: &str) -> (Mock, UpdateVerifier) {
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
    let file = root.join("mock.exe");
    let exe = b"test executable".to_vec();
    fs::write(&file, &exe).unwrap();
    let manifest = release_manifest(crate::ID.product, PACKAGE, "1.1.1", &file).unwrap();
    let envelope = signed_envelope(&manifest, key.sign(&manifest).as_ref()).unwrap();
    let verifier = UpdateVerifier::new(
        key.public_key().as_ref().try_into().unwrap(),
        crate::ID.product,
        PACKAGE.target(),
        installed,
    )
    .unwrap();
    (
        Mock {
            envelope,
            exe,
            requests: 0,
        },
        verifier,
    )
}

#[test]
fn verified_download_tracks_progress_rechecks_file_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fetch, check) = fixture(dir.path(), "1.1.0");
    let p = Progress::default();
    let ready = stage("v1.1.1", &p, dir.path(), check, &mut fetch).unwrap();
    assert_eq!(p.percent.load(Ordering::Relaxed), 100);
    let path = ready.file.to_path_buf();
    assert_eq!(fs::read(&path).unwrap(), fetch.exe);
    fs::write(&path, b"tampered").unwrap();
    assert!(ready.verifier.verify_artifact(&ready.proof, &path).is_err());
    drop(ready);
    assert!(!path.exists());
}

#[test]
fn wrong_key_version_tag_payload_and_cancellation_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    for (case, requests) in [
        ("pin", 1),
        ("old", 1),
        ("changed", 1),
        ("hash", 2),
        ("cancel", 0),
    ] {
        let (mut fetch, mut check) =
            fixture(dir.path(), if case == "old" { "1.1.2" } else { "1.1.0" });
        let p = Progress::default();
        let mut tag = "v1.1.1";
        match case {
            "pin" => check = verifier("1.1.0").unwrap(),
            "changed" => tag = "v1.1.0",
            "hash" => fetch.exe[0] ^= 1,
            "cancel" => p.cancelled.store(true, Ordering::Relaxed),
            _ => (),
        }
        assert!(
            stage(tag, &p, dir.path(), check, &mut fetch).is_err(),
            "{case}"
        );
        assert_eq!(fetch.requests, requests, "{case}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn failed_swap_or_restart_preserves_previous_executable() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("FinSeerr.exe");
    let stage = dir.path().join("incoming.exe");
    fs::write(&exe, b"old").unwrap();
    assert!(replace(&exe, &stage, |_| panic!()).is_err());
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    fs::write(&stage, b"new").unwrap();
    assert!(
        replace(
            &exe,
            &stage,
            |_| Err(io::ErrorKind::PermissionDenied.into())
        )
        .is_err()
    );
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    let backup = replace(&exe, &stage, |_| Ok(())).unwrap();
    assert_eq!(fs::read(&exe).unwrap(), b"new");
    assert_eq!(fs::read(backup).unwrap(), b"old");
}

#[test]
fn github_asset_hosts_only() {
    assert!(trusted_url(
        &Url::parse("https://release-assets.githubusercontent.com/id?sig=123").unwrap()
    ));
    for url in [
        "http://github.com/",
        "https://github.com:99/",
        "https://github.com.example.org/",
        "https://a@github.com/",
    ] {
        assert!(!trusted_url(&Url::parse(url).unwrap()));
    }
}

// Exercise Windows image locking with a disposable copy of the test harness.
// No FinSeerr profile, credentials or real installation are involved.
#[cfg(windows)]
#[test]
fn replace_running_windows_image() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    let exe = std::env::current_exe().unwrap();
    if let Some(parent) = std::env::var_os("FINSEERR_TEST_SWAP_DIR") {
        assert_eq!(
            Path::new(&parent).canonicalize().unwrap(),
            exe.parent().unwrap().canonicalize().unwrap()
        );
        assert_eq!(exe.file_name().unwrap(), "swap-fixture.exe");
        let staged = exe.with_file_name("next.tmp");
        fs::copy(&exe, &staged).unwrap();
        let previous = replace(&exe, &staged, |new| {
            let _lock = fs::OpenOptions::new().read(true).share_mode(1).open(new)?;
            let result = Command::new(new)
                .args(["--exact", "updater::tests::github_asset_hosts_only"])
                .output()?;
            assert!(result.status.success());
            Ok(())
        })
        .unwrap();
        assert!(previous.exists() && exe.exists());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("swap-fixture.exe");
    fs::copy(exe, &copy).unwrap();
    let result = Command::new(&copy)
        .env("FINSEERR_TEST_SWAP_DIR", dir.path())
        .args(["--exact", "updater::tests::replace_running_windows_image"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn replace_macos_bundle_swaps_and_rolls_back_on_launch_failure() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("FinSeerr.app");
    let staged = dir.path().join(".FinSeerr-update.app");
    fs::create_dir_all(current.join("Contents/MacOS")).unwrap();
    fs::create_dir_all(staged.join("Contents/MacOS")).unwrap();
    fs::write(current.join("Contents/MacOS/finseerr"), b"old").unwrap();
    fs::write(staged.join("Contents/MacOS/finseerr"), b"new").unwrap();

    // Launch failure rolls back cleanly without losing current or staged.
    let err = replace_bundle(&current, &staged, |_| Err(io::Error::other("launch failed")));
    assert!(err.is_err());
    assert_eq!(fs::read(current.join("Contents/MacOS/finseerr")).unwrap(), b"old");
    assert_eq!(fs::read(staged.join("Contents/MacOS/finseerr")).unwrap(), b"new");

    // Successful swap leaves the new bundle in place and retains a backup copy.
    let previous = replace_bundle(&current, &staged, |bundle| {
        assert_eq!(fs::read(bundle.join("Contents/MacOS/finseerr")).unwrap(), b"new");
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(current.join("Contents/MacOS/finseerr")).unwrap(), b"new");
    assert_eq!(fs::read(previous.join("Contents/MacOS/finseerr")).unwrap(), b"old");
    assert!(!staged.exists());
}

#[test]
#[ignore = "release smoke test, downloads the public release asset without launching it"]
fn published_download() {
    let dir = tempfile::tempdir().unwrap();
    let tag = concat!("v", env!("CARGO_PKG_VERSION"));
    let ready = stage(
        tag,
        &Progress::default(),
        dir.path(),
        verifier("0.1.0").unwrap(),
        &mut Http::new().unwrap(),
    )
    .unwrap();
    assert_eq!(ready.proof.manifest().version, env!("CARGO_PKG_VERSION"));
}
