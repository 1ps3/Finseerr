//! Library playback stays on the authenticated Jellyfin callback. External
//! services receive only public film metadata, never a private client.
use super::*;
use std::{collections::VecDeque, sync::Mutex};

type Ranked = ((u8, u64), Trailer);

// Only validated local files are reusable. Do not retain signed URLs,
// headers, credentials, or raw extractor output in this process cache.
struct Entry {
    tmdb: u64,
    opening: Day,
    site: Site,
    key: String,
    result: Ranked,
}
static FILES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

pub(super) struct Retry {
    film: Film,
    opening: Day,
    region: String,
    reel: bool,
    blocked: Arc<AtomicBool>,
    skip_apple: bool,
}

impl Retry {
    pub(super) fn resolve(
        &self,
        cancel: &AtomicBool,
        diagnostics: &Diagnostics,
    ) -> Option<Trailer> {
        let screen = Screening {
            verification_required: self.blocked.clone(),
            region: &self.region,
            opening: self.opening,
            until: self.film.release,
            deadline: Instant::now() + Duration::from_secs(45),
            cancel,
        };
        // A single fresh attempt, without cached results or the failed
        // private stream. If it fails Queue::next resumes the normal queue.
        public(
            &screen,
            &self.film,
            self.reel,
            diagnostics,
            true,
            self.skip_apple,
        )
        .map(|(_, video)| video)
    }
}

pub(super) fn resolve(
    sources: &Sources,
    screen: &Screening<'_>,
    film: &Film,
    reel: bool,
) -> Option<Ranked> {
    let local = sources
        .servers
        .iter()
        .take_while(|_| !screen.stopped())
        .find_map(|server| server.local_trailer(film.tmdb, &film.title));
    let (rank, mut video) = if let Some(stream) = local {
        (
            (3, 0),
            Trailer::new(film.title.clone(), Media::Jellyfin(stream)),
        )
    } else {
        public(screen, film, reel, &sources.diagnostics, false, false)?
    };
    let skip_apple = matches!(&video.media, Media::Public { url, .. } if reqwest::Url::parse(url).ok().is_some_and(|u| u.host_str().is_some_and(|h| h.ends_with(".apple.com"))));
    video.retry = Some(Arc::new(Retry {
        film: film.clone(),
        opening: screen.opening,
        region: screen.region.to_owned(),
        blocked: screen.verification_required.clone(),
        reel,
        skip_apple,
    }));
    Some((rank, video))
}

