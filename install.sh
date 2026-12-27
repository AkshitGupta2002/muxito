#!/bin/sh
# muxito installer
#
# Downloads a prebuilt muxito release binary for Linux x86_64 or macOS
# (Apple Silicon / Intel), checks its SHA-256 checksum and installs it as
# ~/.local/bin/muxito (or the directory given with --dir).
#
# Windows is not handled here: use install.ps1 (PowerShell).
#
#   curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
#
# Options:
#   --version <TAG>   install a specific release (for example v0.2.0); a
#                     pre-release tag such as v0.3.0-rc.1 has to be named
#                     explicitly, because the default is the latest stable
#                     release
#   --no-gpu          install the build without NVIDIA/NVML support
#   --dir <PATH>      install into PATH instead of ~/.local/bin
#   -h, --help        show this help
#
# The environment variables MUXITO_VERSION, MUXITO_NO_GPU=1 and
# MUXITO_INSTALL_DIR behave like the corresponding options.
#
# The script never uses sudo, never edits shell profiles, never installs
# system packages and never compiles from source. It needs curl, tar and
# sha256sum (or shasum).

set -eu

PROG="muxito-install"
REPO="AkshitGupta2002/muxito"
REPO_URL="https://github.com/$REPO"
API_LATEST="https://api.github.com/repos/$REPO/releases/latest"

VERSION="${MUXITO_VERSION:-}"
VERSION_FLAG=0
NO_GPU="${MUXITO_NO_GPU:-0}"
INSTALL_DIR="${MUXITO_INSTALL_DIR:-${HOME:-}/.local/bin}"

say() {
    printf '%s\n' "$*"
}

err() {
    printf '%s: error: %s\n' "$PROG" "$*" >&2
}

die() {
    err "$*"
    exit 1
}

usage_error() {
    err "$*"
    printf '\n' >&2
    usage >&2
    exit 2
}

usage() {
    cat <<'EOF'
muxito installer

Usage:
  sh install.sh [options]

Options:
  --version <TAG>   install a specific release (for example v0.2.0 or 0.2.0);
                    default: the latest stable release. Pre-release tags such
                    as v0.3.0-rc.1 are never picked automatically, name them
                    here to install them
  --no-gpu          install the build without NVIDIA/NVML support
  --dir <PATH>      install directory (default: ~/.local/bin)
  -h, --help        show this help

Environment:
  MUXITO_VERSION, MUXITO_NO_GPU=1 and MUXITO_INSTALL_DIR are used as defaults
  for the options above.

The installer downloads the release archive over HTTPS from GitHub, verifies
its SHA-256 checksum, inspects the archive and installs the muxito binary.
It never uses sudo, never changes your shell profile and never compiles.
EOF
}

# Validate and normalise a release tag ("0.2.0" -> "v0.2.0") into TAG.
normalise_tag() {
    case "$1" in
        ''|*[!0-9A-Za-z.+-]*) ;;
        v[0-9]*) TAG=$1 ;;
        [0-9]*) TAG="v$1" ;;
        *) ;;
    esac
    case "${TAG:-}" in
        v[0-9]*) ;;
        *) die "invalid version '$1' (expected something like v0.2.0 or v0.3.0-rc.1)" ;;
    esac
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || usage_error "--version requires a value"
            VERSION=$2
            VERSION_FLAG=1
            shift 2
            ;;
        --version=*)
            VERSION=${1#--version=}
            VERSION_FLAG=1
            shift
            ;;
        --no-gpu|--nogpu)
            NO_GPU=1
            shift
            ;;
        --dir|--install-dir)
            [ "$#" -ge 2 ] || usage_error "$1 requires a value"
            INSTALL_DIR=$2
            shift 2
            ;;
        --dir=*|--install-dir=*)
            INSTALL_DIR=${1#*=}
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        --)
            shift
            break
            ;;
        -*)
            usage_error "unknown option: $1"
            ;;
        *)
            usage_error "unexpected argument: $1"
            ;;
    esac
