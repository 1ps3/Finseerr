#!/usr/bin/env bash
# Private macOS .app and .dmg packaging and signing workflow for FinSeerr.
# Run on macOS. Reuses artwork/originals/FinSeerr.jpg and identity com.1ps3.finseerr.
# Offline by default; network is used only when --notarize-profile is explicitly passed.
# Never modifies keychains, certificates, or files outside the chosen output/work directories.
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd -P -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(cd -P -- "$SCRIPT_DIR/../.." && pwd)"
CARGO_MANIFEST="$REPO_ROOT/app/Cargo.toml"
ICON_BUNDLE="$REPO_ROOT/artwork/FinSeerr.icon"
ICON_SOURCE="$REPO_ROOT/artwork/originals/FinSeerr.png"
STATUS_SOURCE="$REPO_ROOT/artwork/originals/FinSeerr.png"
PHOSPHOR_LICENSE="$REPO_ROOT/artwork/phosphor/LICENSE.txt"
OFL_LICENSE="$REPO_ROOT/kit/assets/fonts/OFL.txt"
RELOCATOR="$SCRIPT_DIR/relocate-macos-dylibs.py"

APP_NAME="FinSeerr"
BUNDLE_ID="com.1ps3.finseerr"
EXE_NAME="finseerr"

ARCH=""
BINARY=""
ARM64_BINARY=""
X86_64_BINARY=""
BUILD_NUMBER=""
MIN_MACOS="13.0"
ICON_ICNS=""
LIBMPV=""
LIBMPV_LICENSE=""
LIBMPV_SEARCH_DIRS=()
ALLOW_MISSING_LIBMPV=0
ALLOW_MISSING_LICENSES=0
YTDLP=""
YTDLP_LICENSE=""
DENO=""
DENO_LICENSE=""
HELPER_ENTITLEMENTS=""
DENO_ENTITLEMENTS=""
SIGN_IDENTITY=""
AD_HOC=0
NO_TIMESTAMP=0
NOTARIZE_PROFILE=""
SKIP_DMG=0
OUTPUT_DIR=""
REQUIRE_SDK_26=0

usage() {
    cat <<'EOF'
Usage: scripts/distribution/package-macos.sh [options]

Build, package, sign, and optionally notarize FinSeerr.app and a read-only UDZO .dmg.

Signing mode (choose exactly one):
  --sign-identity <name>       Signing identity in keychain (Developer ID Application for distribution; Hardened Runtime + timestamp)
  --ad-hoc                     Explicit local-only ad-hoc signature (outputs suffixed -adhoc; no notarization)
  --no-timestamp               Disable Apple secure timestamping for offline non-notarized signing tests

Optional notarization (requires --sign-identity with Developer ID Application; uses network via Apple notarytool):
  --notarize-profile <name>    Keychain profile created with 'xcrun notarytool store-credentials'

Build / input options:
  --arch <arm64|x86_64|universal>  Target architecture (default: host arch)
  --binary <path>              Use an existing release finseerr binary instead of running cargo build
  --arm64-binary <path>        Prebuilt arm64 slice for --arch universal
  --x86_64-binary <path>       Prebuilt x86_64 slice for --arch universal
  --build-number <str>         CFBundleVersion (default: package version from app/Cargo.toml)
  --min-macos <ver>            LSMinimumSystemVersion (default: 13.0)
  --icon-icns <path>           Pre-rendered FinSeerr.icns (skips adaptive .icon compilation)
  --require-sdk-26             Fail if the active macOS SDK version is below 26.0 (HIK Glass guidance)

Runtime helpers (offline local paths; no downloads):
  --libmpv <path>              Path to libmpv.2.dylib (bundled at Contents/MacOS/libmpv.2.dylib; required unless --allow-missing-libmpv)
  --libmpv-license <path>      Path to libmpv license notice (copied to Contents/Resources/licenses/LIBMPV-LICENSE.txt)
  --libmpv-search-dir <dir>    Extra directory to resolve @rpath dylibs (repeatable)
  --allow-missing-libmpv       Allow UI-only packaging without libmpv.2.dylib (playback will not work)
  --allow-missing-licenses     Allow omitting helper license notices for local non-distributed tests
  --yt-dlp <path>              Optional yt-dlp helper (staged at Contents/MacOS/yt-dlp)
  --yt-dlp-license <path>      Optional yt-dlp license notice
  --deno <path>                Optional deno binary (staged at Contents/MacOS/deno; see README limitation)
  --deno-license <path>        Optional deno license notice
  --helper-entitlements <path> Optional entitlements plist applied ONLY to optional helper binaries
  --deno-entitlements <path>   Optional narrower entitlements plist applied ONLY to bundled deno

Output options:
  --output-dir <path>          Destination directory (default: target/distribution/macos/<version>-<arch>[-adhoc])
  --skip-dmg                   Produce FinSeerr.app and .app.zip only; skip .dmg creation
  -h, --help                   Show this help text
EOF
}

die() {
    echo "ERROR: $*" >&2
    exit 1
}

