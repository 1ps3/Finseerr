# FinSeerr Private Distribution Workflow

Local, private packaging and signing scripts for FinSeerr on Windows x64 and macOS.

For the 16 December HIK update, see the [Mac GUI change log, individual rollback
patches and desktop test checklist](macos-ui/README.md). The status item uses
`artwork/originals/FinSeerr.png` as a transparent template. The full-colour
Finder and Dock artwork remains separate.
These scripts perform **no uploads**, **no certificate store or keychain modifications**, and **no update-feed publishing** (update checks are handled independently).

## Identity, Assets, and User Data

| Item | Value / Source |
| --- | --- |
| Product / Display Name | `FinSeerr` ([app/src/main.rs](../../app/src/main.rs), [scripts/FinSeerr.rc](../FinSeerr.rc)) |
| Permanent ID (AppUserModelID, Bundle ID, Installer `AppId`) | `com.1ps3.finseerr` |
| Version source of truth | `app/Cargo.toml` `[package].version` (Windows also enforces exact match with `scripts/FinSeerr.rc`) |
| Windows icon | `artwork/FinSeerr.svg` rendered at 15 sizes into `FinSeerr.exe` by `app/build.rs` and reused for `SetupIconFile` |
| macOS icon | `artwork/FinSeerr.icon` compiled via `xcrun actool` into adaptive `Assets.car` (`CFBundleIconName`), plus `artwork/originals/FinSeerr.png` zoomed into a macOS 13–15 legacy `FinSeerr.icns` (or `--icon-icns`) |
| Embedded notices | `artwork/phosphor/LICENSE.txt` (`PHOSPHOR-LICENSE.txt`), `kit/assets/fonts/OFL.txt` (`OFL.txt`), plus helper notices (`LICENSE.LGPL`, `YT-DLP-LICENSE.txt`, `DENO-LICENSE.txt`) |
| Windows user profile & Ticket Book | `%LOCALAPPDATA%\com.1ps3.finseerr` (preserved on upgrade and uninstall) |
| Windows portable unpacked runtime cache | `%LOCALAPPDATA%\com.1ps3.finseerr\runtime\0.42-2026.12.12-2.9.9` (cleaned on uninstall only) |
| macOS user profile & Ticket Book | `~/Library/Application Support/com.1ps3.finseerr` (preserved across upgrades) |

## Files in `scripts/distribution/`

- `build-windows-installer.ps1` — Builds via `scripts/build-portable.ps1` (or accepts `-PortableExe`), signs `FinSeerr.exe`, builds a per-user Inno Setup 6 installer with a signed embedded uninstaller, verifies signatures/metadata, and writes `SHA256SUMS.txt`.
- `FinSeerr.iss` — Inno Setup 6 definition (`PrivilegesRequired=lowest`, `{autopf}\FinSeerr`, `AppUserModelID: "com.1ps3.finseerr"` on shortcuts, `SignedUninstaller=yes`, cleans only `{localappdata}\com.1ps3.finseerr\runtime` on uninstall).
- `sign-windows.ps1` — Reusable Authenticode signer/verifier (`signtool.exe` SHA-256 + RFC 3161 timestamp, or custom signing script) used both directly and via Inno Setup's `/S` hook without placing secrets on command lines.
- `package-macos.sh` — Builds `finseerr` offline/locked (or accepts prebuilt binaries), generates `FinSeerr.icns`, assembles `FinSeerr.app`, relocates `libmpv.2.dylib` + transitive dylibs, signs inside-out (Hardened Runtime + timestamp), optionally notarizes/staples `.app` and `.dmg`, and writes `SHA256SUMS.txt`.
- `relocate-macos-dylibs.py` — Bundles `Contents/MacOS/libmpv.2.dylib` and copies all non-system transitive dylibs into `Contents/Frameworks/` using `install_name_tool` (`@loader_path`), then audits with `otool -l`.

---

## Runtime Lookup Paths and Limitations

Verified against the current application source (`app/src/`):

