//! Release maintainer utility. Never linked into the desktop executable.
#[cfg(not(windows))]
fn main() {
    eprintln!("Signing requires the release owner's Windows credential store.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use hik_gpui::backend::{
        distribution::{Package, release_manifest, signed_envelope},
        updates::UpdateVerifier,
    };
    use ring::signature::KeyPair;
    use std::{fs, io::Write, path::Path};

    let mut args = std::env::args_os().skip(1);
    let command = args.next().ok_or("Expected init or sign")?;
    let pin = Path::new(env!("CARGO_MANIFEST_DIR")).join("update-public-key.hex");
    if command == "init" && args.next().is_none() {
        if pin.exists() || vault::read()?.is_some() {
            return Err("Refusing to replace an existing signing key or pin".into());
        }
        vault::create()?;
        let pair = vault::read()?.ok_or("Key read-back failed")?;
        let mut out = fs::File::create_new(pin)?;
        writeln!(out, "{}", hex::encode(pair.public_key().as_ref()))?;
        out.sync_all()?;
        println!("Stored the private key in Windows Credential Manager. Saved the public pin.");
        return Ok(());
    }
    if command != "sign" {
        return Err("Expected sign <release-directory>".into());
    }
    let dir = args.next().ok_or("Expected release directory")?;
    if args.next().is_some() {
        return Err("Unexpected arguments".into());
    }
    let dir = Path::new(&dir);
    let file = dir.join("FinSeerr-windows-x86_64.exe");
    let key = vault::read()?.ok_or("Missing FinSeerr signing key")?;
    let public: [u8; 32] = key.public_key().as_ref().try_into()?;
    if hex::encode(public) != fs::read_to_string(pin)?.trim() {
        return Err("This key does not match the application pin".into());
    }
    let product = "com.1ps3.finseerr";
    let package = Package::WindowsX64;
    let manifest = release_manifest(product, package, env!("CARGO_PKG_VERSION"), &file)?;
    let signature = key.sign(&manifest);
    let verifier = UpdateVerifier::new(public, product, package.target(), "0.0.0")?;
    let selection = verifier.check(&manifest, signature.as_ref())?;
    verifier.verify_artifact(&selection, &file)?;
    let envelope = signed_envelope(&manifest, signature.as_ref())?;
    let mut out = fs::File::create_new(dir.join("FinSeerr-windows-x86_64.exe.update.json"))?;
    out.write_all(&envelope)?;
    out.sync_all()?;
    println!(
        "Verified v{}   SHA-256 {}",
        selection.manifest().version,
        selection.manifest().sha256
    );
    Ok(())
}

#[cfg(windows)]
mod vault {
    use ring::{rand::SystemRandom, signature::Ed25519KeyPair};
    use std::{io, ptr};
    use windows_sys::Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
            CredWriteW,
        },
    };
    fn target() -> Vec<u16> {
        "com.1ps3.finseerr:release:ed25519:v1\0"
            .encode_utf16()
            .collect()
    }

    pub(super) fn create() -> io::Result<()> {
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| io::Error::other("Key generation failed"))?;
        let mut name = target();
        let mut blob = key.as_ref().to_vec();
        let record = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: name and blob stay alive for the synchronous Windows call.
        let result = unsafe { CredWriteW(&record, 0) };
        blob.fill(0);
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn read() -> io::Result<Option<Ed25519KeyPair>> {
        let mut ptr = ptr::null_mut();
        // SAFETY: the wide string is terminated, and Windows writes the result pointer.
        if unsafe { CredReadW(target().as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) } == 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(e)
            };
        }
        // SAFETY: the credential and its blob belong to one CredReadW allocation.
        // Parse into an owning key pair before clearing and freeing that allocation.
        let pair = unsafe {
            let data = &*ptr;
            let pair = if !data.CredentialBlob.is_null() && data.CredentialBlobSize > 0 {
                let bytes = std::slice::from_raw_parts_mut(
                    data.CredentialBlob,
                    data.CredentialBlobSize as usize,
                );
                let pair = Ed25519KeyPair::from_pkcs8(bytes).ok();
                bytes.fill(0);
                pair
            } else {
                None
            };
            CredFree(ptr.cast());
            pair
        };
        pair.map(Some)
            .ok_or_else(|| io::Error::other("Invalid update signing key"))
    }
}
