//! Read only public Apple TV search results and free trailer shelves.
//! Never follow a catalogue-provided origin or open a full movie asset.
use super::*;
use reqwest::{Url, blocking::Client, redirect::Policy};
use std::{io::Read, sync::OnceLock};

fn catalog_client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Some(client);
    }
    let built = Client::builder()
        .user_agent(concat!(
            "FinSeerr/",
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("CARGO_PKG_REPOSITORY"),
            ")"
        ))
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if let [from] = attempt.previous()
                && canonical_redirect(from, attempt.url())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .timeout(Duration::from_secs(8))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(8)
        .build()
        .ok()?;
    Some(CLIENT.get_or_init(|| built))
}

fn hls_client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Some(client);
    }
    let built = Client::builder()
        .user_agent(concat!(
            "FinSeerr/",
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("CARGO_PKG_REPOSITORY"),
            ")"
        ))
        .referer(false)
        .redirect(Policy::none())
        .no_gzip()
        .no_deflate()
        .timeout(Duration::from_secs(6))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(8)
        .build()
        .ok()?;
    Some(CLIENT.get_or_init(|| built))
}

fn fetch(client: &Client, url: Url, diagnostics: &Diagnostics) -> Option<String> {
    let response = client
        .get(url)
        .send()
        .inspect_err(|error| {
            if error.is_timeout() {
                diagnostics.record(Failure::Timeout);
            }
        })
        .ok()?;
    if response.status().as_u16() == 403 {
        diagnostics.record(Failure::Forbidden);
    }
    if !response.status().is_success() {
        return None;
    }
    let mut body = String::new();
    response.take(3 << 20).read_to_string(&mut body).ok()?;
    Some(body)
}

fn page(client: &Client, url: Url, diagnostics: &Diagnostics) -> Option<Value> {
    let html = fetch(client, url, diagnostics)?;
    let json = html
        .split_once("id=\"serialized-server-data\">")?
        .1
        .split_once("</script>")?
        .0;
    serde_json::from_str(json).ok()
}

fn shelves(page: &Value) -> impl Iterator<Item = &Value> {
    page["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["data"]["shelves"].as_array().into_iter().flatten())
}

fn matches_film(film: &Film, title: &str, released: i64) -> bool {
    // Apple represents release dates in Unix milliseconds. Allow ±1 year for
    // regional release skew across calendar year boundaries (e.g. Dec US / Jan AU).
    let jan1 = |year: i32| {
        let y = i64::from(year - 1);
        (365 * y + y / 4 - y / 100 + y / 400 - 719162) * 86_400_000
    };
    let year = film.release.year;
    selection::words(title) == selection::words(&film.title)
        && (jan1(year - 1)..jan1(year + 2)).contains(&released)
}

fn movie(page: &Value, film: &Film, region: &str) -> Option<Url> {
    shelves(page)
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find_map(|item| {
            let info = &item["segue"]["subactions"][0]["item"][0]["item"];
            let released = info["releaseDate"].as_i64()?;
            let url = Url::parse(info["url"].as_str()?).ok()?;
            (info["type"] == "Movie"
                && matches_film(film, info["title"].as_str()?, released)
                && url.origin().ascii_serialization() == "https://tv.apple.com"
                && url.username().is_empty()
                && url.password().is_none()
                && url.path().starts_with(&format!("/{region}/movie/"))
                && url.query().is_none()
                && url.fragment().is_none())
            .then_some(url)
        })
}

// Apple search often returns recommendations without the requested film.
// Look up only the public TMDB ID. P4947 is the TMDB movie ID, P9586 the
// Apple TV movie ID. Verify the claims independently of search ranking.
fn mapped_id(raw: &str, tmdb: u64) -> Option<String> {
    let reply: Value = serde_json::from_str(raw).ok()?;
    let content =
        reply["query"]["pages"][0]["revisions"][0]["slots"]["main"]["content"].as_str()?;
    let item: Value = serde_json::from_str(content).ok()?;
    let claim = |property: &str| {
        item["claims"][property]
            .as_array()?
            .iter()
            .filter(|statement| statement["rank"] != "deprecated")
            .find_map(|statement| statement["mainsnak"]["datavalue"]["value"].as_str())
    };
    if claim("P4947")? != tmdb.to_string() {
        return None;
    }
    let id = claim("P9586")?;
    let suffix = id.strip_prefix("umc.cmc.")?;
    ((22..=25).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then(|| id.to_owned())
}

fn movie_by_id_raw(client: &Client, tmdb: u64, diagnostics: &Diagnostics) -> Option<String> {
    let mut url = Url::parse("https://www.wikidata.org/w/api.php").ok()?;
    url.query_pairs_mut().extend_pairs([
        ("action", "query"),
        ("generator", "search"),
        (
            "gsrsearch",
            &format!("haswbstatement:P4947={tmdb} haswbstatement:P9586"),
        ),
        ("gsrlimit", "1"),
        ("prop", "revisions"),
        ("rvprop", "content"),
        ("rvslots", "main"),
        ("format", "json"),
        ("formatversion", "2"),
    ]);
    mapped_id(&fetch(client, url, diagnostics)?, tmdb)
}

// A slugless ID link redirects to the canonical Apple TV movie page.
// Allow exactly that redirect, retaining the storefront and movie ID.
fn canonical_redirect(from: &Url, to: &Url) -> bool {
    let Some((prefix, id)) = from.path().rsplit_once('/') else {
        return false;
    };
    from.origin().ascii_serialization() == "https://tv.apple.com"
        && from.origin() == to.origin()
        && prefix.ends_with("/movie")
        && id.starts_with("umc.cmc.")
        && to.path().starts_with(&format!("{prefix}/"))
        && to.path().ends_with(&format!("/{id}"))
        && to.username().is_empty()
        && to.password().is_none()
        && to.query().is_none()
        && to.fragment().is_none()
}

fn valid_hls_url(raw: &str) -> Option<String> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "https"
        && host.ends_with(".apple.com")
        && host.len() > ".apple.com".len()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && url.path().ends_with(".m3u8"))
    .then(|| url.into())
}