done
[ "$#" -eq 0 ] || usage_error "unexpected argument: $1"

# Expand a leading ~ that survived quoting (for example --dir '~/bin').
case "$INSTALL_DIR" in
    '~') INSTALL_DIR=${HOME:-} ;;
    '~/'*) INSTALL_DIR="${HOME:-}/${INSTALL_DIR#\~/}" ;;
esac
while [ "${INSTALL_DIR%/}" != "$INSTALL_DIR" ] && [ "$INSTALL_DIR" != "/" ]; do
    INSTALL_DIR=${INSTALL_DIR%/}
done
[ -n "$INSTALL_DIR" ] || usage_error "the install directory must not be empty"
if [ "$VERSION_FLAG" -eq 1 ] && [ -z "$VERSION" ]; then
    usage_error "--version requires a non-empty value"
fi

TAG=""
if [ -n "$VERSION" ]; then
    normalise_tag "$VERSION"
fi

say "muxito installer"
say ""

# --- platform detection -----------------------------------------------------

OS_NAME=$(uname -s 2>/dev/null || printf 'unknown')
ARCH_RAW=$(uname -m 2>/dev/null || printf 'unknown')

# Release archives are named muxito-<tag>-<platform>[-nogpu].tar.gz.
PLATFORM=""
OS_LABEL=""
ARCH_LABEL=""
case "$OS_NAME" in
    Linux)
        OS_LABEL="Linux"
        case "$ARCH_RAW" in
            x86_64|amd64)
                ARCH_LABEL="x86_64"
                PLATFORM="linux-x86_64"
                ;;
            *)
                die "unsupported architecture: $ARCH_RAW (Linux archives are published for x86_64 only; build from source if you need another architecture)"
                ;;
        esac
        ;;
    Darwin)
        OS_LABEL="macOS"
        case "$ARCH_RAW" in
            arm64|aarch64)
                ARCH_LABEL="arm64"
                PLATFORM="macos-arm64"
                ;;
            x86_64|amd64)
                ARCH_LABEL="x86_64"
                PLATFORM="macos-x86_64"
                ;;
            *)
                die "unsupported architecture: $ARCH_RAW (macOS archives are published for Apple Silicon and Intel)"
                ;;
        esac
        ;;
    *)
        die "unsupported operating system: $OS_NAME (muxito runs on Linux, including WSL 2, and macOS; on Windows run install.ps1 in PowerShell)"
        ;;
esac

say "Platform: $OS_LABEL $ARCH_LABEL"

# --- required tools ---------------------------------------------------------

for tool in curl tar mktemp awk sed grep tr od; do
    command -v "$tool" >/dev/null 2>&1 || die "required command not found: $tool"
done

if command -v sha256sum >/dev/null 2>&1; then
    SHA256_CMD="sha256sum"
elif command -v shasum >/dev/null 2>&1; then
    SHA256_CMD="shasum"
else
    die "required command not found: sha256sum (or shasum)"
fi

sha256_hex() {
    if [ "$SHA256_CMD" = "sha256sum" ]; then
        sha256sum "$1" | awk '{ print $1 }'
    else
        shasum -a 256 "$1" | awk '{ print $1 }'
    fi
}

# --- release version --------------------------------------------------------

if [ -z "$TAG" ]; then
    # 1) GitHub API: the tag_name of the latest stable release.
    body=$(curl -fsSL --proto '=https' --tlsv1.2 \
        -H 'Accept: application/vnd.github+json' "$API_LATEST" 2>/dev/null) || body=""
    if [ -n "$body" ]; then
        TAG=$(printf '%s\n' "$body" \
            | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
            | head -n 1)
    fi
    # 2) Fallback if the API is rate limited: follow the /releases/latest redirect.
    if [ -z "$TAG" ]; then
        effective=$(curl -fsSL --proto '=https' --tlsv1.2 -o /dev/null \
            -w '%{url_effective}' "$REPO_URL/releases/latest" 2>/dev/null) || effective=""
        candidate=${effective##*/}
        case "$candidate" in
            v[0-9]*) TAG=$candidate ;;
            *) TAG="" ;;
        esac
    fi
    [ -n "$TAG" ] || die "could not determine the latest release (no network, or no release published yet); pass --version v0.2.0 explicitly"
    normalise_tag "$TAG"
