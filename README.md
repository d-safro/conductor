<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/conductor-lockup-dark.svg">
    <img alt="Conductor" src="assets/brand/conductor-lockup-light.svg" width="440">
  </picture>
</p>

<p align="center">
  <a href="../../releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/d-safro/conductor?label=release"></a>
  <a href="../../actions/workflows/ci.yml"><img alt="CI" src="https://github.com/d-safro/conductor/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="Linux, Windows and Docker" src="https://img.shields.io/badge/runs%20on-Linux%20%7C%20Windows%20%7C%20Docker-555">
  <img alt="AGPL-3.0" src="https://img.shields.io/badge/licence-AGPL--3.0-blue">
</p>

<p align="center">
  <b>A self-hosted music server</b> for <a href="https://github.com/d-safro/encore">Encore</a> and any app that speaks
  <b>Subsonic / OpenSubsonic</b>.<br>One Rust program for Linux (x86-64 and ARM64) and Windows: your library, mixes, lyrics, a web player, and downloads if you want them.
</p>

> Stable since 1.0 (November 2026): your data, settings, backups and the API keep working across every 1.x release
> ([STABILITY.md](docs/STABILITY.md)). Conductor was called Maestro before: `MAESTRO_*` settings still work, and an
> older install's data is moved to the new names when it starts.

## Highlights

- **Your library, safely:** fast scans that skip unchanged files, ids that survive rescans, and a guard that won't wipe anything when a USB drive drops.
- **Plays everywhere:**
  - the Subsonic / OpenSubsonic API for any app (tried with Encore, Tempus, Ultrasonic and Feishin), music folders
    and whole-album downloads included;
  - **Recital**, a small built-in web player;
  - Encore's extras for phone, desktop and watch.
- **Gets music you don't have, if you want it** (everything else works without it):
  - Prelude sets the downloader up as one Docker container, optionally inside a VPN;
  - search shows what you don't have, and hearting fetches it from Soulseek through slskd (**Stagehand**);
  - or from YouTube Music (yt-dlp) and TIDAL (tiddl, with your own TIDAL account), in the order you choose, each
    usable without the others;
  - a song it couldn't find is yours to settle: search Soulseek your own way and pick a file, say which song in
    your library it is, or send a file of your own;
  - songs you only try out come and go as **Auditions**;
  - Lidarr's wanted albums too.
- **Made for you, no AI needed:** a daily mix from what you play; Discover Weekly, Release Radar, Daily Mixes and the
  Daylist (**Repertoire**); concerts near you (**Marquee**); your year in review (**Curtain Call**).
- **Fix what's wrong with a song's details:** title, artist, album and the rest, changed from Encore or Podium and
  written into the file. Conductor lists the songs that look wrong ("Artist - Title" as the title, "(Official
  Video)", garbled letters, no artist), suggests the fix (its own rules, Deezer, MusicBrainz, the file's name), and
  every change can be undone.
- **Sound levelling:** songs play at the same loudness in every app that does ReplayGain, also the ones whose files
  don't say how loud they are: Conductor measures those itself, quietly in the background.
- **Converts as apps ask** (any format, any bitrate) with ffmpeg, keeping the result for the next time and never
  letting conversions swamp the computer.
- **Brings your history with you** (**Transpose**): Spotify, Apple Music / iTunes, YouTube Music, Last.fm, ListenBrainz and playlist files, matched to your library and undoable.
  Or paste a playlist's or album's link from Spotify, Apple Music, Deezer or TIDAL: it becomes a playlist here, the songs you don't have are fetched, and the same link updates it later.
- **Optional AI, all local:** lyrics translation (**Libretto**), a DJ between songs (**Interlude**), song ID (**Pitch**).
- **Easy to set up:** **Prelude** asks a few questions and tests each answer. It can set up everything around Conductor for
  you, in one Docker folder started together: the downloader (inside a VPN with a kill switch, if you like), Lidarr,
  AudioMuse-AI, Pitch, Metronome, and, only if you choose AI, Ollama and Interlude's voice.
- **Safe to run for years:** a backup every day (database, its key and your settings, in one zip) and `conductor restore` to bring one back.
- **A library for each person, one set of files:** everyone signs in with their own account and has their own
  hearts, playlists, plays and mixes. An account can also have its own library: only the songs that person added,
  out of everything on the server. Nothing is copied.
- **Share and manage:** share links anyone can play without an account; users managed from any Subsonic app or
  **Podium**, which also changes every setting.

Everything, in detail: [docs/FEATURES.md](docs/FEATURES.md). Installing, connecting apps, upgrading and troubleshooting: [docs/GUIDE.md](docs/GUIDE.md). Every setting: [docs/CONFIG.md](docs/CONFIG.md). What changed: [CHANGELOG.md](CHANGELOG.md); what stays the same from 1.0: [docs/STABILITY.md](docs/STABILITY.md).

## Get it

Download it from the [latest release](../../releases/latest): a package for Debian / Ubuntu (`.deb`), Fedora /
openSUSE (`.rpm`) or Arch, the program on its own (Linux x86-64 and ARM64, Windows), or use the Docker image, or build
it (below). Then run **`conductor setup`**; Prelude walks you through the rest. With a package, Conductor runs as a
system service as its own user:

```bash
sudo -u conductor conductor --config /var/lib/conductor/config.toml setup
sudo systemctl enable --now conductor
```

```bash
docker run -d --name conductor -p 4533:4533 -e TZ=Europe/London -v conductor-data:/data -v /path/to/music:/music:ro ghcr.io/d-safro/conductor
```

