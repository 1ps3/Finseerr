use super::*;
use serde_json::json;

fn seed(id: u64, year: u64, rating: f64) -> Movie {
    Movie::parse(&json!({"Id":id.to_string(),"Name":format!("Film {id}"),"ProductionYear":year,"CommunityRating":rating,"ProviderIds":{"Tmdb":id.to_string()} }),"a").unwrap()
}
#[test]
fn verified_movie_and_series_with_the_same_number_are_distinct() {
    let movie = seed(1, 2020, 7.);
    let credit = seerr::Credit {
        tmdb: 1,
        tv: false,
        title: "Film".into(),
        date: "2020-10-15".into(),
        score: Some(7.2),
        acting: true,
        crew: true,
        role: "Sam".into(),
        crew_role: "Producer".into(),
        poster: String::new(),
        overview: String::new(),
    };
    let mut tv = credit.clone();
    tv.tv = true;
    let tiles = data::merge_credits(vec![(0, movie.clone()), (1, movie)], vec![credit, tv]);
    assert_eq!(tiles.len(), 2);
    assert!(tiles[0].owned() && tiles[1].tv() && !tiles[1].owned());
    assert_eq!(tiles[0].acting.as_deref(), Some("Sam"));
    assert_eq!(tiles[0].crew.as_deref(), Some("Producer"));
}

#[test]
fn sorting_keeps_missing_years_and_scores_last() {
    let mut tiles = data::merge_credits(
        vec![
            (0, seed(1, 2000, 9.)),
            (0, seed(2, 2020, 7.)),
            (0, seed(3, 2010, 8.)),
        ],
        vec![],
    );
    tiles[2].date.clear();
    tiles[2].score = None;
    for (sort, expected) in [("new", "Film 2"), ("old", "Film 1"), ("score", "Film 1")] {
        tiles.sort_by(|a, b| compare(a, b, sort));
        assert_eq!(tiles[0].name, expected);
        assert_eq!(tiles[2].name, "Film 3");
    }
}

