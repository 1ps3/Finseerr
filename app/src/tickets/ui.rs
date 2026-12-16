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
        let mut groups: Vec<Vec<&Ticket>> = vec![];
        let mut index = HashMap::new();
        let mut count = 0;
        for ticket in book.ledger.issued.iter().rev() {
            if !accounts.iter().any(|s| s.id == ticket.account) {
                continue;
            }
            let group = *index
                .entry((&ticket.account, &ticket.key))
                .or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
            groups[group].push(ticket);
            count += 1;
        }
        let label = format!(
            "{count} ticket{} · On this device",
            if count == 1 { "" } else { "s" }
        );
        let mut list = div().w_full().flex().flex_col().items_center().gap(px(24.));
        if book.failed.load(Ordering::Acquire) {
            list=list.child(HikBanner::new("ticket-warning","The Ticket Book could not read or save all local data. Check your profile folder and available disk space.").tone(BannerTone::Warn));
        }
        if groups.is_empty() {
            list=list.child(HikEmptyState::new("ticket-empty","Your first ticket awaits")
                .description("Watch 90% of a movie in FinSeerr to collect a ticket. Resume later and your watched portions still count."));
        }
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        for group in groups {
            let latest = group[0];
            let key = (latest.account.clone(), latest.key.clone());
            let open = book.expanded.contains(&key);
            let mut stack = div()
                .w_full()
                .max_w(px(720.))
                .flex()
                .flex_col()
                .gap(px(10.));
            for &ticket in group.iter().take(if open { group.len() } else { 1 }) {
                let dir = book
                    .dir
                    .as_deref()
                    .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
                stack = stack.child(ticket.element(dir));
            }
            if group.len() > 1 {
                let action = if open {
                    "Collapse screenings".to_owned()
                } else {
                    format!("Show all {} screenings", group.len())
                };
                stack = stack.child(
                    Page::row().justify_end().child(
                        HikButton::new(format!("show-tickets-{}", latest.serial), action.clone())
                            .small(true)
                            .aria_label(format!("{action} for {}", latest.title))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if !v.tickets.expanded.remove(&key) {
                                    v.tickets.expanded.insert(key.clone());
                                }
                                cx.notify();
                            })),
                    ),
                );
            }
            list = list.child(stack);
        }
        Page::new(
            "ticket-book",
            "Ticket Book",
            PageHeader::new("Ticket Book").trailing(
                div()
                    .text_size(px(13.))
                    .text_color(t.text_secondary)
                    .child(label),
            ),
        )
        .content(list, t)
    }
}
