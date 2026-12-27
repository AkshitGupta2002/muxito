#!/bin/sh
# Release metadata checks (no network, no build).
#
# .github/workflows/release.yml builds muxito-<tag>-<platform>[...] archives
# for a tag whose version must equal the Cargo.toml version, and publishes a
# tag with a SemVer pre-release suffix (for example v0.3.0-rc.1) as a GitHub
# pre-release that is never marked "latest". install.sh and install.ps1 have to
# request exactly those archive names and must accept pre-release tags when
# they are named explicitly. This script checks those invariants and prints
# the assets the current tag produces.
#
#   sh tests/release_test.sh

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
WORKFLOW="$ROOT/.github/workflows/release.yml"
INSTALL_SH="$ROOT/install.sh"
INSTALL_PS1="$ROOT/install.ps1"
CHANGELOG="$ROOT/CHANGELOG.md"

PASS=0
FAIL=0

ok() {
    PASS=$((PASS + 1))
    printf 'ok   %s\n' "$1"
}

fail() {
    FAIL=$((FAIL + 1))
    printf 'FAIL %s: %s\n' "$1" "$2"
}

check() { # NAME EXPECTED ACTUAL
    if [ "$2" = "$3" ]; then
        ok "$1"
    else
        fail "$1" "expected '$2', got '$3'"
    fi
}

contains() { # NAME FILE LITERAL
    if grep -q -F -- "$3" "$2"; then
        ok "$1"
    else
        fail "$1" "'$3' not found in $(basename -- "$2")"
    fi
}

# --- version in Cargo.toml and Cargo.lock -----------------------------------

cargo_version() {
    sed -n 's/^version = "\([^"]*\)"$/\1/p' "$ROOT/Cargo.toml" | head -n 1
}

lock_version=$(awk '
    /^\[\[package\]\]$/ { muxito = 0; next }
    /^name = "muxito"$/ { muxito = 1; next }
    muxito && /^version = "/ { sub(/^version = "/, ""); sub(/"$/, ""); print; exit }
' "$ROOT/Cargo.lock")

version=$(cargo_version)
if [ -z "$version" ]; then
    printf 'release_test: cannot read the version from Cargo.toml\n' >&2
    exit 1
fi
check "Cargo.toml and Cargo.lock agree on the version" "$version" "$lock_version"
if printf '%s' "$version" | grep -q -E '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'; then
    ok "the version is SemVer ($version)"
else
    fail "the version is SemVer" "'$version' is not major.minor.patch[-prerelease]"
fi

tag="v$version"

# --- tag matches the version (the workflow refuses anything else) ----------

# Mirror of the "Resolve version and check it against the tag" step: the tag
# without its leading "v" must equal the Cargo.toml version.
tag_matches_version() { # TAG -> exit 0 when it matches
    cargo_version | grep -q -x -F -- "${1#v}"
}

if tag_matches_version "$tag"; then
    ok "tag $tag matches the Cargo.toml version"
else
    fail "tag $tag matches the Cargo.toml version" "tag and Cargo.toml disagree"
fi
if tag_matches_version "v9.9.9"; then
    fail "a tag that disagrees with Cargo.toml is rejected" "v9.9.9 was accepted"
else
    ok "a tag that disagrees with Cargo.toml is rejected"
fi

# --- pre-release or stable -------------------------------------------------

# Same rule as the workflow: a SemVer pre-release suffix starts with a hyphen.
release_channel() { # VERSION -> prerelease | stable
    case "$1" in
        *-*) printf 'prerelease' ;;
        *) printf 'stable' ;;
    esac
}

check "v0.3.0-rc.1 is a pre-release" prerelease "$(release_channel 0.3.0-rc.1)"
check "v0.3.0-rc.10 is a pre-release" prerelease "$(release_channel 0.3.0-rc.10)"
check "v0.3.0 is a stable release" stable "$(release_channel 0.3.0)"
check "v0.2.0 is a stable release" stable "$(release_channel 0.2.0)"

contains "the workflow classifies pre-release tags by the SemVer suffix" \
    "$WORKFLOW" '*-*)'
