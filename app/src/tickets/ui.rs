use super::*;
use gpui::{Bounds, Pixels, TextAlign, TextRun, canvas, font, point, rgb};
use std::collections::HashMap;

const WHITE: u32 = 0xfff0cc;
const GOLD: u32 = 0xe7c78c;

// Decode off the UI thread. A missing plate can be rebuilt from the ledger
// without replacing either the original file or the ticket itself.
#[derive(gpui::IntoElement)]
struct TicketPlate {
    path: PathBuf,
    serial: usize,
    cinema: bool,
}

impl RenderOnce for TicketPlate {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let image = window.use_keyed_state(
            ("ticket-art", self.serial),
            cx,
            |window, cx: &mut Context<Option<Arc<gpui::RenderImage>>>| {
                let work = cx
                    .background_executor()
                    .spawn(async move { plate::load(&self.path, self.serial, self.cinema) });
                cx.spawn_in(window, async move |this, cx| {
                    let image = work.await;
                    let _ = cx.update(|window, cx| {
                        let _ = this.update(cx, |slot, cx| {
                            *slot = Some(image);
                            cx.notify();
                        });
                        window.refresh();
                    });
                })
                .detach();
                cx.on_release(|slot, cx| {
                    if let Some(art) = slot.take() {
                        cx.drop_image(art, None);
                    }
                })
                .detach();
                None
            },
        );
        div()
            .absolute()
            .inset_0()
            .when_some(image.read(cx).as_ref(), |el, art| {
                el.child(img(art.clone()).size_full())
            })
    }
}

impl Ticket {
    fn caption(&self) -> String {
        format!(
            "{}, {} screening {}, {} at {}, {}, ticket {:05}",
            self.title,
            if self.cinema {
                "Cinema Edition"
            } else {
                "standard"
            },
            self.screening,
            self.date,
            self.time,
            self.quality,
            self.serial
        )
    }

