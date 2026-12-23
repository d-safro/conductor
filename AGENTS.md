# Conductor: notes for coding agents

Conductor is a self-hosted music server in Rust (axum, tokio, sqlx/SQLite): the Subsonic/OpenSubsonic API, plus
`encore.*` extensions for the Encore apps (d-safro/encore, encore-desktop, encore-web, sharing d-safro/encore-core).
Read README.md, then docs/FEATURES.md, docs/CONFIG.md, docs/STABILITY.md and docs/api/README.md as needed.

## Hard rules
- **Never run `cargo fmt`.** Formatting is by hand; match the code around you.
- **The API only grows.** Fields and calls may be added, never dropped or changed (docs/STABILITY.md). When an answer
  changes shape on purpose: `CONDUCTOR_BLESS=1 cargo test --test api`, review `git diff docs/api/shapes` (additions
  only), describe the new fields in `tools/api_docs.py`, run it, and `python3 tools/api_docs.py --check`.
- **Never edit a migration that was released.** Add `migrations/00NN_<name>.sql`; the database checksums them.
- Settings live in three places that change together: `src/config.rs`, `docs/CONFIG.md`, `config.example.toml`.
  Every setting also works as a `CONDUCTOR_*` environment variable; secrets belong in `secrets.toml`.
- Anything that downloads respects the kill switch (`downloads_require_vpn`) and `proxy`.
- Old `MAESTRO_*` names keep working (the project was called Maestro).
- Never run a development server on 4533/4535 or against a real library without `CONDUCTOR_READ_ONLY=1`.

## Layout
`src/api/` handlers (routes in `mod.rs`) · `src/catalog/` songs you don't have: sources, downloads, instant play,
torrents, requests, trial songs · `src/import/` Transpose (exports and playlist links) · `src/prelude/` setup
wizard · `src/tags/` fixing a song's details · `src/search.rs`, `library.rs`, `transcode.rs`, `loudness.rs`,
`mixes.rs`, `jam.rs`, `live.rs` (events), `admin.rs` (Podium's own API, not promised stable) · `web/` single-file
pages (Podium, Recital, Jam, Chorus, share, setup); `src/page.rs` gives each page a CSP with its own script's hash ·
`helpers/` Python containers (Metronome, Pitch, DJ voice) · `tests/` integration tests (`api.rs` is the contract).

## Checks (what CI runs)
```bash
cargo clippy --all-targets -- -D warnings
cargo test                         # needs ffmpeg on PATH
python3 tools/api_docs.py --check
```

## A development server
```bash
CONDUCTOR_DATA_DIR=/tmp/cdev/data CONDUCTOR_MUSIC=/tmp/cdev/music CONDUCTOR_LISTEN=127.0.0.1:4633 \
CONDUCTOR_JAM_LISTEN=127.0.0.1:4635 CONDUCTOR_ADMIN_USER=dev CONDUCTOR_ADMIN_PASSWORD=devpass cargo run
```

## Releases
Bump `Cargo.toml`, add a `CHANGELOG.md` section and `docs/release-notes/vX.Y.Z.md`, merge, push tag `vX.Y.Z`:
`release.yml` builds binaries, packages, the `ghcr.io/d-safro/conductor` image and a draft release.

## Writing
Plain language for users ("songs you don't have", "a song's details"). Commit subjects describe what a person sees.
PR bodies: What this does / Checked / Not checked. Commit as `d-safro <330074961+d-safro@users.noreply.github.com>`.
