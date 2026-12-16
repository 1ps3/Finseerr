//! Read-only Radarr/Sonarr quality (and legacy Sonarr v3 language) profile lookup
//! for FinSeerr's "Prefer English downloads" request option.
//!
//! Upstream Seerr (`seerr-team/seerr`) exposes no direct download-language field on
//! `POST /api/v1/request`. When the signed-in account holds `ADMIN`,
//! `MANAGE_REQUESTS`, or `REQUEST_ADVANCED`, Seerr allows selecting an existing
//! Radarr/Sonarr profile on the confirmed request via `serverId` + `profileId`
//! (and `languageProfileId` on legacy Sonarr v3 for TV).
use super::{INVALID, Seerr, field};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

/// Upstream Seerr permission bitmask constants (`server/lib/permissions.ts`).
pub const PERMISSION_ADMIN: u64 = 2;
pub const PERMISSION_MANAGE_REQUESTS: u64 = 16;
pub const PERMISSION_REQUEST_ADVANCED: u64 = 8192;

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(6);

const NEGATION_TOKENS: &[&str] = &["non", "no", "not", "without", "exclude", "excluding"];
const SUBTITLE_TOKENS: &[&str] = &[
    "sub",
    "subs",
    "subbed",
    "subtitled",
    "subtitle",
    "subtitles",
    "softsub",
    "softsubs",
    "hardsub",
    "hardsubs",
    "cc",
];
const ENGLISH_REGIONS: &[&str] = &["us", "gb", "uk", "au", "ca", "nz"];
const NON_ENGLISH_AFTER_EN: &[&str] = &[
    "fr",
    "vf",
    "vff",
    "vfq",
    "vostfr",
    "francais",
    "français",
    "french",
    "es",
    "esp",
    "espanol",
    "español",
    "spanish",
    "latino",
    "castellano",
    "de",
    "ger",
    "deutsch",
    "german",
    "nl",
    "nederlands",
    "dutch",
    "it",
    "ita",
    "italiano",
    "italian",
    "pt",
    "portugues",
    "português",
    "portuguese",
    "jp",
    "jpn",
    "japanese",
    "kr",
    "kor",
    "korean",
    "cn",
    "zh",
    "chinese",
    "ru",
    "rus",
    "russian",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedProfile {
    pub id: u64,
    pub name: String,
}

/// Explicit per-request override fields supported by `POST /api/v1/request`.
/// Always paired with the verified `server_id` of the default non-4K instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestOverride {
    pub server_id: u64,
    pub profile_id: Option<u64>,
    pub language_profile_id: Option<u64>,
}

impl RequestOverride {
    pub fn is_empty(&self) -> bool {
        self.profile_id.is_none() && self.language_profile_id.is_none()
    }
}

/// English profile overrides available on a single verified default non-4K
/// Radarr (movies) or Sonarr (series) instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerProfiles {
    pub server_id: u64,
    pub server_name: String,
    pub default_profile_name: Option<String>,
    pub default_language_profile_name: Option<String>,
    pub english_quality_profiles: Vec<NamedProfile>,
    /// Populated only for TV when legacy Sonarr v3 returns `languageProfiles`.
    pub english_language_profiles: Vec<NamedProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileLookup {
    /// Signed-in account lacks `ADMIN | MANAGE_REQUESTS | REQUEST_ADVANCED` or
    /// Seerr rejected the service query with HTTP 401/403.
    Unauthorized,
    /// No standard (non-4K) Radarr/Sonarr server is configured on Seerr.
    NoStandardServer,
    /// Standard (non-4K) servers exist without a single unique default instance.
    AmbiguousServer,
    /// Default non-4K instance exists, but no existing profile name indicates English.
    NoEnglishProfile {
        server_name: String,
        default_profile_name: Option<String>,
    },
    /// The server's default profile already appears to be English and no other
    /// English profile overrides exist on this instance.
    AlreadyEnglishDefault {
        server_name: String,
        profile_name: String,
        language_profile: bool,
    },
    /// One or more existing English profile overrides can be explicitly selected.
    Ready(ServerProfiles),
}

pub fn can_override_profiles(permissions: u64) -> bool {
    (permissions & (PERMISSION_ADMIN | PERMISSION_MANAGE_REQUESTS | PERMISSION_REQUEST_ADVANCED))
        != 0
}

struct Token<'a> {
    raw: &'a str,
    lower: String,
    start: usize,
    end: usize,
}

