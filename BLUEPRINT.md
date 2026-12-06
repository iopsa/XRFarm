# Blueprint: Rebuild ArchiSteamFarm di Rust

Status: blueprint + skeleton awal (v0.1, 2026-12-05)
Acuan: ArchiSteamFarm (ASF) — 261 file C#, 29.504 baris, 82 unit, target `net11.0`, lisensi Apache-2.0.
Prinsip: **ASF adalah spesifikasi dan oracle perilaku.** Tidak ada kode ASF yang disalin; yang ditiru adalah perilaku luar, format data, dan kontrak API-nya.

---

## 1. Tujuan dan bukan-tujuan

**Tujuan**
- Binary Rust tunggal (tanpa runtime .NET) yang berperilaku seperti ASF untuk fitur inti: multi-bot, cards farming, trading, perintah chat/konsol, IPC HTTP API, dan plugin resmi.
- Kompatibel drop-in untuk data pengguna: folder `config/` ASF yang ada harus bisa dipakai apa adanya.

**Bukan tujuan**
- Memuat plugin .NET pihak ketiga (`.dll` MEF/`System.Composition`). Itu mustahil di binary Rust murni — diganti sistem plugin baru (§6).
- Meniru internal ASF (kelas, struktur file C#). Yang dijaga adalah kontrak luar (§3).

## 2. Pemetaan modul ASF → crate Rust

| ASF (C#) | Crate Rust | Pengganti teknologi |
|---|---|---|
| `Program.cs`, `Core/ASF.cs` | `app/xrfarm` | `tokio` runtime, `clap` untuk argumen |
| `Storage/GlobalConfig.cs`, `Steam/Storage/BotConfig.cs` | `asf-config` | `serde` — nama field JSON persis ASF, field asing dipertahankan |
| `Steam/Bot.cs` | `asf-core` (`Bot`) | state machine per bot, satu task `tokio` per bot |
| `Steam/Cards/CardsFarmer.cs`, `Cards/Game.cs` | `asf-core` (`CardsFarmer`) | antrean farming, batas 32 game simultan seperti ASF |
| `Steam/Exchange/Trading.cs` | `asf-core` (`should_accept_trade`, dst.) | aturan `TradingPreferences` ASF diterjemahkan sebagai flag |
| `Steam/Interaction/Commands.cs`, `Actions.cs` | `asf-commands` | parser perintah `!status`, `!start`, … persis ASF |
| SteamKit2 (dependensi) | `asf-steam` | **`steamkit` (steamkit-rs)** — port Rust SteamKit2: CM TCP/WebSocket/UDP, login password/Steam Guard/QR, SteamUser/Friends/Apps, PICS, CDN. Web side (trade/inventory/konfirmasi mobile) mengacu **`steamwire`** |
| `Steam/Security/MobileAuthenticator.cs` | `asf-steam` / modul `ma` | TOTP/HMAC seperti ASF, format `.maFile` kompatibel |
| `IPC/` (ASP.NET Core/Kestrel, OpenAPI) | `asf-ipc` | `axum` + `tower-http`; swagger digenerate agar ASF-ui tetap bisa membaca `/swagger/ASF/swagger.json` |
| `Web/WebBrowser.cs` | di dalam `asf-steam` | `reqwest` (cookie/session web Steam) |
| `NLog/` | — | `tracing` + `tracing-subscriber`, format log dibuat mirip ASF |
| `Storage/GlobalDatabase.cs`, `BotDatabase.cs` | `asf-core` / `asf-config` | file JSON kompatibel ASF (bukan SQLite — ASF memakai JSON) |
| `Core/Utilities.cs`, `Helpers/` | tersebar per crate | utilitas ditulis ulang per kebutuhan, dites terhadap ASF |
| Plugin resmi: ItemsMatcher, MobileAuthenticator, Monitoring, SteamTokenDumper, SignInWithSteam, PeriodicGC | crate per plugin di `plugins/` | modul bawaan (compile-time), bukan DLL |
| Lokalisasi `Strings.resx` (40+ bahasa) | `asf-i18n` (fase akhir) | `fluent` / tabel string; kunci string mengikuti ASF |

## 3. Kontrak kompatibilitas ("sama persis" yang dijaga)

1. **Config**: `config/ASF.json` dan `config/<bot>.json` — nama field, nilai default, dan semantik sama. Field yang belum dikenal versi Rust **dipertahankan** saat file ditulis ulang (round-trip aman).
2. **Database**: file `.db` ASF adalah JSON — parser Rust harus membaca file ASF asli dan sebaliknya.
3. **Perintah**: sintaks `!command [bot] [args]` dari chat Steam, konsol, dan IPC `/Api/Command` identik, termasuk level akses (owner/admin/dst.).
4. **IPC**: route `/Api/...`, envelope `{ "Success": bool, "Message": string, "Result": ... }`, autentikasi IPC password, dan metadata swagger yang dibaca ASF-ui (`x-definition`, `x-key-type`, `uniqueItems`, `default` pada skema enum/dictionary).
5. **Perilaku farming**: urutan farming (algoritma ASF: sisa waktu kartu, jumlah kartu, dsb.), batas idle, dan kondisi berhenti harus lulus test yang direkam dari ASF asli (§5).
6. **Format `.maFile`** untuk mobile authenticator kompatibel dua arah.

Di luar daftar ini, implementasi bebas berbeda.

## 4. Lapisan Steam — keputusan kunci

Seluruh akses Steam lewat trait `asf_steam::SteamClient` (sudah ada di skeleton). Implementasi produksi memakai `steamkit-rs`; tidak ada modul lain yang boleh bergantung langsung padanya. Alasan: (a) permukaan SteamKit2 yang dipakai ASF besar, tapi yang benar-benar dipakai bot core terbatas; (b) test bisa memakai `FakeSteamClient` tanpa jaringan; (c) kalau `steamkit-rs` tertinggal dari perubahan protokol Steam, yang diganti hanya satu crate.

Yang harus dibuktikan paling awal (fase 1): login dengan refresh token, `games_played`, PICS/owned apps, web session untuk konfirmasi & trading. Empat hal ini menentukan hidup-matinya proyek.

## 5. Strategi pengujian — ASF sebagai oracle

- **Unit test port**: suite `ArchiSteamFarm.Tests` (MSTest) diterjemahkan kasus-per-kasus ke `cargo test` (trading, steam chat message parsing, crypto helper, dsb.).
- **Golden test config/IPC**: fixture JSON diambil dari dokumentasi/contoh ASF; request IPC yang sama dikirim ke ASF asli dan ke versi Rust, respons dibandingkan (normalisasi field volatil seperti timestamp).
- **Rekaman perilaku**: untuk fungsi murni, rekam input→output dari ASF asli (pola yang sama seperti `rust-anything record`, tapi manual per modul) lalu putar ulang di Rust.
- **Tidak ada test live Steam di CI.** Test live hanya manual, terisolasi, dengan akun khusus test — keputusan eksplisit, memperhatikan ToS Steam dan aturan repo ASF.

## 6. Plugin

Plugin .NET tidak bisa dimuat. Penggantinya, dipilih salah satu sebelum fase 5:

| Opsi | Kelebihan | Kekurangan |
|---|---|---|
| Modul bawaan (compile-time) | paling sederhana, cepat, aman | plugin baru = rilis baru |
| WASM (`wasmtime`, antarmuka WASI) | sandbox, lintas bahasa, mirip semangat plugin ASF | API harus dirancang dari nol |
| Skrip (Rhai/Lua) | mudah ditulis pengguna | lambat, API terbatas |

Rekomendasi: mulai modul bawaan untuk 6 plugin resmi; WASM hanya jika ekosistem plugin komunitas memang mau dihidupkan.

## 7. Keamanan & kredensial

- Password/token Steam tidak pernah ditulis ke log; file kredensial memakai izin file ketat seperti ASF.
- Penyimpanan rahasia mengikuti model ASF (enkripsi kata sandi opsional) agar migrasi tidak menurunkan keamanan.
- Tidak ada telemetri — sama seperti ASF.

## 8. Fase pengerjaan

| Fase | Isi | Kriteria selesai |
|---|---|---|
| 0 | Blueprint + skeleton (dokumen ini) | `cargo build` & `cargo test` hijau |
| 1 | Bukti Steam: login (password + Guard + refresh token), owned apps, `games_played` via `steamkit-rs` | 1 bot test bisa login & idle di akun test (manual, terisolasi) |
| 2 | Config + database kompatibel + bot core + CardsFarmer | config ASF asli ter-load; farming lulus golden test |
| 3 | Perintah + Trading + MobileAuthenticator | suite test port dari `ArchiSteamFarm.Tests` hijau |
| 4 | IPC + swagger | ASF-ui asli bisa terhubung dan menampilkan bot |
| 5 | Plugin resmi sebagai modul bawaan | 6 plugin resmi berfungsi setara |
| 6 | Update system, lokalisasi, packaging (single binary, Docker) | paritas rilis: build Linux/Windows/macOS |

Estimasi kasar (tim kecil dibantu AI, paruh waktu): fase 1–2 beberapa minggu; paritas penuh (fase 6) beberapa bulan. Angka ini perkiraan perencanaan, bukan janji.

## 9. Risiko utama

1. **Perubahan protokol Steam** — dimitigasi trait `SteamClient` + mengikuti rilis `steamkit-rs`/SteamKit2.
2. **Swagger ASF-ui sangat spesifik** — uji dengan ASF-ui asli sejak fase 4, jangan di akhir.
3. **Detail perilaku ASF yang tak terdokumentasi** (urutan farming, pengecualian trading) — ASF asli selalu jadi rujukan; kalau ragu, samakan dengan ASF, bukan dengan tebakan.
4. **Kebijakan Steam/ToS** — farming/idling adalah wilayah abu-abu yang sama dengan ASF; proyek ini tidak menambah otomatisasi di luar yang ASF lakukan.

## 10. Skeleton saat ini

```
XRFarm/
├── BLUEPRINT.md          ← dokumen ini
├── Cargo.toml            ← workspace
├── config/               ← contoh layout kompatibel ASF
├── crates/
│   ├── asf-config/       ← GlobalConfig & BotConfig (serde, round-trip field asing)
│   ├── asf-steam/        ← trait SteamClient + FakeSteamClient untuk test
│   ├── asf-core/         ← Bot, CardsFarmer, aturan Trading + test
│   ├── asf-commands/     ← parser perintah ASF + test
│   └── asf-ipc/          ← tabel route IPC + envelope respons ASF + test
└── app/xrfarm/              ← binary: baca config ASF, --dry-run tanpa jaringan
```

Verifikasi skeleton: `cargo build`, `cargo test`, `cargo run -p xrfarm -- --config config --dry-run`.
