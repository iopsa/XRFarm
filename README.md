<p align="center">
  <img src="docs/logo.png" alt="Xinu Rusty Farm logo" width="120">
</p>

# Xinu Rusty Farm (XRFarm)

**A lightweight Steam trading-card farming bot with a web panel — written in Rust.**

XRFarm logs into your Steam accounts, plays your games for you, and collects the
trading cards that drop. You control everything from a simple web page in your
browser. No Steam client needs to be running, and it uses very little memory
(about 30–70 MB with five bots), so it is happy on a small home server, a VPS, or
a Raspberry Pi.

It is a from-scratch Rust rewrite inspired by
[ArchiSteamFarm](https://github.com/JustArchiNET/ArchiSteamFarm) — backend and
web panel alike. If you have used ASF before, XRFarm will feel
familiar — but it is a single small program with no runtime to install.

![Bots overview](docs/screenshots/bots-overview.png)

*All screenshots on this page use demo data.*

## Screenshots

| Farming | Idling |
| --- | --- |
| ![A bot farming cards](docs/screenshots/bot-farming.png) | ![A bot idling games](docs/screenshots/bot-idle.png) |

| Bot settings (with game picker) | Console |
| --- | --- |
| ![Bot configuration](docs/screenshots/bot-config.png) | ![Console terminal](docs/screenshots/commands.png) |

## Features

- **Many bots at once** — run as many Steam accounts as you like in one program.
  Bots start one by one, so Steam is never hit with a burst of logins.
- **Automatic card farming** — finds every game with card drops left and farms
  them in the right order, then keeps checking for new drops in the background.
- **Idle games** — when there is nothing to farm, a bot can "play" games you
  pick (for playtime). Just search by name in the settings — any playable game
  can be added, even one the account does not own.
- **Web panel** — dashboard, per-bot pages with game artwork, a full settings
  editor, a console terminal, and live logs. Dark mode included.
- **Easy Steam Guard** — when you add a bot, approve the sign-in in the Steam
  mobile app, or type the Guard code (or email code) into the panel. Whichever
  you do first wins. After the first login, bots reconnect by themselves.
- **Trade helper** — pure donation trades can be accepted automatically.
  Anything that asks for your items is left waiting for you, never auto-accepted.
- **Free-game claiming** — claim free licenses for your bots with one command
  (`addlicense`).
- **Lightweight** — one small binary, no .NET, no Docker required. Runs on
  Linux (x64 and ARM64) and Windows (x64).

## Quick start

You need: a computer or server that stays on, and a Steam account.

1. **Download** the package for your system from the
   [latest release](https://github.com/iopsa/XRFarm/releases/latest).
   Note that the latest release can lag behind the source code:
   fixes merged after a release (including security fixes) are only
   in the next release, so check the release notes/date if you are
   looking for a specific fix.
   - Linux PC/server: `XRFarm-…-linux-x64.tar.gz`
   - Raspberry Pi / ARM server: `XRFarm-…-linux-arm64.tar.gz`
   - Windows: `XRFarm-…-windows-x64.zip`

2. **Extract** it anywhere you like, for example your home folder.

3. **Run it:**
   - Linux: `./xrfarm` (if it refuses to start, run `chmod +x xrfarm` once)
   - Windows: double-click `xrfarm.exe`

   Leave this window/program running — closing it stops your bots.

   On first run XRFarm creates a `config/` folder next to the program by
   itself — that is where your bots and settings live:

   ```
   XRFarm/
   ├── xrfarm        (xrfarm.exe on Windows)
   ├── www/          (the web panel)
   ├── config/       ← created automatically on first run
   ├── LICENSE
   └── README.md
   ```

4. **Open the panel** in your browser: <http://localhost:1242>

   Until you set a panel password (next step), the panel only answers on
   the same machine (`localhost`) — a fresh install is never exposed to
   your network without a password. If XRFarm runs on a server, open the
   panel through an SSH tunnel first:
   `ssh -L 1242:localhost:1242 your-server`, then browse to
   <http://localhost:1242> as above.

5. **Set a panel password** (strongly recommended — anyone who can open the
   panel can control your bots). Go to **Config**, set **IPCPassword** to a
   password of your choice and save. It applies immediately, and from then
   on the panel asks for that password. **Restart XRFarm once after setting
   it** if you want to open the panel from other machines (for example
   `http://192.168.1.10:1242` or through a reverse proxy): with a password
   set, XRFarm listens on all network interfaces; without one it stays
   local-only. Removing the password likewise returns the panel to
   local-only access.

   The panel itself speaks plain HTTP — XRFarm does not terminate TLS.
   On your own LAN that is usually fine, but never expose port 1242
   directly to the internet: put it behind a reverse proxy that
   terminates HTTPS (and forwards to `127.0.0.1:1242`), or reach it
   through an SSH tunnel / VPN. With a reverse proxy on the same
   machine you can keep the password set (required for the panel to
   answer non-localhost connections at all) and let the proxy be the
   only public entry point; firewall port 1242 so only the proxy can
   reach it.

6. **Add your first bot.** Go to **Bots → Create new bot** and fill in:
   - **Name** — any name you like, e.g. `MyBot`
   - **SteamLogin** — the account's Steam username
   - **SteamPassword** — the account's password
   - **Enabled** — on

   Click **Create**. XRFarm signs in and shows a waiting screen:
   **approve the sign-in in the Steam mobile app**, or type the Steam Guard
   code (or the code from your email) into the box. The bot appears in the
   list once it is connected — if the login fails, nothing is saved, so you
   can simply try again.

7. **Done!** Your bot starts farming cards by itself. Repeat step 6 for more
   accounts.

## Good to know

- **Your data stays in `config/`.** Each bot has a `<name>.json` settings file
  and a `<name>.db` file with its login token. Back up this folder and you can
  move XRFarm to another machine by copying it. Never share it — it contains
  your Steam passwords.
- **Bots keep working in the background.** Card checks run quietly every few
  minutes without interrupting the game being played. If Steam rate-limits a
  check, the bot simply idles and tries again later.
- **Stop means stop.** A bot you stop in the panel stays stopped across
  restarts until you start it again. Pausing only pauses farming — the bot
  stays online and idles its chosen games instead.
- **Idle games:** in a bot's settings, search under **GamesPlayedWhileIdle**
  and pick up to 32 games to "play" while there is nothing to farm.
- **Console:** the **Console** page is a terminal for text commands such as
  `status`, `pause`, `resume`, `owns`, and `addlicense`. Type `help` to see
  what is available. Commands can target one bot, several bots, or all of
  them at once.
- **Updating:** download the new package, verify it
  (`scripts/verify-release.sh <package>` — the script ships inside
  the package under `scripts/`, along with the backup and install
  scripts — or check it against the release `SHA256SUMS` and the
  per-package `.sha256` sidecar), replace the `xrfarm` program and the
  `www` folder, keep your `config` folder, and start it again. Your bots and
  settings are untouched. Operators: see
  [docs/operations.md](docs/operations.md) for the full deploy, backup,
  reverse-proxy compression, and hardening runbook.
- **Settings reference:** most settings match ArchiSteamFarm's, so ASF's
  [configuration wiki](https://github.com/JustArchiNET/ArchiSteamFarm/wiki/Configuration)
  explains what each one does.
- **Settings that are read but have no effect:** for ASF config
  compatibility XRFarm parses (and preserves) some settings it does not
  act on, so an ASF config folder loads unchanged. These currently do
  nothing: `AutoRestart`, `CommandPrefix`, `ConfirmationsLimiterDelay`,
  `ConnectionTimeout`, `CurrentCulture`, `Debug`, `DefaultBot`,
  `FilterBadBots`, `GiftsLimiterDelay`, `IdleFarmingPeriod`,
  `InventoryLimiterDelay`, `LoginLimiterDelay`, `OptimizationMode`,
  `PluginsUpdateList`, `PluginsUpdateMode`, `ShutdownIfPossible`,
  `SteamMessagePrefix`, `SteamProtocols`, `UpdateChannel`,
  `UpdatePeriod`, `UserInterfaceMode`, `WebLimiterDelay`, `Headless`
  and `LicenseID` (global config), plus `IPC` (the panel is always
  on) and the bot-level `SteamMasterClanID` (bots never join a Steam
  group), `UseLoginKeys` and `RemoteCommunication` (forced off:
  group joining/public listing are not implemented). Self-update and
  plugins are not implemented; update by replacing the program as above.
  New configs should omit these fields — see
  `config/example-global.json.example` and the obsolete-fields section
  of [docs/operations.md](docs/operations.md).

## Build from source

This repository is a monorepo: the backend lives at the repository root
and the web panel lives in the `panel/` subfolder. The whole project is
written in Rust (the panel compiles to WebAssembly) — no Node.js anywhere.

You need a [Rust toolchain](https://rustup.rs), the
`wasm32-unknown-unknown` target, and [Trunk](https://trunkrs.dev).
CI/release builds pin exact versions (see `RUST_VERSION` /
`TRUNK_VERSION` in `.github/workflows/`); building with those exact
versions is the supported path, other recent versions usually work
but are not what releases are made with. Then:

```sh
git clone <this-repo>
cd XRFarm

# Backend
cargo build --release -p xrfarm --features steamkit

# Web panel
cd panel
trunk build --release
cd ..
```

The binary lands in `target/release/xrfarm` and the panel build in
`panel/dist`. Package them into a provenance-stamped artifact (binary +
`www` + `MANIFEST` + `SHA256SUMS`, with the source commit stamped into
`www/.xrfarm-manifest`) and verify it before deploying — never copy a
bare `panel/dist` into production:

```sh
scripts/panel-bundle-report.sh panel/dist
scripts/package-release.sh
scripts/verify-release.sh dist-release/XRFarm-*.tar.gz
scripts/install-release.sh --artifact dist-release/XRFarm-*.tar.gz \
    --dest xrfarm-app
```

For a quick local run you can also put the binary in a folder with the
panel build copied next to it as `www`, plus a `config` folder, as in the
quick start above.

The `--features steamkit` flag is required — without it you get a test build
that never connects to Steam.

Run the backend tests with `cargo test --workspace`.

> **Note:** the panel is a local admin interface —
> keep it behind a password and do not expose it directly to the internet.

## License and credits

XRFarm stands on its own as a standalone project under the
[MIT License](LICENSE) — Copyright (c) 2026 Viko.

XRFarm is inspired by [ArchiSteamFarm](https://github.com/JustArchiNET/ArchiSteamFarm)
(Apache-2.0) and its web interface
[ASF-ui](https://github.com/JustArchiNET/ASF-ui), whose behaviour and design
served as the specification for this rewrite; no ASF or ASF-ui code is copied.
The backend and the panel are distributed under the root MIT license.
The internal Steam protocol crates under `crates/protocol` and
`crates/protocol-protos` are based on
[steamkit-rs](https://github.com/CottonIndustries/steamkit-rs) v1.1.1
(tag `v1.1.1`; itself a Rust port of
[SteamKit2](https://github.com/SteamRE/SteamKit)), with protobuf types
generated by prost from Valve's `.proto` files — Copyright (c) 2026
TooLazyForName and the steamkit-rs contributors. They are labelled MIT
on the maintainer's statement that upstream permission was obtained;
written proof of that permission is not yet filed in this repository,
and upstream v1.1.1 itself states LGPL-2.1-only. See
[docs/NOTICE.md](docs/NOTICE.md) before redistributing. Third-party
dependencies fetched from crates.io retain their own licenses.

## Disclaimer

XRFarm automates Steam accounts, which is against Steam's terms of service.
Accounts can, in principle, be restricted for using tools like this. Use it at
your own risk, preferably on accounts you can afford to lose. This project is
not affiliated with Valve or ArchiSteamFarm.
