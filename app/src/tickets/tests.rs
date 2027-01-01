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
        Some(&plate::path(dir.path(), ticket.serial)),
        ticket.serial,
        ticket.cinema,
        None,
        1440,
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
        assert_eq!(book.ledger.issued[0].display_seat(), "A1");
        assert!(
            book.ledger.issued[0]
                .caption()
                .contains("Golden Cinema Edition")
        );
        assert!(book.ledger.issued[0].caption().contains("seat A1"));
        assert!(!book.ledger.issued[0].caption().contains("ticket 00001"));

        // A subsequent non-golden rewatch starts clean.
        movie.resume = 0.;
        book.start("s:u", &movie, true, "1080p".into(), None);
        assert_eq!(watch(&mut book, 0, 90), 1);
        assert!(!book.ledger.issued[1].golden);
        assert_ne!(book.ledger.issued[1].display_seat(), "A1");
        book.finish_writes().unwrap().join().unwrap();
    }
    let reopened = Book::open(Some(dir.path().to_owned()));
    assert!(reopened.ledger.issued[0].golden);
    assert_eq!(reopened.ledger.issued[0].display_seat(), "A1");
    assert!(!reopened.ledger.issued[1].golden);
    assert!(!reopened.ledger.issued[1].seat.is_empty());

    // Legacy JSON without the `golden` or `seat` fields still deserializes cleanly.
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
    let legacy_seat = parsed.issued[0].display_seat();
    let row = legacy_seat.chars().next().unwrap();
    let num: u8 = legacy_seat[1..].parse().unwrap();
    assert!(
        ('C'..='L').contains(&row),
        "unexpected row in {legacy_seat}"
    );
    assert!((3..=22).contains(&num), "unexpected num in {legacy_seat}");
}

#[cfg(debug_assertions)]
fn ticket_book_with_film(
    cx: &mut gpui::TestAppContext,
) -> (Entity<Session>, &mut gpui::VisualTestContext) {
    let (server, worker) = crate::jellyfin::syncplay::mock_room_server(0);
    worker.join().unwrap();
    let (view, cx) = crate::tests::setup(cx);
    view.update(cx, |session, cx| {
        session
            .tickets
            .start(&server.id, &film(), true, "2160p".into(), None);
        assert_eq!(watch(&mut session.tickets, 0, 90), 1);
        session.library.push_account_for_test(server);
        session.go(PageId::Tickets, cx);
    });
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    (view, cx)
}