warn() {
    echo "WARNING: $*" >&2
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch) ARCH="${2:?missing value for --arch}"; shift 2 ;;
        --binary) BINARY="${2:?missing value for --binary}"; shift 2 ;;
        --arm64-binary) ARM64_BINARY="${2:?missing value for --arm64-binary}"; shift 2 ;;
        --x86_64-binary) X86_64_BINARY="${2:?missing value for --x86_64-binary}"; shift 2 ;;
        --build-number) BUILD_NUMBER="${2:?missing value for --build-number}"; shift 2 ;;
        --min-macos) MIN_MACOS="${2:?missing value for --min-macos}"; shift 2 ;;
        --icon-icns) ICON_ICNS="${2:?missing value for --icon-icns}"; shift 2 ;;
        --libmpv) LIBMPV="${2:?missing value for --libmpv}"; shift 2 ;;
        --libmpv-license) LIBMPV_LICENSE="${2:?missing value for --libmpv-license}"; shift 2 ;;
        --libmpv-search-dir) LIBMPV_SEARCH_DIRS+=("${2:?missing value for --libmpv-search-dir}"); shift 2 ;;
        --allow-missing-libmpv) ALLOW_MISSING_LIBMPV=1; shift ;;
        --allow-missing-licenses) ALLOW_MISSING_LICENSES=1; shift ;;
        --yt-dlp) YTDLP="${2:?missing value for --yt-dlp}"; shift 2 ;;
        --yt-dlp-license) YTDLP_LICENSE="${2:?missing value for --yt-dlp-license}"; shift 2 ;;
        --deno) DENO="${2:?missing value for --deno}"; shift 2 ;;
        --deno-license) DENO_LICENSE="${2:?missing value for --deno-license}"; shift 2 ;;
        --helper-entitlements) HELPER_ENTITLEMENTS="${2:?missing value for --helper-entitlements}"; shift 2 ;;
        --deno-entitlements) DENO_ENTITLEMENTS="${2:?missing value for --deno-entitlements}"; shift 2 ;;
        --sign-identity) SIGN_IDENTITY="${2:?missing value for --sign-identity}"; shift 2 ;;
        --ad-hoc) AD_HOC=1; shift ;;
        --no-timestamp) NO_TIMESTAMP=1; shift ;;
        --notarize-profile) NOTARIZE_PROFILE="${2:?missing value for --notarize-profile}"; shift 2 ;;
        --skip-dmg) SKIP_DMG=1; shift ;;
        --output-dir) OUTPUT_DIR="${2:?missing value for --output-dir}"; shift 2 ;;
        --require-sdk-26) REQUIRE_SDK_26=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "Unknown option: $1 (use --help for usage)" ;;
    esac
done

[[ "$(uname -s)" == "Darwin" ]] || die "scripts/distribution/package-macos.sh must run on macOS."

if [[ -z "$ARCH" ]]; then
    host_arch="$(uname -m)"
    case "$host_arch" in
        arm64|x86_64) ARCH="$host_arch" ;;
        *) die "Unsupported macOS host architecture: $host_arch" ;;
    esac
fi

case "$ARCH" in
    arm64) EXPECTED_ARCHS="arm64" ;;
    x86_64) EXPECTED_ARCHS="x86_64" ;;
    universal) EXPECTED_ARCHS="arm64,x86_64" ;;
    *) die "Invalid --arch '$ARCH'. Use arm64, x86_64, or universal." ;;
esac

if [[ -n "$SIGN_IDENTITY" && "$AD_HOC" -eq 1 ]]; then
    die "Specify either --sign-identity or --ad-hoc, not both."
fi
if [[ -z "$SIGN_IDENTITY" && "$AD_HOC" -eq 0 ]]; then
    die "Specify --sign-identity \"Developer ID Application: ...\" or --ad-hoc for a local-only test bundle."
fi
if [[ -n "$NOTARIZE_PROFILE" && "$AD_HOC" -eq 1 ]]; then
    die "--notarize-profile requires --sign-identity and cannot be used with --ad-hoc."
fi
if [[ -n "$NOTARIZE_PROFILE" && "$NO_TIMESTAMP" -eq 1 ]]; then
    die "--notarize-profile requires secure timestamps and cannot be combined with --no-timestamp."
fi

if [[ -z "$LIBMPV" && "$ALLOW_MISSING_LIBMPV" -eq 0 ]]; then
    die "--libmpv <path-to-libmpv.2.dylib> is required for working playback. Pass --allow-missing-libmpv only for UI-only smoke packaging."
fi
if [[ -n "$LIBMPV" && -z "$LIBMPV_LICENSE" && "$ALLOW_MISSING_LICENSES" -eq 0 ]]; then
    die "--libmpv-license <path> is required when bundling libmpv (or pass --allow-missing-licenses for local non-distributed tests)."
fi
if [[ -n "$HELPER_ENTITLEMENTS" ]]; then
    [[ -f "$HELPER_ENTITLEMENTS" ]] || die "Helper entitlements file not found: $HELPER_ENTITLEMENTS"
    /usr/bin/plutil -lint "$HELPER_ENTITLEMENTS" >/dev/null
