#!/bin/sh
# Tests for install.sh.
#
# They run the real installer against a fake GitHub release mirror built from
# a local muxito binary and served by tests/installer/fake-curl, so they need
# no network access and never touch the real installation.
#
# Runs on Linux and macOS: the checksum helper uses sha256sum when available
# and falls back to shasum (Perl), which macOS ships instead.
#
#   cargo build --locked --release
#   sh tests/install_test.sh

set -u

ORIG_PATH=$PATH

# Write `<file>.sha256` in the published format (`<hex>  <name>`), using
# sha256sum when available and shasum -a 256 otherwise (macOS).
sha256_hex() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1 }'
    else
        shasum -a 256 "$1" | awk '{ print $1 }'
    fi
}

write_sha_file() {
    printf '%s  %s\n' "$(sha256_hex "$1")" "$(basename "$1")" > "$1.sha256"
}

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
INSTALLER="$ROOT/install.sh"
FAKE_CURL="$ROOT/tests/installer/fake-curl"
FAKE_UNAME="$ROOT/tests/installer/fake-uname"
BINARY=${MUXITO_TEST_BINARY:-$ROOT/target/release/muxito}

if [ ! -x "$BINARY" ]; then
    printf 'install_test: %s not found; run: cargo build --locked --release\n' "$BINARY" >&2
    exit 1
fi

VERSION=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' "$ROOT/Cargo.toml" | head -n 1)
[ -n "$VERSION" ] || { printf 'install_test: cannot read the version from Cargo.toml\n' >&2; exit 1; }
TAG="v$VERSION"
# The tag follows Cargo.toml, so a release candidate (0.3.0-rc.1) makes every
# pinned-version case below exercise a pre-release tag: the archives are named
# muxito-v0.3.0-rc.1-<platform>[...] and `--version 0.3.0-rc.1` must normalise
# to the same tag.

WORK=$(mktemp -d "${TMPDIR:-/tmp}/muxito-install-test.XXXXXX") || exit 1
trap 'rm -rf -- "$WORK"' 0
trap 'rm -rf -- "$WORK"; exit 129' HUP
trap 'rm -rf -- "$WORK"; exit 130' INT
trap 'rm -rf -- "$WORK"; exit 143' TERM

# --- fake release mirror ----------------------------------------------------

# make_archive MIRROR_DIR TAG PLATFORM SUFFIX [BINARY]
make_archive() {
    mdir=$1
    tag=$2
    platform=$3
    suffix=$4
    src=${5:-$BINARY}
    top="muxito-${tag}-${platform}${suffix}"
    stage="$WORK/stage/$top"
    rm -rf "$stage"
    mkdir -p "$stage"
    cp "$src" "$stage/muxito"
    printf 'MIT\n' > "$stage/LICENSE"
    printf 'readme\n' > "$stage/README.md"
    printf 'changelog\n' > "$stage/CHANGELOG.md"
    printf 'install\n' > "$stage/INSTALL.txt"
    mkdir -p "$mdir/downloads/$tag"
    tar -C "$WORK/stage" -czf "$mdir/downloads/$tag/$top.tar.gz" "$top"
    write_sha_file "$mdir/downloads/$tag/$top.tar.gz"
}

MIRROR_BASE="$WORK/mirror-base"
mkdir -p "$MIRROR_BASE"
make_archive "$MIRROR_BASE" "$TAG" linux-x86_64 ""
make_archive "$MIRROR_BASE" "$TAG" linux-x86_64 "-nogpu"
make_archive "$MIRROR_BASE" "$TAG" macos-arm64 ""
make_archive "$MIRROR_BASE" "$TAG" macos-x86_64 ""
printf '{"tag_name": "%s", "name": "muxito %s"}\n' "$TAG" "$TAG" > "$MIRROR_BASE/latest.json"
printf '%s\n' "$TAG" > "$MIRROR_BASE/latest_tag"