fn public(
    screen: &Screening<'_>,
    film: &Film,
    reel: bool,
    diagnostics: &Diagnostics,
    fresh: bool,
    skip_apple: bool,
) -> Option<Ranked> {
    let helper = std::cell::LazyCell::new(helper::installed);
    let attempt = |cut: &Cut| {
        if screen.stopped() {
            return None;
        }
        if !fresh
            && let Ok(cache) = FILES.lock()
            && let Some(entry) = cache.iter().rev().find(|e| {
                e.tmdb == film.tmdb
                    && e.opening == screen.opening
                    && e.site == cut.site
                    && e.key == cut.key
                    && (!reel || e.result.0.0 >= 2)
                    && helper::cached(&e.result.1.media)
            })
        {
            return Some(entry.result.clone());
        }
        if cut.site == Site::Youtube && screen.verification_required.load(Ordering::Acquire) {
            return None;
        }
        let result = helper::download(helper.as_ref()?, cut, film, screen, diagnostics)?;
        if reel && result.0.0 < 2 {
            return None;
        }
        if matches!(result.1.media, Media::Files { .. })
            && let Ok(mut cache) = FILES.lock()
        {
            while cache.len() >= 128 {
                cache.pop_front();
            }
            cache.push_back(Entry {
                tmdb: film.tmdb,
                opening: screen.opening,
                site: cut.site,
                key: cut.key.clone(),
                result: result.clone(),
            });
        }
        Some(result)
    };
    if let Some(video) = film
        .cuts
        .iter()
        .filter(|c| c.site == Site::Vimeo)
        .find_map(attempt)
    {
        return Some(video);
    }
    if !skip_apple
        && !screen.stopped()
        && let Some(video) = apple::resolve(screen, film, diagnostics)
    {
        return Some(((3, 0), video));
    }
    let mut youtube = film
        .cuts
        .iter()
        .filter(|c| c.site == Site::Youtube)
        .peekable();
    if youtube.peek().is_some() {
        return youtube.find_map(attempt);
    }
    // Search only for missing catalogue links. At most one search result
    // is extracted, never a cascade after a failed download.
    if screen.stopped() || screen.verification_required.load(Ordering::Acquire) {
        return None;
    }
    let found = helper::search(helper.as_ref()?, film, screen, diagnostics)?;
    search_cuts(&found, film).first().and_then(attempt)
}
fn search_cuts(raw: &Value, film: &Film) -> Vec<Cut> {
    let mut seen: HashSet<_> = film
        .cuts
        .iter()
        .filter(|cut| cut.site == Site::Youtube)
        .map(|c| c.key.as_str())
        .collect();
    let mut hits = Vec::new();
    for e in raw["entries"].as_array().into_iter().flatten() {
        let Some(key) = e["id"].as_str() else {
            continue;
        };
        let title = e["title"].as_str().unwrap_or("");
        if !selection::valid_key(key)
            || !seen.insert(key)
            || selection::unwanted(title, e["description"].as_str().unwrap_or(""))
            || e["duration"]
                .as_f64()
                .is_some_and(|d| !(28.0..=330.0).contains(&d))
        {
            continue;
        }
        let low = title.to_lowercase();
        let score = 100 * u16::from(low.contains(&film.title.to_lowercase()))
            + 40 * u16::from(low.contains("trailer"))
            + 40 * u16::from(low.contains("official trailer"))
            + 25 * u16::from(low.contains(&film.release.year.to_string()));
        hits.push((
            selection::channel(e),
            score,
            Cut {
                site: Site::Youtube,
                key: key.into(),
                name: title.into(),
                advertised_height: 0,
            },
        ));
    }
    hits.sort_by_key(|(tier, score, _)| Reverse((*tier, *score)));
    hits.into_iter().map(|(_, _, cut)| cut).collect()
}

#[test]
fn search_excludes_tried_and_signed_cuts_and_prefers_studios() {
    let film = Film {
        tmdb: 1,
        release: Day::parse("2001-01-02").unwrap(),
        title: "Test".into(),
        cuts: vec![Cut {
            site: Site::Youtube,
            key: "00000000000".into(),
            name: "Trailer".into(),
            advertised_height: 0,
        }],
    };
    let hits = search_cuts(
        &serde_json::json!({"entries":[
        {"id":"00000000000","title":"Test official trailer"},
        {"id":"11111111111","title":"Test official trailer ASL"},
        {"id":"22222222222","title":"Test official trailer","channel":"Movieclips"},
        {"id":"33333333333","title":"Test Trailer","channel":"Universal Pictures"}]}),
        &film,
    );
    assert_eq!(
        hits.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
        ["33333333333", "22222222222"]
    );
}

#[test]
fn retry_after_a_challenge_never_reuses_the_expired_stream() {
    let opening = Day::parse("2001-01-02").unwrap();
    let blocked = Arc::new(AtomicBool::new(false));
    let mut failed = Trailer::new(
        "Expired".into(),
        Media::Public {
            url: "https://play-edge.itunes.apple.com/expired.m3u8".into(),
            audio: None,
            headers: vec![],
        },
    );
    failed.retry = Some(Arc::new(Retry {
        film: Film {
            tmdb: 42,
            title: "Film".into(),
            release: opening,
            cuts: vec![],
        },
        opening,
        region: "AU".into(),
        reel: true,
        blocked: blocked.clone(),
        skip_apple: true,
    }));
    // The prefetch encountered a sign-in challenge after the first trailer started.
    blocked.store(true, Ordering::Release);
    let mut queue = Queue::fixture([Ok(Trailer::fixture("Next"))]);
    queue.retry(failed, Arc::default(), Diagnostics::default());
    assert!(matches!(queue.wait(), Next::Play(video, false) if video.title == "Next"));
}
