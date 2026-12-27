Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Yang baru di v0.4.0

**Peringatan di latar belakang, Telegram, dan webhook**

- Selama aplikasi desktop terbuka, setiap server yang punya batas peringatan diperiksa tiap menit, tidak hanya
  yang monitornya tampil. Bila jendelanya tidak aktif, peringatan muncul sebagai notifikasi sistem.
- Peringatan bisa dikirim ke Telegram, Slack, Discord, atau webhook lain: **Settings → Alerts**, atau
  `termirustin alert notify`. Token dan alamatnya disimpan di penyimpanan password sistem.
- Server yang tidak terjangkau dilaporkan setelah dua pemeriksaan gagal berturut-turut.

**Layanan systemd**

- Halaman **Services** dan `termirustin service`: daftar layanan, start, stop, restart, nyala saat boot, dan log
  yang bisa diikuti langsung. Password `sudo` ditanyakan bila perlu dan tidak disimpan. Menghentikan SSH atau
  jaringan server ditanyakan dulu.

**Riwayat metrik**

- Kartu **History** di halaman koneksi dan `termirustin metrics`: CPU, memori, dan disk untuk 1 jam, 24 jam, atau
  7 hari terakhir. Yang dicatat hanya server yang punya batas peringatan, selama aplikasi desktop atau
  `alert watch` berjalan. Datanya tetap di komputer Anda.

**Perbaikan**

- Desktop: Network Monitor menampilkan hasil terlama sebagai hasil terakhir, dan grafiknya berjalan mundur.

**Perubahan perilaku**

- Aplikasi desktop kini login sendiri ke server yang punya batas peringatan, tanpa pernah menampilkan prompt.
  Matikan di **Settings → Alerts** bila tidak diinginkan.

## Unduh

| Sistem | Aplikasi desktop | CLI |
|---|---|---|
| Linux x86_64 | `.AppImage` (semua distro), `.deb` (Debian/Ubuntu), `.rpm` (Fedora/openSUSE) | `termirustin-…-x86_64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon + Intel) | `.dmg` (universal) | `…-aarch64-apple-darwin.tar.gz` / `…-x86_64-apple-darwin.tar.gz` |
| Windows x64 | `.msi` atau installer `-setup.exe` | `termirustin-…-x86_64-pc-windows-msvc.zip` |

Cek integritas file dengan `SHA256SUMS.txt`.

## Catatan instalasi

- **Build ini belum ditandatangani (unsigned)**, kecuali secret tanda tangan macOS sudah diisi.
  - **macOS**: Gatekeeper akan menolak membuka aplikasi. Setelah menyalin ke Applications, jalankan
    `xattr -dr com.apple.quarantine /Applications/TermiRustin.app`, atau klik kanan → Open.
  - **Windows**: SmartScreen bisa menampilkan peringatan; pilih *More info* → *Run anyway*.
- **Linux**: `.deb`/`.rpm` membutuhkan WebKitGTK 4.1 (otomatis terpasang sebagai dependensi).
  AppImage: `chmod +x TermiRustin_*.AppImage` lalu jalankan.
- Aplikasi desktop dan CLI memakai data yang sama (koneksi, key, snippet, rekaman, izin agen).

Panduan lengkap ada di README.
