//! Same-server on-demand Jellyfin chapter manifest and thumbnail fetching.
//! Preserves Jellyfin's original 0-based `Chapters` array indices so image
//! requests always match `GET /Items/{itemId}/Images/Chapter/{imageIndex}`,
//! never follows redirects, writes nothing to disk, and bounds memory strictly.
use super::{INVALID, Method, Server, TICKS, bytes, field, response, valid_id};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

const MANIFEST_TIMEOUT: Duration = Duration::from_secs(6);
const CHAPTER_IMAGE_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_MANIFEST_BYTES: u64 = 2 << 20;
const MAX_CHAPTER_IMAGE_BYTES: u64 = 1 << 20;
const MAX_CHAPTER_ENTRIES: usize = 1024;
const MIN_CHAPTER_IMAGE_WIDTH: u32 = 64;
const MAX_CHAPTER_IMAGE_WIDTH: u32 = 480;
const MAX_CHAPTER_IMAGE_HEIGHT: u32 = 360;

fn id_matches(segment: &str, expected: &str) -> bool {
    if segment.eq_ignore_ascii_case(expected) {
        return true;
    }
    match (Uuid::parse_str(segment), Uuid::parse_str(expected)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn is_supported_image(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8, 0xff])
        || data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        || (data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

/// Parse Jellyfin's raw `Chapters` array into `(raw_index, start_seconds, image_tag)`
/// tuples sorted by start time. Captures each entry's 0-based JSON array index
/// before filtering, sorting or deduplicating so `Images/Chapter/{imageIndex}`
/// always addresses the exact server-side chapter entry.
fn parse_chapter_entries(value: &Value, duration: f64) -> Vec<(usize, f64, Option<String>)> {
    let mut entries: Vec<(usize, f64, Option<String>)> = value
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .take(MAX_CHAPTER_ENTRIES)
        .filter_map(|(raw_index, chapter)| {
            if i32::try_from(raw_index).is_err() {
                return None;
            }
            let seconds = chapter["StartPositionTicks"].as_u64()? as f64 / TICKS;
            if !seconds.is_finite() || (duration > 0. && seconds >= duration) {
                return None;
            }
            let tag = field(chapter, "ImageTag");
            let tag = valid_id(tag).then(|| tag.to_owned());
            Some((raw_index, seconds, tag))
        })
        .collect();

    entries.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| b.2.is_some().cmp(&a.2.is_some()))
            .then_with(|| a.0.cmp(&b.0))
    });
    entries.dedup_by(|a, b| a.1 == b.1);
    entries
}

impl Server {
    /// Fetch the authenticated item's chapter manifest from the same Jellyfin
    /// server, returning `(image_index, start_seconds, image_tag)` entries
    /// ordered by start time.
    pub fn chapter_thumbnails(
        &self,
        item_id: &str,
    ) -> Result<Vec<(usize, f64, Option<String>)>, String> {
        if !valid_id(item_id) {
            return Err(INVALID.into());
        }
        let reply = response(
            self.api
                .request(Method::GET, &format!("Items/{item_id}"))
                .timeout(MANIFEST_TIMEOUT)
                .query(&[("UserId", self.user.as_str()), ("Fields", "Chapters")]),
        )?;
        let item: Value =
            serde_json::from_slice(&bytes(reply, MAX_MANIFEST_BYTES)?).map_err(|_| INVALID)?;
        if !id_matches(field(&item, "Id"), item_id) {
            return Err(INVALID.into());
        }
        let duration = item["RunTimeTicks"].as_u64().unwrap_or(0) as f64 / TICKS;
        Ok(parse_chapter_entries(&item["Chapters"], duration))
    }

