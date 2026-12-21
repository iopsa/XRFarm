# Panel parity — former Vue panel vs Rust/WASM (`panel-rust/`)

Checklist used for replacing the Vue panel with the Rust/Leptos panel.
Cutover went live and was verified 2026-12-21; the Vue panel source
(`panel/`) was then deleted from the repo the same day. Kept as the
record of what was checked and the remaining gaps.
The Rust panel must match the Vue panel's behaviour and design
before cutover; cutover/rollback mechanics are in
[`README.md`](README.md).

Status as of 2026-12-21 first full build: verified against a local
backend (zero bots, throwaway IPC password) + mock data screenshots.
Not yet verified against real bots/Steam — that is the cutover gate.

| Feature | Vue panel | Rust panel status |
|---|---|---|
| Login / IPC password prompt (401 → prompt, password in memory only, reload requires login) | `Setup.vue`, auth store | done — verified vs local backend (login, wrong-password, reload) |
| First-run setup / welcome flow (no bots, no password) | `/setup`, `/welcome` (`Setup.vue`, `Welcome.vue`) | done — Welcome on zero bots after login |
| Bot list / home (cards: avatar + name + status only, clean) | `/bots`, `/home` (`Bots.vue`, `components/Bot/Card.vue`) | done — mock + empty-real verified; live avatars untested (no real bots locally) |
| Bot detail (farming info, current games + thumbnails in detail only, time remaining) | `/bot/:bot` (`modals/Bot.vue`, `FarmingInfo.vue`, `Games.vue`) | done — mock verified; real thumbnails from HeaderImage |
| Bot start / stop / pause / resume (rocket / hand icons, spinner while transitional) | `components/Bot/Action.vue` | done — rocket/hand/spinner, pending-target state |
| Occupied / auto-pause state display ("Occupied — playing …") | bot card + detail | done — status text from PlayingBlocked fields |
| Create bot (slim: name + SteamLogin + SteamPassword only; appears only after connect succeeds) | `/bot/new` (`modals/BotCreate.vue`) | done — slim form + connect-first flow w/ Guard entry + rollback delete; untested vs real Steam |
| Copy bot | `/bot/:bot/copy` (`modals/BotCopy.vue`) | done — login/password optional (Vue prefills; omission = disabled copy) |
| Delete bot | `/bot/:bot/delete` (`modals/BotDelete.vue`) | done — type-the-name confirm |
| Bot input (Steam Guard code / 2FA / device confirmation prompts) | `/bot/:bot/input/:type` (`modals/BotInput.vue`) | done — types 1-5, POST input + start |
| Bot config editor (schema-driven fields, plain-English help, floating Save + Copy, static raw-config download) | `/bot/:bot/config` (`modals/BotConfig.vue`, `components/Config/`) | done — schema editor, categories, floating Save+Copy, raw download; mock load blocked by auth, real global editor verified |
| GamesPlayedWhileIdle game picker (empty until typing, max 10 matches, playable AppIDs) | bot config field | done — type-to-search, max 10, GamesSearch endpoint |
| Password encrypt flow (bot config secret fields) | `/bot/:bot/config/:label/encrypt` (`modals/PasswordEncrypt.vue`) | MISSING — no encrypt detour page yet |
| Global (XRF) config editor | `/config` (`Config.vue`; `/xrf-config`, `/ui-config` redirect here) | done — verified vs local backend |
| IPC password hash flow | `/xrf-config/:label/hash` (`modals/PasswordHash.vue`) | MISSING — no hash detour page yet |
| IPC bans list / unban | `/xrf-bans` → config section | done — list/delete/delete-all |
| UI config (theme dark/light, accent picker + custom, layout prefs persisted local + server) | `UIConfig.vue` → `/config`, `components/Config/ThemeAccent.vue` | done — dark/light, 8 swatches + custom, settings local+server |
| Mass editor (one scrolling page, Modern cards) | `/mass-editor` (`MassEditor.vue`, `components/MassEditor/`) | done — schema-less field inference (enum = numeric input, no option labels); sequential apply |
| Commands page (48 commands) | `/commands` (`Commands.vue`) | done — 61 commands in list (not 48), terminal + history + tab completion; verified execute |
| Live log (NLog websocket) | `/log` (`Log.vue`, `components/XRF/Log.vue`) | done — WS first-message auth verified live vs local backend |
| Background games redeemer (BGR) per bot | `/bot/:bot/bgr` (`modals/BotBGR.vue`, `components/BGR/`) | done — add merges with queue (POST replaces server-side) |
| Header / footer (RAM · uptime · version, navigation) | `components/App/Header.vue`, `Footer.vue`, `components/Navigation/` | done — three pills, brand restart/shutdown confirm, RAM/uptime/version |
| Mobile layout ≤700px (five-icon floating pill nav, Bots center; RAM·uptime/version below; floating Save + Copy) | responsive CSS + nav | done — screenshot 390px verified |
| Visual effects (cursor spotlight dot-grid, card spotlight/hover-lift, transitions, count-up, stagger, pulsing dots, magnetic Create/Save, skeleton shimmer) | `panel/src/style/`, directives | done — dot-grid 0.30/140px smoothed, spotlight, count-up, stagger, pulse, magnetic, skeleton, edge blur |
| Polling cadence (bots ~2.5s, 1s transitional, 30s hidden; XRF info 60s) | Vuex store intervals | done — 2.5s/1s/30s hidden, xrf 60s |
| Preferences persistence (same localStorage keys + same server storage as Vue, newer wins) | store + `/Api/Storage` | done — same keys + xrfui-settings snapshot, LWW |
| Config schema from swagger (`/swagger/XRF/swagger.json` dereferenced for field metadata) | `panel/src/utils/swagger/` | done — swagger deref, hidden fields, uint64 s_ twin, secret keep-unchanged |
| SPA routing / deep links (extensionless paths, back/forward) | `panel/src/router/routes.js` | done — history routing + popstate, deep links via backend fallback |
| Mock mode for design work (`?mock=1`) | n/a (Rust-only addition) | done — ?mock=1 (+&theme=dark/light) |