fi
if [[ -n "$DENO_ENTITLEMENTS" ]]; then
    [[ -f "$DENO_ENTITLEMENTS" ]] || die "Deno entitlements file not found: $DENO_ENTITLEMENTS"
    /usr/bin/plutil -lint "$DENO_ENTITLEMENTS" >/dev/null
fi

for tool in /usr/bin/python3 /usr/bin/plutil /usr/bin/codesign /usr/bin/lipo /usr/bin/otool /usr/bin/install_name_tool /usr/bin/ditto /usr/bin/shasum /usr/bin/xattr /usr/bin/file /usr/bin/hdiutil; do
    [[ -x "$tool" ]] || die "Required macOS tool not found: $tool"
done

SDK_VERSION="$(/usr/bin/xcrun --show-sdk-version 2>/dev/null || echo "unknown")"
echo "Host macOS $(sw_vers -productVersion) ($(uname -m)), SDK $SDK_VERSION"
if [[ "$SDK_VERSION" =~ ^([0-9]+) ]]; then
    if (( BASH_REMATCH[1] < 26 )); then
        if [[ "$REQUIRE_SDK_26" -eq 1 ]]; then
            die "Active macOS SDK is $SDK_VERSION, but --require-sdk-26 requires macOS 26 SDK or later (per HIK consumer guide)."
        fi
        warn "Active macOS SDK is $SDK_VERSION. HIK recommends macOS 26 SDK or later for full Liquid Glass and toolbar tinting."
    fi
elif [[ "$REQUIRE_SDK_26" -eq 1 ]]; then
    die "Could not determine active macOS SDK version via xcrun --show-sdk-version."
fi

VERSION="$(/usr/bin/python3 -I - "$CARGO_MANIFEST" <<'PY'
import re, sys
from pathlib import Path
in_pkg = False
for line in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines():
    m = re.match(r"^\s*\[([^\]]+)\]\s*$", line)
    if m:
        in_pkg = m.group(1).strip() == "package"
        continue
    if in_pkg:
        vm = re.match(r'^\s*version\s*=\s*"([^"]+)"', line)
        if vm:
            ver = vm.group(1).strip()
            if not re.match(r"^\d+\.\d+\.\d+$", ver):
                raise SystemExit(f"Non-canonical version in app/Cargo.toml: {ver}")
            print(ver)
            raise SystemExit(0)
raise SystemExit("Could not find [package].version in app/Cargo.toml")
PY
)"
if [[ -z "$BUILD_NUMBER" ]]; then
    BUILD_NUMBER="$VERSION"
fi

SUFFIX=""
if [[ "$AD_HOC" -eq 1 ]]; then
    SUFFIX="-adhoc"
fi

if [[ -z "$OUTPUT_DIR" ]]; then
    OUTPUT_DIR="$REPO_ROOT/target/distribution/macos/${VERSION}-${ARCH}${SUFFIX}"
fi
mkdir -p "$OUTPUT_DIR"
OUTPUT_DIR="$(cd -P -- "$OUTPUT_DIR" && pwd)"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/finseerr-macos-pkg.XXXXXX")"
chmod 0700 "$WORK_DIR"
DMG_APP_LINK=""
cleanup() {
    if [[ -n "$DMG_APP_LINK" && -L "$DMG_APP_LINK" ]]; then
        rm -f "$DMG_APP_LINK" || true
    fi
    rm -rf "$WORK_DIR" || true
}
trap cleanup EXIT

build_slice() {
    local triple="$1"
    local dest="$2"
    # Metal embeds its absolute output directory independently of Rust's remapping.
    local cargo_target="$WORK_DIR/cargo"
    echo "Building $EXE_NAME ($triple) offline and locked..."
    local encoded_flags
    if [[ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]]; then
        encoded_flags="${CARGO_ENCODED_RUSTFLAGS}"$'\x1f'"--remap-path-prefix=${HOME}=/build"
    elif [[ -n "${RUSTFLAGS:-}" ]]; then
        local -a raw_flags
        read -r -a raw_flags <<< "$RUSTFLAGS"
        local IFS=$'\x1f'
        encoded_flags="${raw_flags[*]}"$'\x1f'"--remap-path-prefix=${HOME}=/build"
    else
        encoded_flags="--remap-path-prefix=${HOME}=/build"
    fi
    CARGO_ENCODED_RUSTFLAGS="$encoded_flags" cargo build \
        --manifest-path "$CARGO_MANIFEST" \
        --target-dir "$cargo_target" \
        --target "$triple" \
        --offline \
        --locked \
        --release \
        --bin "$EXE_NAME"
    cp "$cargo_target/$triple/release/$EXE_NAME" "$dest"
}

STAGED_BIN="$WORK_DIR/$EXE_NAME"
if [[ -n "$BINARY" ]]; then
    [[ -f "$BINARY" && ! -L "$BINARY" ]] || die "Invalid --binary path: $BINARY"
    cp "$BINARY" "$STAGED_BIN"