    fn paint(&self, bounds: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let scale = (bounds.size.width.as_f32() / 720.).min(bounds.size.height.as_f32() / 240.);
        if scale <= 0. {
            return;
        }
        let mut label = |text: &str,
                         x: f32,
                         y: f32,
                         size: f32,
                         max: f32,
                         serif: bool,
                         color: u32,
                         left: bool| {
            let text: gpui::SharedString = text.replace(['\n', '\r'], " ").into();
            let run = TextRun {
                len: text.len(),
                font: font(if serif { "Georgia" } else { "Arial" }).bold(),
                color: rgb(color).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = [run];
            let mut height = size * scale;
            let mut line = w
                .text_system()
                .shape_line(text.clone(), px(height), &runs, None);
            let limit = max * scale;
            if line.width.as_f32() > limit {
                height *= limit / line.width.as_f32();
                line = w.text_system().shape_line(text, px(height), &runs, None);
            }
            let width = line.width.as_f32();
            let origin = bounds.origin
                + point(
                    px(if left {
                        x * scale
                    } else {
                        x * scale - width * 0.5
                    }),
                    px(y * scale - height * 0.65),
                );
            let _ = line.paint(origin, px(height * 1.30), TextAlign::Left, None, w, cx);
        };
        if self.cinema {
            label(
                "C I N E M A   E D I T I O N",
                270.,
                45.,
                13.,
                184.,
                false,
                WHITE,
                false,
            );
            label(
                &self.title.to_uppercase(),
                270.,
                117.,
                44.,
                418.,
                true,
                WHITE,
                false,
            );
            label(
                &format!("{}     ✦     {}", self.date, self.time),
                270.,
                193.,
                15.,
                381.,
                false,
                WHITE,
                false,
            );
            label("SCREENING", 628., 49., 13., 108., false, GOLD, false);
            label(
                &format!("{:02}", self.screening),
                628.,
                83.,
                52.,
                103.,
                true,
                WHITE,
                false,
            );
            label("✦", 628., 121., 17., 28., false, GOLD, false);
            label("TICKET", 628., 148., 13., 100., false, GOLD, false);
            label(
                &format!("{:05}", self.serial),
                628.,
                168.,
                21.,
                105.,
                false,
                WHITE,
                false,
            );
            label(&self.quality, 628., 199., 14., 100., false, GOLD, false);
        } else {
            label(&self.title, 31., 87., 48., 386., true, 0xffffff, true);
            label(&self.quality, 33., 134., 17., 229., false, 0xdce4ef, true);
            label(
                &format!("{}     {}", self.date, self.time),
                33.,
                193.,
                18.,
                328.,
                false,
                0xffffff,
                true,
            );
            label("SCREENING", 630., 39., 14., 127., false, 0xe4dcd2, false);
            label(
                &format!("{:02}", self.screening),
                630.,
                91.,
                74.,
                130.,
                false,
                0xffffff,
                false,
            );
            label(
                &format!("Nº  {:05}", self.serial),
                630.,
                201.,
                16.,
                138.,
                false,
                0xffffff,
                false,
            );
        }
    }

    fn element(&self, dir: Option<&Path>) -> impl IntoElement + use<> {
        let ticket = self.clone();
        let path = dir.map(|d| plate::path(d, self.serial));
        let surface = div()
            .id(("ticket", self.serial))
            .role(gpui::Role::Group)
            .aria_label(self.caption())
            .relative()
            .w_full()
            .max_w(px(720.))
            .aspect_ratio(3.)
            .flex_none()
            .child(
                div()
                    .absolute()
                    .inset(px(8.))
                    .bg(rgb(if self.cinema { 0x091e20 } else { 0x0b1726 }))
                    .rounded(px(6.)),
            );
        surface
            .when_some(path, |el, path| {
                el.child(TicketPlate {
                    path,
                    serial: ticket.serial,
                    cinema: ticket.cinema,
                })
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| ticket.paint(bounds, w, cx),
                )
                .absolute()
                .inset_0(),
            )
    }
}

impl Session {
    pub(crate) fn sidebar_ticket_section(
        &self,
        width: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        if !self.preferences.snapshot().sidebar_ticket {
            return None;
        }
        let book = &self.tickets;
        let accounts = self.library.servers();
        let ticket = book
            .ledger
            .issued
            .iter()
            .rev()
            .find(|ticket| accounts.iter().any(|s| s.id == ticket.account))?;
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let dir = book
            .dir
            .as_deref()
            .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
        let height = (width / 3.0).round().max(54.);
        let glow: gpui::Hsla = if ticket.cinema {
            rgb(GOLD).into()
        } else {
            t.slider_accent
        };
        let card = HikInteractiveCard::new(format!("rail-ticket-{}", ticket.serial), px(width))
            .height(px(height))
            .radius(px(8.))
            .border(false)
            .tint(CardTint::Off)
            .glow_accent(glow)
            .aria_label(format!("Latest ticket: {}", ticket.caption()))
            .media(
                CardMedia::element(ticket.element(dir))
                    .height(px(height))
                    .inset(px(0.))
                    .radius(px(8.))
                    .fade(0.),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("tickets", cx));
                v.go(PageId::Tickets, cx);
                cx.notify();
            }));
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .debug_selector(|| "rail-ticket".into())
                .child(hik_divider(t))
                .child(
                    HikDisclosure::section("rail-ticket-section", "Latest ticket")
                        .open(self.rail_ticket_open.open)
                        .on_toggle(cx.listener(|v, _, _, cx| {
                            v.rail_ticket_open.toggle();
                            cx.notify();
                        }))
                        .content(div().pt(px(6.)).child(card)),
                ),
        )
    }

    pub(crate) fn ticket_screen(
        &self,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        if self
            .tickets
            .writer
            .as_ref()
            .is_some_and(|j| !j.is_finished())
        {
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        }
        ShellContent::new(self.ticket_body(t, cx))
    }

    pub(crate) fn ticket_body(&self, t: &HikTheme, cx: &Context<Self>) -> impl IntoElement + use<> {
        let book = &self.tickets;
        let accounts = self.library.servers();
        let mut all_groups: Vec<Vec<&Ticket>> = vec![];
        let mut index = HashMap::new();
        for ticket in book.ledger.issued.iter().rev() {
            if !accounts.iter().any(|s| s.id == ticket.account) {
                continue;
            }
            let group = *index
                .entry((&ticket.account, &ticket.key))
                .or_insert_with(|| {
                    all_groups.push(Vec::new());
                    all_groups.len() - 1
                });
            all_groups[group].push(ticket);
        }

        let groups: Vec<Vec<&Ticket>> = all_groups
            .into_iter()
            .filter_map(|group| {
                let filtered: Vec<&Ticket> = group
                    .into_iter()
                    .filter(|ticket| {
                        let edition_ok = match book.filter {
                            TicketFilter::All => true,
                            TicketFilter::Cinema => ticket.cinema,
                            TicketFilter::Standard => !ticket.cinema,
                        };
                        let query_ok = book.query.is_empty()
                            || ticket.title.to_lowercase().contains(&book.query)
                            || ticket.date.to_lowercase().contains(&book.query)
                            || ticket.quality.to_lowercase().contains(&book.query);
                        edition_ok && query_ok
                    })
                    .collect();
                (!filtered.is_empty()).then_some(filtered)
            })
            .collect();

        let owner = cx.weak_entity();
        let current_width = book.canvas_width;
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let width = bounds.size.width.as_f32();
                if width > 180. && (width - current_width).abs() > 2. {
                    let owner = owner.clone();
                    w.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if (v.tickets.canvas_width - width).abs() > 2. {
                                v.tickets.canvas_width = width;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(0.));

        let mut root = div()
            .id("ticket-book")
            .role(gpui::Role::Group)
            .aria_label("Ticket Book")
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(t.text_primary)
            .child(measure);

        if book.edition_control.is_some() || book.search_control.is_some() {
            let mut controls = Page::row().justify_between();
            if let Some(edition) = &book.edition_control {
                controls = controls.child(edition.clone());
            }
            if let Some(search) = &book.search_control {
                controls = controls.child(div().w(px(210.)).max_w_full().child(search.clone()));
            }
            root = root.child(controls);
        }

        if book.failed.load(Ordering::Acquire) {
            root = root.child(
                HikBanner::new(
                    "ticket-warning",
                    "The Ticket Book could not read or save all local data. Check your profile folder and available disk space.",
                )
                .tone(BannerTone::Warn),
            );
        }

        if groups.is_empty() {
            let empty = if book.query.is_empty() && book.filter == TicketFilter::All {
                HikEmptyState::new("ticket-empty", "Your first ticket awaits").description(
                    "Watch 90% of a movie in FinSeerr to collect a ticket. Resume later and your watched portions still count.",
                )
            } else {
                HikEmptyState::new("ticket-empty-filtered", "No matching tickets")
                    .description("Try switching the edition filter or clearing the search box.")
            };
            return root.child(empty);
        }

        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let gap = 16.;
        let (cols, raw_card_w) = crate::browse::dynamic_grid(current_width, 301., 240., 460., gap);
        let card_w = if cols == 1 && current_width.is_finite() && current_width > 0. {
            current_width.floor().max(240.)
        } else {
            raw_card_w
        };
        let card_h = (card_w / 3.0).round();

        let mut cards: Vec<gpui::AnyElement> = Vec::new();
        for group in groups {
            let latest = group[0];
            let key = (latest.account.clone(), latest.key.clone());
            let open = book.expanded.contains(&key);
            let total_screenings = group.len();
            for (idx, &ticket) in group
                .iter()
                .take(if open { total_screenings } else { 1 })
                .enumerate()
            {
                let dir = book
                    .dir
                    .as_deref()
                    .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
                let glow: gpui::Hsla = if ticket.cinema {
                    rgb(GOLD).into()
                } else {
                    t.slider_accent
                };
                let mut card =
                    HikInteractiveCard::new(format!("ticket-card-{}", ticket.serial), px(card_w))
                        .height(px(card_h))
                        .radius(px(10.))
                        .tint(CardTint::Off)
                        .glow_accent(glow)
                        .aria_label(ticket.caption())
                        .media(
                            CardMedia::element(ticket.element(dir))
                                .height(px(card_h))
                                .inset(px(0.))
                                .radius(px(10.))
                                .fade(0.),
                        );
                if total_screenings > 1 && idx == 0 {
                    let badge_label = if open {
                        format!("{total_screenings}× · Hide")
                    } else {
                        format!("{total_screenings}×")
                    };
                    card = card.top_left_badge(
                        div()
                            .rounded_full()
                            .px(px(7.))
                            .py(px(2.))
                            .bg(gpui::black().opacity(0.76))
                            .border_1()
                            .border_color(rgb(GOLD).opacity(0.6))
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(GOLD))
                            .child(badge_label),
                    );
                    let toggle_key = key.clone();
                    card = card.on_click(cx.listener(move |v, _, _, cx| {
                        if !v.tickets.expanded.remove(&toggle_key) {
                            v.tickets.expanded.insert(toggle_key.clone());
                        }
                        cx.notify();
                    }));
                }
                cards.push(card.into_any_element());
            }
        }

        let mut rows = div().w_full().min_w_0().flex().flex_col().gap(px(gap));
        let mut iter = cards.into_iter();
        loop {
            let batch: Vec<_> = iter.by_ref().take(cols).collect();
            if batch.is_empty() {
                break;
            }
            rows = rows.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(gap))
                    .children(batch),
            );
        }

        root.child(rows)
    }
}
