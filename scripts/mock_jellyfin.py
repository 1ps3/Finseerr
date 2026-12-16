"""Loopback-only Jellyfin (/ and /second) and Seerr (/seerr) review fixture."""
import json
import math
import re
import time
from datetime import date
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
POSTER = (ROOT / "artwork/originals/FinSeerr.jpg").read_bytes()
ART = ROOT / "target/review-fixtures"
TITLES = [
    ("The Last Tram", 2025, 8.4, "PG", "A night driver finds a passenger who remembers every stop on a long-forgotten line."),
    ("Waves at Noon", 1997, 7.1, "G", "Three summers on a remote island change the course of a young swimmer’s life."),
    ("Signals from Nørreby", 2023, 7.8, "M", "A radio engineer follows a curious signal through a snowbound coastal village."),
    ("Paper Lanterns", 2008, 6.4, "PG", "Two sisters try to save a family festival on the eve of a storm."),
    ("Under the Ironwood", 2019, 8.1, "M", "An old map draws two rivals into the heart of a forest."),
    ("Six Hours to Sunrise", 2021, 6.9, "M", "Four friends have one night to return a borrowed car."),
    ("Atlas of the Southern Sky", 2013, 8.8, "G", "A portrait of the astronomers who chart the night sky."),
]
LIBRARIES = {"home": range(len(TITLES)), "second": (0, 2, 4)}
MINUTES = (1, 102, 116, 94, 127, 110, 86)
GENRES = (
    ("Drama", "Mystery"), ("Drama", "Family"), ("Mystery", "Thriller"),
    ("Comedy", "Drama"), ("Adventure", "Thriller"), ("Comedy", "Adventure"),
    ("Documentary",),
)
# Every actor appears in The Last Tram. The other two credits vary by actor.
CAST = [
    ("Elena Park", "1992-05-19", "Melbourne, Australia",
     "Elena Park began on the Melbourne stage. In The Last Tram she plays a driver working her final night on a closing route.",
     {0: "Mina Cho", 1: "Young Rae", 2: "Sofia Lund"}),
    ("Theo Mercer", "1987-08-16", "Bristol, England",
     "Theo Mercer grew up in Bristol and worked in radio before his first screen role in Paper Lanterns.",
     {0: "Sam Bell", 3: "Michael", 5: "Sam"}),
    ("Amara Ellis", "1994-03-21", "Auckland, New Zealand",
     "Amara Ellis is a stage and screen actor from Auckland. She first worked with Elena Park on Signals from Nørreby.",
     {0: "Nell Porter", 2: "Ruth King", 4: "Jo"}),
    ("Daniel Reyes", "1984-01-11", "Manila, Philippines",
     "Daniel Reyes trained as a dancer before appearing in Paper Lanterns. His film work spans comedy and thrillers.",
     {0: "Alex Lim", 3: "Ben", 4: "Tomas"}),
    ("Nina Vale", "1991-11-08", "Adelaide, Australia",
     "Nina Vale made her screen debut as a child in Waves at Noon. She returned to the coast to shoot Six Hours to Sunrise.",
     {0: "Clara", 1: "Jess", 5: "Lily"}),
    ("Adrian Cole", "1961-02-04", "Wellington, New Zealand",
     "Adrian Cole is a theatre actor and narrator. His documentary credits include Atlas of the Southern Sky.",
     {0: "The Passenger", 4: "Professor Finch", 6: "Narrator"}),
]
CREW = (("Mira Chen", "Director"), ("Felix Ward", "Writer"), ("Asha Patel", "Producer"))
# Movie and TV IDs here are deliberately absent from both Jellyfin libraries.
EXTERNAL = {
    99000031: ("movie", "The Glass Harbour", 2026, 7.9, 1, "A harbour pilot investigates a ship that sails in without a crew."),
    99000032: ("movie", "Westbound", 2018, 6.7, 5, "Two strangers drive across the desert to return a bundle of letters."),
    99000051: ("tv", "After Midnight", 2024, 8.7, 3, "A radio host searches the city for the voice behind an anonymous call."),
    99000033: ("movie", "A Clearing", 2020, 8.2, 4, "A botanist returns to the forest where she spent her childhood."),
    # Additional movies grouped into example years for exact-year discovery,
    # Time Machine and head-to-head movie choices (mixed owned and non-owned).
    99000034: ("movie", "Salt & Copper", 1997, 8.3, 0, "A salvage diver and a cartographer race winter tides to recover a sunken bell."),
    99000035: ("movie", "The Amber Switchboard", 1997, 7.6, 2, "A night operator connects two strangers trying to trace a missing broadcast."),
    99000036: ("movie", "Postcards from Otaru", 1997, 6.8, 4, "An archivist delivers a box of unsent postcards across a coastal town."),
    99000037: ("movie", "Meridian Nine", 2025, 8.0, 6, "An observatory team tracks a repeating eclipse anomaly over the southern ocean."),
    99000038: ("movie", "Tidewater Express", 2025, 7.4, 3, "A retired conductor restores a branch-line train for one last coastal run."),
    99000039: ("movie", "Winter at Kestrel Bay", 2025, 7.2, 5, "Two marine biologists share an isolated lighthouse station through a stormy season."),
    99000040: ("movie", "The Cedar Orchard", 2024, 8.5, 1, "Three siblings reunite to harvest their grandfather's hillside orchard before a sale."),
    99000041: ("movie", "Night Ferry to Bergen", 2024, 7.7, 2, "A courier spots a familiar suitcase aboard an overnight fjord voyage."),
    99000042: ("movie", "Brass & Rain", 2024, 6.9, 4, "A municipal brass band prepares for its final autumn competition."),
    99000043: ("movie", "The Clockmaker's Ledger", 2023, 7.5, 6, "An apprentice uncovers coded dates inside a workshop's century-old repair books."),
}
RELEASE_DATES = {
    99000034: "1997-03-14",
    99000035: "1997-06-20",
    99000036: "1997-11-07",
    99000037: "2025-02-21",
    99000038: "2025-05-16",
    99000039: "2025-11-28",
    99000040: "2024-04-05",
    99000041: "2024-08-19",
    99000042: "2024-10-11",
    99000043: "2023-07-14",
}
# Keep Horror (27) restricted to 99000001, 99000031 and 99000032 for native_review.
TITLE_GENRE_IDS = {
    99000001: [27, 18],
    99000002: [18],
    99000003: [18],
    99000004: [35, 18],
    99000005: [12, 53],
    99000006: [35, 12],
    99000007: [99],
}
EXTERNAL_META = {
    99000034: (("Drama", "Adventure"), [18, 12], 118),
    99000035: (("Mystery", "Thriller"), [9648, 53], 104),
    99000036: (("Comedy", "Drama"), [35, 18], 96),
    99000037: (("Science Fiction", "Mystery"), [878, 9648], 122),
    99000038: (("Adventure", "Drama"), [12, 18], 111),
    99000039: (("Drama", "Romance"), [18, 10749], 101),
    99000040: (("Drama",), [18], 114),
    99000041: (("Thriller", "Mystery"), [53, 9648], 108),
    99000042: (("Music", "Drama"), [10402, 18], 99),
    99000043: (("Mystery", "Drama"), [9648, 18], 106),
}
# Keep actor 0 (Elena Park) unchanged so native_review filmography counts hold.
EXTERNAL_ROLES = {
    99000031: {0: "Captain Jia", 1: "Stuart", 2: "Rose"},
    99000032: {0: "Mae", 3: "Rico", 4: "Kat"},
    99000051: {0: "Emma Lee", 1: "Jack", 5: "Malcolm"},
    99000033: {2: "Clare", 4: "Alice"},
    99000034: {1: "Owen", 4: "Maren"},
    99000035: {2: "Hannah", 3: "Victor"},
    99000036: {1: "Kenji", 5: "Harbor Master"},
    99000037: {2: "Dr. Lin", 3: "Mateo"},
    99000038: {1: "Arthur", 5: "Inspector Boyd"},
    99000039: {2: "Freya", 4: "Sora"},
    99000040: {3: "Leo", 4: "Nora"},
    99000041: {1: "Henrik", 2: "Astrid"},
    99000042: {3: "Toby", 5: "Conductor Shaw"},
    99000043: {2: "Iris", 5: "Master Hollis"},
}
COOKIE = "connect.sid=s%3Afixture"
STATE = {}
REQUESTED = set()
REQUESTED_SEASONS = {}
LOCK = Lock()


