# FinSeerr on macOS · 16 December 2026

This is the change and rollback record for the HIK update. Keep it with the source.
All paths below start at the FinSeerr root. The Apple Silicon test build was signed ad hoc for local use.
It was neither notarized nor published.

## Mac title-bar icon · 16 December 2026

Previously HIK omitted the app mark on every Mac window. That remains the
default for existing and new profiles. **Settings → Appearance → Show
FinSeerr icon in title bar** opts in on macOS only. The switch in
`app/src/preferences.rs` saves `mac_title_bar_icon` locally. The renderer
in `app/src/main.rs` uses the existing FinSeerr artwork at 20 points, centred
vertically in the HIK toolbar at x = 144 points. It reserves no layout space.
The mark hides below 720 points, in Compact, in fullscreen, while quitting
and under modal overlays. Close Settings to see the change.

The window controls, drag surface, navigation, Glass materials, Dock icon,
system menu-bar icon and Windows title bar are unchanged. No HIK edits.

**Rollback** Turn the switch off and close Settings. To disable the feature
in code, remove the `show_mac_mark` condition and child in `main.rs` and the
Mac switch in `preferences.rs`. Keep the field readable for saved profiles.
Before reverting to a build without the field, turn it off and quit so the
saved profile omits it.

**Mac checks completed on Apple Silicon, macOS 27.2.1, SDK 27.2**

- Launched the ad-hoc app from its mounted DMG with isolated profiles.
  On the sign-in window, a fresh profile showed no toolbar mark. A saved
  opt-in showed the mark clear of the traffic lights and right-side actions
  in the default theme, Glass Light and Glass Dark. The sign-in logo stayed
  visible in every case.
- The new Mac GPUI test clicks the Appearance switch both ways, checks
  modal suppression, then checks the rendered mark at 719, 720 and 1100
  points after closing Settings. The debug selector has no visual effect.
  Remove the selector and its test together if removing the feature.
- 316 ordinary Rust tests passed. Four additional native tests passed
  using the packaged libraries for video, intro audio with a null sink,
  subtitles and episode resume. The latter two used loopback fixtures.
  The two remaining ignored tests cover live trailers and Windows download.
  Both bundled helpers started and reported their versions.
- Manual checks still open include toolbar dragging, sidebar and navigation
  clearance after sign-in, inactive tint, Compact and fullscreen transitions
  with the mark enabled, and a second user account. The checklist below
  covers broader acceptance.

**Packaging and rollback** The Mac packager now builds under temporary
staging, remaps Rust paths and rejects the build account's home path in the
executable. Metal had embedded absolute shader paths. It restores readable
permissions on all relocated dylibs, requires notices for bundled helpers
unless explicitly waived locally and names the player notice
`LIBMPV-LICENSE.txt`. These changes affect packaging only. To reproduce
the previous packager for comparison, use the script from `c4e9b02` in a
disposable checkout. Keep that output local because it can expose paths
and leave the libraries unreadable to other accounts.

The local package uses arm64 slices of GPL-enabled libmpv 0.41.0 and 43
dependencies from IINA 1.5.2, yt-dlp 2026.12.12 and Deno 2.9.9.
Before public distribution, review component notices and corresponding
sources, select a compatible runtime, and arrange Developer ID signing
and notarization. The ad-hoc signature passed strict verification. Both
archives passed checksum verification and no local home path was found
in the app bundle.

## 0.1.1 · General settings and GitHub Releases

In `app/src/preferences/tools/updates.rs`, the existing General settings now
resolve the repository from Cargo. The previous unconfigured message gives
way to Check for updates, release notes and GitHub links. A missing release
shows a status message. Launch checks are still opt-in. The download,
cancel and restart buttons are exclusive to Windows portable builds.
No changes to AppKit, traffic lights, window geometry, Glass or menus.

To restore the prior Mac appearance independently, return `None` from
`configured_repo()` under `#[cfg(target_os = "macos")]` and keep the current
expression under `#[cfg(not(target_os = "macos"))]`. Adjust the repository
assertion in the startup test accordingly. On a Mac, check General with
launch checks off and on, keyboard focus through the links and narrow
settings windows. Confirm no install button appears. Mac checks are pending.