elif [[ "$ARCH" == "universal" ]]; then
    if [[ -n "$ARM64_BINARY" || -n "$X86_64_BINARY" ]]; then
        [[ -f "$ARM64_BINARY" && -f "$X86_64_BINARY" ]] || die "Provide both --arm64-binary and --x86_64-binary for prebuilt universal packaging."
        arm_bin="$ARM64_BINARY"
        x64_bin="$X86_64_BINARY"
    else
        arm_bin="$WORK_DIR/${EXE_NAME}-arm64"
        x64_bin="$WORK_DIR/${EXE_NAME}-x86_64"
        build_slice aarch64-apple-darwin "$arm_bin"
        build_slice x86_64-apple-darwin "$x64_bin"
    fi
    /usr/bin/lipo -create "$arm_bin" "$x64_bin" -output "$STAGED_BIN"
else
    if [[ "$ARCH" == "arm64" ]]; then
        build_slice aarch64-apple-darwin "$STAGED_BIN"
    else
        build_slice x86_64-apple-darwin "$STAGED_BIN"
    fi
fi
chmod 0755 "$STAGED_BIN"
if LC_ALL=C grep -aFq "$HOME/" "$STAGED_BIN"; then
    die "Found a local home path in finseerr. Remap Rust paths and build with a neutral Cargo target directory for Metal."
fi

# Verify finseerr Mach-O architecture and ensure only Apple system frameworks are linked.
/usr/bin/python3 -I - "$STAGED_BIN" "$EXPECTED_ARCHS" <<'PY'
import subprocess as sp, sys
path, expected_csv = sys.argv[1], sys.argv[2]
expected = set(expected_csv.split(","))
actual = set(sp.check_output(["/usr/bin/lipo", "-archs", path], text=True).split())
if actual != expected:
    raise SystemExit(f"Expected binary architectures {sorted(expected)}, got {sorted(actual)} for {path}")
out = sp.check_output(["/usr/bin/otool", "-l", path], text=True)
cmd = None
for line in out.splitlines():
    s = line.strip()
    if s.startswith("cmd "):
        cmd = s.split()[1]
    elif cmd in ("LC_LOAD_DYLIB", "LC_LOAD_WEAK_DYLIB", "LC_REEXPORT_DYLIB") and s.startswith("name "):
        dep = s[5:].rsplit(" (offset", 1)[0]
        if not dep.startswith(("/System/Library/", "/usr/lib/")):
            raise SystemExit(f"Unexpected non-system dynamic dependency in finseerr binary: {dep}")
PY

# Prepare macOS app icon:
# 1) On Xcode 26+, compile artwork/FinSeerr.icon via actool into Assets.car (adaptive Light/Dark/Clear/Tinted Liquid Glass).
# 2) Always generate a full multi-resolution legacy FinSeerr.icns (824 px HIG squircle) for macOS 13-15 fallback.
STAGED_ICNS="$WORK_DIR/FinSeerr.icns"
STAGED_ASSETS_CAR=""
if [[ -n "$ICON_ICNS" ]]; then
    [[ -f "$ICON_ICNS" ]] || die "Specified --icon-icns not found: $ICON_ICNS"
    cp "$ICON_ICNS" "$STAGED_ICNS"
else
    if [[ -d "$ICON_BUNDLE" ]] && /usr/bin/xcrun --find actool >/dev/null 2>&1; then
        ICON_BUILD_DIR="$WORK_DIR/icon-actool"
        mkdir -p "$ICON_BUILD_DIR"
        echo "Compiling adaptive macOS icon bundle (artwork/FinSeerr.icon) via actool..."
        if /usr/bin/xcrun actool "$ICON_BUNDLE" \
            --compile "$ICON_BUILD_DIR" \
            --platform macosx \
            --minimum-deployment-target "$MIN_MACOS" \
            --target-device mac \
            --app-icon FinSeerr \
            --output-format human-readable-text \
            --output-partial-info-plist "$ICON_BUILD_DIR/partial.plist" \
            --include-all-app-icons \
            --enable-on-demand-resources NO >/dev/null; then
            if [[ -f "$ICON_BUILD_DIR/Assets.car" ]]; then
                STAGED_ASSETS_CAR="$ICON_BUILD_DIR/Assets.car"
            fi
        elif [[ "$REQUIRE_SDK_26" -eq 1 ]]; then
            die "xcrun actool failed to compile $ICON_BUNDLE under --require-sdk-26."
        else
            warn "xcrun actool could not compile $ICON_BUNDLE; falling back to legacy FinSeerr.icns only."
        fi
    elif [[ "$REQUIRE_SDK_26" -eq 1 ]]; then
        die "Adaptive macOS 26+ icon requires $ICON_BUNDLE and Xcode actool under --require-sdk-26."
    fi

    [[ -f "$ICON_SOURCE" ]] || die "Missing macOS artwork source: $ICON_SOURCE"
    [[ -x /usr/bin/sips && -x /usr/bin/iconutil ]] || die "sips and iconutil are required to generate FinSeerr.icns."
    MASTER_PNG="$WORK_DIR/FinSeerr-1024.png"
    echo "Rendering legacy macOS squircle icon from artwork/originals/FinSeerr.png..."
    /usr/bin/xcrun swift - "$ICON_SOURCE" "$MASTER_PNG" <<'SWIFT'