    /// Fetch a single chapter thumbnail strictly from the same authenticated
    /// Jellyfin server via `GET /Items/{itemId}/Images/Chapter/{imageIndex}`.
    /// Keeps all bytes in memory and enforces strict size and header checks.
    pub fn chapter_image(
        &self,
        item_id: &str,
        index: usize,
        tag: Option<&str>,
        max_width: u32,
    ) -> Result<Vec<u8>, String> {
        if !valid_id(item_id) || i32::try_from(index).is_err() || max_width == 0 {
            return Err(INVALID.into());
        }
        if let Some(tag) = tag
            && !valid_id(tag)
        {
            return Err(INVALID.into());
        }
        let width = max_width.clamp(MIN_CHAPTER_IMAGE_WIDTH, MAX_CHAPTER_IMAGE_WIDTH);
        let mut request = self
            .api
            .request(
                Method::GET,
                &format!("Items/{item_id}/Images/Chapter/{index}"),
            )
            .timeout(CHAPTER_IMAGE_TIMEOUT)
            .query(&[
                ("MaxWidth", width.to_string()),
                ("MaxHeight", MAX_CHAPTER_IMAGE_HEIGHT.to_string()),
                ("Quality", "82".to_owned()),
                ("Format", "Jpg".to_owned()),
            ]);
        if let Some(tag) = tag {
            request = request.query(&[("Tag", tag)]);
        }
        let image = bytes(response(request)?, MAX_CHAPTER_IMAGE_BYTES)?;
        if !is_supported_image(&image) {
            return Err(INVALID.into());
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::tests::credentials;
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    struct RawReply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    }

    impl RawReply {
        fn json(status: u16, value: Value) -> Self {
            Self {
                status,
                headers: vec![("Content-Type", "application/json".into())],
                body: value.to_string().into_bytes(),
            }
        }

        fn bytes(status: u16, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: body.into(),
            }
        }

        fn redirect(location: &str) -> Self {
            Self {
                status: 302,
                headers: vec![("Location", location.into())],
                body: Vec::new(),
            }
        }
    }