(`TZ` is your own time zone: without it the Daylist, the mixes and your stats go by UTC. With Docker, the first admin
is made in a browser with the one-time link `docker exec conductor conductor setup link` shows.) Coming from Navidrome? Prelude offers to
bring everything over, keeping your songs' ids so your apps carry on where they were.

## The parts, by name

| Name | What it is |
|---|---|
| Prelude | the setup wizard (`conductor setup`) |
| Podium | the admin page (`/admin`) |
| Recital | the web player (`/`) |
| Transpose | bringing your music in from other services |
| Stagehand | downloads, hand-picked files and better copies |
| Audition | songs on trial |
| Pitch | song ID ("What's playing?") |
| Metronome | Automix analysis (where songs start, end and fade) |
| Interlude | the DJ between songs |
| Libretto | lyrics translation |
| Ensemble | Jam (friends add to your queue, and listen along on their own devices) |
| Chorus | collaborative playlists |
| Repertoire | your mixes (Discover Weekly, Release Radar, Daily Mixes, Daylist) |
| Marquee | concerts near you |
| Curtain Call | year (and month) in review |

API method names, settings and `encore.*` extension names stay as they were, for the apps that use them.

## Run it

Needs **ffmpeg** on the PATH for transcoding (playing files as they are works without it).

```bash
cargo build --release
./target/release/conductor setup      # Prelude: asks for everything, checks it, writes the settings
./target/release/conductor            # serves (the first time in a terminal, Prelude runs first by itself)
```

**Prelude** (`conductor setup`, or `conductor prelude`) walks through the music folders, the data folder and port,
the first admin, downloads (optional: the downloader set up for you as one Docker container, or your own slskd),
**a VPN for downloads**, the other services (each one set up for you in Docker, one you already run, or none), bringing your history in
(Navidrome, music-lookup, Transpose) and running it as a service (systemd, the Windows service, or Docker). Run it
again to change one part (`conductor setup vpn`); `--yes` with flags answers everything for scripts
(`conductor setup --help`). Keys and passwords go to `secrets.toml` (mode 600) beside `config.toml`.
Before anyone has an account, `/setup` in a browser makes the first admin: only from the server itself (not with Docker), or with the
one-time link `conductor setup link` shows (and Conductor prints when it starts in a terminal; never in its logs).

**Downloads through a VPN** (Prelude's VPN step): slskd already behind one (checked: the address downloads use
differs from this computer's); or set one up (Linux with Docker: gluetun with slskd inside, from a WireGuard .conf
of any provider or a provider's key, with the forwarded port kept on slskd's listen port); or a SOCKS5/HTTP proxy for
Conductor's own download traffic (on Windows, a VPN app with split tunnelling works too); or none. With
`downloads_require_vpn` (the kill switch) downloads wait whenever the VPN check fails, never using the open
connection; Podium and `/health` show the VPN's state and exit country (never the address).

By hand instead: `cp config.example.toml config.toml`, set your music folder, then
`CONDUCTOR_PASSWORD='…' conductor --config config.toml user add me --admin` and `conductor --config config.toml`.

Or with the environment only: `CONDUCTOR_MUSIC=/path/to/music CONDUCTOR_ADMIN_USER=me CONDUCTOR_ADMIN_PASSWORD=… conductor`.
Without `listen` it answers on this computer only: for your phone and other devices, set `listen = "0.0.0.0:4533"` (or
`CONDUCTOR_LISTEN=0.0.0.0:4533`).

Other commands: `scan [--full]`, `user passwd NAME`, `apikey NAME [LABEL]` (prints a new API key),
`backup [FILE]`, `restore FILE [--force]`, `setup link` (the one-time link for making the first admin) and `health`
(exits 0 when the server answers; Docker's health check). `conductor --help` lists them all.

**Backups:** every day Conductor saves one zip in `<data>/backups` (the newest 7 kept; `backup_keep`, `backup_dir`)
with a consistent copy of the database, `secret.key` (the saved passwords need it), your settings and the playlist
pictures. `conductor backup` makes one now. To bring one back, stop Conductor and run `conductor restore FILE`
(with `--force` over an existing library, which is moved aside, never deleted). The zip holds secrets: keep it
private.

**Moving over from Navidrome:** stop Navidrome, copy its data folder, then
`conductor import-navidrome /copy/navidrome.db --artwork /copy/artwork`. Songs, albums and artists keep
Navidrome's ids (so apps that remember ids keep working), and plays, ratings, stars, play history, playlists (with
their pictures and smart rules), play queues and radio stations come along. Users come over by name, each with
their password, from Navidrome's encrypted copy (`--nd-key` if Navidrome had its own key). It runs only on
a server with no plays, hearts or playlists yet; to run it again, add `--replace`, which replaces all of them (what
it brought over and everything since) with Navidrome's (`conductor setup import` asks first, and with `--yes`
leaves them).
Then `conductor import-music-lookup <music-lookup DATA folder> [<its state folder with podcasts.json>]` adds
music-lookup's listening log, Encore's sync values and the podcasts (plays already brought over from Navidrome
aren't counted twice).

Docker and Windows details: see `deploy/README.md`.

## Develop

```bash
cargo test          # unit tests + an end-to-end test that makes a tiny music folder with ffmpeg
cargo clippy --all-targets
```

CI (`.github/workflows/ci.yml`) runs both on Linux and Windows, checks every call's answer against the recorded API
contract (`docs/api/`), installs the Windows service, installs and removes the Linux packages on Debian, Fedora and
Arch, and checks the dependencies against the RustSec advisories.

> Scratch runs against a real music folder: set `CONDUCTOR_READ_ONLY=1`, or downloads, trial songs and covers write into it.
