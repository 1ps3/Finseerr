use super::*;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

#[test]
fn summary_reports_only_the_selected_seasons() {
    assert_eq!(label(&[2]), "Season 2");
    assert_eq!(label(&[1, 3, 4, 5, 9]), "Seasons 1, 3–5, 9");
}

#[gpui::test]
fn review_resets_per_destination_and_posts_only_explicit_seasons(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let show = json!({"id":8, "name":"Series", "seasons":[
        {"seasonNumber":1,"episodeCount":8},{"seasonNumber":2,"episodeCount":5},
        {"seasonNumber":3,"episodeCount":10}
    ]});
    let mut first = show.clone();
    first["mediaInfo"] = json!({"status":4,"seasons":[{"seasonNumber":2,"status":5}]});
    let mut servers = vec![];
    for (i, title) in [first, show].into_iter().enumerate() {
        let mut replies = vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (200, "", title.clone()),
        ];
        if i == 1 {
            replies.extend([
                (200, "", title.clone()),
                (200, "", title),
                (201, "", json!({"id":12})),
            ]);
        }
        let (url, worker) = crate::seerr::tests::mock(replies);
        servers.push(worker);
        let client = Seerr::login(&url, "tester", "test", false).unwrap();
        cx.update(|_, app| {
            view.update(app, |v, _| {
                let mut conn = Connection::new(client, "tester".into(), String::new());
                conn.label = format!("Server {i}");
                v.catalog.connections.push(conn);
            })
        });
    }
    cx.simulate_resize(WindowSpec::DESKTOP_MIN_SIZE);
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|w, app| w.draw(app).clear(app));
    };
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let point = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_click(point, Default::default());
        draw(cx);
    };
    let request = Request {
        title: "Series".into(),
        id: 8,
        tv: true,
    };
    let open = |cx: &mut VisualTestContext| {
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Details, cx);
                v.review_request(request.clone(), w, cx);
            })
        });
        draw(cx);
    };
    let check = |cx: &mut VisualTestContext, expected: &[u32], state: CheckboxState| {
        view.read_with(cx, |v, cx| {
            let picker = v
                .catalog
                .seasons
                .as_ref()
                .unwrap_or_else(|| panic!("Missing seasons {:?}", v.error));
            assert_eq!(picker.selected(cx), expected);
            assert_eq!(picker.all.read(cx).state(), state);
        });
    };
    open(cx);
    check(cx, &[], CheckboxState::Unchecked);
    click(cx, "request-confirm");
    click(cx, "season-2");
    check(cx, &[], CheckboxState::Unchecked);
    click(cx, "season-1");
    check(cx, &[1], CheckboxState::Mixed);
    click(cx, "all-seasons");
    check(cx, &[1, 3], CheckboxState::Checked);
    click(cx, "all-seasons");
    check(cx, &[], CheckboxState::Unchecked);
    click(cx, "season-3");
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let value = Catalog::connection_value(&v.catalog.connections[1]);
            v.catalog.destination.update(cx, |select, cx| {
                select.set_by_value(&value, cx);
                cx.emit(SelectChanged(select.selected().unwrap()));
            });
        })
    });
    draw(cx);
    check(cx, &[], CheckboxState::Unchecked);
    click(cx, "all-seasons");
    check(cx, &[1, 2, 3], CheckboxState::Checked);
    click(cx, "request-cancel");
    cx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.catalog.pending.is_none() && v.catalog.sent.is_empty());
            v.catalog.active = 1;
        })
    });
    open(cx);
    check(cx, &[], CheckboxState::Unchecked);
    click(cx, "season-2");
    click(cx, "request-confirm");
    assert!(view.read_with(cx, |v, _| v.catalog.sent.get(&(1, true, 8))
        == Some(&vec![2])));
    let second = servers.pop().unwrap().join().unwrap();
    assert_eq!(
        second.last().unwrap().1,
        json!({"mediaType":"tv","mediaId":8,"seasons":[2]})
    );
    assert_eq!(
        second
            .iter()
            .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
            .count(),
        1
    );
    assert!(
        servers
            .pop()
            .unwrap()
            .join()
            .unwrap()
            .iter()
            .all(|(h, _)| !h.starts_with("POST /seerr/api/v1/request "))
    );
}