def video():
    # Sixty seconds at 24 fps with a moving vertical stripe and progress marker.
    data = bytearray(b"YUV4MPEG2 W160 H90 F24:1 Ip A1:1 C420jpeg\n")
    for frame in range(1440):
        x = int(71 + 68 * math.sin(frame / 40))
        y = bytes([62]) * x + bytes([210]) * 18 + bytes([62]) * (142 - x)
        pos = frame // 9
        data += b"FRAME\n" + y * 86 + (bytes([232]) * pos + bytes([32]) * (160 - pos)) * 4
        data += bytes([162]) * 3600 + bytes([int(105 + 36 * math.sin(frame / 100))]) * 3600
    return memoryview(data)


VIDEO = video()


def person(index, library):
    name, birthday, place, bio, _ = CAST[index]
    key = f"{library}-actor-{index}"
    return dict(Id=key, Name=name, Type="Person", Overview=bio,
                ProductionLocations=[place], PremiereDate=birthday + "T00:00:00Z",
                ProviderIds={"Tmdb": str(7001 + index)}, ImageTags={"Primary": key})


def people(index, library):
    actors = [dict(Id=f"{library}-actor-{i}", Name=name, Type="Actor",
                   Role=roles[index], PrimaryImageTag=f"{library}-actor-{i}")
              for i, (name, _, _, _, roles) in enumerate(CAST) if index in roles]
    return actors + [dict(Id=f"{library}-crew-{i}", Name=name, Type=job)
                     for i, (name, job) in enumerate(CREW)]


