use super::*;
impl Discovery {
    pub(super) fn search_input(w: &mut Window, cx: &mut Context<Session>) -> Entity<HikSearch> {
        let field = cx.new(|cx| {
            HikSearch::new(
                "search-discovery",
                "Search movies and TV",
                "",
                "Search movies and TV",
                cx,
            )
        });
        cx.subscribe_in(&field, w, |v, _, e: &TextInputChanged, w, cx| {
            v.search_discovery(&e.0, false, w, cx)
        })
        .detach();
        cx.subscribe_in(&field, w, |v, _, e: &SearchSubmitted, w, cx| {
            v.search_discovery(&e.0, true, w, cx)
        })
        .detach();
        field
    }
}

impl Session {
    pub(super) fn discovery_accounts(&mut self, cx: &App) -> data::Accounts {
        let selected = self
            .discovery
            .jelly
            .read(cx)
            .selected()
            .and_then(|s| s.value.strip_prefix("server:").map(str::to_owned));
        self.library
            .servers()
            .into_iter()
            .enumerate()
            .filter(|(_, s)| selected.as_deref().is_none_or(|id| s.id == id))
            .map(|(i, s)| {
                let cache = self
                    .discovery
                    .indexes
                    .entry(s.id.clone())
                    .or_default()
                    .clone();
                (i, s, cache)
            })
            .collect()
    }

    pub(crate) fn trailer_sources(
        &mut self,
        diagnostics: crate::trailers::Diagnostics,
    ) -> crate::trailers::Sources {
        let servers = self
            .library
            .servers()
            .into_iter()
            .map(|server| {
                let index = self
                    .discovery
                    .indexes
                    .entry(server.id.clone())
                    .or_default()
                    .clone();
                (server, Some(index))
            })
            .collect();
        crate::trailers::Sources::new(servers, diagnostics)
    }

    // Keep the last complete page alive while typing. Only a matching response
    // from this exact account, tab and input may replace it.
    pub(crate) fn search_discovery(
        &mut self,
        text: &str,
        immediate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Discovery {
            return;
        }
        if self.reel.active() {
            self.reel.clear(cx);
        }
        self.discovery.showdown = None;
        self.discovery.search_job = None;
        self.discovery.search_note = None;
        cx.notify();
        let text = text.trim().to_owned();
        if text == self.discovery.query {
            return;
        }
        if text.is_empty() {
            self.fetch_discovery(1, false, w, cx);
            return;
        }
        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            return;
        };
        let accounts = self.discovery_accounts(cx);
        let filters = self.discovery.applied.clone();
        let epoch = self.epoch;
        let executor = cx.background_executor().clone();
        self.discovery.search_note = Some("Searching…");
        self.discovery.search_job = Some(cx.spawn_in(w, async move |this, cx| {
            if !immediate {
                executor.timer(Duration::from_millis(300)).await;
            }
            let query = text.clone();
            let result = executor
                .spawn(async move { data::batch(&query, 1, &filters, &client, &accounts) })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.epoch != epoch
                        || v.page != PageId::Discovery
                        || v.discovery.search.read(cx).text().trim() != text
                    {
                        return;
                    }
                    match result {
                        Ok((row, last)) if !row.entries.is_empty() => {
                            v.epoch += 1;
                            v.discovery.invalidate(cx);
                            v.discovery.query = text;
                            v.discovery.page = last;
                            v.discovery.rows = vec![row];
                            v.error = None;
                            v.mount_discovery_row(0, w, cx);
                        }
                        Ok(_) => v.discovery.search_note = Some("No matches"),
                        Err(e) => {
                            v.discovery.search_note = Some("Search unavailable");
                            v.fail(e, cx);
                        }
                    }
                    cx.notify();
                });
            });
        }));
    }
}