    fn mock_raw(replies: Vec<RawReply>) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut length = 0usize;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; length];
                reader.read_exact(&mut body).unwrap();
                requests.push(head);
                write!(conn, "HTTP/1.1 {} Mock\r\n", reply.status).unwrap();
                for (name, value) in &reply.headers {
                    write!(conn, "{name}: {value}\r\n").unwrap();
                }
                write!(
                    conn,
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.body.len()
                )
                .unwrap();
                conn.write_all(&reply.body).unwrap();
            }
            requests
        });
        (address, worker)
    }

    #[test]
    fn chapter_manifest_preserves_raw_jellyfin_indices_and_valid_tags() {
        let value = json!([
            {"StartPositionTicks": -1, "Name": "Negative", "ImageTag": "ignored"},
            {"Name": "Missing ticks", "ImageTag": "also_ignored"},
            {"StartPositionTicks": 600_000_000, "Name": "Duplicate untagged"},
            {"StartPositionTicks": 600_000_000, "Name": "Duplicate tagged", "ImageTag": "tag60"},
            {"StartPositionTicks": 0, "Name": "Intro", "ImageTag": "tag0"},
            {"StartPositionTicks": 900_000_000, "Name": "No image"},
            {"StartPositionTicks": 1_000_000_000, "Name": "Bad tag", "ImageTag": "../evil"},
            {"StartPositionTicks": 1_200_000_000, "Name": "At duration", "ImageTag": "end"}
        ]);
        let entries = parse_chapter_entries(&value, 120.0);
        assert_eq!(
            entries,
            vec![
                (4, 0.0, Some("tag0".into())),
                (3, 60.0, Some("tag60".into())),
                (5, 90.0, None),
                (6, 100.0, None),
            ]
        );
    }

    #[test]
    fn chapter_requests_stay_on_same_server_authenticated_and_validated() {
        let sample_jpg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
        let sample_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00];
        let sample_webp = b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec();
        let oversized = {
            let mut v = vec![0xff, 0xd8, 0xff];
            v.resize((MAX_CHAPTER_IMAGE_BYTES as usize) + 64, 0xaa);
            v
        };
        let item_id = "0123456789abcdef0123456789abcdef";
        let (address, worker) = mock_raw(vec![
            RawReply::json(200, credentials()),
            RawReply::json(200, json!({"ServerName": "Home"})),
            // 1. Valid manifest with hyphenated UUID returned by Jellyfin.
            RawReply::json(
                200,
                json!({
                    "Id": "01234567-89ab-cdef-0123-456789abcdef",
                    "RunTimeTicks": 1_200_000_000u64,
                    "Chapters": [
                        {"StartPositionTicks": 600_000_000u64, "Name": "Second", "ImageTag": "abc123"},
                        {"StartPositionTicks": 0u64, "Name": "First", "ImageTag": "def456"}
                    ]
                }),
            ),
            // 2. Mismatched item ID in manifest response.
            RawReply::json(200, json!({"Id": "wrong-item", "Chapters": []})),
            // 3. Valid JPEG chapter image with Tag.
            RawReply::bytes(200, sample_jpg.clone()),
            // 4. Valid PNG chapter image without Tag.
            RawReply::bytes(200, sample_png.clone()),
            // 5. Valid WebP chapter image.
            RawReply::bytes(200, sample_webp.clone()),
            // 6. Redirect to off-server origin must be rejected.
            RawReply::redirect("https://evil.example/steal.jpg"),
            // 7. Non-image response must be rejected.
            RawReply::bytes(200, b"<html>secret server error</html>".to_vec()),
            // 8. Oversized response must be rejected.
            RawReply::bytes(200, oversized),
            // 9. 404 response must return sanitized error.
            RawReply::bytes(404, b"private-token-body".to_vec()),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();

        // Client-side validation rejects invalid IDs, indices, tags, and widths before any I/O.
        assert!(server.chapter_thumbnails("../escape").is_err());
        assert!(server.chapter_image("../escape", 0, None, 320).is_err());
        assert!(
            server
                .chapter_image(item_id, usize::MAX, None, 320)
                .is_err()
        );
        assert!(
            server
                .chapter_image(item_id, 0, Some("../bad"), 320)
                .is_err()
        );
        assert!(server.chapter_image(item_id, 0, None, 0).is_err());

        let manifest = server.chapter_thumbnails(item_id).unwrap();
        assert_eq!(
            manifest,
            vec![
                (1, 0.0, Some("def456".into())),
                (0, 60.0, Some("abc123".into())),
            ]
        );
        assert!(server.chapter_thumbnails(item_id).is_err());

        assert_eq!(
            server
                .chapter_image(item_id, 1, Some("def456"), 320)
                .unwrap(),
            sample_jpg
        );
        assert_eq!(
            server.chapter_image(item_id, 0, None, 1000).unwrap(),
            sample_png
        );
        assert_eq!(
            server.chapter_image(item_id, 2, None, 16).unwrap(),
            sample_webp
        );
        let redirect_err = server.chapter_image(item_id, 0, None, 320).err().unwrap();
        assert!(!redirect_err.contains("evil.example"));
        assert!(server.chapter_image(item_id, 0, None, 320).is_err());
        assert!(server.chapter_image(item_id, 0, None, 320).is_err());
        let not_found_err = server.chapter_image(item_id, 0, None, 320).err().unwrap();
        assert!(!not_found_err.contains("private-token-body"));
        assert!(!not_found_err.contains("fake-token"));

        let requests = worker.join().unwrap();
        assert!(requests[2].starts_with(&format!(
            "GET /base/Items/{item_id}?UserId=me&Fields=Chapters "
        )));
        assert!(requests[2].contains("fake-token"));
        assert!(requests[4].starts_with(&format!(
            "GET /base/Items/{item_id}/Images/Chapter/1?MaxWidth=320&MaxHeight=360&Quality=82&Format=Jpg&Tag=def456 "
        )));
        assert!(!requests[4].lines().next().unwrap().contains("fake-token"));
        assert!(requests[4].contains("fake-token"));
        // Width clamped to MAX_CHAPTER_IMAGE_WIDTH (480) and MIN_CHAPTER_IMAGE_WIDTH (64).
        assert!(requests[5].contains(&format!(
            "/base/Items/{item_id}/Images/Chapter/0?MaxWidth=480&MaxHeight=360&Quality=82&Format=Jpg "
        )));
        assert!(requests[6].contains(&format!(
            "/base/Items/{item_id}/Images/Chapter/2?MaxWidth=64&MaxHeight=360&Quality=82&Format=Jpg "
        )));
    }
}