## Honest gaps / known differences

- **Bundle size:** the Rust panel's release `.wasm` is 1.29 MB uncompressed
  (~0.51 MB gzipped; dist total ~1.38 MB / 5 files vs Vue ~1.0 MB / 33) and the backend serves static files without
  compression. Hashed-immutable caching makes it a first-load cost
  per version, but first load on a slow link will be slower than
  the Vue panel unless a reverse proxy compresses
  `application/wasm`. wasm-opt `z` + opt-level z + LTO already applied.
- **CSP change required:** serving the Rust panel needs
  `'wasm-unsafe-eval'` in `script-src` (WASM compilation only, not
  JS `eval`) and the `application/wasm` MIME type. Both are in the
  backend now, but an older backend binary paired with the Rust
  `dist/` will load the shell and then fail to compile the module —
  cutover must ship the backend fix first or together.
- **Separate build toolchain:** the Rust panel builds with Trunk +
  the `wasm32-unknown-unknown` target, outside the backend Cargo
  workspace. Release packaging must copy `panel-rust/dist` to `www/`
  (build/sync scripts updated 2026-12-21).
- **Zero-bot backend quirk (both panels):** with no bots,
  `GET /Api/Bot/XRF` returns HTTP 200 with `Success: false`
  ("Couldn't find any bot named XRF!"). Pre-existing backend
  behaviour, identical for the Vue panel — listed here so it is not
  misread as a Rust-panel regression during first-run testing.
- **No automated UI tests:** parity is verified manually
  side-by-side. Nothing in CI renders either panel, so visual or
  interaction regressions in the Rust panel will only be caught by
  the checklist above being walked through on desktop and mobile.
- **Missing detour pages:** password encrypt
  (`/bot/:bot/config/:label/encrypt`) and IPC password hash
  (`/xrf-config/:label/hash`) modals are not implemented yet.
  Secret fields keep-unchanged semantics work without them.
- **Mass editor enums** render as numeric inputs without schema
  option labels; apply is sequential (Vue: 4-parallel).
- **i18n:** the former Vue panel carried an i18n scaffold
  (English-only in practice). The Rust panel is
  English-only with no i18n layer; adding locales later means
  retrofitting string handling.
