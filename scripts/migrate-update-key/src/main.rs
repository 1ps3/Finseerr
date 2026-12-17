//! One-time migration of the original FinSeerr release key. Never linked into the app.
#[cfg(any(test, windows))]
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(any(test, windows))]
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{
    error::Error,
    io::{self, Write},
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

const REPO: &str = "1ps3/Finseerr";
const SECRET: &str = "HIK_UPDATE_KEY_BASE64";
#[cfg(any(test, windows))]
const PIN: &str = include_str!("../../../app/update-public-key.hex");

#[cfg(any(test, windows))]
fn verified_key(bytes: &[u8], pin: &str) -> Result<Zeroizing<String>, Box<dyn Error>> {
    let key = Ed25519KeyPair::from_pkcs8(bytes).map_err(|_| "Invalid FinSeerr signing key")?;
    if hex::encode(key.public_key().as_ref()) != pin.trim() {
        return Err("Key does not match FinSeerr. Nothing uploaded.".into());
    }
    Ok(Zeroizing::new(STANDARD.encode(bytes)))
}

#[cfg(windows)]
fn original_key() -> Result<Zeroizing<String>, Box<dyn Error>> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredFree, CredReadW};
    let mut record = std::ptr::null_mut();
    // SAFETY: The target is NUL-terminated and record is a valid out pointer.
    if unsafe {
        CredReadW(
            windows_sys::w!("com.1ps3.finseerr:release:ed25519:v1"),
            CRED_TYPE_GENERIC,
            0,
            &mut record,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: CredReadW owns one allocation until CredFree. Only the verified
    // encoding escapes this block, and the returned blob is cleared first.
    unsafe {
        let data = &*record;
        let result = if data.CredentialBlob.is_null() || data.CredentialBlobSize == 0 {
            Err("Empty FinSeerr signing key".into())
        } else {
            let bytes = std::slice::from_raw_parts_mut(
                data.CredentialBlob,
                data.CredentialBlobSize as usize,
            );
            let result = verified_key(bytes, PIN);
            zeroize::Zeroize::zeroize(bytes);
            result
        };
        CredFree(record.cast());
        result
    }
}

#[cfg(not(windows))]
fn original_key() -> Result<Zeroizing<String>, Box<dyn Error>> {
    Err("Run on the original Windows signing PC.".into())
}

fn main() -> Result<(), Box<dyn Error>> {
    let key = original_key()?;
    println!("Key matches FinSeerr. Set {SECRET} in github.com/{REPO} Actions secrets?");
    println!("Type YES to upload it using GitHub CLI. The Windows copy will be kept.");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != "YES" {
        return Err("Cancelled. Nothing uploaded.".into());
    }
    let mut gh = Command::new(r"C:\Program Files\GitHub CLI\gh.exe")
        .args(["secret", "set", SECRET, "--repo", REPO])
        .env("GH_HOST", "github.com")
        .stdin(Stdio::piped())
        .spawn()?;
    let sent = gh.stdin.take().unwrap().write_all(key.as_bytes());
    drop(key);
    let status = gh.wait()?;
    sent?;
    if !status.success() {
        return Err("GitHub CLI could not set the secret.".into());
    }
    println!("FinSeerr signing secret saved. Rerun failed jobs for v0.1.9.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_keys_are_encoded() {
        let doc = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
        let pin = hex::encode(pair.public_key().as_ref());
        assert!(verified_key(b"bad", PIN).is_err());
        assert!(verified_key(doc.as_ref(), PIN).is_err());
        let encoded = verified_key(doc.as_ref(), &pin).unwrap();
        assert!(STANDARD.decode(encoded.as_bytes()).unwrap() == doc.as_ref());
    }
}
