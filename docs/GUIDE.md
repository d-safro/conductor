# Running Conductor

How to install it, connect your apps, reach it from elsewhere, keep it safe and up to date, and what to do when
something's off. Every setting is in [CONFIG.md](CONFIG.md); everything it can do is in [FEATURES.md](FEATURES.md).

## Install

**Linux** (x86-64 or ARM64, e.g. a Raspberry Pi 4/5): download `conductor-<version>-linux-<arch>.tar.gz` from the
[latest release](../../../releases/latest), unpack it, and run:

```bash
./conductor setup
```

Install `ffmpeg` too (your distribution's package): Conductor plays files as they are without it, but needs it to
convert formats for apps that ask for smaller files.

**Debian, Ubuntu, Fedora, Arch** (x86-64 or ARM64): the release also has a package for each
(`conductor_<version>_amd64.deb`, `conductor-<version>-1.x86_64.rpm`, `conductor-<version>-1-x86_64.pkg.tar.zst`, and
the same for ARM64). Install it with your package manager, then run `conductor setup`. It also brings a system
service that runs as its own `conductor` user with its data in `/var/lib/conductor` (not started until you set it up:
`sudo -u conductor conductor --config /var/lib/conductor/config.toml setup`, then `sudo systemctl enable --now
conductor`; that user needs to be able to read your music). It recommends ffmpeg.

Removing the package (`apt remove conductor`, `dnf remove conductor`, `pacman -R conductor`) stops the service and
takes the program and the service away, but keeps the `conductor` user and `/var/lib/conductor` (the database, the
settings, the daily backups), so installing it again carries on where it was. If you don't want them any more,
remove them by hand (the data can't be brought back afterwards, except from a backup kept elsewhere):

```sh
sudo userdel conductor            # its group of the same name goes with it
sudo rm -rf /var/lib/conductor
```

**Windows:** download `conductor-<version>-windows-x86_64.zip`, unpack it, and in PowerShell as administrator:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1 -Music "D:\Music"
```

It installs Conductor as a service that starts with Windows (add `-OpenFirewall` so phones on your network can reach
it). Put `ffmpeg.exe` in the same folder. More in [deploy/README.md](../deploy/README.md).

**Docker** (Linux, x86-64 or ARM64):

```bash
docker run -d --name conductor -p 4533:4533 -e TZ=Europe/London \
  -v conductor-data:/data -v /path/to/music:/music \
  ghcr.io/d-safro/conductor
```

With `TZ` set to your own time zone: without it, the Daylist, the mixes and your stats go by UTC.

Then open `http://<server>:4533/setup` from the server itself (or with the one-time link
`docker exec conductor conductor setup link` shows) to make the first admin, or start it with `-e CONDUCTOR_ADMIN_USER=me -e CONDUCTOR_ADMIN_PASSWORD=…`. Any setting can
be given the same way (`CONDUCTOR_<NAME>`, see [CONFIG.md](CONFIG.md)). Add `:ro` to the music folder if Conductor
should never write there (then also `-e CONDUCTOR_READ_ONLY=1`).

## Set it up: Prelude

`conductor setup` asks about each part and checks every answer: your music folders, the address, the first admin,
downloads (optional), a VPN for them, the services around Conductor, how it's reached from outside, bringing your
history in, and running it as a service. Run it again any time to change one part (`conductor setup services`, `conductor setup vpn`, …); the current
answers are the defaults. Keys and passwords go to `secrets.toml`, which only you can read.

The first time, the music step looks at this computer's drives (their label, size, free space, and whether they're
USB) and the music already on them (folders called Music, Musik, Música… near the top of each), and offers them,
the one with the most songs first; or a new music folder on a drive (the one with the most free space, a big data
drive before the system drive), with the downloads beside it on the same drive; or a path you type. On a drive
that can be unplugged it sets up the drive guard (a `.library-id` file in the folder), so while the drive is away
your songs stay in the library. `--music auto` takes what it suggests in a `--yes` run; `--music PATH` is that
folder, as always.

