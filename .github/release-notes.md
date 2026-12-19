Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Unduh

| Sistem | Aplikasi desktop | CLI |
|---|---|---|
| Linux x86_64 | `.AppImage` (semua distro), `.deb` (Debian/Ubuntu), `.rpm` (Fedora/openSUSE) | `termirustin-…-x86_64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon + Intel) | `.dmg` (universal) | `…-aarch64-apple-darwin.tar.gz` / `…-x86_64-apple-darwin.tar.gz` |
| Windows x64 | `.msi` atau installer `-setup.exe` | `termirustin-…-x86_64-pc-windows-msvc.zip` |

Cek integritas file dengan `SHA256SUMS.txt`.

## Catatan instalasi

- **Build ini belum ditandatangani (unsigned).**
  - **macOS**: Gatekeeper akan menolak membuka aplikasi. Setelah menyalin ke Applications, jalankan
    `xattr -dr com.apple.quarantine /Applications/TermiRustin.app`, atau klik kanan → Open.
  - **Windows**: SmartScreen bisa menampilkan peringatan; pilih *More info* → *Run anyway*.
- **Linux**: `.deb`/`.rpm` membutuhkan WebKitGTK 4.1 (otomatis terpasang sebagai dependensi).
  AppImage: `chmod +x TermiRustin_*.AppImage` lalu jalankan.
- Aplikasi desktop dan CLI memakai data yang sama (koneksi, key, snippet, rekaman, izin agen).

Panduan lengkap ada di README.
