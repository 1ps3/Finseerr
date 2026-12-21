//! Read only public Apple TV search results and free trailer shelves.
//! Never follow a catalogue-provided origin or open a full movie asset.
use super::*;
use reqwest::{Url, blocking::Client, redirect::Policy};
use std::io::Read;

fn page(client: &Client, url: Url, diagnostics: &Diagnostics) -> Option<Value> {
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
    let mut html = String::new();
    response
        .error_for_status()
        .ok()?
        .take(3 << 20)
        .read_to_string(&mut html)
        .ok()?;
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

fn movie(page: &Value, film: &Film, region: &str) -> Option<Url> {
    // Apple represents release dates in Unix milliseconds.
    let jan1 = |year: i32| {
        let y = i64::from(year - 1);
        (365 * y + y / 4 - y / 100 + y / 400 - 719162) * 86_400_000
    };
    let year = film.release.year;
    shelves(page)
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find_map(|item| {
            let info = &item["segue"]["subactions"][0]["item"][0]["item"];
            let released = info["releaseDate"].as_i64()?;
            let url = Url::parse(info["url"].as_str()?).ok()?;
            (info["type"] == "Movie"
                && selection::words(info["title"].as_str()?) == selection::words(&film.title)
                && (jan1(year)..jan1(year + 1)).contains(&released)
                && url.origin().ascii_serialization() == "https://tv.apple.com"
                && url.username().is_empty()
                && url.password().is_none()
                && url.path().starts_with(&format!("/{region}/movie/"))
                && url.query().is_none()
                && url.fragment().is_none())
            .then_some(url)
        })
}

fn trailer(page: &Value, film: &Film) -> Option<String> {
    shelves(page)
        .filter(|s| s["header"]["title"] == "Trailers")
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find_map(|item| {
            let name = item["title"].as_str()?;
            let playable = &item["playAction"]["contentDescriptor"]["items"][0]["playable"];
            let url = Url::parse(playable["assets"]["hlsUrl"].as_str()?).ok()?;
            (item["type"] == "Preview"
                && playable["entitlementReason"] == "Free"
                && playable["isGeoRestricted"] != true
                && playable["isEmbargoed"] != true
                && !selection::unwanted(name, "")
                && !reel::reissue_cut(name, &film.title, film.release.year)
                && url.scheme() == "https"
                && url.host_str()?.ends_with(".apple.com")
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.path().ends_with(".m3u8"))
            .then(|| url.into())
        })
}

pub(super) fn resolve(
    screen: &Screening<'_>,
    film: &Film,
    diagnostics: &Diagnostics,
) -> Option<Trailer> {
    let region = screen.region.to_ascii_lowercase();
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    let mut url = Url::parse(&format!("https://tv.apple.com/{region}/search")).ok()?;
    url.query_pairs_mut().append_pair("term", &film.title);
    let movie = movie(&page(&client, url, diagnostics)?, film, &region)?;
    if screen.stopped() {
        return None;
    }
    let url = trailer(&page(&client, movie, diagnostics)?, film)?;
    Some(Trailer::new(
        film.title.clone(),
        Media::Public {
            url,
            audio: None,
            headers: vec![],
        },
    ))
}

#[test]
fn apple_requires_exact_movie_year_and_free_apple_trailer() {
    use serde_json::json;
    let film = Film {
        tmdb: 1,
        title: "Inception".into(),
        release: Day::parse("2010-07-22").unwrap(),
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
        trailer(&preview("Preview", "Free", stream), &film).as_deref(),
        Some(stream)
    );
    assert!(trailer(&preview("Movie", "Free", stream), &film).is_none());
    assert!(trailer(&preview("Preview", "Paid", stream), &film).is_none());
    assert!(
        trailer(
            &preview("Preview", "Free", "https://apple.com.invalid/a.m3u8"),
            &film
        )
        .is_none()
    );
}