fn trailer(page: &Value, film: &Film, check_identity: bool) -> Option<String> {
    if let Some(url) = shelves(page)
        .filter(|s| {
            s["header"]["title"]
                .as_str()
                .is_some_and(|t| t.to_ascii_lowercase().contains("trailer"))
        })
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find_map(|item| {
            let name = item["title"].as_str()?;
            let playable = &item["playAction"]["contentDescriptor"]["items"][0]["playable"];
            if check_identity {
                let meta = &playable["canonicalMetadata"];
                if !matches_film(
                    film,
                    meta["movieTitle"].as_str()?,
                    meta["releaseDate"].as_i64()?,
                ) {
                    return None;
                }
            }
            let url = valid_hls_url(playable["assets"]["hlsUrl"].as_str()?)?;
            (item["type"] == "Preview"
                && playable["entitlementReason"] == "Free"
                && playable["isGeoRestricted"] != true
                && playable["isEmbargoed"] != true
                && !selection::unwanted(name, "")
                && !reel::reissue_cut(name, &film.title, film.release.year))
            .then_some(url)
        })
    {
        return Some(url);
    }
    // Apple TV+ originals sometimes expose the Trailers shelf via playPlaylistAction
    // while embedding the free preview HLS URL directly on the movie's hero item.
    shelves(page)
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find_map(|item| {
            let wide = item["videoUrl"]["wide"].as_str()?;
            if check_identity {
                let title = item["title"].as_str()?;
                let released = item["releaseDate"].as_i64()?;
                if !matches_film(film, title, released) {
                    return None;
                }
            }
            valid_hls_url(wide)
        })
}

fn resolve_storefront(
    client: &Client,
    screen: &Screening<'_>,
    film: &Film,
    region: &str,
    mapped: Option<&str>,
    diagnostics: &Diagnostics,
) -> Option<String> {
    let mut url = Url::parse(&format!("https://tv.apple.com/{region}/search")).ok()?;
    url.query_pairs_mut().append_pair("term", &film.title);
    let search = page(client, url, diagnostics).and_then(|data| movie(&data, film, region));
    let check_identity = search.is_none();
    let movie_url = match search {
        Some(url) => url,
        None if !screen.stopped() => {
            let id = mapped?;
            Url::parse(&format!("https://tv.apple.com/{region}/movie/{id}")).ok()?
        }
        None => return None,
    };
    if screen.stopped() {
        return None;
    }
    trailer(&page(client, movie_url, diagnostics)?, film, check_identity)
}

