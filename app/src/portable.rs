//! Windows single-file distribution. Only unpack a component when it is needed.
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

fn reject_reparse(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing reparse point in runtime directory",
            ))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    reject_reparse(path)?;
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Refusing non-directory or reparse point in runtime directory",
        ));
    }
    Ok(())
}

fn matches(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    reject_reparse(path)?;
    let mut f = fs::File::open(path)?;
    let meta = f.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Refusing reparse point in runtime file",
        ));
    }
    if meta.len() != bytes.len() as u64 {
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
    let root = PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("No Local AppData"))?,
    );
    if !root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "LOCALAPPDATA must be an absolute path",
        ));
    }
    reject_reparse(&root)?;
    let product_dir = root.join(crate::ID.product);
    let runtime_root = product_dir.join("runtime");
    let dir = runtime_root.join("0.42-2026.12.12-2.9.9");
    ensure_dir(&product_dir)?;
    ensure_dir(&runtime_root)?;
    ensure_dir(&dir)?;
    let path = dir.join(name);
    if !matches(&path, bytes).unwrap_or(false) {
        reject_reparse(&path)?;
        let tmp = dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        let write_result = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut file| {
                if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Refusing reparse point temp file",
                    ));
                }
                file.write_all(bytes)?;
                file.sync_all()
            })
            .and_then(|_| {
                reject_reparse(&dir)?;
                reject_reparse(&path)?;
                fs::rename(&tmp, &path)
            });
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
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
