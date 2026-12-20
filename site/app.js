// Language, screenshot gallery and download links (from the latest GitHub release).
(() => {
  const REPO = "ptkrisnaanggara/TermiRustin";
  const root = document.documentElement;

  // ---------- language ----------
  const t = (id, en) => (root.dataset.lang === "en" ? en : id);
  const setLang = (lang) => {
    root.dataset.lang = lang;
    root.lang = lang;
    document.getElementById("lang").textContent = lang === "en" ? "ID" : "EN";
    try { localStorage.setItem("trs.site.lang", lang); } catch (_) {}
    if (os) document.querySelector(".os-label").textContent = t("untuk ", "for ") + osName[os];
    renderTabs();
    renderRelease();
  };
  let saved = null;
  try { saved = localStorage.getItem("trs.site.lang"); } catch (_) {}
  const initial = saved || ((navigator.language || "").toLowerCase().startsWith("id") ? "id" : "en");
  document.getElementById("lang").addEventListener("click", () => setLang(root.dataset.lang === "en" ? "id" : "en"));

  // ---------- operating system ----------
  const ua = navigator.userAgent;
  const os = /iPhone|iPad|iPod|Android/i.test(ua) ? null : /Mac/i.test(ua) ? "mac" : /Win/i.test(ua) ? "windows" : /Linux|X11/i.test(ua) && !/Android/i.test(ua) ? "linux" : null;
  const osName = { mac: "macOS", windows: "Windows", linux: "Linux" };
  if (os) {
    const card = document.querySelector(`.card[data-os="${os}"]`);
    if (card) card.classList.add("mine");
  }

  // ---------- screenshots ----------
  const SHOTS = [
    ["split-view", "Split view", "Split view", "Dua terminal berdampingan, masing-masing dengan toolbar riwayat, snippet, AI, dan rekaman.", "Two terminals side by side, each with history, snippets, AI and recording."],
    ["terminal-ai", "Terminal + AI", "Terminal + AI", "Terminal bertab dengan panel AI Assistant: diagnosa error, ringkas, jelaskan, dan tanya perintah.", "Tabbed terminal with the AI Assistant panel: diagnose errors, summarise, explain and ask for commands."],
    ["connection-light", "Monitor", "Monitor", "Halaman koneksi: monitor real-time, spesifikasi server, dan tugas pemantauan.", "Connection page: real-time monitor, server specs and monitoring tasks."],
    ["files", "Files", "Files", "File dua panel: komputer ini ↔ server, dengan transfer folder dan drag & drop.", "Two-pane files: this computer ↔ server, with folder transfers and drag & drop."],
    ["security-audit", "Security", "Security", "Audit log SSH: brute force dan login berhasil setelah banyak percobaan gagal.", "SSH log audit: brute force and logins that succeeded after many failures."],
    ["recording-player", "Logs", "Logs", "Pemutar rekaman sesi terenkripsi dengan geser waktu dan kecepatan 1–8×.", "Player for encrypted session recordings, with seeking and 1–8× speed."],
    ["keys", "Keys", "Keys", "SSH key dengan fingerprint, koneksi yang memakainya, dan pasang ke server.", "SSH keys with fingerprints, the connections that use them, and install to a server."],
    ["about", "About", "About", "Author, lisensi, syarat penggunaan, dan privasi langsung di aplikasi.", "Author, license, terms of use and privacy, right in the app."],
  ];
  let current = 0;
  const img = document.getElementById("shot-img");
  const cap = document.getElementById("shot-cap");
  function renderTabs() {
    const tabs = document.getElementById("shot-tabs");
    tabs.replaceChildren(...SHOTS.map((s, i) => {
      const b = document.createElement("button");
      b.type = "button";
      b.role = "tab";
      b.textContent = t(s[1], s[2]);
      b.setAttribute("aria-selected", String(i === current));
      b.addEventListener("click", () => { current = i; renderTabs(); });
      return b;
    }));
    const s = SHOTS[current];
    img.src = `assets/screenshots/${s[0]}.png`;
    img.alt = t(s[3], s[4]);
    cap.textContent = t(s[3], s[4]);
  }
  // Preload the other screenshots once the page has settled.
  window.addEventListener("load", () => setTimeout(() => SHOTS.forEach((s) => { new Image().src = `assets/screenshots/${s[0]}.png`; }), 800));

  // ---------- downloads ----------
  let release; // undefined: loading, null: none or failed
  const KINDS = {
    mac: [[/\.dmg$/i, "Disk image (.dmg)"], [/\.app\.tar\.gz$/i, "App (.app.tar.gz)"]],
    windows: [[/-setup\.exe$/i, "Installer (.exe)"], [/\.msi$/i, "MSI (.msi)"]],
    linux: [[/\.AppImage$/i, "AppImage"], [/\.deb$/i, "Debian / Ubuntu (.deb)"], [/\.rpm$/i, "Fedora / openSUSE (.rpm)"]],
    cli: [
      [/^termirustin-.*x86_64-unknown-linux.*\.tar\.gz$/i, "Linux x64"],
      [/^termirustin-.*aarch64-apple-darwin.*\.tar\.gz$/i, "macOS Apple Silicon"],
      [/^termirustin-.*x86_64-apple-darwin.*\.tar\.gz$/i, "macOS Intel"],
      [/^termirustin-.*windows.*\.zip$/i, "Windows x64"],
    ],
  };
  const mb = (n) => (n / 1048576).toFixed(n < 10485760 ? 1 : 0) + " MB";
  function renderRelease() {
    const line = document.getElementById("release-line");
    const page = `https://github.com/${REPO}/releases`;
    if (release === undefined) return;
    if (!release) {
      line.innerHTML = "";
      line.append(t("Belum ada rilis yang diterbitkan. Pantau ", "No release has been published yet. Watch "), link(page, t("halaman rilis", "the releases page")), t(", atau bangun dari kode sumber di bawah.", ", or build from source below."));
    } else {
      const date = new Date(release.published_at).toLocaleDateString(root.dataset.lang === "en" ? "en-GB" : "id-ID", { day: "numeric", month: "long", year: "numeric" });
      line.innerHTML = "";
      line.append(t("Versi ", "Version "), link(release.html_url, release.tag_name), " · " + date + " · ", link(page, t("semua rilis", "all releases")));
    }
    for (const box of document.querySelectorAll(".assets")) {
      const items = [];
      for (const [re, label] of KINDS[box.dataset.kind]) {
        const a = release && release.assets.find((x) => re.test(x.name));
        if (a) {
          const el = link(a.browser_download_url, label);
          el.className = "asset";
          const size = document.createElement("small");
          size.textContent = mb(a.size);
          el.append(size);
          items.push(el);
        }
      }
      if (!items.length) {
        const el = link(page, t("Buka halaman rilis", "Open the releases page"));
        el.className = "asset";
        items.push(el);
      }
      box.replaceChildren(...items);
    }
    const hero = document.getElementById("hero-download");
    const first = os && release && document.querySelector(`.assets[data-kind="${os}"] a.asset[href*="/download/"]`);
    hero.href = first ? first.href : "#download";
  }
  function link(href, text) {
    const a = document.createElement("a");
    a.href = href;
    a.textContent = text;
    return a;
  }
  fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } })
    .then((r) => (r.ok ? r.json() : null))
    .then((r) => { release = r && r.assets ? r : null; renderRelease(); })
    .catch(() => { release = null; renderRelease(); });

  setLang(initial);
})();