import Foundation
import CoreGraphics
import ImageIO

let args = CommandLine.arguments
guard args.count == 3 else {
    fputs("Usage: icon-render <input> <output.png>\n", stderr)
    exit(1)
}
let srcUrl = URL(fileURLWithPath: args[1])
let dstUrl = URL(fileURLWithPath: args[2])

guard let src = CGImageSourceCreateWithURL(srcUrl as CFURL, nil),
      let img = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
    fputs("Failed to read source image: \(args[1])\n", stderr)
    exit(1)
}

// Crop tightly to the transparent mark (alpha bbox 491..1507 x 450..1549 on 2000x2000 source)
// when using the full-size original PNG so the mark fills ~73% of the 824 px HIG squircle.
let drawImg: CGImage
if img.width == 2000 && img.height == 2000,
   let cropped = img.cropping(to: CGRect(x: 491, y: 450, width: 1017, height: 1100)) {
    drawImg = cropped
} else {
    drawImg = img
}

let canvas: CGFloat = 1024.0
let inset: CGFloat = 100.0
let side: CGFloat = canvas - 2.0 * inset // 824 px macOS HIG icon body
let half: CGFloat = side / 2.0
let cx: CGFloat = canvas / 2.0
let cy: CGFloat = canvas / 2.0

// Continuous superellipse (squircle, n = 5) matching macOS icon geometry.
let squircle = CGMutablePath()
let steps = 720
let exp: CGFloat = 2.0 / 5.0
for i in 0...steps {
    let t = (CGFloat(i) / CGFloat(steps)) * 2.0 * CGFloat.pi
    let ct = cos(t)
    let st = sin(t)
    let x = cx + (ct < 0 ? -1.0 : 1.0) * pow(abs(ct), exp) * half
    let y = cy + (st < 0 ? -1.0 : 1.0) * pow(abs(st), exp) * half
    if i == 0 {
        squircle.move(to: CGPoint(x: x, y: y))
    } else {
        squircle.addLine(to: CGPoint(x: x, y: y))
    }
}
squircle.closeSubpath()

guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
      let ctx = CGContext(
        data: nil,
        width: Int(canvas),
        height: Int(canvas),
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
      ) else {
    fputs("Failed to allocate CoreGraphics bitmap context.\n", stderr)
    exit(1)
}

ctx.interpolationQuality = .high
ctx.setShouldAntialias(true)
ctx.setAllowsAntialiasing(true)

// Subtle macOS HIG drop shadow beneath the squircle body.
ctx.saveGState()
let shadowColor = CGColor(colorSpace: colorSpace, components: [0.0, 0.0, 0.0, 0.28])!
ctx.setShadow(offset: CGSize(width: 0.0, height: -10.0), blur: 20.0, color: shadowColor)
ctx.addPath(squircle)
ctx.setFillColor(CGColor(colorSpace: colorSpace, components: [0.96, 0.97, 0.99, 1.0])!)
ctx.fillPath()
ctx.restoreGState()

// Draw solid light tile + optically centered zoomed mark clipped once to the squircle.
ctx.saveGState()
ctx.addPath(squircle)
ctx.clip()
ctx.setFillColor(CGColor(colorSpace: colorSpace, components: [0.975, 0.98, 0.992, 1.0])!)
ctx.fill(CGRect(x: inset, y: inset, width: side, height: side))
let markH = side * 0.73
let markW = markH * (CGFloat(drawImg.width) / CGFloat(drawImg.height))
let markX = cx - markW / 2.0 + 8.0
let markY = cy - markH / 2.0 + 5.0
ctx.draw(drawImg, in: CGRect(x: markX, y: markY, width: markW, height: markH))
ctx.restoreGState()

guard let outImage = ctx.makeImage(),
      let dest = CGImageDestinationCreateWithURL(dstUrl as CFURL, "public.png" as CFString, 1, nil) else {
    fputs("Failed to write output PNG: \(args[2])\n", stderr)
    exit(1)
}
CGImageDestinationAddImage(dest, outImage, nil)
if !CGImageDestinationFinalize(dest) {
    fputs("Failed to finalize PNG destination: \(args[2])\n", stderr)
    exit(1)
}
SWIFT

    ICONSET="$WORK_DIR/FinSeerr.iconset"
    mkdir -p "$ICONSET"
    for size in 16 32 128 256 512; do
        /usr/bin/sips -z "$size" "$size" "$MASTER_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        /usr/bin/sips -z "$double" "$double" "$MASTER_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
    done
    /usr/bin/iconutil -c icns "$ICONSET" -o "$STAGED_ICNS"
fi

# Assemble FinSeerr.app bundle.
APP_STAGE="$WORK_DIR/${APP_NAME}.app"
mkdir -p "$APP_STAGE/Contents/MacOS" "$APP_STAGE/Contents/Resources/licenses"
cp "$STAGED_BIN" "$APP_STAGE/Contents/MacOS/$EXE_NAME"
chmod 0755 "$APP_STAGE/Contents/MacOS/$EXE_NAME"
cp "$STAGED_ICNS" "$APP_STAGE/Contents/Resources/FinSeerr.icns"
if [[ -n "$STAGED_ASSETS_CAR" ]]; then
    cp "$STAGED_ASSETS_CAR" "$APP_STAGE/Contents/Resources/Assets.car"
