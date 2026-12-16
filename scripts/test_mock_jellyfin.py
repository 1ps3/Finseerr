"""Loopback self-test for scripts/mock_jellyfin.py (run with: python -I -B scripts/test_mock_jellyfin.py)."""
import importlib.util
import json
import threading
import unittest
from http.client import HTTPConnection
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlencode


def load_fixture():
    path = Path(__file__).resolve().with_name("mock_jellyfin.py")
    spec = importlib.util.spec_from_file_location("mock_jellyfin", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIXTURE = load_fixture()


class MockJellyfinDiscoveryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), FIXTURE.Handler)
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self):
        with FIXTURE.LOCK:
            FIXTURE.STATE.clear()
            FIXTURE.REQUESTED.clear()
            FIXTURE.REQUESTED_SEASONS.clear()

    def request(self, method, path, body=None, headers=None):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            req_headers = dict(headers or {})
            payload = None
            if body is not None:
                payload = json.dumps(body).encode()
                req_headers["Content-Type"] = "application/json"
            conn.request(method, path, body=payload, headers=req_headers)
            resp = conn.getresponse()
            raw = resp.read()
            data = json.loads(raw) if raw and resp.getheader("Content-Type", "").startswith("application/json") else raw
            return resp.status, data
        finally:
            conn.close()

    def seerr_get(self, endpoint, **params):
        query = f"?{urlencode(params)}" if params else ""
        return self.request("GET", f"/seerr/api/v1/{endpoint}{query}", headers={"Cookie": FIXTURE.COOKIE})

    def seerr_post(self, endpoint, body):
        return self.request("POST", f"/seerr/api/v1/{endpoint}", body=body, headers={"Cookie": FIXTURE.COOKIE})

    def jellyfin_get(self, path, **params):
        query = f"?{urlencode(params)}" if params else ""
        return self.request("GET", f"{path}{query}", headers={"Authorization": 'MediaBrowser Token="dummy"'})

    def test_exact_year_discovery_and_no_tv_leakage(self):
        expected_years = {
            1997: [99000002, 99000034, 99000035, 99000036],
            2025: [99000001, 99000037, 99000038, 99000039],
            2024: [99000040, 99000041, 99000042],
            2023: [99000003, 99000043],
            2008: [99000004],
            2013: [99000007],
            2018: [99000032],
            2019: [99000005],
            2020: [99000033],
            2021: [99000006],
            2026: [99000031],
            2022: [],
        }
        for year, expected_ids in expected_years.items():
            status, payload = self.seerr_get(
                "discover/movies",
                page=1,
                primaryReleaseDateGte=f"{year}-01-01",
                primaryReleaseDateLte=f"{year}-12-31",
            )
            self.assertEqual(status, 200)
            ids = [row["id"] for row in payload["results"]]
            self.assertEqual(ids, expected_ids, f"year {year}")
            self.assertEqual(payload["totalResults"], len(expected_ids))
            self.assertEqual(payload["totalPages"], 1)
            for row in payload["results"]:
                self.assertEqual(row["mediaType"], "movie")
                self.assertNotIn("firstAirDate", row)
                self.assertTrue(row["releaseDate"].startswith(f"{year}-"))
        # 2024 specifically contains TV show 99000051 ("After Midnight") which must never leak.
        status, tv_payload = self.seerr_get(
            "discover/tv",
            page=1,
            firstAirDateGte="2024-01-01",
            firstAirDateLte="2024-12-31",
        )
        self.assertEqual(status, 200)
        self.assertEqual([row["id"] for row in tv_payload["results"]], [99000051])

    def test_partial_bounds_sorting_pagination_and_validation(self):
        status, half = self.seerr_get(
            "discover/movies",
            primaryReleaseDateGte="1997-01-01",
            primaryReleaseDateLte="1997-06-30",
        )
        self.assertEqual(status, 200)
        self.assertEqual([r["id"] for r in half["results"]], [99000034, 99000035])

        status, sorted_asc = self.seerr_get(
            "discover/movies",
            primaryReleaseDateGte="1997-01-01",
            primaryReleaseDateLte="1997-12-31",
            sortBy="release_date.asc",
        )
        self.assertEqual(status, 200)
        self.assertEqual([r["id"] for r in sorted_asc["results"]], [99000034, 99000035, 99000002, 99000036])

        status, sorted_rating = self.seerr_get(
            "discover/movies",
            primaryReleaseDateGte="2025-01-01",
            primaryReleaseDateLte="2025-12-31",
            sortBy="vote_average.desc",
        )
        self.assertEqual(status, 200)
        self.assertEqual([r["id"] for r in sorted_rating["results"]], [99000001, 99000037, 99000038, 99000039])

        status, inverted = self.seerr_get(
            "discover/movies",
            primaryReleaseDateGte="2025-12-31",
            primaryReleaseDateLte="2025-01-01",
        )
        self.assertEqual(status, 200)
        self.assertEqual(inverted["results"], [])

        status, page2 = self.seerr_get("discover/movies", page=2)
        self.assertEqual(status, 200)
        self.assertEqual(page2["results"], [])
        self.assertEqual(page2["totalPages"], 1)

        self.assertEqual(self.seerr_get("discover/movies", primaryReleaseDateGte="not-a-date")[0], 400)
        self.assertEqual(self.seerr_get("discover/movies", primaryReleaseDateLte="2025-02-30")[0], 400)
        self.assertEqual(self.seerr_get("discover/movies", page=0)[0], 400)

    def test_owned_vs_non_owned_lookup_and_requests(self):
        status, home = self.jellyfin_get(
            "/Items",
            AnyProviderIdEquals="tmdb.99000002,tmdb.99000034,tmdb.99000035",
        )
        self.assertEqual(status, 200)
        self.assertEqual([e["ProviderIds"]["Tmdb"] for e in home["Items"]], ["99000002"])

        status, second = self.jellyfin_get(
            "/second/Items",
            AnyProviderIdEquals="tmdb.99000001,tmdb.99000002,tmdb.99000037",
        )
        self.assertEqual(status, 200)
        self.assertEqual([e["ProviderIds"]["Tmdb"] for e in second["Items"]], ["99000001"])

        status, details = self.seerr_get("movie/99000034")
        self.assertEqual(status, 200)
        self.assertEqual(details["title"], "Salt & Copper")
        self.assertEqual(details["releaseDate"], "1997-03-14")
        self.assertNotIn("mediaInfo", details)
        self.assertEqual(self.seerr_get("tv/99000034")[0], 404)
        self.assertEqual(self.seerr_get("movie/99000051")[0], 404)

        self.assertEqual(self.seerr_post("request", {"mediaId": 99000002, "mediaType": "movie"})[0], 400)
        self.assertEqual(self.seerr_post("request", {"mediaId": 99000034, "mediaType": "movie"})[0], 201)

        status, after = self.seerr_get(
            "discover/movies",
            primaryReleaseDateGte="1997-01-01",
            primaryReleaseDateLte="1997-12-31",
        )
        self.assertEqual(status, 200)
        by_id = {row["id"]: row for row in after["results"]}
        self.assertEqual(by_id[99000034]["mediaInfo"]["status"], 2)
        self.assertNotIn("mediaInfo", by_id[99000035])

    def test_native_review_contracts_preserved(self):
        status, trending = self.seerr_get("discover/trending")
        self.assertEqual(status, 200)
        self.assertEqual(
            [row["id"] for row in trending["results"]],
            [99000001, 99000031, 99000051, 99000032, 99000002, 99000003, 99000033],
        )

        status, movies = self.seerr_get("discover/movies", page=1)
        self.assertEqual(status, 200)
        self.assertTrue(all(row["mediaType"] == "movie" for row in movies["results"]))
        self.assertEqual(movies["totalPages"], 1)
        horror_high = [row["id"] for row in movies["results"] if 27 in row["genreIds"] and row["voteAverage"] > 7.5]
        self.assertEqual(horror_high, [99000001, 99000031])

        status, upcoming = self.seerr_get("discover/movies/upcoming", page=1)
        self.assertEqual(status, 200)
        self.assertEqual([row["id"] for row in upcoming["results"]], [99000031])

        status, recs = self.seerr_get("movie/99000001/recommendations", page=1)
        self.assertEqual(status, 200)
        self.assertEqual([row["id"] for row in recs["results"]], [99000031, 99000032])

        status, credits_data = self.seerr_get("person/7001/combined_credits")
        self.assertEqual(status, 200)
        self.assertEqual(len(credits_data["cast"]), 6)
        self.assertEqual([c["id"] for c in credits_data["crew"]], [99000033])

        status, glass = self.seerr_get("search", query="Glass", page=1)
        self.assertEqual(status, 200)
        self.assertEqual([row["title"] for row in glass["results"]], ["The Glass Harbour"])


if __name__ == "__main__":
    unittest.main()