fn tokenize(name: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut start = None;
    for (idx, ch) in name.char_indices() {
        if ch.is_alphanumeric() {
            start.get_or_insert(idx);
        } else if let Some(s) = start.take() {
            let raw = &name[s..idx];
            tokens.push(Token {
                raw,
                lower: raw.to_lowercase(),
                start: s,
                end: idx,
            });
        }
    }
    if let Some(s) = start {
        let raw = &name[s..];
        tokens.push(Token {
            raw,
            lower: raw.to_lowercase(),
            start: s,
            end: name.len(),
        });
    }
    tokens
}

/// Conservative name-based check for an existing English Radarr/Sonarr profile.
/// Seerr's service endpoints only return `{ id, name }`, never the underlying
/// *arr language rules, so this avoids false positives like "Non-English",
/// "Eng Sub", "Open Matte", or foreign phrases using "en".
pub fn is_english_profile_name(name: &str) -> bool {
    let tokens = tokenize(name);
    for (i, tok) in tokens.iter().enumerate() {
        let lower = tok.lower.as_str();
        if !matches!(lower, "english" | "eng" | "en") {
            continue;
        }
        if i > 0 && NEGATION_TOKENS.contains(&tokens[i - 1].lower.as_str()) {
            continue;
        }
        if i + 1 < tokens.len() && SUBTITLE_TOKENS.contains(&tokens[i + 1].lower.as_str()) {
            continue;
        }
        if i > 0 && SUBTITLE_TOKENS.contains(&tokens[i - 1].lower.as_str()) {
            continue;
        }
        if lower == "en" {
            if i + 1 < tokens.len() && NON_ENGLISH_AFTER_EN.contains(&tokens[i + 1].lower.as_str())
            {
                continue;
            }
            let exact_code = tok.raw == "EN" || tokens.len() == 1;
            let region_code =
                i + 1 < tokens.len() && ENGLISH_REGIONS.contains(&tokens[i + 1].lower.as_str());
            let before = name[..tok.start].trim_end().chars().next_back();
            let after = name[tok.end..].trim_start().chars().next();
            let delimited = matches!(before, Some('(' | '[' | '{' | '/' | '_' | '-' | ':'))
                || matches!(after, Some(')' | ']' | '}' | '/' | '_' | '-' | ':'));
            if !(exact_code || region_code || delimited) {
                continue;
            }
        }
        return true;
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
enum ServerSelection {
    NoStandardServer,
    AmbiguousServer,
    Selected { id: u64, name: String },
}

fn service_label(tv: bool) -> &'static str {
    if tv { "Sonarr" } else { "Radarr" }
}

fn select_default_standard_server(raw: &Value, tv: bool) -> Result<ServerSelection, String> {
    let entries = raw.as_array().ok_or(INVALID)?;
    let mut standard_count = 0usize;
    let mut defaults = Vec::new();
    for item in entries {
        // Seerr server IDs are 0-indexed (`0, 1, ...`), unlike TMDB/user IDs.
        let id = item["id"].as_u64().ok_or(INVALID)?;
        let is_4k = item["is4k"].as_bool().ok_or(INVALID)?;
        let is_default = item["isDefault"].as_bool().ok_or(INVALID)?;
        if is_4k {
            continue;
        }
        standard_count += 1;
        if is_default {
            let name = field(item, "name");
            let label = if name.is_empty() {
                format!("{} #{id}", service_label(tv))
            } else {
                name.to_owned()
            };
            defaults.push((id, label));
        }
    }
    if standard_count == 0 {
        return Ok(ServerSelection::NoStandardServer);
    }
    if defaults.len() != 1 {
        return Ok(ServerSelection::AmbiguousServer);
    }
    let (id, name) = defaults.remove(0);
    Ok(ServerSelection::Selected { id, name })
}

fn parse_named_profiles(raw: &Value) -> Result<Vec<NamedProfile>, String> {
    let entries = raw.as_array().ok_or(INVALID)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in entries {
        let Some(id) = item["id"].as_u64().filter(|&id| id > 0) else {
            continue;
        };
        let name = field(item, "name");
        if name.is_empty() || !seen.insert(id) {
            continue;
        }
        out.push(NamedProfile {
            id,
            name: name.to_owned(),
        });
    }
    Ok(out)
}

fn positive_id(raw: &Value, key: &str) -> Option<u64> {
    raw[key].as_u64().filter(|&id| id > 0)
}

fn parse_server_details(
    raw: &Value,
    expected_id: u64,
    fallback_name: &str,
    tv: bool,
) -> Result<ProfileLookup, String> {
    let server = &raw["server"];
    if server["id"].as_u64() != Some(expected_id)
        || server["is4k"].as_bool() != Some(false)
        || server["isDefault"].as_bool() != Some(true)
    {
        return Err(INVALID.into());
    }
    let server_name = match field(server, "name") {
        "" => fallback_name.to_owned(),
        name => name.to_owned(),
    };

    let quality_profiles = parse_named_profiles(&raw["profiles"])?;
    let active_profile_id = positive_id(server, "activeProfileId");
    let anime_profile_differs = tv
        && positive_id(server, "activeAnimeProfileId")
            .is_some_and(|anime_id| Some(anime_id) != active_profile_id);
    // When Sonarr uses a separate anime default profile, avoid hiding an English
    // standard profile as "already default" so anime series can still override it.
    let default_profile_id = (!anime_profile_differs)
        .then_some(active_profile_id)
        .flatten();
    let default_profile_name = default_profile_id.and_then(|id| {
        quality_profiles
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
    });

    // Legacy Sonarr v3 exposes `languageProfiles`; Sonarr v4 returns `null` and
    // Radarr (movies) has no language profiles in Seerr.
    let language_profiles = if tv && !raw["languageProfiles"].is_null() {
        parse_named_profiles(&raw["languageProfiles"])?
    } else {
        Vec::new()
    };
    let active_language_id = tv
        .then(|| positive_id(server, "activeLanguageProfileId"))
        .flatten();
    let anime_language_differs = tv
        && positive_id(server, "activeAnimeLanguageProfileId")
            .is_some_and(|anime_id| Some(anime_id) != active_language_id);
    let default_language_id = (!anime_language_differs)
        .then_some(active_language_id)
        .flatten();
    let default_language_profile_name = default_language_id.and_then(|id| {
        language_profiles
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
    });

    let all_english_quality: Vec<NamedProfile> = quality_profiles
        .into_iter()
        .filter(|p| is_english_profile_name(&p.name))
        .collect();
    let all_english_language: Vec<NamedProfile> = language_profiles
        .into_iter()
        .filter(|p| is_english_profile_name(&p.name))
        .collect();

    let default_quality_is_english =
        default_profile_id.is_some_and(|id| all_english_quality.iter().any(|p| p.id == id));
    let default_language_is_english =
        default_language_id.is_some_and(|id| all_english_language.iter().any(|p| p.id == id));

    let english_quality_profiles: Vec<NamedProfile> = all_english_quality
        .into_iter()
        .filter(|p| Some(p.id) != default_profile_id)
        .collect();
    let english_language_profiles: Vec<NamedProfile> = all_english_language
        .into_iter()
        .filter(|p| Some(p.id) != default_language_id)
        .collect();

    if !english_quality_profiles.is_empty() || !english_language_profiles.is_empty() {
        return Ok(ProfileLookup::Ready(ServerProfiles {
            server_id: expected_id,
            server_name,
            default_profile_name,
            default_language_profile_name,
            english_quality_profiles,
            english_language_profiles,
        }));
    }

    if default_quality_is_english && let Some(profile_name) = default_profile_name {
        return Ok(ProfileLookup::AlreadyEnglishDefault {
            server_name,
            profile_name,
            language_profile: false,
        });
    }
    if default_language_is_english && let Some(profile_name) = default_language_profile_name {
        return Ok(ProfileLookup::AlreadyEnglishDefault {
            server_name,
            profile_name,
            language_profile: true,
        });
    }

    Ok(ProfileLookup::NoEnglishProfile {
        server_name,
        default_profile_name,
    })
}

impl Seerr {
    /// Whether the signed-in account has Seerr permission to supply `serverId`,
    /// `profileId`, or `languageProfileId` on `POST /api/v1/request`.
    pub fn can_override_profiles(&self) -> bool {
        can_override_profiles(self.permissions)
    }

    /// Inspect existing Radarr (movie) or Sonarr (TV) profiles on this Seerr
    /// server's default standard (non-4K) instance. Never writes settings.
    pub fn english_profile_options(&self, tv: bool) -> Result<ProfileLookup, String> {
        if !self.can_override_profiles() {
            return Ok(ProfileLookup::Unauthorized);
        }
        let service = if tv { "sonarr" } else { "radarr" };
        let Some(list) = self.get_optional(&format!("service/{service}"), LOOKUP_TIMEOUT)? else {
            return Ok(ProfileLookup::Unauthorized);
        };
        let (server_id, server_name) = match select_default_standard_server(&list, tv)? {
            ServerSelection::NoStandardServer => return Ok(ProfileLookup::NoStandardServer),
            ServerSelection::AmbiguousServer => return Ok(ProfileLookup::AmbiguousServer),
            ServerSelection::Selected { id, name } => (id, name),
        };
        let Some(detail) =
            self.get_optional(&format!("service/{service}/{server_id}"), LOOKUP_TIMEOUT)?
        else {
            return Ok(ProfileLookup::Unauthorized);
        };
        parse_server_details(&detail, server_id, &server_name, tv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seerr::tests::mock;
    use serde_json::json;

    #[test]
    fn permission_bitmask_matches_upstream_seerr_advanced_request_rules() {
        assert!(!can_override_profiles(0));
        assert!(!can_override_profiles(32)); // REQUEST
        assert!(!can_override_profiles(262_144 | 524_288)); // REQUEST_MOVIE | REQUEST_TV
        assert!(!can_override_profiles(16_384)); // REQUEST_VIEW
        assert!(can_override_profiles(PERMISSION_ADMIN));
        assert!(can_override_profiles(PERMISSION_MANAGE_REQUESTS));
        assert!(can_override_profiles(PERMISSION_REQUEST_ADVANCED));
        assert!(can_override_profiles(32 | PERMISSION_REQUEST_ADVANCED));
    }

    #[test]
    fn english_profile_name_matching_avoids_false_positives() {
        for expected_match in [
            "English",
            "english",
            "English Only",
            "HD-1080p (English)",
            "1080p - English Audio",
            "WEB-1080p [ENG]",
            "1080p_eng",
            "HD-1080p (EN)",
            "HD-1080p (en)",
            "EN - 1080p",
            "1080p EN",
            "1080p en-US",
            "1080p en-GB",
            "en",
            "1080p_en",
            "1080p / en",
            "English Dub",
            "Dual Audio (English)",
            "English + Eng Subs",
        ] {
            assert!(
                is_english_profile_name(expected_match),
                "Expected English match for {expected_match:?}"
            );
        }

        for expected_reject in [
            "",
            "Any",
            "HD-1080p",
            "Ultra-HD",
            "French",
            "Japanese",
            "Original",
            "Non-English",
            "No English",
            "Not English",
            "Exclude English",
            "Without English",
            "Anime (Eng Sub)",
            "Japanese - English Subtitles",
            "Original (EN Subs)",
            "Subtitled EN",
            "Open Matte",
            "Green Screen",
            "Scene 1080p",
            "Bengali",
            "Encoding",
            "Films en Français",
            "Películas en Español",
            "Séries en VOSTFR",
            "Films en HD",
            "1080p - en Français",
        ] {
            assert!(
                !is_english_profile_name(expected_reject),
                "Expected rejection for {expected_reject:?}"
            );
        }
    }

    #[test]
    fn server_selection_scopes_to_unique_default_standard_instance() {
        // Server ID 0 is valid in Seerr; 4K servers are excluded.
        let mixed = json!([
            {"id": 1, "name": "Radarr 4K", "is4k": true, "isDefault": true},
            {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true},
            {"id": 2, "name": "Radarr Foreign", "is4k": false, "isDefault": false}
        ]);
        assert_eq!(
            select_default_standard_server(&mixed, false).unwrap(),
            ServerSelection::Selected {
                id: 0,
                name: "Radarr".into()
            }
        );

        // Only 4K server configured -> never route non-4K request to 4K server.
        let only_4k = json!([
            {"id": 0, "name": "Radarr 4K", "is4k": true, "isDefault": true}
        ]);
        assert_eq!(
            select_default_standard_server(&only_4k, false).unwrap(),
            ServerSelection::NoStandardServer
        );

        // Multiple non-4K servers with no default -> refuse to guess.
        let no_default = json!([
            {"id": 0, "name": "Radarr A", "is4k": false, "isDefault": false},
            {"id": 1, "name": "Radarr B", "is4k": false, "isDefault": false}
        ]);
        assert_eq!(
            select_default_standard_server(&no_default, false).unwrap(),
            ServerSelection::AmbiguousServer
        );

        // Single non-4K server not marked default -> still do not silently select.
        let non_default = json!([
            {"id": 0, "name": "Radarr A", "is4k": false, "isDefault": false}
        ]);
        assert_eq!(
            select_default_standard_server(&non_default, false).unwrap(),
            ServerSelection::AmbiguousServer
        );

        // Two non-4K defaults -> ambiguous, refuse to guess.
        let two_defaults = json!([
            {"id": 0, "name": "Radarr A", "is4k": false, "isDefault": true},
            {"id": 1, "name": "Radarr B", "is4k": false, "isDefault": true}
        ]);
        assert_eq!(
            select_default_standard_server(&two_defaults, false).unwrap(),
            ServerSelection::AmbiguousServer
        );
    }

    #[test]
    fn detail_parsing_handles_radarr_sonarr_v4_v3_and_anime_defaults() {
        // Radarr with selectable English profile, duplicate profile IDs, and bogus
        // languageProfiles ignored for movies.
        let radarr = json!({
            "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
            "profiles": [
                {"id": 1, "name": "HD-1080p"},
                {"id": 6, "name": "HD-1080p (English)"},
                {"id": 6, "name": "HD-1080p (English) Duplicate"},
                {"id": 7, "name": "Anime (Eng Sub)"}
            ],
            "languageProfiles": [{"id": 1, "name": "English"}]
        });
        assert_eq!(
            parse_server_details(&radarr, 0, "Radarr", false).unwrap(),
            ProfileLookup::Ready(ServerProfiles {
                server_id: 0,
                server_name: "Radarr".into(),
                default_profile_name: Some("HD-1080p".into()),
                default_language_profile_name: None,
                english_quality_profiles: vec![NamedProfile {
                    id: 6,
                    name: "HD-1080p (English)".into()
                }],
                english_language_profiles: vec![],
            })
        );

        // Default already English and sole English profile -> AlreadyEnglishDefault.
        let already = json!({
            "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 6},
            "profiles": [
                {"id": 1, "name": "HD-1080p"},
                {"id": 6, "name": "HD-1080p (English)"}
            ]
        });
        assert_eq!(
            parse_server_details(&already, 0, "Radarr", false).unwrap(),
            ProfileLookup::AlreadyEnglishDefault {
                server_name: "Radarr".into(),
                profile_name: "HD-1080p (English)".into(),
                language_profile: false,
            }
        );

        // Sonarr with separate anime default profile keeps English profile selectable.
        let anime_sonarr = json!({
            "server": {
                "id": 0,
                "name": "Sonarr",
                "is4k": false,
                "isDefault": true,
                "activeProfileId": 6,
                "activeAnimeProfileId": 9
            },
            "profiles": [
                {"id": 6, "name": "HD-1080p (English)"},
                {"id": 9, "name": "Anime (Japanese)"}
            ],
            "languageProfiles": null
        });
        assert_eq!(
            parse_server_details(&anime_sonarr, 0, "Sonarr", true).unwrap(),
            ProfileLookup::Ready(ServerProfiles {
                server_id: 0,
                server_name: "Sonarr".into(),
                default_profile_name: None,
                default_language_profile_name: None,
                english_quality_profiles: vec![NamedProfile {
                    id: 6,
                    name: "HD-1080p (English)".into()
                }],
                english_language_profiles: vec![],
            })
        );

        // Sonarr v3 with languageProfiles exposes English language profile even
        // when quality profiles have no English label.
        let sonarr_v3 = json!({
            "server": {
                "id": 2,
                "name": "Sonarr v3",
                "is4k": false,
                "isDefault": true,
                "activeProfileId": 1,
                "activeLanguageProfileId": 2
            },
            "profiles": [{"id": 1, "name": "HD-1080p"}],
            "languageProfiles": [
                {"id": 1, "name": "English"},
                {"id": 2, "name": "Any"}
            ]
        });
        assert_eq!(
            parse_server_details(&sonarr_v3, 2, "Sonarr v3", true).unwrap(),
            ProfileLookup::Ready(ServerProfiles {
                server_id: 2,
                server_name: "Sonarr v3".into(),
                default_profile_name: Some("HD-1080p".into()),
                default_language_profile_name: Some("Any".into()),
                english_quality_profiles: vec![],
                english_language_profiles: vec![NamedProfile {
                    id: 1,
                    name: "English".into()
                }],
            })
        );

        // Mismatched server metadata is rejected.
        let wrong_server = json!({
            "server": {"id": 0, "name": "Radarr 4K", "is4k": true, "isDefault": true},
            "profiles": [{"id": 6, "name": "English"}]
        });
        assert!(parse_server_details(&wrong_server, 0, "Radarr", false).is_err());
    }

    #[test]
    fn unauthorized_account_makes_no_service_calls_and_blocks_overrides() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized": true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly\r\n",
                json!({"id": 5}),
            ),
            (200, "", json!({"id": 5, "permissions": 32})),
        ]);
        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();
        assert!(!seerr.can_override_profiles());
        assert_eq!(
            seerr.english_profile_options(false).unwrap(),
            ProfileLookup::Unauthorized
        );
        assert!(
            seerr
                .request_with_options(
                    8,
                    None,
                    Some(&RequestOverride {
                        server_id: 0,
                        profile_id: Some(6),
                        language_profile_id: None,
                    }),
                )
                .is_err()
        );
        let calls = worker.join().unwrap();
        assert_eq!(calls.len(), 3);
    }

    #[test]
    fn authorized_lookup_and_request_override_use_exact_seerr_api_fields() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized": true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly\r\n",
                json!({"id": 5}),
            ),
            (
                200,
                "",
                json!({"id": 5, "permissions": PERMISSION_REQUEST_ADVANCED}),
            ),
            (
                200,
                "",
                json!([
                    {"id": 1, "name": "Radarr 4K", "is4k": true, "isDefault": true},
                    {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true}
                ]),
            ),
            (
                200,
                "",
                json!({
                    "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
                    "profiles": [
                        {"id": 1, "name": "HD-1080p"},
                        {"id": 6, "name": "HD-1080p (English)"}
                    ]
                }),
            ),
            (200, "", json!({"id": 8, "title": "Film"})),
            (201, "", json!({"id": 100})),
            (
                200,
                "",
                json!({
                    "id": 9,
                    "name": "Series",
                    "seasons": [{"seasonNumber": 2, "episodeCount": 8}]
                }),
            ),
            (201, "", json!({"id": 101})),
            (403, "", json!({"message": "forbidden"})),
            (500, "", json!({"message": "internal secret detail"})),
        ]);
        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();
        assert!(seerr.can_override_profiles());

        let lookup = seerr.english_profile_options(false).unwrap();
        let ProfileLookup::Ready(server) = lookup else {
            panic!("Expected Ready, got {lookup:?}");
        };
        assert_eq!(server.server_id, 0);
        assert_eq!(server.english_quality_profiles[0].id, 6);

        // Movie rejects language_profile_id before sending any HTTP request.
        assert!(
            seerr
                .request_with_options(
                    8,
                    None,
                    Some(&RequestOverride {
                        server_id: 0,
                        profile_id: Some(6),
                        language_profile_id: Some(1),
                    }),
                )
                .is_err()
        );

        seerr
            .request_with_options(
                8,
                None,
                Some(&RequestOverride {
                    server_id: 0,
                    profile_id: Some(6),
                    language_profile_id: None,
                }),
            )
            .unwrap();

        seerr
            .request_with_options(
                9,
                Some(&[2]),
                Some(&RequestOverride {
                    server_id: 0,
                    profile_id: Some(6),
                    language_profile_id: Some(1),
                }),
            )
            .unwrap();

        assert_eq!(
            seerr.english_profile_options(true).unwrap(),
            ProfileLookup::Unauthorized
        );
        let err = seerr.english_profile_options(true).unwrap_err();
        assert!(err.contains("HTTP 500"));
        assert!(!err.contains("internal secret detail"));

        let calls = worker.join().unwrap();
        assert!(calls[3].0.starts_with("GET /seerr/api/v1/service/radarr "));
        assert!(
            calls[4]
                .0
                .starts_with("GET /seerr/api/v1/service/radarr/0 ")
        );
        assert_eq!(
            calls[6].1,
            json!({"mediaType": "movie", "mediaId": 8, "serverId": 0, "profileId": 6})
        );
        assert_eq!(
            calls[8].1,
            json!({
                "mediaType": "tv",
                "mediaId": 9,
                "seasons": [2],
                "serverId": 0,
                "profileId": 6,
                "languageProfileId": 1
            })
        );
        assert!(
            calls
                .iter()
                .all(|(head, _)| !head.contains("/settings/radarr")
                    && !head.contains("/settings/sonarr")
                    && !head.starts_with("PUT ")
                    && !head.starts_with("DELETE "))
        );
    }
}
