# Release process

How muxito is branched, integrated, validated, tagged, maintained and rolled
back. It describes the process that produced 0.3.0; adapt the names, not the
safety rules.

## Branch model

| Branch | Purpose |
| --- | --- |
| `main` | Stable production code. Only release merges and hotfixes land here; every commit on `main` is a tagged release or a fix for one. |
| `maintenance/0.2.x` | Maintenance of the v0.2.x Linux release line. Independent of `develop`; only critical fixes, never new features. |
| `develop` | Integration branch for the next release. Feature branches merge here after review and green CI. |
| `feature/<topic>` | One topic per branch, branched from `develop` (for example `feature/platform-abstraction`, `feature/macos-support`, `feature/windows-remote`, `feature/cross-platform-installers`). |
| `release/vX.Y.Z` | Release candidate stabilisation, branched from `develop`. Only version bumps, documentation and release-blocking fixes. |
| `hotfix/<topic>` | Production fixes branched from the affected release tag (or `main`); merged back to `main` and `develop`. |

Rules:

- `main` is never used for development. Nothing is committed to `main` that was
  not validated on `develop` and `release/vX.Y.Z` (or is a hotfix).
- Feature branches start from the validated `develop` baseline and stay
  independently reviewable; platform work (macOS, Windows) is never mixed into
  one branch.
- A release tag is immutable: never move, recreate or force-push a tag.
- History is never rewritten (`git push --force`, destructive `reset`). Fix
  mistakes with `git revert` or a corrective release.
- Branches and tags are deleted only by a human, on purpose.

## Integrating a feature branch

1. Rebase or merge `develop` into the feature branch until CI is green.
2. Run the full local gate (below).
3. Review the branch diff; keep commits descriptive and atomic.
4. Merge into `develop` with `--no-ff` so the feature stays a reviewable unit:

   ```bash
   git checkout develop
   git merge --no-ff feature/<topic> -m "Merge branch feature/<topic> into develop"
   ```

## CI requirements

Every pull request and push to `main` runs `.github/workflows/ci.yml`:

- Linux: `cargo fmt --all -- --check`, clippy (`-D warnings`, default and
  `--no-default-features`), `cargo test --locked` (default and no-default
  features) against isolated tmux servers and a fake `ssh`, the installer tests
  (`sh tests/install_test.sh`, fake release mirror, no network) and a release
  build.
- macOS (Apple Silicon runner): clippy, tests with and without the `gpu`
  feature, installer tests, release build, and a compile check for
  `x86_64-apple-darwin`.
- Windows runner: clippy, tests, release build, PowerShell parser check of
  `install.ps1` and `tests/install_ps1_test.ps1` (local archive mode, no
  network).

A red CI job blocks the merge. Tests are never disabled to get a green run;
platform-specific tests are gated with `cfg` inside the test code where the
feature does not exist on that platform.

## Local gate before a release candidate

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo test --locked
cargo test --locked --no-default-features
cargo build --locked --release
sh tests/install_test.sh                     # Unix installer
sh tests/release_test.sh                     # version, tag, channel, asset names
cargo check --locked --all-targets --target x86_64-pc-windows-msvc
cargo check --locked --all-targets --target aarch64-apple-darwin
cargo check --locked --all-targets --target x86_64-apple-darwin
```

Cross-`check` proves that the platform code compiles; it does not replace
running the tests on the real operating system. Native runtime validation
comes from the macOS and Windows CI jobs and from manual acceptance runs.

## Release candidate

1. Branch `release/vX.Y.Z` from `develop`.
2. Bump `version` in `Cargo.toml` (and the `muxito` entry in `Cargo.lock`).
3. Move the `Unreleased` section of `CHANGELOG.md` to `## [X.Y.Z] - <date>`.
   The release workflow uses that section as the GitHub release notes.
4. Update version examples in `README.md`, `docs/installation.md`,
   `docs/user-manual.md` and the platform matrix.
5. Run the local gate and fix release-blocking defects only (no new features on
   a release branch).
6. Review security-sensitive changes (SSH transport, installers, archive
   handling) and record the performance numbers that were actually measured.
7. Merge the release branch into `main` with `--no-ff` after review.
8. Tag `main` and let the release workflow publish:

   ```bash
   git checkout main && git merge --no-ff release/vX.Y.Z -m "Release X.Y.Z"
   git tag -a vX.Y.Z -m "muxito X.Y.Z"
   git push origin main
   git push origin vX.Y.Z        # starts .github/workflows/release.yml
   ```

The workflow refuses to build if `Cargo.toml` and the tag disagree. It produces
`muxito-vX.Y.Z-<platform>[-nogpu].tar.gz` (or `.zip` for Windows) for
`linux-x86_64`, `linux-x86_64-nogpu`, `macos-arm64`, `macos-x86_64` and
`windows-x86_64`, each with a `.sha256` file, plus `SHA256SUMS`, and attaches
them to the GitHub Release for the tag. Nothing is pushed to crates.io.