fi
# AppKit uses the transparent mark's alpha at 20 points, independently of
# the full-colour Finder/Dock icon and the native window toolbar.
STATUS_ICON="$APP_STAGE/Contents/Resources/HIKStatusTemplate.png"
[[ -f "$STATUS_SOURCE" ]] || die "Missing transparent menu bar artwork: $STATUS_SOURCE"
# Match the centred 1200 px viewBox in the 2000 px source.
/usr/bin/sips -c 1200 1200 "$STATUS_SOURCE" --out "$STATUS_ICON" >/dev/null
/usr/bin/sips -z 40 40 "$STATUS_ICON" >/dev/null
/usr/bin/sips -g hasAlpha "$STATUS_ICON" | grep -q 'hasAlpha: yes' || die "Menu bar icon is missing its alpha channel."
cp "$PHOSPHOR_LICENSE" "$APP_STAGE/Contents/Resources/licenses/PHOSPHOR-LICENSE.txt"
cp "$OFL_LICENSE" "$APP_STAGE/Contents/Resources/licenses/OFL.txt"

HAS_ADAPTIVE_ICON=0
if [[ -n "$STAGED_ASSETS_CAR" ]]; then
    HAS_ADAPTIVE_ICON=1
fi
/usr/bin/python3 -I - "$APP_STAGE/Contents/Info.plist" "$APP_NAME" "$BUNDLE_ID" "$EXE_NAME" "$VERSION" "$BUILD_NUMBER" "$MIN_MACOS" "$HAS_ADAPTIVE_ICON" <<'PY'
import plistlib, sys
from pathlib import Path
plist_path, app_name, bundle_id, exe_name, version, build_number, min_macos, has_adaptive_icon = sys.argv[1:9]
info = {
    "CFBundleName": app_name,
    "CFBundleDisplayName": app_name,
    "CFBundleIdentifier": bundle_id,
    "CFBundleExecutable": exe_name,
    "CFBundleIconFile": "FinSeerr.icns",
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": build_number,
    "LSMinimumSystemVersion": min_macos,
    "LSApplicationCategoryType": "public.app-category.entertainment",
    "NSHighResolutionCapable": True,
    "NSSupportsAutomaticGraphicsSwitching": True,
}
if has_adaptive_icon == "1":
    info["CFBundleIconName"] = "FinSeerr"
Path(plist_path).write_bytes(plistlib.dumps(info))
PY
/usr/bin/plutil -lint "$APP_STAGE/Contents/Info.plist" >/dev/null

# Bundle runtime helpers matching FinSeerr's actual runtime lookup paths.
if [[ -n "$LIBMPV" ]]; then
    relocate_args=(--app "$APP_STAGE" --libmpv "$LIBMPV" --expected-archs "$EXPECTED_ARCHS")
    for sdir in "${LIBMPV_SEARCH_DIRS[@]+"${LIBMPV_SEARCH_DIRS[@]}"}"; do
        relocate_args+=(--search-dir "$sdir")
    done
    /usr/bin/python3 -I "$RELOCATOR" "${relocate_args[@]}"
    if [[ -n "$LIBMPV_LICENSE" ]]; then
        [[ -f "$LIBMPV_LICENSE" ]] || die "Specified --libmpv-license not found: $LIBMPV_LICENSE"
        cp "$LIBMPV_LICENSE" "$APP_STAGE/Contents/Resources/licenses/LIBMPV-LICENSE.txt"
    fi
else
    warn "Packaging without libmpv.2.dylib (--allow-missing-libmpv). Video playback will fail until Contents/MacOS/libmpv.2.dylib is present."
fi

OPTIONAL_HELPERS=()
if [[ -n "$YTDLP" ]]; then
    [[ -f "$YTDLP" ]] || die "Specified --yt-dlp not found: $YTDLP"
    cp -L "$YTDLP" "$APP_STAGE/Contents/MacOS/yt-dlp"
    chmod 0755 "$APP_STAGE/Contents/MacOS/yt-dlp"
    OPTIONAL_HELPERS+=("$APP_STAGE/Contents/MacOS/yt-dlp")
    if [[ -n "$YTDLP_LICENSE" ]]; then
        [[ -f "$YTDLP_LICENSE" ]] || die "Specified --yt-dlp-license not found: $YTDLP_LICENSE"
        cp "$YTDLP_LICENSE" "$APP_STAGE/Contents/Resources/licenses/YT-DLP-LICENSE.txt"
    elif [[ "$ALLOW_MISSING_LICENSES" -eq 0 ]]; then
        die "No --yt-dlp-license supplied while bundling yt-dlp."
    fi
fi

