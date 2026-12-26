Rilis TermiRustin: aplikasi desktop (Tauri) dan CLI/TUI `termirustin` untuk Linux, macOS, dan Windows.

## Yang baru di v0.2.1

Rilis perbaikan bug; disarankan untuk semua pengguna.

**Keamanan**

- Password yang diketik di shell (mis. untuk `sudo`) tidak lagi masuk riwayat perintah. **Riwayat dari
  versi lama tidak dibersihkan otomatis**: periksa dengan `termirustin history NAMA`, dan ganti
  password yang muncul di sana.
- Impor sinkronisasi tidak lagi menyalakan izin agen AI; izin diatur per perangkat.
- Analisis log login tidak bisa dikelabui nama user palsu, dan menghitung baris yang diulang.

**Data dan transfer**

- Hasil edit file remote tetap disimpan lokal bila gagal ditulis ke server.
- Memasang key tidak lagi merusak baris terakhir `authorized_keys`.
- Transfer yang gagal tidak meninggalkan file atau folder setengah jadi.
- Key bernama sama dari folder berbeda tidak lagi tertukar saat sinkronisasi.

**Koneksi dan agen**

- Sambung ulang otomatis bila koneksi putus atau tujuan profil diubah.
- Waktu menjawab pertanyaan host key tidak lagi dihitung sebagai timeout.
- Key milik profil dicoba sebelum key lain di ssh-agent.
- Perintah agen AI tidak lagi menggantung pada output tanpa baris baru atau yang sangat besar.

**Perubahan perilaku**

- `~/.ssh/config` dibaca seperti OpenSSH: nilai pertama yang cocok menang.
- Snippet beberapa baris ditolak bila shell akan langsung menjalankannya.

**Baru**: private key di New connection bisa dipilih dari Keys atau lewat Browse.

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