# A copy of the binary with a trailing marker, used to prove that an update
# replaces an existing installation (still a valid ELF executable).
MARKED_BINARY="$WORK/muxito-marked"
cp "$BINARY" "$MARKED_BINARY"
printf 'MUXITO-TEST-MARKER' >> "$MARKED_BINARY"

# --- test scaffolding -------------------------------------------------------

PASS=0
FAIL=0

new_case() {
    CASE_NAME=$1
    CASE="$WORK/$(printf '%02d' "$((PASS + FAIL + 1))")-$1"
    mkdir -p "$CASE/home" "$CASE/bin" "$CASE/tmp"
    cp -R "$MIRROR_BASE" "$CASE/mirror"
    cp "$FAKE_CURL" "$CASE/bin/curl"
    cp "$FAKE_UNAME" "$CASE/bin/uname"
    chmod +x "$CASE/bin/curl" "$CASE/bin/uname"
    OUT="$CASE/stdout"
    ERR="$CASE/stderr"
    CASE_OK=1
    RC=0
    RUNTIME_PATH="$CASE/bin:$ORIG_PATH"
    OS_VAL="Linux"
    ARCH_VAL="x86_64"
    ENV_EXTRA=""
}

run_installer() {
    # shellcheck disable=SC2086
    env -i \
        HOME="$CASE/home" \
        TMPDIR="$CASE/tmp" \
        PATH="$RUNTIME_PATH" \
        MUXITO_TEST_MIRROR="$CASE/mirror" \
        MUXITO_TEST_OS="$OS_VAL" \
        MUXITO_TEST_ARCH="$ARCH_VAL" \
        $ENV_EXTRA \
        sh "$INSTALLER" "$@" > "$OUT" 2> "$ERR"
    RC=$?
}

note_fail() {
    printf '       %s\n' "$*"
    CASE_OK=0
}

expect_rc() {
    [ "$RC" -eq "$1" ] || note_fail "expected exit $1, got $RC; stderr: $(head -n 1 "$ERR")"
}

expect_out() {
    grep -q -F -- "$1" "$OUT" || note_fail "stdout does not contain: $1"
}

expect_no_out() {
    grep -q -F -- "$1" "$OUT" && note_fail "stdout unexpectedly contains: $1"
    return 0
}

expect_err() {
    grep -q -F -- "$1" "$ERR" || note_fail "stderr does not contain: $1"
}

expect_curl() {
    grep -q -F -- "$1" "$CASE/mirror/curl.log" 2>/dev/null \
        || note_fail "the installer did not request: $1"
}

expect_no_curl() {
    [ -s "$CASE/mirror/curl.log" ] && note_fail "unexpected download attempt: $(head -n 1 "$CASE/mirror/curl.log")"
    return 0
}

expect_binary() {  # $1 = path
    if [ ! -x "$1" ]; then
        note_fail "expected an executable at $1"
        return 0
    fi
    got=$("$1" --version 2>/dev/null)
    [ "$got" = "muxito $VERSION" ] || note_fail "$1 --version printed '$got'"
}

expect_same_file() {  # $1 = expected copy  $2 = path
    if ! cmp -s "$1" "$2"; then
        note_fail "$2 changed although the installation should have failed"
    fi
}

case_end() {
    if [ -n "$(ls -A "$CASE/tmp" 2>/dev/null)" ]; then
        note_fail "temporary files left behind: $(ls -A "$CASE/tmp" | tr '\n' ' ')"
    fi
    if [ "$CASE_OK" -eq 1 ]; then
        PASS=$((PASS + 1))
        printf 'ok   %s\n' "$CASE_NAME"
    else
        FAIL=$((FAIL + 1))
        printf 'FAIL %s (artefacts in %s)\n' "$CASE_NAME" "$CASE"
    fi
}

# --- --help ---------------------------------------------------------------

new_case help
run_installer --help
expect_rc 0
expect_out "Usage:"
expect_out "--version"
expect_out "--no-gpu"
expect_out "--dir"
expect_no_curl
case_end