if [[ -n "$DENO" ]]; then
    [[ -f "$DENO" ]] || die "Specified --deno not found: $DENO"
    cp -L "$DENO" "$APP_STAGE/Contents/MacOS/deno"
    chmod 0755 "$APP_STAGE/Contents/MacOS/deno"
    OPTIONAL_HELPERS+=("$APP_STAGE/Contents/MacOS/deno")
    if [[ -n "$DENO_LICENSE" ]]; then
        [[ -f "$DENO_LICENSE" ]] || die "Specified --deno-license not found: $DENO_LICENSE"
        cp "$DENO_LICENSE" "$APP_STAGE/Contents/Resources/licenses/DENO-LICENSE.txt"
    elif [[ "$ALLOW_MISSING_LICENSES" -eq 0 ]]; then
        die "No --deno-license supplied while bundling deno."
    fi
fi

# Normalize permissions and strip extended attributes before code signing.
find "$APP_STAGE" -type d -exec chmod 0755 {} +
# install_name_tool can recreate relocated libraries under the private staging umask.
find "$APP_STAGE/Contents" -type f -name "*.dylib" -exec chmod 0755 {} +
find "$APP_STAGE/Contents/Resources" -type f -exec chmod 0644 {} +
chmod 0644 "$APP_STAGE/Contents/Info.plist"
/usr/bin/xattr -cr "$APP_STAGE"

# Keep staging private, but let every user read signatures and mounted files.
umask 022
sign_macho() {
    local target="$1"
    local entitlements="${2:-}"
    if [[ "$AD_HOC" -eq 1 ]]; then
        /usr/bin/codesign --force --sign - --timestamp=none "$target"
    else
        local args=(--force --options runtime --sign "$SIGN_IDENTITY")
        if [[ "$NO_TIMESTAMP" -eq 1 ]]; then
            args+=(--timestamp=none)
        else
            args+=(--timestamp)
        fi
        if [[ -n "$entitlements" ]]; then
            args+=(--entitlements "$entitlements")
        fi
        /usr/bin/codesign "${args[@]}" "$target"
    fi
}

echo "Signing FinSeerr.app inside-out..."
if [[ -d "$APP_STAGE/Contents/Frameworks" ]]; then
    while IFS= read -r -d '' dylib; do
        sign_macho "$dylib"
    done < <(find "$APP_STAGE/Contents/Frameworks" -maxdepth 1 -type f -name '*.dylib' -print0 | sort -z)
fi

if [[ -f "$APP_STAGE/Contents/MacOS/libmpv.2.dylib" ]]; then
    sign_macho "$APP_STAGE/Contents/MacOS/libmpv.2.dylib"
fi

for helper in "${OPTIONAL_HELPERS[@]+"${OPTIONAL_HELPERS[@]}"}"; do
    helper_type="$(/usr/bin/file -b "$helper")"
    if [[ "$helper_type" == *"Mach-O"* ]]; then
        local_entitlements="$HELPER_ENTITLEMENTS"
        if [[ "$(basename "$helper")" == "deno" && -n "$DENO_ENTITLEMENTS" ]]; then
            local_entitlements="$DENO_ENTITLEMENTS"
        fi
        sign_macho "$helper" "$local_entitlements"
    else
        warn "Bundled helper '$helper' is not a Mach-O binary ($helper_type); signing without Hardened Runtime. Scripts in Contents/MacOS may require a standalone Mach-O build for Apple notarization."
        if [[ "$AD_HOC" -eq 1 ]]; then
            /usr/bin/codesign --force --sign - --timestamp=none "$helper"
        elif [[ "$NO_TIMESTAMP" -eq 1 ]]; then
            /usr/bin/codesign --force --timestamp=none --sign "$SIGN_IDENTITY" "$helper"
        else
            /usr/bin/codesign --force --timestamp --sign "$SIGN_IDENTITY" "$helper"
        fi
    fi
done

# Signing the bundle seals Contents/MacOS/finseerr and Contents/_CodeSignature/CodeResources.
sign_macho "$APP_STAGE"

echo "Verifying FinSeerr.app code signature..."
/usr/bin/codesign --verify --deep --strict --verbose=2 "$APP_STAGE"
APP_SIG_INFO="$(/usr/bin/codesign --display --verbose=4 "$APP_STAGE" 2>&1)"
grep -Fxq "Identifier=$BUNDLE_ID" <<<"$APP_SIG_INFO" || die "Unexpected bundle signature identifier."
if [[ "$AD_HOC" -eq 1 ]]; then
    grep -Fxq "Signature=adhoc" <<<"$APP_SIG_INFO" || die "Expected ad-hoc signature."
else
    grep -Eq "^Authority=" <<<"$APP_SIG_INFO" || die "Expected certificate Authority on FinSeerr.app."
    if [[ -n "$NOTARIZE_PROFILE" ]]; then
        grep -Eq "^Authority=Developer ID Application: " <<<"$APP_SIG_INFO" || die "Notarization requires a Developer ID Application signing identity."
    fi
    grep -Eq "flags=.*runtime" <<<"$APP_SIG_INFO" || die "Hardened Runtime flag missing on FinSeerr.app."
    if [[ "$NO_TIMESTAMP" -eq 0 ]]; then
        grep -Eq "^Timestamp=" <<<"$APP_SIG_INFO" || die "Secure timestamp missing on FinSeerr.app."
    fi
fi