For the services it can set up for you (the downloader, Lidarr, AudioMuse-AI, Pitch, Metronome and, only if you choose
AI, Ollama and Interlude's voice) it writes one Docker folder, `services/` beside your settings. Start or update them
all there with `docker compose up -d --build`.

## Connect your apps

Use the server address (`http://<server>:4533`), your user name and password.

- **Encore** (phone, desktop, watch): everything works, including its extras (Jam, devices, mixes, lyrics…).
- **Symfonium, Tempo, DSub, Substreamer, Amperfy, play:Sub, Feishin, Supersonic** and other Subsonic / OpenSubsonic
  apps: add it as a Subsonic or **OpenSubsonic** server. (In Feishin, choose OpenSubsonic, not Navidrome.)
- **In a browser:** Recital, the built-in player, is at `/`; Podium, the admin page, at `/admin`.
- An app that only knows API keys: make one in Podium › Users, or with `conductor apikey NAME`.

## Accounts for other people

Everyone gets their own account: their own hearts, playlists, play counts, queue and mixes, on the one set of music.
Add people in Podium › Users (or in Encore's settings, or `conductor user add NAME`).

Each account has one of two kinds of library:

- **The shared library:** everything on the server. Your own account has this, and so does every account made
  before 1.11; an upgrade changes nothing for them.
- **Their own library:** it starts empty and lists only what that person adds: a heart, 4 or 5 stars, a playlist of
  theirs, a song they ask for, or "Add to my library". They can still search the whole server and play anything on
  it; nothing is copied, and what they add or take out never changes anyone else's library. Podium › Users offers
  this when you add someone (`conductor user add NAME --own-library`).

Podium › Users switches an account between the two at any time: to its own library keeping everything it sees now,
or keeping only its hearts and playlists; and back to the shared library, which is all there again. A song fetched
only for people with their own library isn't put in the shared one; if they all take it out again, Podium lists it
under "Songs in nobody's library", to delete or to add to the shared library.

## Reach it from elsewhere

The safest way is a private network such as **Tailscale**: install it on the server and your phone, and use the
server's Tailscale address. Nothing is open to the internet.

`conductor setup domain` sets it up for you, one of three ways:

- **Your own domain, with HTTPS**: Caddy, in Prelude's services folder (`caddy.yml`, `caddy/Caddyfile`), gets the
  certificate from Let's Encrypt and sends `https://<domain>` to Conductor and `/jam/…` to the Jam listener (or a
  second name to it). Prelude checks the name points at this computer's public address; behind a router, forward
  ports 80 and 443 to it. It sets `jam_public_url`, and offers `listen = "127.0.0.1:…"` so only Caddy reaches
  Conductor (the first time; run again, the address you have stays the default). (`--domain NAME [--jam-domain NAME] [--domain-email E]` for `--yes` runs.)
- **A Cloudflare Tunnel** (no ports to open): paste the tunnel's token (kept in `tunnel.env`, readable only by you);
  cloudflared runs in the same folder (`tunnel.yml`). In Cloudflare's dashboard, give the tunnel a public hostname
  to `http://127.0.0.1:4533`, and the same name with the path `^/jam/` to `http://127.0.0.1:4535`.
  (`--tunnel-token TOKEN` or `CONDUCTOR_TUNNEL_TOKEN`, `--tunnel-host NAME`.)
- **Tailscale Funnel**: it shows (and, with a yes, runs) `tailscale funnel --bg` for the Jam listener and
  `tailscale serve --bg --https=8443` for the apps, which stay on your tailnet, and sets `jam_public_url` to this
  computer's `https://<machine>.<tailnet>.ts.net` name; Caddy or a tunnel set up before is offered to be taken out.
  (`--funnel`.)

`--no-domain` takes Caddy or the tunnel out again. Start what it wrote with `docker compose up -d` in the folder.

By hand: put Conductor behind a reverse proxy **on the same computer** (so the proxy's `X-Forwarded-For` is trusted
for rate limits). A proxy on another computer isn't trusted, nor is one in front of Conductor in Docker (it arrives
as Docker's gateway): every app and guest then has the proxy's address, and they share one limit on wrong passwords.
Name the proxy's address in `trusted_proxies` to change that (in Docker, the gateway that
`docker network inspect <network>` shows). With Caddy:

