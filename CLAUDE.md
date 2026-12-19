# Aturan kerja untuk Claude

- Setiap selesai satu pekerjaan: commit, push ke branch kerja, lalu **merge ke `main` dan push `main`**.
  Jangan berhenti di branch kerja saja.
- Jawab pengguna dalam bahasa Indonesia.
- Sebelum commit: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Rilis: push tag `vX.Y.Z` (versi sama dengan `Cargo.toml` dan `crates/termirustin-desktop/tauri.conf.json`);
  workflow `.github/workflows/release.yml` membangun aplikasi desktop dan CLI untuk Linux, macOS, Windows.
- Author dan committer semua commit: **Krisna Anggara <ptkrisnaanggara@gmail.com>**.
  Jangan tambahkan trailer `Co-Authored-By: Claude …` atau `Claude-Session: …` di pesan commit,
  dan jangan tulis atribusi Claude di deskripsi PR.
