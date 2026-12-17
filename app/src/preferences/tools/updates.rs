use super::*;
use crate::updater;
use gpui::Role;
use reqwest::{
    StatusCode,
    blocking::Client,
    header::{ACCEPT, CONTENT_TYPE},
    redirect::Policy,
};
use std::sync::{Arc, atomic::Ordering};
use std::{
    io::Read,
    time::{SystemTime, UNIX_EPOCH},
};

fn configured_repo() -> Option<&'static str> {
    repository(env!("CARGO_PKG_REPOSITORY").strip_prefix("https://github.com/"))
}
const AUTO_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
const MAX_RESPONSE_BYTES: u64 = 512 * 1024;
const MAX_TAG_BYTES: usize = 64;
const MAX_URL_BYTES: usize = 256;
const MAX_RAW_TITLE_BYTES: usize = 512;
const MAX_RAW_NOTES_BYTES: usize = 16 * 1024;
const MAX_TITLE_CHARS: usize = 100;
const MAX_NOTES_LINES: usize = 10;
const MAX_NOTES_CHARS: usize = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseInfo {
    version: [u64; 3],
    tag: String,
    title: Option<String>,
    notes: String,
    url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CheckOutcome {
    NoRelease,
    UpToDate,
    Available(ReleaseInfo),
}

#[derive(Default)]
pub(super) struct State {
    status: String,
    release: Option<ReleaseInfo>,
    checking: bool,
    progress: Option<Arc<updater::Progress>>,
    ready: Option<updater::Ready>,
    installing: bool,
    startup_checked: bool,
    generation: u64,
    _task: Option<gpui::Task<()>>,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn should_auto_check(auto_updates: bool, last_check: u64, now: u64) -> bool {
    if !auto_updates {
        return false;
    }
    if last_check == 0 {
        return true;
    }
    now.saturating_sub(last_check) >= AUTO_CHECK_INTERVAL_SECS
}

fn repository(value: Option<&str>) -> Option<&str> {
    let raw = value?;
    let (owner, name) = raw.split_once('/')?;
    if !(1..=39).contains(&owner.len()) || !(1..=100).contains(&name.len()) {
        return None;
    }
    [owner, name]
        .iter()
        .all(|s| {
            *s != "."
                && !s.contains("..")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .then_some(raw)
}

fn version(tag: &str) -> Option<[u64; 3]> {
    if tag.len() > MAX_TAG_BYTES {
        return None;
    }
    let raw = tag.strip_prefix('v').unwrap_or(tag);
    let mut parts = raw.split('.');
    let mut next = || {
        let part = parts.next()?;
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        part.parse().ok()
    };
    let v = [next()?, next()?, next()?];
    parts.next().is_none().then_some(v)
}

fn latest_endpoint(repo: &str) -> Option<String> {
    let repo = repository(Some(repo))?;
    Some(format!(
        "https://api.github.com/repos/{repo}/releases/latest"
    ))
}

fn releases_page_url(repo: &str) -> Option<String> {
    let repo = repository(Some(repo))?;
    Some(format!("https://github.com/{repo}/releases"))
}

fn verify_release_url(repo: &str, tag: &str, html_url: &str) -> Option<String> {
    let repo = repository(Some(repo))?;
    version(tag)?;
    if html_url.len() > MAX_URL_BYTES
        || html_url
            .bytes()
            .any(|b| !b.is_ascii() || b.is_ascii_control() || b.is_ascii_whitespace())
        || html_url.contains(['?', '#', '\\', '@', '%'])
    {
        return None;
    }
    let rest = html_url.strip_prefix("https://github.com/")?;
    let (url_repo, url_tag) = rest.split_once("/releases/tag/")?;
    if !url_repo.eq_ignore_ascii_case(repo) || url_tag != tag {
        return None;
    }
    Some(format!("https://github.com/{repo}/releases/tag/{tag}"))
}

fn is_allowed_endpoint(repo: &str, endpoint: &str) -> bool {
    if endpoint.len() > MAX_URL_BYTES
        || endpoint
            .bytes()
            .any(|b| !b.is_ascii() || b.is_ascii_control() || b.is_ascii_whitespace())
        || endpoint.contains(['@', '\\'])
    {
        return false;
    }
    if latest_endpoint(repo).as_deref() == Some(endpoint) {
        return true;
    }
    #[cfg(test)]
    if let Some(rest) = endpoint.strip_prefix("http://127.0.0.1:") {
        return rest
            .split_once('/')
            .is_some_and(|(port, _)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    }
    false
}

fn check_endpoint(repo: &str, endpoint: &str) -> Option<CheckOutcome> {
    check_endpoint_for(repo, endpoint, env!("CARGO_PKG_VERSION"))
}

fn check_endpoint_for(repo: &str, endpoint: &str, current: &str) -> Option<CheckOutcome> {
    let repo = repository(Some(repo))?;
    let current = version(current)?;
    if !is_allowed_endpoint(repo, endpoint) {
        return None;
    }
    let client = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent("FinSeerr")
        .build()
        .ok()?;
    let res = client
        .get(endpoint)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .ok()?;
    if res.status() == StatusCode::NOT_FOUND {
        return Some(CheckOutcome::NoRelease);
    }
    if res.status() != StatusCode::OK {
        return None;
    }
    if let Some(content_type) = res.headers().get(CONTENT_TYPE) {
        let content_type = content_type.to_str().ok()?;
        if !content_type.to_ascii_lowercase().contains("json") {
            return None;
        }
    }
    if res
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES)
    {
        return None;
    }
    let mut body = Vec::new();
    if res
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .ok()? as u64
        > MAX_RESPONSE_BYTES
    {
        return None;
    }
    let data: serde_json::Value = serde_json::from_slice(&body).ok()?;
    parse_release(repo, &data, current)
}

fn parse_release(repo: &str, data: &serde_json::Value, current: [u64; 3]) -> Option<CheckOutcome> {
    let repo = repository(Some(repo))?;
    let object = data.as_object()?;
    if !matches!(
        object.get("draft"),
        None | Some(serde_json::Value::Bool(false))
    ) || !matches!(
        object.get("prerelease"),
        None | Some(serde_json::Value::Bool(false))
    ) {
        return None;
    }
    let tag = object.get("tag_name")?.as_str()?;
    let ver = version(tag)?;
    let url = match object.get("html_url") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(raw)) => Some(verify_release_url(repo, tag, raw)?),
        Some(_) => return None,
    };
    if ver <= current {
        return Some(CheckOutcome::UpToDate);
    }
    let title = match object.get("name") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(raw)) => sanitize_title(Some(raw), tag, ver),
        Some(_) => None,
    };
    let notes = match object.get("body") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(raw)) => sanitize_notes(Some(raw)),
        Some(_) => String::new(),
    };
    Some(CheckOutcome::Available(ReleaseInfo {
        version: ver,
        tag: tag.to_owned(),
        title,
        notes,
        url,
    }))
}