```
music.example.com {
    reverse_proxy 127.0.0.1:4533
}
```

and set `listen = "127.0.0.1:4533"` so only the proxy reaches it. Behind a proxy, `/setup` (before there's an admin)
needs the one-time link: `conductor setup link` shows it (Conductor prints it too when it runs in a terminal; it's
never written to the logs).

**Jam guests and share links** use a separate listener (`jam_listen`, 127.0.0.1:4535) that serves nothing but those
pages; that is the only thing to put on the internet for them (e.g. Tailscale Funnel), with its public address in
`jam_public_url`.

## Small machines (a Raspberry Pi)

Conductor itself needs little: about 30-45 MB of memory with a few thousand songs, and a light call answers in
milliseconds even while songs are converted. What a small machine feels is ffmpeg, for apps that ask for another
format or a lower bitrate (often on mobile data): on a Raspberry Pi 4 a converted song starts in about 0.3 s, 1 s
with four being converted at once, 2 s with eight; on a Pi 5, 0.45 s with four and 0.9 s with eight (the
measurements are in [ROADMAP.md](ROADMAP.md), item 6). The defaults are right for a Pi 4 or 5; what to change, if
anything:

- `transcode_slots`: leave it at 0 (half the cores: 2 on a Pi). More doesn't convert faster on 4 slow cores, it only
  slows each song down. On a board with 1-2 cores, 1.
- `transcode_cache_mb`: as much as the disk can spare (1000 is about 250 four-minute songs at 128k). A song from the
  cache starts at once and costs nothing.
- `loudness_threads`: 1. The first pass over songs without ReplayGain tags takes a while (about 10 s a 4-minute song
  on a Pi 4 with its rest; 10,000 songs in a day or so), at the lowest priority, once. 2 finishes it twice as fast on
  a 4-core Pi with nothing else to do.
- `audio_analysis` ("sounds like" from the audio): leave it on. Each song is analysed once, after the levelling pass
  and as gently: a 4-minute song takes about 2.4 s on a Pi 4 core (2.1 s for ffmpeg to decode a minute of it, 0.3 s
  for the numbers), then a rest of half that, so 10,000 songs take about 10 hours, once. On a desktop it's 0.14 s a
  song (0.12 s + 0.03 s). While it works: ffmpeg about 70 MB, Conductor about 12 MB more. The index for finding
  sound-alikes takes about 2 MB for 3,000 songs (60-80 MB at 100,000, built in 0.1 s), and a song's nearest take
  4 ms to work out at 100,000 songs on a desktop, then they're kept. (Measured with a Pi 4 core stood in for by a
  CPU quota of 10%, at which a 4-minute FLAC converts to mp3 in 17 s, a little slower than a Pi 4; held to 4 cores at
  88% in all, a song took 0.24 s.) `loudness_threads` sets how many songs are analysed at once too.
- `scan_threads` (per music folder): 1 for a USB hard disk or an SD card (a spinning disk is slower with more), 2 (the
  default) for an SSD.
- Apps: let them play the original files on Wi-Fi (no conversion at all), and convert only on mobile data.
- 1 GB of memory is enough: everything together (Conductor and eight ffmpegs) stayed under 170 MB.

## Upgrade

