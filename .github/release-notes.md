Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Yang baru di v0.3.1

Fitur baru v0.3.0 yang tadinya hanya bisa diatur lewat CLI sekarang ada di aplikasi desktop. Dari versi
sebelum v0.3.0, baca juga [catatan v0.3.0](https://github.com/ptkrisnaanggara/TermiRustin/releases/tag/v0.3.0).

**Aplikasi desktop**

- **Tunnels** di halaman koneksi: tambah, nyalakan, matikan, dan hapus port forwarding (Local, Remote,
  SOCKS5), lengkap dengan status dan pesan errornya.
- **Tingkat akses agen AI** per koneksi: semua perintah, tanya dulu bila tampak merusak, atau tanpa perintah.
- **Simpan password** di penyimpanan password sistem, mati secara default. Mematikannya menghapus password.
- **Peringatan** CPU, memori, dan disk, selama monitor server itu tampil. Untuk memantau terus, jalankan
  `termirustin alert watch`.
- Monitor menampilkan semua disk, bukan hanya `/`.

**Perubahan perilaku**

- Disconnect, menghapus koneksi, atau mengganti alamatnya juga menghentikan tunnel koneksi itu yang
  dinyalakan dari aplikasi desktop.

CLI tidak berubah sejak v0.3.0.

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