def item(index, library):
    title, year, rating, age, description = TITLES[index]
    key = f"{library}-{index}"
    sources = []
    if index != 5:
        for version in range(2 if index == 0 and library == "home" else 1):
            high = library == "home" and not version and index % 2 == 0
            sources.append(dict(
                Id=f"{key}-{version}", Name="Original" if not version else "Travel copy",
                SupportsDirectPlay=index != 6, Bitrate=45000000 if high else 7405457,
                MediaStreams=[dict(Type="Video", Height=2160 if high else 1080,
                                   Codec="hevc" if high else "h264", VideoRange="HDR" if high else "SDR"),
                              dict(Type="Audio", Codec="flac" if high else "aac"),
                              dict(Type="Subtitle", Index=2, Language="fra", Codec="srt", IsExternal=True),
                              dict(Type="Subtitle", Index=3, Language="eng", Codec="srt", IsExternal=True)]))
    return dict(
        Id=key, Name=title, ProductionYear=year, Type="Movie",
        CommunityRating=rating, CriticRating=90 - 4 * index, OfficialRating=age,
        Overview=description, DateCreated=f"2026-12-{15-index:02}T12:00:00Z",
        RunTimeTicks=MINUTES[index] * 600000000, ProviderIds={"Tmdb": str(99000001 + index)},
        ImageTags={"Primary": key}, BackdropImageTags=[key] if index == 0 else [],
        Genres=GENRES[index], People=people(index, library),
        Chapters=[dict(Name=name, StartPositionTicks=seconds * MINUTES[index] * 10000000)
                  for name, seconds in (("Opening", 0), ("Departure", 12), ("Arrival", 32), ("Credits", 55))],
        MediaSources=sources, UserData={"PlaybackPositionTicks": 140000000,
                                      "LastPlayedDate": "2026-12-16T00:00:00Z"} if index == 1 else {})


def episode(number):
    entry = item(1, "home")
    key = f"episode-{number}"
    entry.update(Id=key, Type="Episode", Name=f"Episode {number}",
                 SeriesName="Night Train", SeriesId="series-1", SeasonId="season-1",
                 ParentIndexNumber=1, IndexNumber=number, Overview="Hidden summary",
                 UserData={"Played": False, "PlaybackPositionTicks": 140000000 if number == 1 else 0},
                 ProviderIds={}, ImageTags={}, RunTimeTicks=600000000)
    entry["MediaSources"][0]["Id"] = key + "-0"
    return entry


def seerr_person(index):
    name, birthday, place, bio, _ = CAST[index]
    return dict(id=7001 + index, name=name, birthday=birthday, placeOfBirth=place,
                biography=bio, deathday=None, profilePath=f"/actor-{index}.jpg")