contains "the workflow publishes pre-releases with --prerelease --latest=false" \
    "$WORKFLOW" '--prerelease --latest=false'
contains "the workflow marks stable tags as latest" "$WORKFLOW" '--latest=true'
contains "the workflow only publishes for tag pushes" \
    "$WORKFLOW" "if: github.ref_type == 'tag'"

# --- the five archives a tag produces --------------------------------------

contains "the workflow builds linux-x86_64" "$WORKFLOW" 'platform: linux-x86_64'
contains "the workflow builds linux-x86_64-nogpu" "$WORKFLOW" 'platform: linux-x86_64-nogpu'
contains "the workflow builds macos-arm64" "$WORKFLOW" 'platform: macos-arm64'
contains "the workflow builds macos-x86_64" "$WORKFLOW" 'platform: macos-x86_64'
contains "the workflow builds windows-x86_64" "$WORKFLOW" 'platform: windows-x86_64'
contains "the tar archives are named muxito-<tag>-<platform>" \
    "$WORKFLOW" 'NAME="muxito-${VERSION}-${{ matrix.platform }}"'
contains "the zip archive is named muxito-<tag>-windows-x86_64.zip" \
    "$WORKFLOW" '"muxito-$env:VERSION-windows-x86_64"'
contains "install.sh requests muxito-<tag>-<platform><suffix>.tar.gz" \
    "$INSTALL_SH" 'TOP="muxito-${TAG}-${PLATFORM}${SUFFIX}"'
contains "install.ps1 requests muxito-<tag>-windows-x86_64.zip" \
    "$INSTALL_PS1" '$Top = "muxito-$Tag-windows-x86_64"'

# --- installers accept pre-release tags explicitly -------------------------

# install.sh's normalise_tag() is self-contained apart from die(); evaluate it
# on its own to check the accepted tag shapes.
normalise_tag_sh() { # INPUT -> normalised tag, or "rejected"
    sh -c '
        die() { printf "rejected"; exit 0; }
        eval "$(sed -n "/^normalise_tag() {/,/^}/p" "$1")"
        TAG=""
        normalise_tag "$2"
        printf "%s" "$TAG"
    ' sh "$INSTALL_SH" "$1"
}

check "install.sh accepts the pre-release tag $tag" "$tag" "$(normalise_tag_sh "$tag")"
check "install.sh accepts the version without the leading v" "$tag" "$(normalise_tag_sh "$version")"
check "install.sh still accepts a stable tag" "v0.2.0" "$(normalise_tag_sh v0.2.0)"
check "install.sh rejects a path-like version" "rejected" "$(normalise_tag_sh '../v0.3.0')"
check "install.sh rejects an empty version" "rejected" "$(normalise_tag_sh '')"

contains "install.ps1 accepts pre-release tags (same character set)" \
    "$INSTALL_PS1" "'^v[0-9][0-9A-Za-z.+-]*\$'"

# --- release notes for the tag ---------------------------------------------

# The workflow takes the GitHub release notes from the CHANGELOG.md section of
# the tag version and fails when there is none.
notes=$(awk -v ver="${tag#v}" '
    index($0, "## [" ver "]") == 1 { found = 1; next }
    found && index($0, "## [") == 1 { exit }
    found { print }
' "$CHANGELOG")
if [ -n "$notes" ]; then
    ok "CHANGELOG.md has a section for ${tag#v}"
else
    fail "CHANGELOG.md has a section for ${tag#v}" "the release notes would be empty"
fi

printf '\n%s (%s) publishes:\n' "$tag" "$(release_channel "$version")"
for asset in \
    "muxito-$tag-linux-x86_64.tar.gz" \
    "muxito-$tag-linux-x86_64-nogpu.tar.gz" \
    "muxito-$tag-macos-arm64.tar.gz" \
    "muxito-$tag-macos-x86_64.tar.gz" \
    "muxito-$tag-windows-x86_64.zip"
do
    printf '  %s (+ .sha256)\n' "$asset"
done
printf '  SHA256SUMS\n'

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ] || exit 1
exit 0
