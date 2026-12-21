//! Session only. No free-form strings, URLs, titles, IDs, or helper output.
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct Diagnostics(Arc<Mutex<Option<[u64; 6]>>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    BotCheck,
    Forbidden,
    Timeout,
    FormatMissing,
    Mpv,
    Helper,
}

impl Diagnostics {
    pub fn enable(&self, enabled: bool) {
        let mut counts = self.0.lock().unwrap();
        if enabled {
            counts.get_or_insert([0; 6]);
        } else {
            *counts = None;
        }
    }

    pub fn record(&self, failure: Failure) {
        if let Some(counts) = self.0.lock().unwrap().as_mut() {
            counts[failure as usize] += 1;
        }
    }

    pub fn report(&self) -> String {
        let Some([bot, forbidden, timeout, missing, mpv, helper]) = *self.0.lock().unwrap() else {
            return String::new();
        };
        format!(
            "\nTrailer failures\nbot-check {bot} · 403 {forbidden} · timeout {timeout}\nformat-missing {missing} · mpv-error {mpv} · helper-error {helper}"
        )
    }
}