def credit(tmdb):
    if tmdb in EXTERNAL:
        kind, title, year, rating, poster, description = EXTERNAL[tmdb]
    else:
        poster = tmdb - 99000001
        title, year, rating, _, description = TITLES[poster]
        kind = "movie"
    release = RELEASE_DATES.get(tmdb, f"{year}-09-12")
    result = dict(id=tmdb, mediaType=kind, overview=description, voteAverage=rating,
                  voteCount=321, posterPath=f"/poster-{poster}.jpg")
    if kind == "tv":
        result.update(name=title, firstAirDate=release)
    else:
        result.update(title=title, releaseDate=release)
    return result


def filmography(index):
    cast = [dict(credit(99000001 + i), character=role) for i, role in CAST[index][4].items()]
    cast.extend(dict(credit(tmdb), character=roles[index])
                for tmdb, roles in EXTERNAL_ROLES.items() if index in roles)
    crew = [dict(credit(99000033), job="Producer")] if index == 0 else []
    return dict(id=7001 + index, cast=cast, crew=crew)


def catalog(tmdb):
    result = credit(tmdb)
    if tmdb in EXTERNAL:
        roles = EXTERNAL_ROLES.get(tmdb, {})
        genres, _, runtime = EXTERNAL_META.get(tmdb, (("Drama", "Mystery"), [18], 109))
        with LOCK:
            if tmdb in REQUESTED:
                result["mediaInfo"] = dict(status=2)
    else:
        index = tmdb - 99000001
        roles = {i: actor[4][index] for i, actor in enumerate(CAST) if index in actor[4]}
        genres, runtime = GENRES[index], MINUTES[index]
        result["mediaInfo"] = dict(status=5)
    cast = [dict(seerr_person(i), character=role) for i, role in roles.items()]
    result.update(credits=dict(cast=cast), genres=[dict(name=g) for g in genres],
                  backdropPath="" if tmdb in EXTERNAL else "/backdrop.jpg")
    if result["mediaType"] == "tv":
        result["episodeRunTime"] = [47]
        result["seasons"] = [dict(seasonNumber=i, episodeCount=8) for i in range(5)]
        with LOCK:
            pending = sorted(REQUESTED_SEASONS.get(tmdb, set()))
        result["mediaInfo"] = dict(
            status=4, seasons=[dict(seasonNumber=1, status=5)],
            requests=[dict(status=1, seasons=[dict(seasonNumber=n) for n in pending])])
    else:
        result["runtime"] = runtime
    return result


def discovery_entry(tmdb):
    entry = credit(tmdb)
    if tmdb in (99000001, 99000031, 99000032):
        genre_ids = [27, 18]
    elif tmdb in EXTERNAL_META:
        genre_ids = list(EXTERNAL_META[tmdb][1])
    else:
        genre_ids = list(TITLE_GENRE_IDS.get(tmdb, [18]))
    entry.update(genreIds=genre_ids,
                 voteCount=750, popularity=80, originalLanguage="en",
                 backdropPath="/backdrop.jpg")
    with LOCK:
        if tmdb in REQUESTED:
            entry["mediaInfo"] = dict(status=2)
        elif REQUESTED_SEASONS.get(tmdb):
            entry["mediaInfo"] = dict(status=4)
    return entry


def parse_iso_date(value):
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", value):
        raise ValueError("expected YYYY-MM-DD")
    return date.fromisoformat(value)


def first_param(query, name):
    return query.get(name, [""])[0].strip()


def movie_discovery_ids():
    base = [99000001, 99000031, 99000032, 99000002, 99000003, 99000033]
    extra = [99000001 + i for i in range(len(TITLES)) if 99000001 + i not in base]
    extra.extend(tmdb for tmdb, info in EXTERNAL.items() if info[0] == "movie" and tmdb not in base)
    return base + extra


def filter_discovery_dates(rows, query, gte_key, lte_key, date_field):
    gte_raw = first_param(query, gte_key)
    lte_raw = first_param(query, lte_key)
    gte = parse_iso_date(gte_raw) if gte_raw else None
    lte = parse_iso_date(lte_raw) if lte_raw else None
    if gte is None and lte is None:
        return rows
    filtered = []
    for entry in rows:
        raw = entry.get(date_field, "")
        if not raw:
            continue
        released = parse_iso_date(raw)
        if (gte is None or released >= gte) and (lte is None or released <= lte):
            filtered.append(entry)
    return filtered