1. Make a backup: `conductor backup` (Conductor also makes one every day in `<data>/backups`).
2. Replace the program (or `docker pull ghcr.io/d-safro/conductor` and recreate the container; on Windows, run the new
   zip's `install.ps1`, which keeps your data).
3. Start it. It brings the database up to date by itself; there's nothing else to run.

To go back, restore the backup from before the upgrade with the older version (`conductor restore FILE --force`).
A backup from a newer version is refused by an older one.

## Backups

Every day Conductor saves one zip in `<data>/backups` and keeps the newest 7 (`backup_keep`, `backup_dir`). It holds a
consistent copy of the database, `secret.key` (without it the saved passwords can't be read), your settings, the
playlist pictures and people's pictures; not the music and not the cache. **The zip holds secrets: keep copies somewhere private.**

`conductor backup [FILE]` makes one now. To bring one back, stop Conductor, then `conductor restore FILE` (add
`--force` over an existing library; what was there is moved to `before-restore-<time>/`, never deleted). On another
computer, the restored settings' `data_dir` is set to where the data was restored; check the music folders in them.

## Moving from Navidrome

Prelude offers it (`conductor setup import`), or by hand: stop Navidrome, copy its data folder, then
`conductor import-navidrome /copy/navidrome.db --artwork /copy/artwork`. Songs keep their ids, so apps carry on where
they were; plays, ratings, stars, playlists (with smart rules and pictures), play queues and passwords come along.
It reads the database of Navidrome 0.53 and later (an older one: start a newer Navidrome once on the copy first).

## When something's off

| What you see | What to do |
|---|---|
| Songs show but don't play, "drive not connected" | The music folder is missing or empty (a USB drive unplugged, a sentinel file gone). Conductor keeps everything and waits; plug it back in. |
| "Too many wrong passwords" | 30 wrong tries from apps (10 on the admin page) in 15 minutes from one address. Wait a few minutes. A device that has signed in before has its own count, and one with the password from before a change isn't counted (both until Conductor restarts). If devices elsewhere are refused too, Conductor is behind a proxy it doesn't know: see `trusted_proxies`. |
| A web app (Feishin's web version…) can't connect | Use the server's full address with `http://` or `https://`; Conductor allows web apps on other addresses. |
| Some formats don't play in an app, or no smaller files | Install ffmpeg (or set `ffmpeg` to its path). |
| Downloads stay paused | The VPN check fails and the kill switch is on: Podium › Status shows why. `conductor setup vpn` checks it again. |
| Songs you don't have (⬇) don't show | They need a place to download from (slskd, Lidarr, `youtube_music` or `tidal_downloads`); without one they're off unless `catalog = true`. |
| YouTube Music or TIDAL shows a problem in Podium › Status | The line says which: yt-dlp or tiddl isn't installed (they are in the Docker image; elsewhere `pipx install "yt-dlp[default]"` with deno, and `pipx install tiddl`, or set `ytdlp` / `tiddl` to where they are); TIDAL isn't signed in (`conductor tidal login`, in Docker `docker exec -it conductor conductor tidal login`) or has no API key (`tidal_client_id`, `tidal_client_secret`); or the kill switch holds them (set `proxy` to your VPN's proxy, e.g. gluetun's HTTP proxy). |
| A song you don't have doesn't play at once | Instant play needs `youtube_music = true` (and yt-dlp); Podium › Status says what's in the way. A song YouTube Music doesn't have, or that it takes more than 25 seconds to find, waits for its download as before. Without YouTube Music, set `slskd_incomplete` to slskd's incomplete folder: the song then plays as soon as its Soulseek download begins (how soon is up to the person sharing it). With Prowlarr and qBittorrent set (`prowlarr_url`, `qbittorrent_url`, `qbittorrent_downloads`), a torrent is tried as well; Podium › Status says when one of them doesn't answer or doesn't take the sign-in. A song that's found in no torrent, or whose file isn't in the folder Conductor reads (`qbittorrent_downloads` must be the folder `qbittorrent_save_path` is to qBittorrent), waits as before: the log says which. |
| YouTube Music stops giving songs | YouTube changes often and yt-dlp follows: update it (pull the newest Conductor image, or `pipx upgrade yt-dlp`). When YouTube asks to sign in, give yt-dlp cookies with `ytdlp_args`. |
| Podcasts from your own network won't add | Feeds come only from the internet unless `podcast_local = true`. |

**Logs:** in the terminal it runs in; `journalctl --user -u conductor` (systemd user service); `docker logs conductor`;
`<data>\conductor.log` for the Windows service. More detail: `RUST_LOG=debug`. Passwords and keys are never logged.
