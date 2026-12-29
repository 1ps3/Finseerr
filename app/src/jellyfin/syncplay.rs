//! Authenticated Jellyfin SyncPlay requests and WebSocket payloads.
use super::{
    INVALID, MOVIE_FIELDS, Method, Movie, Server, TICKS, bytes, field, response,
    socket::SyncSocket, ticks, valid_id,
};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const LIMIT: u64 = 2 << 20;
const MAX_QUEUE: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncPlayGroup {
    pub group_id: String,
    pub group_name: String,
    pub state: GroupState,
    pub participants: Vec<String>,
    pub last_updated_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupState {
    Idle,
    Waiting,
    Paused,
    Playing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlayQueueItem {
    pub item_id: String,
    pub playlist_item_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayQueueUpdate {
    pub reason: String,
    pub playlist: Vec<PlayQueueItem>,
    pub playing_item_index: Option<usize>,
    pub start_position_secs: f64,
    pub is_playing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GroupUpdate {
    GroupJoined(SyncPlayGroup),
    GroupLeft,
    UserJoined(String),
    UserLeft(String),
    StateUpdate { state: GroupState, reason: String },
    PlayQueue(PlayQueueUpdate),
    GroupDoesNotExist,
    NotInGroup,
    LibraryAccessDenied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Unpause,
    Pause,
    Seek,
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SyncPlayCommand {
    pub group_id: String,
    pub playlist_item_id: Option<String>,
    pub command: CommandKind,
    pub when_utc_ms: Option<i64>,
    pub emitted_at_ms: Option<i64>,
    pub position_secs: Option<f64>,
}

fn month_lengths(year: i64) -> [i64; 12] {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

/// Parse Jellyfin's Gregorian timestamps. Truncate .NET's 100 ns precision
/// only after validating every digit, including the discarded ones.
pub(crate) fn parse_utc_millis(iso: &str) -> Option<i64> {
    if !iso.is_ascii()
        || !(20..=33).contains(&iso.len())
        || &iso[4..5] != "-"
        || &iso[7..8] != "-"
        || &iso[10..11] != "T"
        || &iso[13..14] != ":"
        || &iso[16..17] != ":"
    {
        return None;
    }
    fn number(s: &str) -> Option<i64> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    let year = number(&iso[..4])?;
    let month = number(&iso[5..7])? as usize;
    let day = number(&iso[8..10])?;
    let hour = number(&iso[11..13])?;
    let minute = number(&iso[14..16])?;
    let second = number(&iso[17..19])?;
    let lengths = month_lengths(year);
    if year == 0
        || !(1..=12).contains(&month)
        || !(1..=lengths[month - 1]).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let suffix = &iso[19..];
    let (fraction, offset_minutes) = if let Some(f) = suffix.strip_suffix('Z') {
        (f, 0)
    } else {
        let (f, zone) = suffix.split_at_checked(suffix.len().checked_sub(6)?)?;
        let sign = match &zone[..1] {
            "+" => 1,
            "-" => -1,
            _ => return None,
        };
        let h = number(&zone[1..3])?;
        let m = number(&zone[4..])?;
        if &zone[3..4] != ":" || h > 23 || m > 59 {
            return None;
        }
        (f, sign * (h * 60 + m))
    };
    let ms = if fraction.is_empty() {
        0
    } else {
        let digits = fraction.strip_prefix('.')?;
        if !(1..=7).contains(&digits.len()) {
            return None;
        }
        number(digits)? * 10_i64.pow(7 - digits.len() as u32) / 10_000
    };
    let days = days_before_year(year) - days_before_year(1970)
        + lengths[..month - 1].iter().sum::<i64>()
        + day
        - 1;
    Some((((days * 24 + hour) * 60 + minute - offset_minutes) * 60 + second) * 1000 + ms)
}

pub(crate) fn utc_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
pub(crate) fn format_utc_now() -> String {
    format_utc_millis(utc_now_ms())
}

pub(crate) fn format_utc_millis(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000) + days_before_year(1970);
    let mut year = days * 400 / 146097 + 1;
    while days_before_year(year) > days {
        year -= 1;
    }
    while days_before_year(year + 1) <= days {
        year += 1;
    }
    let mut day = days - days_before_year(year) + 1;
    let mut month = 1;
    for length in month_lengths(year) {
        if day <= length {
            break;
        }
        day -= length;
        month += 1;
    }
    let t = ms.rem_euclid(86_400_000);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        t / 3_600_000,
        t / 60_000 % 60,
        t / 1000 % 60,
        t % 1000
    )
}

fn state(v: &Value) -> Option<GroupState> {
    Some(match field(v, "State") {
        "Idle" => GroupState::Idle,
        "Waiting" => GroupState::Waiting,
        "Paused" => GroupState::Paused,
        "Playing" => GroupState::Playing,
        _ => return None,
    })
}

fn id(v: &Value, key: &str) -> Option<String> {
    let s = v[key].as_str()?;
    valid_id(s).then(|| s.to_owned())
}

fn label(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)).then(|| s.into())
}

fn group(v: &Value) -> Option<SyncPlayGroup> {
    let participants = match &v["Participants"] {
        Value::Null => Vec::new(),
        Value::Array(a) if a.len() <= MAX_QUEUE => a
            .iter()
            .map(|p| label(p.as_str()?))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    Some(SyncPlayGroup {
        group_id: id(v, "GroupId")?,
        group_name: label(field(v, "GroupName"))?,
        state: state(v)?,
        participants,
        last_updated_at: v["LastUpdatedAt"].as_str().and_then(label),
    })
}

fn queue(v: &Value) -> Option<PlayQueueUpdate> {
    let entries = v["Playlist"].as_array()?;
    if entries.len() > MAX_QUEUE {
        return None;
    }
    // Never compact an invalid entry and shift the server's selected index.
    let playlist = entries
        .iter()
        .map(|e| {
            Some(PlayQueueItem {
                item_id: id(e, "ItemId")?,
                playlist_item_id: id(e, "PlaylistItemId")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let playing_item_index = if v["PlayingItemIndex"].is_null() || v["PlayingItemIndex"] == -1 {
        None
    } else {
        let i = usize::try_from(v["PlayingItemIndex"].as_u64()?).ok()?;
        if i >= playlist.len() {
            return None;
        }
        Some(i)
    };
    Some(PlayQueueUpdate {
        reason: field(v, "Reason").into(),
        playlist,
        playing_item_index,
        start_position_secs: if v["StartPositionTicks"].is_null() {
            0.
        } else {
            v["StartPositionTicks"].as_u64()? as f64 / TICKS
        },
        is_playing: v["IsPlaying"].as_bool().unwrap_or(false),
    })
}

pub(crate) fn parse_group_update(data: &Value) -> Option<GroupUpdate> {
    let v = &data["Data"];
    Some(match field(data, "Type") {
        "GroupJoined" => GroupUpdate::GroupJoined(group(v)?),
        "GroupLeft" => GroupUpdate::GroupLeft,
        "UserJoined" => GroupUpdate::UserJoined(label(v.as_str()?)?),
        "UserLeft" => GroupUpdate::UserLeft(label(v.as_str()?)?),
        "StateUpdate" => GroupUpdate::StateUpdate {
            state: state(v)?,
            reason: field(v, "Reason").into(),
        },
        "PlayQueue" => GroupUpdate::PlayQueue(queue(v)?),
        "GroupDoesNotExist" => GroupUpdate::GroupDoesNotExist,
        "NotInGroup" => GroupUpdate::NotInGroup,
        "LibraryAccessDenied" => GroupUpdate::LibraryAccessDenied,
        _ => return None,
    })
}

pub(crate) fn parse_command(data: &Value) -> Option<SyncPlayCommand> {
    let command = match field(data, "Command") {
        "Unpause" => CommandKind::Unpause,
        "Pause" => CommandKind::Pause,
        "Seek" => CommandKind::Seek,
        "Stop" => CommandKind::Stop,
        _ => return None,
    };
    let position_secs = if data["PositionTicks"].is_null() {
        None
    } else {
        Some(data["PositionTicks"].as_u64()? as f64 / TICKS)
    };
    if command == CommandKind::Seek && position_secs.is_none() {
        return None;
    }
    Some(SyncPlayCommand {
        group_id: id(data, "GroupId")?,
        playlist_item_id: if data["PlaylistItemId"].is_null() {
            None
        } else {
            Some(id(data, "PlaylistItemId")?)
        },
        command,
        position_secs,
        when_utc_ms: parse_utc_millis(field(data, "When")),
        emitted_at_ms: parse_utc_millis(field(data, "EmittedAt")),
    })
}

fn checked_id(s: &str) -> Result<&str, String> {
    valid_id(s).then_some(s).ok_or_else(|| INVALID.into())
}

fn position(seconds: f64) -> Result<i64, String> {
    if !(0.0..i64::MAX as f64 / TICKS).contains(&seconds) {
        return Err(INVALID.into());
    }
    Ok(ticks(seconds))
}

impl Server {
    fn syncplay_post(&self, path: &str, body: Value) -> Result<(), String> {
        let mut request = self.api.request(Method::POST, path).timeout(TIMEOUT);
        if !body.is_null() {
            request = request.json(&body);
        }
        response(request).map(|_| ())
    }

    fn syncplay_get(&self, path: &str) -> Result<Value, String> {
        let r = response(self.api.request(Method::GET, path).timeout(TIMEOUT))?;
        serde_json::from_slice(&bytes(r, LIMIT)?).map_err(|_| INVALID.into())
    }

    pub(crate) fn syncplay_report_capabilities(&self) -> Result<(), String> {
        self.syncplay_post(
            "Sessions/Capabilities/Full",
            json!({
                "PlayableMediaTypes":["Video"],"SupportedCommands":["PlayState","Play","PlayNext"],
                "SupportsMediaControl":true,"SupportsPersistentIdentifier":true
            }),
        )
    }

    pub(crate) fn syncplay_list(&self) -> Result<Vec<SyncPlayGroup>, String> {
        let v = self.syncplay_get("SyncPlay/List")?;
        v.as_array()
            .filter(|a| a.len() <= MAX_QUEUE)
            .ok_or(INVALID)?
            .iter()
            .map(|v| group(v).ok_or_else(|| INVALID.into()))
            .collect()
    }

    pub(crate) fn syncplay_new(&self, group_name: &str) -> Result<SyncPlayGroup, String> {
        let name = label(group_name).ok_or("Enter a valid group name.")?;
        let r = response(
            self.api
                .request(Method::POST, "SyncPlay/New")
                .timeout(TIMEOUT)
                .json(&json!({"GroupName":name})),
        )?;
        let body = bytes(r, LIMIT)?;
        if !body.iter().all(u8::is_ascii_whitespace) {
            return group(&serde_json::from_slice(&body).map_err(|_| INVALID)?)
                .ok_or_else(|| INVALID.into());
        }
        let mut matches = self
            .syncplay_list()?
            .into_iter()
            .filter(|g| g.group_name == name);
        let Some(first) = matches.next() else {
            return Err("Couldn’t find the new group. Refresh the group list.".into());
        };
        if matches.next().is_some() {
            return Err("Several groups have this name. Select yours from the group list.".into());
        }
        Ok(first)
    }

    pub(crate) fn syncplay_join(&self, group_id: &str) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Join", json!({"GroupId":checked_id(group_id)?}))
    }

    pub(crate) fn syncplay_leave(&self) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Leave", Value::Null)
    }
    pub(crate) fn syncplay_pause(&self) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Pause", Value::Null)
    }
    pub(crate) fn syncplay_unpause(&self) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Unpause", Value::Null)
    }
    #[cfg_attr(not(test), allow(dead_code, reason = "No group stop control yet"))]
    pub(crate) fn syncplay_stop(&self) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Stop", Value::Null)
    }
    pub(crate) fn syncplay_seek(&self, position_secs: f64) -> Result<(), String> {
        self.syncplay_post(
            "SyncPlay/Seek",
            json!({"PositionTicks":position(position_secs)?}),
        )
    }

    pub(crate) fn syncplay_set_new_queue(
        &self,
        item_ids: &[String],
        playing_index: usize,
        start_position_secs: f64,
    ) -> Result<(), String> {
        if playing_index >= item_ids.len()
            || item_ids.len() > MAX_QUEUE
            || !item_ids.iter().all(|s| valid_id(s))
        {
            return Err(INVALID.into());
        }
        self.syncplay_post(
            "SyncPlay/SetNewQueue",
            json!({
                "PlayingQueue": item_ids,
                "PlayingItemPosition": playing_index,
                "StartPositionTicks": position(start_position_secs)?
            }),
        )
    }

    fn syncplay_status(
        &self,
        path: &str,
        position_secs: f64,
        is_playing: bool,
        playlist_item_id: &str,
        when_utc: &str,
    ) -> Result<(), String> {
        parse_utc_millis(when_utc).ok_or(INVALID)?;
        self.syncplay_post(
            path,
            json!({
                "PositionTicks": position(position_secs)?,
                "IsPlaying": is_playing,
                "PlaylistItemId": checked_id(playlist_item_id)?,
                "When": when_utc
            }),
        )
    }
    pub(crate) fn syncplay_buffering(
        &self,
        position_secs: f64,
        is_playing: bool,
        playlist_item_id: &str,
        when_utc: &str,
    ) -> Result<(), String> {
        self.syncplay_status(
            "SyncPlay/Buffering",
            position_secs,
            is_playing,
            playlist_item_id,
            when_utc,
        )
    }
    pub(crate) fn syncplay_ready(
        &self,
        position_secs: f64,
        is_playing: bool,
        playlist_item_id: &str,
        when_utc: &str,
    ) -> Result<(), String> {
        self.syncplay_status(
            "SyncPlay/Ready",
            position_secs,
            is_playing,
            playlist_item_id,
            when_utc,
        )
    }
    pub(crate) fn syncplay_ping(&self, ping_ms: u64) -> Result<(), String> {
        self.syncplay_post("SyncPlay/Ping", json!({"Ping":ping_ms}))
    }
    pub(crate) fn syncplay_set_ignore_wait(&self, ignore: bool) -> Result<(), String> {
        self.syncplay_post("SyncPlay/SetIgnoreWait", json!({"IgnoreWait": ignore}))
    }
    pub(crate) fn syncplay_server_time(&self) -> Result<i64, String> {
        let v = self.syncplay_get("GetUtcTime")?;
        parse_utc_millis(field(&v, "ResponseTransmissionTime")).ok_or_else(|| INVALID.into())
    }
    #[cfg_attr(not(test), allow(dead_code, reason = "No group queue controls yet"))]
    pub(crate) fn syncplay_next_item(&self, playlist_item_id: &str) -> Result<(), String> {
        self.syncplay_post(
            "SyncPlay/NextItem",
            json!({"PlaylistItemId":checked_id(playlist_item_id)?}),
        )
    }
    #[cfg_attr(not(test), allow(dead_code, reason = "No group queue controls yet"))]
    pub(crate) fn syncplay_previous_item(&self, playlist_item_id: &str) -> Result<(), String> {
        self.syncplay_post(
            "SyncPlay/PreviousItem",
            json!({"PlaylistItemId":checked_id(playlist_item_id)?}),
        )
    }
    pub(crate) fn syncplay_socket(&self) -> Result<SyncSocket, String> {
        let socket = SyncSocket::connect(
            self.api.base.clone(),
            self.api.authorization.clone(),
            self.api.device_id.clone(),
        )?;
        // Create and Join can emit the initial queue before their HTTP response.
        socket.wait_connected(Duration::from_secs(12))?;
        Ok(socket)
    }
    pub(crate) fn item_by_id(&self, item_id: &str) -> Result<Movie, String> {
        let item_id = checked_id(item_id)?;
        let r = response(
            self.api
                .request(Method::GET, &format!("Items/{item_id}"))
                .timeout(TIMEOUT)
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("Fields", MOVIE_FIELDS),
                    ("EnableUserData", "true"),
                ]),
        )?;
        let v: Value = serde_json::from_slice(&bytes(r, LIMIT)?).map_err(|_| INVALID)?;
        let actual = field(&v, "Id");
        if !(actual.eq_ignore_ascii_case(item_id)
            || matches!((Uuid::parse_str(actual),Uuid::parse_str(item_id)),(Ok(a),Ok(b)) if a==b))
            || !matches!(field(&v, "Type"), "Movie" | "Episode")
        {
            return Err(INVALID.into());
        }
        Movie::parse(&v, &self.id)
    }
}