After the release, merge `main` back into `develop` so the version bump and
release notes are not lost.

### Release candidates (pre-release tags)

A release candidate is published from the release branch, before `main` is
touched, so the final release can wait for the manual acceptance tests:

1. Stay on `release/vX.Y.Z` and set `Cargo.toml` and `Cargo.lock` to a SemVer
   pre-release version, for example `0.3.0-rc.1`.
2. Give `CHANGELOG.md` a section `## [X.Y.Z-rc.N] - <date>`: the release
   workflow uses exactly that section as the release notes and fails when it is
   missing (`tests/release_test.sh` checks this too). Record what the automated
   CI runs cover, what is only cross-compiled, and which manual checks are
   still pending.
3. Point the release-specific install examples at the new tag: the pre-release
   blocks in `README.md` and `docs/installation.md` (the tag-pinned
   `install.sh`/`install.ps1` commands), the `--version`/`-Version` examples in
   their option tables and the archive names in the notes.
4. Run the local gate; push the release branch and wait for all six CI jobs.
5. Tag the release branch and push the tag (never move or reuse a candidate
   tag; the next candidate is `-rc.N+1`):

   ```bash
   git tag -a vX.Y.Z-rc.N -m "muxito X.Y.Z-rc.N"
   git push origin vX.Y.Z-rc.N        # starts .github/workflows/release.yml
   ```

6. A tag whose version contains a hyphen is a pre-release: the workflow runs
   `gh release create --prerelease --latest=false` (and
   `gh release edit --prerelease --latest=false` when the release already
   exists), so the newest stable release stays "latest". Both installers ask
   GitHub for `/releases/latest`, which never returns a pre-release, so the
   default installation keeps choosing the stable release. The generated
   release notes start with a pre-release banner that names the explicit
   install commands and uses the installer scripts of the tag itself
   (`raw.githubusercontent.com/<owner>/<repo>/<tag>/install.sh` / `install.ps1`).
7. Installing the candidate requires naming it: `--version vX.Y.Z-rc.N` on
   Linux/macOS, `-Version vX.Y.Z-rc.N` on Windows (with or without the `v`).

After acceptance, finish the release on the same branch: set the version to
`X.Y.Z`, make the changelog section `## [X.Y.Z] - <date>`, re-run the gate,
merge into `main` and tag `vX.Y.Z` as described above.

## Maintaining an older release line

`maintenance/0.2.x` stays at the last v0.2.x-compatible commit. Fixes for it are
cherry-picked from `main` or written directly on the maintenance branch, then
released with a patch tag (`v0.2.1`) that contains only that fix. The changelog
section is created as usual; the release workflow builds the archives for the
older `Cargo.toml` version.

To build or install that line:

```bash
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito && git checkout maintenance/0.2.x
cargo install --path . --locked
```

## Rollback procedures

| Situation | What to do |
| --- | --- |
| Return a checkout to stable Linux code | `git checkout main` (or `maintenance/0.2.x` for the 0.2 line) and rebuild. |
| Build from the maintenance branch | `git checkout maintenance/0.2.x && cargo install --path . --locked`. |
| Install an older published version | Re-run the installer pinned to the tag: `… \| sh -s -- --version v0.2.0` (Unix) or `install.ps1 -Version v0.2.0` (Windows). Old releases stay attached to their GitHub Release. |
| Revert one feature merge | `git revert -m 1 <merge-commit>` on `develop`, then re-run the local gate. The merge stays in history. |
| Roll back a defective release | Never delete the tag or rewrite `main`. Either publish a corrective release with the fix, or `git revert` the release merge on `main` and tag the result as the next patch version. |
| Withdraw a broken binary | Delete or replace the asset on the GitHub Release and announce it in the release notes; the fix ships as `vX.Y.(Z+1)`. |
| Continue v0.2.x after v0.3.0 | Work on `maintenance/0.2.x`; it is not affected by `develop`. |

The installer never removes an existing installation when a download or
checksum check fails, so a failed rollback attempt leaves the previous binary
in place.

## Hotfix procedure

1. `git checkout -b hotfix/<topic> vX.Y.Z` (the affected tag).
2. Make the smallest fix, add a test that fails without it, update the
   changelog under a new patch version.
3. Bump the patch version, run the local gate.
4. Merge into `main`, tag `vX.Y.(Z+1)`, push the tag, and merge `main` back into
   `develop` and the relevant maintenance branch.

## Dependency policy for releases

Direct dependencies stay minimal (`ratatui`, `clap`, `serde_json`, plus
`nvml-wrapper` on Linux and `libc` on macOS). A new dependency needs a
justification in the pull request, a licence compatible with MIT and a note in
the changelog; release branches do not upgrade dependencies.