# --- unknown option -------------------------------------------------------

new_case unknown-option
run_installer --definitely-not-an-option
expect_rc 2
expect_err "unknown option: --definitely-not-an-option"
expect_no_curl
case_end

# --- empty --version value ------------------------------------------------

new_case empty-version-flag
run_installer --version=
expect_rc 2
expect_err "--version requires a non-empty value"
expect_no_curl
case_end

# --- a version tag with characters outside the accepted set ---------------

new_case invalid-version
run_installer --version '../v0.3.0'
expect_rc 1
expect_err "invalid version"
expect_no_curl
case_end

# --- the documented pipe: sh -s -- <options> ------------------------------

new_case piped-through-sh-s
# shellcheck disable=SC2086
env -i \
    HOME="$CASE/home" \
    TMPDIR="$CASE/tmp" \
    PATH="$RUNTIME_PATH" \
    MUXITO_TEST_MIRROR="$CASE/mirror" \
    MUXITO_TEST_OS="$OS_VAL" \
    MUXITO_TEST_ARCH="$ARCH_VAL" \
    sh -s -- --version "$TAG" --dir "$CASE/piped" < "$INSTALLER" > "$OUT" 2> "$ERR"
RC=$?
expect_rc 0
expect_out "Release: $TAG"
expect_binary "$CASE/piped/muxito"
case_end

# --- latest release into the default directory ---------------------------

new_case latest-default-dir
run_installer
expect_rc 0
expect_out "muxito installer"
expect_out "Platform: Linux x86_64"
expect_out "Release: $TAG"
expect_out "Downloading release archive..."
expect_out "Verifying checksum... OK"
expect_out "Installing... OK"
expect_out "muxito $VERSION installed successfully."
expect_out "is not in your PATH"
expect_curl "releases/download/$TAG/muxito-$TAG-linux-x86_64.tar.gz"
expect_curl "releases/download/$TAG/muxito-$TAG-linux-x86_64.tar.gz.sha256"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

# --- version pinned, with and without the leading "v" --------------------

new_case version-pinned
run_installer --version "$VERSION"
expect_rc 0
expect_out "Release: $TAG"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

new_case version-pinned-with-v
run_installer "--version=$TAG" --dir "$CASE/place"
expect_rc 0
expect_binary "$CASE/place/muxito"
case_end

# --- no-GPU build ---------------------------------------------------------

new_case no-gpu
run_installer --no-gpu
expect_rc 0
expect_out "Variant: no-GPU build"
expect_curl "muxito-$TAG-linux-x86_64-nogpu.tar.gz"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

# --- custom installation directory ---------------------------------------

new_case custom-dir
run_installer --dir "$CASE/custom/bin"
expect_rc 0
expect_binary "$CASE/custom/bin/muxito"
[ -e "$CASE/home/.local/bin/muxito" ] && note_fail "the default directory was used although --dir was given"
case_end

# --- installation directory already on PATH ------------------------------

new_case dir-on-path
mkdir -p "$CASE/home/.local/bin"
RUNTIME_PATH="$CASE/home/.local/bin:$CASE/bin:$ORIG_PATH"
run_installer
expect_rc 0
expect_out "Run: muxito"
expect_no_out "is not in your PATH"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

# --- updating an existing installation -----------------------------------

new_case update-existing
run_installer
expect_rc 0
target="$CASE/home/.local/bin/muxito"
cp "$MARKED_BINARY" "$target"
chmod 755 "$target"
run_installer
expect_rc 0
expect_out "installed successfully"
if cmp -s "$MARKED_BINARY" "$target"; then
    note_fail "the existing binary was not replaced"
fi
expect_binary "$target"
case_end

# --- updating an existing macOS (Mach-O) installation -----------------------