#[cfg(test)]
pub(crate) fn mock_room_server(
    count: usize,
) -> (Server, std::thread::JoinHandle<Vec<(String, Value)>>) {
    let mut replies = vec![(200, super::tests::credentials()), (200, json!({}))];
    replies.extend(std::iter::repeat_n((204, Value::Null), count));
    let (address, worker) = super::tests::mock(replies);
    (Server::login(&address, "me", "secret").unwrap(), worker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::tests::{credentials, mock};

    #[test]
    fn capabilities_and_clock_use_authenticated_session() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({})),
            (204, Value::Null),
            (
                200,
                json!({"ResponseTransmissionTime":"1970-01-01T00:00:00.125Z"}),
            ),
            (204, Value::Null),
            (204, Value::Null),
            (200, json!([room(), room()])),
            (403, json!("private-token")),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        server.syncplay_report_capabilities().unwrap();
        assert_eq!(server.syncplay_server_time().unwrap(), 125);
        server.syncplay_ping(40).unwrap();
        assert!(server.syncplay_new("Film").is_err());
        assert!(server.syncplay_socket().is_err());
        let requests = worker.join().unwrap();
        assert!(
            requests[2]
                .0
                .starts_with("POST /base/Sessions/Capabilities/Full ")
        );
        assert_eq!(
            requests[2].1,
            json!({
                "PlayableMediaTypes":["Video"],"SupportedCommands":["PlayState","Play","PlayNext"],
                "SupportsMediaControl":true,"SupportsPersistentIdentifier":true
            })
        );
        assert!(requests[3].0.starts_with("GET /base/GetUtcTime "));
        assert_eq!(requests[4].1, json!({"Ping":40}));
        assert!(requests[7].0.starts_with("GET /base/socket?deviceId="));
    }

    #[test]
    fn utc_epoch_offsets_fractions_and_leap_days() {
        for (input, ms) in [
            ("1970-01-01T00:00:00Z", 0),
            ("1969-12-31T23:59:59.9999999Z", -1),
            ("1970-01-01T00:00:00.1+00:00", 100),
            ("1970-01-01T00:00:00.02Z", 20),
            ("1970-01-01T05:30:00.1234567+05:30", 123),
            ("1969-12-31T17:00:00-07:00", 0),
            ("2000-02-29T00:00:00Z", 951782400000),
            ("2024-02-29T00:00:00Z", 1709164800000),
            ("2026-12-29T00:15:30.1234567Z", 1798503330123),
        ] {
            assert_eq!(parse_utc_millis(input), Some(ms), "{input}");
            assert_eq!(parse_utc_millis(&format_utc_millis(ms)), Some(ms));
        }
        assert_eq!(format_utc_millis(-1), "1969-12-31T23:59:59.999Z");
        assert!(parse_utc_millis(&format_utc_now()).is_some());
    }

    #[test]
    fn malformed_utc_is_rejected_without_panics() {
        for s in [
            "",
            "0000-01-01T00:00:00Z",
            "1900-02-29T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2024-02-30T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-00-01T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-11-00T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:60:00Z",
            "2024-01-01T00:00:60Z",
            "2024-01-01T00:00:00",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00.12345678Z",
            "2024-01-01T00:00:00.123xZ",
            "2024-01-01T00:00:00+24:00",
            "2024-01-01T00:00:00+00:60",
            "2024-01-01T00:00:00+0000",
            "2024-01-01T00:00:00Z!",
            "2024-01-01 +1:00:00Z",
            "🌏🌏🌏🌏🌏🌏",
        ] {
            assert_eq!(parse_utc_millis(s), None, "{s}");
        }
    }

    fn room() -> Value {
        json!({"GroupId":"g","GroupName":"Film","State":"Idle","Participants":["Sam"],"LastUpdatedAt":"2026-12-29T00:00:00Z"})
    }

    #[test]
    fn command_playlist_id_is_optional_but_must_be_valid_when_present() {
        let mut data = json!({"GroupId":"g","Command":"Pause"});
        assert_eq!(parse_command(&data).unwrap().playlist_item_id, None);
        data["PlaylistItemId"] = json!("movie-1");
        assert_eq!(
            parse_command(&data).unwrap().playlist_item_id.as_deref(),
            Some("movie-1")
        );
        for invalid in [json!(""), json!("../bad"), json!(3)] {
            data["PlaylistItemId"] = invalid;
            assert!(parse_command(&data).is_none());
        }
    }

    #[test]
    fn parse_commands_and_nested_updates() {
        let cmd = parse_command(
            &json!({"GroupId":"g","Command":"Seek","PositionTicks":12340000,
            "When":"1970-01-01T00:00:01Z","EmittedAt":"1970-01-01T00:00:00Z"}),
        )
        .unwrap();
        assert_eq!(
            cmd,
            SyncPlayCommand {
                group_id: "g".into(),
                playlist_item_id: None,
                command: CommandKind::Seek,
                when_utc_ms: Some(1000),
                emitted_at_ms: Some(0),
                position_secs: Some(1.234)
            }
        );
        assert!(
            parse_command(&json!({"Command":"Seek","GroupId":"g","PositionTicks":-10})).is_none()
        );
        assert!(parse_command(&json!({"Command":"Unknown","GroupId":"g"})).is_none());
        assert_eq!(
            parse_group_update(&json!({"Type":"GroupJoined","Data":room()})),
            Some(GroupUpdate::GroupJoined(group(&room()).unwrap()))
        );
        assert_eq!(
            parse_group_update(
                &json!({"Type":"StateUpdate","Data":{"State":"Waiting","Reason":"Buffer"}})
            ),
            Some(GroupUpdate::StateUpdate {
                state: GroupState::Waiting,
                reason: "Buffer".into()
            })
        );
        let mut q = json!({"Type":"PlayQueue","Data":{"Reason":"NewPlaylist","Playlist":[{"ItemId":"a","PlaylistItemId":"p"}],"PlayingItemIndex":0,"StartPositionTicks":15000000,"IsPlaying":true}});
        let Some(GroupUpdate::PlayQueue(update)) = parse_group_update(&q) else {
            panic!()
        };
        assert_eq!(update.playing_item_index, Some(0));
        assert_eq!(update.start_position_secs, 1.5);
        assert!(update.is_playing);
        q["Data"]["PlayingItemIndex"] = json!(1);
        assert!(parse_group_update(&q).is_none());
        q["Data"]["PlayingItemIndex"] = json!(-1);
        q["Data"]["Playlist"][0]["ItemId"] = json!("../bad");
        assert!(parse_group_update(&q).is_none());
    }

    #[test]
    fn authenticated_group_queue_and_status_requests() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({})),
            (200, json!([room()])),
            (200, room()),
            (204, Value::Null),
            (200, json!([room()])),
            (204, Value::Null),
            (204, Value::Null),
            (204, Value::Null),
            (204, Value::Null),
        ]);
        let s = Server::login(&address, "me", "secret").unwrap();
        assert!(s.syncplay_join("../evil").is_err());
        assert!(s.syncplay_set_new_queue(&["a".into()], 1, 0.).is_err());
        assert!(s.syncplay_set_new_queue(&["../bad".into()], 0, 0.).is_err());
        assert!(s.syncplay_seek(f64::NAN).is_err());
        let list = s.syncplay_list().unwrap();
        assert_eq!(list[0].participants, ["Sam"]);
        assert_eq!(s.syncplay_new("Film").unwrap(), list[0]);
        assert_eq!(s.syncplay_new("Film").unwrap(), list[0]);
        s.syncplay_join("g").unwrap();
        s.syncplay_set_new_queue(&["a".into(), "b".into()], 1, 1.5)
            .unwrap();
        let when = "2026-12-29T00:00:00.000Z";
        s.syncplay_buffering(2.5, true, "p", when).unwrap();
        s.syncplay_ready(2.5, false, "p", when).unwrap();
        let r = worker.join().unwrap();
        for ((head, _), path) in r[2..].iter().zip([
            "List",
            "New",
            "New",
            "List",
            "Join",
            "SetNewQueue",
            "Buffering",
            "Ready",
        ]) {
            let method = if path == "List" { "GET" } else { "POST" };
            assert!(head.starts_with(&format!("{method} /base/SyncPlay/{path} ")));
            assert!(head.contains("fake-token"));
            assert!(!head.lines().next().unwrap().contains("fake-token"));
        }
        assert_eq!(r[3].1, json!({"GroupName":"Film"}));
        assert_eq!(r[6].1, json!({"GroupId":"g"}));
        assert_eq!(
            r[7].1,
            json!({"PlayingQueue":["a","b"],"PlayingItemPosition":1,"StartPositionTicks":15000000})
        );
        for i in [8, 9] {
            assert_eq!(
                r[i].1,
                json!({"PositionTicks":25000000,"When":when,"IsPlaying":i==8,"PlaylistItemId":"p"})
            );
        }
    }

    #[test]
    fn item_by_id_binds_movies_and_episodes_to_the_account() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({})),
            (200, json!({"Id":"a","Type":"Movie"})),
            (
                200,
                json!({"Id":"b","Type":"Episode","SeriesId":"show","IndexNumber":2}),
            ),
            (200, json!({"Id":"evil","Type":"Movie"})),
            (200, json!({"Id":"c","Type":"Series"})),
            (302, json!("private-url")),
            (403, json!("private-token")),
        ]);
        let s = Server::login(&address, "me", "secret").unwrap();
        assert!(s.item_by_id("../bad").is_err());
        let movie = s.item_by_id("a").unwrap();
        assert_eq!(movie.account(), s.id);
        assert!(!movie.is_episode());
        let episode = s.item_by_id("b").unwrap();
        assert!(episode.is_episode());
        assert_eq!(episode.episode_number, Some(2));
        assert!(s.item_by_id("a").is_err());
        assert!(s.item_by_id("c").is_err());
        for _ in 0..2 {
            let err = s.item_by_id("c").err().unwrap();
            assert!(
                !err.contains("private") && !err.contains("fake-token") && !err.contains(&address)
            );
        }
        let r = worker.join().unwrap();
        assert!(r[2].0.starts_with("GET /base/Items/a?UserId=me&Fields="));
        assert!(r[2].0.contains("EnableUserData=true"));
    }
}