## What should stay the same

- In Normal, the native traffic lights come first. The sidebar toggle follows
  when available. By default there is no mark, title or empty icon space on the
  Mac toolbar. Windows retains its app mark.
- Finder and the Dock use the full-colour app icon. The Mac status item uses a
  separate resource. Its existence still depends on the resident window policy.
- No changes to the traffic light placement, native title bar, Glass materials,
  theme palette, type, app navigation order, or 480 × 270 Compact minimum.
  The player retains its inset corners in Normal and fills fullscreen.
- The toolbar assertion in `app/src/tests.rs` now checks that the normal Mac
  toolbar exists with no app mark. This corrects a Windows-only expectation
  in the test. It does not draw or remove an icon.

## Mac changes in FinSeerr

| Surface | User-visible behaviour and implementation | Rollback unit |
| --- | --- | --- |
| System menu bar | `scripts/distribution/package-macos.sh` crops the centred 1200 × 1200 region of the existing 2000 × 2000 transparent `artwork/originals/FinSeerr.png` and scales to 40 × 40. The bundle gets `Contents/Resources/HIKStatusTemplate.png`. AppKit uses the alpha mask at 20 points and supplies the tint. Removing this packaging step restores the text label on a fresh build. | `menu-icon.patch` |
| Compact shortcut | On macOS, ⌘⇧C can hand off from fullscreen to HIK. An open overlay still blocks the action. Windows keeps its existing fullscreen guard. | `window-modes.patch` |
| Player and overlays | Both native and simple fullscreen use the full player. F, Escape, Back and recovery leave the active fullscreen mode. Cinema avoids entering fullscreen twice. Header, footer, caption, preparation, recovery and trailer reel controls use the same fullscreen test. The paths are `app/src/platform.rs`, `main.rs`, `watch.rs` and `watch/{shortcuts,caption,retry,reel,screening,screening/preparation}.rs`. | `window-modes.patch` |
| Second launch | `app/src/platform.rs` uses AppKit application equality, skips terminated instances and makes up to ten activation attempts 100 ms apart in the second process. Check that the existing hidden window comes forward. | `activation.patch` |
| Toolbar assertion | Only the platform expectation in `app/src/tests.rs` changes. Keep this test unless comparing against the previous test source. | `toolbar-test.patch` |
| Bundle permissions | The packaging work directory stays private. Signing, stapling and DMG assembly use umask 022 so other local users can read the installed bundle. No artwork or layout change. | `package-modes.patch` |

## Mac changes inherited from HIK

The shared kit moved from `bb9774ca015994103a4c21f8c194d787491a40c5`
to `746ce8ab1b58d035cdee054072e6224f14d1340a`. Both report version 0.1.0.
The HIK package and its rollback files are supplied privately. FinSeerr
consumes the whole package. The five FinSeerr patches in this directory
can be applied independently without the private package delta.

| HIK file below `kit/src/` | What to look for |
| --- | --- |
| `app/shell.rs` | The Mac More menu adds Compact Mode for apps with a Compact size. Exiting fullscreen waits for two stable windowed sizes, with checks every 150 ms from the fourth check and an upper bound of 20 checks. Repeated Compact commands are blocked during the transition. A failed transition uses the existing action failure path. |
| `foundation/window.rs` | Expanding from Compact restores a zoomed window's actual viewport instead of treating AppKit zoom as Windows maximisation. |
| `platform_mac/compact.rs` | AppKit rounding the minimum size no longer blocks Compact unless the applied minimum exceeds the target width or height. |
| `app/shell/compact.rs` | After shrinking, hover depends on the pointer being inside the new viewport. A focused window alone does not keep controls visible. |
| `backend/macos.rs` | A valid status template uses system tint, the original label as tooltip and accessible name, and no adjacent text. A missing or invalid resource falls back to the label. |
| `app/chrome/tests.rs` | Upstream test coverage for the Mac toolbar. No production layout change. |