fi

say "Release: $TAG"

SUFFIX=""
if [ "$NO_GPU" = "1" ] || [ "$NO_GPU" = "true" ]; then
    case "$PLATFORM" in
        linux-*)
            SUFFIX="-nogpu"
            say "Variant: no-GPU build (no NVIDIA/NVML support)"
            ;;
        *)
            # macOS has no local NVIDIA support, so there is only one archive.
            say "Note: the macOS build has no local GPU monitoring; installing the standard archive"
            ;;
    esac
fi

TOP="muxito-${TAG}-${PLATFORM}${SUFFIX}"
ARCHIVE="${TOP}.tar.gz"
CHECKSUM_ASSET="${ARCHIVE}.sha256"
BASE_URL="$REPO_URL/releases/download/$TAG"

# --- temporary workspace ----------------------------------------------------

TMP_BASE="${TMPDIR:-/tmp}"
TMP=$(mktemp -d "$TMP_BASE/muxito-install.XXXXXX") \
    || die "could not create a temporary directory in $TMP_BASE"

cleanup() {
    if [ -n "${TMP:-}" ] && [ -d "$TMP" ]; then
        rm -rf -- "$TMP"
    fi
}
trap cleanup 0
trap 'cleanup; exit 129' HUP
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

# --- download ---------------------------------------------------------------

say "Downloading release archive..."
if ! curl -fsSL --proto '=https' --tlsv1.2 -o "$TMP/archive.tar.gz" \
    "$BASE_URL/$ARCHIVE" 2>"$TMP/curl.err"; then
    err "download failed: $BASE_URL/$ARCHIVE"
    if [ -s "$TMP/curl.err" ]; then
        sed 's/^/  /' "$TMP/curl.err" >&2
    fi
    err "check the release tag, your network connection, and that release $TAG publishes $ARCHIVE"
    exit 1
fi

if ! curl -fsSL --proto '=https' --tlsv1.2 -o "$TMP/archive.sha256" \
    "$BASE_URL/$CHECKSUM_ASSET" 2>"$TMP/curl.err"; then
    err "download failed: $BASE_URL/$CHECKSUM_ASSET"
    exit 1
fi

# --- checksum ---------------------------------------------------------------

expected=$(awk 'NR == 1 { print $1; exit }' "$TMP/archive.sha256" 2>/dev/null || printf '')
case "$expected" in
    ''|*[!0-9a-fA-F]*)
        die "the checksum file $CHECKSUM_ASSET does not contain a SHA-256 hash"
        ;;
esac
[ "${#expected}" -eq 64 ] \
    || die "the checksum file $CHECKSUM_ASSET does not contain a SHA-256 hash"
expected=$(printf '%s' "$expected" | tr 'A-F' 'a-f')

actual=$(sha256_hex "$TMP/archive.tar.gz" || printf '')
actual=$(printf '%s' "$actual" | tr 'A-F' 'a-f')

if [ "$actual" != "$expected" ]; then
    err "checksum mismatch for $ARCHIVE"
    err "  expected: $expected"
    err "  actual:   $actual"
    err "the download is corrupt or was tampered with; nothing was installed"
    exit 1
fi
say "Verifying checksum... OK"

# --- inspect the archive before extracting it -------------------------------

tar -tzf "$TMP/archive.tar.gz" > "$TMP/listing" 2>/dev/null \
    || die "the downloaded file is not a valid tar.gz archive"
