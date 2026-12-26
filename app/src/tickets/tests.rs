use super::*;
use serde_json::json;

fn film() -> Movie {
    Movie::parse(&json!({"Id":"film","Name":"The Last Tram","ProviderIds":{"Tmdb":"123"},"RunTimeTicks":1_000_000_000u64}),"server:user").unwrap()
}
fn watch(book: &mut Book, from: u32, to: u32) -> usize {
    let now = Instant::now();
    (from..=to)
        .filter(|p| {
            book.sample_at(
                now + Duration::from_secs(u64::from(*p - from)),
                f64::from(*p),
                100.,
                false,
                1.0,
            )
        })
        .count()
}

#[test]
fn gaps_seeks_pauses_and_replays_do_not_count_twice() {
    let mut book = Book::new();
    book.start("s:u", &film(), false, "1080p".into(), None);
    assert_eq!(watch(&mut book, 0, 40), 0);
    assert_eq!(watch(&mut book, 20, 40), 0);
    assert!(!book.sample(95., 100., false, 1.0));
    assert!(!book.sample(95., 100., true, 1.0));
    assert!(!book.sample(f64::NAN, 100., false, 1.0));
    assert_eq!(watch(&mut book, 70, 100), 0);
    assert_eq!(watch(&mut book, 40, 59), 0);
    assert_eq!(watch(&mut book, 59, 60), 1);
    assert_eq!(watch(&mut book, 0, 100), 0);
    assert_eq!(book.ledger.issued.len(), 1);
}