new_case update-existing-macho
run_installer
expect_rc 0
target="$CASE/home/.local/bin/muxito"
# A macOS build is a Mach-O file (64-bit little-endian magic cf fa ed fe), not
# an ELF file: an existing one that mentions muxito must be replaced too.
printf '\317\372\355\376\0\0\0\0' > "$target"
printf 'muxito placeholder' >> "$target"
chmod 755 "$target"
macho_before="$CASE/macho-before"
cp "$target" "$macho_before"
run_installer
expect_rc 0
expect_out "installed successfully"
if cmp -s "$macho_before" "$target"; then
    note_fail "the existing Mach-O binary was not replaced"
fi
expect_binary "$target"
case_end

# --- helpers for the failure cases -------------------------------------------

# make_restricted_path DIR: symlinks to every system executable except tmux
# and ssh, so "missing runtime dependencies" can be simulated.
make_restricted_path() {
    rdir=$1
    extra_skip=${2:-no-such-tool}
    mkdir -p "$rdir"
    for d in /usr/bin /bin /usr/local/bin; do
        [ -d "$d" ] || continue
        for f in "$d"/*; do
            b=${f##*/}
            case "$b" in
                tmux|ssh|curl|uname) continue ;;
            esac
            case "$b" in
                $extra_skip) continue ;;
            esac
            [ -e "$rdir/$b" ] || ln -s "$f" "$rdir/$b" 2>/dev/null || true
        done
    done
}

# make_simple_archive MIRROR TAG PLATFORM MEMBER_FILE CONTENT
# Builds an archive for TAG with a single file MEMBER_FILE inside the usual
# top-level directory, plus its checksum file.
make_simple_archive() {
    mdir=$1
    tag=$2
    platform=$3
    member=$4
    content=$5
    top="muxito-${tag}-${platform}"
    stage="$WORK/simple-$tag"
    rm -rf "$stage"
    mkdir -p "$stage/$top"
    printf '%s' "$content" > "$stage/$top/$member"
    mkdir -p "$mdir/downloads/$tag"
    tar -C "$stage" -czf "$mdir/downloads/$tag/$top.tar.gz" "$top"
    write_sha_file "$mdir/downloads/$tag/$top.tar.gz"
}

# --- checksum mismatch (published hash does not match) --------------------

new_case bad-checksum
run_installer
expect_rc 0
target="$CASE/home/.local/bin/muxito"
cp "$target" "$CASE/before"
sha="$CASE/mirror/downloads/$TAG/muxito-$TAG-linux-x86_64.tar.gz.sha256"
first=$(cut -c1 "$sha")
case "$first" in
    0) new=1 ;;
    *) new=0 ;;
esac
printf '%s%s\n' "$new" "$(cut -c2- "$sha")" > "$sha"
run_installer
expect_rc 1
expect_err "checksum mismatch"
expect_same_file "$CASE/before" "$target"
case_end

# --- corrupted download (archive does not match the published hash) ------

new_case corrupt-download
run_installer
expect_rc 0
target="$CASE/home/.local/bin/muxito"
cp "$target" "$CASE/before"
printf 'trailing garbage' >> "$CASE/mirror/downloads/$TAG/muxito-$TAG-linux-x86_64.tar.gz"
run_installer
expect_rc 1
expect_err "checksum mismatch"
expect_same_file "$CASE/before" "$target"
case_end

# --- download failures keep the existing installation --------------------

new_case archive-missing
run_installer
expect_rc 0
target="$CASE/home/.local/bin/muxito"
cp "$target" "$CASE/before"
rm -f "$CASE/mirror/downloads/$TAG/muxito-$TAG-linux-x86_64.tar.gz"
run_installer
expect_rc 1
expect_err "download failed"
expect_same_file "$CASE/before" "$target"
case_end

new_case checksum-missing
rm -f "$CASE/mirror/downloads/$TAG/muxito-$TAG-linux-x86_64.tar.gz.sha256"
run_installer
expect_rc 1
expect_err "download failed"
[ -e "$CASE/home/.local/bin/muxito" ] && note_fail "a binary was installed although the checksum was unavailable"
case_end

