//! Immutable page data loaded off the GPUI thread. IDs always travel with their server.
use super::*;
use crate::{
    catalog::{Reported, Request},
    seerr::Seerr,
};
use std::collections::HashMap;

#[derive(Clone)]
pub(crate) enum Target {
    Film(usize, Arc<Movie>),
    Person(usize, String),
    Title(u64, bool),
    Star(u64),
}

impl Target {
    pub(crate) fn remap_server(&mut self, removed: usize) -> bool {
        match self {
            Self::Film(i, _) | Self::Person(i, _) => {
                if *i == removed {
                    return false;
                }
                if *i > removed {
                    *i -= 1;
                }
                true
            }
            Self::Title(..) | Self::Star(..) => true,
        }
    }

    pub(crate) fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Film(a_i, a_m), Self::Film(b_i, b_m)) => a_i == b_i && a_m.id == b_m.id,
            (Self::Person(a_i, a_id), Self::Person(b_i, b_id)) => a_i == b_i && a_id == b_id,
            (Self::Title(a_id, a_tv), Self::Title(b_id, b_tv)) => a_id == b_id && a_tv == b_tv,
            (Self::Star(a_id), Self::Star(b_id)) => a_id == b_id,
            _ => false,
        }
    }
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub(crate) enum Art {
    Jellyfin(usize, String, &'static str, u32, Option<String>),
    Seerr(String, u32),
    Network(&'static str, u32),
}

impl Art {
    fn photo(i: usize, id: &str, has: bool, tag: Option<&str>, width: u32) -> Option<Self> {
        has.then(|| Self::Jellyfin(i, id.into(), "Primary", width, tag.map(str::to_owned)))
    }
    fn remote(path: &str, width: u32) -> Option<Self> {
        (!path.is_empty()).then(|| Self::Seerr(path.into(), width))
    }
    pub fn fetch(
        &self,
        servers: &[Server],
        catalog: Option<&Seerr>,
        renderer: gpui::SvgRenderer,
    ) -> Option<artwork::Artwork> {
        let bytes = match self {
            Self::Jellyfin(i, id, kind, width, tag) => servers
                .get(*i)?
                .art_with_tag(id, kind, *width, tag.as_deref())
                .ok()?,
            Self::Seerr(path, width) => catalog?.art(path, *width).ok()?,
            Self::Network(path, tint) => {
                let image = artwork::Artwork::decode(catalog?.art(path, 500).ok()?, renderer)?;
                return image.tinted_mark(*tint, 112, 36);
            }
        };
        let backdrop = match self {
            Self::Jellyfin(_, _, kind, width, _) => *kind != "Primary" || *width >= 780,
            Self::Seerr(_, width) => *width >= 780,
            Self::Network(_, _) => false,
        };
        if backdrop {
            artwork::Artwork::decode_backdrop(bytes, renderer)
        } else {
            artwork::Artwork::decode(bytes, renderer)
        }
    }
}

pub(super) struct Tile {
    pub to: Target,
    pub name: String,
    pub image: Option<Art>,
    pub date: String,
    pub score: Option<f64>,
    pub acting: Option<String>,
    pub crew: Option<String>,
}
impl Tile {
    fn movie(i: usize, movie: Movie) -> Self {
        let id = movie.credit_person_id().unwrap_or_default();
        let acting = movie.cast_credit(id).map(String::from);
        let crew = movie.crew_credit(id).map(String::from);
        Self {
            name: movie.title.clone(),
            image: Art::photo(
                i,
                &movie.id,
                movie.has_poster,
                movie.poster_tag.as_deref(),
                342,
            ),
            date: movie.year.clone(),
            score: movie.score(),
            acting,
            crew,
            to: Target::Film(i, Arc::new(movie)),
        }
    }
    fn actor(to: Target, name: String, role: String, image: Option<Art>) -> Self {
        Self {
            to,
            name,
            image,
            acting: Some(role),
            crew: None,
            score: None,
            date: String::new(),
        }
    }
    pub fn owned(&self) -> bool {
        matches!(self.to, Target::Film(..))
    }
    pub fn tv(&self) -> bool {
        matches!(self.to, Target::Title(_, true))
            || matches!(&self.to,Target::Film(_,movie) if movie.series)
    }
}

pub(super) enum Action {
    Play(usize, Arc<Movie>),
    Request(Request),
    Status(String),
    Profile,
}

pub(super) struct View {
    pub title: String,
    pub subtitle: String,
    pub rating: String,
    pub description: String,
    pub byline: String,
    pub photo: Option<Art>,
    pub background: Option<Art>,
    pub action: Action,
    pub cast: Vec<Tile>,
    pub tiles: Vec<Tile>,
    pub note: Option<String>,
    /// Set only when the active Seerr account answered for this title.
    pub reported: Option<Reported>,
}

fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("   ·   ")
}

fn local(
    i: usize,
    movie: &Movie,
    server: &Server,
    remote_backdrop: Option<&str>,
    catalog: Option<&Seerr>,
) -> Result<View, String> {
    let info = server.movie_details(movie)?;
    let m = info.movie;
    let mut note = None;
    let related = if m.series {
        vec![]
    } else {
        server.similar_movies(&m).unwrap_or_else(|_| {
            note = Some(
                "Related movies couldn’t load. Try again when the server is available.".into(),
            );
            vec![]
        })
    };
    let genres = info.genres.join("  /  ");
    let rating = [
        m.score().map(|n| format!("★ {n:.1}")),
        m.critic_score.map(|n| format!("Critics  {n:.0}%")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("   ·   ");
    let background = info
        .landscape
        .map(|(id, kind)| Art::Jellyfin(i, id, kind, 1920, info.landscape_tag.clone()))
        .or_else(|| remote_backdrop.and_then(|path| Art::remote(path, 1600)))
        .or_else(|| {
            let client = catalog?;
            let tmdb = m.tmdb()?;
            let remote = if m.series {
                client.series(tmdb).ok()?
            } else {
                client.movie(tmdb).ok()?
            };
            Art::remote(&remote.backdrop, 1600)
        });
    Ok(View {
        title: m.title.clone(),
        subtitle: join(&[
            &m.year,
            if m.series { "TV series" } else { &m.runtime },
            &info.certification,
            &genres,
        ]),
        rating,
        description: m.overview.clone(),
        byline: if info.directors.is_empty() {
            String::new()
        } else {
            format!("Directed by {}", info.directors.join(", "))
        },
        photo: Art::photo(
            i,
            &m.id,
            m.has_poster || movie.has_poster,
            m.poster_tag.as_deref().or(movie.poster_tag.as_deref()),
            500,
        ),
        background,
        action: if m.series {
            Action::Status("In your Jellyfin library".into())
        } else {
            Action::Play(i, Arc::new(m))
        },
        cast: info
            .cast
            .into_iter()
            .map(|p| {
                let art = Art::photo(i, &p.id, p.has_image, p.image_tag.as_deref(), 300);
                Tile::actor(Target::Person(i, p.id), p.name, p.role, art)
            })
            .collect(),
        tiles: related.into_iter().map(|m| Tile::movie(i, m)).collect(),
        note,
        reported: None,
    })
}

pub(super) fn unchecked_libraries_note(unchecked: &[&str]) -> Option<String> {
    if unchecked.is_empty() {
        return None;
    }
    let mut names = Vec::new();
    for raw in unchecked {
        let name = raw
            .split(|c: char| c.is_control() || c.is_whitespace())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    let summary = match names.as_slice() {
        [] => "Couldn’t check one or more libraries for this title.".to_owned(),
        [one] => format!("Couldn’t check {one} for this title."),
        [first, second] => format!("Couldn’t check {first} and {second} for this title."),
        [rest @ .., last] => format!(
            "Couldn’t check {} and {last} for this title.",
            rest.join(", ")
        ),
    };
    Some(format!("{summary} Refresh to check again."))
}

fn online(id: u64, tv: bool, servers: &[Server], client: &Seerr) -> Result<View, String> {
    let info = if tv {
        client.series(id)?
    } else {
        client.movie(id)?
    };
    let reported = Some(Reported {
        id,
        tv,
        reserved: info.reserved,
        seasons: info
            .seasons
            .iter()
            .filter(|season| season.unavailable.is_some())
            .map(|season| season.number)
            .collect(),
    });
    let m = info.movie;
    let mut unchecked = Vec::new();
    let mut existing = false;
    for (i, server) in servers.iter().enumerate() {
        if tv {
            match server.has_series(id, &m.title) {
                Ok(true) => {
                    existing = true;
                    break;
                }
                Ok(false) => {}
                Err(_) => unchecked.push(server.name.as_str()),
            }
        } else {
            match server.by_tmdb(id, &m.title) {
                Ok(matches) => {
                    if let Some(found) = matches.first() {
                        let view =
                            local(i, found, server, Some(info.backdrop.as_str()), Some(client))?;
                        return Ok(View { reported, ..view });
                    }
                }
                Err(_) => unchecked.push(server.name.as_str()),
            }
        }
    }
    let has_requestable_seasons = info
        .seasons
        .iter()
        .any(|season| season.unavailable.is_none());
    let action = if existing && !(tv && has_requestable_seasons) {
        Action::Status("In your Jellyfin library".into())
    } else if let Some(status) = info.status
        && !has_requestable_seasons
    {
        Action::Status(status)
    } else {
        Action::Request(Request {
            title: m.title.clone(),
            id,
            tv,
        })
    };
    Ok(View {
        title: m.title,
        subtitle: join(&[
            m.date.get(..4).unwrap_or(""),
            if tv { "TV series" } else { &info.runtime },
            &info.genres.join("  /  "),
        ]),
        description: m.overview,
        byline: String::new(),
        rating: m.score.map_or(String::new(), |s| format!("★ {s:.1}")),
        photo: Art::remote(&m.poster, 500),
        background: Art::remote(&info.backdrop, 1600),
        action,
        cast: info
            .cast
            .into_iter()
            .map(|p| {
                Tile::actor(
                    Target::Star(p.tmdb),
                    p.name,
                    p.role,
                    Art::remote(&p.portrait, 300),
                )
            })
            .collect(),
        tiles: vec![],
        note: unchecked_libraries_note(&unchecked),
        reported,
    })
}

pub(super) fn merge_credits(local: Vec<(usize, Movie)>, remote: Vec<seerr::Credit>) -> Vec<Tile> {
    // A production can have acting and crew credits, and a TV and movie ID can coincide.
    let mut tiles = Vec::new();
    let mut known = HashMap::new();
    let mut local_keys = std::collections::HashSet::new();
    for (i, m) in local {
        if !local_keys.insert(m.key.clone()) {
            continue;
        }
        if let Some(id) = m.tmdb() {
            known.insert((id, m.series), tiles.len());
        }
        tiles.push(Tile::movie(i, m));
    }
    for credit in remote {
        let key = (credit.tmdb, credit.tv);
        let idx = *known.entry(key).or_insert_with(|| {
            let i = tiles.len();
            tiles.push(Tile {
                name: credit.title,
                date: credit.date.clone(),
                score: credit.score,
                image: None,
                to: Target::Title(key.0, key.1),
                acting: None,
                crew: None,
            });
            i
        });
        let tile = &mut tiles[idx];
        if !credit.date.is_empty() {
            tile.date = credit.date
        }
        if tile.image.is_none() {
            tile.image = Art::remote(&credit.poster, 342);
        }
        if tile.score.is_none() {
            tile.score = credit.score
        }
        if credit.acting && (!credit.role.is_empty() || tile.acting.is_none()) {
            tile.acting = Some(credit.role)
        }
        if credit.crew && (!credit.crew_role.is_empty() || tile.crew.is_none()) {
            tile.crew = Some(credit.crew_role)
        }
    }
    tiles
}

fn profile_date(label: &str, iso: &str) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = iso.split('-');
    if let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next())
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && let Ok(month @ 1..=12) = month.parse::<usize>()
        && let Ok(day @ 1..=31) = day.parse::<u8>()
    {
        return format!("{label} {day} {} {year}", months[month - 1]);
    }
    format!("{label} {iso}")
}

fn profile(
    origin: Option<(usize, &str)>,
    id: Option<u64>,
    servers: &[Server],
    client: Option<&Seerr>,
) -> Result<View, String> {
    let person = origin
        .map(|(i, key)| {
            let server = servers
                .get(i)
                .ok_or_else(|| "That Jellyfin server is no longer connected.".to_owned())?;
            server.person(key)
        })
        .transpose()?;
    let id = id.or_else(|| person.as_ref().and_then(|p| p.tmdb));
    let online = id.zip(client);
    let more = online.map(|(id, s)| s.person(id)).transpose();
    let extra = match more {
        Ok(p) => p,
        Err(e) if person.is_none() => return Err(e),
        Err(_) => None,
    };
    let mut art = person
        .as_ref()
        .zip(origin)
        .and_then(|(p, (i, _))| Art::photo(i, &p.id, p.has_image, p.image_tag.as_deref(), 500));
    let (mut name, mut bio, mut born, mut died, mut place) = person
        .map(|p| (p.name, p.biography, p.born, p.died, p.birthplace))
        .unwrap_or_default();
    if let Some(p) = extra {
        if name.is_empty() {
            name = p.name;
        }
        if p.biography.len() > bio.len() {
            bio = p.biography;
        }
        if born.is_empty() {
            born = p.born;
        }
        if died.is_empty() {
            died = p.died;
        }
        if place.is_empty() {
            place = p.birthplace;
        }
        if art.is_none() {
            art = Art::remote(&p.portrait, 500);
        }
    }
    if name.is_empty() {
        return Err("Reconnect Seerr to open this profile.".into());
    }
    let mut notes = Vec::new();
    let mut local = Vec::new();
    for (i, server) in servers.iter().enumerate() {
        let result = match origin {
            Some((index, key)) if index == i => server.person_movies(key),
            _ => {
                if let Some(id) = id {
                    server.person_titles(id, &name)
                } else {
                    continue;
                }
            }
        };
        match result {
            Ok(credits) => local.extend(credits.into_iter().map(|m| (i, m))),
            Err(_) => notes.push(format!("{} couldn’t load library credits.", server.name)),
        }
    }
    let remote = if let Some((id, client)) = online {
        client.credits(id).unwrap_or_else(|_| {
            notes.push("Seerr credits are unavailable. Showing Jellyfin matches only.".into());
            vec![]
        })
    } else {
        notes.push(
            if client.is_none() {
                "Connect Seerr to see credits outside your library."
            } else {
                "Jellyfin has no TMDB identifier for this person. Showing library credits only."
            }
            .into(),
        );
        vec![]
    };
    let born = profile_date("Born", &born);
    let died = profile_date("Died", &died);
    Ok(View {
        title: name,
        subtitle: join(&[&born, &place, &died]),
        rating: String::new(),
        description: bio,
        byline: String::new(),
        photo: art,
        background: None,
        action: Action::Profile,
        cast: vec![],
        tiles: merge_credits(local, remote),
        note: (!notes.is_empty()).then(|| notes.join(" ")),
        reported: None,
    })
}

impl Target {
    pub(super) fn load(&self, servers: &[Server], catalog: Option<&Seerr>) -> Result<View, String> {
        match self {
            Self::Film(i, movie) => {
                let server = servers
                    .get(*i)
                    .ok_or_else(|| "That Jellyfin server is no longer connected.".to_owned())?;
                local(*i, movie, server, None, catalog)
            }
            Self::Person(i, id) => profile(Some((*i, id)), None, servers, catalog),
            Self::Star(id) => profile(None, Some(*id), servers, catalog),
            Self::Title(id, tv) => online(
                *id,
                *tv,
                servers,
                catalog.ok_or("Connect Seerr to see this title.")?,
            ),
        }
    }
}
