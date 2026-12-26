//! Opt-in, session-scoped Seerr request updates. No titles in OS notifications.
use super::*;
use hik_gpui::backend::system;
use std::collections::HashMap;

pub(crate) struct Alerts {
    pub host: Entity<HikToastHost>,
    task: Option<gpui::Task<()>>,
    generation: u64,
}
impl Alerts {
    pub fn new(cx: &mut Context<Session>) -> Self {
        Self {
            host: cx.new(|_| HikToastHost::new()),
            task: None,
            generation: 0,
        }
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

pub(crate) fn requests(data: &serde_json::Value, user: u64) -> Option<Vec<(u64, u8)>> {
    Some(
        data["results"]
            .as_array()?
            .iter()
            .take(50)
            .filter_map(|r| {
                if r["requestedBy"]["id"].as_u64() != Some(user) {
                    return None;
                }
                let status = r["status"].as_u64()?;
                let id = r["id"].as_u64()?;
                (id > 0 && (1..=5).contains(&status)).then_some((id, status as u8))
            })
            .collect(),
    )
}

#[derive(Default)]
struct History {
    known: HashMap<u64, u8>,
    initialized: bool,
}
impl History {
    fn diff(&mut self, rows: Vec<(u64, u8)>) -> Vec<(String, ToastTone)> {
        let mut messages = vec![];
        for (id, status) in rows {
            let old = self.known.insert(id, status);
            if !self.initialized || old == Some(status) {
                continue;
            }
            let (message, tone) = match status {
                1 => (format!("Seerr request #{id} · pending"), ToastTone::Neutral),
                2 => (
                    format!("Box Office · Request #{id} approved"),
                    ToastTone::Ok,
                ),
                3 => (
                    format!("Seerr request #{id} · declined"),
                    ToastTone::Neutral,
                ),
                4 => (format!("Seerr request #{id} · failed"), ToastTone::Neutral),
                5 => (
                    format!("Now Showing · Request #{id} is ready in your library"),
                    ToastTone::Ok,
                ),
                _ => continue,
            };
            messages.push((message, tone));
        }
        self.initialized = true;
        if self.known.len() > 250 {
            let mut ids: Vec<_> = self.known.keys().copied().collect();
            ids.sort_unstable();
            self.known.retain(|id, _| *id >= ids[ids.len() - 200]);
        }
        messages
    }
}
impl Session {
    pub(crate) fn refresh_alerts(&mut self, cx: &mut Context<Self>) {
        self.alerts.task = None;
        self.alerts.generation += 1;
        if self.quitting
            || !self.preferences.snapshot().request_notifications
            || self.catalog.connections.is_empty()
        {
            return;
        }
        let generation = self.alerts.generation;
        let clients = self
            .catalog
            .connections
            .iter()
            .map(|c| c.client.clone())
            .collect::<Vec<_>>();
        let executor = cx.background_executor().clone();
        self.alerts.task = Some(cx.spawn(async move |weak, cx| {
            let mut history = HashMap::new();
            loop {
                let mut notes = Vec::new();
                for client in &clients {
                    let scope = client.rating_scope;
                    let api = client.clone();
                    if let Ok(rows) = executor.spawn(async move { api.recent_requests() }).await {
                        notes.extend(
                            history
                                .entry(scope)
                                .or_insert_with(History::default)
                                .diff(rows),
                        );
                    }
                }
                if !notes.is_empty() {
                    let (message, tone) = if notes.len() == 1 {
                        notes.remove(0)
                    } else {
                        let positive = notes.iter().any(|(_, t)| *t == ToastTone::Ok);
                        (
                            format!("Box Office · {} Seerr requests updated", notes.len()),
                            if positive {
                                ToastTone::Ok
                            } else {
                                ToastTone::Neutral
                            },
                        )
                    };
                    let _ = weak.update(cx, |v, cx| {
                        if v.quitting || generation != v.alerts.generation {
                            return;
                        }
                        if system::resident(cx) && system::notify(TITLE, &message, cx).is_ok() {
                            return;
                        }
                        v.alerts.host.update(cx, |h, cx| {
                            h.push_with_options(Some("requests".into()), message, tone, 6000, cx)
                        });
                    });
                }
                executor.timer(Duration::from_secs(120)).await;
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn request_alerts_ignore_other_accounts_and_seed_quietly() {
        let rows=requests(&json!({"results":[{"id":5,"requestedBy":{"id":4},"status":1},{"id":8,"requestedBy":{"id":7},"status":2},{"id":99,"status":4}]}),4).unwrap();
        assert_eq!(rows, vec![(5, 1)]);
        let mut h = History::default();
        assert!(h.diff(rows).is_empty());
        assert_eq!(
            h.diff(vec![(5, 2)]),
            [("Box Office · Request #5 approved".into(), ToastTone::Ok)]
        );
        assert!(h.diff(vec![(5, 2)]).is_empty());
        assert_eq!(
            h.diff(vec![(5, 5)]),
            [(
                "Now Showing · Request #5 is ready in your library".into(),
                ToastTone::Ok
            )]
        );
        assert!(requests(&json!({}), 4).is_none());
    }
}
