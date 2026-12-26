Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Yang baru di v0.3.0

Sebagian besar fitur baru diatur lewat CLI; koneksi yang diatur di sana dipakai juga oleh aplikasi desktop.

**Baru**

- **Port forwarding**: `tunnel` dengan `-L`, `-R`, dan `-D` (SOCKS5). Aturan bisa disimpan per koneksi
  dan tersambung lagi sendiri; di workspace dengan `Alt+u`.
- **Banyak server sekaligus**: `run --group prod -- uptime`.
- **Peringatan** saat CPU, memori, atau disk terlalu penuh: `alert set` dan `alert watch`.
- **Simpan password** bila Anda memintanya (`password NAMA on`), di Keychain, Credential Manager, atau
  Secret Service. Mati secara default.
- **Cek versi baru**: `update`, hanya saat dijalankan.

**Agen AI**

- Tingkat akses per koneksi: `agent access NAMA full|ask|read-only`. Dengan `ask`, perintah yang tampak
  merusak menunggu persetujuan Anda di aplikasi desktop atau workspace. Ini mencegah kecelakaan, bukan sandbox.
  Default-nya tetap `full`.

**File**

- Transfer yang terputus dilanjutkan dari tempat berhentinya.
- `sftp` mendapat `mv`, `chmod`, `rm`, dan `mkdir`; file browser workspace bisa mengganti nama dan izin.

**Workspace dan koneksi**

- Dua tab berdampingan (`Alt+v`), cari teks di tab (`Alt+/`), dan tab terakhir dibuka lagi
  (`ws --new` untuk mulai kosong).
- Tab yang koneksinya putus mencoba menyambung lagi sendiri.
- Impor `~/.ssh/config` mengikuti `Include`.
- Output `exec` tampil begitu diterima.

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
