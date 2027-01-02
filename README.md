<p align="center"><img src="docs/logo.png" width="112" alt="Logo TermiRustin"></p>

# TermiRustin

Dibuat oleh **Krisna Anggara** ([@ptkrisnaanggara](https://github.com/ptkrisnaanggara)) · Lisensi MIT atau Apache-2.0 ·
**Website: <https://ptkrisnaanggara.github.io/TermiRustin/>**


SSH workspace ditulis dengan Rust, berjalan di Linux, macOS, dan Windows, sebagai aplikasi
desktop (Tauri) maupun di terminal (CLI + TUI).
Satu program berisi terminal SSH, SFTP, monitoring server live, manajemen Docker,
audit keamanan SSH, manajemen key, rekaman sesi, asisten AI, dan **Agent Bridge (MCP)**
agar agen AI seperti Claude Code bisa bekerja di server Anda dengan izin yang jelas.

Terinspirasi dari fitur-fitur SSH client modern seperti Nexus Shell, tapi lintas platform
dan open source.

![Halaman koneksi: monitor real-time, spesifikasi server, dan daftar koneksi](docs/screenshots/connection-light.png)

## Fitur

| Area | Perintah | Keterangan |
|---|---|---|
| Pengelola koneksi (TUI) | `termirustin` | Daftar, cari (`/`), favorit (`f`), grup, tag, buka di workspace (Enter), shell biasa (`s`), monitor (`m`), izin agen (`a`) |
| Workspace (tab) | `ws [NAMA...]` | Beberapa shell dalam tab di satu jendela, dengan emulator terminal, scrollback, riwayat, snippet, AI, file browser, monitor, dan rekaman per tab. Lihat [Workspace](#workspace) |
| File browser dua panel | `Alt+f` di workspace | Komputer ini di kiri, server di kanan: salin file **atau seluruh folder** dua arah dengan progres, edit file remote, buat/hapus folder |
| Transfer `rz`/`sz` | ketik `rz` atau `sz FILE` di tab (workspace dan aplikasi desktop) | ZMODEM lewat lrzsz lokal: unduhan masuk ke folder Downloads setelah Anda menyetujuinya, unggahan memilih file lokal |
| Profil | `add`, `ls`, `rm`, `fav` | Disimpan di `connections.toml`. Password tidak pernah ditulis ke file ini |
| Simpan password | `password NAMA on/off`, `add ... --save-password` | Mati secara default. Password disimpan di penyimpanan password sistem (Keychain, Credential Manager, Secret Service) setelah login berikutnya berhasil |
| Impor | `import` | Dari `~/.ssh/config` (Host, HostName, User, Port, IdentityFile, ProxyJump), termasuk file dari `Include` |
| Terminal | `connect NAMA [--record]` | Shell interaktif dengan PTY, ikut resize, exit code diteruskan |
| Perintah sekali jalan | `exec NAMA -- cmd` | stdout/stderr/exit code seperti `ssh host cmd`; output tampil begitu diterima |
| Banyak server sekaligus | `run --group prod -- uptime` | Pilih server dengan `--group`, `--tag`, `--host`, atau `--all`; `--parallel`, `--timeout`, `--json`. Perintah yang tampak merusak ditanyakan dulu |
| Port forwarding | `tunnel open NAMA -L 8080:localhost:80`, `tunnel add/list/remove` | `-L`, `-R`, dan `-D` (SOCKS5) seperti `ssh`. Aturan bisa disimpan per koneksi; tersambung lagi sendiri bila koneksi putus. Lihat [Port forwarding](#port-forwarding) |
| Jump host | `add ... -J bastion` | ProxyJump bertingkat lewat `direct-tcpip` |
| Monitoring | `monitor NAMA [--json]` | CPU, memori, swap, disk, load, uptime, RX/TX per detik + grafik. Di dalam container (cgroup v2), CPU dan memori memakai batas container itu sendiri |
| Riwayat metrik | `metrics NAMA [--range 1h\|24h\|7d] [--json]` | CPU, memori, dan disk 7 hari terakhir, dicatat oleh pemeriksaan peringatan. Lihat [Riwayat metrik](#riwayat-metrik) |
| Peringatan | `alert set NAMA --cpu 90 --memory 90 --disk 85`, `alert watch`, `alert notify` | Memberi tahu saat CPU, memori, atau disk terlalu penuh, dan saat pulih; bisa juga ke Telegram atau webhook. Lihat [Peringatan server](#peringatan-server) |
| Audit keamanan | `audit NAMA` | Membaca log auth SSH (read-only); menandai IP brute-force dan **login berhasil setelah banyak gagal** |
| Docker | `docker NAMA ps/stats/logs/start/stop/restart`, `docker NAMA compose ls/start/stop/restart` | Nama divalidasi, tidak bisa disisipi perintah shell |
| Layanan systemd | `service NAMA ls/start/stop/restart/enable/disable`, `service NAMA logs LAYANAN [-f]` | Status, memori, dan log `journalctl` (bisa diikuti langsung). Lewat `sudo` bila bukan root; password-nya ditanyakan bila perlu dan tidak disimpan. Menghentikan SSH atau jaringan server ditanyakan dulu |
| SFTP | `sftp NAMA ls/get/put/mv/chmod/rm/mkdir` | Dengan progres. `get`/`put` yang terputus dilanjutkan dengan perintah yang sama; `mv` tidak pernah menimpa; `rm -r` bertanya dulu |
| SSH key | `key gen`, `key install NAMA` | Ed25519; `install` memindahkan login password ke key dalam satu langkah, lalu menguji key-nya |
| Snippet | `snip add/ls/rm/run` | Perintah tersimpan dengan `{{placeholder}}` |
| Riwayat perintah | `history NAMA [cari]` | Dari `exec`, `snip run`, dan yang diketik di shell interaktif (baris yang diedit dengan panah/Tab diabaikan; baris berawalan spasi tidak dicatat; yang tidak ditampilkan server saat diketik, seperti password `sudo`, tidak pernah dicatat) |
| Edit file remote | `edit NAMA PATH` | Buka di `$VISUAL`/`$EDITOR` lokal, simpan balik jika berubah (izin file dipertahankan). Editor GUI: `EDITOR="code --wait"` |
| Jaringan | `net run [NAMA]`, `net enable NAMA`, `net watch --every 30m`, `net history NAMA` | RTT perintah SSH + jitter, throughput unduh/unggah, packet loss dari sini ke server dan dari server ke internet (`--target`). Disimpan 7 hari; tiap hasil dibandingkan dengan median 24 jam dan ditandai ⚠ bila memburuk |
| Kuota trafik | `quota set NAMA 1000 --reset-day 15`, `quota show NAMA` | Dari `vnstat` di server (interface fisik saja, tanpa bridge/kontainer/VPN); tampil juga di dashboard monitor beserta proyeksi akhir periode |
| Rekaman sesi | `connect --record`, `rec list/play/search/export` | Format asciicast v2 (bisa diputar `asciinema`). Setelah `rec vault init`, rekaman dienkripsi (`.tcast`) |
| Sinkronisasi terenkripsi | `sync export FOLDER`, `sync import FOLDER [--dry-run]` | Koneksi, snippet, dan private key dalam satu file terenkripsi di folder bersama (Dropbox, iCloud Drive, Syncthing, …) |
| AI (akun Anda) | `ai providers/login/logout/use`, `ai suggest ...`, `ai explain ...` | Bahasa biasa → perintah shell (selalu minta konfirmasi sebelum dijalankan); jelaskan error |
| Versi baru | `update` | Menanyakan rilis terbaru ke GitHub, hanya saat dijalankan; tidak memasang apa pun |
| Tentang | `about [terms\|privacy\|mit\|apache\|third-party]` | Versi, author, lisensi, ringkasan syarat penggunaan dan privasi, atau teks lengkapnya |
| Skill agen | `agent skill list/install/remove/license` | Pasang skill [security-audit](https://github.com/cloudflare/security-audit-skill) dari Cloudflare (MIT, ikut dalam aplikasi) ke Claude Code, Codex, OpenCode, GitHub Copilot, Antigravity, Pi |
| Agent Bridge | `agent serve/allow/access/revoke/status/log` | Server MCP untuk Claude Code, Codex, dan klien MCP lain. Saat workspace terbuka, perintah agen berjalan di tab yang terlihat dan berlabel nama agen |

## Instalasi

**Unduhan siap pakai** ada di halaman [Releases](https://github.com/ptkrisnaanggara/TermiRustin/releases):
`.AppImage`/`.deb`/`.rpm` untuk Linux, `.dmg` universal untuk macOS, `.msi`/`-setup.exe` untuk Windows,
plus arsip CLI untuk tiap sistem. Build belum ditandatangani; lihat catatan di halaman rilis.

Membangun sendiri:

```bash
cargo install --path crates/termirustin
# atau
cargo build --release   # hasilnya: target/release/termirustin
```

Butuh Rust 1.94+ dan compiler C (untuk kriptografi `aws-lc`).

### Aplikasi desktop

```bash
cargo build -p termirustin-desktop --release   # hasilnya: target/release/termirustin-desktop
```

Di Linux perlu WebKitGTK dan GTK, misalnya di Debian/Ubuntu:
`sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev`.
macOS dan Windows memakai webview bawaan sistem (WebView2 di Windows 10/11).
Untuk installer (`.deb`, `.AppImage`, `.dmg`, `.msi`), pakai Tauri CLI:
`cargo install tauri-cli && cd crates/termirustin-desktop && cargo tauri build`.

## Mulai cepat

```bash
termirustin import                                 # ambil host dari ~/.ssh/config
termirustin add web deploy@10.0.0.5:2222 -g prod   # atau tambah manual
termirustin                                        # buka TUI
termirustin connect web --record
termirustin monitor web
termirustin audit web            # perlu akses baca log (root / grup adm / systemd-journal)
termirustin key install web      # pindah dari password ke key
```

## Aplikasi desktop

Aplikasi desktop memakai koneksi, key, snippet, riwayat, rekaman, dan izin agen yang sama
dengan CLI, jadi keduanya bisa dipakai bergantian. Tampilannya bergaya aplikasi macOS dengan tiga kolom
(navigasi, daftar koneksi, detail), tema terang/gelap/ikut sistem.

| | |
|---|---|
| ![Terminal bertab dengan panel AI Assistant (tema gelap)](docs/screenshots/terminal-ai.png) | ![Halaman koneksi, tema gelap](docs/screenshots/connection-dark.png) |
| **Terminal** dengan panel AI Assistant | **Halaman koneksi**, tema gelap |
| ![File browser dua panel](docs/screenshots/files.png) | ![Pemutar rekaman sesi](docs/screenshots/recording-player.png) |
| **Files**: komputer ini ↔ server | **Logs**: putar ulang rekaman terenkripsi |
| ![Audit keamanan log SSH](docs/screenshots/security-audit.png) | ![Daftar SSH key](docs/screenshots/keys.png) |
| **Security**: deteksi brute force dari log SSH | **Keys**: jenis, fingerprint, pasang ke server |
| ![Split view: dua terminal berdampingan](docs/screenshots/split-view.png) | ![Halaman About: author, lisensi, syarat penggunaan, privasi](docs/screenshots/about.png) |
| **Split view**: dua terminal berdampingan | **About**: author, lisensi, syarat penggunaan, privasi |

- **Navigasi**: Connections, Terminal, Files, Containers, Services, Run on Many; di bagian *More*: Logs, Network Monitor,
  Security, Keys, Snippets, AI Agents, Sync, Settings, About.
- **Daftar koneksi**: kartu per server dengan badge OS, status *Live*, CPU/memori ringkas, Favorites di atas,
  pencarian (`Ctrl/⌘F`). Tambah koneksi lewat form, atau impor `~/.ssh/config`.
- **Halaman koneksi**: kartu utama (nama · OS, favorit, Connected/Disconnect), tombol besar Terminal / Files /
  Containers / Logs, **Real-time Monitor** (cincin CPU, memori, load; grafik CPU dan jaringan; semua disk),
  **Server Specs** (OS, kernel, CPU, memori, virtualisasi, uptime), **Monitoring Tasks** (cek jaringan
  terjadwal), dan pengaturan (*Use key login*, izin dan tingkat akses agen AI, simpan password, batas
  peringatan, cek jaringan).
- **Peringatan di latar belakang**: selama aplikasi terbuka (juga saat jendelanya diperkecil), setiap server yang
  punya batas diperiksa tiap menit. Hasilnya muncul di jendela, sebagai notifikasi sistem bila jendela tidak
  aktif, dan di Telegram atau webhook bila diatur di **Settings → Alerts**. Menutup jendela menghentikannya.
- **History** di halaman koneksi: grafik CPU, memori, dan tiap disk untuk 1 jam, 24 jam, atau 7 hari terakhir,
  lengkap dengan garis batas peringatan. Bisa dilihat tanpa terhubung. Lihat [Riwayat metrik](#riwayat-metrik).
- **Tunnels** di halaman koneksi: tambah, nyalakan, dan matikan port forwarding (Local, Remote, SOCKS5)
  beserta statusnya. Disconnect juga menghentikan tunnel.
- **Terminal bertab** (xterm.js): warna, `vim`/`htop`, scrollback 10.000 baris. Toolbar dan pintasan
  (`Ctrl+Shift+…` di Linux/Windows, `⌘…` di macOS): `J` riwayat, `S` snippet (dengan isian
  `{{placeholder}}`), `K` perintah dari AI (dimasukkan ke prompt, tidak dijalankan), `L` panel
  **Terminal AI Assistant** (Diagnose Error, Summarize, Explain, dan tanya perintah), `C`/`V` salin/tempel,
  **Record**. `Ctrl/⌘+1..9` pindah tab, `Ctrl+Shift+T`/`⌘T` tab baru, `Ctrl+Shift+W`/`⌘W` tutup tab.
- **Split view**: tombol **Split** atau `Ctrl+Shift+D`/`⌘D` menampilkan dua terminal berdampingan
  (tab berikutnya, atau tab baru ke server yang sama). Klik panel untuk memindah fokus.
- **`rz`/`sz` di tab terminal**: `sz FILE` di server menyimpan file ke folder Downloads (aplikasi bertanya dulu); `rz` membuka
  dialog pilih file. Progres tampil di atas terminal, dengan tombol Cancel.
- **Prompt aman**: password dan kode 2FA ditanyakan di dialog. Password hanya disimpan bila Anda
  menyalakannya di Settings koneksi itu; host key yang belum
  dikenal ditampilkan dengan fingerprint dan harus dikonfirmasi.
- **Files**: dua panel (komputer ini ↔ server) dengan kolom izin, daftar transfer, *drag & drop* untuk
  upload, buat folder, hapus, dan edit file teks remote langsung di aplikasi. Folder disalin beserta
  seluruh isinya; symlink dilewati, dan folder tujuan yang sudah ada tidak ditimpa.
- **Containers** (start/stop/restart, log, Compose) dengan pesan jelas kalau Docker tidak ada atau tanpa izin,
  **Security** (audit log SSH), **Network Monitor** (grafik 1 jam / 24 jam / 7 hari).
- **Services**: layanan systemd dengan yang gagal di atas, start/stop/restart, nyala saat boot, dan log yang
  mengalir langsung.
- **Run on Many**: satu perintah di banyak server sekaligus (8 berjalan bersamaan). Pilih per server, grup, atau
  tag; keluaran tampil langsung per server, dengan tombol Stop dan pilih ulang yang gagal. Server yang perlu
  password ditanyakan satu per satu, dan perintah yang tampak merusak dikonfirmasi dulu.
- **Logs**: rekaman terenkripsi dikelompokkan per tanggal, pemutar dengan play/pause, geser waktu,
  kecepatan 1–8×, lewati jeda; cari teks di semua rekaman.
- **Keys**: daftar key di `~/.ssh` dengan jenis dan fingerprint SHA-256, koneksi yang memakainya,
  salin public key, pasang ke server, dan buat key baru.
- **AI Agents**: kartu **AI providers** untuk sign in ke Claude Code, Codex, atau Claude API dan
  memilih yang dipakai asisten. Setujui/cabut agen, lihat log aktivitas. Selama aplikasi terbuka, perintah dari agen
  (misalnya Claude Code lewat `termirustin agent serve`) berjalan di tab berlabel nama agen. Pada koneksi
  dengan akses `ask`, perintah yang tampak merusak menunggu persetujuan Anda di dialog.
  Kartu **Skills** memasang atau menghapus skill security-audit dari Cloudflare untuk tiap agen
  coding yang terdeteksi di komputer Anda.
- **Sync**: ekspor/impor bundel terenkripsi ke folder yang disinkronkan antar perangkat.
- **Settings**: tema, ukuran font terminal, daftar pintasan, status AI, versi.
- **About**: versi, author, tautan ke kode sumber, laporan bug, dan rilis; teks lengkap lisensi MIT dan
  Apache 2.0, syarat penggunaan, pemberitahuan privasi, serta daftar komponen open source yang dipakai.

## Workspace (terminal)

`termirustin ws web db` (atau Enter di pengelola koneksi) membuka tab untuk setiap koneksi.
Tab pada koneksi yang sama memakai satu koneksi SSH bersama. Tanpa nama, `termirustin ws` membuka lagi
tab terakhir (`--new` untuk mulai kosong). Pintasan memakai Alt, jadi semua
tombol Ctrl tetap sampai ke shell:

| Tombol | Fungsi |
|---|---|
| `Alt+1..9`, `Alt+n` / `Alt+p` | pindah tab |
| `Alt+t` / `Alt+d` / `Alt+w` | tab baru / duplikat / tutup |
| `Alt+v` / `Alt+o` | dua tab berdampingan / pindah ke tab sebelahnya |
| `Alt+/` | cari teks di tab ini |
| `Alt+u` | tunnel: nyalakan/matikan port forwarding |
| `Alt+j` | riwayat perintah (disisipkan, tidak langsung dijalankan) |
| `Alt+s` | snippet; `{{placeholder}}` ditanyakan satu per satu |
| `Alt+k` | AI: tulis kebutuhan dalam bahasa biasa, perintahnya disisipkan di prompt (tidak dijalankan; perintah berbahaya diberi peringatan merah) |
| `Alt+l` | AI: jelaskan isi layar (error terakhir dan cara memperbaikinya) |
| `Alt+f` | file browser dua panel (SFTP) |
| `Alt+m` | dashboard monitor server |
| `Alt+r` | mulai / hentikan rekaman tab ini (terenkripsi bila ada vault) |
| `Shift+PgUp` / `Shift+PgDn`, roda mouse | scrollback |
| drag mouse | pilih teks dan salin ke clipboard (OSC 52) |
| klik kanan | tempel teks yang terakhir disalin |
| `Alt+h` / `Alt+q` | bantuan / keluar |

Program yang memakai mouse sendiri (`vim` dengan `mouse=a`, `htop`, `tmux`) tetap menerima klik dan
roda mouse; tahan `Shift` untuk memilih teks di atasnya. Di `less`/`man`, roda mouse menggulir seperti
tombol panah. Clipboard lewat OSC 52 didukung di kebanyakan terminal (iTerm2: aktifkan *Applications in
terminal may access clipboard*; tmux: `set -g set-clipboard on`). Kalau terminal Anda tidak mendukungnya,
klik kanan tetap menempelkan teks yang disalin.

Shell yang berakhir tetap terlihat: Enter menyambung ulang. `rz`/`sz` butuh lrzsz terpasang di
komputer ini dan di server.

## Port forwarding

```bash
termirustin tunnel open web -L 8080:localhost:80    # port 8080 di sini → port 80 di server
termirustin tunnel open web -R 9000:localhost:3000  # port 9000 di server → port 3000 di sini
termirustin tunnel open web -D 1080                 # proxy SOCKS5 di sini
termirustin tunnel add web -L 5432:db.internal:5432 # simpan aturan untuk koneksi ini
termirustin tunnel open web                         # jalankan aturan yang tersimpan
```

Tunnel berjalan sampai `Ctrl+C`; di workspace, nyalakan dan matikan dengan `Alt+u`. Aturan yang menerima
koneksi dari komputer lain diberi peringatan.

## Peringatan server

```bash
termirustin alert set web --cpu 90 --memory 90 --disk 85   # 0: tidak dipantau
termirustin alert watch --every 60 --exec 'notify-send "$TERMIRUSTIN_SERVER" "$TERMIRUSTIN_ALERT"'
```

`alert watch` berjalan terus dan memeriksa setiap koneksi yang punya batas, tanpa pernah menampilkan
prompt: login sekali dulu, dengan key atau password yang disimpan. Kalau login ditolak, server itu
tidak dicoba lagi. Server yang tidak terjangkau dilaporkan setelah dua pemeriksaan gagal berturut-turut.
`--exec` menjalankan perintah di komputer ini untuk tiap pesan.

Kirim juga ke Telegram atau webhook (berlaku untuk `alert watch` dan aplikasi desktop):

```bash
termirustin alert notify telegram 123456789   # menanyakan token bot dari @BotFather
termirustin alert notify webhook              # menanyakan alamat: Slack, Discord, atau penerima JSON lain
termirustin alert notify test                 # kirim pesan percobaan
termirustin alert notify status
termirustin alert notify off telegram         # berhenti dan hapus token-nya
```

Token bot dan alamat webhook disimpan di penyimpanan password sistem. Untuk service di komputer tanpa
penyimpanan itu, pakai variabel `TERMIRUSTIN_TELEGRAM_TOKEN` dan `TERMIRUSTIN_TELEGRAM_CHAT`, atau
`TERMIRUSTIN_WEBHOOK_URL`. Kalau `alert watch` dan aplikasi desktop berjalan bersamaan, pesannya datang dua kali.

## Riwayat metrik

```bash
termirustin metrics web                # 24 jam terakhir, per jam
termirustin metrics web --range 7d     # atau 1h
termirustin metrics web --json
```

Pemeriksaan peringatan juga mencatat CPU, memori, dan disk, paling sering satu titik per menit, dan
menyimpannya 7 hari di komputer ini. Jadi yang tercatat hanya server yang punya batas (`alert set`), dan
hanya selama `alert watch` atau aplikasi desktop berjalan. Menghapus koneksi juga menghapus riwayatnya.

## Pengecekan jaringan terjadwal

`net watch` berjalan terus dan memeriksa setiap koneksi yang di-`net enable`. Mode ini tidak pernah
menampilkan prompt: login hanya lewat ssh-agent atau key tanpa passphrase, dan hanya ke host yang
sudah ada di `known_hosts`. Jalankan sebagai service, atau panggil `net run` dari cron:

```cron
*/30 * * * * termirustin net run >/dev/null 2>&1
```

## Keamanan

- **Host key** dicek terhadap `~/.ssh/known_hosts` (kompatibel dengan OpenSSH). Key yang belum dikenal
  ditanyakan dulu (atau `--accept-new-host-keys`); **key yang berubah selalu ditolak**.
- **Autentikasi**: key milik profil (dari ssh-agent bila ada di sana, atau dari file-nya) → key lain di ssh-agent
  (Unix: `SSH_AUTH_SOCK`; Windows: OpenSSH agent pipe atau Pageant). Tanpa key di profil: ssh-agent →
  `~/.ssh/id_ed25519|id_ecdsa|id_rsa`. Setelah itu password → keyboard-interactive (OTP/2FA).
  Login dua faktor (mis. key + kode) didukung.
  Password dan passphrase hanya ditanyakan saat dibutuhkan. Passphrase dan kode 2FA tidak pernah disimpan.
- **Password tersimpan** hanya untuk koneksi yang Anda minta (`password NAMA on`), di penyimpanan
  password sistem operasi. Entrinya terikat ke `user@host:port`, jadi tidak pernah dikirim ke server lain
  bila profilnya diubah. Password tidak ikut sinkronisasi dan tidak dipakai Agent Bridge.
- **Rekaman sesi** bisa berisi data sensitif; file dibuat dengan izin `0600`. Dengan vault
  (`rec vault init`), rekaman ditulis terenkripsi: setiap rekaman memakai kunci X25519 sementara
  terhadap public key vault, lalu tiap baris dienkripsi XChaCha20-Poly1305 dan diberi nomor urut.
  Merekam tidak butuh passphrase; memutar dan mencari butuh. `rec encrypt` mengenkripsi rekaman
  lama. Passphrase vault tidak bisa dipulihkan.
- **Sinkronisasi**: satu file yang dienkripsi dengan passphrase (Argon2id + XChaCha20-Poly1305).
  Penyedia folder tidak pernah melihat isinya. Saat impor, entri dengan nama sama diganti, entri
  lokal lain tetap ada, dan key lokal tidak pernah ditimpa: key sinkronan yang berbeda disimpan
  sebagai `NAMA-synced1`. Pakai `--no-keys` agar private key tidak ikut. Untuk skrip, passphrase
  bisa diberikan lewat `TERMIRUSTIN_PASSPHRASE`. Izin agen AI diatur per perangkat: impor tidak pernah
  menyalakannya.

## Asisten AI

Asisten berjalan di akun AI yang Anda pakai sendiri. Cukup sign in sekali, lewat kartu
**AI providers** di halaman AI Agents atau dengan `termirustin ai login`:

| Provider | Sign in dengan | Butuh |
|---|---|---|
| `claude-code` | Langganan Claude (Pro, Max, Team, Enterprise) | [Claude Code](https://code.claude.com/docs/en/setup) |
| `codex` | Paket ChatGPT | [Codex CLI](https://developers.openai.com/codex/cli) |
| `claude-api` | Akun Claude Console (tagihan API), atau `ANTHROPIC_API_KEY` | [`ant`](https://github.com/anthropics/anthropic-cli) |

Sign-in dijalankan oleh tool resmi tiap provider (`claude auth login`, `codex login`,
`ant auth login`), yang membuka halaman login di browser. TermiRustin tidak pernah melihat
password atau token Anda. Asisten lalu bertanya lewat tool itu (Claude Code dan Codex, tanpa
akses tool, di folder kosong) atau lewat SDK resmi `anthropic` untuk Rust (Claude API, model
`claude-opus-5-5`, ganti dengan `TERMIRUSTIN_AI_MODEL`; fallback server-side aktif).
Pilihan `auto` memakai provider pertama yang sudah sign in.

```bash
termirustin ai providers            # status sign-in tiap provider
termirustin ai login claude-code    # atau: codex, claude-api (--device untuk login dengan kode)
termirustin ai use codex            # atau: auto
termirustin ai logout codex
```

```bash
termirustin ai suggest cari file lebih dari 1 GB di /var
termirustin ai suggest --on web restart nginx dengan aman   # dijalankan hanya jika Anda ketik "yes"
journalctl -u nginx -n 50 | termirustin ai explain
```

## Agent Bridge (MCP)

```bash
termirustin agent allow web          # izin per koneksi; mati secara default
termirustin agent approve claude-code   # izin per agen (nama dari clientInfo MCP)
claude mcp add termirustin -- termirustin agent serve
# atau tanpa run_command:
claude mcp add termirustin -- termirustin agent serve --read-only
termirustin agent access web ask     # perintah yang tampak merusak menunggu persetujuan Anda
termirustin agent log -f             # pantau apa yang dilakukan agen
termirustin agent revoke web         # cabut izin, berlaku pada panggilan berikutnya
```

Tools yang tersedia: `list_connections`, `run_command`, `server_metrics`, `list_directory`,
`read_file`, `docker_containers`, `ssh_security_audit`.

### Skill security-audit

TermiRustin membawa skill [security-audit](https://github.com/cloudflare/security-audit-skill)
dari Cloudflare (lisensi MIT, versi `ff8913c`, salinan di `third_party/security-audit-skill/`).
Skill ini membuat agen coding bisa menjawab pertanyaan keamanan, meninjau perubahan, dan
mengaudit seluruh codebase. Butuh Node.js 18+ dan git.

```bash
termirustin agent skill list                          # status per agen
termirustin agent skill install security-audit        # ke semua agen yang terdeteksi
termirustin agent skill install security-audit --for claude-code
termirustin agent skill remove security-audit --for codex
```

Lalu, di agen Anda: `security audit this codebase`. Skill ini membaca kode yang mungkin tidak
tepercaya; Cloudflare menyarankan menjalankan agen di container atau VM sekali pakai.

Aturannya:
- Setiap agen harus di-approve dulu berdasarkan namanya. Agen yang belum di-approve ditolak, lalu
  muncul di `agent status` sebagai "waiting". Nama itu dilaporkan oleh agennya sendiri, jadi ini
  pengaman dari kejutan, bukan autentikasi.
- Agen hanya melihat koneksi yang Anda izinkan, dan izin dicek ulang di setiap panggilan.
- **Tingkat akses per koneksi** (`agent access NAMA full|ask|read-only`), default-nya `full`. Dengan `ask`,
  perintah yang tampak merusak (misalnya `rm`, `systemctl stop`, `curl … | sh`) baru berjalan setelah Anda
  setujui di aplikasi desktop atau workspace; kalau keduanya tidak terbuka, perintah itu ditolak.
  `read-only` mematikan `run_command` untuk koneksi itu. Pengenalannya memakai daftar perintah umum untuk
  mencegah kecelakaan, bukan sandbox: skrip atau teks yang di-encode bisa lolos.
- Password dan private key tidak pernah sampai ke agen. Bridge hanya login lewat ssh-agent atau
  key tanpa passphrase, dan tidak pernah menampilkan prompt.
- Hanya host yang sudah ada di `known_hosts` yang diterima.
- Setiap panggilan, berhasil atau ditolak, dicatat di log audit (JSONL, `0600`), termasuk
  potongan awal output yang diterima agen.
- Host, perintah, dan output yang dikembalikan **memang dikirim ke agen** (dan ke penyedia modelnya).
- **Tab yang terlihat**: kalau workspace sedang terbuka, `run_command` tidak berjalan diam-diam.
  Perintahnya diketik di tab bernama `NAMA [nama-agen]` (dibuka otomatis, tanpa memindahkan tab
  Anda), jadi Anda melihat perintah dan output-nya secara langsung, dan `cd` berlaku untuk
  perintah agen berikutnya. Bridge menghubungi workspace lewat socket lokal yang hanya bisa dibuka
  user Anda (`workspace.sock`, mode `0600`; named pipe di Windows). Tanpa workspace, perintah
  berjalan di koneksi terpisah seperti biasa. Di tab, stdout dan stderr tergabung.

## Struktur

```
crates/
  termirustin-core/   library tanpa UI: profil, ssh_config, SSH/SFTP (russh), monitor,
                      audit log, docker, key, rekaman, AI, log audit agen, snippet,
                      cek jaringan, kuota, enkripsi (crypto), sinkronisasi, port forwarding,
                      peringatan dan pengirimannya, layanan systemd, izin agen, password tersimpan
  termirustin/        CLI, TUI (ratatui), workspace bertab (vt100), file browser,
                      rz/sz, Agent Bridge (MCP stdio) + link ke workspace
  termirustin-desktop/ aplikasi desktop Tauri 2: backend Rust (src/) di atas core,
                      tampilan HTML/CSS/JS tanpa build step (ui/, xterm.js disertakan)
```

`cargo build` dan `cargo test` di root hanya membangun core dan CLI, supaya tidak butuh WebKitGTK.
Aplikasi desktop dibangun dengan `cargo build -p termirustin-desktop`.

## Tanda tangan macOS

Tanpa tanda tangan, Gatekeeper menolak membuka aplikasi (solusinya:
`xattr -dr com.apple.quarantine /Applications/TermiRustin.app`). Workflow rilis menandatangani
dan menotarisasi aplikasi Mac secara otomatis begitu secret berikut ada di
**Settings → Secrets and variables → Actions** repositori:

| Secret | Isi |
|---|---|
| `APPLE_CERTIFICATE` | Sertifikat *Developer ID Application* (`.p12`) dalam base64: `base64 -i cert.p12 \| pbcopy` |
| `APPLE_CERTIFICATE_PASSWORD` | Password yang dipakai saat mengekspor `.p12` |
| `APPLE_SIGNING_IDENTITY` | Nama sertifikat, mis. `Developer ID Application: Nama Anda (TEAMID)` |
| `APPLE_ID` | Email Apple ID akun developer (untuk notarisasi) |
| `APPLE_PASSWORD` | *App-specific password* dari account.apple.com (bukan password Apple ID) |
| `APPLE_TEAM_ID` | Team ID 10 karakter dari developer.apple.com → Membership |

Butuh keanggotaan Apple Developer Program. Tanpa secret ini, rilis tetap dibangun tanpa tanda
tangan. Langkah "Check signature (macOS)" di log Actions menunjukkan hasilnya.

## Website

Situs proyek (<https://ptkrisnaanggara.github.io/TermiRustin/>) ada di folder `docs/` (`index.html`,
`style.css`, `app.js`, bersama logo dan screenshot) dan diterbitkan GitHub Pages dari branch `main`,
folder `/docs`. Tombol unduhnya otomatis mengambil file dari rilis terbaru.
Pratinjau lokal: `python3 -m http.server -d docs`.

## Lisensi, syarat penggunaan, dan privasi

TermiRustin © 2026 Krisna Anggara ([@ptkrisnaanggara](https://github.com/ptkrisnaanggara)),
dirilis dengan lisensi [MIT](LICENSE-MIT) atau [Apache 2.0](LICENSE-APACHE), silakan pilih salah satu.

- [Syarat penggunaan](TERMS.md): disediakan apa adanya tanpa garansi; pakai hanya untuk server, akun,
  dan key yang memang Anda miliki atau diizinkan; fitur AI memakai akses Claude API Anda sendiri.
- [Privasi](PRIVACY.md): tanpa akun dan tanpa telemetri. Data tersimpan di komputer Anda; password
  hanya disimpan bila Anda memintanya, di penyimpanan password sistem; kode 2FA tidak pernah.
- [Komponen pihak ketiga](THIRD_PARTY_LICENSES.md): daftar library open source beserta lisensinya
  (dibuat ulang dengan `python3 scripts/third_party.py` setiap kali dependensi berubah).

"Claude" adalah merek dagang Anthropic, PBC. TermiRustin adalah proyek independen dan tidak berafiliasi
dengan, disponsori, atau didukung oleh Anthropic maupun vendor SSH client lain.