#[cfg(windows)]
impl Session {
    pub(crate) fn review_details(
        &mut self,
        stage: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
        out: &std::path::Path,
    ) {
        let capture = |name: &str| {
            if std::env::var_os("FINSEERR_REVIEW_IMAGES").is_none() {
                return;
            }
            w.render_to_image()
                .unwrap()
                .save(out.join(format!("{name}.png")))
                .unwrap()
        };
        let page = || self.details.pages.last().unwrap();
        let loaded = || {
            page()
                .view
                .as_ref()
                .unwrap_or_else(|| panic!("No page at stage {stage}: {:?}", self.error))
        };
        match stage {
            22 => self.inspect_movie(0, 0, w, cx),
            23 => {
                assert_eq!(loaded().title, "The Last Tram");
                assert!(loaded().cast.len() >= 6);
                assert!(!loaded().tiles.is_empty());
            }
            24 => {
                capture("movie-details");
                w.focus(&page().cards[&(true, 0)], cx);
                self.open_target(loaded().cast[0].to.clone(), w, cx);
            }
            25 => {
                assert_eq!(loaded().title, "Elena Park");
                assert_eq!(page().ordered().len(), 3);
            }
            26 => {
                capture("profile-library");
                self.connection_settings(w, cx);
            }
            27 => {
                capture("seerr-connect");
                for (field, value) in [
                    (&self.catalog.address, "http://127.0.0.1:18954/seerr"),
                    (&self.catalog.user, "test"),
                ] {
                    field.update(cx, |f, cx| f.set_text(value, cx));
                }
                self.catalog
                    .password
                    .update(cx, |f, cx| f.set_text("test", cx));
                self.connect_seerr(w, cx);
                assert!(self.catalog.password.read(cx).text().is_empty());
            }
            28 => {
                assert!(self.page == PageId::Details, "{:?}", self.error);
                assert!(loaded().note.is_none(), "{:?}", loaded().note);
                assert_eq!(page().ordered().len(), 6, "{:?}", loaded().note);
            }
            29 => {
                capture("actor-profile");
                self.details.filters[0].update(cx, |s, cx| s.set_by_value("crew", cx));
                self.filter_credits(cx);
            }
            30 => {
                assert_eq!(page().ordered().len(), 1);
                self.details.filters[0].update(cx, |s, cx| s.set_by_value("cast", cx));
                self.details.filters[2].update(cx, |s, cx| s.set_by_value("owned", cx));
                self.filter_credits(cx);
            }
            31 => {
                assert_eq!(page().ordered().len(), 3);
                self.details.filters[2].update(cx, |s, cx| s.set_by_value("any", cx));
                self.details.filters[3].update(cx, |s, cx| s.set_by_value("score", cx));
                self.filter_credits(cx);
            }
            32 => {
                let entry = loaded()
                    .tiles
                    .iter()
                    .find(|t| matches!(t.to, Target::Title(99000031, false)))
                    .unwrap();
                self.open_target(entry.to.clone(), w, cx);
            }
            33 => {
                assert!(
                    matches!(loaded().action, Action::Request(_)),
                    "{:?}",
                    loaded().note
                );
            }
            34 => {
                let scores = self.ratings.details(page().rating_id(), &loaded().rating);
                assert!(
                    scores.contains("★ 7.6") && scores.contains("🍅 91%"),
                    "{scores}"
                );
                capture("outside-library");
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                self.review_request(r.clone(), w, cx);
            }
            35 => {
                capture("review-request");
                self.detail_back(w, cx);
            }
            36 => {
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                assert!(self.catalog.requested(r).is_none());
                self.review_request(r.clone(), w, cx);
            }
            37 => self.send_request(w, cx),
            38 => {
                assert!(self.page == PageId::Details, "{:?}", self.error);
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                assert!(self.catalog.requested(r).is_some());
                self.detail_back(w, cx);
            }
            39 => {
                assert_eq!(page().filters[3], "score");
                let tv = loaded().tiles.iter().find(|tile| tile.tv()).unwrap();
                self.open_target(tv.to.clone(), w, cx);
            }
            40 => {
                let Action::Request(r) = &loaded().action else {
                    panic!("A partially available series should offer missing seasons")
                };
                assert!(r.tv);
                self.review_request(r.clone(), w, cx);
            }
            41 => {
                assert!(self.page == PageId::Request && !self.catalog.needs_seasons());
                self.send_request(w, cx);
                assert!(!self.busy, "No submission without an explicit selection");
                self.detail_back(w, cx);
            }
            42 => {
                assert_eq!(loaded().title, "After Midnight");
                self.detail_back(w, cx);
            }
            43 => {
                assert_eq!(page().filters[3], "score");
                self.detail_back(w, cx);
            }
            44 => {
                assert_eq!(loaded().title, "The Last Tram");
                assert!(page().cards[&(true, 0)].is_focused(w));
                w.resize(WindowSpec::DESKTOP_MIN_SIZE);
            }
            45 => {
                capture("details-narrow");
                let Action::Play(i, m) = &loaded().action else {
                    unreachable!()
                };
                self.play_detail(*i, (**m).clone(), None, w, cx);
            }
            46 => {
                assert!(
                    self.sources_open()
                        && self.displayed_page() == PageId::Details
                        && self.library.source(0, 0).is_some()
                );
                self.detail_back(w, cx);
            }
            47 => {
                assert!(self.page == PageId::Details);
                self.open_target(loaded().tiles[0].to.clone(), w, cx);
            }
            48 => {
                assert_ne!(loaded().title, "The Last Tram");
                assert!(loaded().background.is_none() && loaded().photo.is_some());
            }
            49 => {
                capture("related-title");
                self.detail_back(w, cx);
            }
            50 => {
                assert_eq!(loaded().title, "The Last Tram");
                self.detail_back(w, cx);
                assert!(self.page == PageId::Library);
            }
            _ => unreachable!(),
        }
    }
}
