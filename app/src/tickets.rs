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
pub(crate) use ui::{box_office_marquee, rip_overlay};

/// Visual choreography for the opening Cinema Mode ticket rip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TicketRipStyle {
    /// Stiff cardstock pivots open around the bottom notch in a crisp V-wedge
    /// with perforation-tooth micro-snaps, main-ticket recoil, and clean release.
    #[default]
    HingeTear,
    /// Top corner of the stub flexes and curls forward with a soft paper-crease
    /// highlight as it unzips down, then uncurls into a gentle fluttering drop.
    PeelAndCurl,
    /// Snappy two-handed opposing twist & downward shear with a crisp
    /// perforation-fleck burst and a springy hand-back settle on the main ticket.
    CounterSnap,
    /// Classic clean vertical zipper tear with a warm golden perforation glint,
    /// subtle main-ticket tug, and gentle organic release.
    ClassicGlint,
}

impl TicketRipStyle {
    pub(crate) const ALL: [Self; 4] = [
        Self::HingeTear,
        Self::PeelAndCurl,
        Self::CounterSnap,
        Self::ClassicGlint,
    ];

    pub(crate) const fn from_roll(sample: u128) -> Self {
        Self::ALL[((sample >> 24) as usize) % Self::ALL.len()]
    }

    pub(crate) fn random() -> Self {
        Self::from_roll(uuid::Uuid::new_v4().as_u128())
    }
}

/// Per-frame physical pose for the opening ticket-rip animation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TicketRipPose {
    pub(crate) style: TicketRipStyle,
    pub(crate) elapsed: f32,
    pub(crate) card_opacity: f32,
    pub(crate) rip_progress: f32,
    pub(crate) tear_start: f32,
    pub(crate) tear_end: f32,
    pub(crate) fleck_boost: f32,
    pub(crate) show_spark: bool,
    pub(crate) main_dx: f32,
    pub(crate) main_dy: f32,
    pub(crate) main_rot_deg: f32,
    pub(crate) stub_dx: f32,
    pub(crate) stub_dy: f32,
    pub(crate) stub_rot_deg: f32,
    pub(crate) stub_curl_u: f32,
    pub(crate) stub_opacity: f32,
    pub(crate) done: bool,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Roll a random theatre auditorium / cinema number in `1..=12`.
pub(crate) const fn roll_cinema_number(sample: u128) -> u8 {
    ((sample % 12) as u8) + 1
}

/// Roll a random theatre seat `(row, number)` such as `('G', 12)`.
/// Golden screenings receive the VIP front-center seat `('A', 1)`.
pub(crate) const fn roll_seat(sample: u128, golden: bool) -> (char, u8) {
    if golden {
        return ('A', 1);
    }
    let row = (b'C' + ((sample >> 8) % 10) as u8) as char;
    let seat = (((sample >> 16) % 20) as u8) + 3;
    (row, seat)
}

