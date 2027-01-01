# FinSeerr

FinSeerr is a native desktop player for Jellyfin libraries on Windows and macOS.
Connect Seerr separately to browse more films and series, explore filmographies
and request titles or missing seasons.

- Browse movies and TV together, resume episodes and hide unwatched spoilers.
- Use Discovery filters to pick a film, run an eight-film Showdown or explore
  a release year with Time Machine.
- Watch in a normal window, fullscreen or Compact mode. Press `?` for shortcuts.

Scroll over the video to adjust volume in five-point steps. Scrolling over
player settings stays within those controls. Press `P` for a speed slider
from 0.25× to 3× and presets for 0.5×, 1×, 1.5× and 2×. Audio & quality
groups video quality, available audio tracks and audio delay. Captions
includes Off, language selection, timing, text size (50–200%, default
100%) and a Show box switch. Image subtitles keep their original styling.

Use the mouse Back and Forward buttons to navigate page history. Reload the
current page with Ctrl+R on Windows or Cmd+R on macOS.

## Downloads

- [Windows x64 — FinSeerr.exe](https://github.com/1ps3/Finseerr/releases/latest/download/FinSeerr.exe) — Save the EXE in a writable folder of your own. Windows may show **Unknown publisher**.
- [macOS on Apple Silicon — FinSeerr.dmg](https://github.com/1ps3/Finseerr/releases/latest/download/FinSeerr.dmg) — Open the disk image and drag FinSeerr into Applications.

See the [release notes](https://github.com/1ps3/Finseerr/releases/latest) for changes.
FinSeerr handles the auto-update packages and JSON manifests for you.

### Windows updates

If you have the original preview, quit it and download the new EXE once.
Under **Settings → General**, choose **Check for updates** or turn on
**Check for updates on launch**. Launch checks run at most once a day.
Review the notes, choose **Download update**, then **Install and restart**.
FinSeerr verifies a signed manifest and the EXE before replacing your copy.
It keeps the previous executable beside it for rollback. Quit FinSeerr and
open that previous copy to go back. Your profile and tickets stay in place.

## Building from source

The application lives in `app/`. Its UI depends on
[HIK at revision 041c4a5](https://github.com/1ps3/HIK/tree/041c4a5ca251bbdb6c1e00fad1ce60a2ac745c03).
The repository URL, revision and kit checksum are pinned in
[`app/Cargo.toml`](app/Cargo.toml). You need read access to HIK.

Install Git, Rust 1.95 or later and Python 3.11 or later. Run these commands
from the repository root. Setup uses HIK's packaging script, verifies the
checksum and installs the unmodified package in the ignored `kit/` directory.
If the kit is already installed, setup only checks its contents. When
changing pins, move the previous `kit/` aside before running setup again.

```sh
python3 scripts/setup-hik.py
cargo test --manifest-path app/Cargo.toml --locked
cargo build --manifest-path app/Cargo.toml --locked --release
```

On Windows you can use `py -3` in place of `python3`. Pass `--offline` to
setup to use cached Cargo dependencies. Git still needs access to HIK on
the first run.

Playback requires libmpv. The [distribution guide](scripts/distribution/README.md)
explains native runtime staging, trailer helpers and packaging.
See the [Mac interface change log](scripts/distribution/macos-ui/README.md)
for window behaviour and rollback instructions.