pub(super) fn resolve(
    screen: &Screening<'_>,
    film: &Film,
    diagnostics: &Diagnostics,
) -> Option<Trailer> {
    let region = match screen.region.to_ascii_lowercase().as_str() {
        "au" => "au",
        "nz" => "nz",
        "us" => "us",
        "gb" => "gb",
        "ca" => "ca",
        _ => "us",
    };
    let client = catalog_client()?;
    let mut url = Url::parse(&format!("https://tv.apple.com/{region}/search")).ok()?;
    url.query_pairs_mut().append_pair("term", &film.title);
    let search = page(client, url, diagnostics).and_then(|data| movie(&data, film, region));
    let mut mapped_cache: Option<Option<String>> = None;
    let mut get_mapped = || -> Option<String> {
        mapped_cache
            .get_or_insert_with(|| {
                (film.tmdb > 0 && !screen.stopped())
                    .then(|| movie_by_id_raw(client, film.tmdb, diagnostics))
                    .flatten()
            })
            .clone()
    };
    let hls = if let Some(movie_url) = search {
        (!screen.stopped())
            .then(|| page(client, movie_url, diagnostics))
            .flatten()
            .and_then(|p| trailer(&p, film, false))
    } else if !screen.stopped() {
        get_mapped()
            .and_then(|id| Url::parse(&format!("https://tv.apple.com/{region}/movie/{id}")).ok())
            .and_then(|movie_url| page(client, movie_url, diagnostics))
            .and_then(|p| trailer(&p, film, true))
    } else {
        None
    };
    let url = match hls {
        Some(url) => url,
        None if region != "us" && !screen.stopped() => {
            let mapped = get_mapped();
            resolve_storefront(client, screen, film, "us", mapped.as_deref(), diagnostics)?
        }
        None => return None,
    };
    let (url, audio) = resolve_non_dv_hls(&url, screen);
    Some(film.trailer(Media::Public {
        url,
        audio,
        headers: vec![],
    }))
}

const MAX_HLS_PLAYLIST_BYTES: u64 = 512 << 10;

pub(super) fn hls_attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = line.split_once(':')?.1;
    while let Some((key, tail)) = rest.split_once('=') {
        let (value, next) = if let Some(quoted) = tail.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            tail.find(',').map_or((tail, ""), |at| tail.split_at(at))
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value.trim());
        }
        rest = next.trim_start_matches(',');
    }
    None
}

pub(super) fn is_dolby_vision_codecs(codecs: Option<&str>) -> bool {
    codecs.is_some_and(|list| {
        list.split(',').any(|codec| {
            let token = codec.trim().to_ascii_lowercase();
            token == "dvh1"
                || token.starts_with("dvh1.")
                || token == "dvhe"
                || token.starts_with("dvhe.")
        })
    })
}

pub(super) fn is_sdr_range(video_range: Option<&str>) -> bool {
    video_range.is_none_or(|range| range.eq_ignore_ascii_case("SDR"))
}

pub(super) fn is_english_language(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| {
        let low = l.trim().to_ascii_lowercase();
        low == "en" || low == "eng" || low.starts_with("en-") || low.starts_with("en_")
    })
}

pub(super) fn is_audio_description(characteristics: Option<&str>) -> bool {
    characteristics.is_some_and(|c| c.to_ascii_lowercase().contains("describes-video"))
}