tar -tzvf "$TMP/archive.tar.gz" > "$TMP/listing.v" 2>/dev/null \
    || die "the downloaded file is not a valid tar.gz archive"

entries=0
has_binary=0
problem=""
while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    entries=$((entries + 1))
    case "$entry" in
        /*)
            problem="absolute path in archive: $entry"
            break
            ;;
    esac
    case "/$entry/" in
        */../*)
            problem="parent directory reference in archive: $entry"
            break
            ;;
    esac
    case "$entry" in
        "$TOP"|"$TOP/") ;;
        "$TOP"/*) ;;
        *)
            problem="unexpected entry in archive: $entry"
            break
            ;;
    esac
    if [ "$entry" = "$TOP/muxito" ]; then
        has_binary=1
    fi
done < "$TMP/listing"

[ -n "$problem" ] || [ "$entries" -le 64 ] || problem="too many entries ($entries)"
[ -z "$problem" ] || die "refusing to extract $ARCHIVE: $problem"
[ "$has_binary" -eq 1 ] || die "$ARCHIVE does not contain $TOP/muxito"

while IFS= read -r line; do
    [ -n "$line" ] || continue
    case "$line" in
        -*) ;;
        d*) ;;
        *) die "refusing to extract $ARCHIVE: unexpected entry type in '$line'" ;;
    esac
done < "$TMP/listing.v"

mkdir "$TMP/extract"
tar -xzf "$TMP/archive.tar.gz" -C "$TMP/extract" 2>/dev/null \
    || die "could not extract $ARCHIVE"
BIN_SRC="$TMP/extract/$TOP/muxito"
[ -f "$BIN_SRC" ] || die "$ARCHIVE did not contain $TOP/muxito"

# --- binary compatibility ---------------------------------------------------

required_glibc=$(grep -a -o 'GLIBC_2\.[0-9][0-9]*' "$BIN_SRC" 2>/dev/null \
    | awk -F. '{ if ($2 + 0 > max) max = $2 + 0 } END { if (max > 0) printf "2.%d\n", max }' \
    || printf '')

if [ -n "$required_glibc" ]; then
    local_glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{ print $2 }' || printf '')
    if [ -z "$local_glibc" ]; then
        local_glibc=$(ldd --version 2>/dev/null | awk 'NR == 1 { print $NF }' || printf '')
    fi
    case "$local_glibc" in
        [0-9]*.[0-9]*) ;;
        *) local_glibc="" ;;
    esac
    if [ -n "$local_glibc" ]; then
        if ! awk -v have="$local_glibc" -v need="$required_glibc" 'BEGIN {
                split(have, h, ".");
                split(need, n, ".");
                ok = (h[1] + 0 > n[1] + 0) || (h[1] + 0 == n[1] + 0 && h[2] + 0 >= n[2] + 0);
                exit(ok ? 0 : 1);
            }'; then
            die "this muxito binary needs glibc $required_glibc but this system has glibc $local_glibc; nothing was installed. Build from source instead, or use a machine with a newer glibc."
        fi
    fi
fi

if command -v ldd >/dev/null 2>&1; then
    missing_libs=$(ldd "$BIN_SRC" 2>/dev/null | awk '/not found/ { print $1 }' || printf '')
    if [ -n "$missing_libs" ]; then
        die "this muxito binary cannot run here, missing shared libraries: $(printf '%s' "$missing_libs" | tr '\n' ' ')"
    fi
fi

# --- runtime dependencies (informational) -----------------------------------

missing_tmux=0
command -v tmux >/dev/null 2>&1 || missing_tmux=1
missing_ssh=0
command -v ssh >/dev/null 2>&1 || missing_ssh=1

# --- install ----------------------------------------------------------------

mkdir -p "$INSTALL_DIR" 2>/dev/null \
    || die "cannot create the install directory: $INSTALL_DIR"
[ -d "$INSTALL_DIR" ] || die "not a directory: $INSTALL_DIR"
[ -w "$INSTALL_DIR" ] \
    || die "install directory is not writable: $INSTALL_DIR (use --dir to pick another one; this installer never uses sudo)"

TARGET="$INSTALL_DIR/muxito"
if [ -e "$TARGET" ] || [ -L "$TARGET" ]; then
    [ -f "$TARGET" ] && [ ! -L "$TARGET" ] \
        || die "$TARGET exists and is not a regular file; refusing to replace it"
    magic=$(od -An -tx1 -N4 "$TARGET" 2>/dev/null | tr -d ' \n' || printf '')
    # A muxito binary is an ELF file on Linux (7f454c46) and a Mach-O file on
    # macOS: 64-bit little-endian (cffaedfe) for the thin arm64/x86_64 builds,
    # or a universal binary (cafebabe / cafebabf). Anything else, or a file
    # that does not mention muxito, is left alone.
    case "$magic" in
        7f454c46|cffaedfe|cafebabe|cafebabf) existing_is_binary=1 ;;
        *) existing_is_binary=0 ;;
    esac
    if [ "$existing_is_binary" -ne 1 ] || ! grep -q -a 'muxito' "$TARGET" 2>/dev/null; then
        die "$TARGET exists and does not look like a muxito binary; refusing to replace it (remove it or use --dir)"
    fi
fi

TMP_TARGET="$INSTALL_DIR/.muxito.new.$$"
cp "$BIN_SRC" "$TMP_TARGET" 2>/dev/null || die "could not write to $INSTALL_DIR"
if ! chmod 755 "$TMP_TARGET"; then
    rm -f "$TMP_TARGET"
    die "could not make $TMP_TARGET executable"
fi
if ! mv -f "$TMP_TARGET" "$TARGET" 2>/dev/null; then
    rm -f "$TMP_TARGET"
    die "could not replace $TARGET"
fi
say "Installing... OK"

# --- verify and report ------------------------------------------------------

installed_version=$("$TARGET" --version 2>/dev/null) \
    || die "$TARGET was copied but does not run on this system"

expected_version=${TAG#v}
case "$installed_version" in
    "muxito $expected_version"*) ;;
    *) die "unexpected version output from $TARGET: '$installed_version' (expected 'muxito $expected_version')" ;;
esac

in_path=0
old_ifs=$IFS
IFS=:
set -f
for dir in ${PATH:-}; do
    [ -n "$dir" ] || dir="."
    while [ "${dir%/}" != "$dir" ] && [ "$dir" != "/" ]; do
        dir=${dir%/}
    done
    if [ "$dir" = "$INSTALL_DIR" ]; then
        in_path=1
    fi
done
set +f
IFS=$old_ifs

say ""
say "$installed_version installed successfully."
say "Installed to: $TARGET"
say ""

if [ "$missing_tmux" -eq 1 ]; then
    say "Note: tmux was not found on PATH. muxito needs tmux for local"
    say "      session monitoring: install it with your package manager"
    say "      (for example 'sudo apt-get install tmux' on Ubuntu/Debian)."
    say ""
fi
if [ "$missing_ssh" -eq 1 ]; then
    say "Note: ssh was not found on PATH. muxito needs an OpenSSH client"
    say "      to monitor remote hosts: install it with your package manager"
    say "      (for example 'sudo apt-get install openssh-client' on Ubuntu/Debian)."
    say ""
fi

if [ "$in_path" -eq 1 ]; then
    say "Run: muxito"
else
    say "$INSTALL_DIR is not in your PATH."
    say "  this shell:      export PATH=\"$INSTALL_DIR:\$PATH\""
    say "  bash, permanent: echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.bashrc"
    say "  zsh, permanent:  echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.zshrc"
    say ""
    say "Run: $TARGET"
fi
