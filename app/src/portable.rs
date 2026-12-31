//! Windows single-file distribution. Only unpack a component when it is needed.
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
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
struct CachedTrailers {
    yt_dlp: PathBuf,
    yt_dlp_len: u64,
    deno_len: u64,
}

static TRAILERS_CACHE: Mutex<Option<CachedTrailers>> = Mutex::new(None);

fn cached_dir_ok(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 && meta.is_dir()
    })
}

fn cached_file_ok(path: &Path, expected_len: u64) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && meta.is_file()
            && meta.len() == expected_len
    })
}

fn cached_trailers_ok(entry: &CachedTrailers) -> bool {
    entry.yt_dlp.parent().is_some_and(cached_dir_ok)
        && cached_file_ok(&entry.yt_dlp, entry.yt_dlp_len)
        && cached_file_ok(&entry.yt_dlp.with_file_name("deno.exe"), entry.deno_len)
}

fn unpack_trailers() -> io::Result<CachedTrailers> {
    file!("YT-DLP-LICENSE.txt")?;
    file!("DENO-LICENSE.txt")?;
    let deno = file!("deno.exe")?;
    let yt_dlp = file!("yt-dlp.exe")?;
    let deno_len = fs::symlink_metadata(&deno)?.len();
    let yt_dlp_len = fs::symlink_metadata(&yt_dlp)?.len();
    Ok(CachedTrailers {
        yt_dlp,
        yt_dlp_len,
        deno_len,
    })
}

fn resolve_cached_trailers(
    cache: &Mutex<Option<CachedTrailers>>,
    unpack_fn: impl FnOnce() -> io::Result<CachedTrailers>,
) -> io::Result<PathBuf> {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.as_ref() {
        if cached_trailers_ok(entry) {
            return Ok(entry.yt_dlp.clone());
        }
        *guard = None;
    }
    let entry = unpack_fn()?;
    let path = entry.yt_dlp.clone();
    *guard = Some(entry);
    Ok(path)
}

pub fn trailers() -> io::Result<PathBuf> {
    resolve_cached_trailers(&TRAILERS_CACHE, unpack_trailers)
}

pub fn invalidate_trailers() {
    let mut guard = TRAILERS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn trailers_cache_reuses_verified_paths_and_revalidates_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let yt_dlp = dir.path().join("yt-dlp.exe");
        let deno = dir.path().join("deno.exe");
        let cache = Mutex::new(None);
        let calls = AtomicUsize::new(0);
        let unpack = || {
            calls.fetch_add(1, Ordering::SeqCst);
            fs::write(&yt_dlp, b"yt-dlp-payload").unwrap();
            fs::write(&deno, b"deno-payload").unwrap();
            Ok(CachedTrailers {
                yt_dlp: yt_dlp.clone(),
                yt_dlp_len: 14,
                deno_len: 12,
            })
        };

        assert_eq!(resolve_cached_trailers(&cache, unpack).unwrap(), yt_dlp);
        assert_eq!(resolve_cached_trailers(&cache, unpack).unwrap(), yt_dlp);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Removing deno.exe forces a fresh verification/unpack.
        fs::remove_file(&deno).unwrap();
        assert_eq!(resolve_cached_trailers(&cache, unpack).unwrap(), yt_dlp);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Truncating yt-dlp.exe also forces a fresh verification/unpack.
        fs::write(&yt_dlp, b"short").unwrap();
        assert_eq!(resolve_cached_trailers(&cache, unpack).unwrap(), yt_dlp);
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // Explicit invalidation clears the cache.
        *cache.lock().unwrap() = None;
        assert_eq!(resolve_cached_trailers(&cache, unpack).unwrap(), yt_dlp);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }
}