/// Inspect an Apple HLS master playlist and pick the highest-bitrate non-Dolby-Vision
/// variant (preferring SDR so libmpv's software renderer displays accurate colors),
/// paired with its English/default audio playlist when separate audio is declared.
/// Returns `None` if the playlist has no master variants or no valid non-DV rendition.
fn select_non_dv_variant(playlist: &str, base: &Url) -> Option<(String, Option<String>)> {
    if !playlist.starts_with("#EXTM3U") {
        return None;
    }
    let mut lines = playlist.lines().map(str::trim);
    let mut best: Option<((bool, u64), String, Option<String>)> = None;
    while let Some(line) = lines.next() {
        if !line.starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let Some(uri) = lines.find(|l| !l.is_empty() && !l.starts_with('#')) else {
            break;
        };
        if is_dolby_vision_codecs(hls_attribute(line, "CODECS"))
            || is_dolby_vision_codecs(hls_attribute(line, "SUPPLEMENTAL-CODECS"))
        {
            continue;
        }
        let Ok(joined) = base.join(uri) else {
            continue;
        };
        let Some(video_url) = valid_hls_url(joined.as_str()) else {
            continue;
        };
        let sdr = is_sdr_range(hls_attribute(line, "VIDEO-RANGE"));
        let bandwidth = hls_attribute(line, "BANDWIDTH")
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0);
        let group = hls_attribute(line, "AUDIO").map(str::to_owned);
        let rank = (sdr, bandwidth);
        if best.as_ref().is_none_or(|(top, ..)| rank > *top) {
            best = Some((rank, video_url, group));
        }
    }
    let (_, video_url, group) = best?;
    let audio_url = if let Some(group_id) = group.as_deref() {
        let mut group_has_external_uri = false;
        let mut best_audio: Option<((bool, bool, bool, bool), String)> = None;
        for line in playlist.lines().map(str::trim) {
            if !line.starts_with("#EXT-X-MEDIA:")
                || !hls_attribute(line, "TYPE").is_some_and(|t| t.eq_ignore_ascii_case("AUDIO"))
                || hls_attribute(line, "GROUP-ID") != Some(group_id)
            {
                continue;
            }
            let Some(uri) = hls_attribute(line, "URI") else {
                continue;
            };
            group_has_external_uri = true;
            let Ok(joined) = base.join(uri) else {
                continue;
            };
            let Some(valid_audio) = valid_hls_url(joined.as_str()) else {
                continue;
            };
            let rank = (
                is_english_language(hls_attribute(line, "LANGUAGE")),
                !is_audio_description(hls_attribute(line, "CHARACTERISTICS")),
                hls_attribute(line, "DEFAULT").is_some_and(|v| v.eq_ignore_ascii_case("YES")),
                hls_attribute(line, "AUTOSELECT").is_some_and(|v| v.eq_ignore_ascii_case("YES")),
            );
            if best_audio.as_ref().is_none_or(|(top, _)| rank > *top) {
                best_audio = Some((rank, valid_audio));
            }
        }
        if group_has_external_uri && best_audio.is_none() {
            return None;
        }
        best_audio.map(|(_, url)| url)
    } else {
        None
    };
    Some((video_url, audio_url))
}

fn resolve_non_dv_hls(master_url: &str, screen: &Screening<'_>) -> (String, Option<String>) {
    if screen.stopped() {
        return (master_url.to_owned(), None);
    }
    let Ok(base) = Url::parse(master_url) else {
        return (master_url.to_owned(), None);
    };
    if valid_hls_url(base.as_str()).is_none() {
        return (master_url.to_owned(), None);
    }
    let Some(client) = hls_client() else {
        return (master_url.to_owned(), None);
    };
    let Ok(response) = client.get(base.clone()).send() else {
        return (master_url.to_owned(), None);
    };
    if response.status().as_u16() != 200 {
        return (master_url.to_owned(), None);
    }
    let mut body = Vec::new();
    if response
        .take(MAX_HLS_PLAYLIST_BYTES + 1)
        .read_to_end(&mut body)
        .is_err()
        || body.len() as u64 > MAX_HLS_PLAYLIST_BYTES
    {
        return (master_url.to_owned(), None);
    }
    let Ok(text) = String::from_utf8(body) else {
        return (master_url.to_owned(), None);
    };
    select_non_dv_variant(&text, &base).unwrap_or_else(|| (master_url.to_owned(), None))
}

#[test]
fn apple_requires_exact_movie_year_and_free_apple_trailer() {
    use serde_json::json;
    let film = Film {
        tmdb: 1,
        title: "Inception".into(),
        release: Day::parse("2010-07-22").unwrap(),
        poster: None,
        cuts: vec![],
    };
    let page = |item: Value| json!({"data":[{"data":{"shelves":[{"header":{"title":"Trailers"},"items":[item]}]}}]});
    let search = |title: &str, time: i64, url: &str| {
        page(json!({
            "segue":{"subactions":[{"item":[{"item":{"type":"Movie","releaseDate":time,"title":title,"url":url}}]}]}
        }))
    };
    let address = "https://tv.apple.com/au/movie/inception/umc.cmc.example";
    let time = 1279756800000;
    assert!(movie(&search("Inception", time, address), &film, "au").is_some());
    assert!(movie(&search("Inception 2", time, address), &film, "au").is_none());
    assert!(movie(&search("Inception", 0, address), &film, "au").is_none());
    assert!(
        movie(
            &search("Inception", time, "https://tv.apple.com.invalid/au/movie/x"),
            &film,
            "au"
        )
        .is_none()
    );

    let preview = |kind: &str, entitlement: &str, url: &str| {
        page(json!({
            "type":kind,"title":"Inception","playAction":{"contentDescriptor":{"items":[{"playable":{
                "entitlementReason":entitlement,"assets":{"hlsUrl":url}
            }}]}}
        }))
    };
    let stream = "https://play-edge.itunes.apple.com/playlist.m3u8";
    assert_eq!(
        trailer(&preview("Preview", "Free", stream), &film, false).as_deref(),
        Some(stream)
    );
    assert!(trailer(&preview("Movie", "Free", stream), &film, false).is_none());
    assert!(trailer(&preview("Preview", "Paid", stream), &film, false).is_none());
    assert!(
        trailer(
            &preview("Preview", "Free", "https://apple.com.invalid/a.m3u8"),
            &film,
            false
        )
        .is_none()
    );
}