## Shared GUI fixes also visible on Mac

These fixes apply to Windows too. They stay in place when reversing the Mac
changes. They do not require a new HIK theme or window layout.

- **Jellyfin and recovery** — `app/src/{main,preferences,connect,library}.rs`,
  `catalog/settings.rs` and `watch/retry.rs`. Opening Settings from a failed
  player pre-fills the affected account, leaves the password blank and keeps
  the retry position. Closing a stale reconnect should leave the new screen alone.
- **TV and requests** — `library.rs`, `library/{feed,search}.rs`, `tv.rs`,
  `tv/{ui,model}.rs`, `catalog.rs`, `details.rs` and `details/{data,ui}.rs`.
  The sidebar restores the prior title after an episode choice. A linked
  series with a TMDB ID offers Choose seasons in Seerr. Request review returns
  to the series. Movie requests stay available for other destinations. The
  confirmation control is disabled for a destination already used.
- **Discovery** — `discovery/filters.rs` skips impossible media types when fewer
  than half the optional genres can match. It avoids phantom result pages.
- **Player** — `watch.rs`, `watch/caption.rs`, `watch/media/sleep.rs`,
  `watch/screening.rs`, `player.rs` and `player/tracks.rs`. Pointer drags
  return focus to playback. A blank cue finishes a drag. Converted Cinema
  playback keeps the full duration. Sidecar timing follows the selected
  subtitle. A stream that ends much too early enters recovery. Display sleep
  follows active trailers and the sleep timer.

## Roll back one change

Quit FinSeerr and stop builds first. Run commands in the project root using Git
and Python 3. The patches contain only the named hunks. The first command
checks whether the change still applies cleanly. Stop on any error, especially
after subsequent source changes. Do not force or partially apply the patches.

```sh
git -c core.autocrlf=false apply --check -R scripts/distribution/macos-ui/menu-icon.patch
git -c core.autocrlf=false apply -R scripts/distribution/macos-ui/menu-icon.patch
```

Substitute any of the five FinSeerr patches in the table. Omit `-R` in both
commands to reapply. Repackage from a clean staging directory to see the menu
icon change. Never edit a signed bundle in place.

## Roll back the complete Mac integration

Full dependency rollback requires the separately supplied `switch_hik.py`
and `hik.patch` in this directory. Check that both are present before starting.
The helper pins the two package hashes. The delta covers all nine changed
files including upstream documentation, tests and revision metadata.

Starting from the updated version with all patches present, run the following.
If you already reversed individual patches, leave those paths out. Keep the
window mode rollback paired with the old HIK package so the fullscreen shortcut
cannot bypass the old guard. The HIK package is shared by Windows and macOS.

```sh
cd scripts/distribution/macos-ui
python3 -I -B switch_hik.py previous
cd ../../..
git -c core.autocrlf=false apply --check -R scripts/distribution/macos-ui/{activation,window-modes,menu-icon,package-modes,toolbar-test}.patch
git -c core.autocrlf=false apply -R scripts/distribution/macos-ui/{activation,window-modes,menu-icon,package-modes,toolbar-test}.patch
python3 -I -B scripts/distribution/macos-ui/switch_hik.py previous --apply
```

Use zsh or Bash for brace expansion. On Windows use the individual patch
commands above and the local Python interpreter. To restore the update,
run the script with `updated --apply` and apply the five patches forward.
The helper verifies both trees, swaps the complete kit and updates only
the kit revision and SHA in `app/Cargo.toml`. It retains the previous tree in the printed
`.hik-new-…-previous` directory. It leaves `Cargo.lock`, profiles, credentials,
Ticket Book and the sibling HIK repository untouched. Never apply `hik.patch`
directly to the live dependency.

## Verification and acceptance

On Windows, each patch was reversed and reapplied in a disposable source copy.
The combined rollback reproduced the previous HIK tree byte for byte. The
rolled-back copy passed `cargo check --all-targets --offline --locked` on
Windows. Reapplying reproduced the updated kit, app sources, manifest and
packaging files byte for byte. Both Mac architectures resolved the expected
HIK features offline.
Shell syntax and dependency checks do not exercise AppKit.