#[cfg(debug_assertions)]
fn draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|w, app| w.draw(app).clear(app));
    cx.run_until_parked();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn ticket_notes_hug_short_text_and_stay_within_the_card(cx: &mut gpui::TestAppContext) {
    let (view, cx) = ticket_book_with_film(cx);
    view.update(cx, |v, _| {
        let ticket = &mut v.tickets.ledger.issued[0];
        ticket.rating = 5;
        ticket.note = "??".into();
    });
    draw(cx);
    draw(cx);
    let card = cx.debug_bounds("ticket-card-1").unwrap();
    let short = cx.debug_bounds("ticket-note-bubble").unwrap();
    assert!(short.size.width > px(0.));
    assert!(short.size.width < card.size.width * 0.55);
    assert!(short.right() < card.center().x);
    cx.simulate_click(short.center(), Default::default());
    draw(cx);
    assert!(cx.debug_bounds("ticket-inspect-modal").is_none());

    view.update(cx, |v, cx| {
        v.tickets.ledger.issued[0].note = "A great night!".repeat(10);
        cx.notify();
    });
    draw(cx);
    let long = cx.debug_bounds("ticket-note-bubble").unwrap();
    assert!(long.size.width > short.size.width);
    assert!(long.size.width <= card.size.width);
    assert!(long.left() >= card.left() && long.right() <= card.right());

    view.update(cx, |v, cx| {
        v.tickets.ledger.issued[0].note = " \t\n ".into();
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("ticket-note-bubble").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn ticket_hover_lifts_only_the_artwork_and_respects_reduced_motion(cx: &mut gpui::TestAppContext) {
    let (view, cx) = ticket_book_with_film(cx);
    view.update(cx, |v, _| {
        let ticket = &mut v.tickets.ledger.issued[0];
        ticket.rating = 5;
        ticket.note = "Fattoush".into();
    });
    draw(cx);
    draw(cx);
    let slot = cx.debug_bounds("ticket-card-1").unwrap();
    let note = cx.debug_bounds("ticket-note-bubble").unwrap();
    cx.simulate_mouse_move(slot.center(), None, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.tickets.hover_motion[&1].hovered));
    assert_eq!(cx.debug_bounds("ticket-art-1"), Some(slot));

    // Reduced motion settled the hover immediately. Re-enable motion to
    // check the lifted position without sleeping through an animation.
    cx.update(|w, app| {
        HikUiState::set_reduced_motion(app, false);
        app.update_global::<HikUiState, _>(|ui, _| ui.os_reduced_motion = false);
        w.refresh();
    });
    draw(cx);
    let lifted = cx.debug_bounds("ticket-art-1").unwrap();
    assert!(lifted.top() < slot.top());
    assert_eq!(lifted.left(), slot.left());
    assert_eq!(lifted.size, slot.size);
    assert_eq!(cx.debug_bounds("ticket-card-1"), Some(slot));
    assert_eq!(cx.debug_bounds("ticket-note-bubble"), Some(note));

    cx.update(|_, app| HikUiState::set_reduced_motion(app, true));
    let outside = gpui::point(px(1.), px(1.));
    cx.simulate_mouse_down(slot.center(), gpui::MouseButton::Left, Default::default());
    cx.simulate_mouse_move(outside, Some(gpui::MouseButton::Left), Default::default());
    cx.simulate_mouse_up(outside, gpui::MouseButton::Left, Default::default());
    draw(cx);
    assert_eq!(cx.debug_bounds("ticket-art-1"), Some(slot));
    assert_eq!(cx.debug_bounds("ticket-note-bubble"), Some(note));
    assert!(view.read_with(cx, |v, _| v.tickets.hover_motion.is_empty()));
    assert!(cx.debug_bounds("ticket-inspect-modal").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn small_stubs_wrap_titles_and_keep_the_detail_image_separate(cx: &mut gpui::TestAppContext) {
    let (view, cx) = ticket_book_with_film(cx);
    let title = "The Only Living Pickpocket in New York";
    view.update(cx, |session, _| {
        session.tickets.ledger.issued[0].title = title.into();
    });
    draw(cx);
    draw(cx);
    let card = cx.debug_bounds("ticket-card-1").unwrap();
    cx.update(|w, app| {
        let book = &view.read(app).tickets;
        let mut ticket = book.ledger.issued[0].clone();
        for width in [344., 352., 584.] {
            let line = ticket.title_layout(width / plate::TORN_W, w).unwrap();
            assert_eq!(line.text.as_ref(), title.to_uppercase());
            assert_eq!(line.row_count(), 2);
            assert!(line.font_size() >= px(12.));
            assert!(line.content_width() <= line.wrap_width.unwrap());
        }
        ticket.title = "Sunshine".into();
        let short = ticket.title_layout(352. / plate::TORN_W, w).unwrap();
        assert_eq!(short.row_count(), 1);
        assert!(short.font_size() >= px(19.));
        ticket.title = "Été\n夜の映画 ".repeat(20);
        let long = ticket.title_layout(352. / plate::TORN_W, w).unwrap();
        assert!(long.text.ends_with('…') && long.row_count() <= 2);
        assert!(w.debug_a11y_tree_json().unwrap().contains(title));
    });

    cx.simulate_click(card.center(), Default::default());
    draw(cx);
    assert!(cx.debug_bounds("ticket-back-face").is_some());
    let flip = cx.debug_bounds("ticket-flip-btn").unwrap();
    cx.simulate_click(flip.center(), Default::default());
    draw(cx);
    draw(cx);
    let front = cx.debug_bounds("ticket-front-face").unwrap();
    cx.update(|w, app| {
        let cache = view.read(app).tickets.plates.borrow();
        for (target, bounds) in [(PlateView::Book, card), (PlateView::Detail, front)] {
            let (_, image) = cache
                .images
                .iter()
                .find(|(key, _)| key.view == target)
                .unwrap();
            let width = (bounds.size.width.as_f32() * w.scale_factor()).round() as i32;
            assert_eq!(image.size(0).width.0, width);
        }
    });

    let close = cx.debug_bounds("ticket-modal-close").unwrap();
    cx.simulate_click(close.center(), Default::default());
    draw(cx);
    assert!(cx.debug_bounds("ticket-inspect-modal").is_none());
    cx.update(|w, app| {
        HikUiState::set_theme(app, hik_gpui::tokens::ThemeId::Daylight);
        w.set_scale_factor(2.);
    });
    draw(cx);
    draw(cx);
    let resized = cx.debug_bounds("ticket-card-1").unwrap();
    assert_eq!(resized.size.width, card.size.width);
    cx.update(|_, app| {
        let cache = view.read(app).tickets.plates.borrow();
        let mut fits = cache
            .images
            .iter()
            .filter(|(key, _)| key.view == PlateView::Book);
        let (_, image) = fits.next().unwrap();
        assert_eq!(
            image.size(0).width.0,
            (card.size.width.as_f32() * 2.) as i32
        );
        assert!(fits.next().is_none());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn golden_ticket_sparkles_change_without_hovering(cx: &mut gpui::TestAppContext) {
    let (view, cx) = ticket_book_with_film(cx);
    cx.update(|_, app| {
        HikUiState::set_reduced_motion(app, false);
        app.update_global::<HikUiState, _>(|ui, _| ui.os_reduced_motion = false);
        view.update(app, |v, cx| {
            v.tickets.ledger.issued[0].golden = true;
            v.tickets.sparkles.epoch -= Duration::from_secs(10);
            cx.notify();
        });
    });
    draw(cx);
    draw(cx);
    let highlights = |cx: &mut gpui::VisualTestContext| {
        let card = cx.debug_bounds("ticket-card-1").unwrap();
        cx.update(|w, app| {
            assert!(view.read(app).tickets.hovered_serial.is_none());
            w.painted_quads()
                .into_iter()
                .filter_map(|q| {
                    let center = q.bounds.center().map(|v| px(v.as_f32() / w.scale_factor()));
                    let color = q.background.as_solid()?;
                    (card.contains(&center) && color.l == 1. && color.a > 0. && color.a < 1.)
                        .then_some(color.a)
                })
                .collect::<Vec<_>>()
        })
    };
    let before = highlights(cx);
    assert!(!before.is_empty());
    view.update(cx, |v, _| {
        v.tickets.sparkles.epoch -= Duration::from_secs(1)
    });
    draw(cx);
    assert_ne!(before, highlights(cx));

    let pending = view.read_with(cx, |v, _| v.tickets.sparkles.pending.clone());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.background_executor
        .advance_clock(Duration::from_millis(60));
    cx.run_until_parked();
    assert!(pending.borrow().is_empty());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    assert!(
        !pending.borrow().is_empty(),
        "restore resumes the sparkle without input"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn only_visible_golden_tickets_share_a_capped_tick(cx: &mut gpui::TestAppContext) {
    struct Stubs {
        ticket: Ticket,
        book: Book,
        clipped: bool,
        draws: usize,
    }
    impl gpui::Render for Stubs {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.draws += 1;
            let mut row = div().flex().w_full().h(px(180.)).overflow_hidden();
            for (i, view) in [PlateView::Sidebar, PlateView::Book, PlateView::Detail]
                .into_iter()
                .enumerate()
            {
                let mut ticket = self.ticket.clone();
                ticket.serial = i + 1;
                row = row.child(
                    div()
                        .relative()
                        .w(px(240.))
                        .h(px(120.))
                        .when(self.clipped, |el| el.top(px(500.)))
                        .child(ticket.render_ticket(
                            None,
                            self.book.sparkles.clone(),
                            view,
                            None,
                            vec![],
                            self.book.plates.clone(),
                        )),
                );
            }
            row
        }
    }
    let mut book = Book::new();
    book.start("s:u", &film(), true, "2160p".into(), None);
    assert_eq!(watch(&mut book, 0, 90), 1);
    let mut ticket = book.ledger.issued.remove(0);
    ticket.golden = true;
    let pending = book.sparkles.pending.clone();
    cx.update(|app| {
        HikUiState::set_reduced_motion(app, false);
        app.update_global::<HikUiState, _>(|ui, _| ui.os_reduced_motion = false);
    });
    let (view, cx) = cx.add_window_view(|_, _| Stubs {
        ticket,
        book,
        clipped: false,
        draws: 0,
    });
    cx.simulate_resize(gpui::size(px(820.), px(420.)));
    draw(cx);
    draw(cx);
    let advance = |cx: &mut gpui::VisualTestContext, ms| {
        cx.background_executor
            .advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    assert_eq!(pending.borrow().len(), 1);
    cx.update(|w, app| assert_eq!(w.simulate_next_frame(app), 0));
    let draws = view.read_with(cx, |v, _| v.draws);
    advance(cx, 20);
    assert_eq!(view.read_with(cx, |v, _| v.draws), draws);
    advance(cx, 40);
    assert_eq!(view.read_with(cx, |v, _| v.draws), draws + 1);

    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    advance(cx, 60);
    draw(cx);
    assert!(pending.borrow().is_empty());
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    draw(cx);
    assert_eq!(pending.borrow().len(), 1);
    cx.update(|_, app| HikUiState::set_reduced_motion(app, true));
    draw(cx);
    advance(cx, 60);
    assert!(pending.borrow().is_empty());
    cx.update(|_, app| HikUiState::set_reduced_motion(app, false));
    view.update(cx, |v, _| v.clipped = true);
    draw(cx);
    advance(cx, 60);
    assert!(pending.borrow().is_empty());
    view.update(cx, |v, _| {
        v.clipped = false;
        v.ticket.golden = false;
    });
    draw(cx);
    assert!(pending.borrow().is_empty());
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
            seat: String::new(),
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
    let img = plate::load(
        None,
        7,
        true,
        Some((&[StampKind::Holiday, StampKind::LateShow], 99)),
        1560,
    );
    assert_eq!(img.size(0).width.0, 1560);
    assert_eq!(img.size(0).height.0, 608);

    // Opening rip halves build multi-frame sprites cleanly for every random rip style.
    for style in TicketRipStyle::ALL {
        let halves = plate::render_rip_halves(
            7,
            true,
            8,
            "G12",
            "4K UHD",
            style,
            None,
            &[StampKind::Halloween, StampKind::Marathon],
            77,
            1.0,
        );
        assert_eq!(halves.main_frames, plate::RIP_MAIN_FRAMES);
        assert!(halves.stub_frames >= 13, "{style:?}");
        assert_eq!(halves.main.size(0).width.0, plate::RIP_MAIN_W as i32);
        assert_eq!(halves.main.size(0).height.0, plate::RIP_MAIN_H as i32);
        assert_eq!(halves.stub.size(0).width.0, plate::RIP_STUB_W as i32);
        assert_eq!(halves.stub.size(0).height.0, plate::RIP_STUB_H as i32);
    }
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
        seat: "G12".into(),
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

#[cfg(debug_assertions)]
#[gpui::test]
fn empty_ticket_book_marquee_is_horizontally_centered(cx: &mut gpui::TestAppContext) {
    let (server, worker) = crate::jellyfin::syncplay::mock_room_server(0);
    worker.join().unwrap();
    let (view, cx) = crate::tests::setup(cx);
    view.update(cx, |session, cx| {
        session.library.push_account_for_test(server);
        session.go(PageId::Tickets, cx);
    });
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    draw(cx);

    let book = cx.debug_bounds("ticket-book").unwrap();
    let empty = cx.debug_bounds("ticket-empty").unwrap();
    assert!(book.size.width > empty.size.width);
    assert!(
        (empty.center().x - book.center().x).abs() <= px(1.5),
        "expected empty marquee centered in ticket-book: empty={empty:?}, book={book:?}"
    );
}

#[test]
fn standard_ticket_barcode_bars_are_straight_uniform_and_separated() {
    for dpr in [1.0_f32, 1.5, 2.0] {
        for scale in [0.27_f32, 0.44, 0.62, 0.75] {
            for serial in [1usize, 2, 7, 42] {
                let pose = plate::TearPose::for_ticket(serial);
                let bars = Ticket::barcode_bars(
                    serial,
                    gpui::point(px(12.5), px(8.25)),
                    scale,
                    Some(pose),
                    dpr,
                );
                assert!(!bars.is_empty());
                let first_top = bars[0].origin.y;
                let first_h = bars[0].size.height;
                assert!(first_h > px(0.));
                for pair in bars.windows(2) {
                    assert_eq!(pair[0].origin.y, first_top);
                    assert_eq!(pair[1].origin.y, first_top);
                    assert_eq!(pair[0].size.height, first_h);
                    assert_eq!(pair[1].size.height, first_h);
                    assert!(
                        pair[1].left() - pair[0].right() >= px(0.95 / dpr),
                        "bars overlapped or touched: dpr={dpr} scale={scale} serial={serial} {:?} vs {:?}",
                        pair[0],
                        pair[1]
                    );
                }
            }
        }
    }
}

#[test]
fn cinema_seat_assignment_persists_on_ticket_and_rip_preview() {
    let mut book = Book::new();
    book.start("s:u", &film(), true, "2160p".into(), None);
    book.set_cinema_seat(8, "H14".into());
    let preview = book.rip_preview("The Last Tram", 8, "H14", false);
    assert_eq!(preview.ticket.display_cinema_number(), 8);
    assert_eq!(preview.ticket.display_seat(), "H14");
    assert_eq!(watch(&mut book, 0, 90), 1);
    assert_eq!(book.ledger.issued[0].display_cinema_number(), 8);
    assert_eq!(book.ledger.issued[0].display_seat(), "H14");
}