#[test]
fn id_fallback_checks_both_claims_and_restricts_redirects() {
    use serde_json::json;
    let id = "umc.cmc.af8k9kcq9r1s1qmmdxpq4itn";
    let reply = |apple: &str, rank: &str| {
        let item = json!({"claims":{
            "P4947":[{"mainsnak":{"datavalue":{"value":"603"}}}],
            "P9586":[{"rank":rank,"mainsnak":{"datavalue":{"value":apple}}}]
        }});
        json!({"query":{"pages":[{"revisions":[{"slots":{"main":{"content":item.to_string()}}}]}]}})
            .to_string()
    };
    assert_eq!(mapped_id(&reply(id, "normal"), 603).as_deref(), Some(id));
    assert!(mapped_id(&reply(id, "normal"), 604).is_none());
    assert!(mapped_id(&reply(id, "deprecated"), 603).is_none());
    assert!(mapped_id(&reply(&format!("{id}/../x"), "normal"), 603).is_none());
    assert!(mapped_id("{}", 603).is_none());

    let from = Url::parse(&format!("https://tv.apple.com/au/movie/{id}")).unwrap();
    let to = |path: &str| Url::parse(&format!("https://{path}")).unwrap();
    assert!(canonical_redirect(
        &from,
        &to(&format!("tv.apple.com/au/movie/the-matrix/{id}"))
    ));
    for bad in [
        format!("tv.apple.com.invalid/au/movie/x/{id}"),
        format!("tv.apple.com/us/movie/x/{id}"),
        format!("tv.apple.com/au/movie/x/{id}?token=secret"),
        format!("user@tv.apple.com/au/movie/x/{id}"),
        format!("tv.apple.com/au/movie/x/{id}2"),
    ] {
        assert!(!canonical_redirect(&from, &to(&bad)));
    }
}

#[test]
fn mapped_preview_must_identify_the_same_film_and_year() {
    use serde_json::json;
    let film = Film {
        tmdb: 603,
        title: "The Matrix".into(),
        release: Day::parse("1999-04-08").unwrap(),
        poster: None,
        cuts: vec![],
    };
    let preview = |title: &str, date: i64| {
        let playable = json!({
            "entitlementReason":"Free",
            "canonicalMetadata":{"movieTitle":title, "releaseDate":date},
            "assets":{"hlsUrl":"https://play-edge.itunes.apple.com/playlist.m3u8"}
        });
        let item = json!({"type":"Preview","title":"The Matrix","playAction":{"contentDescriptor":{"items":[{"playable":playable}]}}});
        json!({"data":[{"data":{"shelves":[{"header":{"title":"Trailers"},"items":[item]}]}}]})
    };
    assert!(trailer(&preview("The Matrix", 923558400000), &film, true).is_some());
    assert!(trailer(&preview("The Matrix Reloaded", 923558400000), &film, true).is_none());
    assert!(trailer(&preview("The Matrix", 1279756800000), &film, true).is_none());
}

