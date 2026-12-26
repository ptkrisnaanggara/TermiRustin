Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Yang baru di v0.2.2

Rilis perbaikan bug; disarankan untuk semua pengguna. Dari versi sebelum v0.2.1, baca juga
[catatan v0.2.1](https://github.com/ptkrisnaanggara/TermiRustin/releases/tag/v0.2.1): ada langkah
untuk password yang mungkin tersimpan di riwayat perintah.

**Keamanan**

- Enter pada tombol Cancel di dialog host key tidak lagi mempercayai server itu.
- `sz` dari server baru menerima file setelah Anda menyetujuinya.
- Perintah agen AI tidak lagi diketik ke program yang masih berjalan di tab.

**Koneksi dan agen**

- Perintah yang melewati batas waktu atau dibatalkan juga dihentikan di server.
- Mengganti nama koneksi ikut memperbarui jump host, riwayat, hasil netcheck, dan tab terbuka.
- Agent Bridge melayani beberapa panggilan sekaligus dan bisa dibatalkan.
- Perintah agen berjalan di shell `fish`.
- Disconnect selalu mengakhiri terminalnya; reconnect yang gagal tidak menghilangkan tab.

**Data**

- Editor file mempertahankan baris CRLF, dan menyimpan salinan bila koneksi putus saat menulis.
- Aplikasi desktop bertanya sebelum ditutup saat terminal aktif, dan menyelesaikan rekaman.
- Saran AI beberapa baris disisipkan apa adanya, tidak digabung dengan `&&`.

**Perubahan perilaku**

- Trafik bridge, kontainer, dan VPN tidak lagi dihitung ganda: angka monitor dan kuota bisa turun.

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
