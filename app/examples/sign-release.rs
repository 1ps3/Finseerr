//! Release maintainer utility. Never linked into the desktop executable.
use hik_gpui::backend::{
    distribution::{Package, release_manifest, signed_envelope},
    updates::UpdateVerifier,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{fs, io::Write, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().ok_or("Expected init or sign")?;
    let pin = Path::new(env!("CARGO_MANIFEST_DIR")).join("update-public-key.hex");
    if command == "init" && args.next().is_none() {
        return init_key(&pin);
    }
    if command != "sign" {
        return Err("Expected sign <release-directory>".into());
    }
    let dir = args.next().ok_or("Expected release directory")?;
    if args.next().is_some() {
        return Err("Unexpected arguments".into());
    }
    let dir = Path::new(&dir);
    let key = read_signing_key()?;
    let public: [u8; 32] = key.public_key().as_ref().try_into()?;
    if hex::encode(public) != fs::read_to_string(&pin)?.trim() {
        return Err("This key does not match the application pin".into());
    }
    let product = "com.1ps3.finseerr";
    let candidates = [
        ("FinSeerr-windows-x86_64.exe", Package::WindowsX64),
        ("FinSeerr-macos-aarch64.dmg", Package::MacArm64),
    ];
    let mut signed_any = false;
    for (name, package) in candidates {
        let file = dir.join(name);
        if !file.is_file() {
            continue;
        }
        let manifest = release_manifest(product, package, env!("CARGO_PKG_VERSION"), &file)?;
        let signature = key.sign(&manifest);
        let verifier = UpdateVerifier::new(public, product, package.target(), "0.0.0")?;
        let selection = verifier.check(&manifest, signature.as_ref())?;
        verifier.verify_artifact(&selection, &file)?;
        let envelope = signed_envelope(&manifest, signature.as_ref())?;
        let mut out = fs::File::create_new(dir.join(format!("{name}.update.json")))?;
        out.write_all(&envelope)?;
        out.sync_all()?;
        println!(
            "Verified {name} v{}   SHA-256 {}",
            selection.manifest().version,
            selection.manifest().sha256
        );
        signed_any = true;
    }
    if !signed_any {
        return Err("No FinSeerr release assets found to sign in directory".into());
    }
    Ok(())
}

fn read_signing_key() -> Result<Ed25519KeyPair, Box<dyn std::error::Error>> {
    if let Ok(encoded) = std::env::var("FINSEERR_UPDATE_KEY_BASE64") {
        let trimmed = encoded.trim();
        if !trimmed.is_empty() {
            let mut bytes = decode_base64(trimmed)?;
            let pair = Ed25519KeyPair::from_pkcs8(&bytes)
                .map_err(|_| "Invalid FINSEERR_UPDATE_KEY_BASE64 key")?;
            bytes.fill(0);
            return Ok(pair);
        }
    }
    if let Ok(encoded) = std::env::var("FINSEERR_UPDATE_KEY_HEX") {
        let trimmed = encoded.trim();
        if !trimmed.is_empty() {
            let mut bytes = hex::decode(trimmed)?;
            let pair = Ed25519KeyPair::from_pkcs8(&bytes)
                .map_err(|_| "Invalid FINSEERR_UPDATE_KEY_HEX key")?;
            bytes.fill(0);
            return Ok(pair);
        }
    }
    #[cfg(windows)]
    {
        return vault::read()?
            .ok_or_else(|| "Missing FinSeerr signing key".into());
    }
    #[cfg(not(windows))]
    {
        Err(
            "Set FINSEERR_UPDATE_KEY_BASE64 (or FINSEERR_UPDATE_KEY_HEX) to sign releases outside Windows."
                .into(),
        )
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !clean.len().is_multiple_of(4) {
        return Err("Invalid base64 length".into());
    }
    let val = |b: u8| -> Result<u8, Box<dyn std::error::Error>> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("Invalid base64 character".into()),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn init_key(pin: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if pin.exists() || vault::read()?.is_some() {
        return Err("Refusing to replace an existing signing key or pin".into());
    }
    vault::create()?;
    let pair = vault::read()?.ok_or("Key read-back failed")?;
    let mut out = fs::File::create_new(pin)?;
    writeln!(out, "{}", hex::encode(pair.public_key().as_ref()))?;
    out.sync_all()?;
    println!("Stored the private key in Windows Credential Manager. Saved the public pin.");
    Ok(())
}

#[cfg(not(windows))]
fn init_key(_pin: &Path) -> Result<(), Box<dyn std::error::Error>> {
    Err("Key initialization requires the release owner's Windows credential store.".into())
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