On a Mac, rebuild using the [packaging guide](../README.md) and test the
bundle on an actual desktop before accepting the change.

1. Check Normal, both Glass appearances and active/inactive toolbar tint. Toggle
   the sidebar, change tabs and confirm the traffic lights and spacing stay put.
2. Start from normal, zoomed, native fullscreen and simple fullscreen. Try the
   More menu and ⌘⇧C, including a repeated keypress. Expand to the original
   size on the original display. Repeat with a second display and different scale.
3. Shrink while the pointer is outside the new frame. Verify hover clears,
   Compact controls reappear on entry and the 480 × 270 minimum holds.
4. Check player corners, Escape, F, subtitle drag, a trailer, and recovery.
   Confirm there are no rounded insets in either fullscreen mode.
5. Minimise to the menu bar. Check the template at 1× and 2×, light, dark,
   highlighted, tooltip, VoiceOver and text fallback. Check Finder and Dock
   separately. Launch a second copy and confirm only one player remains.
6. Verify codesigning and launch from a second local account after mounting
   the DMG. Repeat the affected checks after any rollback.

## Library, Discovery and playback iteration after d4019f1

- Posters zoom about 4.5% inside a fixed frame. Check repeated entry and exit
  and reduced motion. In Discovery, scroll twice without moving the pointer,
  including during a card transition. Momentum should not advance extra cards.
- Library scope floats beside Filters at the upper right. Check narrow windows
  and confirm cards fade at the rounded edges. In Library and Discovery,
  type 6.25, step up to 7.25 and back down, then clear for Any. The filter
  excludes equal scores. Check gold ratings in light and dark appearances.
- Open a series with virtual season containers. When the season list yields
  nothing usable, FinSeerr groups real episodes by season. Check the smaller
  header, resume action, spoiler controls, season selection and empty states.
  Request review opens over the current page. Check Cancel, Escape and focus
  return on movie and series pages without submitting a real request.
- Check the compact source list, green recommendation and amber conversion
  labels. Open captions, audio, speed and sleep popups in normal and Compact
  windows. Check active tint, dismissal and keyboard access. A YouTube
  verification challenge allows other trailer candidates within the existing
  deadline. Check Skip and cancellation while the movie prepares.

Local checks on Apple Silicon included Rust tests, strict Clippy, formatting,
mock Jellyfin tests and native captures of Library and series recovery. A
synthetic series with virtual seasons showed five seasons and 17 episodes
in the first. Physical trackpad gestures, live YouTube and the reported
Underbelly library still need real-world confirmation.

For rollback, quit the test app and reopen the previous local build. To
rebuild the prior UI, use a separate clean checkout of d4019f1 with its
pinned HIK dependency and the existing packaging instructions. Keep the
stepper, menu modules and their callers at the same revision. No settings
migration or framework changes are needed. Keep the ad-hoc bundle local
pending verification of redistribution rights and corresponding source.

The local DMG passed checksum and signature checks. The packaged app opened
with the title icon hidden by default and visible when enabled. Four native
tests using the bundled libraries passed for audio, streaming, episode
resume and advancement, and subtitle selection.

## Episode queue, ratings and network filters after 5cc9e9a

The chosen layout is B. The selected season's resume or next episode appears
once at the top. The remaining rows keep episode order and original playback
indices. Reveal expands one row and loads its artwork. Watched rows can
expand and collapse. The HIK season select is used for all multi-season
shows. A single season keeps its label. Movie and series artwork extends
through the viewport, blending into the canvas from the poster row.

Library and Discovery use compact star scores. Confirmed Rotten Tomatoes
scores use a red tomato from 60% and a green starburst below. Unattributed
Jellyfin critic percentages stay separate. Check the light and dark themes,
narrow cards, missing scores and the preferred rating setting.

