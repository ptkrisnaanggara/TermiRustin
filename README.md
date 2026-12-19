# TermiRustin

SSH workspace untuk terminal, ditulis dengan Rust dan berjalan di Linux, macOS, dan Windows.
Satu program berisi terminal SSH, SFTP, monitoring server live, manajemen Docker,
audit keamanan SSH, manajemen key, rekaman sesi, asisten AI, dan **Agent Bridge (MCP)**
agar agen AI seperti Claude Code bisa bekerja di server Anda dengan izin yang jelas.

Terinspirasi dari fitur-fitur SSH client modern seperti Nexus Shell, tapi lintas platform,
open source, dan berbasis terminal.

## Fitur

| Area | Perintah | Keterangan |
|---|---|---|
| Pengelola koneksi (TUI) | `termirustin` | Daftar, cari (`/`), favorit (`f`), grup, tag, buka shell (Enter), monitor (`m`), izin agen (`a`) |
| Profil | `add`, `ls`, `rm`, `fav` | Disimpan di `connections.toml`. **Tidak pernah menyimpan password** |
| Impor | `import` | Dari `~/.ssh/config` (Host, HostName, User, Port, IdentityFile, ProxyJump) |
| Terminal | `connect NAMA [--record]` | Shell interaktif dengan PTY, ikut resize, exit code diteruskan |
| Perintah sekali jalan | `exec NAMA -- cmd` | stdout/stderr/exit code seperti `ssh host cmd` |
| Jump host | `add ... -J bastion` | ProxyJump bertingkat lewat `direct-tcpip` |
| Monitoring | `monitor NAMA [--json]` | CPU, memori, swap, disk, load, uptime, RX/TX per detik + grafik |
| Audit keamanan | `audit NAMA` | Membaca log auth SSH (read-only); menandai IP brute-force dan **login berhasil setelah banyak gagal** |
| Docker | `docker NAMA ps/stats/logs/start/stop/restart`, `docker NAMA compose ls/start/stop/restart` | Nama divalidasi, tidak bisa disisipi perintah shell |
| SFTP | `sftp NAMA ls/get/put` | Dengan progres |
| SSH key | `key gen`, `key install NAMA` | Ed25519; `install` memindahkan login password ke key dalam satu langkah, lalu menguji key-nya |
| Rekaman sesi | `rec list/play/search` | Format asciicast v2 (bisa diputar `asciinema`), file `0600` |
| AI (BYOK) | `ai suggest ...`, `ai explain ...` | Bahasa biasa → perintah shell (selalu minta konfirmasi sebelum dijalankan); jelaskan error |
| Agent Bridge | `agent serve/allow/revoke/status/log` | Server MCP untuk Claude Code, Codex, dan klien MCP lain |

## Instalasi

```bash
cargo install --path crates/termirustin
# atau
cargo build --release   # hasilnya: target/release/termirustin
```

Butuh Rust 1.94+ dan compiler C (untuk kriptografi `aws-lc`).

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

## Keamanan

- **Host key** dicek terhadap `~/.ssh/known_hosts` (kompatibel dengan OpenSSH). Key yang belum dikenal
  ditanyakan dulu (atau `--accept-new-host-keys`); **key yang berubah selalu ditolak**.
- **Autentikasi**: ssh-agent → identity file profil (atau `~/.ssh/id_ed25519|id_ecdsa|id_rsa`) → password.
  Password dan passphrase hanya ditanyakan saat dibutuhkan, tidak pernah disimpan.
- **Rekaman sesi** bisa berisi data sensitif; file dibuat dengan izin `0600`.

## Asisten AI

Memakai SDK resmi `anthropic` untuk Rust dan model `claude-opus-5-5` (ganti dengan
`TERMIRUSTIN_AI_MODEL`). Kredensial dibaca dari `ant auth login` atau `ANTHROPIC_API_KEY`.
Permintaan langsung dari komputer Anda ke API Claude. Fallback server-side aktif, sehingga jika
model utama menolak, API mencoba model cadangan.

```bash
termirustin ai suggest cari file lebih dari 1 GB di /var
termirustin ai suggest --on web restart nginx dengan aman   # dijalankan hanya jika Anda ketik "yes"
journalctl -u nginx -n 50 | termirustin ai explain
```

## Agent Bridge (MCP)

```bash
termirustin agent allow web          # izin per koneksi; mati secara default
claude mcp add termirustin -- termirustin agent serve
# atau tanpa run_command:
claude mcp add termirustin -- termirustin agent serve --read-only
termirustin agent log -f             # pantau apa yang dilakukan agen
termirustin agent revoke web         # cabut izin, berlaku pada panggilan berikutnya
```

Tools yang tersedia: `list_connections`, `run_command`, `server_metrics`, `list_directory`,
`read_file`, `docker_containers`, `ssh_security_audit`.

Aturannya:
- Agen hanya melihat koneksi yang Anda izinkan, dan izin dicek ulang di setiap panggilan.
- Password dan private key tidak pernah sampai ke agen. Bridge hanya login lewat ssh-agent atau
  key tanpa passphrase, dan tidak pernah menampilkan prompt.
- Hanya host yang sudah ada di `known_hosts` yang diterima.
- Setiap panggilan, berhasil atau ditolak, dicatat di log audit (JSONL, `0600`).
- Host, perintah, dan output yang dikembalikan **memang dikirim ke agen** (dan ke penyedia modelnya).

## Struktur

```
crates/
  termirustin-core/   library tanpa UI: profil, ssh_config, SSH/SFTP (russh), monitor,
                      audit log, docker, key, rekaman, AI, log audit agen
  termirustin/        CLI + TUI (ratatui) + Agent Bridge (MCP stdio)
```

`termirustin-core` sengaja dipisahkan agar GUI (misalnya Tauri atau egui) bisa dibangun di atasnya nanti.

## Belum ada (roadmap)

- GUI desktop dan aplikasi mobile
- Tab terminal di dalam TUI (sekarang satu sesi per jendela terminal)
- Tes jaringan terjadwal (bandwidth, packet loss, latency) dan riwayat 7 hari
- Metrik khusus container (cgroup) dan kuota trafik
- Rekaman terenkripsi, sinkronisasi terenkripsi antar perangkat
- Edit file remote di editor lokal dengan write-back, SFTP dua panel
- Transfer `rz/sz`, riwayat perintah dan snippet tersimpan
- Autentikasi keyboard-interactive (2FA) dan ssh-agent di Windows

## Lisensi

MIT OR Apache-2.0
