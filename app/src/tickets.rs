//! The local Ticket Book is scoped to the connected Jellyfin accounts.
//! Playback positions are sampled by the existing feature loop. Trailers never
//! enter this module. There are no polling tasks or server writes.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
    time::Instant,
};
mod plate;
mod ui;

#[derive(Clone, Serialize, Deserialize)]
struct Ticket {
    account: String,
    key: String,
    title: String,
    quality: String,
    cinema: bool,
    date: String,
    time: String,
    serial: usize,
    screening: usize,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Ledger {
    issued: Vec<Ticket>,
    pending: Vec<Coverage>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Coverage {
    account: String,
    key: String,
    cinema: bool,
    // Integer milliseconds, sorted and disjoint. Never count a replayed
    // portion twice or count time spent waiting in the player.
    ranges: Vec<(u64, u64)>,
    awarded: bool,
}
impl Coverage {
    fn record(&mut self, mut start: u64, mut end: u64, duration: u64) -> bool {
        if self.awarded || duration == 0 || end <= start || end > duration {
            return false;
        }
        let i = self.ranges.partition_point(|&(_, b)| b < start);
        let mut j = i;
        while let Some(&(a, b)) = self.ranges.get(j) {
            if a > end {
                break;
            }
            start = start.min(a);
            end = end.max(b);
            j += 1;
        }
        if j == i + 1 {
            self.ranges[i] = (start, end);
        } else {
            self.ranges.splice(i..j, [(start, end)]);
        }
        let seen: u64 = self
            .ranges
            .iter()
            .map(|&(a, b)| b.min(duration).saturating_sub(a))
            .sum();
        if seen >= duration - duration / 10 {
            self.awarded = true;
            self.ranges.clear();
            return true;
        }
        false
    }
}

struct Screening {
    progress: Coverage,
    title: String,
    quality: String,
    art: Option<artwork::Artwork>,
    previous: Option<(Instant, u64)>,
    checkpoint: Instant,
    dirty: bool,
}

impl Screening {
    fn advance(&mut self, at: Instant, position: f64, duration: f64, paused: bool) -> bool {
        if self.progress.awarded {
            return false;
        }
        if paused
            || !position.is_finite()
            || !duration.is_finite()
            || position < 0.
            || duration <= 0.
            || position > duration
        {
            self.previous = None;
            return false;
        }
        let end = (position * 1000.).round() as u64;
        let Some((last, start)) = self.previous.replace((at, end)) else {
            return false;
        };
        let elapsed = at.saturating_duration_since(last);
        // A seek, a sleeping machine or a discontinuity in decoding starts a
        // new span. Allow for mpv delivering timestamps in bursts.
        if end <= start
            || elapsed > Duration::from_secs(3)
            || end - start > elapsed.as_millis() as u64 + 250
        {
            return false;
        }
        self.dirty = true;
        self.progress
            .record(start, end, (duration * 1000.).round() as u64)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TicketFilter {
    #[default]
    All,
    Cinema,
    Standard,
}

pub(crate) struct Book {
    ledger: Ledger,
    active: Option<Screening>,
    dir: Option<PathBuf>,
    writer: Option<JoinHandle<()>>,
    failed: Arc<AtomicBool>,
    expanded: std::collections::HashSet<(String, String)>,
    filter: TicketFilter,
    query: String,
    edition_control: Option<Entity<HikSegmentedControl>>,
    search_control: Option<Entity<HikSearch>>,
    canvas_width: f32,
}

fn profile() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    #[cfg(not(windows))]
    let root = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
    Some(root.join(ID.product).join("tickets"))
}

fn read_copy(path: &Path) -> io::Result<Ledger> {
    match fs::read(path) {
        Ok(bytes) => {
            let book: Ledger = serde_json::from_slice(&bytes)?;
            if book
                .issued
                .iter()
                .enumerate()
                .any(|(i, t)| t.serial != i + 1)
                || book.pending.iter().any(|p| {
                    p.ranges.iter().any(|&(a, b)| a >= b)
                        || p.ranges.windows(2).any(|s| s[0].1 >= s[1].0)
                })
            {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            Ok(book)
        }
        Err(e) => Err(e),
    }
}
fn read_ledger(dir: &Path) -> io::Result<Ledger> {
    match read_copy(&dir.join("book-v1.json")) {
        Ok(book) => Ok(book),
        Err(primary) => match read_copy(&dir.join("book-v1.backup")) {
            Ok(book) => Ok(book),
            Err(backup)
                if primary.kind() == io::ErrorKind::NotFound
                    && backup.kind() == io::ErrorKind::NotFound =>
            {
                Ok(Ledger::default())
            }
            Err(_) => Err(primary),
        },
    }
}

fn save_ledger(dir: &Path, book: &Ledger) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    // Commit the primary first. A failed mirror write must never replace the
    // last good backup with a truncated file.
    for name in ["book-v1.json", "book-v1.backup"] {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), book)?;
        file.as_file().sync_all()?;
        file.persist(dir.join(name))?;
    }
    Ok(())
}
impl Book {
    pub(crate) fn new() -> Self {
        Self::open(profile())
    }
    fn open(mut dir: Option<PathBuf>) -> Self {
        let result = dir.as_deref().map(read_ledger).transpose();
        let failed = result.is_err() || (dir.is_none() && !cfg!(test));
        if failed {
            dir = None;
        } // Never overwrite an unreadable collection.
        Self {
            ledger: result.ok().flatten().unwrap_or_default(),
            dir,
            active: None,
            writer: None,
            failed: Arc::new(AtomicBool::new(failed)),
            expanded: Default::default(),
            filter: TicketFilter::All,
            query: String::new(),
            edition_control: None,
            search_control: None,
            canvas_width: 820.,
        }
    }
    pub(crate) fn init_controls(&mut self, window: &mut Window, cx: &mut Context<Session>) {
        let edition = cx.new(|cx| {
            HikSegmentedControl::new(
                "ticket-edition-filter",
                "Ticket edition",
                [
                    ("all", "All"),
                    ("cinema", "Cinema Edition"),
                    ("standard", "Standard"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("ticket-filter-{id}").into(),
                    width: None,
                })
                .collect(),
                "all",
                cx,
            )
            .role(SegmentedRole::ValueSelection)
        });
        cx.subscribe(&edition, |v, _, e: &SegmentedChanged, cx| {
            v.tickets.filter = match e.id.as_ref() {
                "cinema" => TicketFilter::Cinema,
                "standard" => TicketFilter::Standard,
                _ => TicketFilter::All,
            };
            cx.notify();
        })
        .detach();
        let search = cx.new(|cx| {
            HikSearch::new(
                "ticket-search",
                "Filter ticket stubs",
                "",
                "Filter stubs…",
                cx,
            )
        });
        cx.subscribe_in(&search, window, |v, input, _: &TextInputChanged, _, cx| {
            v.tickets.query = input.read(cx).text().trim().to_lowercase();
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&search, window, |v, input, _: &SearchSubmitted, _, cx| {
            v.tickets.query = input.read(cx).text().trim().to_lowercase();
            cx.notify();
        })
        .detach();
        self.edition_control = Some(edition);
        self.search_control = Some(search);
    }
    pub(crate) fn begin(
        &mut self,
        server: &Server,
        movie: &Movie,
        cinema: bool,
        quality: String,
        art: Option<artwork::Artwork>,
    ) {
        self.start(&server.id, movie, cinema, quality, art);
    }
    fn start(
        &mut self,
        account: &str,
        movie: &Movie,
        cinema: bool,
        quality: String,
        art: Option<artwork::Artwork>,
    ) {
        self.stop();
        if movie.series {
            return;
        }
        let mut progress = self
            .ledger
            .pending
            .iter()
            .find(|p| p.account == account && p.key == movie.key)
            .cloned()
            .unwrap_or_default();
        if progress.awarded && movie.resume <= 0. {
            progress = Coverage::default();
        }
        progress.account = account.into();
        progress.key = movie.key.clone();
        if movie.resume <= 0. || progress.ranges.is_empty() {
            progress.cinema = cinema;
        }
        self.active = Some(Screening {
            progress,
            title: movie.title.clone(),
            quality: short_quality(&quality),
            art,
            previous: None,
            checkpoint: Instant::now(),
            dirty: false,
        });
    }
    pub(crate) fn supply_poster(&mut self, art: artwork::Artwork) {
        if let Some(s) = self.active.as_mut().filter(|s| !s.progress.awarded) {
            s.art = Some(art);
        }
    }
    pub(crate) fn sample(&mut self, position: f64, duration: f64, paused: bool) -> bool {
        self.sample_at(Instant::now(), position, duration, paused)
    }
    fn sample_at(&mut self, now: Instant, position: f64, duration: f64, paused: bool) -> bool {
        let Some(s) = self.active.as_mut() else {
            return false;
        };
        let awarded = s.advance(now, position, duration, paused);
        let mut artwork = None;
        if awarded {
            let (date, time) = local_stamp();
            let screening = 1 + self
                .ledger
                .issued
                .iter()
                .filter(|t| t.account == s.progress.account && t.key == s.progress.key)
                .count();
            let ticket = Ticket {
                account: s.progress.account.clone(),
                key: s.progress.key.clone(),
                title: s.title.clone(),
                cinema: s.progress.cinema,
                serial: self.ledger.issued.len() + 1,
                screening,
                quality: s.quality.clone(),
                date,
                time,
            };
            artwork = Some((ticket.serial, ticket.cinema, s.art.take()));
            self.ledger.issued.push(ticket);
        }
        if s.dirty
            && (awarded || now.saturating_duration_since(s.checkpoint) >= Duration::from_secs(30))
        {
            s.checkpoint = now;
            self.save(artwork);
        }
        awarded
    }

    pub(crate) fn finish_writes(&mut self) -> Option<JoinHandle<()>> {
        self.stop();
        self.writer.take()
    }

    pub(crate) fn stop(&mut self) {
        if self.active.as_ref().is_some_and(|s| s.dirty) {
            self.save(None);
        }
        self.active = None;
    }

    // Serialize checkpoints and plate generation without doing I/O or image
    // processing on the GPUI thread. No worker exists between checkpoints.
    fn save(&mut self, art: Option<(usize, bool, Option<artwork::Artwork>)>) {
        let Some(s) = &mut self.active else {
            return;
        };
        let item = &s.progress;
        self.ledger
            .pending
            .retain(|p| p.account != item.account || p.key != item.key);
        self.ledger.pending.push(item.clone());
        s.dirty = false;
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let ledger = self.ledger.clone();
        let prior = self.writer.take();
        let failed = self.failed.clone();
        let job = thread::Builder::new()
            .name("ticket-save".into())
            .spawn(move || {
                if let Some(old) = prior
                    && old.join().is_err()
                {
                    failed.store(true, Ordering::Release);
                }
                if save_ledger(&dir, &ledger).is_err() {
                    failed.store(true, Ordering::Release);
                    return;
                }
                if !cfg!(test)
                    && let Some((serial, cinema, source)) = art
                    && plate::save(&dir, serial, cinema, source.as_ref()).is_err()
                {
                    failed.store(true, Ordering::Release);
                }
            });
        match job {
            Ok(handle) => self.writer = Some(handle),
            Err(_) => self.failed.store(true, Ordering::Release),
        }
    }
}
impl Drop for Book {
    fn drop(&mut self) {
        if let Some(job) = self.finish_writes() {
            let _ = job.join();
        }
    }
}

fn short_quality(quality: &str) -> String {
    let lower = quality.to_ascii_lowercase();
    for (pattern, label) in [
        ("4320p", "8K UHD"),
        ("2160p", "4K UHD"),
        ("4k", "4K UHD"),
        ("1080p", "1080p"),
        ("720p", "720p"),
        ("576p", "576p"),
        ("480p", "480p"),
    ] {
        if lower.contains(pattern) {
            return label.into();
        }
    }
    "Original".into()
}

fn local_parts() -> Option<(i32, i32, i32, i32, i32)> {
    #[cfg(windows)]
    let (year, month, day, hour, minute) = {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(time: *mut windows_sys::Win32::Foundation::SYSTEMTIME);
        }
        let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
        // SAFETY: GetLocalTime fills the supplied SYSTEMTIME synchronously.
        unsafe {
            GetLocalTime(&mut t);
        }
        (
            i32::from(t.wYear),
            i32::from(t.wMonth),
            i32::from(t.wDay),
            i32::from(t.wHour),
            i32::from(t.wMinute),
        )
    };
    #[cfg(unix)]
    let (year, month, day, hour, minute) = {
        use std::time::{SystemTime, UNIX_EPOCH};
        // macOS and 64-bit Unix use time_t = i64 and a POSIX tm prefix.
        #[repr(C)]
        #[derive(Default)]
        struct Calendar {
            sec: i32,
            min: i32,
            hour: i32,
            day: i32,
            month: i32,
            year: i32,
            weekday: i32,
            yearday: i32,
            summer: i32,
            offset: i64,
            zone: *const std::ffi::c_char,
        }
        unsafe extern "C" {
            fn localtime_r(seconds: *const i64, result: *mut Calendar) -> *mut Calendar;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let mut t = Calendar::default();
        // SAFETY: both pointers remain valid for the duration of the call.
        if unsafe { localtime_r(&now, &mut t) }.is_null() {
            return None;
        }
        (t.year + 1900, t.month + 1, t.day, t.hour, t.min)
    };
    Some((year, month, day, hour, minute))
}
pub(crate) fn current_year() -> Option<i32> {
    local_parts().map(|p| p.0)
}

fn local_stamp() -> (String, String) {
    let Some((year, month, day, hour, minute)) = local_parts() else {
        return ("Date unknown".into(), String::new());
    };
    let name = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ][month as usize - 1];
    let hour12 = (hour + 11) % 12 + 1;
    let period = if hour < 12 { "AM" } else { "PM" };
    (
        format!("{day:02} {name} {year}"),
        format!("{hour12}:{minute:02} {period}"),
    )
}
#[cfg(test)]
mod tests;
