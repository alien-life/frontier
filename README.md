# [UNREDACTED]
## The Frontier (Destiny 1 Private Server Stack)

An independent, event-driven Rust game server, QUIC gateway, and cross-platform launcher built for self-hosted singleplayer preservation and custom gameplay.

> **What is and isn't here.** Original server, gateway and launcher source code, plus the data the server needs to run: numeric tables, ids and layouts derived from the game's files, recorded world-state captures, and client patch definitions. There are no game binaries, disc images, firmware, art, audio, video or string tables. Item, place and character names appear where the server refers to them (loot tables, quest rules, test fixtures, comments). The launcher carries the public Xbox 360 retail XEX key that every Xbox 360 emulator ships; nothing here is specific to a console or an account. You must supply your own legally owned Xbox 360 disc image (`.iso`).
>
> This project is not affiliated with or endorsed by Bungie, Activision, Microsoft or Sony.
>

### Support
Join the discord for support :) -- https://discord.gg/maFsFAfqnY

## Quickstart (Singleplayer)

**You need:** Docker, installed and running ([Docker Desktop](https://www.docker.com/get-started/) on Windows; Docker Engine with the Compose plugin on Linux), and your own Xbox 360 `.iso`. No Rust, C++, source checkout or separate emulator download.

### 1. Run the launcher
Download the **Frontier Launcher** for your system from the [latest release](https://github.com/alien-life/frontier/releases/latest) and run it:
- **Windows:** `frontier-launcher-windows-x64.exe`
- **Linux:** `frontier-launcher-linux-x64` (`chmod +x` it first)

Windows may warn that the app is unrecognised, because the launcher is not code-signed: choose **More info**, then **Run anyway**. You can check the download against `SHA256SUMS.txt` in the same release.

The launcher starts the game server by itself: the first start downloads it into Docker (about 300 MB), later starts take a few seconds. If Docker is missing, not running, or a port is taken, the launcher says so and what to do. When you close the launcher, the server it started stops too; your characters are kept (Docker volume `frontier_frontier_data`).

### 2. Drop your disc & play
1. Drag your Xbox 360 `.iso` into **Frontier Launcher** once (it automatically sends the 8 KB header manifest to your local server — your 8.7 GB `.iso` is never copied or uploaded).
2. Pick a Gamertag and click **Play**.

The local server has a status page at **http://localhost:8360**.

### From a source checkout
`play.bat` (Windows) or `./play.sh` (Linux) start the same stack and open the launcher: they download the released server image and the launcher (checked against the release's `SHA256SUMS.txt`). Set `FRONTIER_BUILD=1` to build the server image from your checkout instead (several minutes the first time); that also happens by itself when the released image cannot be downloaded.

### Local only

The stack is built for one machine. Every published port is bound to `127.0.0.1`, the local control service signs a ticket for anyone who can reach it, and there are no accounts. Don't expose the ports or run the stack on a public address: hosting for other people needs account handling that this repository doesn't include.

---

## Repository Layout

- **`docker-compose.yml`** — The local stack (the launcher carries this file and starts it); `docker-compose.build.yml` builds its image from source.
- **`play.bat` / `play.ps1` / `play.sh`** — Starter for a source checkout (brings up the stack and opens the Frontier Launcher).
- **`server-rs/`** — 12-crate Rust game server (`frontier-server`). See `server-rs/ARCHITECTURE.md`.
- **`server/`** — Production rule overlays, gameplay layers, and scenario/sandbox layouts.
- **`server-data/`** — Base runtime tables and captures (`scripts/strip_names.py` removed the display names from the tables it lists).
- **`design/`, `research/`, `content/`** — Data the server opens by path: the economy tables, bounty grids, census cells, Crucible slot files and the item table.
- **`launcher/`** — Rust workspace containing `frontier-launcher` (egui desktop launcher with embedded emulator support), `frontier-gateway` (QUIC edge), and `frontier-proto`.
- **`patches/game/`** — Client patch definitions (boot, gameplay, stability, audio, KBM, QOL), applied to the game in memory by the emulator.
- **`docker/`** — `init.sh`, `entrypoint.sh`, `gateway-entrypoint.sh`, `control.py`, and `default_layers.txt`.
- **`docs/GAME_DESIGN.md`** — Gameplay loop and progression design.

## Customizing Layers

Edit `docker/default_layers.txt` or pass comma-separated layers via `FRONTIER_EXTRA_LAYERS` (or raw `RULE.KEY=JSON` overrides via `FRONTIER_EXTRA_SETTINGS`) in `docker-compose.yml`. `docker/default_layers.txt` is part of the image: after editing it, start the stack with `FRONTIER_BUILD=1 ./play.sh`.

## Building the Launcher from Source (Developers)

Players don't need this — GitHub Releases automatically ship all-in-one `frontier-launcher` binaries with the patched emulator embedded. If you want to build your own from source:

```bash
cd launcher
FRONTIER_XENIA_BIN=/path/to/xenia cargo build --release -p frontier-launcher
```

The patched emulator source used by CI lives in [alien-life/xenia-frontier](https://github.com/alien-life/xenia-frontier) (BSD-3-Clause).

## License

The source code in this repository (server, gateway, launcher, scripts) is licensed under the BSD 3-Clause License: see [`LICENSE`](LICENSE). Data derived from the game (tables, captures, names) is included so the server can interoperate with the game and is not covered by that licence.

The launcher downloads embed a build of the Xenia emulator and link other third-party components. Their licences, and where the emulator's source is, are in `THIRD_PARTY_NOTICES.txt`, attached to every release (generated by `launcher/tools/third_party_notices.py`).