fn prefix_bytes(input: &str, max_bytes: usize) -> (&str, bool) {
    if input.len() <= max_bytes {
        return (input, false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (&input[..end], true)
}

fn is_stripped_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
        )
}

fn normalize_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' | '\u{2028}' | '\u{2029}' => out.push('\n'),
            '\t' => out.push(' '),
            c if is_stripped_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(comment) = after.strip_prefix("<!--") {
            if let Some(end) = comment.find("-->") {
                rest = &comment[end + 3..];
                continue;
            }
            return out;
        }
        let starts_tag = after
            .as_bytes()
            .get(1)
            .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'));
        if starts_tag && let Some(close) = after.find('>') {
            let inside = &after[1..close];
            if !inside.contains('<') {
                let trimmed = inside.trim_start();
                let closing = trimmed.starts_with('/');
                let tag_name = trimmed
                    .trim_start_matches('/')
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or("");
                if !closing
                    && (tag_name.eq_ignore_ascii_case("script")
                        || tag_name.eq_ignore_ascii_case("style"))
                {
                    let needle = if tag_name.eq_ignore_ascii_case("script") {
                        "</script"
                    } else {
                        "</style"
                    };
                    let tail = &after[close + 1..];
                    if let Some(end) = find_ascii_case_insensitive(tail, needle)
                        && let Some(gt) = tail[end + needle.len()..].find('>')
                    {
                        rest = &tail[end + needle.len() + gt + 1..];
                        continue;
                    }
                    return out;
                }
                if matches!(
                    tag_name.to_ascii_lowercase().as_str(),
                    "br" | "p"
                        | "div"
                        | "li"
                        | "tr"
                        | "hr"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                ) {
                    out.push('\n');
                }
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('<');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn find_balanced_parens(s: &str) -> Option<usize> {
    if !s.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        match b {
            b'\n' => return None,
            b'(' => depth = depth.saturating_add(1),
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_bracket_close(s: &str) -> Option<usize> {
    for (idx, b) in s.bytes().enumerate() {
        match b {
            b'\n' => return None,
            b']' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn strip_markdown_images(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("![") {
        out.push_str(&rest[..pos]);
        let after_open = &rest[pos + 2..];
        if let Some(close_alt) = find_bracket_close(after_open) {
            let after_alt = &after_open[close_alt + 1..];
            if let Some(close_url) = find_balanced_parens(after_alt) {
                rest = &after_alt[close_url + 1..];
                continue;
            }
            if let Some(after_ref_open) = after_alt.strip_prefix('[')
                && let Some(close_ref) = find_bracket_close(after_ref_open)
            {
                rest = &after_ref_open[close_ref + 1..];
                continue;
            }
        }
        out.push_str("![");
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('[') {
        out.push_str(&rest[..pos]);
        let after_open = &rest[pos + 1..];
        if let Some(close_label) = find_bracket_close(after_open) {
            let label = &after_open[..close_label];
            let after_label = &after_open[close_label + 1..];
            if let Some(close_url) = find_balanced_parens(after_label) {
                out.push_str(label);
                rest = &after_label[close_url + 1..];
                continue;
            }
            if let Some(after_ref_open) = after_label.strip_prefix('[')
                && let Some(close_ref) = find_bracket_close(after_ref_open)
            {
                out.push_str(label);
                rest = &after_ref_open[close_ref + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn starts_with_url_scheme(token: &str) -> bool {
    const SCHEMES: [&str; 7] = [
        "https://",
        "http://",
        "ftp://",
        "file://",
        "mailto:",
        "javascript:",
        "data:",
    ];
    SCHEMES.iter().any(|scheme| {
        token
            .get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

fn is_reference_link_def(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.strip_prefix('[') else {
        return false;
    };
    let Some((label, after)) = rest.split_once("]:") else {
        return false;
    };
    let target = after.trim_start().trim_start_matches('<');
    !label.is_empty() && !label.contains('[') && starts_with_url_scheme(target)
}

fn strip_bare_urls(line: &str) -> String {
    let mut words = Vec::new();
    for token in line.split_whitespace() {
        let core = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | '[' | ']' | '"' | '\''));
        if starts_with_url_scheme(core) {
            continue;
        }
        words.push(token);
    }
    words.join(" ")
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let decoded = [
            ("&amp;", '&'),
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&quot;", '"'),
            ("&#39;", '\''),
            ("&apos;", '\''),
        ]
        .into_iter()
        .find_map(|(entity, ch)| after.strip_prefix(entity).map(|tail| (ch, tail)));
        if let Some((ch, tail)) = decoded {
            out.push(ch);
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

fn clean_markdown_line(raw: &str) -> Option<String> {
    if is_reference_link_def(raw) {
        return None;
    }
    let mut line = raw.trim();
    if line.is_empty() || line.starts_with("```") || line.starts_with("~~~") {
        return None;
    }
    if let Some(&first) = line.as_bytes().first()
        && matches!(first, b'-' | b'*' | b'_')
        && line.bytes().all(|b| b == first || b == b' ')
        && line.bytes().filter(|&b| b == first).count() >= 3
    {
        return None;
    }
    while let Some(stripped) = line.strip_prefix('>') {
        line = stripped.trim_start();
    }
    if let Some(stripped) = line.strip_prefix('#') {
        let rest = stripped.trim_start_matches('#');
        if rest.is_empty() || rest.starts_with(' ') {
            line = rest.trim().trim_end_matches('#').trim();
        }
    }
    let bullet = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "));
    let (is_bullet, body) = match bullet {
        Some(rest) => (true, rest.trim_start()),
        None => (false, line),
    };
    let body = body.replace("**", "").replace("__", "").replace('`', "");
    let body = strip_bare_urls(&body);
    let body = decode_entities(&body);
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if body.is_empty() || body.eq_ignore_ascii_case("full changelog:") {
        return None;
    }
    Some(if is_bullet {
        format!("• {body}")
    } else {
        body
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut cut: String = text.chars().take(keep).collect();
    if let Some(space) = cut.rfind(' ')
        && space >= cut.len() / 2
    {
        cut.truncate(space);
    }
    let mut out = cut.trim_end().to_owned();
    out.push('…');
    out
}

fn append_ellipsis(out: &mut String, max_chars: usize) {
    if out.is_empty() || out.ends_with('…') {
        return;
    }
    if out.chars().count() >= max_chars {
        *out = truncate_chars(out, max_chars);
        if !out.ends_with('…') {
            out.pop();
            out.push('…');
        }
    } else {
        out.push('…');
    }
}

fn sanitize_title(raw: Option<&str>, tag: &str, ver: [u64; 3]) -> Option<String> {
    let raw = raw?;
    let (bounded, truncated) = prefix_bytes(raw, MAX_RAW_TITLE_BYTES);
    let normalized = normalize_chars(bounded).replace('\n', " ");
    let no_html = strip_html(&normalized);
    let no_images = strip_markdown_images(&no_html);
    let no_links = strip_markdown_links(&no_images);
    let cleaned = clean_markdown_line(&no_links)?;
    let mut title = truncate_chars(&cleaned, MAX_TITLE_CHARS);
    if truncated {
        append_ellipsis(&mut title, MAX_TITLE_CHARS);
    }
    let plain_ver = format!("{}.{}.{}", ver[0], ver[1], ver[2]);
    let v_ver = format!("v{plain_ver}");
    if title.eq_ignore_ascii_case(tag)
        || title.eq_ignore_ascii_case(&plain_ver)
        || title.eq_ignore_ascii_case(&v_ver)
    {
        return None;
    }
    Some(title)
}

fn sanitize_notes(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let (bounded, mut truncated) = prefix_bytes(raw, MAX_RAW_NOTES_BYTES);
    let normalized = normalize_chars(bounded);
    let no_html = strip_html(&normalized);
    let no_images = strip_markdown_images(&no_html);
    let no_links = strip_markdown_links(&no_images);

    let mut out = String::new();
    let mut lines = 0usize;
    let mut chars = 0usize;
    for raw_line in no_links.lines() {
        let Some(line) = clean_markdown_line(raw_line) else {
            continue;
        };
        if lines >= MAX_NOTES_LINES {
            truncated = true;
            break;
        }
        let sep = usize::from(!out.is_empty());
        let line_chars = line.chars().count();
        if chars + sep + line_chars > MAX_NOTES_CHARS {
            let remaining = MAX_NOTES_CHARS.saturating_sub(chars + sep);
            if remaining >= 2 {
                if sep == 1 {
                    out.push('\n');
                }
                out.push_str(&truncate_chars(&line, remaining));
            } else {
                append_ellipsis(&mut out, MAX_NOTES_CHARS);
            }
            truncated = false;
            break;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(&line);
        chars += sep + line_chars;
        lines += 1;
    }
    if truncated {
        append_ellipsis(&mut out, MAX_NOTES_CHARS);
    }
    out
}

impl State {
    fn busy(&self) -> bool {
        self.checking || self.installing || self.progress.is_some()
    }
}

impl Session {
    fn update_action(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.tools.updates;
        if self.quitting || state.installing || state.checking || !updater::enabled() {
            return;
        }
        if let Some(p) = &state.progress {
            p.cancelled.store(true, Ordering::Relaxed);
            state.status = "Cancelling download…".into();
            self.refresh_tools(cx);
            return;
        }
        if let Some(ready) = state.ready.take() {
            state.installing = true;
            state.status = "Verifying and restarting…".into();
            let work = cx
                .background_executor()
                .spawn(async move { ready.install() });
            state._task = Some(cx.spawn(async move |weak, cx| {
                let ok = work.await.is_ok();
                let _ = weak.update(cx, |view, cx| {
                    if ok {
                        let owner = cx.weak_entity();
                        cx.defer(move |cx| Self::finish_quit_request(owner, cx));
                    } else {
                        view.tools.updates.installing = false;
                        view.tools.updates.status =
                            "Could not install. Download the update from Releases.".into();
                        view.refresh_tools(cx);
                    }
                });
            }));
            self.refresh_tools(cx);
            return;
        }
        let Some(info) = &state.release else { return };
        let tag = info.tag.clone();
        let progress = Arc::new(updater::Progress::default());
        state.progress = Some(progress.clone());
        state.status = "Checking the release signature…".into();
        let monitor = progress.clone();
        cx.spawn(async move |weak, cx| {
            let mut previous = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let percent = monitor.percent.load(Ordering::Relaxed);
                if !weak
                    .update(cx, |view, cx| {
                        let state = &mut view.tools.updates;
                        if !state
                            .progress
                            .as_ref()
                            .is_some_and(|p| Arc::ptr_eq(&monitor, p))
                            || monitor.cancelled.load(Ordering::Relaxed)
                        {
                            return false;
                        }
                        if previous != percent {
                            previous = percent;
                            state.status = format!("Downloading update · {percent}%");
                            view.refresh_tools(cx);
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        let worker = progress.clone();
        let work = cx
            .background_executor()
            .spawn(async move { updater::download(&tag, &worker) });
        state._task = Some(cx.spawn(async move |weak, cx| {
            let result = work.await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.tools.updates;
                state.progress = None;
                state.status = if progress.cancelled.load(Ordering::Relaxed) {
                    "Download cancelled.".into()
                } else if let Ok(ready) = result {
                    state.ready = Some(ready);
                    "Verified. Restarting keeps a copy of this version.".into()
                } else {
                    "Download or verification failed. Check for updates again.".into()
                };
                view.refresh_tools(cx);
            });
        }));
        self.refresh_tools(cx);
    }

    pub(crate) fn start_update_check(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = configured_repo() else {
            return;
        };
        let Some(endpoint) = latest_endpoint(repo) else {
            return;
        };
        self.start_update_check_at(repo, endpoint, now_unix_secs(), cx);
    }

    fn start_update_check_at(
        &mut self,
        repo: &'static str,
        endpoint: String,
        now: u64,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.tools.updates.startup_checked || self.tools.updates.checking {
            return;
        }
        if repository(Some(repo)).is_none() || !is_allowed_endpoint(repo, &endpoint) {
            return;
        }
        let prefs = self.preferences.snapshot();
        if !should_auto_check(prefs.auto_updates, prefs.last_update_check, now) {
            return;
        }
        self.tools.updates.startup_checked = true;
        if now > 0 {
            self.edit_preferences(|s| s.last_update_check = now, cx);
        }
        self.run_update_check(repo, endpoint, true, cx);
    }

    fn check_updates_now(&mut self, repo: &'static str, cx: &mut Context<Self>) {
        if self.quitting || self.tools.updates.busy() {
            return;
        }
        let Some(endpoint) = latest_endpoint(repo) else {
            return;
        };
        self.run_update_check(repo, endpoint, false, cx);
    }

    fn run_update_check(
        &mut self,
        repo: &'static str,
        endpoint: String,
        automatic: bool,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.tools.updates.busy() {
            return;
        }
        self.tools.updates.ready = None;
        self.tools.updates.release = None;
        self.tools.updates.checking = true;
        self.tools.updates.generation = self.tools.updates.generation.wrapping_add(1);
        let generation = self.tools.updates.generation;
        if !automatic {
            self.tools.updates.status = "Checking…".into();
            self.refresh_tools(cx);
        }
        let work = cx
            .background_executor()
            .spawn(async move { check_endpoint(repo, &endpoint) });
        self.tools.updates._task = Some(cx.spawn(async move |weak, cx| {
            let outcome = work.await;
            let _ = weak.update(cx, |v, cx| {
                if v.quitting || v.tools.updates.generation != generation {
                    return;
                }
                v.apply_update_outcome(outcome, automatic, now_unix_secs(), cx);
            });
        }));
    }

    fn apply_update_outcome(
        &mut self,
        outcome: Option<CheckOutcome>,
        automatic: bool,
        checked_at: u64,
        cx: &mut Context<Self>,
    ) {
        self.tools.updates.checking = false;
        match outcome {
            Some(CheckOutcome::Available(info)) => {
                if !automatic && checked_at > 0 {
                    self.edit_preferences(|s| s.last_update_check = checked_at, cx);
                }
                let [a, b, c] = info.version;
                let ver = format!("{a}.{b}.{c}");
                self.tools.updates.status = format!("Version {ver} is available.");
                self.tools.updates.release = Some(info);
                if automatic
                    && self.preferences.snapshot().auto_updates
                    && !self.settings.read(cx).is_open()
                {
                    self.alerts.host.update(cx, |host, cx| {
                        host.push_with_options(
                            Some("update-available".into()),
                            format!(
                                "FinSeerr {ver} is available. Open Settings → General to review."
                            ),
                            ToastTone::Neutral,
                            6000,
                            cx,
                        );
                    });
                }
            }
            Some(CheckOutcome::NoRelease) => {
                self.tools.updates.status = "No public stable release found on GitHub.".into();
                self.tools.updates.release = None;
            }
            Some(CheckOutcome::UpToDate) => {
                if !automatic && checked_at > 0 {
                    self.edit_preferences(|s| s.last_update_check = checked_at, cx);
                }
                self.tools.updates.status = "FinSeerr is up to date.".into();
                self.tools.updates.release = None;
            }
            None => {
                if !automatic {
                    self.tools.updates.status =
                        "Could not check GitHub. Open Releases to check manually.".into();
                    self.tools.updates.release = None;
                } else if self.tools.updates.status.is_empty() {
                    self.tools.updates.status =
                        "Could not check GitHub at launch. Open Releases to check manually.".into();
                }
            }
        }
        self.refresh_tools(cx);
    }
}

pub(crate) fn automatic_updates(choices: &Choices, cx: &mut Context<Session>) -> SettingsRow {
    let field = cx.new(|cx| {
        HikSwitch::new(
            "auto-updates",
            "Check for updates on launch",
            SwitchState::new(choices.auto_updates),
            cx,
        )
    });
    cx.subscribe(&field, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|s| s.auto_updates = e.on, cx);
        cx.notify();
    })
    .detach();
    let description = if configured_repo().is_some() {
        "Check GitHub Releases once on launch, at most once every 24 hours. Never downloads or installs automatically."
    } else {
        "Check GitHub Releases once on launch, at most once every 24 hours. No release repository is configured in this build."
    };
    SettingsRow::new(
        "auto-updates",
        "Check for updates on launch",
        move |_, _, cx| SettingsControl::focusable(field.clone(), cx),
    )
    .description(description)
}

pub(crate) fn updates(cx: &mut Context<Session>) -> SettingsRow {
    updates_for(configured_repo(), cx)
}

fn updates_for(repo: Option<&'static str>, cx: &mut Context<Session>) -> SettingsRow {
    let owner = cx.weak_entity();
    SettingsRow::new("updates", "GitHub Releases", move |_, _, cx| {
        let Some(repo) = repo else {
            return SettingsControl::custom([], |_, cx| {
                let t = HikUiState::snapshot(cx).theme;
                div()
                    .id("update-unconfigured")
                    .accessibility_id("update-unconfigured")
                    .role(Role::Status)
                    .aria_label("No release repository configured.")
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(6.))
                    .max_w_full()
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child("No release repository configured.")
            });
        };
        let owner = owner.clone();
        let check = cx.focus_handle().tab_stop(true);
        let action = cx.focus_handle().tab_stop(true);
        let open_release = cx.focus_handle().tab_stop(true);
        let open = cx.focus_handle().tab_stop(true);
        SettingsControl::custom(
            [
                check.clone(),
                action.clone(),
                open_release.clone(),
                open.clone(),
            ],
            move |_, cx| {
                let t = HikUiState::snapshot(cx).theme;
                let mut el = div().flex().flex_col().items_end().gap(px(6.)).max_w_full();
                let Some(view) = owner.upgrade() else {
                    return el;
                };
                let v = view.read(cx);
                let checking = v.tools.updates.busy();
                let status = v.tools.updates.status.clone();
                let release = v.tools.updates.release.clone();
                let handle = owner.clone();
                el = el.child(
                    HikButton::new("check-updates", "Check for updates")
                        .track_focus(&check)
                        .disabled(checking)
                        .on_click(move |_, _, cx| {
                            let _ = handle.update(cx, |v, cx| v.check_updates_now(repo, cx));
                        }),
                );
                if !status.is_empty() {
                    el = el.child(
                        div()
                            .id("update-status")
                            .debug_selector(|| "update-status".into())
                            .accessibility_id("update-status")
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(status),
                    );
                }
                if let Some(info) = &release {
                    let notes_text = if info.notes.is_empty() {
                        "No release notes provided.".to_owned()
                    } else {
                        info.notes.clone()
                    };
                    let mut card = div()
                        .id("release-notes")
                        .debug_selector(|| "release-notes".into())
                        .accessibility_id("release-notes")
                        .role(Role::Group)
                        .aria_label("Release notes")
                        .w(px(295.))
                        .max_w_full()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.bg_well)
                        .border_1()
                        .border_color(t.border_subtle)
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.));
                    if let Some(title) = &info.title {
                        card = card.child(
                            div()
                                .id("release-notes-title")
                                .accessibility_id("release-notes-title")
                                .role(Role::Label)
                                .aria_label(title.clone())
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text_primary)
                                .child(title.clone()),
                        );
                    }
                    card = card.child(
                        div()
                            .id("release-notes-body")
                            .accessibility_id("release-notes-body")
                            .role(Role::Label)
                            .aria_label(notes_text.clone())
                            .w_full()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(notes_text),
                    );
                    el = el.child(card);
                    if Some(repo) == configured_repo() && updater::enabled() {
                        let state = &v.tools.updates;
                        let label = if state.installing {
                            "Installing…"
                        } else if state.ready.is_some() {
                            "Install and restart"
                        } else if state.progress.is_some() {
                            "Cancel download"
                        } else {
                            "Download update"
                        };
                        let handle = owner.clone();
                        el = el.child(
                            HikButton::new("install-update", label)
                                .track_focus(&action)
                                .disabled(state.installing || state.checking)
                                .on_click(move |_, _, cx| {
                                    let _ = handle.update(cx, |v, cx| v.update_action(cx));
                                }),
                        );
                    }
                }
                let mut links = div().flex().flex_wrap().justify_end().gap(px(6.));
                if let Some(info) = release
                    && let Some(release_url) = info
                        .url
                        .as_deref()
                        .and_then(|raw| verify_release_url(repo, &info.tag, raw))
                {
                    let label = format!("Open {} on GitHub", info.tag);
                    links = links.child(
                        HikButton::new("open-release", label)
                            .track_focus(&open_release)
                            .on_click(move |_, _, cx| {
                                let _ = system::open_link(&release_url, cx);
                            }),
                    );
                }
                if let Some(releases_url) = releases_page_url(repo) {
                    links = links.child(
                        HikButton::new("open-releases", "Open Releases")
                            .track_focus(&open)
                            .on_click(move |_, _, cx| {
                                let _ = system::open_link(&releases_url, cx);
                            }),
                    );
                }
                el.child(links)
            },
        )
    })
    .description(format!(
        "Version {}. Review stable releases before downloading. No automatic downloads.",
        env!("CARGO_PKG_VERSION")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    #[test]
    fn manual_check_ignores_redirects_and_never_follows_asset_urls() {
        let (url, worker) = crate::seerr::tests::mock(vec![
            (
                200,
                "Content-Type: application/json; charset=utf-8\r\n",
                json!({
                    "tag_name": "v99.1.0",
                    "name": "FinSeerr 99.1.0",
                    "html_url": "https://github.com/ORG/finseerr/releases/tag/v99.1.0",
                    "body": "## Changes\r\n- Fix **playback** [PR #14](https://evil.invalid/pr)\r\n<script>alert(1)</script>",
                    "assets": [{"browser_download_url": "http://untrusted.invalid/setup.exe"}]
                }),
            ),
            (
                200,
                "",
                json!({
                    "tag_name": "v99.1.0",
                    "assets": [{"browser_download_url": "http://untrusted.invalid"}]
                }),
            ),
            (200, "", json!({"tag_name": "v99.1.0", "prerelease": true})),
            (200, "", json!({"tag_name": "v99.1.0", "draft": true})),
            (200, "", json!({"tag_name": "v0.0.0"})),
            (301, "Location: https://untrusted.invalid/\r\n", json!({})),
            (302, "Location: https://untrusted.invalid/\r\n", json!({})),
            (307, "Location: https://untrusted.invalid/\r\n", json!({})),
            (404, "", json!({})),
            (
                200,
                "Content-Type: text/html\r\n",
                json!({"tag_name": "v99.1.0"}),
            ),
            (
                200,
                "",
                json!({
                    "tag_name": "v99.1.0",
                    "html_url": "https://evil.invalid/org/FinSeerr/releases/tag/v99.1.0"
                }),
            ),
        ]);

        let available = check_endpoint("org/FinSeerr", &url).unwrap();
        assert_eq!(
            available,
            CheckOutcome::Available(ReleaseInfo {
                version: [99, 1, 0],
                tag: "v99.1.0".into(),
                title: Some("FinSeerr 99.1.0".into()),
                notes: "Changes\n• Fix playback PR #14".into(),
                url: Some("https://github.com/org/FinSeerr/releases/tag/v99.1.0".into()),
            })
        );

        let minimal = check_endpoint("org/FinSeerr", &url).unwrap();
        assert_eq!(
            minimal,
            CheckOutcome::Available(ReleaseInfo {
                version: [99, 1, 0],
                tag: "v99.1.0".into(),
                title: None,
                notes: String::new(),
                url: None,
            })
        );

        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert_eq!(
            check_endpoint("org/FinSeerr", &url),
            Some(CheckOutcome::UpToDate)
        );
        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert_eq!(
            check_endpoint("org/FinSeerr", &url),
            Some(CheckOutcome::NoRelease)
        );
        assert!(check_endpoint("org/FinSeerr", &url).is_none());
        assert!(check_endpoint("org/FinSeerr", &url).is_none());

        for (head, _) in worker.join().unwrap() {
            let head = head.to_lowercase();
            assert!(!head.contains("cookie:"));
            assert!(!head.contains("authorization:"));
            assert!(!head.contains("proxy-authorization:"));
            assert!(!head.contains("x-emby-token:"));
            assert!(!head.contains("x-api-key:"));
            assert!(head.contains("user-agent: finseerr"));
            assert!(head.contains("accept: application/vnd.github+json"));
        }
    }

    #[test]
    fn check_rejects_oversized_response_bodies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/releases/latest", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for with_header in [false, true] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(), 0);
                }
                if with_header {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{{}}",
                        MAX_RESPONSE_BYTES + 1
                    );
                } else {
                    let filler = "a".repeat(MAX_RESPONSE_BYTES as usize + 128);
                    let body = format!(r#"{{"tag_name":"v99.1.0","body":"{filler}"}}"#);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}"
                    );
                }
            }
        });
        assert!(check_endpoint("org/FinSeerr", &endpoint).is_none());
        assert!(check_endpoint("org/FinSeerr", &endpoint).is_none());
        worker.join().unwrap();
    }

    #[test]
    fn update_config_only_accepts_github_slugs_stable_versions_and_verified_release_urls() {
        assert_eq!(repository(Some("org/FinSeerr")), Some("org/FinSeerr"));
        assert_eq!(
            repository(Some("1ps3/finseerr.app")),
            Some("1ps3/finseerr.app")
        );
        let long_owner = format!("{}/repo", "a".repeat(40));
        let long_name = format!("org/{}", "a".repeat(101));
        for s in [
            "",
            "../file",
            "a..b/repo",
            "x/y/z",
            "https://example.org",
            "x/y?key",
            "x/y#frag",
            "user@org/repo",
            "x/",
            "/y",
            long_owner.as_str(),
            long_name.as_str(),
        ] {
            assert!(repository(Some(s)).is_none(), "{s}");
        }
        assert!(repository(None).is_none());

        assert!(version("v1.10.0") > version("1.9.12"));
        for bad in ["", "1.0.0-rc1", "v+1.0.0", "V1.0.0", "v1.0", "v1.0.0.1"] {
            assert!(version(bad).is_none(), "{bad}");
        }
        assert!(version(&format!("v{}.0.0", "1".repeat(MAX_TAG_BYTES))).is_none());

        assert_eq!(
            latest_endpoint("org/FinSeerr").as_deref(),
            Some("https://api.github.com/repos/org/FinSeerr/releases/latest")
        );
        assert_eq!(
            releases_page_url("org/FinSeerr").as_deref(),
            Some("https://github.com/org/FinSeerr/releases")
        );
        assert!(latest_endpoint("bad/slug/extra").is_none());

        assert_eq!(
            verify_release_url(
                "org/FinSeerr",
                "v1.2.3",
                "https://github.com/ORG/finseerr/releases/tag/v1.2.3"
            )
            .as_deref(),
            Some("https://github.com/org/FinSeerr/releases/tag/v1.2.3")
        );
        for bad_url in [
            "http://github.com/org/FinSeerr/releases/tag/v1.2.3",
            "https://github.com.evil.invalid/org/FinSeerr/releases/tag/v1.2.3",
            "https://user:pass@github.com/org/FinSeerr/releases/tag/v1.2.3",
            "https://github.com/other/FinSeerr/releases/tag/v1.2.3",
            "https://github.com/org/FinSeerr/releases/tag/v1.2.4",
            "https://github.com/org/FinSeerr/releases/download/v1.2.3/FinSeerr.exe",
            "https://github.com/org/FinSeerr/releases/tag/v1.2.3?token=abc",
            "https://github.com/org/FinSeerr/releases/tag/v1.2.3#section",
            "https://github.com/org/FinSeerr/releases/tag/v1.2.3/extra",
            "https://github.com/org/FinSeerr/releases/tag/v1.2.3\n",
        ] {
            assert!(
                verify_release_url("org/FinSeerr", "v1.2.3", bad_url).is_none(),
                "{bad_url}"
            );
        }

        assert!(is_allowed_endpoint(
            "org/FinSeerr",
            "https://api.github.com/repos/org/FinSeerr/releases/latest"
        ));
        for bad_ep in [
            "https://api.github.com/repos/other/FinSeerr/releases/latest",
            "https://user:secret@api.github.com/repos/org/FinSeerr/releases/latest",
            "https://evil.invalid/repos/org/FinSeerr/releases/latest",
            "http://api.github.com/repos/org/FinSeerr/releases/latest",
        ] {
            assert!(!is_allowed_endpoint("org/FinSeerr", bad_ep), "{bad_ep}");
        }
    }

    #[test]
    fn release_notes_sanitizer_strips_html_scripts_bidi_urls_and_bounds_lengths() {
        let dirty = concat!(
            "## What's Changed\r\n",
            "<!-- internal comment -->\r\n",
            "<script>stealTokens()</script><style>body{display:none}</style>",
            "- Fix **audio** &amp; `libmpv_2` sync in [PR #12](https://github.com/org/FinSeerr/pull/12)\r\n",
            "- Keep 1 < 2 and 3 > 1 plus 日本語 · —\r\n",
            "- Ignore \u{202E}bidi\u{2066}\u{200B}\x07controls\r\n",
            "![tracking](https://evil.invalid/pixel.png)[![badge](https://evil.invalid/b.svg)](https://evil.invalid)\r\n",
            "Download from https://user:secret@evil.invalid/FinSeerr.exe?token=123 now\r\n",
            "<https://evil.invalid/auto>\r\n",
            "[1]: https://evil.invalid/ref\r\n",
            "[Note]: Audio fix\r\n",
            "```sh\r\n",
            "---\r\n",
            "Full Changelog: https://github.com/org/FinSeerr/compare/v0.1.0...v0.2.0\r\n"
        );
        let cleaned = sanitize_notes(Some(dirty));
        assert!(cleaned.contains("What's Changed"));
        assert!(cleaned.contains("• Fix audio & libmpv_2 sync in PR #12"));
        assert!(cleaned.contains("• Keep 1 < 2 and 3 > 1 plus 日本語 · —"));
        assert!(cleaned.contains("• Ignore bidicontrols"));
        assert!(cleaned.contains("Download from now"));
        assert!(cleaned.contains("[Note]: Audio fix"));
        for forbidden in [
            "internal comment",
            "stealTokens",
            "display:none",
            "evil.invalid",
            "secret",
            "token=123",
            "Full Changelog",
            "\u{202E}",
            "\u{2066}",
            "\u{200B}",
            "\x07",
            "<script",
        ] {
            assert!(
                !cleaned.contains(forbidden),
                "leaked {forbidden}: {cleaned}"
            );
        }

        // Single-pass entity decoding never double-decodes.
        assert_eq!(
            sanitize_notes(Some("&amp;lt;script&amp;gt;")),
            "&lt;script&gt;"
        );

        // Line cap, char cap, and raw-size cap all bound output and indicate truncation.
        let many_lines = (1..=30)
            .map(|n| format!("- Release item number {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let bounded_lines = sanitize_notes(Some(&many_lines));
        assert!(bounded_lines.lines().count() <= MAX_NOTES_LINES);
        assert!(bounded_lines.chars().count() <= MAX_NOTES_CHARS);
        assert!(bounded_lines.ends_with('…'));

        let huge = "word ".repeat(5000);
        let bounded_huge = sanitize_notes(Some(&huge));
        assert!(bounded_huge.chars().count() <= MAX_NOTES_CHARS);
        assert!(bounded_huge.ends_with('…'));

        // Title deduplication and bounding.
        assert_eq!(sanitize_title(Some("v0.2.0"), "v0.2.0", [0, 2, 0]), None);
        assert_eq!(sanitize_title(Some("0.2.0"), "v0.2.0", [0, 2, 0]), None);
        let long_title = sanitize_title(
            Some(&format!("<b>{}</b> https://evil.invalid", "A".repeat(150))),
            "v0.2.0",
            [0, 2, 0],
        )
        .unwrap();
        assert!(long_title.chars().count() <= MAX_TITLE_CHARS);
        assert!(long_title.ends_with('…'));
        assert!(!long_title.contains("evil.invalid"));
    }

    #[test]
    fn auto_check_policy_is_opt_in_and_frequency_bounded() {
        let t0 = 1_700_000_000;
        assert!(!should_auto_check(false, 0, t0));
        assert!(!should_auto_check(false, t0 - AUTO_CHECK_INTERVAL_SECS, t0));
        assert!(should_auto_check(true, 0, t0));
        assert!(!should_auto_check(
            true,
            t0 - (AUTO_CHECK_INTERVAL_SECS - 1),
            t0
        ));
        assert!(should_auto_check(true, t0 - AUTO_CHECK_INTERVAL_SECS, t0));
        // Clock moving backwards never bypasses frequency bound or panics.
        assert!(!should_auto_check(true, t0 + 3600, t0));
        assert!(!should_auto_check(true, u64::MAX, t0));
    }

    #[gpui::test]
    fn startup_update_check_respects_opt_in_cooldown_and_runs_once(cx: &mut TestAppContext) {
        let silent_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        silent_listener.set_nonblocking(true).unwrap();
        let silent_url = format!(
            "http://{}/releases/latest",
            silent_listener.local_addr().unwrap()
        );
        let now = 1_700_000_000u64;

        let (view, vcx) = crate::tests::setup(cx);
        let settle = |vcx: &mut VisualTestContext| {
            for _ in 0..5 {
                vcx.run_until_parked();
                vcx.update(|w, app| w.draw(app).clear(app));
            }
        };

        // 1. Default off: no network call, no timestamp write, no toast.
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                assert!(!v.preferences.snapshot().auto_updates);
                assert_eq!(v.preferences.snapshot().last_update_check, 0);
                v.start_update_check(cx);
                v.start_update_check_at("org/FinSeerr", silent_url.clone(), now, cx);
            });
        });
        settle(vcx);
        assert!(silent_listener.accept().is_err());
        view.read_with(vcx, |v, cx| {
            assert_eq!(v.preferences.snapshot().last_update_check, 0);
            assert!(!v.tools.updates.startup_checked);
            assert_eq!(v.alerts.host.read(cx).active_count(), 0);
        });

        // 2. Opted in, but checked recently (< 24h): no network call.
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.edit_preferences(
                    |s| {
                        s.auto_updates = true;
                        s.last_update_check = now - 60;
                    },
                    cx,
                );
                v.start_update_check_at("org/FinSeerr", silent_url.clone(), now, cx);
            });
        });
        settle(vcx);
        assert!(silent_listener.accept().is_err());
        view.read_with(vcx, |v, cx| {
            assert!(!v.tools.updates.startup_checked);
            assert_eq!(v.alerts.host.read(cx).active_count(), 0);
        });

        assert_eq!(configured_repo(), Some("1ps3/Finseerr"));

        // 4. Opted in and due: single-shot startup check runs once, sanitizes notes,
        //    verifies release URL, stamps last_update_check, and posts a non-intrusive toast.
        let (mock_url, worker) = crate::seerr::tests::mock(vec![(
            200,
            "Content-Type: application/json\r\n",
            json!({
                "tag_name": "v99.1.0",
                "name": "FinSeerr 99.1.0",
                "html_url": "https://github.com/org/FinSeerr/releases/tag/v99.1.0",
                "body": "- Fixed audio\n<script>bad()</script>",
                "assets": [{"browser_download_url": "https://evil.invalid/app.exe"}]
            }),
        )]);
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.edit_preferences(
                    |s| {
                        s.auto_updates = true;
                        s.last_update_check = 0;
                    },
                    cx,
                );
                v.start_update_check_at("org/FinSeerr", mock_url, now, cx);
                // Second call in the same launch is ignored (no polling).
                v.start_update_check_at(
                    "org/FinSeerr",
                    silent_url.clone(),
                    now + 2 * AUTO_CHECK_INTERVAL_SECS,
                    cx,
                );
            });
        });
        settle(vcx);
        assert!(silent_listener.accept().is_err());
        assert_eq!(worker.join().unwrap().len(), 1);
        view.read_with(vcx, |v, cx| {
            assert!(v.tools.updates.startup_checked);
            assert!(!v.tools.updates.checking);
            assert_eq!(v.preferences.snapshot().last_update_check, now);
            assert_eq!(v.tools.updates.status, "Version 99.1.0 is available.");
            let info = v.tools.updates.release.as_ref().unwrap();
            assert_eq!(info.tag, "v99.1.0");
            assert_eq!(info.notes, "• Fixed audio");
            assert_eq!(
                info.url.as_deref(),
                Some("https://github.com/org/FinSeerr/releases/tag/v99.1.0")
            );
            assert_eq!(v.alerts.host.read(cx).active_count(), 1);
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn settings_displays_sanitized_notes_and_opens_explicit_verified_release_link(
        cx: &mut TestAppContext,
    ) {
        {
            let (view, vcx) = crate::tests::setup(cx);
            let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
            vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
            vcx.update(|w, app| {
                view.update(app, |v, cx| {
                    let choices = v.preferences.snapshot();
                    let plan = SettingsPlan::new([SettingsCategory::new("general", "General")
                        .row(automatic_updates(&choices, cx))
                        .row(updates_for(Some("org/FinSeerr"), cx))])
                    .unwrap();
                    v.settings.update(cx, |sheet, cx| {
                        sheet.replace(plan, w, cx);
                        assert!(sheet.open(w, cx));
                    });
                });
            });
            draw(vcx);

            // Opt-in switch defaults off and toggles auto_updates cleanly.
            assert!(!view.read_with(vcx, |v, _| v.preferences.snapshot().auto_updates));
            let toggle = vcx.debug_bounds("auto-updates").unwrap().center();
            vcx.simulate_click(toggle, Default::default());
            draw(vcx);
            assert!(view.read_with(vcx, |v, _| v.preferences.snapshot().auto_updates));
            assert!(vcx.debug_bounds("release-notes").is_none());
            assert!(vcx.debug_bounds("open-release").is_none());
            assert!(vcx.debug_bounds("open-releases").is_some());

            // Without a verified html_url, notes display without an explicit release link button.
            let unverified_link = parse_release(
                "org/FinSeerr",
                &json!({
                    "tag_name": "v99.1.0",
                    "body": "- Smoother seek"
                }),
                [0, 1, 0],
            );
            vcx.update(|_, app| {
                view.update(app, |v, cx| {
                    v.apply_update_outcome(unverified_link, false, 1_700_000_000, cx);
                });
            });
            draw(vcx);
            assert!(vcx.debug_bounds("release-notes").is_some());
            assert!(vcx.debug_bounds("open-release").is_none());
            assert!(vcx.debug_bounds("open-releases").is_some());

            // Populate a verified release outcome and verify sanitized notes + explicit link.
            let outcome = parse_release(
                "org/FinSeerr",
                &json!({
                    "tag_name": "v99.1.0",
                    "name": "FinSeerr 99.1.0",
                    "html_url": "https://github.com/org/FinSeerr/releases/tag/v99.1.0",
                    "body": "- Smoother seek [PR #5](https://evil.invalid/pr)\n<script>bad()</script>"
                }),
                [0, 1, 0],
            );
            vcx.update(|_, app| {
                view.update(app, |v, cx| {
                    v.apply_update_outcome(outcome, false, 1_700_000_000, cx);
                });
            });
            draw(vcx);

            assert!(vcx.debug_bounds("release-notes").is_some());
            assert!(vcx.debug_bounds("open-release").is_some());
            vcx.update(|w, _| {
                let tree = w.debug_a11y_tree_json().unwrap();
                assert!(tree.contains("Version 99.1.0 is available."));
                assert!(tree.contains("FinSeerr 99.1.0"));
                assert!(tree.contains("Open v99.1.0 on GitHub"));
                assert!(tree.contains("Smoother seek PR #5"));
                assert!(!tree.contains("bad()"));
                assert!(!tree.contains("evil.invalid"));
            });

            let open_release = vcx.debug_bounds("open-release").unwrap().center();
            vcx.simulate_click(open_release, Default::default());
            draw(vcx);
        }
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/org/FinSeerr/releases/tag/v99.1.0")
        );
    }
}