if [[ -n "$NOTARIZE_PROFILE" ]]; then
    echo "Submitting FinSeerr.app for Apple notarization (profile: $NOTARIZE_PROFILE)..."
    NOTARIZE_ZIP="$WORK_DIR/FinSeerr-notarize.zip"
    /usr/bin/ditto -c -k --keepParent "$APP_STAGE" "$NOTARIZE_ZIP"
    /usr/bin/xcrun notarytool submit "$NOTARIZE_ZIP" --keychain-profile "$NOTARIZE_PROFILE" --wait
    /usr/bin/xcrun stapler staple "$APP_STAGE"
    /usr/bin/xcrun stapler validate "$APP_STAGE"
    /usr/sbin/spctl --assess --type exec --verbose=4 "$APP_STAGE"
fi

# Publish final signed (and stapled, if notarized) FinSeerr.app and standalone .app.zip.
APP_OUT="$OUTPUT_DIR/${APP_NAME}.app"
APP_ZIP_NAME="${APP_NAME}-${VERSION}-macos-${ARCH}${SUFFIX}.app.zip"
APP_ZIP_OUT="$OUTPUT_DIR/$APP_ZIP_NAME"

rm -rf "$APP_OUT" "$APP_ZIP_OUT"
/usr/bin/ditto "$APP_STAGE" "$APP_OUT"
/usr/bin/codesign --verify --deep --strict --verbose=2 "$APP_OUT"
/usr/bin/ditto -c -k --keepParent "$APP_OUT" "$APP_ZIP_OUT"

SUM_FILES=("$APP_ZIP_NAME")

if [[ "$SKIP_DMG" -eq 0 ]]; then
    DMG_NAME="${APP_NAME}-${VERSION}-macos-${ARCH}${SUFFIX}.dmg"
    DMG_OUT="$OUTPUT_DIR/$DMG_NAME"
    DMG_ROOT="$WORK_DIR/dmg-root"
    mkdir -p "$DMG_ROOT"
    /usr/bin/ditto "$APP_OUT" "$DMG_ROOT/${APP_NAME}.app"
    DMG_APP_LINK="$DMG_ROOT/Applications"
    ln -s /Applications "$DMG_APP_LINK"

    rm -f "$DMG_OUT"
    VOL_NAME="$APP_NAME $VERSION"
    echo "Creating read-only UDZO disk image: $DMG_NAME..."
    if /usr/sbin/diskutil image create from --help >/dev/null 2>&1; then
        /usr/sbin/diskutil image create from --format UDZO --volumeName "$VOL_NAME" "$DMG_ROOT" "$DMG_OUT"
    else
        /usr/bin/hdiutil create -srcfolder "$DMG_ROOT" -volname "$VOL_NAME" -nospotlight -fs HFS+ -format UDZO "$DMG_OUT"
    fi
    rm -f "$DMG_APP_LINK"
    DMG_APP_LINK=""

    echo "Signing $DMG_NAME..."
    if [[ "$AD_HOC" -eq 1 ]]; then
        /usr/bin/codesign --force --sign - --timestamp=none -i "${BUNDLE_ID}.dmg" "$DMG_OUT"
    elif [[ "$NO_TIMESTAMP" -eq 1 ]]; then
        /usr/bin/codesign --force --timestamp=none --sign "$SIGN_IDENTITY" -i "${BUNDLE_ID}.dmg" "$DMG_OUT"
    else
        /usr/bin/codesign --force --timestamp --sign "$SIGN_IDENTITY" -i "${BUNDLE_ID}.dmg" "$DMG_OUT"
    fi
    /usr/bin/codesign --verify --strict --verbose=2 "$DMG_OUT"
    /usr/bin/hdiutil verify -nocache "$DMG_OUT"

    if [[ -n "$NOTARIZE_PROFILE" ]]; then
        echo "Submitting $DMG_NAME for Apple notarization (profile: $NOTARIZE_PROFILE)..."
        /usr/bin/xcrun notarytool submit "$DMG_OUT" --keychain-profile "$NOTARIZE_PROFILE" --wait
        /usr/bin/xcrun stapler staple "$DMG_OUT"
        /usr/bin/xcrun stapler validate "$DMG_OUT"
        /usr/sbin/spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG_OUT"
    fi

    SUM_FILES+=("$DMG_NAME")
fi

# Generate SHA256SUMS.txt LAST, after all signing, notarization, and stapling steps finish.
(
    cd -P -- "$OUTPUT_DIR"
    /usr/bin/shasum -a 256 "${SUM_FILES[@]}" > SHA256SUMS.txt
)

MODE_LABEL="SIGNED"
if [[ "$AD_HOC" -eq 1 ]]; then
    MODE_LABEL="AD-HOC"
elif [[ -n "$NOTARIZE_PROFILE" ]]; then
    MODE_LABEL="SIGNED+NOTARIZED"
fi

echo ""
echo "macOS distribution outputs ($VERSION, $ARCH, $MODE_LABEL):"
sed 's/^/  /' "$OUTPUT_DIR/SHA256SUMS.txt"
echo "Bundle:    $APP_OUT"
echo "Directory: $OUTPUT_DIR"