### Windows
- **Portable builds (`scripts/build-portable.ps1`, `cfg(all(windows, portable))`):**
  - `app/src/player.rs` (`Api::load`) and `app/src/trailers/helper.rs` (`installed`) unpack embedded `libmpv-2.dll`, `yt-dlp.exe`, `deno.exe`, and all five license notices on demand into `%LOCALAPPDATA%\com.1ps3.finseerr\runtime\0.42-2026.12.12-2.9.9\` (`app/src/portable.rs`).
  - `app/src/portable.rs` verifies byte-for-byte equality against the signed executable's embedded bytes before running or loading unpacked files.
  - `app/src/trailers/helper.rs` (`base`) automatically passes `--js-runtimes deno:<dir>\deno.exe` when `deno.exe` sits beside `yt-dlp.exe`.
  - **Limitation:** The unpacked third-party payloads (`libmpv-2.dll`, `yt-dlp.exe`, `deno.exe`) carry their upstream signatures (or none) inside the signed `FinSeerr.exe`. Because `FinSeerr.exe` is ~273 MB uncompressed, uninstalling removes `{localappdata}\com.1ps3.finseerr\runtime` so stale runtime copies do not accumulate, while keeping `%LOCALAPPDATA%\com.1ps3.finseerr` preferences and `tickets\`. If a user also runs a standalone portable `FinSeerr.exe`, it will re-unpack `runtime\` on next playback.
- **Non-portable folder builds (`scripts/build-windows.ps1`):**
  - `app/src/player.rs` loads `current_exe().with_file_name("libmpv-2.dll")`.
  - `app/src/trailers/helper.rs` searches `exe.parent()`, then absolute `PATH` entries, for `yt-dlp.exe`, and passes `--js-runtimes deno:...` if `deno.exe` sits beside `yt-dlp.exe`.

### macOS
- **`libmpv.2.dylib` (`app/src/player.rs`):**
  - `Api::load` loads **only** `std::env::current_exe().with_file_name("libmpv.2.dylib")`, which resolves inside a bundle to **`FinSeerr.app/Contents/MacOS/libmpv.2.dylib`**. It does **not** check `Contents/Frameworks/`, `/opt/homebrew/lib`, or `DYLD_LIBRARY_PATH`.
  - **Packaging behavior & limitation:** `package-macos.sh` places `libmpv.2.dylib` in `Contents/MacOS/libmpv.2.dylib` and relocates all transitive non-system dylibs into `Contents/Frameworks/` via `@loader_path/../Frameworks/...` and `@loader_path/...`, then signs every Mach-O inside-out with the same identity so Hardened Runtime works without `disable-library-validation`. If future Apple notarization policy objects to a `.dylib` inside `Contents/MacOS/`, `app/src/player.rs` will need an app-side lookup update to check `../Frameworks/libmpv.2.dylib` first.
  - **LGPL / GPL caution:** Homebrew's `mpv`/`ffmpeg` bottles frequently link GPL components (`libx264`, `libx265`, etc.). `relocate-macos-dylibs.py` warns if common GPL library names are detected; verify you supply an LGPL build (or satisfy GPL obligations) and matching architecture (`arm64`, `x86_64`, or universal) before distributing.
- **`yt-dlp` (`app/src/trailers/helper.rs`):**
  - Searches `FinSeerr.app/Contents/MacOS/`, then absolute `PATH` entries, then `/opt/homebrew/bin` and `/usr/local/bin`, for `yt-dlp` or `yt-dlp_macos`.
  - **Signing/notarization limitation:** Standalone `yt-dlp_macos` binaries built with PyInstaller may fail under strict Hardened Runtime without helper-specific entitlements (use `--helper-entitlements` only for helpers, keeping `FinSeerr.app`'s main binary strictly hardened), while Python zipapp `yt-dlp` scripts depend on a system Python and are less suited to notarized bundles.
- **`deno` JS runtime for YouTube EJS (`app/src/trailers/helper.rs`):**
  - FinSeerr passes the bundled deno executable next to yt-dlp explicitly on macOS and Windows. This also works when Finder supplies a minimal PATH.
- **Bundle identity checks (`app/src/platform.rs`, `kit/src/backend/macos.rs`):**
  - Single-instance activation and macOS notifications/login checks require launching the real `FinSeerr.app` bundle (`CFBundleIdentifier = com.1ps3.finseerr`, executable at `Contents/MacOS/finseerr`), not a bare Cargo binary.

---

## Prerequisites

### Windows x64
1. Windows 10/11 x64 with **PowerShell 7+** (`pwsh`).
2. Existing Rust toolchain + offline Cargo cache and cached portable inputs (`target/libmpv-v0.42.0-x86_64-w64-mingw32-lgpl.zip` and `target/cinema-tools/*`, populated once with `scripts/stage-trailers.ps1 -Fetch` or `-Fetch`).
3. **Inno Setup 6** (`ISCC.exe` on `PATH`, in standard `Inno Setup 6` install folders, or via `-IsccPath`). Omit only with `-SkipInstaller`.
4. **Windows 10/11 SDK Signing Tools** (`signtool.exe`, auto-detected from `PATH` or `Windows Kits\10\bin\*\x64\signtool.exe`).
5. An existing Authenticode code-signing certificate (installed in the Windows certificate store / hardware token, or a custom HSM/cloud signing script) and an `https://` RFC 3161 timestamp server URL from your CA.

### macOS
1. macOS host with Xcode or Command Line Tools (`xcrun`, `swift`, `codesign`, `lipo`, `otool`, `install_name_tool`, `sips`, `iconutil`, `plutil`, `ditto`, `hdiutil`/`diskutil`).
   - Per HIK consumer guidance (`kit/CONSUMER.md`), **macOS 26 SDK or later** is recommended for full Liquid Glass and toolbar symbol tinting (`--require-sdk-26` enforces this).
2. Rust toolchain with locked offline Cargo dependencies and target(s) installed (`aarch64-apple-darwin` and/or `x86_64-apple-darwin`).
3. Local `libmpv.2.dylib` matching the target architecture(s) and its matching license notices (copied as `LIBMPV-LICENSE.txt`), plus optional local `yt-dlp` / `deno` binaries if bundling Cinema Mode helpers. Supply notices for each bundled helper. Check the runtime build flags and transitive components before distribution. A GPL-enabled build must never be labelled LGPL.
4. For signed distribution: an existing **`Developer ID Application`** certificate in your login keychain (do not create or modify keychains from the script).
5. For notarization (optional, uses network): an existing `notarytool` keychain profile created once by the owner (`xcrun notarytool store-credentials <profile> ...`).

---

## Usage

### Windows x64 Signed Portable + Installer

Sign using a certificate in the CurrentUser `My` store (e.g. hardware token or pre-installed cert) and an RFC 3161 timestamp server:

```powershell
pwsh -NoProfile -File scripts/distribution/build-windows-installer.ps1 `
    -CertThumbprint "<40-HEX-SHA1-THUMBPRINT>" `
    -TimestampUrl "<https://your-ca-rfc3161-timestamp-server>" `
    -Publisher "<Exact Publisher Name>"
```

Package an already-built unsigned portable EXE without rebuilding (or use `-SkipInstaller` to produce only the signed portable EXE):

```powershell
pwsh -NoProfile -File scripts/distribution/build-windows-installer.ps1 `
    -PortableExe target/portable/FinSeerr.exe `
    -CertThumbprint "<40-HEX-SHA1-THUMBPRINT>" `
    -TimestampUrl "<https://your-ca-rfc3161-timestamp-server>"
```

Local unsigned packaging smoke test (writes clearly labeled `-unsigned` artifacts under `target/distribution/windows/<version>-unsigned/`):

```powershell
pwsh -NoProfile -File scripts/distribution/build-windows-installer.ps1 -Unsigned
```

Outputs under `target/distribution/windows/<version>/`:
- `FinSeerr-<version>-windows-x64-portable.exe` (signed portable executable)
- `FinSeerr-<version>-windows-x64-setup.exe` (signed per-user installer containing signed `FinSeerr.exe` and signed `unins000.exe`)
- `SHA256SUMS.txt` (hashed strictly after all signing completes)

### macOS Signed `.app` and `.dmg`

Signed + notarized Apple Silicon build (run on macOS):

```bash
bash scripts/distribution/package-macos.sh \
    --arch arm64 \
    --libmpv /path/to/libmpv.2.dylib \
    --libmpv-license /path/to/LICENSE.LGPL \
    --sign-identity "Developer ID Application: <Name> (<TEAMID>)" \
    --notarize-profile "<notarytool-keychain-profile>"
```

Signed offline (no notarization yet; add `--no-timestamp` only if completely offline):

```bash
bash scripts/distribution/package-macos.sh \
    --arch arm64 \
    --libmpv /path/to/libmpv.2.dylib \
    --libmpv-license /path/to/LICENSE.LGPL \
    --sign-identity "Developer ID Application: <Name> (<TEAMID>)"
```

Local ad-hoc smoke build (clearly labeled `-adhoc`; never distribute):

```bash
bash scripts/distribution/package-macos.sh \
    --arch arm64 \
    --libmpv /path/to/libmpv.2.dylib \
    --allow-missing-licenses \
    --ad-hoc
```

Outputs under `target/distribution/macos/<version>-<arch>/`:
- `FinSeerr.app` (signed, and stapled if `--notarize-profile` was used)
- `FinSeerr-<version>-macos-<arch>.app.zip` (standalone distributable archive of the exact signed/stapled `.app`)
- `FinSeerr-<version>-macos-<arch>.dmg` (signed, and stapled if notarized, read-only UDZO image containing the exact same `FinSeerr.app` and `/Applications` shortcut)
- `SHA256SUMS.txt` (hashed strictly after all signing and stapling complete)

---

## Manual Verification Checklist

Before sharing any private build, check HIK shipping features from `app/` first:

```sh
cargo tree --offline --locked -e normal -i hik-gpui -f "{p} {f}"
```
Confirm only `app-shell`, `desktop` (`desktop-actions`, `lifecycle`, `preferences`), and `settings-ui` are resolved (no `showcase`, `frame-diagnostics`, or `updater` unless intentionally added).

### Windows Manual Verification (Clean Machine / Fresh User Profile)
1. **Hash & Signature:** Verify `SHA256SUMS.txt`, then run `signtool verify /pa /tw /v` (or check Properties -> Digital Signatures) on both `FinSeerr-<version>-windows-x64-setup.exe` and `FinSeerr-<version>-windows-x64-portable.exe`. Confirm expected publisher, SHA-256 digest, and RFC 3161 timestamp.
2. **Clean Install:** Run `FinSeerr-<version>-windows-x64-setup.exe` as a standard (non-admin) user. Confirm install path `%LOCALAPPDATA%\Programs\FinSeerr\FinSeerr.exe`, `{app}\licenses\`, Start Menu shortcut, and **signed** `{app}\unins000.exe` (`Get-AuthenticodeSignature`).
3. **Launch, Identity & Playback:** Launch from Start Menu, confirm taskbar icon/grouping (`com.1ps3.finseerr`), change a setting (e.g. theme), verify second launch brings forward the existing window, test Jellyfin playback (`libmpv-2.dll` unpacks into `%LOCALAPPDATA%\com.1ps3.finseerr\runtime\...`), and test Cinema Mode trailers if enabled.
4. **Upgrade:** Close FinSeerr cleanly (never interrupt active playback). Back up `%LOCALAPPDATA%\com.1ps3.finseerr`, then run a newer signed installer over the existing install. Verify version updates and preferences, placement, and `tickets\` survive intact.
5. **Rollback:** Close FinSeerr, run the prior signed installer over the newer install (or restore the backed-up signed portable `.exe` and profile backup), and confirm clean launch with saved preferences intact.
6. **Uninstall:** Uninstall via Windows Settings -> Installed Apps. Confirm `%LOCALAPPDATA%\Programs\FinSeerr` and `%LOCALAPPDATA%\com.1ps3.finseerr\runtime` are removed, while `%LOCALAPPDATA%\com.1ps3.finseerr` preferences and `tickets\` remain intact.

### macOS Manual Verification (Target Mac)
1. **Hash, Signature & Gatekeeper:** Verify `shasum -a 256 -c SHA256SUMS.txt`. On the `.app` and `.dmg`, run:
   - `codesign --verify --deep --strict --verbose=2 FinSeerr.app`
   - `codesign --verify --strict --verbose=2 FinSeerr-<version>-macos-<arch>.dmg`
   - `hdiutil verify -nocache FinSeerr-<version>-macos-<arch>.dmg`
   - If notarized: `xcrun stapler validate FinSeerr.app`, `xcrun stapler validate *.dmg`, `spctl --assess --type exec --verbose=4 FinSeerr.app`, and `spctl --assess --type open --context context:primary-signature --verbose=4 *.dmg`.
2. **Dynamic Library Audit:** Confirm `otool -L FinSeerr.app/Contents/MacOS/finseerr`, `FinSeerr.app/Contents/MacOS/libmpv.2.dylib`, and `FinSeerr.app/Contents/Frameworks/*.dylib` reference only `/System/Library/`, `/usr/lib/`, `@loader_path/`, or `@executable_path/`.
3. **Standalone `.app` & DMG Install:**
   - Unzip `.app.zip` and verify direct launch (including under Finder quarantine if downloaded).
   - Mount `.dmg`, drag `FinSeerr.app` onto `Applications`, eject the DMG, and launch `/Applications/FinSeerr.app`.
4. **UI, Identity & Playback:** Check Finder/Dock squircle icon, native traffic lights with no title-bar mark, Glass appearance (on macOS 26+ SDK builds), menu bar hide/show, second-launch activation (`NSBundle` ID `com.1ps3.finseerr`), Jellyfin playback via `Contents/MacOS/libmpv.2.dylib`, and Compact mode aspect lock.
5. **Upgrade & Rollback:** Back up `~/Library/Application Support/com.1ps3.finseerr` and keep the prior signed `.dmg`/`.app`. Quit FinSeerr cleanly before replacing `/Applications/FinSeerr.app`. Verify preferences and `tickets\` survive upgrade and manual rollback to the prior signed `.app`.

## Update checks

The Cargo package repository sets the public GitHub Releases feed. Settings
offers manual checks and opt-in launch checks with a 24-hour cooldown. The
Windows x64 portable build and Apple Silicon app bundle accept only newer stable releases matching the
reviewed tag, product, target, Ed25519 signature, file size and SHA-256.
Unbundled macOS builds and Inno installations use the release links.

### Publish both platforms from GitHub Actions

Push a stable version tag matching the Cargo version. After both builds pass,
the publish job checks the tag, verifies both checksums and signs both HIK
update manifests with the same key. It copies each verified package to a
shorter filename for manual downloads and checks that the bytes match.

| Platform | Manual download | HIK auto-update package | Checksums |
| --- | --- | --- | --- |
| Windows x64 | `FinSeerr.exe` | `FinSeerr-windows-x86_64.exe` | `SHA256SUMS-windows-x86_64.txt` |
| macOS Apple Silicon | `FinSeerr.dmg` | `FinSeerr-macos-aarch64.dmg` | `SHA256SUMS-macos-aarch64.txt` |

Each checksum file covers both filenames and the signed manifest, which
uses the HIK package name followed by `.update.json`. The job publishes the
release as latest after uploading all eight assets. A `source_run` retry
recreates the manual downloads from the original build artifacts.

Configure the repository secret `HIK_UPDATE_KEY_BASE64` (legacy name
`FINSEERR_UPDATE_KEY_BASE64`) with the base64 PKCS#8 Ed25519 key matching
`app/update-public-key.hex`. The separate `HIK_REPO_TOKEN` only grants read
access to the private framework. If signing configuration is missing, add
the secret and rerun failed jobs while the build artifacts are still available.

### Publish a portable release

1. Update the package version, lockfile and Windows version resource together.
   Use a fresh stable `vMAJOR.MINOR.PATCH` tag for each release.
2. From the repository root on the signing PC, build the final executable.
   Apply Authenticode first if available. The manifest covers the final bytes.

   ```powershell
   .\scripts\build-portable.ps1
   $out = New-Item -ItemType Directory -Path target\release-assets
   Copy-Item target\portable\FinSeerr.exe (Join-Path $out.FullName 'FinSeerr-windows-x86_64.exe')
   $ver = python -c 'import tomllib; print(tomllib.load(open("app/Cargo.toml","rb"))["package"]["version"])'
   cargo run --manifest-path kit/Cargo.toml --target-dir target\hik-signer --locked --offline --no-default-features --features updater --bin hik-release-sign -- `
     sign --product com.1ps3.finseerr --version $ver --stem FinSeerr --pin app/update-public-key.hex --dir $out.FullName --keychain
   ```

3. Attach `FinSeerr-windows-x86_64.exe`, a byte-identical copy named
   `FinSeerr.exe` and `FinSeerr-windows-x86_64.exe.update.json` to the same
   GitHub draft release. Check uploaded sizes and hashes, then publish as
   the latest stable release.

The signing command uses HIK's built-in `hik-release-sign` tool (reading the
local OS credential store via `--keychain`, or `HIK_UPDATE_KEY_BASE64` /
`FINSEERR_UPDATE_KEY_BASE64` in CI). Only the public key belongs
in `app/update-public-key.hex`. Protect the signing key and keep a backup when
migrating machines; losing it requires a manually distributed trust update. The
one-time `init` command refuses to overwrite an existing key or pin. This
signature is independent of Windows publisher signing.

The installer stages beside the writable portable EXE and retains a uniquely
named `FinSeerr-previous-v*.exe`. Replacement or process creation failure
triggers restoration. If startup fails after process creation, quit the new
copy and open the previous EXE manually. Neither operation replaces profile data.