# --- unsupported platform -------------------------------------------------

new_case unsupported-arch
ARCH_VAL="aarch64"
run_installer
expect_rc 1
expect_err "unsupported architecture: aarch64"
expect_no_curl
case_end

new_case unsupported-os-windows-shell
OS_VAL="MINGW64_NT-10.0"
run_installer
expect_rc 1
expect_err "unsupported operating system: MINGW64_NT-10.0"
expect_err "install.ps1"
expect_no_curl
case_end

# --- macOS detection and archives ------------------------------------------ 

new_case macos-arm64
OS_VAL="Darwin"
ARCH_VAL="arm64"
run_installer
expect_rc 0
expect_out "Platform: macOS arm64"
expect_out "Release: $TAG"
expect_curl "releases/download/$TAG/muxito-$TAG-macos-arm64.tar.gz"
expect_curl "releases/download/$TAG/muxito-$TAG-macos-arm64.tar.gz.sha256"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

new_case macos-x86_64
OS_VAL="Darwin"
ARCH_VAL="x86_64"
run_installer
expect_rc 0
expect_out "Platform: macOS x86_64"
expect_curl "releases/download/$TAG/muxito-$TAG-macos-x86_64.tar.gz"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

new_case macos-no-gpu-note
OS_VAL="Darwin"
ARCH_VAL="arm64"
run_installer --no-gpu
expect_rc 0
expect_out "no local GPU monitoring"
expect_curl "releases/download/$TAG/muxito-$TAG-macos-arm64.tar.gz"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

new_case macos-unsupported-arch
OS_VAL="Darwin"
ARCH_VAL="ppc64"
run_installer
expect_rc 1
expect_err "unsupported architecture: ppc64"
expect_no_curl
case_end

new_case unsupported-os-other
OS_VAL="FreeBSD"
run_installer
expect_rc 1
expect_err "unsupported operating system: FreeBSD"
expect_no_curl
case_end

# --- missing runtime dependencies (warned, installation still works) -----

new_case missing-runtime-deps
make_restricted_path "$CASE/restricted"
cp "$FAKE_CURL" "$CASE/restricted/curl"
cp "$FAKE_UNAME" "$CASE/restricted/uname"
chmod +x "$CASE/restricted/curl" "$CASE/restricted/uname"
RUNTIME_PATH="$CASE/bin:$CASE/restricted"
run_installer
expect_rc 0
expect_out "tmux was not found"
expect_out "ssh was not found"
expect_out "apt-get install tmux"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

# --- refuse to overwrite something that is not muxito --------------------

new_case unrelated-existing-file
mkdir -p "$CASE/home/.local/bin"
printf '#!/bin/sh\necho "some other tool"\n' > "$CASE/home/.local/bin/muxito"
chmod 755 "$CASE/home/.local/bin/muxito"
cp "$CASE/home/.local/bin/muxito" "$CASE/before"
run_installer
expect_rc 1
expect_err "refusing to replace it"
expect_same_file "$CASE/before" "$CASE/home/.local/bin/muxito"
case_end

# --- unsafe archive (path traversal) -------------------------------------

new_case unsafe-archive
top="muxito-v9.9.9-linux-x86_64"
stage="$WORK/evil"
rm -rf "$stage"
mkdir -p "$stage/$top"
printf 'x' > "$stage/$top/muxito"
printf 'x' > "$stage/$top/escape"
mkdir -p "$CASE/mirror/downloads/v9.9.9"
archive="$CASE/mirror/downloads/v9.9.9/$top.tar.gz"
# An archive with the binary plus one member whose name climbs out of the
# extraction directory (`../`). GNU tar needs -P to store a `../` member name
# (its --transform is not portable), and other tars may sanitise it away; when
# the local tar cannot store such a name the case is reported as skipped
# instead of silently testing nothing.
tar -C "$stage/$top" -cf "$CASE/evil.tar" muxito 2>/dev/null
tar -C "$stage/$top" -rf "$CASE/evil.tar" -P "../$top/escape" 2>/dev/null
if ! tar -tf "$CASE/evil.tar" 2>/dev/null | grep -q '\.\./'; then
    printf 'skip %s (this tar will not store a ../ member name)\n' "$CASE_NAME"