pub(crate) fn format_seat(row: char, seat: u8) -> String {
    format!("{row}{seat}")
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum StampKind {
    Halloween,
    Holiday,
    NewYear,
    Valentine,
    LateShow,
    Matinee,
    Rewatch,
    Marathon,
}

impl StampKind {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Halloween => "HALLOWEEN",
            Self::Holiday => "HOLIDAY",
            Self::NewYear => "NEW YEAR",
            Self::Valentine => "VALENTINE",
            Self::LateShow => "LATE SHOW",
            Self::Matinee => "MATINEE",
            Self::Rewatch => "REWATCH",
            Self::Marathon => "MARATHON",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TicketStamp {
    pub(super) kind: StampKind,
    pub(super) label: &'static str,
    pub(super) color: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Ticket {
    account: String,
    key: String,
    title: String,
    quality: String,
    cinema: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    golden: bool,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    cinema_number: u8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    seat: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    stamp_seed: u64,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    rating: u8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    date: String,
    time: String,
    serial: usize,
    screening: usize,
}

impl Ticket {
    /// Auditorium / cinema number printed on the stub (`1..=12`).
    /// Legacy tickets without a persisted number derive a stable varied value.
    fn display_cinema_number(&self) -> u8 {
        if self.cinema_number > 0 {
            return self.cinema_number;
        }
        let mut h = (self.serial as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for b in self.key.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        h ^= h >> 30;
        ((h % 12) as u8) + 1
    }

    /// Seat code printed on the stub (e.g. `"G12"`, or `"A1"` for Golden screenings).
    /// Legacy tickets without a persisted seat derive a stable varied value.
    fn display_seat(&self) -> String {
        if !self.seat.is_empty() {
            return self.seat.clone();
        }
        if self.golden {
            return format_seat('A', 1);
        }
        let mut h =
            (self.serial as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x2545_f491_4f6c_dd1d;
        for b in self.key.bytes().chain(self.date.bytes()) {
            h = (h ^ u64::from(b)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        h ^= h >> 30;
        let sample = u128::from(h) | (u128::from(h.rotate_left(17)) << 16);
        let (row, num) = roll_seat(sample, false);
        format_seat(row, num)
    }

    /// Permanent seed controlling this ticket's stamp position, tilt, and ink fade.
    pub(super) fn effective_stamp_seed(&self) -> u64 {
        if self.stamp_seed != 0 {
            return self.stamp_seed;
        }
        let mut h =
            (self.serial as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xd1b5_4a32_d192_ed03;
        for b in self.key.bytes().chain(self.date.bytes()) {
            h = (h ^ u64::from(b)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        h ^= h >> 27;
        h.max(1)
    }

    /// Group heading like `"December 2026"` parsed from `self.date` (`"24 DEC 2026"`).
    pub(super) fn month_year(&self) -> String {
        let mut parts = self.date.split_whitespace();
        let _day = parts.next();
        let Some(mon) = parts.next() else {
            return "Other Screenings".into();
        };
        let Some(year) = parts.next() else {
            return "Other Screenings".into();
        };
        let full = match mon.to_ascii_uppercase().as_str() {
            "JAN" => "January",
            "FEB" => "February",
            "MAR" => "March",
            "APR" => "April",
            "MAY" => "May",
            "JUN" => "June",
            "JUL" => "July",
            "AUG" => "August",
            "SEP" => "September",
            "OCT" => "October",
            "NOV" => "November",
            "DEC" => "December",
            _ => return "Other Screenings".into(),
        };
        format!("{full} {year}")
    }

    /// Seasonal holiday edition stamp based on the date the ticket was earned:
    /// Halloween (all Oct), Holiday (all Dec), New Year (2 weeks: Jan 1–14),
    /// and Valentine (Valentine's week: Feb 8–14).
    pub(super) fn holiday_stamp(&self) -> Option<TicketStamp> {
        let mut parts = self.date.split_whitespace();
        let day: u8 = parts.next()?.parse().ok()?;
        let mon = parts.next()?;
        match mon.to_ascii_uppercase().as_str() {
            "OCT" => Some(TicketStamp {
                kind: StampKind::Halloween,
                label: StampKind::Halloween.label(),
                color: 0xff8a3d,
            }),
            "DEC" => Some(TicketStamp {
                kind: StampKind::Holiday,
                label: StampKind::Holiday.label(),
                color: 0x8ecaff,
            }),
            "JAN" if (1..=14).contains(&day) => Some(TicketStamp {
                kind: StampKind::NewYear,
                label: StampKind::NewYear.label(),
                color: 0xffe082,
            }),
            "FEB" if (8..=14).contains(&day) => Some(TicketStamp {
                kind: StampKind::Valentine,
                label: StampKind::Valentine.label(),
                color: 0xf472b6,
            }),
            _ => None,
        }
    }

    /// Time-of-day screening stamp parsed from `self.time` (e.g. `"11:30 PM"`, `"1:15 PM"`).
    pub(super) fn time_stamp(&self) -> Option<TicketStamp> {
        let mut parts = self.time.split_whitespace();
        let hm = parts.next()?;
        let period = parts.next()?.to_ascii_uppercase();
        let hour12: u8 = hm.split(':').next()?.parse().ok()?;
        if !(1..=12).contains(&hour12) {
            return None;
        }
        let hour24 = match period.as_str() {
            "AM" => hour12 % 12,
            "PM" => (hour12 % 12) + 12,
            _ => return None,
        };
        if !(4..23).contains(&hour24) {
            Some(TicketStamp {
                kind: StampKind::LateShow,
                label: StampKind::LateShow.label(),
                color: 0xa5b4fc,
            })
        } else if (6..14).contains(&hour24) {
            Some(TicketStamp {
                kind: StampKind::Matinee,
                label: StampKind::Matinee.label(),
                color: 0xfbbf24,
            })
        } else {
            None
        }
    }

    /// All earned vintage rubber stamps for this stub in display priority order.
    pub(super) fn stamps(&self, same_day_count: usize) -> Vec<TicketStamp> {
        let mut out = Vec::new();
        if let Some(h) = self.holiday_stamp() {
            out.push(h);
        }
        if same_day_count >= 2 {
            out.push(TicketStamp {
                kind: StampKind::Marathon,
                label: StampKind::Marathon.label(),
                color: 0xfb7185,
            });
        }
        if self.screening >= 2 {
            out.push(TicketStamp {
                kind: StampKind::Rewatch,
                label: StampKind::Rewatch.label(),
                color: 0x5eead4,
            });
        }
        if let Some(t) = self.time_stamp() {
            out.push(t);
        }
        out
    }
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    golden: bool,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    cinema_number: u8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    seat: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    stamp_seed: u64,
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
    art_revision: u64,
    started_stamp: (String, String),
    previous: Option<(Instant, u64)>,
    checkpoint: Instant,
    dirty: bool,
}

#[derive(Clone)]
pub(crate) struct RipPreview {
    ticket: Ticket,
    art: Option<artwork::Artwork>,
    art_revision: u64,
    sparkle_epoch: Instant,
}

impl Screening {
    fn advance(
        &mut self,
        at: Instant,
        position: f64,
        duration: f64,
        paused: bool,
        speed: f64,
    ) -> bool {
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
        let Some((last, start)) = self.previous else {
            self.previous = Some((at, end));
            return false;
        };
        if end == start {
            if at < last || at.saturating_duration_since(last) > Duration::from_secs(3) {
                self.previous = Some((at, end));
            }
            return false;
        }
        self.previous = Some((at, end));
        let elapsed = at.saturating_duration_since(last);
        let rate = if speed.is_finite() {
            speed.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let max_delta = ((elapsed.as_millis() as f64) * rate).ceil() as u64 + 250;
        // A seek, a sleeping machine or a discontinuity in decoding starts a
        // new span. Allow for mpv delivering timestamps in bursts and playback speed.
        if end < start || elapsed > Duration::from_secs(3) || end - start > max_delta {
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
    Golden,
    Standard,
}

struct InspectState {
    serial: usize,
    flipped: bool,
    same_day_count: usize,
    note_input: Entity<HikTextInput>,
    flip_focus: FocusHandle,
    close_focus: FocusHandle,
    star_focus: [FocusHandle; 5],
}

// The same ticket can be on screen at three different sizes at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PlateView {
    Sidebar,
    Book,
    Detail,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PlateKey {
    serial: usize,
    view: PlateView,
    stamps_mask: u8,
    has_file: bool,
}

#[derive(Default)]
struct PlateCache {
    images: std::collections::HashMap<PlateKey, Arc<gpui::RenderImage>>,
    in_flight: std::collections::HashSet<PlateKey>,
}

/// Bounded entrance glint duration when a golden ticket is awarded or inspected.
const GOLDEN_GLINT_DURATION: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GoldenShimmer {
    /// Settled static golden sparkles: 0 redraws/sec while idle.
    Idle,
    /// Continuous shimmer while actively hovered.
    Hovered,
    /// Bounded celebratory glint that automatically settles to `Idle` at `until`.
    GlintUntil(Instant),
}

impl GoldenShimmer {
    pub(super) fn is_active(self, now: Instant) -> bool {
        match self {
            Self::Idle => false,
            Self::Hovered => true,
            Self::GlintUntil(until) => now < until,
        }
    }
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
    sparkle_epoch: Instant,
    glint_until: Option<Instant>,
    sidebar_hovered: bool,
    detail_hovered: bool,
    inspect: Option<InspectState>,
    plates: Rc<std::cell::RefCell<PlateCache>>,
    hovered_serial: Option<usize>,
    hover_motion: std::collections::HashMap<usize, CardTiltMotion>,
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
            sparkle_epoch: Instant::now(),
            glint_until: None,
            sidebar_hovered: false,
            detail_hovered: false,
            inspect: None,
            plates: Rc::default(),
            hovered_serial: None,
            hover_motion: Default::default(),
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
                    ("golden", "Golden"),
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
                "golden" => TicketFilter::Golden,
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
            progress.golden = false;
            let roll = uuid::Uuid::new_v4().as_u128();
            progress.cinema_number = roll_cinema_number(roll);
            let (row, num) = roll_seat(roll, false);
            progress.seat = format_seat(row, num);
            progress.stamp_seed = ((roll >> 64) as u64).max(1);
        } else {
            if progress.cinema_number == 0 {
                progress.cinema_number = roll_cinema_number(uuid::Uuid::new_v4().as_u128());
            }
            if progress.seat.is_empty() {
                let (row, num) = roll_seat(uuid::Uuid::new_v4().as_u128(), progress.golden);
                progress.seat = format_seat(row, num);
            }
            if progress.stamp_seed == 0 {
                progress.stamp_seed = ((uuid::Uuid::new_v4().as_u128() >> 64) as u64).max(1);
            }
        }
        let has_art = art.is_some();
        self.active = Some(Screening {
            progress,
            title: movie.title.clone(),
            quality: short_quality(&quality),
            art,
            art_revision: u64::from(has_art),
            started_stamp: local_stamp(),
            previous: None,
            checkpoint: Instant::now(),
            dirty: false,
        });
    }
    pub(crate) fn rip_preview(
        &self,
        fallback_title: &str,
        cinema_number: u8,
        seat: &str,
        golden: bool,
    ) -> RipPreview {
        let serial = self.ledger.issued.len() + 1;
        if let Some(s) = &self.active {
            let screening = 1 + self
                .ledger
                .issued
                .iter()
                .filter(|t| t.account == s.progress.account && t.key == s.progress.key)
                .count();
            let num = if s.progress.cinema_number > 0 {
                s.progress.cinema_number
            } else {
                cinema_number
            };
            let is_golden = s.progress.golden || golden;
            let seat_code = if is_golden {
                format_seat('A', 1)
            } else if !s.progress.seat.is_empty() {
                s.progress.seat.clone()
            } else if !seat.is_empty() {
                seat.to_owned()
            } else {
                format_seat('G', 12)
            };
            return RipPreview {
                ticket: Ticket {
                    account: s.progress.account.clone(),
                    key: s.progress.key.clone(),
                    title: s.title.clone(),
                    quality: s.quality.clone(),
                    cinema: true,
                    golden: is_golden,
                    cinema_number: num,
                    seat: seat_code,
                    stamp_seed: s.progress.stamp_seed,
                    rating: 0,
                    note: String::new(),
                    date: s.started_stamp.0.clone(),
                    time: s.started_stamp.1.clone(),
                    serial,
                    screening,
                },
                art: s.art.clone(),
                art_revision: s.art_revision,
                sparkle_epoch: self.sparkle_epoch,
            };
        }
        let (date, time) = local_stamp();
        let title = if fallback_title.trim().is_empty() {
            "Feature Presentation".to_owned()
        } else {
            fallback_title.to_owned()
        };
        let seat_code = if golden {
            format_seat('A', 1)
        } else if !seat.is_empty() {
            seat.to_owned()
        } else {
            format_seat('G', 12)
        };
        RipPreview {
            ticket: Ticket {
                account: String::new(),
                key: String::new(),
                title,
                quality: "Original".into(),
                cinema: true,
                golden,
                cinema_number,
                seat: seat_code,
                stamp_seed: 0,
                rating: 0,
                note: String::new(),
                date,
                time,
                serial,
                screening: 1,
            },
            art: None,
            art_revision: 0,
            sparkle_epoch: self.sparkle_epoch,
        }
    }
    pub(crate) fn set_cinema_seat(&mut self, number: u8, seat: String) {
        if let Some(s) = self.active.as_mut().filter(|s| !s.progress.awarded) {
            if number > 0 {
                s.progress.cinema_number = number;
            }
            if !s.progress.golden && !seat.is_empty() {
                s.progress.seat = seat;
            }
        }
    }
    pub(crate) fn mark_golden(&mut self) {
        if let Some(s) = self.active.as_mut().filter(|s| !s.progress.awarded) {
            s.progress.golden = true;
            s.progress.seat = format_seat('A', 1);
        }
    }
    pub(crate) fn supply_poster(&mut self, art: artwork::Artwork) {
        if let Some(s) = self.active.as_mut().filter(|s| !s.progress.awarded) {
            s.art = Some(art);
            s.art_revision = s.art_revision.wrapping_add(1);
        }
    }
    pub(crate) fn sample(
        &mut self,
        position: f64,
        duration: f64,
        paused: bool,
        speed: f64,
    ) -> bool {
        self.sample_at(Instant::now(), position, duration, paused, speed)
    }
    fn sample_at(
        &mut self,
        now: Instant,
        position: f64,
        duration: f64,
        paused: bool,
        speed: f64,
    ) -> bool {
        let Some(s) = self.active.as_mut() else {
            return false;
        };
        let awarded = s.advance(now, position, duration, paused, speed);
        let mut artwork = None;
        if awarded {
            let (date, time) = local_stamp();
            let screening = 1 + self
                .ledger
                .issued
                .iter()
                .filter(|t| t.account == s.progress.account && t.key == s.progress.key)
                .count();
            let cinema_number = if s.progress.cinema_number > 0 {
                s.progress.cinema_number
            } else {
                roll_cinema_number(uuid::Uuid::new_v4().as_u128())
            };
            let seat = if s.progress.golden {
                format_seat('A', 1)
            } else if !s.progress.seat.is_empty() {
                s.progress.seat.clone()
            } else {
                let (row, num) = roll_seat(uuid::Uuid::new_v4().as_u128(), false);
                format_seat(row, num)
            };
            let stamp_seed = if s.progress.stamp_seed != 0 {
                s.progress.stamp_seed
            } else {
                ((uuid::Uuid::new_v4().as_u128() >> 64) as u64).max(1)
            };
            let ticket = Ticket {
                account: s.progress.account.clone(),
                key: s.progress.key.clone(),
                title: s.title.clone(),
                cinema: s.progress.cinema,
                golden: s.progress.golden,
                cinema_number,
                seat,
                stamp_seed,
                rating: 0,
                note: String::new(),
                serial: self.ledger.issued.len() + 1,
                screening,
                quality: s.quality.clone(),
                date,
                time,
            };
            if ticket.golden {
                self.glint_until = Some(now + GOLDEN_GLINT_DURATION);
            }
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

    pub(super) fn set_annotation(
        &mut self,
        serial: usize,
        rating: Option<u8>,
        note: Option<String>,
    ) {
        let Some(ticket) = self.ledger.issued.iter_mut().find(|t| t.serial == serial) else {
            return;
        };
        let mut changed = false;
        if let Some(r) = rating {
            let clamped = r.min(5);
            if ticket.rating != clamped {
                ticket.rating = clamped;
                changed = true;
            }
        }
        if let Some(n) = note {
            let clean: String = n
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(140)
                .collect();
            if ticket.note != clean {
                ticket.note = clean;
                changed = true;
            }
        }
        if changed {
            self.persist_ledger_only();
        }
    }

    fn persist_ledger_only(&mut self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let ledger = self.ledger.clone();
        let prior = self.writer.take();
        let failed = self.failed.clone();
        let job = thread::Builder::new()
            .name("ticket-note-save".into())
            .spawn(move || {
                if let Some(old) = prior
                    && old.join().is_err()
                {
                    failed.store(true, Ordering::Release);
                }
                if save_ledger(&dir, &ledger).is_err() {
                    failed.store(true, Ordering::Release);
                }
            });
        match job {
            Ok(handle) => self.writer = Some(handle),
            Err(_) => self.failed.store(true, Ordering::Release),
        }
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