Discovery offers one original TV network at a time. Selecting a network
switches Media to TV shows. Select again to clear it. Reset clears all
filters. Verify Disney+, Apple TV+, Prime Video, Netflix, Hulu and HBO.
The network IDs and TMDB artwork paths follow Seerr's NetworkSlider. Logos
load through the normal artwork cache and take their foreground colour
from HIK. Names remain available when images fail. Discovery uses Seerr's
TV network query. Text search checks networks on matching TV details and
can take longer. This filter does not indicate regional availability.

Mac checks included a GPUI test with 42 seasons, selecting and switching
network controls, mock Seerr network metadata, and native captures with
synthetic data for the Library cards, Glass series page and selected Disney+
filter. Verify live series data, scrolling through a long season, network
results and keyboard focus on the target computers before distribution.

To roll back, quit the preview and open the prior local build or rebuild
5cc9e9a in a clean checkout with its pinned HIK. These changes require
no settings migration. Keep the ad-hoc preview private under the existing
redistribution restrictions.

On Apple Silicon the preview passed 330 active Rust tests, strict Clippy,
formatting, four mock server tests and four additional native playback
tests with the packaged libraries. The app launched with both title icon
settings. The ad-hoc signature and DMG checksum verified locally.

## Password entry

Jellyfin and Seerr use a shared native password field. The eye button
reveals text until hidden, cleared, or focus leaves the control. Paste is
enabled. Copy and cut are disabled even while revealed. HIK stays pinned.

Mac verification is pending. Check both Settings forms and initial sign-in
with a disposable password, including Command-V, keyboard activation of
the eye, switching apps, and cancelling Settings. Confirm VoiceOver never
reads the password. To roll back, rebuild 6c5cb65. That build shows
passwords as typed. No saved account migration is needed.

## Local changes after 98c07c3 · 16 December 2026

- Settings → Seerr has an opt-in **Stay signed in** switch for each login.
  The OS credential store holds the original server address, account ID,
  username and signed session cookie. Startup obtains fresh CSRF values and
  checks the account with Seerr before enabling it. The most recently saved
  account is tried first. Disconnect removes that saved login. If the server
  is unavailable, retry on the next launch or use **Forget unavailable
  sessions** to remove the unavailable logins locally.
- The Ticket Book remains local to this device and filters by connected
  Jellyfin server and user IDs. Sign back into the same Jellyfin account to
  see its tickets. Seerr has no role in awarding or filtering tickets.
  The 90% rule is unchanged. Each checkpoint now writes an atomic primary
  file and a recovery copy in the tickets directory. Quit drains outstanding
  writes. Older standard backgrounds are softened in memory. Missing artwork
  falls back to a plain ticket with the original text and serial number.
- The amber timeline marker shows a scheduled ice cream break and clears
  when the player crosses or skips it. The ambient light samples eight zones
  on each edge of the active picture, ignoring paired black bars. Adjacent
  edges share their corner colours. The existing sampling cadence, pixel
  budget and temporal smoothing remain unchanged.

Apple Silicon checks included 340 active tests, strict Clippy and formatting.
A disposable Seerr server and memory vault covered sign-in, restart,
account mismatch, outages, expired sessions and disconnect. A native
synthetic frame verified the changing colours across the top of the window
and the break marker. The separate nine-ticket preview preloads its plates
for the first frame. The app decodes them in the background. Test a live
account, Keychain access across app upgrades, and Windows separately.

To roll back, disconnect saved Seerr accounts and forget any unavailable
sessions before quitting. Back up the tickets directory under
`~/Library/Application Support/com.1ps3.finseerr/` and reopen a build of
98c07c3. That version still reads the primary ledger and existing PNG files.
It ignores the recovery copy. Preserve both copies if recovering a damaged
ledger. The preview app uses a different bundle ID and contains no real
accounts. No HIK changes or public release are required.

The local Apple Silicon app and DMG passed ad-hoc signature and checksum
checks. Four additional tests passed with the packaged playback libraries
and a local fixture, covering intro audio, streaming, episode resume and
advancement, and subtitle selection. The live trailer and public Windows
updater tests were skipped.
