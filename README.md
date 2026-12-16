# FinSeerr

FinSeerr is a native desktop player for Jellyfin libraries on Windows and macOS.
Connect Seerr separately to browse more films and series, explore filmographies
and request titles or missing seasons.

- Browse movies and TV together, resume episodes and hide unwatched spoilers.
- Use Discovery filters to pick a film, run an eight-film Showdown or explore
  a release year with Time Machine.
- Watch in a normal window, fullscreen or Compact mode. Press `?` for shortcuts.

## Building from source

The application lives in `app/`. Its UI depends on
[HIK at revision 746ce8a](https://github.com/1ps3/HIK/tree/746ce8ab1b58d035cdee054072e6224f14d1340a).
The repository URL, revision and kit checksum are pinned in
[`app/Cargo.toml`](app/Cargo.toml). You need read access to HIK.

With Git, Rust and Python 3.11 or later installed, run these commands from
the repository root. Setup uses HIK's own packaging script, verifies the
checksum and puts the dependency in the ignored `kit/` directory. If the
kit is already installed, setup only checks its contents.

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
