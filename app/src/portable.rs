//! Windows single-file distribution. Only unpack a component when it is needed.
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

fn matches(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let mut f = fs::File::open(path)?;
    if f.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut buf = vec![0; 128 * 1024];
    for chunk in bytes.chunks(buf.len()) {
        f.read_exact(&mut buf[..chunk.len()])?;
        if &buf[..chunk.len()] != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}
fn unpack(name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let root =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("No Local AppData"))?;
    let dir = PathBuf::from(root)
        .join(crate::ID.product)
        .join("runtime/0.42-2026.12.12-2.9.9");
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    if !matches(&path, bytes).unwrap_or(false) {
        let tmp = dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        if let Err(err) = fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, &path)) {
            let _ = fs::remove_file(tmp);
            if !matches(&path, bytes).unwrap_or(false) {
                return Err(err);
            }
        }
    }
    Ok(path)
}
macro_rules! file {
    ($name:literal) => {
        unpack(
            $name,
            include_bytes!(concat!(env!("BUNDLE_DIR"), "/", $name)),
        )
    };
}
pub fn player() -> io::Result<PathBuf> {
    file!("LICENSE.LGPL")?;
    file!("OFL.txt")?;
    file!("PHOSPHOR-LICENSE.txt")?;
    file!("libmpv-2.dll")
}
pub fn trailers() -> io::Result<PathBuf> {
    file!("YT-DLP-LICENSE.txt")?;
    file!("DENO-LICENSE.txt")?;
    file!("deno.exe")?;
    file!("yt-dlp.exe")
}