#[test]
fn regional_year_skew_and_hero_preview_fallback_are_supported() {
    use serde_json::json;
    // AU Jan 2024 release matching US Dec 2023 Apple TV catalog date.
    let film = Film {
        tmdb: 753342,
        title: "Napoleon".into(),
        release: Day::parse("2024-01-04").unwrap(),
        poster: None,
        cuts: vec![],
    };
    let dec_2023_ms = 1700611200000_i64; // 2023-11-22
    let too_old_ms = 1640995200000_i64; // 2022-01-01
    let hero_page = |title: &str, date: i64, url: &str| {
        json!({"data":[{"data":{"shelves":[{"items":[{
            "title": title,
            "releaseDate": date,
            "videoUrl": {"wide": url}
        }]}]}}]})
    };
    let hls = "https://play-edge.itunes.apple.com/hero/playlist.m3u8";
    assert_eq!(
        trailer(&hero_page("Napoleon", dec_2023_ms, hls), &film, true).as_deref(),
        Some(hls)
    );
    assert!(trailer(&hero_page("Napoleon", too_old_ms, hls), &film, true).is_none());
    assert!(
        trailer(
            &hero_page("Napoleon", dec_2023_ms, "https://evil.invalid/p.m3u8"),
            &film,
            true
        )
        .is_none()
    );
    assert!(valid_hls_url(hls).is_some());
    assert!(valid_hls_url("https://play-edge.itunes.apple.com/p.m3u8#frag").is_none());
    assert!(valid_hls_url("https://.apple.com/p.m3u8").is_none());
    assert!(valid_hls_url("https://play-edge.itunes.apple.com/p.m3u8\nX").is_none());
}

#[test]
fn apple_master_playlist_skips_dolby_vision_and_pairs_english_audio() {
    let base = Url::parse("https://play-edge.itunes.apple.com/tenzing/master.m3u8").unwrap();
    let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-sdr\",NAME=\"French\",LANGUAGE=\"fr\",DEFAULT=NO,AUTOSELECT=YES,URI=\"audio_fr.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-sdr\",NAME=\"English (AD)\",LANGUAGE=\"en\",DEFAULT=NO,AUTOSELECT=YES,CHARACTERISTICS=\"public.accessibility.describes-video\",URI=\"audio_en_ad.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-sdr\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio_en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-dv\",NAME=\"English Atmos\",LANGUAGE=\"en\",DEFAULT=YES,URI=\"audio_atmos.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=18500000,CODECS=\"dvh1.05.06,ec-3\",VIDEO-RANGE=PQ,AUDIO=\"aud-dv\"
dv_4k.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=14200000,CODECS=\"dvhe.05.09,ec-3\",VIDEO-RANGE=PQ,AUDIO=\"aud-dv\"
dvhe_4k.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=12000000,CODECS=\"hvc1.2.4.L150.B0\",VIDEO-RANGE=PQ,AUDIO=\"aud-sdr\"
hdr10_4k.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4200000,CODECS=\"avc1.640028\",VIDEO-RANGE=SDR,AUDIO=\"aud-sdr\"
sdr_720p.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=8600000,CODECS=\"hvc1.1.6.L120.90\",VIDEO-RANGE=SDR,AUDIO=\"aud-sdr\"
sdr_1080p.m3u8
";
    assert_eq!(
        select_non_dv_variant(master, &base),
        Some((
            "https://play-edge.itunes.apple.com/tenzing/sdr_1080p.m3u8".into(),
            Some("https://play-edge.itunes.apple.com/tenzing/audio_en.m3u8".into()),
        ))
    );

    // When only DV and HDR10 (no SDR) are present, pick HDR10 instead of DV.
    let hdr_only = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=18000000,CODECS=\"dvh1.05.06\",VIDEO-RANGE=PQ
dv.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=11000000,CODECS=\"hvc1.2.4.L150.B0\",VIDEO-RANGE=PQ
hdr10.m3u8
";
    assert_eq!(
        select_non_dv_variant(hdr_only, &base),
        Some((
            "https://play-edge.itunes.apple.com/tenzing/hdr10.m3u8".into(),
            None
        ))
    );

    // Media playlist (no master variants) returns None so caller falls back cleanly.
    let media_only = "#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
    assert_eq!(select_non_dv_variant(media_only, &base), None);

    // Non-Apple / insecure variant URIs are strictly rejected.
    let off_origin = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"avc1.640028\",VIDEO-RANGE=SDR
https://evil.invalid/video.m3u8
";
    assert_eq!(select_non_dv_variant(off_origin, &base), None);
}

#[test]
fn apple_clients_are_shared_across_lookups_and_keep_distinct_policies() {
    let cat_a = catalog_client().unwrap();
    let cat_b = catalog_client().unwrap();
    let hls_a = hls_client().unwrap();
    let hls_b = hls_client().unwrap();
    assert!(std::ptr::eq(cat_a, cat_b));
    assert!(std::ptr::eq(hls_a, hls_b));
    assert!(!std::ptr::eq(cat_a, hls_a));
}