def sort_discovery_rows(rows, sort_by, tv=False):
    date_field = "firstAirDate" if tv else "releaseDate"
    title_field = "name" if tv else "title"
    if sort_by == "vote_average.desc":
        rows.sort(key=lambda e: e.get("voteAverage", 0), reverse=True)
    elif sort_by == "vote_average.asc":
        rows.sort(key=lambda e: e.get("voteAverage", 0))
    elif sort_by in ("release_date.desc", "primary_release_date.desc", "first_air_date.desc"):
        rows.sort(key=lambda e: e.get(date_field, ""), reverse=True)
    elif sort_by in ("release_date.asc", "primary_release_date.asc", "first_air_date.asc"):
        rows.sort(key=lambda e: (not e.get(date_field), e.get(date_field, "")))
    elif sort_by == "popularity.desc":
        rows.sort(key=lambda e: e.get("popularity", 0), reverse=True)
    elif sort_by == "popularity.asc":
        rows.sort(key=lambda e: e.get("popularity", 0))
    elif sort_by in ("original_title.asc", "title.asc", "original_name.asc", "name.asc"):
        rows.sort(key=lambda e: e.get(title_field, "").casefold())
    elif sort_by in ("original_title.desc", "title.desc", "original_name.desc", "name.desc"):
        rows.sort(key=lambda e: e.get(title_field, "").casefold(), reverse=True)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value, status=200, mime="application/json", content_range=None, cookie=None):
        body = json.dumps(value).encode() if mime == "application/json" else value
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Accept-Ranges", "bytes")
        if content_range:
            self.send_header("Content-Range", content_range)
        if cookie:
            self.send_header("Set-Cookie", cookie)
        self.end_headers()
        if self.command != "HEAD":
            try:
                self.wfile.write(body)
            except OSError:
                pass  # Normal when the player seeks or exits.

    def art(self, filename):
        try:
            data = (ART / filename).read_bytes()
        except FileNotFoundError:
            data = POSTER
        return self.reply(data, 200, "image/jpeg")

    def seerr(self, path, query, body):
        # The public image proxy never needs a session or external connection.
        image = re.fullmatch(r"/seerr/imageproxy/tmdb/(?:t/p/)?w\d+/(backdrop|actor-\d+|poster-\d+)\.jpg", path)
        if image:
            return self.art(image[1] + ".jpg")
        path = path.removeprefix("/seerr/api/v1/")
        if path == "settings/public":
            return self.reply(dict(initialized=True, cacheImages=True))
        if path in ("auth/jellyfin", "auth/local") and self.command == "POST":
            key = "email" if path == "auth/local" else "username"
            if (body.get(key), body.get("password")) != ("test", "test"):
                return self.reply({}, 401)
            return self.reply(dict(id=1), cookie=COOKIE + "; Path=/; HttpOnly")
        if COOKIE not in [c.strip() for c in self.headers.get("Cookie", "").split(";")]:
            return self.reply({}, 401)
        if path == "auth/me":
            return self.reply(dict(id=1))
        if path == "request" and self.command == "GET":
            with LOCK:
                count = STATE.get("/seerr/api/v1/request", 0)
            return self.reply(dict(results=[
                dict(id=42+i, requestedBy=dict(id=1), status=1) for i in range(count)
            ]))
        if path == "auth/logout" and self.command == "POST":
            return self.reply({}, cookie="connect.sid=; Path=/; Max-Age=0; HttpOnly")
        if path.startswith("discover/") or path.endswith("/recommendations"):
            page = int(first_param(query, "page") or "1")
            if page < 1:
                return self.reply({}, 400)
            if path == "discover/tv":
                ids = [tmdb for tmdb, info in EXTERNAL.items() if info[0] == "tv"]
                rows = [discovery_entry(tmdb) for tmdb in ids]
                rows = [e for e in rows if e["mediaType"] == "tv"]
                rows = filter_discovery_dates(rows, query, "firstAirDateGte", "firstAirDateLte", "firstAirDate")
                sort_discovery_rows(rows, first_param(query, "sortBy"), tv=True)
            elif path == "discover/movies/upcoming":
                rows = [discovery_entry(99000031)]
            elif path.endswith("/recommendations"):
                rows = [discovery_entry(tmdb) for tmdb in (99000031, 99000032)]
            elif path == "discover/trending":
                ids = [99000001, 99000031, 99000051, 99000032, 99000002, 99000003, 99000033]
                rows = [discovery_entry(tmdb) for tmdb in ids]
            else:
                rows = [discovery_entry(tmdb) for tmdb in movie_discovery_ids()]
                rows = [e for e in rows if e["mediaType"] == "movie"]
                rows = filter_discovery_dates(rows, query, "primaryReleaseDateGte", "primaryReleaseDateLte", "releaseDate")
                sort_discovery_rows(rows, first_param(query, "sortBy"), tv=False)
            per_page = 20
            total = len(rows)
            total_pages = max(1, math.ceil(total / per_page))
            start = (page - 1) * per_page
            return self.reply(dict(page=page, totalPages=total_pages, totalResults=total,
                                   results=rows[start:start + per_page]))
        if path == "search":
            term = query.get("query", [""])[0].strip().casefold()
            page = int(query.get("page", ["1"])[0])
            if not term or page < 1:
                return self.reply({}, 400)
            all_ids = [99000001 + i for i in range(len(TITLES))] + list(EXTERNAL)
            matches = [entry for entry in (discovery_entry(tmdb) for tmdb in all_ids)
                       if term in (entry.get("title") or entry.get("name", "")).casefold()]
            matches.extend(dict(seerr_person(i), mediaType="person", popularity=40, knownFor=[])
                           for i, actor in enumerate(CAST) if term in actor[0].casefold())
            per_page = 20
            if term == "continuity":
                # A duplicate at a batch boundary tests server overlap.
                matches = [dict(discovery_entry(99000031), id=99100000+i,
                                title=f"Continuity {i}", posterPath=None, backdropPath=None)
                           for i in range(61)]
                matches.insert(20, matches[19])
            total = len(matches)
            total_pages = max(1, math.ceil(total / per_page))
            start = (page - 1) * per_page
            return self.reply(dict(page=page, totalPages=total_pages, totalResults=total,
                                   results=matches[start:start + per_page]))
        match = re.fullmatch(r"person/(\d+)(/combined_credits)?", path)
        if match:
            index = int(match[1]) - 7001
            if index in range(len(CAST)):
                return self.reply(filmography(index) if match[2] else seerr_person(index))
        if path == "movie/99000031/ratingscombined":
            return self.reply(dict(rt=dict(criticsScore=91), imdb=dict(criticsScore=7.6)))
        match = re.fullmatch(r"(movie|tv)/(\d+)", path)
        if match:
            tmdb = int(match[2])
            if tmdb in EXTERNAL or tmdb - 99000001 in range(len(TITLES)):
                result = catalog(tmdb)
                if match[1] == result["mediaType"]:
                    return self.reply(result)
        if path == "request" and self.command == "POST":
            tmdb = body.get("mediaId")
            if (not isinstance(tmdb, int) or tmdb not in EXTERNAL
                    or EXTERNAL[tmdb][0] != body.get("mediaType")):
                return self.reply({}, 400)
            with LOCK:
                if EXTERNAL[tmdb][0] == "tv":
                    numbers = body.get("seasons")
                    pending = REQUESTED_SEASONS.setdefault(tmdb, set())
                    if (not isinstance(numbers, list) or not numbers
                            or any(type(n) is not int or n not in (2, 3, 4) for n in numbers)
                            or len(set(numbers)) != len(numbers) or pending.intersection(numbers)):
                        return self.reply({}, 400)
                    pending.update(numbers)
                    STATE["requested_seasons"] = numbers
                else:
                    REQUESTED.add(tmdb)
                counter = "/seerr/api/v1/request"
                STATE[counter] = STATE.get(counter, 0) + 1
            return self.reply(dict(id=42), 201)
        return self.reply({}, 404)

    def stream(self):
        value = self.headers.get("Range")
        if not value:
            return self.reply(VIDEO, 200, "video/x-yuv4mpeg")
        match = re.fullmatch(r"bytes=(\d+)-(\d*)", value)
        if match:
            start, end = match.groups()
            start, end = int(start), min(int(end) + 1, len(VIDEO)) if end else len(VIDEO)
            if start < end:
                return self.reply(VIDEO[start:end], 206, "video/x-yuv4mpeg",
                                  f"bytes {start}-{end-1}/{len(VIDEO)}")
        return self.reply(b"", 416, "text/plain", f"bytes */{len(VIDEO)}")

    def do_GET(self):
        u = urlsplit(self.path)
        alternate = u.path.startswith("/second/")
        library = "second" if alternate else "home"
        path = u.path.removeprefix("/second") if alternate else u.path
        tv_fixture = path.startswith("/tv/")
        if tv_fixture:
            path = path.removeprefix("/tv")
        query = parse_qs(u.query)
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 <= length <= 65536:
                return self.reply({}, 413)
            body = json.loads(self.rfile.read(length)) if length else {}
            if not isinstance(body, dict):
                return self.reply({}, 400)
            if path == "/status":
                with LOCK:
                    return self.reply(dict(STATE))
            if path.startswith("/seerr/"):
                return self.seerr(path, query, body)
            if path == "/System/Info/Public":
                return self.reply(dict(Id=library, ServerName="Studio (test)" if alternate else "Home (test)"))
            if path == "/QuickConnect/Initiate":
                return self.reply(dict(Code="123456", Secret="dummy"))
            if path == "/QuickConnect/Connect":
                return self.reply(dict(Authenticated=True))
            if path in ("/Users/AuthenticateByName", "/Users/AuthenticateWithQuickConnect"):
                ok = (body.get("Username"), body.get("Pw")) == ("test", "test") if path.endswith("ByName") else body.get("Secret") == "dummy"
                if not ok:
                    return self.reply({}, 401)
                return self.reply(dict(AccessToken="dummy", ServerId=library, User={"Id": "test"}))
            if 'Token="dummy"' not in self.headers.get("Authorization", ""):
                return self.reply({}, 401)
            if tv_fixture:
                if path == "/Shows/series-1/Seasons":
                    return self.reply(dict(Items=[dict(Id="season-1", Name="Season 1", Type="Season", IndexNumber=1)], TotalRecordCount=1))
                if path == "/Shows/series-1/Episodes":
                    return self.reply(dict(Items=[episode(1), episode(2)], TotalRecordCount=2))
                if path == "/UserItems/Resume":
                    return self.reply(dict(Items=[episode(1)]))
                if path.startswith("/MediaSegments/episode-"):
                    return self.reply(dict(Items=[
                        dict(Type="Intro", StartTicks=0, EndTicks=60000000),
                        dict(Type="Outro", StartTicks=500000000, EndTicks=600000000)], TotalRecordCount=2))
                ep = re.fullmatch(r"/(?:Videos|Items)/episode-([12])(/PlaybackInfo|/stream)?", path)
                if ep:
                    if ep[2] == "/stream":
                        return self.stream()
                    entry = episode(int(ep[1]))
                    if ep[2] == "/PlaybackInfo":
                        return self.reply(dict(PlaySessionId="episode", MediaSources=entry["MediaSources"]))
                    return self.reply(entry)
            sub = re.fullmatch(rf"/Videos/({library}-\d+)/\1-\d+/Subtitles/([23])/Stream\.srt", path)
            if sub:
                text = b"Local caption" if sub[2] == "3" else b"Sous-titre"
                return self.reply(b"1\n00:00:00,000 --> 00:00:45,000\n" + text + b"\n\n", 200, "application/x-subrip")
            if path == "/UserItems/Resume":
                return self.reply(dict(Items=[] if alternate else [item(1, library)]))
            if path == "/Persons":
                search = query.get("SearchTerm", [""])[0].casefold()
                matches = [person(i, library) for i, actor in enumerate(CAST)
                           if search in actor[0].casefold()]
                return self.reply(dict(Items=matches, TotalRecordCount=len(matches)))
            similar = re.fullmatch(rf"/Items/{library}-(\d+)/Similar", path)
            if path == "/Items" or similar:
                indices = LIBRARIES[library]
                if similar:
                    current = int(similar[1])
                    if current not in indices:
                        return self.reply({}, 404)
                    indices = [i for i in indices if i != current]
                entries = [item(i, library) for i in indices]
                if query.get("IsPlayed", [""])[0].lower() == "true" or "IsPlayed" in query.get("Filters", []):
                    entries = entries[:1]
                    entries[0]["UserData"] = dict(Played=True, LastPlayedDate="2026-10-10T12:00:00Z")
                if "PersonIds" in query:
                    ids = query["PersonIds"][0].split(",")
                    entries = [e for e in entries if any(p["Id"] in ids for p in e["People"])]
                if "AnyProviderIdEquals" in query:
                    wanted = set(re.findall(r"tmdb[.:](\d+)", ",".join(query["AnyProviderIdEquals"]), re.I))
                    entries = [e for e in entries if e["ProviderIds"]["Tmdb"] in wanted]
                kinds = query.get("IncludeItemTypes", [""])[0].split(",")
                if "Series" in kinds and tv_fixture:
                    if "Movie" not in kinds:
                        entries = []
                    entries.append(dict(Id="series-1", Type="Series", Name="Night Train",
                                        ProviderIds={"Tmdb": "12345"}, ProductionYear=2025,
                                        DateCreated="2025-12-01T12:00:00Z", MediaSources=[]))
                elif kinds == ["Series"]:
                    entries = []
                if "SearchTerm" in query:
                    search = query["SearchTerm"][0].casefold()
                    entries = [e for e in entries if search in e["Name"].casefold()]
                    if search == "scroll fixture" and not alternate:
                        template = item(3, library)
                        entries = [dict(template, Id=f"scroll-{n}", Name=f"Scroll fixture {n:02}",
                                        ProviderIds={"Tmdb": str(8800000 + n)}, ImageTags={},
                                        Genres=["Horror" if n % 2 else "Drama"],
                                        CommunityRating=9.0 if n == 59 else (8.0 if n % 3 else 6.0),
                                        DateCreated=f"2025-01-01T00:{(60-n)//60:02}:{(60-n)%60:02}Z")
                                   for n in range(61)]
                start = int(query.get("StartIndex", ["0"])[0])
                count = int(query.get("Limit", ["60"])[0])
                return self.reply(dict(Items=entries[start:start+count], TotalRecordCount=len(entries)))
            if path == "/Playback/BitrateTest":
                time.sleep(0.18 if alternate else 0.08)
                size = int(query.get("Size", ["1048576"])[0])
                return self.reply(bytes(max(0, min(size, 8388608))), 200, "application/octet-stream")
            if path in ("/Sessions/Playing", "/Sessions/Playing/Progress", "/Sessions/Playing/Stopped", "/Sessions/Logout"):
                with LOCK:
                    STATE[path] = STATE.get(path, 0) + 1
                    if isinstance(body.get("PositionTicks"), int):
                        STATE["last_ticks"] = body["PositionTicks"]
                return self.reply(b"", 204, "text/plain")
            match = re.fullmatch(rf"/Items/{library}-actor-(\d+)(/Images/Primary)?", path)
            if match:
                index = int(match[1])
                if index not in range(len(CAST)):
                    return self.reply({}, 404)
                if match[2]:
                    return self.art(f"actor-{index}.jpg")
                return self.reply(person(index, library))
            match = re.fullmatch(rf"/(?:Items|Videos)/{library}-(\d+)(/Images/Primary|/Images/Backdrop|/PlaybackInfo|/stream)?", path)
            if match:
                index = int(match[1])
                if index not in LIBRARIES[library]:
                    return self.reply({}, 404)
                if match[2] == "/Images/Primary":
                    return self.art(f"poster-{index}.jpg")
                if match[2] == "/Images/Backdrop":
                    return self.art("backdrop.jpg")
                if match[2] == "/PlaybackInfo":
                    return self.reply(dict(PlaySessionId="play", MediaSources=item(index, library)["MediaSources"]))
                if match[2] == "/stream":
                    return self.stream()
                return self.reply(item(index, library))
            return self.reply({}, 404)
        except (ValueError, IndexError):
            return self.reply({}, 400)

    do_POST = do_GET
    do_HEAD = do_GET


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 18954), Handler) as server:
        server.serve_forever()