else
    gzip -c "$CASE/evil.tar" > "$archive"
    (cd "$CASE/mirror/downloads/v9.9.9" && write_sha_file "$top.tar.gz")
    run_installer --version v9.9.9 --dir "$CASE/out"
    expect_rc 1
    expect_err "refusing to extract"
    [ -e "$CASE/out/muxito" ] && note_fail "a binary was installed from an unsafe archive"
    [ -e "$CASE/escape" ] && note_fail "an archive entry escaped the extraction directory"
    case_end
fi
rm -f "$CASE/evil.tar"

# --- archive without the muxito binary -----------------------------------

new_case archive-without-binary
make_simple_archive "$CASE/mirror" v9.9.8 linux-x86_64 LICENSE "MIT"
run_installer --version v9.9.8 --dir "$CASE/out"
expect_rc 1
expect_err "does not contain"
[ -e "$CASE/out/muxito" ] && note_fail "a binary was installed from an incomplete archive"
case_end

# --- binary that needs a newer glibc -------------------------------------

# The installer compares the glibc a binary needs with the glibc of the machine
# it runs on (`getconf GNU_LIBC_VERSION` or `ldd --version`), neither of which
# exists on macOS, so this case only runs on a glibc host.
host_os=$(uname -s 2>/dev/null || printf 'unknown')
if [ "$host_os" != "Linux" ]; then
    printf 'skip glibc-too-new (no glibc on this host: %s)\n' "$host_os"
else
    new_case glibc-too-new
    make_simple_archive "$CASE/mirror" v9.9.7 linux-x86_64 muxito "GLIBC_2.34 GLIBC_2.99
"
    run_installer --version v9.9.7 --dir "$CASE/out"
    expect_rc 1
    expect_err "needs glibc 2.99"
    [ -e "$CASE/out/muxito" ] && note_fail "a binary was installed although it needs a newer glibc"
    case_end
fi

# --- latest release without the GitHub API (redirect fallback) ----------

new_case latest-without-api
rm -f "$CASE/mirror/latest.json"
run_installer
expect_rc 0
expect_curl "releases/latest"
expect_binary "$CASE/home/.local/bin/muxito"
case_end

# --- no release available -------------------------------------------------

new_case no-release-available
rm -f "$CASE/mirror/latest.json" "$CASE/mirror/latest_tag"
run_installer
expect_rc 1
expect_err "could not determine the latest release"
case_end

# --- environment variables as option defaults ----------------------------

new_case environment-variables
ENV_EXTRA="MUXITO_VERSION=$TAG MUXITO_NO_GPU=1 MUXITO_INSTALL_DIR=$CASE/envdir"
run_installer
expect_rc 0
expect_out "no-GPU build"
expect_binary "$CASE/envdir/muxito"
case_end

# --- checksum tool fallback (shasum when sha256sum is unavailable) --------

new_case shasum-fallback
make_restricted_path "$CASE/restricted" sha256sum
if [ ! -x "$CASE/restricted/shasum" ]; then
    printf 'skip %s (shasum is not installed on this machine)\n' "$CASE_NAME"
else
    cp "$FAKE_CURL" "$CASE/restricted/curl"
    cp "$FAKE_UNAME" "$CASE/restricted/uname"
    chmod +x "$CASE/restricted/curl" "$CASE/restricted/uname"
    RUNTIME_PATH="$CASE/bin:$CASE/restricted"
    run_installer
    expect_rc 0
    expect_out "Verifying checksum... OK"
    expect_binary "$CASE/home/.local/bin/muxito"
    case_end
fi

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ] || exit 1
exit 0