#[test]
fn double_speed_and_duplicate_timestamps_still_award_ticket() {
    let mut book = Book::new();
    book.start("s:u", &film(), false, "1080p".into(), None);
    let now = Instant::now();
    let mut awarded = 0usize;
    for sec in 0..=46u32 {
        let at = now + Duration::from_secs(u64::from(sec));
        let pos = (f64::from(sec) * 2.0).min(100.0);
        // Simulate repeated polling at the exact same position between frames.
        if book.sample_at(at, pos, 100., false, 2.0) {
            awarded += 1;
        }
        if book.sample_at(at + Duration::from_millis(16), pos, 100., false, 2.0) {
            awarded += 1;
        }
    }
    assert_eq!(awarded, 1);
    assert_eq!(book.ledger.issued.len(), 1);
}
#[test]
fn persisted_resume_preserves_edition_and_repeat_has_a_distinct_serial() {
    let dir = std::env::temp_dir().join(format!("finseerr-ticket-{}", uuid::Uuid::new_v4()));
    let mut movie = film();
    {
        let mut book = Book::open(Some(dir.clone()));
        book.start("s:u", &movie, true, "2160p".into(), None);
        assert_eq!(watch(&mut book, 0, 60), 0);
    }
    {
        let mut book = Book::open(Some(dir.clone()));
        movie.resume = 60.;
        book.start("s:other", &movie, false, "720p".into(), None);
        assert_eq!(watch(&mut book, 60, 95), 0);
        book.start("s:u", &movie, false, "2160p".into(), None);
        assert_eq!(watch(&mut book, 60, 90), 1);
        assert!(book.ledger.issued[0].cinema);
        assert_eq!(book.ledger.issued[0].quality, "4K UHD");
        movie.resume = 92.;
        book.start("s:u", &movie, false, "2160p".into(), None);
        assert_eq!(watch(&mut book, 0, 100), 0);
        movie.resume = 0.;
        book.start("s:u", &movie, false, "1080p".into(), None);
        assert_eq!(watch(&mut book, 0, 90), 1);
        assert_eq!(book.ledger.issued[1].screening, 2);
        assert_eq!(book.ledger.issued[1].serial, 2);
        assert!(!book.ledger.issued[1].cinema);
    }
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::write(dir.join("book-v1.json"), b"{").unwrap();
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::remove_file(dir.join("book-v1.json")).unwrap();
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::remove_file(dir.join("book-v1.backup")).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn invalid_local_records_are_preserved() {
    let dir = std::env::temp_dir().join(format!("finseerr-ticket-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("book-v1.json");
    fs::write(&file, b"bad").unwrap();
    let mut book = Book::open(Some(dir.clone()));
    assert!(book.failed.load(Ordering::Acquire));
    book.start("s:u", &film(), false, "".into(), None);
    watch(&mut book, 0, 5);
    drop(book);
    assert_eq!(fs::read(&file).unwrap(), b"bad");
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn quitting_immediately_after_an_award_flushes_and_restores_the_stub() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::open(Some(dir.path().to_owned()));
    book.start("server:user", &film(), false, "1080p".into(), None);
    assert_eq!(watch(&mut book, 0, 90), 1);
    book.finish_writes().unwrap().join().unwrap();
    let reopened = Book::open(Some(dir.path().to_owned()));
    assert_eq!(reopened.ledger.issued.len(), 1);
    let ticket = &reopened.ledger.issued[0];
    assert_eq!(ticket.account, "server:user");
    assert_eq!(ticket.title, "The Last Tram");
    // Test mode skips artwork generation. A missing cache file still renders
    // a complete background from the ticket without rewriting the collection.
    let image = plate::load(
        &plate::path(dir.path(), ticket.serial),
        ticket.serial,
        ticket.cinema,
    );
    assert_eq!(image.size(0).width.0, 1440);
}

#[test]
fn golden_screening_persists_across_resume_and_reads_legacy_tickets() {
    let dir = tempfile::tempdir().unwrap();
    let mut movie = film();
    {
        let mut book = Book::open(Some(dir.path().to_owned()));
        book.start("s:u", &movie, true, "2160p".into(), None);
        book.mark_golden();
        assert_eq!(watch(&mut book, 0, 50), 0);
        book.finish_writes().unwrap().join().unwrap();
    }
    {
        let mut book = Book::open(Some(dir.path().to_owned()));
        movie.resume = 50.;
        book.start("s:u", &movie, true, "2160p".into(), None);
        assert_eq!(watch(&mut book, 50, 90), 1);
        assert!(book.ledger.issued[0].cinema);
        assert!(book.ledger.issued[0].golden);
        assert!(
            book.ledger.issued[0]
                .caption()
                .contains("Golden Cinema Edition")
        );

        // A subsequent non-golden rewatch starts clean.
        movie.resume = 0.;
        book.start("s:u", &movie, true, "1080p".into(), None);
        assert_eq!(watch(&mut book, 0, 90), 1);
        assert!(!book.ledger.issued[1].golden);
        book.finish_writes().unwrap().join().unwrap();
    }
    let reopened = Book::open(Some(dir.path().to_owned()));
    assert!(reopened.ledger.issued[0].golden);
    assert!(!reopened.ledger.issued[1].golden);

    // Legacy JSON without the `golden` field still deserializes cleanly.
    let legacy = json!({
        "issued": [{
            "account": "s:u",
            "key": "t:123",
            "title": "Legacy Film",
            "quality": "1080p",
            "cinema": true,
            "date": "24 DEC 2026",
            "time": "8:00 PM",
            "serial": 1,
            "screening": 1
        }],
        "pending": []
    });
    let parsed: Ledger = serde_json::from_value(legacy).unwrap();
    assert_eq!(parsed.issued.len(), 1);
    assert!(!parsed.issued[0].golden);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn golden_ticket_paints_sparkles_in_ticket_book(cx: &mut gpui::TestAppContext) {
    struct StubView(Ticket, Instant, Rc<std::cell::RefCell<PlateCache>>);
    impl gpui::Render for StubView {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let stamps: Vec<StampKind> = self.0.stamps(1).into_iter().map(|s| s.kind).collect();
            div().w(px(420.)).h(px(164.)).child(self.0.torn_element(
                None,
                self.1,
                stamps,
                self.2.clone(),
            ))
        }
    }
    let ticket = Ticket {
        account: "s:u".into(),
        key: "t:123".into(),
        title: "Golden Feature".into(),
        quality: "4K UHD".into(),
        cinema: true,
        golden: true,
        cinema_number: 7,
        stamp_seed: 42,
        rating: 5,
        note: "Great night".into(),
        date: "24 DEC 2026".into(),
        time: "8:00 PM".into(),
        serial: 7,
        screening: 1,
    };
    let epoch = Instant::now() - Duration::from_secs(2);
    let (_view, vcx) = cx.add_window_view(|_, _| StubView(ticket, epoch, Rc::default()));
    for reduced in [false, true] {
        vcx.update(|w, app| {
            HikUiState::set_reduced_motion(app, reduced);
            w.draw(app).clear(app);
        });
    }
}

#[test]
fn torn_pose_tilts_pieces_cleanly_within_bounds_and_varies_cinema_numbers() {
    let mut left_lean = 0usize;
    let mut right_lean = 0usize;
    let mut cinema_nums = std::collections::HashSet::new();
    for serial in 1..=48 {
        let pose = plate::TearPose::for_ticket(serial);
        let main_deg = pose.angle(plate::Piece::Main).to_degrees();
        let stub_deg = pose.angle(plate::Piece::Stub).to_degrees();
        assert!(
            main_deg.abs() >= 0.45 && main_deg.abs() <= 1.25,
            "main={main_deg}"
        );
        assert!(stub_deg.abs() <= 2.4, "stub={stub_deg}");
        assert!(
            (stub_deg - main_deg).abs() >= 0.9,
            "rel={}",
            stub_deg - main_deg
        );
        if main_deg < 0. {
            left_lean += 1;
        } else {
            right_lean += 1;
        }
        // Every corner of both torn pieces stays inside the 780x304 torn canvas.
        for (piece, corners) in [
            (
                plate::Piece::Main,
                [
                    (0., 0.),
                    (plate::TEAR_X, 0.),
                    (0., plate::TICKET_H),
                    (plate::TEAR_X, plate::TICKET_H),
                ],
            ),
            (
                plate::Piece::Stub,
                [
                    (plate::TEAR_X, 0.),
                    (plate::TICKET_W, 0.),
                    (plate::TEAR_X, plate::TICKET_H),
                    (plate::TICKET_W, plate::TICKET_H),
                ],
            ),
        ] {
            for (sx, sy) in corners {
                let (dx, dy) = pose.map_point(piece, sx, sy);
                assert!(
                    dx > 4. && dx < plate::TORN_W - 4.,
                    "serial={serial} dx={dx}"
                );
                assert!(
                    dy > 4. && dy < plate::TORN_H - 4.,
                    "serial={serial} dy={dy}"
                );
                let (rx, ry) = pose.unmap_point(piece, dx, dy);
                assert!((rx - sx).abs() < 1e-3 && (ry - sy).abs() < 1e-3);
            }
        }
        // Torn stub never collides with the main body along the tear line.
        for step in 0..=24 {
            let y = step as f32 * 10.;
            let tx = plate::tear_x(serial, y);
            let (main_right, _) = pose.map_point(plate::Piece::Main, tx, y);
            let (stub_left, _) = pose.map_point(plate::Piece::Stub, tx, y);
            assert!(stub_left - main_right > 1.5, "serial={serial} y={y}");
        }
        let legacy = Ticket {
            account: "s:u".into(),
            key: format!("t:{serial}"),
            title: "Test".into(),
            quality: "1080p".into(),
            cinema: true,
            golden: false,
            cinema_number: 0,
            stamp_seed: 0,
            rating: 0,
            note: String::new(),
            date: "24 DEC 2026".into(),
            time: "8:00 PM".into(),
            serial,
            screening: 1,
        };
        let n = legacy.display_cinema_number();
        assert!((1..=12).contains(&n));
        cinema_nums.insert(n);
    }
    assert!(left_lean > 10 && right_lean > 10);
    assert!(cinema_nums.len() >= 8);

    // Torn plate rasterizer produces the exact 2x torn canvas with multiple stamps.
    let img = plate::load_torn(
        None,
        7,
        true,
        &[StampKind::Holiday, StampKind::LateShow],
        99,
    );
    assert_eq!(img.size(0).width.0, 1560);
    assert_eq!(img.size(0).height.0, 608);

    // Opening rip halves split the exact real ticket cleanly into main + stub.
    let halves = plate::render_rip_halves(
        7,
        true,
        None,
        &[StampKind::Halloween, StampKind::Marathon],
        77,
    );
    assert_eq!(halves.main.size(0).width.0, 1124);
    assert_eq!(halves.main.size(0).height.0, 528);
    assert_eq!(halves.stub.size(0).width.0, 404);
    assert_eq!(halves.stub.size(0).height.0, 528);
}

#[test]
fn multiple_stub_stamps_never_overlap_and_stay_within_overhang_limit() {
    let sets: [&[StampKind]; 4] = [
        &[StampKind::Holiday],
        &[StampKind::Holiday, StampKind::LateShow],
        &[
            StampKind::Halloween,
            StampKind::Marathon,
            StampKind::Rewatch,
        ],
        &[
            StampKind::Holiday,
            StampKind::Marathon,
            StampKind::Rewatch,
            StampKind::LateShow,
        ],
    ];
    for set in sets {
        for seed in 1u64..=64 {
            let placed = plate::layout_stub_stamps(set, seed * 1009 + 7);
            assert_eq!(placed.len(), set.len());
            for (i, a) in placed.iter().enumerate() {
                // Never overhang more than 20% off the right, top, or bottom ticket edge.
                let over_right = (a.cx + a.hw - plate::TICKET_W).max(0.) / (2. * a.hw);
                let over_top = (a.hh - a.cy).max(0.) / (2. * a.hh);
                let over_bot = (a.cy + a.hh - plate::TICKET_H).max(0.) / (2. * a.hh);
                assert!(
                    over_right <= 0.205 && over_top <= 0.205 && over_bot <= 0.205,
                    "overhang exceeded 20%: right={over_right} top={over_top} bot={over_bot}"
                );
                assert!(a.cx >= plate::TEAR_X, "stamp crossed onto main body");
                // Pairwise rotated bounding boxes never overlap.
                let (ahw, ahh) = a.rot_extents();
                for b in placed.iter().skip(i + 1) {
                    let (bhw, bhh) = b.rot_extents();
                    let overlap_x = (a.cx - b.cx).abs() < (ahw + bhw);
                    let overlap_y = (a.cy - b.cy).abs() < (ahh + bhh);
                    assert!(
                        !(overlap_x && overlap_y),
                        "stamps overlapped for set len={} seed={seed}: {:?} vs {:?}",
                        set.len(),
                        a,
                        b
                    );
                }
            }
        }
    }
}

#[test]
fn holiday_month_stamps_milestones_and_annotations_persist() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::open(Some(dir.path().to_owned()));
    book.start("s:u", &film(), true, "4K".into(), None);
    assert_eq!(watch(&mut book, 0, 90), 1);
    let serial = book.ledger.issued[0].serial;
    book.set_annotation(serial, Some(4), Some("Unforgettable finale".into()));
    book.finish_writes().unwrap().join().unwrap();

    let reopened = Book::open(Some(dir.path().to_owned()));
    assert_eq!(reopened.ledger.issued[0].rating, 4);
    assert_eq!(reopened.ledger.issued[0].note, "Unforgettable finale");
    assert_ne!(reopened.ledger.issued[0].stamp_seed, 0);

    let make = |date: &str, time: &str, screening: usize| Ticket {
        account: "s:u".into(),
        key: "t:1".into(),
        title: "Film".into(),
        quality: "4K UHD".into(),
        cinema: true,
        golden: false,
        cinema_number: 5,
        stamp_seed: 123,
        rating: 0,
        note: String::new(),
        date: date.into(),
        time: time.into(),
        serial: 1,
        screening,
    };
    assert_eq!(
        make("03 OCT 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::Halloween)
    );
    assert_eq!(
        make("05 DEC 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::Holiday)
    );
    assert_eq!(
        make("01 JAN 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::NewYear)
    );
    assert_eq!(
        make("14 JAN 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::NewYear)
    );
    assert_eq!(make("15 JAN 2026", "9:00 PM", 1).holiday_stamp(), None);
    assert_eq!(
        make("08 FEB 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::Valentine)
    );
    assert_eq!(
        make("14 FEB 2026", "9:00 PM", 1)
            .holiday_stamp()
            .map(|s| s.kind),
        Some(StampKind::Valentine)
    );
    assert_eq!(make("07 FEB 2026", "9:00 PM", 1).holiday_stamp(), None);
    assert_eq!(make("15 FEB 2026", "9:00 PM", 1).holiday_stamp(), None);
    assert_eq!(
        make("10 JUN 2026", "11:40 PM", 2)
            .stamps(2)
            .into_iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![StampKind::Marathon, StampKind::Rewatch, StampKind::LateShow]
    );
    assert_eq!(
        make("10 JUN 2026", "1:15 PM", 1)
            .time_stamp()
            .map(|s| s.kind),
        Some(StampKind::Matinee)
    );
    assert_eq!(
        make("24 DEC 2026", "8:00 PM", 1).month_year(),
        "December 2026"
    );
}
