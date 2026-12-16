//! Port of the supplied resolver. No credentials, downloaded media or persistent URL store.
use super::*;
use std::{collections::VecDeque, path::Path, sync::Mutex};

type Ranked = ((u8, u64), Trailer);
struct Entry {
    title: String,
    release: Day,
    opening: Day,
    at: Instant,
    result: Ranked,
}
static LINKS: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

// A successful metadata request can still return a forbidden media URL.
// Reject it while we can still try the alternate uploads for this film.
fn available(
    client: &reqwest::blocking::Client,
    video: &Trailer,
    screening: &Screening<'_>,
) -> bool {
    use std::io::Read;
    std::iter::once(&video.url)
        .chain(video.audio.iter())
        .all(|url| {
            if screening.stopped() {
                return false;
            }
            let mut request = client.get(url).header("Range", "bytes=0-1023");
            if let Some(agent) = &video.user_agent {
                request = request.header("User-Agent", agent);
            }
            request.send().is_ok_and(|mut response| {
                response.status().is_success() && response.read_exact(&mut [0; 32]).is_ok()
            })
        })
}

pub(crate) fn invalidate(title: &str) {
    if let Ok(mut cache) = LINKS.lock() {
        cache.retain(|e| e.title != title);
    }
}
fn search_cuts(raw: &Value, film: &Film) -> Vec<Cut> {
    let mut seen: HashSet<_> = film.cuts.iter().map(|c| c.key.as_str()).collect();
    let mut hits = Vec::new();
    for e in raw["entries"].as_array().into_iter().flatten().take(7) {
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
                key: key.into(),
                name: title.into(),
                advertised_height: 0,
            },
        ));
    }
    hits.sort_by_key(|(tier, score, _)| Reverse((*tier, *score)));
    hits.into_iter().map(|(_, _, cut)| cut).collect()
}

pub(super) fn resolve(path: &Path, screening: &Screening<'_>, film: &Film) -> Option<Ranked> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let cached = LINKS.lock().ok().and_then(|mut cache| {
        cache.retain(|e| e.at.elapsed() < Duration::from_secs(1800));
        cache
            .iter()
            .find(|e| {
                e.title == film.title && e.release == film.release && e.opening == screening.opening
            })
            .map(|hit| hit.result.clone())
    });
    if let Some(hit) = cached {
        if hit.1.local_path.as_ref().is_some_and(|p| p.is_file())
            || available(&client, &hit.1, screening)
        {
            return Some(hit);
        }
        invalidate(&film.title);
    }
    let cache_dir = helper::cache_dir();
    let mut best: Option<Ranked> = None;
    let mut probe = |cut: &Cut| {
        let Some((rank, mut video)) = helper::probe(path, &cut.key, screening)
            .and_then(|data| selection::resolve(&data, film, cut, screening.opening))
        else {
            return false;
        };
        if let Some(dir) = cache_dir.as_deref()
            && let Some(local) = helper::download(path, &cut.key, dir, screening)
        {
            video.local_path = Some(local);
        } else if !available(&client, &video, screening) {
            return false;
        }
        if best.as_ref().is_none_or(|(prev, _)| rank > *prev) {
            best = Some((rank, video))
        }
        rank.0 >= 2
    };
    if !film.cuts.iter().any(&mut probe)
        && !screening.stopped()
        && let Some(found) = helper::search(path, film, screening)
    {
        for cut in search_cuts(&found, film) {
            if screening.stopped() || probe(&cut) {
                break;
            }
        }
    }
    let result = best?;
    if let Ok(mut cache) = LINKS.lock() {
        while cache.len() >= 128 {
            cache.pop_front();
        }
        cache.push_back(Entry {
            title: film.title.clone(),
            release: film.release,
            opening: screening.opening,
            at: Instant::now(),
            result: result.clone(),
        });
    }
    Some(result)
}

#[test]
fn blocked_audio_rejects_the_cut_and_never_receives_credentials() {
    let body = serde_json::json!("x".repeat(128));
    let (url, worker) = crate::seerr::tests::mock(vec![
        (206, "", body.clone()),
        (403, "", body.clone()),
        (206, "", body),
    ]);
    let mut trailer = Trailer {
        title: "Test".into(),
        url: url.clone(),
        audio: Some(format!("{url}/audio")),
        user_agent: None,
        local_path: None,
    };
    let day = Day::parse("2001-01-02").unwrap();
    let job = Screening {
        verification_required: std::sync::atomic::AtomicBool::new(false),
        opening: day,
        until: day.offset(120),
        region: "AU",
        deadline: Instant::now() + Duration::from_secs(10),
        cancel: &AtomicBool::new(false),
    };
    let client = reqwest::blocking::Client::new();
    assert!(!available(&client, &trailer, &job));
    trailer.audio = None;
    assert!(available(&client, &trailer, &job));
    for (headers, _) in worker.join().unwrap() {
        let h = headers.to_lowercase();
        assert!(h.contains("range: bytes=0-1023"));
        assert!(!h.contains("authorization:") && !h.contains("cookie:"));
    }
}

#[test]
fn search_excludes_tried_and_signed_cuts_and_prefers_studios() {
    let film = Film {
        release: Day::parse("2001-01-02").unwrap(),
        title: "Test".into(),
        cuts: vec![Cut {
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
