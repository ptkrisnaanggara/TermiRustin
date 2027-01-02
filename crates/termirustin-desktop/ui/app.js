// TermiRustin desktop window. Plain JavaScript on top of Tauri's global API.
"use strict";

// Errors are kept for debugging and shown to the user as a toast.
window.__errors = [];
window.addEventListener("error", (e) => {
  window.__errors.push(`${e.message} @${e.lineno}:${e.colno}`);
  const t = document.getElementById("toasts");
  if (t) t.append(Object.assign(document.createElement("div"), { className: "toast bad", textContent: "Internal error: " + e.message }));
});
window.addEventListener("unhandledrejection", (e) => window.__errors.push("promise: " + ((e.reason && e.reason.message) || e.reason)));

const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;
const dialog = T.dialog;
const clipboard = T.clipboardManager;
const isMac = navigator.platform.toUpperCase().includes("MAC");
const MOD = isMac ? "⌘" : "Ctrl+Shift+";

// ---------- small helpers ----------

const $ = (sel, root = document) => root.querySelector(sel);
function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else if (k === "html") el.innerHTML = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  el.append(...kids(children));
  return el;
}
/** Flatten children into nodes; null/false are skipped, and an object is never shown as "[object …]". */
function kids(children) {
  const out = [];
  for (const c of children.flat(Infinity)) {
    if (c === null || c === undefined || c === false) continue;
    if (c instanceof Node) out.push(c);
    else if (typeof c === "object") window.__errors.push("non-node child: " + Object.prototype.toString.call(c));
    else out.push(document.createTextNode(String(c)));
  }
  return out;
}
/** Replace an element's children, skipping null/false like h() does. */
function fill(el, ...children) {
  el.replaceChildren(...kids(children));
}
function bytes(n) {
  if (!Number.isFinite(n)) return "—";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return (i === 0 ? n.toFixed(0) : n.toFixed(n < 10 ? 2 : 1)) + " " + u[i];
}
function duration(s) {
  s = Math.floor(s);
  const d = Math.floor(s / 86400), hh = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${hh}h` : hh ? `${hh}h ${m}m` : `${m}m`;
}
function ago(date) {
  const s = (Date.now() - new Date(date).getTime()) / 1000;
  if (s < 45) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} d ago`;
}
/** Compact file date: "Dec 20, 07:37" this year, "Dec 20, 2025" before; full date in the tooltip. */
function fileDate(sec) {
  const d = new Date(sec * 1000);
  return d.getFullYear() === new Date().getFullYear()
    ? d.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" })
    : d.toLocaleDateString([], { month: "short", day: "numeric", year: "numeric" });
}
function clock(sec) {
  sec = Math.max(0, Math.floor(sec));
  return `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, "0")}`;
}
function status(text) { $("#status-text").textContent = text || ""; }
function toast(text, kind = "") {
  const el = h("div", { class: "toast " + kind }, h("div", {}, text));
  $("#toasts").append(el);
  setTimeout(() => el.remove(), kind === "bad" ? 9000 : 5000);
}
async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    throw new Error(typeof e === "string" ? e : (e && e.message) || String(e));
  }
}
function b64ToBytes(s) {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}
function joinRemote(dir, name) {
  if (name === "..") {
    const t = dir.replace(/\/+$/, "");
    const i = t.lastIndexOf("/");
    return i <= 0 ? "/" : t.slice(0, i);
  }
  return dir.endsWith("/") ? dir + name : dir + "/" + name;
}
function joinLocal(dir, name) {
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  if (name === "..") {
    const t = dir.replace(/[\\/]+$/, "");
    const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
    if (i < 0) return dir;
    const parent = t.slice(0, i);
    return parent === "" ? "/" : /^[A-Za-z]:$/.test(parent) ? parent + "\\" : parent;
  }
  return dir.endsWith(sep) ? dir + name : dir + sep + name;
}
const baseName = (p) => p.split(/[\\/]/).pop();
function perms(kind, mode) {
  if (mode === null || mode === undefined) return "";
  const t = kind === "dir" ? "d" : kind === "symlink" ? "l" : "-";
  let s = t;
  for (let i = 8; i >= 0; i--) s += (mode >> i) & 1 ? "rwx"[(8 - i) % 3] : "-";
  return s;
}

// ---------- icons (simple strokes, drawn for this app) ----------

const ICONS = {
  server: '<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01M11 7.5h6M11 16.5h6"/>',
  terminal: '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 10 3 2.5L7 15M12.5 15H17"/>',
  folder: '<path d="M3 7.5A2.5 2.5 0 0 1 5.5 5H9l2 2h7.5A2.5 2.5 0 0 1 21 9.5v8a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5z"/>',
  gears: '<rect x="4" y="4" width="16" height="5" rx="1.5"/><path d="m5 13 4 2.5L5 18zM12 13.5h8M12 17.5h8"/>',
  fan: '<circle cx="5" cy="12" r="2.2"/><circle cx="19" cy="5" r="2"/><circle cx="19" cy="12" r="2"/><circle cx="19" cy="19" r="2"/><path d="M7.2 12H17M7 11l10-5M7 13l10 5"/>',
  box: '<path d="M12 3 20 7.5v9L12 21l-8-4.5v-9z"/><path d="m4 7.5 8 4.5 8-4.5M12 12v9"/>',
  scroll: '<path d="M7 4h10a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z"/><path d="M9 9h6M9 13h6M9 17h3"/>',
  activity: '<path d="M3 12h4l2.5-6 5 12 2.5-6h4"/>',
  shield: '<path d="M12 3 5 6v5c0 4.5 3 8.3 7 10 4-1.7 7-5.5 7-10V6z"/><path d="m9 12 2 2 4-4"/>',
  key: '<circle cx="7.5" cy="14.5" r="3.5"/><path d="m10 12 9-9M15.5 6.5l2.5 2.5M13 9l2 2"/>',
  code: '<path d="m8 8-4 4 4 4M16 8l4 4-4 4M13.5 5l-3 14"/>',
  sparkles: '<path d="M12 3.5 13.8 9l5.7 1.8-5.7 1.8L12 18.2l-1.8-5.6L4.5 10.8 10.2 9z"/><path d="M19 3v3M17.5 4.5h3"/>',
  cloud: '<path d="M7 18a4 4 0 0 1-.5-8A6 6 0 0 1 18 9a4.5 4.5 0 0 1-.5 9z"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M12 2.8v2.4M12 18.8v2.4M4.2 6.6l2 1.2M17.8 16.2l2 1.2M4.2 17.4l2-1.2M17.8 7.8l2-1.2"/><circle cx="12" cy="12" r="7"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  columns: '<rect x="3.5" y="5" width="17" height="14" rx="2"/><path d="M12 5v14"/>',
  download: '<path d="M12 4v11M7.5 10.5 12 15l4.5-4.5M5 19h14"/>',
  upload: '<path d="M12 20V9M7.5 13.5 12 9l4.5 4.5M5 5h14"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4 4"/>',
  star: '<path d="m12 3.5 2.6 5.3 5.9.9-4.3 4.1 1 5.8L12 16.8l-5.2 2.8 1-5.8-4.3-4.1 5.9-.9z"/>',
  list: '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 10h18M3 15h18"/>',
  file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
  up: '<path d="M12 19V5M6 11l6-6 6 6"/>',
  refresh: '<path d="M20 11a8 8 0 1 0-2.3 5.7"/><path d="M20 4v7h-7"/>',
  trash: '<path d="M4 7h16M9 7V4h6v3M6.5 7l1 13h9l1-13"/>',
  edit: '<path d="m4 20 1-4L16 5l3 3L8 19z"/>',
  power: '<path d="M12 3v9"/><path d="M6.3 6.8a8 8 0 1 0 11.4 0"/>',
  copy: '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>',
  clipboard: '<rect x="5" y="4" width="14" height="17" rx="2"/><path d="M9 4V3h6v1"/>',
  record: '<circle cx="12" cy="12" r="7"/><circle cx="12" cy="12" r="3" fill="currentColor"/>',
  play: '<path d="M7 4.5v15L19 12z" fill="currentColor"/>',
  pause: '<path d="M8 5v14M16 5v14" stroke-width="3"/>',
  clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
  history: '<path d="M3.5 12a8.5 8.5 0 1 0 2.5-6"/><path d="M3 4v4h4M12 8v4l3 2"/>',
  cpu: '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M10 10h4v4h-4zM9 3v3M15 3v3M9 18v3M15 18v3M3 9h3M3 15h3M18 9h3M18 15h3"/>',
  link: '<path d="M10 14a4 4 0 0 0 5.7 0l3-3A4 4 0 0 0 13 5.3l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>',
  wave: '<path d="M4.5 9a10 10 0 0 1 15 0M7 12a6.5 6.5 0 0 1 10 0M9.5 15a3 3 0 0 1 5 0"/><circle cx="12" cy="18" r=".8" fill="currentColor"/>',
  bot: '<rect x="4.5" y="8" width="15" height="11" rx="3"/><path d="M12 4v4M9 13h.01M15 13h.01M2.5 13v2M21.5 13v2"/>',
  check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
  x: '<path d="M6 6l12 12M18 6 6 18"/>',
  panel: '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M15 4v16"/>',
  info: '<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5.5"/><circle cx="12" cy="7.8" r=".6" fill="currentColor"/>',
  sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M4.6 4.6 6 6M18 18l1.4 1.4M2.5 12h2M19.5 12h2M4.6 19.4 6 18M18 6l1.4-1.4"/>',
};
function icon(name, cls = "") {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("class", "i " + cls);
  s.innerHTML = ICONS[name] || "";
  return s;
}

// ---------- theme ----------

const theme = {
  get: () => localStorage.getItem("trs.theme") || "system",
  set(v) { localStorage.setItem("trs.theme", v); this.apply(); },
  apply() {
    document.documentElement.dataset.theme = this.get();
    for (const t of terms()) t.term.options.theme = termTheme();
    if (player.term) player.term.options.theme = termTheme();
  },
  dark() {
    const v = this.get();
    return v === "dark" || (v === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
  },
};
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => theme.apply());

const termThemes = {
  light: {
    background: "#fbfbfc", foreground: "#24252b", cursor: "#2f6fdf", cursorAccent: "#fbfbfc", selectionBackground: "#c9dafb",
    black: "#24252b", red: "#c9373c", green: "#2a8a3e", yellow: "#a46b00", blue: "#2563c9", magenta: "#8a3fb8", cyan: "#13819a", white: "#7a7d89",
    brightBlack: "#5c5f6b", brightRed: "#e0484d", brightGreen: "#34a14a", brightYellow: "#bd8000", brightBlue: "#3a7be0", brightMagenta: "#a056cf", brightCyan: "#1a99b5", brightWhite: "#9ea1ad",
  },
  dark: {
    background: "#1b1b1f", foreground: "#dcdde3", cursor: "#6ea2ef", cursorAccent: "#1b1b1f", selectionBackground: "#3a4a6b",
    black: "#2a2b31", red: "#ef6b6f", green: "#7fcf8a", yellow: "#e5c06a", blue: "#6ea2ef", magenta: "#c493e8", cyan: "#69c6da", white: "#b9bbc6",
    brightBlack: "#6b6e7b", brightRed: "#ff8a8d", brightGreen: "#9be3a5", brightYellow: "#f1d389", brightBlue: "#8db8f6", brightMagenta: "#d6adf1", brightCyan: "#8ddbea", brightWhite: "#eceef3",
  },
};
const termTheme = () => termThemes[theme.dark() ? "dark" : "light"];
const fontSize = () => Number(localStorage.getItem("trs.fontSize") || 13);
const monoFont = () => getComputedStyle(document.documentElement).getPropertyValue("--mono");

// ---------- modal sheets ----------

/** `careful`: Enter never picks the primary button by itself, and the first button (Cancel) has the focus. */
function modal({ title, body, buttons = [], wide = false, careful = false, onClose }) {
  const back = h("div", { class: "modal-back" });
  const box = h("div", { class: "modal" + (wide ? " wide" : ""), role: "dialog" });
  const close = (value) => {
    back.remove();
    document.removeEventListener("keydown", onKey, true);
    // Run after the key event that closed us has finished, so it cannot
    // reach whatever gets the focus next (a terminal would get the key).
    if (onClose) setTimeout(() => onClose(value), 0);
  };
  const footer = h("footer");
  for (const b of buttons) {
    footer.append(h("button", {
      class: b.class || "",
      onclick: async () => {
        if (b.action) {
          try {
            const keep = await b.action();
            if (keep === false) return;
          } catch (e) { toast(e.message, "bad"); return; }
        }
        close(b.value);
      },
    }, b.label));
  }
  box.append(h("header", {}, title), h("div", { class: "body" }, body), footer);
  back.append(box);
  back.addEventListener("mousedown", (e) => { if (e.target === back) close(undefined); });
  const onKey = (e) => {
    // Only the topmost dialog reacts to keys.
    if ($("#modal-root").lastElementChild !== back) return;
    if (e.key === "Escape") { e.stopPropagation(); close(undefined); }
    // Enter on a focused button of this dialog presses that button.
    if (e.key === "Enter" && e.target.tagName === "BUTTON" && box.contains(e.target)) return;
    if (e.key === "Enter" && careful) { e.preventDefault(); e.stopPropagation(); return; }
    if (e.key === "Enter" && !e.shiftKey && e.target.tagName !== "TEXTAREA") {
      const primary = footer.querySelector("button.primary");
      if (primary) { e.preventDefault(); e.stopPropagation(); primary.click(); }
    }
  };
  document.addEventListener("keydown", onKey, true);
  $("#modal-root").append(back);
  const first = careful ? footer.querySelector("button") : box.querySelector("input, textarea, select");
  if (first) setTimeout(() => first.focus(), 0);
  return close;
}

function askText({ title, label, value = "", secret = false, hint = "" }) {
  return new Promise((resolve) => {
    const input = h("input", { type: secret ? "password" : "text", value, style: "width:100%" });
    modal({
      title,
      body: h("div", {}, label ? h("div", { class: "sub" }, label) : null, input, hint ? h("div", { class: "hint", style: "margin-top:6px" }, hint) : null),
      buttons: [
        { label: "Cancel" },
        { label: "OK", class: "primary", action: () => resolve(input.value) },
      ],
      onClose: () => resolve(null),
    });
  });
}

function showText(title, text, extraButtons = []) {
  modal({ title, wide: true, body: h("pre", { class: "out" }, text), buttons: [...extraButtons, { label: "Close", class: "primary" }] });
}

/** A searchable list; resolves with the chosen item's value. */
function pick({ title, items, placeholder = "Type to filter…" }) {
  return new Promise((resolve) => {
    let sel = 0;
    let shown = items;
    const input = h("input", { placeholder, style: "width:100%" });
    const list = h("div", { class: "picker-list" });
    let chosen = null;
    const render = () => {
      fill(list);
      if (!shown.length) list.append(h("div", { class: "empty" }, "Nothing here."));
      shown.forEach((it, i) => {
        list.append(h("div", {
          class: "picker-item" + (i === sel ? " sel" : ""),
          onclick: () => { chosen = it.value; close(); },
        }, h("div", {}, it.label), it.second ? h("div", { class: "second" }, it.second) : null));
      });
      const s = list.children[sel];
      if (s && s.scrollIntoView) s.scrollIntoView({ block: "nearest" });
    };
    input.addEventListener("input", () => {
      const q = input.value.toLowerCase();
      shown = items.filter((it) => (it.label + " " + (it.second || "")).toLowerCase().includes(q));
      sel = 0;
      render();
    });
    input.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") { sel = Math.min(sel + 1, shown.length - 1); render(); e.preventDefault(); }
      if (e.key === "ArrowUp") { sel = Math.max(sel - 1, 0); render(); e.preventDefault(); }
      if (e.key === "Enter" && shown[sel]) { chosen = shown[sel].value; e.preventDefault(); e.stopPropagation(); close(); }
    });
    const close = modal({ title, wide: true, body: h("div", {}, input, list), buttons: [{ label: "Cancel" }], onClose: () => resolve(chosen) });
    render();
  });
}

// ---------- SSH prompts from the backend ----------

listen("prompt", (ev) => {
  const { id, kind, message } = ev.payload;
  let answered = false;
  const answer = (value) => {
    if (answered) return;
    answered = true;
    invoke("answer_prompt", { id, value });
  };
  if (kind === "hostkey") {
    modal({
      title: "Unknown host",
      careful: true,
      body: h("div", {}, h("div", { class: "sub" }, "Check this fingerprint with the server's administrator before trusting it."), h("pre", { class: "fingerprint" }, message)),
      buttons: [
        { label: "Cancel", action: () => answer(null) },
        { label: "Trust and connect", class: "primary", action: () => answer("yes") },
      ],
      onClose: () => answer(null),
    });
  } else {
    const input = h("input", { type: kind === "secret" ? "password" : "text", style: "width:100%" });
    modal({
      title: kind === "secret" ? "Password required" : "Server question",
      body: h("div", {}, h("div", { class: "sub" }, message), input,
        kind === "secret" ? h("div", { class: "hint", style: "margin-top:6px" }, "Not saved, unless you turned that on for this connection.") : null),
      buttons: [
        { label: "Cancel", action: () => answer(null) },
        { label: "Continue", class: "primary", action: () => answer(input.value) },
      ],
      onClose: () => answer(null),
    });
  }
});
listen("notice", (ev) => toast(ev.payload));
listen("alert", (ev) => toast(`${ev.payload.server}: ${ev.payload.text}`, ev.payload.raised ? "bad" : "ok"));

// ---------- state ----------

const state = {
  conns: [],
  selected: localStorage.getItem("trs.selected"),
  section: "connections",
  connected: new Set(),
  metrics: new Map(), // name → latest metrics
  specs: JSON.parse(localStorage.getItem("trs.specs") || "{}"), // name → server specs
};
const conn = (name) => state.conns.find((c) => c.name === name);
const specsFetched = new Set();

function saveSpecs(name, s) {
  state.specs[name] = { ...s, fetched: Date.now() };
  localStorage.setItem("trs.specs", JSON.stringify(state.specs));
}
function osShort(name) {
  const s = state.specs[name];
  if (!s || !s.os_name) return "";
  return s.os_name.replace(/ GNU\/Linux| Linux| LTS/g, "").split(" ")[0];
}
function osBadge(name, big = false) {
  const s = state.specs[name] || {};
  const letter = (s.os_id || name || "?")[0].toUpperCase();
  return h("div", { class: `os ${s.os_id || ""}${big ? " big" : ""}`, title: s.os_name || "" }, letter,
    h("span", { class: "dot" + (state.connected.has(name) ? " on" : "") }));
}

async function markConnected(name) {
  const was = state.connected.has(name);
  state.connected.add(name);
  if (!was) renderList();
  // Read the server's specs once per app session (they rarely change).
  if (!specsFetched.has(name)) {
    specsFetched.add(name);
    try {
      const specs = await call("server_specs", { name });
      saveSpecs(name, specs);
      renderList();
      if (state.section === "connections" && state.selected === name) detail.renderSpecs();
    } catch (_) { /* specs are a nicety */ }
  }
}

async function syncConnected() {
  try {
    const names = await call("connected");
    const next = new Set(names);
    const changed = next.size !== state.connected.size || names.some((n) => !state.connected.has(n));
    state.connected = next;
    if (changed) { renderList(); if (state.section === "connections") detail.render(); }
  } catch (_) {}
}

async function loadConnections() {
  try {
    state.conns = await call("list_connections");
  } catch (e) { toast(e.message, "bad"); }
  if (!state.selected || !conn(state.selected)) state.selected = state.conns[0] ? state.conns[0].name : null;
  renderList();
  sections[state.section].show();
}

function select(name) {
  if (state.selected === name) return;
  state.selected = name;
  localStorage.setItem("trs.selected", name);
  renderList();
  sections[state.section].show();
}

// ---------- connection list (column 2) ----------

function connCard(c) {
  const m = state.metrics.get(c.name);
  const s = state.specs[c.name];
  const os = osShort(c.name);
  const line = [c.group, ...(c.tags || [])].filter(Boolean).join(" · ") || c.destination;
  let third = null;
  if (m && state.connected.has(c.name)) {
    third = h("div", { class: "stats" }, h("span", {}, "CPU", h("b", {}, m.cpu_percent.toFixed(0) + "%")), h("span", {}, "Memory", h("b", {}, m.mem_percent.toFixed(0) + "%")));
  } else if (s && s.os_name) {
    third = h("div", { class: "line" }, [s.os_name, s.cpus ? `${s.cpus} cores` : null, s.disk_percent ? `Disk ${s.disk_percent.toFixed(0)}%` : null].filter(Boolean).join(" · "));
  } else if (line !== c.destination) {
    third = h("div", { class: "line mono", style: "font-size:11.5px" }, c.destination);
  }
  return h("div", {
    class: "conn" + (c.name === state.selected ? " selected" : ""),
    title: `${c.destination} — double-click for a terminal`,
    onclick: () => select(c.name),
    ondblclick: () => openTerminal(c.name),
  },
  osBadge(c.name),
  h("div", { class: "meta" },
    h("div", { class: "title" }, h("span", { class: "t" }, c.name + (os ? ` · ${os}` : "")), c.favorite ? icon("star", "star") : null),
    h("div", { class: "line" }, line),
    third),
  state.connected.has(c.name) ? h("span", { class: "ago" }, "Live") : null);
}

function renderList() {
  const q = $("#search").value.toLowerCase();
  const list = $("#conn-list");
  const shown = state.conns.filter((c) =>
    !q || [c.name, c.destination, c.group || "", (c.tags || []).join(" "), c.notes || "", osShort(c.name)].join(" ").toLowerCase().includes(q));
  if (!state.conns.length) {
    fill(list, h("div", { class: "empty-state" }, icon("server"), h("h2", {}, "No connections yet"),
      h("div", {}, "Add a server or import the hosts from ~/.ssh/config."),
      h("div", { class: "row", style: "justify-content:center" },
        h("button", { class: "primary", onclick: () => editConnection(null) }, "New connection"),
        h("button", { onclick: importSsh }, "Import"))));
    return;
  }
  const favs = shown.filter((c) => c.favorite);
  const rest = shown.filter((c) => !c.favorite);
  const group = (title, ic, items) => items.length ? [
    h("div", { class: "group-title" }, icon(ic, ic === "star" ? "star" : ""), title, h("span", { class: "count" }, String(items.length))),
    h("div", { class: "cards-group" }, items.map(connCard)),
  ] : [];
  fill(list,
    group("Favorites", "star", favs),
    group(favs.length ? "All Connections" : "Connections", "list", rest),
    !shown.length ? h("div", { class: "empty" }, "No match.") : null);
  updateNavCounts();
}

// ---------- sections (column 1) ----------

const NAV = {
  main: [
    ["connections", "Connections", "server"],
    ["terminal", "Terminal", "terminal"],
    ["files", "Files", "folder"],
    ["containers", "Containers", "box"],
    ["services", "Services", "gears"],
    ["many", "Run on Many", "fan"],
  ],
  more: [
    ["logs", "Logs", "scroll"],
    ["network", "Network Monitor", "activity"],
    ["security", "Security", "shield"],
    ["keys", "Keys", "key"],
    ["snippets", "Snippets", "code"],
    ["agents", "AI Agents", "bot"],
    ["sync", "Sync", "cloud"],
    ["settings", "Settings", "gear"],
    ["about", "About", "info"],
  ],
};
// Sections that work on the selected connection show the connection list.
const WITH_LIST = new Set(["connections", "files", "containers", "services", "network", "security"]);

function buildNav() {
  for (const [where, items] of [["#nav-main", NAV.main], ["#nav-more", NAV.more]]) {
    fill($(where), items.map(([key, label, ic]) => h("button", {
      class: "nav-item", "data-section": key, title: label, onclick: () => go(key),
    }, icon(ic), h("span", { class: "label" }, label), h("span", { class: "count" }))));
  }
  const tog = $("#nav-more-toggle");
  tog.setAttribute("aria-expanded", localStorage.getItem("trs.more") === "0" ? "false" : "true");
  tog.addEventListener("click", () => {
    const open = tog.getAttribute("aria-expanded") !== "true";
    tog.setAttribute("aria-expanded", String(open));
    localStorage.setItem("trs.more", open ? "1" : "0");
  });
}
function updateNavCounts() {
  const n = terms().filter((t) => !t.ended).length;
  const el = $('.nav-item[data-section="terminal"] .count');
  if (el) el.textContent = n ? String(n) : "";
}

const views = {};
function view(key) {
  if (!views[key]) {
    views[key] = h("div", { class: "view", "data-view": key });
    $("#views").append(views[key]);
  }
  return views[key];
}
function head(title, actions = []) {
  fill($("#main-title"), title);
  fill($("#main-actions"), actions);
}

function go(key) {
  const prev = state.section;
  if (prev !== key && sections[prev].hide) sections[prev].hide();
  state.section = key;
  for (const b of document.querySelectorAll(".nav-item")) b.classList.toggle("on", b.dataset.section === key);
  $("#app").classList.toggle("no-list", !WITH_LIST.has(key));
  for (const [k, v] of Object.entries(views)) v.classList.toggle("active", k === key);
  view(key).classList.add("active");
  status("");
  sections[key].show();
}

/** Shown in place of a connection page when nothing is selected. */
function needConnection(v, what) {
  head("");
  fill(v, h("div", { class: "empty-state" }, icon("server"), h("h2", {}, "No connection selected"), h("div", {}, `Choose a server on the left to see its ${what}.`)));
}

// ---------- connection detail ----------

const detail = {
  timer: null,
  quotaTimer: null,
  busy: false,
  hist: { cpu: [], rx: [], tx: [] },
  name: null,
  quota: null,
  range: "24h",
  mount: null,
  els: {},

  show() {
    const v = view("connections");
    const c = conn(state.selected);
    if (!c) { this.stop(); return needConnection(v, "details"); }
    if (this.name !== c.name) { this.stop(); this.hist = { cpu: [], rx: [], tx: [] }; this.quota = null; this.name = c.name; }
    this.render();
  },
  hide() { this.stop(); },
  stop() {
    clearInterval(this.timer); this.timer = null;
    clearInterval(this.quotaTimer); this.quotaTimer = null;
    clearTimeout(this.tunnelTimer); this.tunnelTimer = null;
    clearTimeout(this.pastTimer); this.pastTimer = null;
  },
  start() {
    if (!this.timer) { this.tick(); this.timer = setInterval(() => this.tick(), 2000); }
    if (!this.quotaTimer && (conn(this.name) || {}).quota) { this.loadQuota(); this.quotaTimer = setInterval(() => this.loadQuota(), 60000); }
  },

  render() {
    const c = conn(this.name);
    if (!c) return;
    const v = view("connections");
    const live = state.connected.has(c.name);
    head(h("span", { class: "faint", style: "font-weight:500" }, c.group ? `${c.group} / ${c.name}` : c.name), [
      h("button", { class: "ghost", title: "Edit", onclick: () => editConnection(c) }, icon("edit"), "Edit"),
    ]);
    const tile = (label, ic, fn, main) => h("button", { class: "tile" + (main ? " main" : ""), onclick: fn }, icon(ic, "xl"), label);
    const os = osShort(c.name);
    const heroCard = h("div", { class: "card hero-card" },
      h("div", { class: "hero-top" },
        h("div", { class: "name" }, h("span", {}, c.name), os ? h("span", { class: "sep" }, "·") : null, os ? h("span", {}, os) : null,
          h("button", { class: "star-btn" + (c.favorite ? " on" : ""), title: c.favorite ? "Remove from favorites" : "Add to favorites",
            onclick: () => setFlag(c, "favorite", !c.favorite) }, icon("star", "lg star"))),
        h("span", { class: "spacer" }),
        live ? h("span", { class: "pill ok" }, "Connected") : h("span", { class: "pill" }, "Not connected"),
        live ? h("button", { class: "warn", onclick: () => disconnect(c.name) }, icon("power"), "Disconnect")
             : h("button", { class: "primary", onclick: () => connectOnly(c.name) }, icon("power"), "Connect")),
      h("div", { class: "hero-sub" },
        h("span", { class: "dest selectable" }, c.destination),
        c.identity_file ? h("span", { class: "key", title: "Key login: " + c.identity_file }, icon("key")) : null,
        c.proxy_jump ? h("span", { class: "chip", title: "Jump host" }, icon("link"), c.proxy_jump) : null,
        c.group ? h("span", { class: "chip" }, c.group) : null,
        ...(c.tags || []).map((t) => h("span", { class: "chip" }, t))),
      h("div", { class: "tiles" },
        tile("Terminal", "terminal", () => openTerminal(c.name), true),
        tile("Files", "folder", () => go("files")),
        tile("Containers", "box", () => go("containers")),
        tile("Logs", "scroll", () => go("logs"))));

    this.els.monitor = h("div", { class: "card" });
    this.els.past = h("div", { class: "card" });
    this.els.specs = h("div", { class: "card" });
    this.els.tasks = h("div", { class: "card" });
    this.els.tunnels = h("div", { class: "card" });
    const settings = h("div", { class: "card" },
      h("div", { class: "card-head" }, icon("gear"), h("h2", {}, "Settings")),
      h("div", { class: "grid2" },
        this.flagRow(c, "Favorite", "favorite", "Show at the top of the list"),
        this.flagRow(c, "AI agents may use this server", "agent_allowed", "Approved agents can run commands here through the Agent Bridge"),
        c.agent_allowed ? this.accessRow(c) : null,
        h("div", { class: "kv-row", title: "Kept in your system's password store from the next login on. Off deletes it." },
          h("span", { class: "k" }, "Keep the login password"),
          h("label", { class: "switch", style: "margin-left:auto" }, h("input", { type: "checkbox", checked: c.save_password, onchange: async (e) => {
            const value = e.target.checked;
            try {
              await call("set_save_password", { name: c.name, value });
              if (value) toast("The password you type at the next login is kept in your system's password store.");
            } catch (x) { toast(x.message, "bad"); }
            await loadConnections();
          } }))),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Alerts"), h("span", { class: "v" }, alertsText(c.alerts)),
          h("button", { class: "small", onclick: () => editAlerts(c) }, "Change")),
        this.flagRow(c, "Scheduled network checks", "netcheck", "Checked by `termirustin net watch`"),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Traffic quota"), h("span", { class: "v" }, c.quota ? `${c.quota.limit_gb} GB / month, resets day ${c.quota.reset_day}` : "—")),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Private key"), h("span", { class: "v mono", title: c.identity_file || "" }, c.identity_file ? baseName(c.identity_file) : "agent / default keys / password")),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Notes"), h("span", { class: "v" }, c.notes || "—"))),
      h("div", { class: "row", style: "margin-top:14px" },
        h("button", { onclick: () => editConnection(c) }, icon("edit"), "Edit"),
        h("button", { onclick: () => installKey(c), title: "Generate a key if needed, install it on the server and use it from now on" }, icon("key"), "Use key login"),
        h("span", { class: "spacer" }),
        h("button", { class: "danger", onclick: () => deleteConnection(c) }, icon("trash"), "Delete")));

    fill(v, h("div", { class: "page narrow" }, heroCard, this.els.monitor, this.els.past, this.els.specs, this.els.tunnels, this.els.tasks, settings));
    this.renderMonitor();
    this.renderSpecs();
    this.renderTasks();
    this.loadTunnels();
    if (live) this.start(); else this.stop();
    this.loadPast();
  },

  flagRow(c, label, key, hint) {
    return h("div", { class: "kv-row", title: hint },
      h("span", { class: "k" }, label),
      h("label", { class: "switch", style: "margin-left:auto" }, h("input", { type: "checkbox", checked: c[key], onchange: (e) => setFlag(c, key, e.target.checked) })));
  },

  accessRow(c) {
    const levels = [["full", "Every command"], ["ask", "Ask if destructive"], ["read-only", "No commands"]];
    return h("div", { class: "kv-row", title: "Destructive commands are recognised by a list of well-known ones: this prevents accidents, it is not a sandbox." },
      h("span", { class: "k" }, "Agents may run"),
      h("select", { style: "margin-left:auto; min-width:0", "aria-label": "Agents may run", onchange: async (e) => {
        try { await call("set_agent_access", { name: c.name, level: e.target.value }); } catch (x) { toast(x.message, "bad"); }
        await loadConnections();
      } }, levels.map(([value, label]) => h("option", { value, selected: c.agent_access === value }, label))));
  },

  async loadTunnels() {
    clearTimeout(this.tunnelTimer);
    const el = this.els.tunnels;
    const name = this.name;
    let list;
    try { list = await call("tunnels_list", { name }); } catch (e) { fill(el, h("div", { class: "alert bad" }, e.message)); return; }
    // Another server, or another section, was opened in the meantime.
    if (el !== this.els.tunnels || state.section !== "connections") return;
    // Redraw only what changed, so a button does not vanish under a click.
    const shown = JSON.stringify(list);
    if (el.dataset.shown !== shown) { el.dataset.shown = shown; this.renderTunnels(el, name, list); }
    if (list.some((t) => t.status)) {
      clearTimeout(this.tunnelTimer);
      this.tunnelTimer = setTimeout(() => this.loadTunnels(), 2000);
    }
  },

  renderTunnels(el, name, list) {
    const run = async (cmd, rule) => {
      const done = call(cmd, { name, rule });
      if (cmd === "tunnel_start") this.loadTunnels(); // shows "Connecting"
      try {
        await done;
        if (cmd === "tunnel_start" && !state.connected.has(name)) {
          await syncConnected();
          if (name === this.name && state.section === "connections") return this.render();
        }
      } catch (e) { toast(e.message, "bad"); }
      if (name === this.name) this.loadTunnels();
    };
    const pill = (s) => {
      if (!s) return h("span", { class: "pill" }, "Off");
      if (s.state === "active") return h("span", { class: "pill ok" }, `On, port ${s.port}`);
      if (s.state === "connecting") return h("span", { class: "pill info" }, "Connecting");
      if (s.state === "waiting") return h("span", { class: "pill warn", title: s.error }, "Trying again soon");
      return h("span", { class: "pill bad", title: s.error }, "Stopped");
    };
    const about = {
      local: (t) => [`${t.listen} on this computer`, `to ${t.target} from the server`],
      remote: (t) => [`${t.listen} on the server`, `to ${t.target} from this computer`],
      dynamic: (t) => [`${t.listen} on this computer`, "SOCKS5 proxy through the server"],
    };
    fill(el,
      h("div", { class: "card-head" }, icon("link"), h("h2", {}, "Tunnels"), h("span", { class: "spacer" }),
        h("button", { class: "small", onclick: () => addTunnel(name) }, icon("plus"), "Add tunnel")),
      list.length ? null : h("div", { class: "empty" }, "No port forwarding for this server yet."),
      list.map((t) => {
        const [from, to] = about[t.kind](t);
        const on = t.status && t.status.state !== "failed";
        return h("div", { class: "task tunnel" },
          h("div", { style: "flex:1; min-width:0" }, h("div", { class: "t selectable" }, from),
            h("div", { class: "d selectable" }, to, t.public ? h("span", { class: "badge warn", style: "margin-left:8px", title: "Not limited to the computer that listens" }, "Open to other computers") : null),
            t.status && t.status.error ? h("div", { class: "d" }, t.status.error) : null),
          pill(t.status),
          h("button", { class: "small" + (on ? "" : " primary"), onclick: () => run(on ? "tunnel_stop" : "tunnel_start", t.rule) }, on ? "Stop" : "Start"),
          h("button", { class: "ghost icon", title: "Delete this tunnel", "aria-label": "Delete this tunnel", onclick: async () => {
            if (on && !(await dialog.ask(`Stop and delete the tunnel ${t.rule}?`, { title: "Delete tunnel", kind: "warning" }))) return;
            run("tunnel_remove", t.rule);
          } }, icon("trash")));
      }));
  },

  renderMonitor() {
    const el = this.els.monitor;
    if (!el) return;
    const name = this.name;
    const m = state.metrics.get(name);
    const live = state.connected.has(name);
    const headRow = (extra) => h("div", { class: "card-head" }, icon("activity"), h("h2", {}, "Real-time Monitor"), h("span", { class: "spacer" }), extra);
    if (!live || !m) {
      fill(el, headRow(live ? h("span", { class: "pill info" }, "Loading") : null),
        h("div", { class: "empty" }, live ? "Reading the first sample…" : "Connect to see live CPU, memory, load and network.",
          live ? null : h("div", { style: "margin-top:10px" }, h("button", { class: "primary", onclick: () => connectOnly(name) }, "Connect"))));
      return;
    }
    const worst = Math.max(m.cpu_percent, m.mem_percent, m.disk_percent);
    const health = worst >= 90 ? h("span", { class: "pill bad" }, "Under pressure") : worst >= 75 ? h("span", { class: "pill warn" }, "Busy") : h("span", { class: "pill ok" }, "Healthy");
    const loadPct = Math.min(100, (m.load[0] / Math.max(1, m.cpus)) * 100);
    const legendRow = (sw, k, v) => h("div", { class: "r" }, h("span", {}, sw ? h("i", { class: "sw", style: `background:${sw}` }) : null, k), h("b", {}, v));
    const cssVar = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
    const blue = cssVar("--primary"), teal = cssVar("--teal"), purple = cssVar("--purple"), orange = cssVar("--orange");
    const col = (p, base) => (p >= 90 ? cssVar("--red") : p >= 75 ? orange : base);
    fill(el,
      headRow(h("div", { class: "row nowrap" }, health, h("span", { class: "pill ok plain", title: "Sampled every 2 seconds" }, "● LIVE 2s"))),
      h("div", { class: "rings" },
        h("div", { class: "ring" }, ringSvg(m.cpu_percent, col(m.cpu_percent, blue), m.cpu_percent.toFixed(0), "%"),
          h("div", { class: "legend" }, h("div", { class: "t" }, "CPU"), legendRow(blue, "cores", String(m.cpus)), legendRow(null, "uptime", duration(m.uptime_secs)))),
        h("div", { class: "ring" }, ringSvg(m.mem_percent, col(m.mem_percent, teal), m.mem_percent.toFixed(0), "%"),
          h("div", { class: "legend" }, h("div", { class: "t" }, "Memory"), legendRow(teal, "used", bytes(m.mem_used_kb * 1024)), legendRow(null, "of", bytes(m.mem_total_kb * 1024)), legendRow(null, "swap", m.swap_percent.toFixed(0) + "%"))),
        h("div", { class: "ring" }, ringSvg(loadPct, col(loadPct, purple), m.load[0].toFixed(2), ""),
          h("div", { class: "legend" }, h("div", { class: "t" }, "Load"), h("div", { class: "r" }, `of ${m.cpus} cores`), legendRow(null, "5m", m.load[1].toFixed(2)), legendRow(null, "15m", m.load[2].toFixed(2))))),
      h("div", { class: "charts" },
        h("div", {},
          h("div", { class: "chart-head" }, h("b", {}, "CPU"), h("span", { class: "r" }, m.cpu_percent.toFixed(1) + "%")),
          h("div", { class: "chart", html: areaChart([this.hist.cpu], 100, [blue]) + '<span class="lbl" style="top:6px">100%</span><span class="lbl" style="bottom:4px">0%</span>' })),
        h("div", {},
          h("div", { class: "chart-head" }, h("b", {}, "Network"), h("span", { class: "r" }, `↓ ${bytes(m.rx_bytes_per_sec)}/s  ↑ ${bytes(m.tx_bytes_per_sec)}/s`)),
          h("div", { class: "chart", html: mirrorChart(this.hist.rx, this.hist.tx, blue, purple) + `<span class="lbl" style="top:6px">↓ ${bytes(Math.max(1, ...this.hist.rx))}/s</span><span class="lbl" style="bottom:4px">↑ ${bytes(Math.max(1, ...this.hist.tx))}/s</span>` }))),
      (m.disks && m.disks.length ? m.disks : [{ mount: "/", percent: m.disk_percent, used_kb: m.disk_used_kb, total_kb: m.disk_total_kb }]).map((d, i) =>
        h("div", { class: "kv-row", style: i ? "" : "margin-top:12px" }, h("span", { class: "k" }, "Disk " + d.mount),
          h("div", { class: "inline-bar", style: "flex:1; margin-left:20px" }, h("div", { class: barCls(d.percent) }, h("i", { style: `width:${d.percent}%` })),
            h("span", { class: "mono" }, `${bytes(d.used_kb * 1024)} / ${bytes(d.total_kb * 1024)}`), h("b", { class: "mono" }, d.percent.toFixed(0) + "%")))),
      this.quota ? h("div", { class: "kv-row" }, h("span", { class: "k" }, "Traffic this period"),
        h("div", { class: "inline-bar", style: "flex:1; margin-left:20px" }, h("div", { class: barCls(this.quota.percent) }, h("i", { style: `width:${Math.min(100, this.quota.percent)}%` })),
          h("span", { class: "mono" }, `${(this.quota.used_bytes / 1e9).toFixed(1)} / ${(this.quota.limit_bytes / 1e9).toFixed(0)} GB`), h("b", { class: "mono" }, this.quota.percent.toFixed(0) + "%"))) : null,
      m.in_container ? h("div", { class: "hint", style: "margin-top:8px" }, "Figures are for the container this shell runs in (cgroup limits).") : null);
  },

  /** The stored CPU, memory and disk use; needs no connection. */
  async loadPast() {
    clearTimeout(this.pastTimer);
    const el = this.els.past, name = this.name, range = this.range;
    let data = null, error = null;
    try { data = await call("metrics_history", { name, range }); } catch (e) { error = e.message; }
    // Another server, range or section was opened in the meantime.
    if (el !== this.els.past || range !== this.range || state.section !== "connections") return;
    this.renderPast(el, conn(name), data, error);
    clearTimeout(this.pastTimer);
    // Not while a value is being read off, or a disk picked.
    const refresh = () => {
      if (el.querySelector(".chart:hover, .chart:focus, select:focus")) this.pastTimer = setTimeout(refresh, 5000);
      else this.loadPast();
    };
    this.pastTimer = setTimeout(refresh, 60000);
  },

  renderPast(el, c, data, error) {
    if (!c) return;
    const ranges = h("div", { class: "seg", role: "group", "aria-label": "Period" }, ["1h", "24h", "7d"].map((r) =>
      h("button", { class: r === this.range ? "on" : "", "aria-pressed": String(r === this.range), onclick: () => { this.range = r; this.loadPast(); } }, r)));
    const top = h("div", { class: "card-head" }, icon("history"), h("h2", {}, "History"), h("span", { class: "spacer" }), ranges);
    if (error) return fill(el, top, h("div", { class: "alert bad" }, error));
    const why = data.recording ? null
      : c.alerts ? "This app is not recording: checking servers in the background is off in Settings."
      : "Only servers with alerts are recorded, once a minute while this app is open.";
    const fix = !why ? null : c.alerts ? h("button", { class: "small", onclick: () => go("settings") }, "Open Settings")
      : h("button", { class: "small", onclick: () => editAlerts(c) }, "Set alerts");
    if (!data.total) {
      return fill(el, top, h("div", { class: "empty" }, why || "Nothing recorded in this period yet. A point is added every minute while this app is open.",
        fix ? h("div", { style: "margin-top:10px" }, fix) : null));
    }
    // The fullest disk, unless another one was picked.
    const mounts = Object.keys(data.total.disks).sort((a, b) => data.total.disks[b].peak - data.total.disks[a].peak);
    const mount = mounts.includes(this.mount) ? this.mount : mounts[0];
    const limits = c.alerts || {};
    const parts = [
      { title: "CPU", color: "--primary", limit: limits.cpu, get: (b) => b.cpu },
      { title: "Memory", color: "--teal", limit: limits.memory, get: (b) => b.mem },
      mount !== undefined && { title: "Disk", color: "--cyan", limit: limits.disk, get: (b) => b.disks[mount],
        extra: mounts.length > 1
          ? h("select", { "aria-label": "Disk", onchange: (e) => { this.mount = e.target.value; this.renderPast(el, conn(c.name), data, null); } }, mounts.map((m) => h("option", { value: m, selected: m === mount }, m)))
          : h("span", { class: "faint" }, mount) },
    ].filter(Boolean);
    const when = (t) => new Date(t * 1000).toLocaleString([], this.range === "1h" ? { timeStyle: "short" } : { weekday: "short", hour: "2-digit", minute: "2-digit" });
    const both = (s) => (s ? `avg ${s.avg.toFixed(0)}% · peak ${s.peak.toFixed(0)}%` : "—");
    const charts = parts.map((p) => pastChart(data, p, when, both, (i) => charts.forEach((x) => x.point(i))));
    const table = h("details", { class: "past-table", open: this.pastOpen, ontoggle: (e) => { this.pastOpen = e.target.open; } },
      h("summary", {}, "Show as a table"),
      h("div", { class: "scroll" }, h("table", {},
        h("thead", {}, h("tr", {}, ["From", ...parts.map((p) => p.title)].map((x) => h("th", {}, x)))),
        h("tbody", {}, data.buckets.slice().reverse().map((b) => h("tr", {}, h("td", { class: "faint" }, when(b.t)), parts.map((p) => h("td", {}, both(p.get(b))))))))));
    const scroll = (el.querySelector(".past-table .scroll") || {}).scrollTop || 0;
    fill(el, top, h("div", { class: "charts past", style: "margin-top:0" }, charts.map((x) => x.el)),
      h("div", { class: "hint", style: "margin-top:8px" }, "Line: average. Shaded: up to the highest value. Dashed: your alert limit. Gaps: not checked."),
      why ? h("div", { class: "row", style: "margin-top:8px" }, h("span", { class: "hint", style: "flex:1" }, why), fix) : null,
      table);
    table.querySelector(".scroll").scrollTop = scroll;
  },

  renderSpecs() {
    const el = this.els.specs;
    if (!el) return;
    const name = this.name;
    const s = state.specs[name];
    const m = state.metrics.get(name);
    const kv = (k, v, small) => h("div", { class: "kv-row" }, h("span", { class: "k" }, k), h("span", { class: "v" }, v || "—", small ? h("small", {}, small) : null));
    fill(el,
      h("div", { class: "card-head" }, icon("cpu"), h("h2", {}, "Server Specs"), h("span", { class: "spacer" }),
        s ? h("span", { class: "faint" }, "Updated " + ago(s.fetched)) : null,
        h("button", { class: "ghost icon", title: "Refresh", onclick: async () => {
          try { saveSpecs(name, await call("server_specs", { name })); markConnected(name); this.renderSpecs(); renderList(); }
          catch (e) { toast(e.message, "bad"); }
        } }, icon("refresh"))),
      !s ? h("div", { class: "empty" }, "Shown after the first connection.") :
        h("div", { class: "grid2" },
          kv("System", s.os_name, s.arch),
          kv("Uptime", m ? duration(m.uptime_secs) : null),
          kv("Hostname", s.hostname),
          kv("CPU", s.cpu_model ? s.cpu_model.replace(/\(R\)|\(TM\)|CPU /g, "").replace(/\s+/g, " ") : s.arch, s.cpus ? `${s.cpus} cores` : ""),
          kv("Memory", s.mem_total_kb ? bytes(s.mem_total_kb * 1024) : null),
          kv("Virtualization", s.virtualization && s.virtualization !== "none" ? s.virtualization : "none / bare metal"),
          kv("Kernel", s.kernel),
          kv("Disk /", m ? `${bytes(m.disk_used_kb * 1024)} of ${bytes(m.disk_total_kb * 1024)}` : null)));
  },

  async renderTasks() {
    const el = this.els.tasks;
    if (!el) return;
    const name = this.name;
    let history = [];
    try { history = await call("net_history", { name }); } catch (_) {}
    if (name !== this.name || el !== this.els.tasks) return;
    const last = history[history.length - 1];
    const c = conn(name);
    const bad = last && ((last.errors && last.errors.length) || (last.remote_ping && last.remote_ping.loss_percent > 5) || (last.local_ping && last.local_ping.loss_percent > 5));
    fill(el,
      h("div", { class: "card-head" }, icon("activity"), h("h2", {}, "Monitoring Tasks"), h("span", { class: "spacer" }),
        h("button", { class: "link", onclick: () => go("network") }, "Open Network Monitor")),
      h("div", { class: "task" },
        h("div", { class: "ic" + (bad ? " bad" : "") }, icon("wave")),
        h("div", { style: "flex:1; min-width:0" },
          h("div", { class: "t" }, "Network path"),
          h("div", { class: "d" }, last
            ? `Tested ${ago(last.time)} · Latency ${fmtN(last.ssh_rtt_ms, "ms")} · Down ${fmtN(last.down_mbps, "Mbit/s", 0)} · Up ${fmtN(last.up_mbps, "Mbit/s", 0)}`
            : "Not tested yet.")),
        last ? (bad ? h("span", { class: "pill warn" }, "Issues") : h("span", { class: "pill ok" }, "Healthy")) : null),
      h("div", { class: "task" },
        h("div", { class: "ic" }, icon("clock")),
        h("div", { style: "flex:1" }, h("div", { class: "t" }, "Scheduled checks"),
          h("div", { class: "d" }, c && c.netcheck ? "On: `termirustin net watch` checks this server on its schedule." : "Off for this server.")),
        h("span", { class: "pill" + (c && c.netcheck ? " ok" : "") }, c && c.netcheck ? "On" : "Off")));
  },

  async tick() {
    if (this.busy) return;
    this.busy = true;
    const name = this.name;
    try {
      const { metrics: m, alerts } = await call("monitor_sample", { name });
      for (const a of alerts || []) toast(`${name}: ${a.text}`, a.raised ? "bad" : "ok");
      if (name === this.name) {
        for (const [k, v] of [["cpu", m.cpu_percent], ["rx", m.rx_bytes_per_sec], ["tx", m.tx_bytes_per_sec]]) {
          this.hist[k].push(v); if (this.hist[k].length > 90) this.hist[k].shift();
        }
        state.metrics.set(name, m);
        if (state.specs[name]) { state.specs[name].disk_percent = m.disk_percent; }
        markConnected(name);
        this.renderMonitor();
        if (this.hist.cpu.length === 1 || this.hist.cpu.length % 15 === 0) this.renderSpecs();
        renderList();
      }
    } catch (e) {
      this.stop();
      state.connected.delete(name);
      toast(`${name}: ${e.message}`, "bad");
      this.render();
      renderList();
    }
    this.busy = false;
  },
  async loadQuota() {
    const name = this.name;
    let quota = null;
    try { quota = await call("quota_status", { name }); } catch (_) {}
    if (name === this.name) this.quota = quota;
  },
};

function ringSvg(pct, color, center, unit) {
  const r = 31, c = 2 * Math.PI * r, p = Math.max(0, Math.min(100, pct || 0));
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 74 74");
  s.innerHTML = `<circle class="track" cx="37" cy="37" r="${r}" fill="none" stroke-width="7"/>
    <circle cx="37" cy="37" r="${r}" fill="none" stroke="${color}" stroke-width="7" stroke-linecap="round"
      stroke-dasharray="${(c * p) / 100} ${c}" transform="rotate(-90 37 37)"/>
    <text x="37" y="42" text-anchor="middle"><tspan class="val">${center}</tspan>${unit ? `<tspan class="unit" dx="1">${unit}</tspan>` : ""}</text>`;
  return s;
}
function pathFor(values, max, w, hgt, top, invert = false) {
  if (!values.length) return { line: "", area: "" };
  const n = Math.max(values.length, 2);
  const pts = values.map((v, i) => {
    const x = (i / (n - 1)) * w;
    const k = Math.min(1, v / max);
    const y = invert ? top + k * hgt : top + hgt - k * hgt;
    return [x, y];
  });
  const line = pts.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`).join("");
  const base = invert ? top : top + hgt;
  const area = `${line}L${pts[pts.length - 1][0].toFixed(1)},${base}L0,${base}Z`;
  return { line, area };
}
function areaChart(series, max, colors) {
  const w = 400, hgt = 100;
  let out = `<svg viewBox="0 0 ${w} ${hgt}" preserveAspectRatio="none">`;
  out += `<line x1="0" x2="${w}" y1="${hgt * 0.25}" y2="${hgt * 0.25}" stroke="currentColor" stroke-opacity=".12" stroke-dasharray="3 4"/>`;
  out += `<line x1="0" x2="${w}" y1="${hgt * 0.5}" y2="${hgt * 0.5}" stroke="currentColor" stroke-opacity=".08" stroke-dasharray="3 4"/>`;
  series.forEach((vals, i) => {
    const { line, area } = pathFor(vals, max, w, hgt - 8, 8);
    out += `<path d="${area}" fill="${colors[i]}" fill-opacity=".16"/><path d="${line}" fill="none" stroke="${colors[i]}" stroke-width="1.8" vector-effect="non-scaling-stroke"/>`;
  });
  return out + "</svg>";
}
function mirrorChart(down, up, c1, c2) {
  const w = 400, hgt = 100, mid = 50;
  const max = Math.max(1, ...down, ...up);
  const a = pathFor(down, max, w, mid - 6, 6);
  const b = pathFor(up, max, w, mid - 6, mid, true);
  return `<svg viewBox="0 0 ${w} ${hgt}" preserveAspectRatio="none">
    <line x1="0" x2="${w}" y1="${mid}" y2="${mid}" stroke="currentColor" stroke-opacity=".15"/>
    <path d="${a.area}" fill="${c1}" fill-opacity=".16"/><path d="${a.line}" fill="none" stroke="${c1}" stroke-width="1.8" vector-effect="non-scaling-stroke"/>
    <path d="${b.area}" fill="${c2}" fill-opacity=".14"/><path d="${b.line}" fill="none" stroke="${c2}" stroke-width="1.8" vector-effect="non-scaling-stroke"/></svg>`;
}
/**
 * One stored percentage over time. `onPoint(i)` is called with the bucket
 * under the pointer, or null, so that all charts show the same moment.
 */
function pastChart(data, part, when, both, onPoint) {
  const { since, until, buckets, step } = data;
  const x = (b) => Math.max(0, Math.min(100, ((b.t + step / 2 - since) / (until - since)) * 100));
  const y = (v) => 96 - Math.max(0, Math.min(100, v)) * 0.92;
  // Checks can be further apart than a bucket is long; only a clearly longer
  // pause than usual is a gap.
  const pauses = buckets.slice(1).map((b, i) => b.t - buckets[i].t).sort((a, b) => a - b);
  const gap = Math.max(step, pauses[Math.floor(pauses.length / 2)] || 0) * 2.5;
  const runs = [];
  let before = null;
  for (const b of buckets) {
    const s = part.get(b);
    if (!s) { before = null; continue; }
    if (!before || b.t - before.t > gap) runs.push([]);
    runs[runs.length - 1].push([x(b), s]);
    before = b;
  }
  const color = getComputedStyle(document.documentElement).getPropertyValue(part.color).trim();
  const at = (px, v) => `${px.toFixed(2)},${y(v).toFixed(2)}`;
  let svg = `<svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">`;
  for (const v of [0, 50, 100]) svg += `<line x1="0" x2="100" y1="${y(v)}" y2="${y(v)}" stroke="currentColor" stroke-opacity=".1" vector-effect="non-scaling-stroke"/>`;
  if (part.limit) svg += `<line class="limit" x1="0" x2="100" y1="${y(part.limit)}" y2="${y(part.limit)}" stroke="currentColor" stroke-opacity=".55" stroke-dasharray="4 4" vector-effect="non-scaling-stroke"/>`;
  for (const r of runs) {
    // A point on its own is drawn as a dot.
    const line = r.length > 1 ? "M" + r.map(([px, s]) => at(px, s.avg)).join("L") : `M${at(r[0][0], r[0][1].avg)}h.01`;
    const band = "M" + [...r.map(([px, s]) => at(px, s.peak)), ...r.slice().reverse().map(([px, s]) => at(px, s.avg))].join("L") + "Z";
    svg += `<path d="${band}" fill="${color}" fill-opacity=".2"/><path class="line" d="${line}" fill="none" stroke="${color}" stroke-width="${r.length > 1 ? 2 : 5}" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke"/>`;
  }
  svg += "</svg>";
  const rest = both(part.get(data.total));
  const readout = h("span", { class: "r" }, rest);
  const cross = h("i", { class: "cross", hidden: true });
  const plot = h("div", { class: "chart", tabindex: 0, role: "img", "aria-label": `${part.title}: ${rest}`,
    html: svg + '<span class="lbl" style="top:6px">100%</span><span class="lbl" style="bottom:4px">0%</span>' });
  plot.append(cross);
  let shown = null;
  const nearest = (px) => buckets.reduce((best, b, i) => (Math.abs(x(b) - px) < Math.abs(x(buckets[best]) - px) ? i : best), 0);
  plot.addEventListener("pointermove", (e) => { const r = plot.getBoundingClientRect(); onPoint(nearest(((e.clientX - r.left) / r.width) * 100)); });
  plot.addEventListener("pointerleave", () => onPoint(null));
  plot.addEventListener("focus", () => { if (plot.matches(":focus-visible")) onPoint(buckets.length - 1); });
  plot.addEventListener("blur", () => onPoint(null));
  plot.addEventListener("keydown", (e) => {
    const move = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!move) return;
    e.preventDefault();
    onPoint(shown === null ? buckets.length - 1 : Math.max(0, Math.min(buckets.length - 1, shown + move)));
  });
  return {
    el: h("div", {}, h("div", { class: "chart-head" }, h("b", {}, part.title), part.extra || null, readout), plot,
      h("div", { class: "span" }, h("span", {}, when(since)), h("span", {}, "now"))),
    point(i) {
      shown = i;
      cross.hidden = i === null;
      if (i !== null) cross.style.left = x(buckets[i]) + "%";
      readout.textContent = i === null ? rest : `${when(buckets[i].t)} · ${both(part.get(buckets[i]))}`;
    },
  };
}
function barCls(p) { return p >= 90 ? "bar bad" : p >= 75 ? "bar warn" : "bar"; }
const fmtN = (v, unit, d = 1) => (v === null || v === undefined ? "—" : `${v.toFixed(d)} ${unit}`);

const ALERT_PARTS = [["cpu", "CPU"], ["memory", "Memory"], ["disk", "Disks"]];
function alertsText(a) {
  const on = ALERT_PARTS.filter(([k]) => a && a[k]);
  return on.length ? on.map(([k, label]) => `${label} ${a[k]}%`).join(" · ") : "Off";
}
function editAlerts(c) {
  const fields = {};
  for (const [k] of ALERT_PARTS) fields[k] = h("input", { type: "number", min: 1, max: 100, step: 1, value: c.alerts ? c.alerts[k] || "" : 90, placeholder: "off", style: "width:90px" });
  const save = async (limits) => { await call("set_alerts", { name: c.name, limits }); await loadConnections(); };
  modal({
    title: `Alerts for ${c.name}`,
    body: h("div", { class: "form" },
      ALERT_PARTS.map(([k, label]) => [h("label", {}, label), h("div", { class: "row nowrap" }, fields[k], h("span", { class: "hint" }, "% or more"))]),
      h("div", { class: "hint full" }, "Leave a field empty to not watch it. The server is checked every minute while this app is open, and its history is kept for 7 days; Settings has more on how you are told. It needs a login that asks nothing: a key, a saved password, or a connection you have open.")),
    buttons: [
      { label: "Cancel" },
      c.alerts ? { label: "Turn off", action: () => save(null) } : null,
      { label: "Save", class: "primary", action: () => {
        const limits = {};
        for (const [k, label] of ALERT_PARTS) {
          const text = fields[k].value.trim();
          const n = Number(text);
          if (!fields[k].validity.valid || (text && !(Number.isInteger(n) && n >= 1 && n <= 100))) throw new Error(`${label}: enter a whole number from 1 to 100, or leave it empty`);
          if (text) limits[k] = n;
        }
        return save(limits);
      } },
    ].filter(Boolean),
  });
}
function addTunnel(name) {
  const KINDS = {
    local: { label: "Local: reach something behind the server", hint: "[address:]port:host:hostport. Connections to the port on this computer go to host:hostport, as the server sees it.", example: "8080:localhost:80" },
    remote: { label: "Remote: let the server reach something here", hint: "[address:]port:host:hostport. Connections to the port on the server go to host:hostport, as this computer sees it.", example: "9000:localhost:3000" },
    dynamic: { label: "SOCKS5 proxy through the server", hint: "[address:]port. Programs that use this proxy connect from the server.", example: "1080" },
  };
  const hint = h("div", { class: "hint full" });
  const spec = h("input", { class: "mono", spellcheck: "false" });
  const kind = h("select", { onchange: () => show() }, Object.entries(KINDS).map(([value, k]) => h("option", { value }, k.label)));
  const show = () => { fill(hint, KINDS[kind.value].hint); spec.placeholder = KINDS[kind.value].example; };
  show();
  modal({
    title: `Add a tunnel on ${name}`,
    body: h("div", { class: "form" }, h("label", {}, "Type"), kind, h("label", {}, "Rule"), spec, hint),
    buttons: [
      { label: "Cancel" },
      { label: "Add", class: "primary", action: async () => {
        await call("tunnel_add", { name, kind: kind.value, spec: spec.value.trim() });
        if (detail.name === name) detail.loadTunnels();
      } },
    ],
  });
}

async function connectOnly(name) {
  status(`Connecting to ${name}…`);
  try {
    await call("monitor_sample", { name });
    await markConnected(name);
    status("");
    if (state.section === "connections" && state.selected === name) detail.render();
  } catch (e) { status(""); toast(e.message, "bad"); }
}
async function disconnect(name) {
  const open = terms().filter((t) => t.conn === name && !t.ended).length;
  const tunnels = (await call("tunnels_list", { name }).catch(() => [])).filter((t) => t.status).length;
  const ends = [open ? `${open} open terminal${open > 1 ? "s" : ""}` : null, tunnels ? `${tunnels} tunnel${tunnels > 1 ? "s" : ""}` : null].filter(Boolean).join(" and ");
  if (ends && !(await dialog.ask(`Disconnect ${name}? ${ends} will end.`, { title: "Disconnect", kind: "warning" }))) return;
  try { await call("disconnect", { name }); } catch (e) { toast(e.message, "bad"); }
  state.connected.delete(name);
  state.metrics.delete(name);
  renderList();
  if (state.section === "connections") detail.render();
}
async function setFlag(c, flag, value) {
  try { await call("set_flag", { name: c.name, flag, value }); await loadConnections(); }
  catch (e) { toast(e.message, "bad"); }
}
async function installKey(c, key = null) {
  status(`Installing a key on ${c.name}…`);
  try { toast(await call("install_key", { name: c.name, key }), "ok"); await markConnected(c.name); await loadConnections(); }
  catch (e) { toast(e.message, "bad"); }
  status("");
}
async function deleteConnection(c) {
  if (!(await dialog.ask(`Delete the connection "${c.name}"? Keys and recordings are kept.`, { title: "Delete connection", kind: "warning" }))) return;
  try { await call("delete_connection", { name: c.name }); state.selected = null; await loadConnections(); }
  catch (e) { toast(e.message, "bad"); }
}
async function importSsh() {
  try {
    const r = await call("import_ssh_config");
    toast(`Imported ${r.added} host(s) from ~/.ssh/config` + (r.skipped ? `, ${r.skipped} already saved.` : "."), "ok");
    await loadConnections();
  } catch (e) { toast(e.message, "bad"); }
}

function editConnection(c) {
  const f = (name, value, attrs = {}) => h("input", { name, value: value || "", ...attrs });
  const fields = {
    name: f("name", c && c.name, { placeholder: "web-1" }),
    destination: f("destination", c && c.destination, { placeholder: "user@host:port" }),
    group: f("group", c && c.group, { placeholder: "prod" }),
    identity_file: f("identity_file", c && c.identity_file, { placeholder: "~/.ssh/id_ed25519 (optional)" }),
    proxy_jump: f("proxy_jump", c && c.proxy_jump, { placeholder: "bastion (a saved connection or user@host)" }),
    tags: f("tags", c && (c.tags || []).join(", "), { placeholder: "web, eu" }),
    notes: f("notes", c && c.notes),
    quota: f("quota", c && c.quota ? c.quota.limit_gb : "", { type: "number", min: "0", placeholder: "GB per month (needs vnstat)" }),
    reset: f("reset", c && c.quota ? c.quota.reset_day : "1", { type: "number", min: "1", max: "31", style: "width:70px" }),
  };
  // Private key: pick one of the keys in ~/.ssh, or browse for any file.
  let sshDir = null;
  const keyList = call("keys_list").catch(() => []);
  keyList.then((ks) => { if (ks.length) sshDir = ks[0].path.replace(/[\\/][^\\/]*$/, ""); });
  const browse = h("button", { class: "small", onclick: async () => {
    let defaultPath = sshDir;
    if (!defaultPath) { try { defaultPath = (await T.path.homeDir()).replace(/[\\/]$/, "") + "/.ssh"; } catch (_) {} }
    const p = await dialog.open({ title: "Choose a private key", multiple: false, directory: false, defaultPath: defaultPath || undefined });
    if (p) fields.identity_file.value = p;
  } }, "Browse…");
  const keyMenu = h("div", { class: "dropdown", hidden: true });
  const closeMenu = () => { keyMenu.hidden = true; document.removeEventListener("mousedown", outside, true); };
  const outside = (e) => { if (!keyMenu.contains(e.target) && e.target !== keysBtn && !keysBtn.contains(e.target)) closeMenu(); };
  const choose = (path) => { fields.identity_file.value = path; closeMenu(); fields.identity_file.dispatchEvent(new Event("input")); };
  const keysBtn = h("button", { class: "small", title: "Choose one of your SSH keys", onclick: async () => {
    if (!keyMenu.hidden) { closeMenu(); return; }
    const ks = (await keyList).filter((k) => k.has_private);
    const current = fields.identity_file.value.trim();
    fill(keyMenu,
      ks.length ? ks.map((k) => h("button", { class: "dropdown-item" + (current === k.path ? " on" : ""), onclick: () => choose(k.path) },
        icon("key"),
        h("span", { class: "dd-main" }, h("span", { class: "t" }, k.name, h("span", { class: "badge info" }, k.algorithm)),
          h("span", { class: "d mono" }, k.fingerprint)),
        current === k.path ? icon("check") : null))
        : h("div", { class: "dropdown-empty" }, "No keys in ~/.ssh yet."),
      h("div", { class: "dropdown-sep" }),
      h("button", { class: "dropdown-item", onclick: () => choose("") }, icon("x"), h("span", { class: "dd-main" }, h("span", { class: "t" }, "No key file"), h("span", { class: "d" }, "Use ssh-agent, default keys, or a password"))),
      h("button", { class: "dropdown-item", onclick: () => { closeMenu(); browse.click(); } }, icon("folder"), h("span", { class: "dd-main" }, h("span", { class: "t" }, "Browse…"))));
    // On the page itself: the modal's scrolling body would clip it, and its
    // animation transform would shift a fixed position.
    if (!keyMenu.isConnected) document.body.append(keyMenu);
    const r = keysBtn.getBoundingClientRect();
    keyMenu.style.top = `${r.bottom + 4}px`;
    keyMenu.style.right = `${window.innerWidth - browse.getBoundingClientRect().right}px`;
    keyMenu.hidden = false;
    document.addEventListener("mousedown", outside, true);
  } }, icon("key"), "Keys");
  const row = (label, el) => [h("label", {}, label), el];
  modal({
    onClose: () => keyMenu.remove(),
    title: c ? `Edit ${c.name}` : "New connection",
    body: h("div", { class: "form" },
      row("Name", fields.name),
      row("Destination", fields.destination),
      row("Group", fields.group),
      row("Private key", h("div", { class: "row nowrap key-pick" }, fields.identity_file, keysBtn, browse)),
      row("Jump host", fields.proxy_jump),
      row("Tags", fields.tags),
      row("Notes", fields.notes),
      row("Traffic quota", h("div", { class: "row nowrap" }, fields.quota, h("span", { class: "hint" }, "reset day"), fields.reset)),
      h("div", { class: "hint full" }, "Passwords are asked for when connecting, and not saved unless you turn that on in the connection's Settings. Unknown host keys are shown for you to confirm.")),
    buttons: [
      { label: "Cancel" },
      { label: c ? "Save" : "Add", class: "primary", action: async () => {
        const form = {};
        for (const k of ["name", "destination", "group", "identity_file", "proxy_jump", "tags", "notes"]) form[k] = fields[k].value;
        await call("save_connection", { form, original: c ? c.name : null });
        const q = parseFloat(fields.quota.value);
        await call("set_quota", { name: form.name.trim(), limitGb: q > 0 ? q : null, resetDay: parseInt(fields.reset.value, 10) || 1 });
        if (c && c.name !== form.name.trim()) {
          const name = form.name.trim();
          if (state.specs[c.name]) saveSpecs(name, state.specs[c.name]);
          for (const t of terms()) if (t.conn === c.name) { t.conn = name; t.title = name; }
          files.byConn.delete(c.name);
          renderTabs();
        }
        await syncConnected(); // another host or user means a new connection
        state.selected = form.name.trim();
        localStorage.setItem("trs.selected", state.selected);
        await loadConnections();
        go("connections");
      } },
    ],
  });
}

// ---------- terminal ----------

const term = {
  tabs: [],
  active: null,
  /** The tab shown next to the active one in split view, or null. */
  split: null,
  next: 1,
  el: null,
  bar: null,
  area: null,
  ai: null,
};
const terms = () => term.tabs;
const activeTerm = () => term.tabs.find((t) => t.id === term.active) || null;

function buildTerminalView() {
  const v = view("terminal");
  term.bar = h("div", { class: "tabbar", role: "tablist" });
  term.area = h("div", { class: "term-area" });
  term.empty = h("div", { class: "empty-state" });
  term.ai = buildAiPanel();
  term.area.append(term.ai.el);
  fill(v, term.bar, term.area, term.empty);
}

const sections = {
  connections: detail,
  terminal: {
    show() {
      head([icon("terminal", "lg"), "Terminal"], [
        h("button", { class: "ghost", title: `New terminal for the selected server (${isMac ? "⌘T" : "Ctrl+Shift+T"})`, onclick: () => state.selected && openTerminal(state.selected) }, icon("plus"), "New"),
        h("button", { class: "ghost" + (term.split ? " active" : ""), title: `Split view: two tabs side by side (${isMac ? "⌘D" : "Ctrl+Shift+D"})`, onclick: async () => { await toggleSplit(); sections.terminal.show(); } }, icon("columns"), "Split"),
        h("button", { class: "ghost" + (term.ai.open ? " active" : ""), title: `AI assistant (${MOD}L)`, onclick: () => toggleAi() }, icon("sparkles"), "AI"),
      ]);
      renderTerminalEmpty();
      const t = activeTerm();
      if (t && t.onShow) t.onShow();
    },
  },
};

function renderTerminalEmpty() {
  const has = term.tabs.length > 0;
  term.bar.style.display = has ? "" : "none";
  term.area.style.display = has ? "" : "none";
  term.empty.style.display = has ? "none" : "";
  if (has) return;
  fill(term.empty, icon("terminal"), h("h2", {}, "No open terminals"),
    h("div", {}, "Open a shell on one of your servers. Tabs stay open while you use the other sections."),
    h("div", { class: "row", style: "justify-content:center; max-width:640px" },
      state.conns.slice(0, 12).map((c) => h("button", { class: c.name === state.selected ? "primary" : "", onclick: () => openTerminal(c.name) }, icon("terminal"), c.name))));
}

function renderTabs() {
  fill(term.bar, term.tabs.map((t) => h("div", {
    class: "tab" + (t.id === term.active ? " active" : "") + (t.id === term.split ? " paired" : "") + (t.ended ? " ended" : ""),
    role: "tab",
    title: `${t.title} — ${(conn(t.conn) || {}).destination || ""}`,
    onclick: () => activateTab(t.id),
    onauxclick: (e) => { if (e.button === 1) closeTab(t.id); },
  },
  t.recording ? h("span", { class: "rec", title: "Recording" }, "●") : h("span", { class: "dot" }),
  h("span", { class: "label" }, t.title),
  t.agent ? h("span", { class: "agent", title: "Commands from this AI agent run here" }, t.agent) : null,
  h("span", { class: "x", title: "Close", onclick: (e) => { e.stopPropagation(); closeTab(t.id); } }, "×"))),
  h("button", { class: "ghost icon tab-add", title: "New terminal", onclick: () => state.selected && openTerminal(state.selected) }, icon("plus")));
  updateNavCounts();
}

function activateTab(id) {
  // In split view, focusing the other pane swaps which one is active.
  if (term.split && id === term.split) term.split = term.active;
  term.active = id;
  if (term.split === id) term.split = null;
  layoutPanes();
  renderTabs();
  for (const t of term.tabs) if (t.id === term.split && t.onShow) t.onShow(false);
  const t = activeTerm();
  if (t) {
    if (t.onShow) t.onShow();
    if (t.conn !== state.selected && conn(t.conn)) { state.selected = t.conn; renderList(); }
  }
}

function layoutPanes() {
  for (const t of term.tabs) {
    t.pane.classList.toggle("active", t.id === term.active);
    t.pane.classList.toggle("second", t.id === term.split);
  }
  term.area.classList.toggle("split", !!term.split);
}

/** Show the active tab and another one side by side, or go back to one pane. */
async function toggleSplit() {
  if (term.split) { term.split = null; layoutPanes(); renderTabs(); const t = activeTerm(); if (t && t.onShow) t.onShow(); return; }
  const cur = activeTerm();
  if (!cur) return;
  const i = term.tabs.indexOf(cur);
  const other = term.tabs.slice(i + 1).concat(term.tabs.slice(0, i).reverse()).find((t) => !t.ended);
  if (other) {
    term.split = other.id;
  } else {
    const t = await openTerminal(cur.conn, { background: true });
    if (!t) return;
    term.split = t.id;
  }
  layoutPanes();
  renderTabs();
  for (const t of [cur, ...term.tabs.filter((x) => x.id === term.split)]) if (t.onShow) t.onShow(t === cur);
}

function closeTab(id) {
  const i = term.tabs.findIndex((t) => t.id === id);
  if (i < 0) return;
  const t = term.tabs[i];
  if (t.dispose) t.dispose();
  t.pane.remove();
  term.tabs.splice(i, 1);
  if (term.split === id) { term.split = null; layoutPanes(); }
  if (term.active === id) {
    if (term.split) {
      const keep = term.split;
      term.split = null;
      activateTab(keep);
    } else {
      const n = term.tabs[Math.max(0, i - 1)];
      term.active = n ? n.id : null;
      if (n) activateTab(n.id);
    }
  }
  renderTabs();
  renderTerminalEmpty();
}

async function openTerminal(name, opts = {}) {
  const c = conn(name);
  if (!c) { toast(`No connection named ${name}`, "bad"); return null; }
  if (!opts.background) go("terminal");
  const host = h("div", { class: "term-host" });
  const wrap = h("div", { class: "term-wrap" }, host);
  const tb = (label, ic, key, fn, title) => h("button", { onclick: fn, title: [title, key ? MOD + key : ""].filter(Boolean).join(" — ") }, icon(ic), label);
  const recBtn = h("button", { title: "Record this tab (encrypted when a vault exists)" }, icon("record"), "Record");
  const toolbar = h("div", { class: "term-toolbar" },
    tb("History", "history", "J", () => termHistory(tab), "Pick a command you ran on this server"),
    tb("Snippets", "code", "S", () => termSnippet(tab), "Insert a saved command"),
    tb("AI Command", "sparkles", "K", () => termAi(tab), "Describe what you need; the command is inserted, not run"),
    tb("Copy", "copy", "C", () => copySel(tab)),
    tb("Paste", "clipboard", "V", () => pasteInto(tab)),
    recBtn,
    h("span", { class: "spacer" }),
    tb("Files", "folder", "", () => { select(tab.conn); go("files"); }),
    tb("Monitor", "activity", "", () => { select(tab.conn); go("connections"); }));
  const pane = h("div", { class: "term-pane" }, toolbar, wrap);
  term.area.insertBefore(pane, term.ai.el);
  const xt = new Terminal({
    fontFamily: monoFont(), fontSize: fontSize(), lineHeight: 1.15, cursorBlink: true, scrollback: 10000,
    theme: termTheme(), macOptionIsMeta: true, allowProposedApi: false,
  });
  const fit = new FitAddon.FitAddon();
  xt.loadAddon(fit);
  const tab = { id: "t" + term.next++, title: name, conn: name, agent: opts.agent || null, pane, term: xt, fit, ended: false, recording: false };
  term.tabs.push(tab);
  renderTerminalEmpty();
  xt.open(host);
  const refit = () => { if ((pane.classList.contains("active") || pane.classList.contains("second")) && state.section === "terminal") { try { fit.fit(); } catch (_) {} } };
  const ro = new ResizeObserver(refit);
  ro.observe(host);
  tab.onShow = (focus = true) => setTimeout(() => { refit(); if (focus) xt.focus(); }, 0);
  // Clicking into the other pane of a split makes it the active tab.
  pane.addEventListener("mousedown", () => { if (term.active !== tab.id) activateTab(tab.id); }, true);
  tab.dispose = () => { tab.closed = true; ro.disconnect(); if (tab.termId) invoke("term_close", { id: tab.termId }); xt.dispose(); };
  if (!opts.background || !term.active) activateTab(tab.id); else renderTabs();

  xt.attachCustomKeyEventHandler((e) => {
    // Keys meant for a dialog never reach the shell.
    if ($("#modal-root").children.length) return false;
    if (e.type !== "keydown") return true;
    const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey;
    if (!mod) return true;
    const k = e.key.toLowerCase();
    const map = { j: termHistory, s: termSnippet, k: termAi, l: () => toggleAi(), c: copySel, v: pasteInto };
    if (map[k]) { e.preventDefault(); map[k](tab); return false; }
    // New tab, close tab and split are handled by the window; never send them to the shell.
    if (["t", "w", "d"].includes(k)) return false;
    return true;
  });
  xt.onData((data) => { if (tab.termId && !tab.ended) invoke("term_write", { id: tab.termId, data }); });
  xt.onResize(({ cols, rows }) => { if (tab.termId && !tab.ended) invoke("term_resize", { id: tab.termId, cols, rows }); });
  recBtn.addEventListener("click", async () => {
    if (!tab.termId) return;
    try {
      const r = await call("term_record", { id: tab.termId, cols: xt.cols, rows: xt.rows });
      tab.recording = r.recording;
      recBtn.classList.toggle("rec-on", r.recording);
      recBtn.lastChild.textContent = r.recording ? "Stop" : "Record";
      renderTabs();
      toast(r.message, "ok");
    } catch (e) { toast(e.message, "bad"); }
  });

  const channel = new T.core.Channel();
  channel.onmessage = (ev) => {
    if (ev.kind === "data") xt.write(b64ToBytes(ev.data));
    else if (ev.kind === "exit") ended(ev.code);
    else if (ev.kind === "transfer") zmodemEvent(ev);
  };
  // rz/sz: a bar above the terminal while a transfer runs.
  let zbar = null;
  const zText = h("span", { class: "z-text" });
  const zmodemEvent = async (ev) => {
    if (ev.stage === "pick") {
      const picked = await dialog.open({ multiple: true, directory: false, title: `Files to send to ${name} (rz)` });
      const files = picked === null ? null : [].concat(picked).map((p) => (typeof p === "string" ? p : p.path));
      call("term_zmodem", { id: tab.termId, files: files && files.length ? files : null, cancel: false }).catch((e) => toast(e.message, "bad"));
      tab.term.focus();
      return;
    }
    if (ev.stage === "offer") {
      const yes = await dialog.ask(`${tab.conn} wants to send you files (sz). Save them in ${ev.text}?\n\nDecline if you did not start this.`, { title: "Receive files", kind: "warning" });
      call("term_zmodem", { id: tab.termId, files: yes ? [] : null, cancel: false }).catch((e) => toast(e.message, "bad"));
      tab.term.focus();
      return;
    }
    if (ev.stage === "done") {
      if (zbar) { zbar.remove(); zbar = null; }
      toast(ev.text, ev.ok ? "ok" : "bad");
      return;
    }
    if (!zbar) {
      zbar = h("div", { class: "z-bar" }, icon(ev.text.startsWith("Sending") ? "upload" : "download"), zText, h("span", { class: "spacer" }),
        h("button", { class: "small", onclick: () => call("term_zmodem", { id: tab.termId, files: null, cancel: true }) }, "Cancel"));
      wrap.prepend(zbar);
    }
    zText.textContent = (ev.stage === "progress" ? "rz/sz: " : "") + ev.text;
  };
  const ended = (code) => {
    if (tab.ended) return;
    tab.ended = true;
    tab.recording = false;
    renderTabs();
    wrap.append(h("div", { class: "ended-bar" },
      icon("power"), `Session ended${code !== null && code !== undefined ? ` (exit ${code})` : ""}.`, h("span", { class: "spacer" }),
      h("button", { class: "primary small", onclick: () => { closeTab(tab.id); openTerminal(tab.conn, opts); } }, "Reconnect"),
      h("button", { class: "small", onclick: () => closeTab(tab.id) }, "Close tab")));
  };

  xt.write(`\x1b[2mConnecting to ${c.destination}…\x1b[0m\r\n`);
  status(`Connecting to ${name}…`);
  try {
    tab.termId = await call("open_terminal", { name, cols: xt.cols, rows: xt.rows, agent: opts.agent || null, onEvent: channel });
    status("");
    // Closed while still connecting: do not leave a shell running unseen.
    if (tab.closed) { invoke("term_close", { id: tab.termId }); return null; }
    markConnected(name);
    if (term.active === tab.id && state.section === "terminal") xt.focus();
  } catch (e) {
    status("");
    if (tab.closed) { if (opts.onError) opts.onError(e.message); return null; }
    xt.write(`\x1b[31m${e.message}\x1b[0m\r\n`);
    ended(null);
    if (opts.onError) opts.onError(e.message);
  }
  return tab;
}

/** Put text at a tab's prompt; it never runs by itself. */
const insertText = (tab, text) => call("term_insert", { id: tab.termId, text, bracketed: tab.term.modes.bracketedPasteMode });

async function termHistory(tab) {
  try {
    const items = (await call("history_list", { name: tab.conn })).map((c) => ({ label: c, value: c }));
    const v = await pick({ title: `History on ${tab.conn} — Enter inserts`, items });
    if (v) await insertText(tab, v);
  } catch (e) { toast(e.message, "bad"); }
  tab.term.focus();
}

async function fillSnippet(command) {
  const names = await call("snippet_placeholders", { command });
  const values = [];
  for (const n of names) {
    const v = await askText({ title: "Snippet value", label: `Value for {{${n}}}` });
    if (v === null) return null;
    values.push([n, v]);
  }
  return call("snippet_render", { command, values });
}

async function termSnippet(tab) {
  try {
    const snippets = await call("snippets_list");
    const items = snippets.map((s) => ({ label: s.name + (s.description ? ` — ${s.description}` : ""), second: s.command, value: s.command }));
    const cmd = await pick({ title: "Snippets — Enter inserts", items });
    if (cmd) {
      const text = await fillSnippet(cmd);
      if (text !== null) await insertText(tab, text);
    }
  } catch (e) { toast(e.message, "bad"); }
  tab.term.focus();
}

async function termAi(tab) {
  const req = await askText({ title: "AI command", label: `Describe what you want to do on ${tab.conn}. The command is inserted at the prompt; nothing runs until you press Enter.` });
  if (!req || !req.trim()) { tab.term.focus(); return; }
  status("Asking the AI…");
  try {
    const s = await call("ai_suggest", { name: tab.conn, request: req });
    status("");
    modal({
      title: "Suggested command",
      wide: true,
      body: h("div", {},
        s.dangerous ? h("div", { class: "alert bad" }, "⚠ This command can destroy data. Read it before running it.") : null,
        h("pre", { class: "out" }, s.text)),
      buttons: [{ label: "Cancel" }, { label: "Insert at prompt", class: "primary", action: () => insertText(tab, s.insert) }],
      onClose: () => tab.term.focus(),
    });
  } catch (e) { status(""); toast(e.message, "bad"); tab.term.focus(); }
}

function screenText(xt) {
  const sel = xt.getSelection();
  if (sel && sel.trim()) return sel;
  const buf = xt.buffer.active;
  const lines = [];
  const end = buf.baseY + xt.rows;
  for (let i = Math.max(0, end - 120); i < end; i++) {
    const l = buf.getLine(i);
    if (l) lines.push(l.translateToString(true));
  }
  return lines.join("\n").replace(/\n+$/, "");
}

async function copySel(tab) {
  const s = tab.term.getSelection();
  if (s) { await clipboard.writeText(s); status("Copied."); }
  tab.term.focus();
}

async function pasteInto(tab) {
  try {
    const text = await clipboard.readText();
    if (text) tab.term.paste(text);
  } catch (e) { toast("Clipboard: " + e.message, "bad"); }
  tab.term.focus();
}

// ---------- AI assistant panel ----------

function buildAiPanel() {
  const log = h("div", { class: "ai-log" });
  const input = h("input", { placeholder: "Ask for a command… (Enter)", spellcheck: "false" });
  const panel = { open: localStorage.getItem("trs.ai") === "1", log, input };
  const say = (cls, ...content) => { const m = h("div", { class: "ai-msg " + cls }, ...content); log.append(m); log.scrollTop = log.scrollHeight; return m; };
  const explain = async (label, prefix) => {
    const t = activeTerm();
    if (!t) return;
    const text = screenText(t.term);
    if (!text.trim()) { toast("Nothing on the screen to look at."); return; }
    say("user", label);
    const wait = say("bot faint", "Thinking…");
    try {
      wait.replaceWith(h("div", { class: "ai-msg bot" }, await call("ai_explain", { name: t.conn, text: prefix + text })));
    } catch (e) { wait.replaceWith(h("div", { class: "ai-msg err" }, e.message)); }
    log.scrollTop = log.scrollHeight;
  };
  const ask = async () => {
    const t = activeTerm();
    const q = input.value.trim();
    if (!q || !t) return;
    input.value = "";
    say("user", q);
    const wait = say("bot faint", "Thinking…");
    try {
      const s = await call("ai_suggest", { name: t.conn, request: q });
      wait.replaceWith(h("div", { class: "ai-msg bot" },
        s.dangerous ? h("div", { style: "color:var(--red); font-weight:600; margin-bottom:6px" }, "⚠ Can destroy data — read it first.") : null,
        h("div", { class: "cmd" }, s.text),
        h("div", { class: "acts" },
          h("button", { class: "small primary", onclick: () => { insertText(t, s.insert).catch((e) => toast(e.message, "bad")); t.term.focus(); } }, "Insert"),
          h("button", { class: "small", onclick: () => clipboard.writeText(s.insert) }, "Copy"))));
    } catch (e) { wait.replaceWith(h("div", { class: "ai-msg err" }, e.message)); }
    log.scrollTop = log.scrollHeight;
  };
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") ask(); });
  panel.el = h("aside", { class: "ai-panel" + (panel.open ? " open" : "") },
    h("header", {}, icon("sparkles"), "Terminal AI Assistant", h("span", { class: "spacer" }), h("button", { class: "ghost icon", title: "Close", onclick: () => toggleAi(false) }, icon("x"))),
    h("div", { class: "quick" },
      h("button", { onclick: () => explain("Diagnose the error", "Diagnose the error at the end of this terminal output and suggest a fix:\n\n") }, "Diagnose Error"),
      h("button", { onclick: () => explain("Summarize", "Summarize what happened in this terminal session:\n\n") }, "Summarize"),
      h("button", { onclick: () => explain("Explain", "") }, "Explain")),
    log,
    h("div", { class: "ai-input" }, input, h("button", { class: "primary icon", title: "Ask", onclick: ask }, icon("up"))));
  if (!log.children.length) say("bot", "I read the visible screen (or your selection) of the active tab. Suggested commands are inserted at the prompt — nothing runs until you press Enter.\nRuns on the AI provider you signed in to under AI Agents.");
  return panel;
}
function toggleAi(force) {
  term.ai.open = force === undefined ? !term.ai.open : force;
  term.ai.el.classList.toggle("open", term.ai.open);
  localStorage.setItem("trs.ai", term.ai.open ? "1" : "0");
  if (state.section === "terminal") sections.terminal.show();
  if (term.ai.open) setTimeout(() => term.ai.input.focus(), 0);
}

// ---------- agents asking before a destructive command ----------

const approvals = { waiting: [], open: null };

listen("agent-approval", (ev) => { approvals.waiting.push(ev.payload); nextApproval(); });
listen("agent-approval-gone", (ev) => {
  approvals.waiting = approvals.waiting.filter((a) => a.id !== ev.payload);
  if (approvals.open && approvals.open.id === ev.payload) approvals.open.close();
  toast("The agent gave up waiting for your approval.");
});

/** One question at a time. */
function nextApproval() {
  if (approvals.open || !approvals.waiting.length) return;
  const { id, agent, connection, command, why } = approvals.waiting.shift();
  // Nothing in the command may change how it looks here.
  const shown = command.replace(/[^\P{C}\n]/gu, "␛");
  const since = Date.now();
  let approve = false;
  const close = modal({
    title: "Allow this command?",
    wide: true,
    careful: true,
    body: h("div", {},
      h("div", { class: "sub" }, `${agent} wants to run this on ${connection}. It ${why}.`),
      h("pre", { class: "out", style: "white-space:pre-wrap;overflow-wrap:anywhere;max-height:50vh;overflow:auto" }, shown)),
    buttons: [
      { label: "Refuse" },
      // A click meant for what was here before must not approve anything.
      { label: "Run it", class: "primary", action: () => { if (Date.now() - since < 800) return false; approve = true; } },
    ],
    onClose: () => {
      approvals.open = null;
      invoke("answer_agent", { id, approve });
      nextApproval();
    },
  });
  approvals.open = { id, close };
}

// ---------- agents opening tabs ----------

listen("agent-open", async (ev) => {
  const { connection, agent, command } = ev.payload;
  toast(`AI agent ${agent} opened a tab on ${connection}:\n${command}`);
  await openTerminal(connection, {
    agent,
    background: true,
    onError: (msg) => invoke("agent_open_failed", { connection, agent, error: msg }),
  });
});
listen("agent-command", (ev) => {
  const { connection, agent, command } = ev.payload;
  status(`Agent ${agent} on ${connection}: ${command}`);
});

// ---------- files ----------

const files = {
  byConn: new Map(), // name → { el, local, remote, ... }
  show() {
    const v = view("files");
    const c = conn(state.selected);
    if (!c) return needConnection(v, "files");
    let f = this.byConn.get(c.name);
    if (!f) { f = buildFiles(c.name); this.byConn.set(c.name, f); v.append(f.el); }
    for (const [n, x] of this.byConn) x.el.style.display = n === c.name ? "flex" : "none";
    if (!v.contains(f.el)) v.append(f.el);
    for (const ch of [...v.children]) if (![...this.byConn.values()].some((x) => x.el === ch)) ch.remove();
    head([icon("folder", "lg"), "Files", h("span", { class: "faint", style: "font-weight:400" }, "· " + c.name)], [
      h("label", { class: "switch hint" }, h("input", { type: "checkbox", checked: f.showHidden, onchange: (e) => { f.showHidden = e.target.checked; f.render(f.local); f.render(f.remote); } }), "Hidden files"),
    ]);
  },
};
sections.files = files;

function buildFiles(name) {
  const f = { showHidden: false, transfers: [] };
  const mkPane = (side) => {
    const p = { side, path: "", entries: [], sel: null };
    p.input = h("input", { spellcheck: "false", onkeydown: (e) => { if (e.key === "Enter") load(p, p.input.value); } });
    p.body = h("div", { class: "pane-body" });
    p.foot = h("div", { class: "pane-foot" });
    const btn = (ic, title, fn, cls = "") => h("button", { class: "ghost icon " + cls, title, onclick: fn }, icon(ic));
    p.el = h("div", { class: "pane" },
      h("div", { class: "pane-head" },
        h("span", { class: "where" }, icon(side === "local" ? "folder" : "server"), side === "local" ? "This computer" : name),
        p.input,
        btn("up", "Up one folder", () => load(p, side === "local" ? joinLocal(p.path, "..") : joinRemote(p.path, ".."))),
        btn("refresh", "Refresh", () => load(p, p.path)),
        side === "remote" ? btn("plus", "New folder", () => mkdir(p)) : null,
        side === "remote" ? btn("edit", "Edit the selected text file", () => edit(p)) : null,
        side === "remote" ? btn("trash", "Delete the selected item", () => del(p), "danger") : null),
      p.body, p.foot,
      side === "remote" ? h("div", { class: "dropzone" }, "Drop files to upload to " + name) : null);
    return p;
  };
  const local = mkPane("local"), remote = mkPane("remote");
  f.local = local; f.remote = remote;
  const transfersEl = h("div", { class: "transfers card" });
  const mid = h("div", { class: "row nowrap", style: "justify-content:center; padding:10px 0 0" },
    h("button", { title: "Upload the selected local file or folder (folders are copied with everything inside)", onclick: () => copy("up") }, icon("upload"), "Upload"),
    h("button", { title: "Download the selected remote file or folder (folders are copied with everything inside)", onclick: () => copy("down") }, icon("download"), "Download"));
  f.el = h("div", { style: "display:flex; flex-direction:column; flex:1; min-height:0" },
    h("div", { class: "files" }, local.el, remote.el), mid, transfersEl);
  f.dropTarget = remote.el;

  async function load(p, path) {
    try {
      const r = p.side === "local" ? await call("local_list", { path }) : await call("remote_list", { name, path });
      p.path = r.path; p.entries = r.entries; p.sel = null;
      p.input.value = r.path;
      render(p);
    } catch (e) { toast(e.message, "bad"); p.input.value = p.path; }
  }
  f.load = load;
  function render(p) {
    const rows = [{ name: "..", kind: "dir", size: 0 }, ...p.entries.filter((e) => !e.name.startsWith(".") || f.showHidden)];
    const tbody = h("tbody");
    for (const e of rows) {
      const isDir = e.kind === "dir";
      tbody.append(h("tr", {
        class: "clickable" + (p.sel === e.name ? " sel" : ""),
        onclick: () => { p.sel = e.name; render(p); },
        ondblclick: () => {
          if (isDir || e.kind === "symlink") load(p, p.side === "local" ? joinLocal(p.path, e.name) : joinRemote(p.path, e.name));
          else if (p.side === "remote") { p.sel = e.name; edit(p); }
        },
      },
      h("td", { class: "name" + (isDir ? " is-dir" : "") }, icon(isDir ? "folder" : "file"), e.name),
      h("td", { class: "num faint" }, isDir ? "" : bytes(e.size)),
      h("td", { class: "mono faint" }, e.name === ".." ? "" : perms(e.kind, e.mode)),
      h("td", { class: "faint", style: "white-space:nowrap", title: e.modified ? new Date(e.modified * 1000).toLocaleString() : null }, e.modified ? fileDate(e.modified) : "")));
    }
    fill(p.body, h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Name"), h("th", { class: "num" }, "Size"), h("th", {}, "Permissions"), h("th", {}, "Modified"))), tbody));
    const n = rows.length - 1;
    const hidden = p.entries.length - n;
    fill(p.foot, hidden ? `${hidden} hidden · ` : "", `${n} item${n === 1 ? "" : "s"}`, p.sel && p.sel !== ".." ? ` · ${p.sel} selected` : "");
  }
  f.render = render;
  const selected = (p) => p.entries.find((e) => e.name === p.sel);

  function renderTransfers() {
    if (!f.transfers.length) {
      fill(transfersEl, h("div", { class: "card-head", style: "margin:0" }, icon("download"), h("h2", {}, "Transfers"), h("span", { class: "spacer" }),
        h("span", { class: "faint" }, "Select a file or folder and press Upload or Download, or drop files and folders on the server pane.")));
      return;
    }
    fill(transfersEl,
      h("div", { class: "card-head" }, icon("download"), h("h2", {}, "Transfers"), h("span", { class: "spacer" }),
        h("button", { class: "link", onclick: () => { f.transfers = f.transfers.filter((t) => t.state === "running"); renderTransfers(); } }, "Clear finished")),
      f.transfers.slice(-6).reverse().map((t) => h("div", { class: "transfer" },
        icon(t.dir === "up" ? "upload" : "download"),
        h("span", { class: "n", title: t.message || t.label }, t.label,
          // Folders: what was copied ("3 files, 2 folders, 1.2 MB; 1 link skipped").
          t.state === "done" && / folder /.test(t.message || "") ? h("span", { class: "faint" }, " — " + t.message.split(": ").slice(1).join(": ")) : null),
        h("div", { class: "bar" + (t.state === "done" ? " ok" : t.state === "error" ? " bad" : "") }, h("i", { id: t.id, style: `width:${t.state === "running" ? t.pct || 0 : 100}%` })),
        h("span", { class: "s " + (t.state === "done" ? "ok" : t.state === "error" ? "bad" : ""), title: t.message || "" },
          t.state === "done" ? (t.dir === "up" ? "Uploaded" : "Downloaded") : t.state === "error" ? "Failed" : `${Math.round(t.pct || 0)}%`))));
  }
  f.renderTransfers = renderTransfers;

  async function transfer(dir, label, run, refresh) {
    const t = { id: "x" + Date.now() + Math.random().toString(36).slice(2, 6), dir, label, state: "running", pct: 0 };
    f.transfers.push(t);
    renderTransfers();
    try {
      t.message = await run(t.id);
      t.state = "done";
    } catch (err) {
      t.state = "error"; t.message = err.message; toast(err.message, "bad");
    }
    renderTransfers();
    await load(refresh, refresh.path);
  }
  f.uploadPaths = async (paths) => {
    for (const path of paths) {
      await transfer("up", `${baseName(path)} → ${remote.path}`, (id) => call("upload", { name, local: path, remoteDir: remote.path, transferId: id }), remote);
    }
  };
  async function copy(dir) {
    const src = dir === "up" ? local : remote;
    const e = selected(src);
    if (!e || e.name === ".." || (e.kind !== "file" && e.kind !== "dir")) { toast("Select a file or folder first.", "bad"); return; }
    if (dir === "up") await f.uploadPaths([joinLocal(local.path, e.name)]);
    else await transfer("down", `${e.name}${e.kind === "dir" ? "/" : ""} → ${local.path}`, (id) => call("download", { name, remote: joinRemote(remote.path, e.name), localDir: local.path, total: e.size, transferId: id }), local);
  }
  async function mkdir(p) {
    const n = await askText({ title: "New folder", label: `In ${p.path}` });
    if (!n) return;
    try { await call("remote_mkdir", { name, path: joinRemote(p.path, n) }); await load(p, p.path); }
    catch (e) { toast(e.message, "bad"); }
  }
  async function del(p) {
    const e = selected(p);
    if (!e || e.name === "..") return;
    if (!(await dialog.ask(`Delete ${joinRemote(p.path, e.name)} on ${name}?`, { title: "Delete", kind: "warning" }))) return;
    try { await call("remote_delete", { name, path: joinRemote(p.path, e.name), dir: e.kind === "dir" }); await load(p, p.path); }
    catch (err) { toast(err.message, "bad"); }
  }
  async function edit(p) {
    const e = selected(p);
    if (!e || e.kind !== "file") return;
    const path = joinRemote(p.path, e.name);
    let text;
    try { text = await call("remote_read_text", { name, path }); } catch (err) { toast(err.message, "bad"); return; }
    const area = h("textarea", { class: "editor", spellcheck: "false" });
    area.value = text;
    // A text box turns Windows line ends (CRLF) into LF: put them back when saving.
    const shown = area.value;
    const crlf = /\r\n/.test(text) && !/(^|[^\r])\n/.test(text);
    area.addEventListener("keydown", (ev) => {
      if (ev.key === "Tab") { ev.preventDefault(); const s = area.selectionStart; area.setRangeText("\t", s, area.selectionEnd, "end"); }
    });
    modal({
      title: `${name}:${path}`, wide: true, body: area,
      buttons: [{ label: "Cancel" }, { label: "Save to server", class: "primary", action: async () => {
        if (area.value === shown) return;
        await call("remote_write_text", { name, path, content: crlf ? area.value.replace(/\n/g, "\r\n") : area.value });
        toast(`Saved ${path}`, "ok");
        await load(p, p.path);
      } }],
    });
  }
  renderTransfers();
  load(local, null);
  load(remote, null);
  return f;
}

listen("transfer-progress", (ev) => {
  for (const f of files.byConn.values()) {
    const t = f.transfers.find((x) => x.id === ev.payload.id);
    if (!t) continue;
    t.pct = ev.payload.total ? (100 * ev.payload.done) / ev.payload.total : 100;
    const bar = document.getElementById(t.id);
    if (bar) bar.style.width = t.pct + "%";
    const s = bar && bar.closest(".transfer").querySelector(".s");
    if (s && t.state === "running") s.textContent = Math.round(t.pct) + "%";
  }
});

// Files dropped on the window: upload when they land on the server pane.
(function dragDrop() {
  const wv = T.webviewWindow && T.webviewWindow.getCurrentWebviewWindow && T.webviewWindow.getCurrentWebviewWindow();
  if (!wv || !wv.onDragDropEvent) return;
  const target = () => {
    if (state.section !== "files") return null;
    const f = files.byConn.get(state.selected);
    return f || null;
  };
  const over = (pos) => {
    const f = target();
    if (!f || !pos) return null;
    const r = f.dropTarget.getBoundingClientRect();
    const x = pos.x / devicePixelRatio, y = pos.y / devicePixelRatio;
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom ? f : null;
  };
  wv.onDragDropEvent((ev) => {
    const p = ev.payload;
    const f = target();
    if (f) f.dropTarget.classList.toggle("drop", (p.type === "over" || p.type === "enter") && !!over(p.position));
    if (p.type === "drop") {
      const hit = over(p.position);
      if (f) f.dropTarget.classList.remove("drop");
      if (hit && p.paths && p.paths.length) hit.uploadPaths(p.paths);
    }
    if (p.type === "leave" && f) f.dropTarget.classList.remove("drop");
  });
})();

// ---------- services ----------

sections.services = {
  filter: "on", // "on": running and failed; "failed"; "all"
  show() {
    const v = view("services");
    const c = conn(state.selected);
    if (!c) return needConnection(v, "services");
    const name = c.name;
    const here = () => state.section === "services" && state.selected === name;
    head([icon("gears", "lg"), "Services", h("span", { class: "faint", style: "font-weight:400" }, "· " + name)],
      [h("button", { class: "ghost", onclick: () => load() }, icon("refresh"), "Refresh")]);
    const table = h("div", { style: "overflow-x:auto" }, h("div", { class: "empty" }, "Loading services…"));
    const query = h("input", { type: "search", placeholder: "Filter by name…", "aria-label": "Filter services", oninput: () => render() });
    const chips = h("div", { class: "seg" });
    fill(v, h("div", { class: "page" }, h("div", { class: "row", style: "margin-bottom:12px" }, chips, h("span", { class: "spacer" }), query), h("div", { class: "card" }, table)));
    let list = null;
    const busy = new Set();
    const isOn = (s) => s.active !== "inactive" && s.active !== "failed";
    const render = () => {
      if (!list) return;
      const failed = list.filter((s) => s.active === "failed").length;
      fill(chips, [["on", `Running and failed (${list.filter((s) => s.active !== "inactive").length})`], ["failed", `Failed (${failed})`], ["all", `All (${list.length})`]]
        .map(([key, label]) => h("button", { class: key === this.filter ? "on" : "", onclick: () => { this.filter = key; render(); } }, label)));
      const q = query.value.trim().toLowerCase();
      const shown = list.filter((s) => (this.filter === "all" || s.active === "failed" || (this.filter === "on" && isOn(s))) && `${s.unit} ${s.description}`.toLowerCase().includes(q));
      if (!shown.length) return fill(table, h("div", { class: "empty" }, this.filter === "failed" && !q ? "No service has failed." : "No service matches."));
      fill(table, h("table", {}, h("thead", {}, h("tr", {}, ["Service", "State", "At boot", "Memory", ""].map((x) => h("th", {}, x)))), h("tbody", {}, shown.map((s) => {
        const short = s.unit.replace(/\.service$/, "");
        const b = (label, action) => h("button", { class: "small", disabled: busy.has(s.unit), onclick: () => act(s, action) }, label);
        return h("tr", { "data-unit": s.unit },
          h("td", {}, h("b", {}, short), s.description ? h("div", { class: "faint" }, s.description) : null),
          h("td", {}, h("span", { class: "pill " + (s.active === "failed" ? "bad" : s.active === "active" ? "ok" : s.active === "inactive" ? "plain" : "warn") }, s.sub || s.active)),
          h("td", { class: "muted" }, s.boot || "—"),
          h("td", { class: "muted", style: "white-space:nowrap" }, s.memory_bytes === null ? "—" : bytes(s.memory_bytes)),
          h("td", { class: "num" }, h("div", { class: "row nowrap", style: "justify-content:flex-end" },
            isOn(s) ? b("Stop", "stop") : b("Start", "start"),
            isOn(s) ? b("Restart", "restart") : null,
            s.boot === "enabled" ? b("Disable", "disable") : s.boot === "disabled" ? b("Enable", "enable") : null,
            h("button", { class: "small", onclick: () => followLog(name, s.unit) }, "Logs"))));
      }))));
    };
    const load = async () => {
      try { list = await call("services_list", { name }); } catch (e) {
        if (here()) { list = null; fill(chips); fill(table, h("div", { class: "alert bad" }, e.message), h("button", { onclick: load }, "Retry")); }
        return;
      }
      if (here()) render();
    };
    const act = async (s, action) => {
      const args = { name, unit: s.unit, action, sure: false, password: null };
      if (action === "stop" || action === "disable") {
        const text = action === "stop" ? `Stop ${s.unit} on ${name}?` : `Not start ${s.unit} on ${name} at boot any more?`;
        if (!(await dialog.ask(text, { title: "Services", kind: "warning" }))) return;
      }
      busy.add(s.unit); render();
      status(`${action} ${s.unit}…`);
      try {
        for (;;) {
          const r = await call("service_act", args);
          if (r.warning) {
            if (!(await dialog.ask(`${r.warning}\n\n${action} ${s.unit} on ${name} anyway?`, { title: "You may lock yourself out", kind: "warning" }))) break;
            args.sure = true;
          } else if (r.outcome === "done") {
            toast(`${name}: ${action} ${s.unit}: done`, "ok");
            break;
          } else {
            args.password = await askText({ title: `sudo on ${name}`, secret: true, label: r.outcome === "wrong" ? "That was not the right password. Try again:" : `Changing services needs sudo, which asks for the password of ${c.user}:`, hint: "Used for this once; not saved." });
            if (args.password === null) break;
          }
        }
      } catch (e) { toast(e.message, "bad"); }
      args.password = null;
      busy.delete(s.unit);
      status("");
      if (here()) { render(); await load(); }
    };
    load();
  },
};

let following = 0; // the last id used with stop_following

/** A service's log, live until the dialog is closed. */
async function followLog(name, unit) {
  const id = ++following;
  const MAX = 400000; // characters kept
  const out = h("pre", { class: "out" }, "");
  let open = true;
  modal({ title: `Logs · ${unit}`, wide: true, body: h("div", {}, out, h("div", { class: "hint", style: "margin-top:6px" }, "New lines appear as they are written.")),
    buttons: [{ label: "Close", class: "primary" }], onClose: () => { open = false; call("stop_following", { id }).catch(() => {}); } });
  const onText = new T.core.Channel();
  onText.onmessage = (text) => {
    if (!open) return;
    // Stay at the end, unless the user scrolled up to read.
    const end = out.scrollHeight - out.scrollTop - out.clientHeight < 30;
    out.append(text);
    if (out.textContent.length > MAX) out.textContent = out.textContent.slice(-MAX / 2);
    if (end) out.scrollTop = out.scrollHeight;
  };
  try { await call("service_logs", { name, unit, id, onText }); } catch (e) { out.append(e.message); }
  // Closed while it was still connecting.
  if (!open) call("stop_following", { id }).catch(() => {});
}

// ---------- one command on many servers ----------

sections.many = {
  picked: new Set(),
  run: null, // the last run: { id, servers: Map(name → row), over }
  els: null,

  show() {
    head([icon("fan", "lg"), "Run on Many"]);
    if (!this.els) this.build();
    for (const n of this.picked) if (!conn(n)) this.picked.delete(n);
    this.render();
  },

  // Built once: what was typed and the results stay while other pages are open.
  build() {
    const command = h("textarea", { rows: "3", spellcheck: "false", placeholder: "uptime", "aria-label": "Command", style: "width:100%;font-family:var(--mono);resize:vertical" });
    command.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); this.start(); }
    });
    const e = this.els = {
      command, quick: h("div", { class: "row" }), servers: h("div", { class: "many-servers" }), count: h("span", { class: "faint" }),
      go: h("button", { class: "primary", onclick: () => this.start() }), stop: h("button", { class: "danger", onclick: () => this.stop() }, "Stop"), results: h("div"),
    };
    fill(view("many"), h("div", { class: "page narrow" },
      h("div", { class: "card" }, h("div", { class: "card-head" }, icon("server"), h("h2", {}, "Servers"), h("span", { class: "spacer" }), e.count), e.quick, e.servers),
      h("div", { class: "card" }, h("div", { class: "card-head" }, icon("terminal"), h("h2", {}, "Command")), command,
        h("div", { class: "row", style: "margin-top:10px" }, e.go, e.stop, h("button", { onclick: () => this.snippet() }, icon("code"), "Snippet"),
          h("span", { class: "hint" }, `${isMac ? "⌘" : "Ctrl"}+Enter runs it. Nobody can type an answer, so sudo works only where it asks for no password.`))),
      e.results));
  },

  render() {
    const e = this.els;
    const busy = !!this.run && !this.run.over;
    const toggle = (names, on) => { for (const n of names) on ? this.picked.add(n) : this.picked.delete(n); this.render(); };
    const chip = (label, names) => {
      const on = names.every((n) => this.picked.has(n));
      return h("button", { class: "small" + (on ? " active" : ""), "aria-pressed": String(on), onclick: () => toggle(names, !on) }, `${label} (${names.length})`);
    };
    const named = (values, of) => [...new Set(values)].sort().map((v) => [v, state.conns.filter((c) => of(c).includes(v)).map((c) => c.name)]);
    const groups = named(state.conns.map((c) => c.group).filter(Boolean), (c) => [c.group]);
    const tags = named(state.conns.flatMap((c) => c.tags || []), (c) => c.tags || []);
    fill(e.quick, state.conns.length ? chip("All", state.conns.map((c) => c.name)) : null, groups.map(([g, n]) => chip(g, n)), tags.map(([t, n]) => chip("#" + t, n)));
    fill(e.servers, state.conns.length ? state.conns.map((c) => h("label", { title: c.destination },
      h("input", { type: "checkbox", checked: this.picked.has(c.name), onchange: (ev) => {
        ev.target.checked ? this.picked.add(c.name) : this.picked.delete(c.name);
        this.render();
        // The list was drawn again: the keyboard stays where it was.
        const box = [...e.servers.querySelectorAll("input")][state.conns.indexOf(c)];
        if (box) box.focus();
      } }), h("span", {}, c.name))) : h("div", { class: "empty" }, "No connections yet."));
    const n = this.picked.size;
    fill(e.count, `${n} selected`);
    fill(e.go, icon("play"), n ? `Run on ${n} server${n === 1 ? "" : "s"}` : "Run");
    e.go.disabled = busy || !n;
    e.stop.hidden = !busy;
    this.summary();
  },

  async snippet() {
    try {
      const items = (await call("snippets_list")).map((s) => ({ label: s.name + (s.description ? ` — ${s.description}` : ""), second: s.command, value: s.command }));
      const cmd = await pick({ title: "Snippets", items });
      const text = cmd ? await fillSnippet(cmd) : null;
      if (text !== null) this.els.command.value = text;
    } catch (e) { toast(e.message, "bad"); }
    this.els.command.focus();
  },

  async start() {
    const command = this.els.command.value.trim();
    const names = state.conns.map((c) => c.name).filter((n) => this.picked.has(n));
    if ((this.run && !this.run.over) || !names.length) return;
    if (!command) { toast("Type a command first.", "bad"); this.els.command.focus(); return; }
    const before = this.run;
    const run = { id: ++following, over: false, stopped: false, command, servers: new Map(names.map((n) => [n, this.row(n)])) };
    this.run = run; // from here on a second click does nothing
    const send = (sure) => {
      const onEvent = new T.core.Channel(); // good for one call only
      onEvent.onmessage = (ev) => this.on(run, ev);
      return call("run_many", { names, command, sure, id: run.id, onEvent });
    };
    try {
      const why = await send(false);
      if (why) {
        const yes = await dialog.ask(`This command ${why}:\n\n${command}\n\nRun it on ${names.length === 1 ? names[0] : `all ${names.length} servers: ${names.join(", ")}`}?`, { title: "Run on many servers", kind: "warning" });
        if (!yes) { run.over = true; this.run = before; return this.render(); }
        await send(true);
      }
    } catch (e) {
      run.over = true;
      this.run = before;
      toast(e.message, "bad");
      return this.render();
    }
    fill(this.els.results, h("div", { class: "row many-sum" }), [...run.servers.values()].map((r) => r.el));
    this.render();
  },

  row(name) {
    const pill = h("span", { class: "pill plain" }, "Waiting");
    const out = h("pre", { class: "out" });
    return { pill, out, state: "waiting", el: h("details", { class: "card many-row", "data-server": name }, h("summary", {}, h("b", {}, name), pill), out) };
  },

  set(r, st, label, cls) {
    r.state = st;
    r.pill.className = "pill " + cls;
    fill(r.pill, label);
  },

  on(run, ev) {
    const r = run.servers.get(ev.name);
    if (!r || run.stopped) return;
    if (ev.kind === "started") this.set(r, "running", "Running", "info");
    else if (ev.kind === "asking") this.set(r, "asking", "Needs you to log in", "warn");
    else if (ev.kind === "output") { r.out.append(ev.text); r.el.open = r.el.open || !r.seen; r.seen = true; }
    else {
      const ok = ev.code === 0;
      this.set(r, ok ? "ok" : "failed", ok ? "Done" : ev.error ? "Failed" : ev.code === null ? "Ended without an exit status" : `Exit status ${ev.code}`, ok ? "ok" : "bad");
      if (ev.error) { r.out.append(ev.error); r.el.open = true; }
      else if (!r.seen) r.out.append(h("span", { class: "faint" }, "No output."));
      if ([...run.servers.values()].every((x) => x.state === "ok" || x.state === "failed")) this.finish(run);
      else this.summary();
    }
  },

  finish(run) {
    run.over = true;
    call("stop_following", { id: run.id }).catch(() => {});
    syncConnected();
    this.render();
  },

  stop() {
    const run = this.run;
    if (!run || run.over) return;
    run.stopped = true;
    for (const r of run.servers.values()) if (r.state !== "ok" && r.state !== "failed") this.set(r, "stopped", "Stopped", "plain");
    this.finish(run);
  },

  summary() {
    const el = this.els.results.querySelector(".many-sum");
    if (!el || !this.run) return;
    const rows = [...this.run.servers];
    const n = (st) => rows.filter(([, r]) => r.state === st).length;
    const failed = rows.filter(([, r]) => r.state === "failed").map(([name]) => name).filter(conn);
    const open = rows.some(([, r]) => r.el.open);
    fill(el, h("b", { class: "mono many-cmd" }, this.run.command),
      h("span", { class: "pill ok" }, `${n("ok")} of ${rows.length} succeeded`),
      n("failed") ? h("span", { class: "pill bad" }, `${n("failed")} failed`) : null,
      n("stopped") ? h("span", { class: "pill plain" }, `${n("stopped")} stopped`) : null,
      h("span", { class: "spacer" }),
      this.run.over && failed.length ? h("button", { class: "small", onclick: () => { this.picked = new Set(failed); this.render(); } }, "Select only the failed") : null,
      h("button", { class: "small", onclick: () => { for (const [, r] of rows) r.el.open = !open; this.summary(); } }, open ? "Collapse all" : "Expand all"));
  },
};

// ---------- containers ----------

sections.containers = {
  show() {
    const v = view("containers");
    const c = conn(state.selected);
    if (!c) return needConnection(v, "containers");
    const name = c.name;
    const reload = () => this.show();
    head([icon("box", "lg"), "Containers", h("span", { class: "faint", style: "font-weight:400" }, "· " + name)],
      [h("button", { class: "ghost", onclick: reload }, icon("refresh"), "Refresh")]);
    const page = h("div", { class: "page" }, h("div", { class: "empty" }, "Loading containers…"));
    fill(v, page);
    const act = async (fn, args, label) => {
      status(label);
      try { await call(fn, args); toast(label.replace("…", " done."), "ok"); } catch (e) { toast(e.message, "bad"); }
      status("");
      if (state.section === "containers" && state.selected === name) reload();
    };
    call("docker_overview", { name }).then((d) => {
      if (state.section !== "containers" || state.selected !== name) return;
      const containers = d.containers.map((x) => ({ name: x.Names, image: x.Image, state: x.State, status: x.Status, ports: x.Ports }));
      const compose = d.compose.map((p) => ({ name: p.Name, status: p.Status, config_files: p.ConfigFiles }));
      const stats = new Map(d.stats.map((s) => [s.Name, { cpu: s.CPUPerc, mem: s.MemUsage }]));
      const running = containers.filter((x) => x.state === "running").length;
      fill(page,
        h("div", { class: "row", style: "margin-bottom:12px" },
          h("span", { class: "pill ok" }, `${running} running`),
          h("span", { class: "pill plain" }, `${containers.length - running} stopped`),
          h("span", { class: "pill plain" }, `${compose.length} Compose project${compose.length === 1 ? "" : "s"}`)),
        containers.length ? h("div", { class: "ctr-grid" }, containers.map((x) => {
          const s = stats.get(x.name);
          const on = x.state === "running";
          const a = (label, action, cls = "") => h("button", { class: "small " + cls, onclick: () => act("docker_container", { name, container: x.name, action }, `${label} ${x.name}…`) }, label);
          return h("div", { class: "card ctr" },
            h("div", { class: "top" }, h("div", { class: "ic" + (on ? "" : " off") }, icon("box")),
              h("div", { style: "min-width:0; flex:1" }, h("div", { class: "nm" }, x.name), h("div", { class: "img" }, x.image)),
              h("span", { class: "pill " + (on ? "ok" : x.state === "exited" ? "bad" : "warn") }, x.status || x.state)),
            h("div", { class: "metrics" }, h("span", {}, "CPU", h("b", {}, s ? s.cpu : "—")), h("span", {}, "MEM", h("b", {}, s ? s.mem.split("/")[0].trim() : "—"))),
            h("div", { class: "ports", title: x.ports || "" }, x.ports || "no published ports"),
            h("div", { class: "row" },
              on ? a("Stop", "stop") : a("Start", "start", "primary"),
              a("Restart", "restart"),
              h("button", { class: "small", onclick: async () => { try { showText(`Logs · ${x.name}`, await call("docker_logs", { name, container: x.name })); } catch (e) { toast(e.message, "bad"); } } }, "Logs")));
        })) : h("div", { class: "card empty" }, "No containers on this server."),
        h("h3", {}, "Compose projects"),
        h("div", { class: "card" }, compose.length ? h("table", {}, h("tbody", {}, compose.map((p) => h("tr", {},
          h("td", {}, h("b", {}, p.name)), h("td", { class: "muted" }, p.status), h("td", { class: "mono faint" }, p.config_files || ""),
          h("td", { class: "num" }, h("div", { class: "row nowrap", style: "justify-content:flex-end" },
            ...["start", "stop", "restart"].map((a) => h("button", { class: "small", onclick: () => act("docker_compose", { name, project: p.name, action: a }, `${a} ${p.name}…`) }, a))))))))
          : h("div", { class: "empty" }, "No Compose projects.")));
    }).catch((e) => {
      if (state.section !== "containers" || state.selected !== name) return;
      fill(page, dockerProblem(e.message, reload));
    });
  },
};

/** Explain the usual reasons `docker` fails, keeping the raw error visible. */
function dockerProblem(msg, retry) {
  let title = "Docker could not be reached", text = "";
  if (/command not found|docker: not found/i.test(msg)) {
    title = "Docker is not installed"; text = "This server has no docker command.";
  } else if (/permission denied/i.test(msg)) {
    title = "No permission to use Docker"; text = "Add this user to the docker group (sudo usermod -aG docker USER), then log in again.";
  } else if (/docker\.sock|daemon|Cannot connect/i.test(msg)) {
    title = "Docker is not running"; text = "The docker command is installed, but its daemon is not running (or uses another socket).";
  }
  return h("div", { class: "empty-state" }, icon("box"), h("h2", {}, title), text ? h("div", {}, text) : null,
    h("pre", { class: "out", style: "max-width:720px; text-align:left; font-size:11.5px" }, msg),
    h("button", { onclick: retry }, icon("refresh"), "Try again"));
}

// ---------- security ----------

sections.security = {
  show() {
    const v = view("security");
    const c = conn(state.selected);
    if (!c) return needConnection(v, "security audit");
    const name = c.name;
    const run = () => this.show();
    head([icon("shield", "lg"), "Security audit", h("span", { class: "faint", style: "font-weight:400" }, "· " + name)],
      [h("button", { class: "ghost", onclick: run }, icon("refresh"), "Run again")]);
    const page = h("div", { class: "page narrow" }, h("div", { class: "empty" }, "Reading the SSH auth log (read-only)…"));
    fill(v, page);
    call("security_audit", { name }).then((r) => {
      if (state.section !== "security" || state.selected !== name) return;
      const ipRows = (list, bad) => list.map((ip) => h("tr", {},
        h("td", { class: "mono" }, ip.ip), h("td", { class: "num" }, String(ip.failures)), h("td", { class: "num" }, String(ip.successes)),
        h("td", { class: "muted" }, (ip.users_tried || []).slice(0, 6).join(", ")), h("td", { class: "faint" }, ip.first_seen || ""), h("td", { class: "faint" }, ip.last_seen || ""),
        h("td", {}, bad ? h("span", { class: "badge bad" }, "logged in after failures") : h("span", { class: "badge warn" }, "brute force"))));
      const head2 = () => h("thead", {}, h("tr", {}, ...["Address", "Failed", "Succeeded", "Users tried", "First", "Last", ""].map((x, i) => h("th", { class: i === 1 || i === 2 ? "num" : "" }, x))));
      const stat = (k, v2, cls = "") => h("div", { class: "card", style: "margin:0" }, h("div", { class: "faint" }, k), h("div", { style: "font-size:22px; font-weight:700", class: cls }, v2));
      fill(page,
        h("div", { style: "display:grid; grid-template-columns:repeat(3,1fr); gap:12px; margin-bottom:14px" },
          stat("Log lines read", String(r.lines_read)), stat("Failed logins", String(r.total_failures)), stat("Successful logins", String(r.total_successes))),
        r.likely_compromised.length
          ? h("div", { class: "alert bad" }, icon("shield"), h("div", {}, h("b", {}, "Possible successful brute force. "), "These addresses logged in after many failures. Check those logins now."))
          : h("div", { class: "alert ok" }, icon("check"), "No address logged in successfully after 5 or more failures."),
        r.likely_compromised.length ? h("div", { class: "card" }, h("table", {}, head2(), h("tbody", {}, ipRows(r.likely_compromised, true)))) : null,
        h("h3", {}, "Suspicious addresses"),
        h("div", { class: "card" }, r.suspicious.length ? h("table", {}, head2(), h("tbody", {}, ipRows(r.suspicious, false))) : h("div", { class: "empty" }, "None.")),
        h("h3", {}, "Recent successful logins"),
        h("div", { class: "card" }, r.accepted && r.accepted.length ? h("table", {}, h("tbody", {}, r.accepted.slice(-30).reverse().map(([time, user, ip, method]) => h("tr", {},
          h("td", { class: "faint" }, time), h("td", {}, user), h("td", { class: "mono" }, ip), h("td", {}, h("span", { class: "badge" + (method === "password" ? " warn" : " ok") }, method))))))
          : h("div", { class: "empty" }, "None in the log.")));
    }).catch((e) => {
      if (state.section !== "security" || state.selected !== name) return;
      fill(page, h("div", { class: "alert bad" }, e.message), h("button", { onclick: run }, "Retry"));
    });
  },
};

// ---------- network monitor ----------

sections.network = {
  range: "24h",
  show() {
    const v = view("network");
    const c = conn(state.selected);
    if (!c) return needConnection(v, "network checks");
    const name = c.name;
    const runBtn = h("button", { class: "primary", onclick: () => run() }, icon("activity"), "Run check");
    head([icon("activity", "lg"), "Network Monitor", h("span", { class: "faint", style: "font-weight:400" }, "· " + name)], [runBtn]);
    const page = h("div", { class: "page narrow" });
    fill(v, page);
    const pingTxt = (p) => (p ? `${p.loss_percent.toFixed(0)}% loss · ${fmtN(p.avg_ms, "ms")}` : "—");
    const draw = (history, comparisons) => {
      const last = history[history.length - 1];
      const worse = (comparisons || []).filter((x) => x.degraded);
      const bad = last && ((last.errors && last.errors.length) || worse.length);
      const spans = { "1h": 3600e3, "24h": 86400e3, "7d": 7 * 86400e3 };
      const recent = history.filter((r) => Date.now() - new Date(r.time).getTime() <= spans[this.range]);
      const card = (k, val, d) => h("div", { class: "card", style: "margin:0" }, h("div", { class: "faint" }, k), h("div", { style: "font-size:20px; font-weight:700; margin:2px 0" }, val), h("div", { class: "faint" }, d));
      const cssVar = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
      fill(page,
        h("div", { class: "card hero-card" },
          h("div", { class: "hero-top" },
            h("div", { class: "task", style: "border:0; padding:0; flex:1" },
              h("div", { class: "ic" + (bad ? " bad" : "") }, icon("wave")),
              h("div", {}, h("div", { class: "t" }, "Network path to " + name),
                h("div", { class: "d" }, last ? `Last tested ${ago(last.time)} · kept for 7 days · compared with the 24-hour median` : "Measures SSH round trip, throughput over SSH (4 MiB each way) and packet loss."))),
            last ? (bad ? h("span", { class: "pill warn" }, "Issues") : h("span", { class: "pill ok" }, "Healthy")) : null),
          worse.length ? h("div", { class: "alert warn", style: "margin:0" }, "Worse than usual: " + worse.map((x) => `${x.metric} (${x.value.toFixed(1)} vs ${x.median_24h.toFixed(1)})`).join(", ")) : null,
          last && last.errors && last.errors.length ? h("div", { class: "alert bad", style: "margin:0; white-space:pre-wrap" }, last.errors.join("\n")) : null),
        last ? h("div", { style: "display:grid; grid-template-columns:repeat(auto-fit,minmax(170px,1fr)); gap:12px; margin-bottom:14px" },
          card("SSH round trip", fmtN(last.ssh_rtt_ms, "ms"), "jitter " + fmtN(last.jitter_ms, "ms")),
          card("Download", fmtN(last.down_mbps, "Mbit/s"), "server → here"),
          card("Upload", fmtN(last.up_mbps, "Mbit/s"), "here → server"),
          card("Here → server", pingTxt(last.local_ping), "ICMP ping"),
          card("Server → internet", pingTxt(last.remote_ping), "ping from the server")) : null,
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("activity"), h("h2", {}, "Trend"), h("span", { class: "spacer" }),
            h("div", { class: "seg" }, ["1h", "24h", "7d"].map((r) => h("button", { class: r === this.range ? "on" : "", onclick: () => { this.range = r; draw(history, comparisons); } }, r)))),
          recent.length > 1 ? h("div", { class: "charts", style: "margin-top:0" },
            h("div", {}, h("div", { class: "chart-head" }, h("b", {}, "Round trip"), h("span", { class: "r" }, "ms")),
              h("div", { class: "chart", html: areaChart([recent.map((r) => r.ssh_rtt_ms || 0)], Math.max(1, ...recent.map((r) => r.ssh_rtt_ms || 0)) * 1.15, [cssVar("--primary")]) })),
            h("div", {}, h("div", { class: "chart-head" }, h("b", {}, "Throughput"), h("span", { class: "r" }, "Mbit/s ↓ ↑")),
              h("div", { class: "chart", html: areaChart([recent.map((r) => r.down_mbps || 0), recent.map((r) => r.up_mbps || 0)], Math.max(1, ...recent.map((r) => Math.max(r.down_mbps || 0, r.up_mbps || 0))) * 1.15, [cssVar("--teal"), cssVar("--purple")]) })))
            : h("div", { class: "empty" }, "Two or more checks in this period draw a trend.")),
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("history"), h("h2", {}, "History"), h("span", { class: "spacer" }),
            h("label", { class: "switch hint" }, h("input", { type: "checkbox", checked: c.netcheck, onchange: (e) => setFlag(c, "netcheck", e.target.checked) }), "Scheduled checks (termirustin net watch)")),
          history.length ? h("table", {},
            h("thead", {}, h("tr", {}, ...["Time", "RTT", "Jitter", "Down", "Up", "Here → server", "Server → internet"].map((x) => h("th", {}, x)))),
            h("tbody", {}, history.slice().reverse().slice(0, 50).map((r) => h("tr", {},
              h("td", { class: "faint" }, new Date(r.time).toLocaleString([], { dateStyle: "short", timeStyle: "short" })),
              h("td", {}, fmtN(r.ssh_rtt_ms, "ms")), h("td", {}, fmtN(r.jitter_ms, "ms")),
              h("td", {}, fmtN(r.down_mbps, "Mbit/s")), h("td", {}, fmtN(r.up_mbps, "Mbit/s")),
              h("td", {}, pingTxt(r.local_ping)), h("td", {}, pingTxt(r.remote_ping))))))
            : h("div", { class: "empty" }, "No results yet.")));
    };
    const run = async () => {
      runBtn.disabled = true;
      status(`Checking the network path to ${name}…`);
      try {
        const r = await call("net_check", { name });
        markConnected(name);
        if (state.section === "network" && state.selected === name) draw(r.history, r.comparisons);
      } catch (e) { toast(e.message, "bad"); }
      runBtn.disabled = false;
      status("");
    };
    call("net_history", { name }).then((hst) => { if (state.section === "network" && state.selected === name) draw(hst, []); }, () => draw([], []));
  },
};

// ---------- logs (recordings) ----------

let vaultPass = null;
async function getVaultPass() {
  if (vaultPass) return vaultPass;
  const p = await askText({ title: "Recording vault", label: "Passphrase of the recording vault", secret: true });
  if (p) vaultPass = p;
  return p;
}

const player = { term: null, timer: null };

sections.logs = {
  show() {
    const v = view("logs");
    this.stopPlayer();
    head([icon("scroll", "lg"), "Logs"], [h("button", { class: "ghost", onclick: () => this.show() }, icon("refresh"), "Refresh")]);
    const page = h("div", { class: "page narrow" });
    fill(v, page);
    call("recordings").then((data) => this.list(page, data), (e) => fill(page, h("div", { class: "alert bad" }, e.message)));
  },
  hide() { this.stopPlayer(); },
  stopPlayer() {
    clearTimeout(player.timer);
    if (player.term) { player.term.dispose(); player.term = null; }
  },
  list(page, v) {
    const search = h("input", { placeholder: "Search the text of every recording…", style: "flex:1" });
    const results = h("div");
    const doSearch = async () => {
      if (!search.value.trim()) return;
      const pass = v.recordings.some((r) => r.encrypted) ? await getVaultPass() : null;
      try {
        const [hits, locked] = await call("recordings_search", { query: search.value, passphrase: pass });
        fill(results, h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("search"), h("h2", {}, `${hits.length} match${hits.length === 1 ? "" : "es"}`), locked ? h("span", { class: "faint" }, `· ${locked} encrypted recording(s) skipped`) : null),
          hits.length ? h("table", {}, h("tbody", {}, hits.map((x) => h("tr", { class: "clickable", onclick: () => this.play(x.file, x.time) },
            h("td", { class: "faint" }, baseName(x.file)), h("td", { class: "num faint" }, clock(x.time)), h("td", { class: "mono" }, x.line)))))
            : h("div", { class: "empty" }, "No matches.")));
      } catch (e) { vaultPass = null; toast(e.message, "bad"); }
    };
    search.addEventListener("keydown", (e) => { if (e.key === "Enter") doSearch(); });
    // Group by the date in the file name: NAME-YYYYMMDD-HHMMSS.tcast
    const groups = new Map();
    for (const r of v.recordings) {
      const m = r.name.match(/^(.*)-(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})\./);
      const date = m ? new Date(+m[2], +m[3] - 1, +m[4], +m[5], +m[6], +m[7]) : null;
      const key = date ? date.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long", year: "numeric" }) : "Other";
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push({ ...r, conn: m ? m[1] : r.name, date });
    }
    const sorted = [...groups.entries()].sort((a, b) => ((b[1][0].date || 0) - (a[1][0].date || 0)));
    fill(page,
      v.exists
        ? h("div", { class: "alert ok" }, icon("shield"), h("div", {}, h("b", {}, "Encrypted. "), `New recordings are sealed with your vault (created ${v.created}). Recording needs no passphrase; replaying and searching do.`))
        : h("div", { class: "alert warn" }, icon("shield"), h("div", { style: "flex:1" }, "Recordings are stored unencrypted."), h("button", { class: "small", onclick: () => this.initVault() }, "Create encrypted vault")),
      h("div", { class: "row nowrap", style: "margin-bottom:6px" }, h("label", { class: "search", style: "flex:1; margin:0" }, icon("search"), search), h("button", { onclick: doSearch }, "Search")),
      results,
      v.recordings.length ? sorted.map(([day, items]) => [
        h("h3", {}, day),
        h("div", { class: "card", style: "padding:6px" }, items.sort((a, b) => (b.date || 0) - (a.date || 0)).map((r) => h("div", { class: "rec-item", onclick: () => this.play(r.path, 0) },
          h("div", { class: "ic" }, icon("terminal")),
          h("div", { style: "flex:1; min-width:0" }, h("div", { class: "t" }, r.conn), h("div", { class: "d" }, (r.date ? r.date.toLocaleTimeString([], { timeStyle: "short" }) + " · " : "") + bytes(r.size))),
          r.encrypted ? h("span", { class: "badge ok" }, "encrypted") : h("span", { class: "badge warn" }, "plain"),
          h("button", { class: "ghost icon", title: "Play" }, icon("play"))))),
      ]) : h("div", { class: "card empty" }, "No recordings yet. Press Record in a terminal's toolbar."));
  },
  async initVault() {
    const p = await askText({ title: "Create vault", label: "Choose a passphrase (8+ characters). It cannot be recovered.", secret: true });
    if (!p) return;
    const again = await askText({ title: "Create vault", label: "Repeat the passphrase", secret: true });
    if (again !== p) { toast("The passphrases do not match.", "bad"); return; }
    try { await call("vault_init", { passphrase: p }); vaultPass = p; toast("Vault created: new recordings are encrypted.", "ok"); } catch (e) { toast(e.message, "bad"); }
    this.show();
  },
  async play(path, from) {
    let cast;
    try { cast = await call("recording_load", { path, passphrase: null }); }
    catch (e) {
      if (!/encrypted/.test(e.message)) { toast(e.message, "bad"); return; }
      const pass = await getVaultPass();
      if (!pass) return;
      try { cast = await call("recording_load", { path, passphrase: pass }); } catch (e2) { vaultPass = null; toast(e2.message, "bad"); return; }
    }
    this.player(baseName(path), cast, from);
  },
  player(title, cast, from) {
    this.stopPlayer();
    const v = view("logs");
    head([icon("scroll", "lg"), h("button", { class: "link", onclick: () => this.show() }, "Logs"), h("span", { class: "faint" }, "›"), title],
      [h("button", { class: "ghost", onclick: () => this.show() }, "Back to list")]);
    const total = cast.events.length ? cast.events[cast.events.length - 1][0] : 0;
    const host = h("div", { class: "term-host" });
    const playBtn = h("button", { class: "round", title: "Play / pause" }, icon("pause"));
    const range = h("input", { type: "range", min: "0", max: String(Math.max(total, 0.1)), step: "0.1", value: "0" });
    const time = h("span", { class: "time" }, `0:00 / ${clock(total)}`);
    let speed = 1, skipIdle = true, i = 0, t = 0, playing = true;
    const seg = h("div", { class: "seg" }, [1, 2, 4, 8].map((s) => h("button", { class: s === speed ? "on" : "", onclick: (e) => { speed = s; for (const b of seg.children) b.classList.toggle("on", b === e.currentTarget); } }, s + "×")));
    const skip = h("label", { class: "switch hint" }, h("input", { type: "checkbox", checked: true, onchange: (e) => { skipIdle = e.target.checked; } }), "Skip idle");
    fill(v, h("div", { class: "player" }, h("div", { class: "term-wrap" }, host), h("div", { class: "player-bar" }, playBtn, time, range, seg, skip)));
    const xt = new Terminal({ cols: cast.width, rows: cast.height, theme: termTheme(), fontFamily: monoFont(), fontSize: fontSize(), disableStdin: true });
    player.term = xt;
    xt.open(host);
    const show = () => { range.value = String(t); time.textContent = `${clock(t)} / ${clock(total)}`; };
    const seek = (to) => {
      clearTimeout(player.timer);
      xt.reset();
      i = 0;
      while (i < cast.events.length && cast.events[i][0] <= to) xt.write(cast.events[i++][1]);
      t = to;
      show();
      if (playing) step();
    };
    const step = () => {
      if (i >= cast.events.length) { playing = false; fill(playBtn, icon("play")); t = total; show(); return; }
      xt.write(cast.events[i][1]);
      t = cast.events[i][0];
      show();
      const next = cast.events[i + 1];
      let wait = next ? next[0] - cast.events[i][0] : 0;
      if (skipIdle) wait = Math.min(wait, 1);
      i++;
      player.timer = setTimeout(step, (wait / speed) * 1000);
    };
    playBtn.addEventListener("click", () => {
      playing = !playing;
      fill(playBtn, icon(playing ? "pause" : "play"));
      if (playing) { if (i >= cast.events.length) seek(0); else step(); } else clearTimeout(player.timer);
    });
    range.addEventListener("input", () => seek(Number(range.value)));
    seek(from || 0);
  },
};

// ---------- keys ----------

sections.keys = {
  show() {
    const v = view("keys");
    head([icon("key", "lg"), "Keys"], [h("button", { class: "primary", onclick: () => this.generate() }, icon("plus"), "Generate New SSH Key")]);
    const page = h("div", { class: "page narrow" });
    fill(v, page);
    call("keys_list").then((keys) => {
      fill(page,
        h("div", { class: "sub muted", style: "margin-bottom:12px" }, "Keys in ~/.ssh. Private keys never leave this computer; installing a key copies only its public half to the server."),
        h("div", { class: "card" }, keys.length ? keys.map((k) => h("div", { class: "key-row" },
          h("div", { class: "ic" }, icon("key", "lg")),
          h("div", { class: "meta" },
            h("div", { class: "t" }, k.name, h("span", { class: "badge info" }, k.algorithm), k.has_private ? null : h("span", { class: "badge warn", title: "Only the public key is here" }, "public only")),
            h("div", { class: "fp", title: k.fingerprint }, k.fingerprint),
            h("div", { class: "faint", style: "font-size:12px" }, [k.comment, k.used_by.length ? "used by " + k.used_by.join(", ") : null].filter(Boolean).join(" · "))),
          h("button", { class: "small", title: "Copy the public key", onclick: async () => { try { await clipboard.writeText(await call("key_public", { path: k.path })); toast("Public key copied.", "ok"); } catch (e) { toast(e.message, "bad"); } } }, icon("copy"), "Copy public key"),
          k.has_private ? h("button", { class: "small", onclick: () => this.install(k) }, icon("upload"), "Install on…") : null))
          : h("div", { class: "empty" }, "No keys in ~/.ssh yet.")));
    }, (e) => fill(page, h("div", { class: "alert bad" }, e.message)));
  },
  async install(k) {
    const name = await pick({ title: `Install ${k.name} on…`, items: state.conns.map((c) => ({ label: c.name, second: c.destination, value: c.name })) });
    if (!name) return;
    await installKey(conn(name), k.path);
    this.show();
  },
  generate() {
    const name = h("input", { value: "id_ed25519_" + new Date().toISOString().slice(0, 10).replace(/-/g, ""), spellcheck: "false" });
    const comment = h("input", { placeholder: "you@laptop (optional)" });
    modal({
      title: "Generate New SSH Key",
      body: h("div", { class: "form" },
        h("label", {}, "Key type"), h("div", { class: "seg" }, h("button", { class: "on" }, "Ed25519")),
        h("label", {}, "File name"), name,
        h("label", {}, "Comment"), comment,
        h("div", { class: "hint full" }, "Saved in ~/.ssh, readable only by you. Ed25519 is short, fast and supported by every current OpenSSH server.")),
      buttons: [{ label: "Cancel" }, { label: "Generate Key", class: "primary", action: async () => {
        const path = await call("key_generate", { name: name.value, comment: comment.value || null });
        toast(`Created ${path}`, "ok");
        this.show();
      } }],
    });
  },
};

// ---------- snippets ----------

sections.snippets = {
  show() {
    const v = view("snippets");
    head([icon("code", "lg"), "Snippets"], [h("button", { class: "primary", onclick: () => this.edit(null) }, icon("plus"), "New snippet")]);
    const page = h("div", { class: "page narrow" });
    fill(v, page);
    call("snippets_list").then((list) => {
      fill(page,
        h("div", { class: "sub muted", style: "margin-bottom:12px" }, `Saved commands. {{placeholders}} are asked for when you insert one (${MOD}S in a terminal).`),
        h("div", { class: "card" }, list.length ? h("table", {}, h("tbody", {}, list.map((s) => h("tr", {},
          h("td", { style: "width:28%" }, h("b", {}, s.name), s.description ? h("div", { class: "faint" }, s.description) : null),
          h("td", { class: "mono" }, s.command),
          h("td", { class: "num" }, h("div", { class: "row nowrap", style: "justify-content:flex-end" },
            h("button", { class: "small", onclick: () => this.insert(s) }, "Insert in terminal"),
            h("button", { class: "small ghost icon", title: "Edit", onclick: () => this.edit(s) }, icon("edit")),
            h("button", { class: "small ghost icon danger", title: "Delete", onclick: async () => { await call("snippet_delete", { name: s.name }); this.show(); } }, icon("trash"))))))))
          : h("div", { class: "empty" }, "No snippets yet.")));
    }, (e) => fill(page, h("div", { class: "alert bad" }, e.message)));
  },
  async insert(s) {
    const t = activeTerm() && !activeTerm().ended ? activeTerm() : term.tabs.filter((x) => !x.ended).pop();
    if (!t) { toast("Open a terminal first.", "bad"); return; }
    const text = await fillSnippet(s.command);
    if (text === null) return;
    try { await insertText(t, text); } catch (e) { toast(e.message, "bad"); return; }
    go("terminal");
    activateTab(t.id);
  },
  edit(s) {
    const name = h("input", { value: s ? s.name : "", placeholder: "restart-web" });
    const command = h("textarea", { rows: "3", style: "font-family:var(--mono)" });
    command.value = s ? s.command : "";
    const desc = h("input", { value: s ? s.description || "" : "" });
    modal({
      title: s ? `Edit ${s.name}` : "New snippet",
      body: h("div", { class: "form" }, h("label", {}, "Name"), name, h("label", {}, "Command"), command, h("label", {}, "Description"), desc,
        h("div", { class: "hint full" }, "Example: sudo systemctl restart {{service}}")),
      buttons: [{ label: "Cancel" }, { label: "Save", class: "primary", action: async () => {
        await call("snippet_save", { snippet: { name: name.value.trim(), command: command.value.trim(), description: desc.value.trim() || null, tags: s ? s.tags || [] : [] } });
        // Only after the new name is saved, so a failure loses nothing.
        if (s && s.name !== name.value.trim()) await call("snippet_delete", { name: s.name });
        this.show();
      } }],
    });
  },
};

// ---------- AI agents ----------

sections.agents = {
  show() {
    const v = view("agents");
    head([icon("bot", "lg"), "AI Agents"], [h("button", { class: "ghost", onclick: () => this.show() }, icon("refresh"), "Refresh")]);
    const page = h("div", { class: "page narrow" });
    fill(v, page);
    const skillsCard = h("div", { class: "card" }, h("div", { class: "card-head" }, icon("sparkles"), h("h2", {}, "Skills")), h("div", { class: "faint" }, "Loading…"));
    renderSkills(skillsCard);
    const providersCard = h("div", { class: "card", id: "ai-providers" }, h("div", { class: "card-head" }, icon("sparkles"), h("h2", {}, "AI providers")), h("div", { class: "faint" }, "Checking sign-in…"));
    renderProviders(providersCard);
    call("agents_overview").then((d) => {
      const set = async (name, approved) => { try { await call("agent_set", { name, approved }); this.show(); } catch (e) { toast(e.message, "bad"); } };
      fill(page,
        providersCard,
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("link"), h("h2", {}, "Agent Bridge")),
          h("div", { class: "muted", style: "margin-bottom:10px" }, "Agents such as Claude Code reach your servers through the bridge. While this window is open, their commands run in a terminal tab labelled with the agent's name, so you see everything they do."),
          h("pre", { class: "out" }, "claude mcp add termirustin -- termirustin agent serve\n# without run_command:\nclaude mcp add termirustin -- termirustin agent serve --read-only")),
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("bot"), h("h2", {}, "Agents")),
          d.registry.pending.map((a) => h("div", { class: "task" }, h("div", { class: "ic bad" }, icon("bot")),
            h("div", { style: "flex:1" }, h("div", { class: "t" }, a.name), h("div", { class: "d" }, "Asked " + a.first_seen)),
            h("button", { class: "small primary", onclick: () => set(a.name, true) }, "Approve"), h("button", { class: "small", onclick: () => set(a.name, false) }, "Deny"))),
          d.registry.approved.map((a) => h("div", { class: "task" }, h("div", { class: "ic" }, icon("bot")),
            h("div", { style: "flex:1" }, h("div", { class: "t" }, a.name), h("div", { class: "d" }, "Approved " + a.approved_at)),
            h("span", { class: "pill ok" }, "Approved"), h("button", { class: "small danger", onclick: () => set(a.name, false) }, "Revoke"))),
          !d.registry.pending.length && !d.registry.approved.length ? h("div", { class: "empty" }, "No agent has asked yet.") : null),
        skillsCard,
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("server"), h("h2", {}, "Servers agents may use")),
          d.allowed.length ? h("div", { class: "row" }, d.allowed.map((n) => h("span", { class: "chip" }, n))) : h("div", { class: "faint" }, "None. Turn it on per connection under its Settings.")),
        h("div", { class: "card" },
          h("div", { class: "card-head" }, icon("history"), h("h2", {}, "Activity")),
          d.log.length ? h("table", {}, h("thead", {}, h("tr", {}, ...["Time", "Agent", "Tool", "Server", "Arguments", "Outcome"].map((x) => h("th", {}, x)))),
            h("tbody", {}, d.log.map((e) => h("tr", {},
              h("td", { class: "faint", style: "white-space:nowrap" }, e.time), h("td", {}, e.agent), h("td", {}, e.tool), h("td", {}, e.connection || ""),
              h("td", { class: "mono" }, e.arguments && e.arguments.command ? e.arguments.command : JSON.stringify(e.arguments || {})),
              h("td", {}, h("span", { class: "badge " + (e.outcome.startsWith("ok") ? "ok" : "bad") }, e.outcome))))))
            : h("div", { class: "empty" }, "No agent activity yet.")));
    }, (e) => fill(page, h("div", { class: "alert bad" }, e.message)));
  },
};

// AI providers: the assistant runs on an account the person signs in to with
// the provider's own tool. TermiRustin never sees the password or token.
const PROVIDER_MARK = { "claude-code": "CC", codex: "CX", "claude-api": "API" };
async function renderProviders(card) {
  let d;
  try { d = await call("providers_overview"); } catch (e) { fill(card, h("div", { class: "alert bad" }, e.message)); return; }
  const redraw = () => renderProviders(card);
  const use = async (id) => { try { await call("provider_use", { id }); redraw(); } catch (e) { toast(e.message, "bad"); } };
  const rows = d.providers.map((p) => {
    const active = d.active === p.id;
    const state = p.signed_in
      ? h("span", { class: "pill ok", title: p.account || "" }, "Signed in")
      : p.installed ? h("span", { class: "pill" }, "Not signed in") : h("span", { class: "pill warn" }, "Not installed");
    const btns = [];
    if (!p.installed && !p.signed_in) {
      btns.push(h("button", { class: "small", onclick: () => providerInstallHelp(p) }, "Install…"));
    } else if (p.signed_in) {
      if (p.installed) btns.push(h("button", { class: "small", onclick: async () => {
        if (!(await dialog.ask(`Sign out of ${p.name} on this computer? This also signs ${p.name} itself out.`, { title: `Sign out of ${p.name}`, kind: "warning" }))) return;
        try { await call("provider_logout", { id: p.id }); toast(`Signed out of ${p.name}`); } catch (e) { toast(e.message, "bad"); }
        redraw();
      } }, "Sign out"));
    } else {
      btns.push(h("button", { class: "small primary", onclick: () => providerLogin(p, false, redraw) }, "Sign in"));
    }
    if (d.chosen === p.id) btns.push(h("span", { class: "pill ok plain" }, icon("check"), "In use"));
    else btns.push(h("button", { class: "small", disabled: !p.signed_in, title: p.signed_in ? "" : "Sign in first", onclick: () => use(p.id) }, "Use"));
    return h("div", { class: "provider" + (active ? " active" : "") },
      h("div", { class: "provider-mark " + p.id }, PROVIDER_MARK[p.id] || "AI"),
      h("div", { class: "provider-main" },
        h("div", { class: "t" }, p.name, h("span", { class: "faint" }, p.vendor), active ? h("span", { class: "badge ok" }, "assistant") : null),
        h("div", { class: "d" }, p.signed_in && p.account ? p.account : p.plan),
        h("div", { class: "d faint mono" }, p.installed ? `${p.version || p.path}` : `needs \`${p.install}\``)),
      state, h("div", { class: "provider-btns" }, btns));
  });
  const auto = d.chosen === "auto";
  fill(card,
    h("div", { class: "card-head" }, icon("sparkles"), h("h2", {}, "AI providers"), h("span", { class: "spacer" }),
      h("label", { class: "check", title: "Use the first provider that is signed in" },
        h("input", { type: "checkbox", checked: auto, onchange: (e) => use(e.target.checked ? "auto" : (d.active || "auto")) }), "Pick automatically")),
    h("div", { class: "muted", style: "margin-bottom:10px" }, "Sign in once and the Terminal AI Assistant runs on that account. Signing in opens the provider's own page in your browser; TermiRustin never sees your password or token."),
    h("div", { class: "providers" }, rows),
    !d.active ? h("div", { class: "alert warn", style: "margin-top:12px" }, "No provider is signed in yet: the AI Assistant needs one.") : null);
}

function providerInstallHelp(p) {
  modal({
    title: `Install ${p.name}`,
    body: h("div", {},
      h("p", { class: "muted" }, `${p.name} is ${p.vendor}'s command-line tool. Install it, then come back and press Refresh.`),
      h("pre", { class: "out" }, p.install),
      h("div", { class: "row-btns" },
        h("button", { class: "small", onclick: () => { navigator.clipboard.writeText(p.install); toast("Copied"); } }, icon("copy"), "Copy"),
        h("button", { class: "small", onclick: () => openLink(p.docs) }, "Setup guide"))),
    buttons: [{ label: "Close", class: "primary" }],
  });
}

const ANSI = /\x1b\[[0-9;?]*[ -\/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][0-9A-B]|\r(?!\n)/g;
async function providerLogin(p, device, done) {
  let run = null, finished = false;
  const out = h("pre", { class: "out login-out" });
  const links = h("div", { class: "row-btns" });
  const seen = new Set();
  let text = "";
  const code = h("input", { placeholder: "Paste the code from the browser here", class: "mono" });
  const status = h("div", { class: "faint" }, "Starting…");
  const send = async () => {
    if (!code.value.trim() || !run) return;
    try { await call("provider_login_input", { run, text: code.value }); code.value = ""; status.textContent = "Code sent…"; } catch (e) { toast(e.message, "bad"); }
  };
  code.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); send(); } });
  const unlisten = await listen("provider-login", (ev) => {
    const m = ev.payload;
    if (m.run !== run) return;
    if (m.kind === "out") {
      text += m.text.replace(ANSI, "");
      out.textContent = text.slice(-6000);
      out.scrollTop = out.scrollHeight;
      for (const url of text.match(/https:\/\/[^\s"'<>]+/g) || []) {
        if (seen.has(url)) continue;
        seen.add(url);
        let host = url; try { host = new URL(url).host; } catch (_) {}
        links.append(h("button", { class: "small primary", onclick: () => openLink(url) }, `Open ${host}`));
      }
      status.textContent = "Waiting for you to finish in the browser…";
    } else {
      finished = true;
      status.textContent = m.ok ? "Done." : "Sign-in ended.";
      close();
      unlisten();
      done();
      if (m.ok) toast(`Signed in to ${p.name}`); else toast(`${p.name} sign-in did not finish`, "bad");
    }
  });
  let closeModal = () => {};
  closeModal = modal({
    title: `Sign in to ${p.name}`,
    wide: true,
    body: h("div", { class: "login" },
      h("p", { class: "muted" }, `${p.name} opens its sign-in page in your browser. If nothing opens, use the button below. When the page shows a code, paste it here.`),
      links, out,
      h("div", { class: "row nowrap" }, code, h("button", { onclick: send }, "Send code")),
      p.device_login && !device ? h("div", { class: "faint" }, "Browser on another machine? ",
        h("a", { href: "#", onclick: (e) => { e.preventDefault(); close(); setTimeout(() => providerLogin(p, true, done), 50); } }, "Sign in with a code instead")) : null,
      status),
    buttons: [{ label: "Cancel", value: "cancel" }],
    onClose: () => { if (!finished) { cancel(); unlisten(); } },
  });
  function close() { closeModal(); }
  function cancel() { if (run && !finished) call("provider_login_cancel", { run }).catch(() => {}); finished = true; }
  try {
    run = await call("provider_login_start", { id: p.id, device });
  } catch (e) {
    finished = true; unlisten(); close(); toast(e.message, "bad");
  }
}

// Skills bundled with TermiRustin, installed into the skills folder of a coding agent.
async function renderSkills(card) {
  let d;
  try { d = await call("skills_overview"); } catch (e) { fill(card, h("div", { class: "alert bad" }, e.message)); return; }
  const redraw = () => renderSkills(card);
  const act = async (cmd, args, done) => {
    try { const path = await call(cmd, args); toast(done + " " + path, "ok"); } catch (e) { toast(e.message, "bad"); }
    redraw();
  };
  const missing = d.tools.filter(([, v]) => !v).map(([t]) => t);
  fill(card,
    h("div", { class: "card-head" }, icon("sparkles"), h("h2", {}, "Skills"), h("span", { class: "spacer" }),
      h("span", { class: "faint" }, "for coding agents on this computer")),
    d.skills.map((s) => {
      const mb = (s.bytes / 1048576).toFixed(1);
      const rows = s.status.map((st) => {
        const pill = st.state === "installed" ? h("span", { class: "pill ok" }, "Installed")
          : st.state === "different" ? h("span", { class: "pill warn", title: "A folder with this name exists and differs from the bundled copy" }, "Other copy")
          : h("span", { class: "pill" }, st.detected ? "Not installed" : "Not set up");
        const btn = st.state === "installed"
          ? h("button", { class: "small", onclick: () => act("skill_remove", { skill: s.id, harness: st.harness }, "Removed") }, "Remove")
          : st.state === "different"
            ? h("button", { class: "small", onclick: async () => {
                if (await dialog.ask(`${st.path} differs from the bundled copy (another version, or edited). Replace it with the bundled version?`, { title: `Replace the ${s.id} skill of ${st.name}`, kind: "warning" }))
                  act("skill_install", { skill: s.id, harness: st.harness, replace: true }, "Installed in");
              } }, "Replace")
            : h("button", { class: "small" + (st.detected ? " primary" : ""), onclick: () => act("skill_install", { skill: s.id, harness: st.harness, replace: false }, "Installed in") }, "Install");
        return h("div", { class: "skill-agent" + (st.detected ? "" : " faded") },
          h("span", { class: "t" }, st.name), h("span", { class: "path mono", title: st.path }, st.path), pill, btn);
      });
      return h("div", { class: "skill" },
        h("div", { class: "skill-top" },
          h("div", { class: "skill-ic" }, icon("shield")),
          h("div", { style: "flex:1;min-width:0" },
            h("div", { class: "t" }, s.name, h("span", { class: "badge" }, s.publisher), h("span", { class: "badge info" }, s.license)),
            h("div", { class: "muted" }, s.summary),
            h("div", { class: "faint", style: "margin-top:4px" }, `${s.id} · ${s.files} files, ${mb} MB · upstream ${s.commit.slice(0, 7)} · needs ${s.needs.join(" and ")}`))),
        h("div", { class: "skill-agents" }, rows),
        h("div", { class: "skill-try" }, h("span", { class: "faint" }, "Then ask the agent, from outside the repository to check:"),
          s.examples.map((x) => h("code", {}, x))),
        h("div", { class: "alert", style: "margin-top:10px" }, icon("shield"),
          h("div", {}, "The skill reads code you may not trust with an agent that can run commands as you. Cloudflare recommends running the agent in a disposable container or VM, with the repository mounted read-only. A full audit starts many sub-agents and uses your model provider's quota.")),
        h("div", { class: "row-btns" },
          h("button", { class: "small", onclick: () => openLink(s.source) }, icon("code"), "Source"),
          h("button", { class: "small", onclick: async () => modal({ title: `${s.name}: license (${s.license})`, wide: true, body: h("pre", { class: "license-text" }, await call("skill_license", { skill: s.id })), buttons: [{ label: "Close", class: "primary" }] }) }, "License")));
    }),
    missing.length ? h("div", { class: "alert bad", style: "margin-top:10px" }, `Not found on this computer: ${missing.join(", ")}. The skill's scripts need Node.js 18+ and git.`) : null);
}

// ---------- sync ----------

sections.sync = {
  show() {
    const v = view("sync");
    head([icon("cloud", "lg"), "Sync"]);
    const folder = h("input", { placeholder: "A folder synced between your devices (Dropbox, iCloud Drive, Syncthing…)", style: "flex:1", value: localStorage.getItem("trs.syncFolder") || "" });
    folder.addEventListener("change", () => localStorage.setItem("trs.syncFolder", folder.value));
    const keys = h("input", { type: "checkbox", checked: true });
    const out = h("div");
    const pass = () => askText({ title: "Sync passphrase", label: "The same passphrase on every device. It cannot be recovered.", secret: true });
    const need = () => { if (!folder.value) { toast("Choose a folder first.", "bad"); return false; } localStorage.setItem("trs.syncFolder", folder.value); return true; };
    fill(v, h("div", { class: "page narrow" },
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("cloud"), h("h2", {}, "Encrypted sync")),
        h("div", { class: "muted", style: "margin-bottom:14px" }, "Connections, snippets and (optionally) the private keys they use, in one file encrypted with your passphrase (Argon2id + XChaCha20-Poly1305). The folder's provider never sees what is inside."),
        h("div", { class: "row nowrap" }, folder, h("button", { onclick: async () => { const p = await dialog.open({ directory: true, title: "Sync folder" }); if (p) { folder.value = p; localStorage.setItem("trs.syncFolder", p); } } }, "Choose…")),
        h("div", { style: "margin:14px 0" }, h("label", { class: "switch" }, keys, "Include private keys")),
        h("div", { class: "row" },
          h("button", { class: "primary", onclick: async () => {
            if (!need()) return;
            const p = await pass(); if (!p) return;
            try { fill(out, h("div", { class: "alert ok" }, icon("check"), await call("sync_export", { folder: folder.value, passphrase: p, includeKeys: keys.checked }))); } catch (e) { toast(e.message, "bad"); }
          } }, icon("upload"), "Export from this device"),
          h("button", { onclick: async () => {
            if (!need()) return;
            const p = await pass(); if (!p) return;
            try { fill(out, h("div", { class: "alert ok", style: "white-space:pre-wrap" }, icon("check"), await call("sync_import", { folder: folder.value, passphrase: p }))); await loadConnections(); } catch (e) { toast(e.message, "bad"); }
          } }, icon("download"), "Import into this device")),
        h("div", { style: "margin-top:12px" }, out),
        h("div", { class: "hint" }, "Import replaces entries with the same name and keeps the others. Existing local keys are never overwritten."))));
  },
};

// ---------- settings ----------

/** How alerts reach the user. The token and the webhook's address are never sent back to this window. */
async function renderNotify(card) {
  let s;
  try { s = await call("notify_settings"); } catch (e) { fill(card, h("div", { class: "alert bad" }, e.message)); return; }
  const again = () => renderNotify(card);
  const turnOff = async (channel, label) => {
    if (!(await dialog.ask(`Stop sending alerts to ${label} and delete its secret?`, { title: "Turn off", kind: "warning" }))) return;
    try { await call("notify_off", { channel }); } catch (e) { toast(e.message, "bad"); }
    await again();
  };
  const row = (label, on, detail, edit, channel) => h("div", { class: "kv-row" },
    h("span", { class: "k" }, label), h("span", { class: "v" }, on ? detail : "Off"),
    h("button", { class: "small", onclick: edit }, on ? "Change" : "Set up"),
    on ? h("button", { class: "small", onclick: () => turnOff(channel, label) }, "Turn off") : null);
  const test = h("button", { onclick: async () => {
    test.disabled = true;
    try { await call("notify_test"); toast("Sent. Check that it arrived.", "ok"); } catch (e) { toast(e.message, "bad"); }
    test.disabled = false;
  } }, "Send a test message");
  fill(card,
    h("div", { class: "card-head" }, icon("clock"), h("h2", {}, "Alerts")),
    h("div", { class: "kv-row" }, h("span", { class: "k" }, "Check servers in the background"),
      h("label", { class: "switch", style: "margin-left:auto" }, h("input", { type: "checkbox", "aria-label": "Check servers in the background", checked: s.background, onchange: async (e) => {
        try { await call("notify_background", { on: e.target.checked }); } catch (x) { toast(x.message, "bad"); }
        await again();
      } }))),
    h("div", { class: "hint" }, s.background
      ? "Every server with alerts is checked once a minute while this app is open, also when its window is minimized. Closing the window ends it; for a service, use: termirustin alert watch"
      : "Only the server whose monitor is on screen is checked, and warnings only show in this window."),
    row("Telegram", s.telegram, `Chat ${s.telegram_chat || "from the environment"}`, () => editTelegram(s, again), "telegram"),
    row("Webhook", s.webhook, "On", () => editWebhook(again), "webhook"),
    h("div", { class: "hint" }, "They get the server's name and the warning's text, which can include its address when it cannot be reached."),
    s.telegram || s.webhook ? h("div", { class: "row-btns" }, test) : null);
}
function editTelegram(s, done) {
  const token = h("input", { type: "password", autocomplete: "off", placeholder: s.telegram_chat ? "Leave empty to keep the current one" : "123456:ABC-def…" });
  const chat = h("input", { value: s.telegram_chat || "", placeholder: "123456789 or @channel" });
  modal({
    title: "Alerts through Telegram",
    body: h("div", { class: "form" },
      h("label", {}, "Bot token"), token, h("label", {}, "Chat"), chat,
      h("div", { class: "hint full" }, "Create a bot with @BotFather and write to it once, or add it to a group. @userinfobot tells you your chat's number. The token is kept in your system's password store.")),
    buttons: [{ label: "Cancel" }, { label: "Save", class: "primary", action: async () => { await call("notify_telegram", { token: token.value || null, chat: chat.value }); await done(); } }],
  });
}
function editWebhook(done) {
  const url = h("input", { type: "password", autocomplete: "off", placeholder: "https://…" });
  modal({
    title: "Alerts to a webhook",
    body: h("div", { class: "form" }, h("label", {}, "Address"), url,
      h("div", { class: "hint full" }, "Slack and Discord webhooks work as they are; any other address gets JSON with text, server, alert, raised and time. The address is kept in your system's password store.")),
    buttons: [{ label: "Cancel" }, { label: "Save", class: "primary", action: async () => { await call("notify_webhook", { url: url.value }); await done(); } }],
  });
}

sections.settings = {
  show() {
    const v = view("settings");
    head([icon("gear", "lg"), "Settings"]);
    const seg = (options, current, onPick) => {
      const el = h("div", { class: "seg" }, options.map(([value, label]) => h("button", { class: value === current ? "on" : "", onclick: () => { onPick(value); for (const b of el.children) b.classList.toggle("on", b.textContent === label); } }, label)));
      return el;
    };
    const alertsCard = h("div", { class: "card" });
    renderNotify(alertsCard);
    const version = h("span", { class: "v" }, "…");
    if (T.app && T.app.getVersion) T.app.getVersion().then((x) => { version.textContent = x; }, () => { version.textContent = "—"; });
    fill(v, h("div", { class: "page narrow" },
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("sun"), h("h2", {}, "Appearance")),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Theme"), h("span", { class: "spacer" }),
          seg([["system", "System"], ["light", "Light"], ["dark", "Dark"]], theme.get(), (x) => theme.set(x))),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Terminal font size"), h("span", { class: "spacer" }),
          seg([11, 12, 13, 14, 15, 16].map((n) => [n, String(n)]), fontSize(), (n) => {
            localStorage.setItem("trs.fontSize", String(n));
            for (const t of terms()) { t.term.options.fontSize = n; try { t.fit.fit(); } catch (_) {} }
          }))),
      alertsCard,
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("terminal"), h("h2", {}, "Keyboard")),
        h("div", { class: "grid2" },
          [["New terminal", isMac ? "⌘T" : "Ctrl+Shift+T"], ["Close tab", isMac ? "⌘W" : "Ctrl+Shift+W"], ["Split view", isMac ? "⌘D" : "Ctrl+Shift+D"], ["Switch tab", isMac ? "⌘1…9" : "Ctrl+1…9"],
           ["History", MOD + "J"], ["Snippets", MOD + "S"], ["AI command", MOD + "K"], ["AI assistant", MOD + "L"], ["Copy / Paste", `${MOD}C / ${MOD}V`]]
            .map(([k, x]) => h("div", { class: "kv-row" }, h("span", { class: "k" }, k), h("span", { class: "v" }, h("kbd", {}, x)))))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("sparkles"), h("h2", {}, "AI")),
        h("div", { class: "muted" }, "The assistant runs on the account you sign in to: Claude Code, Codex, or the Claude API. TERMIRUSTIN_AI_MODEL picks the Claude API model."),
        h("div", { class: "row-btns" }, h("button", { onclick: () => go("agents") }, "AI providers…"))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("info"), h("h2", {}, "About"), h("span", { class: "spacer" }),
          h("button", { onclick: () => go("about") }, "About TermiRustin")),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Version"), version),
        h("div", { class: "kv-row" }, h("span", { class: "k" }, "Command-line tool"), h("span", { class: "v mono" }, "termirustin")),
        h("div", { class: "hint", style: "margin-top:8px" }, "The app and the command-line tool share connections, keys, snippets, history, recordings and agent approvals."))));
  },
};

// ---------- about ----------

// A small Markdown reader for the built-in documents (headings, lists,
// tables, paragraphs, **bold**, `code` and links). Text is never parsed as HTML.
function inlineMd(text) {
  const out = [];
  const re = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\(([^)\s]+)\)|<(https:\/\/[^>\s]+)>/g;
  let last = 0, m;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index));
    if (m[1]) out.push(h("strong", {}, m[1]));
    else if (m[2]) out.push(h("code", {}, m[2]));
    else {
      const label = m[3] || m[5], url = m[4] || m[5];
      out.push(docLink(label, url));
    }
    last = re.lastIndex;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}
function docLink(label, url) {
  const local = { "LICENSE-MIT": "mit", "LICENSE-APACHE": "apache", "TERMS.md": "terms", "PRIVACY.md": "privacy", "THIRD_PARTY_LICENSES.md": "third-party" }[url];
  if (local) return h("a", { href: "#", onclick: (e) => { e.preventDefault(); showDoc(local); } }, label);
  if (/^https:\/\//.test(url)) return h("a", { href: "#", title: url, onclick: (e) => { e.preventDefault(); openLink(url); } }, label);
  return label;
}
function renderMd(text) {
  const root = h("div", { class: "md" });
  const lines = text.replace(/\r/g, "").split("\n");
  let para = [], list = null, table = null;
  const flush = () => {
    if (para.length) { root.append(h("p", {}, inlineMd(para.join(" ")))); para = []; }
    if (list) { root.append(list); list = null; }
    if (table) { root.append(h("div", { class: "md-table" }, table)); table = null; }
  };
  for (const raw of lines) {
    const line = raw.trimEnd();
    let m;
    if (!line.trim()) { flush(); continue; }
    if ((m = /^(#{1,3})\s+(.*)$/.exec(line))) { flush(); root.append(h("h" + (m[1].length + 1), {}, inlineMd(m[2]))); continue; }
    if (/^\|/.test(line)) {
      if (/^\|[\s:|-]+\|$/.test(line)) continue;
      const cells = line.replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
      if (!table) { if (para.length || list) flush(); table = h("table", {}, h("tr", {}, cells.map((c) => h("th", {}, inlineMd(c))))); }
      else table.append(h("tr", {}, cells.map((c) => h("td", {}, inlineMd(c)))));
      continue;
    }
    if ((m = /^\s*[-*]\s+(.*)$/.exec(line))) {
      if (para.length || table) flush();
      if (!list) list = h("ul");
      list.append(h("li", {}, inlineMd(m[1])));
      continue;
    }
    if (list && /^\s{2,}\S/.test(raw)) { list.lastChild.append(" ", ...inlineMd(line.trim())); continue; }
    if (list || table) flush();
    para.push(line.trim());
  }
  flush();
  return root;
}
async function openLink(url) {
  try { await call("open_link", { url }); } catch (e) { toast(e.message, "bad"); }
}
let aboutInfo = null;
async function aboutData() {
  if (!aboutInfo) aboutInfo = await call("about");
  return aboutInfo;
}
async function showDoc(key) {
  const info = await aboutData();
  const doc = info.docs.find((d) => d.key === key);
  if (!doc) return;
  const plain = key === "mit" || key === "apache";
  modal({
    title: doc.title, wide: true,
    body: plain ? h("pre", { class: "license-text" }, doc.text) : renderMd(doc.text.replace(/^# .*\n+/, "")),
    buttons: [{ label: "Close", class: "primary" }],
  });
}

sections.about = {
  async show() {
    const v = view("about");
    head([icon("info", "lg"), "About"]);
    let info;
    try { info = await aboutData(); } catch (e) { fill(v, h("div", { class: "page narrow" }, h("div", { class: "alert bad" }, e.message))); return; }
    const repo = info.repository;
    const profile = "https://github.com/" + info.handle;
    const crates = (/## Rust crates \((\d+)\)/.exec(info.docs.find((d) => d.key === "third-party").text) || [])[1];
    const versionText = `TermiRustin ${info.version} (${info.os} ${info.arch})`;
    const bullet = (ic, title, text) => h("div", { class: "about-point" }, icon(ic), h("div", {}, h("div", { class: "t" }, title), h("div", { class: "muted" }, text)));
    fill(v, h("div", { class: "page narrow about" },
      h("div", { class: "card about-hero" },
        h("img", { class: "logo-img big", src: "logo.png", alt: "TermiRustin logo" }),
        h("div", { class: "about-id" },
          h("div", { class: "about-name" }, "TermiRustin", h("span", { class: "badge info" }, "v" + info.version)),
          h("div", { class: "muted" }, "Open-source SSH workspace: terminal, files, monitoring, Docker, security audit, an AI assistant and an agent bridge — as a desktop app and on the command line."),
          h("div", { class: "about-by" }, "Made by ", h("strong", {}, info.author), " · ",
            h("a", { href: "#", onclick: (e) => { e.preventDefault(); openLink(profile); } }, "@" + info.handle)),
          h("div", { class: "row-btns" },
            h("button", { class: "primary", onclick: () => openLink(repo) }, icon("code"), "Source code"),
            h("button", { onclick: () => openLink(repo + "/issues") }, icon("edit"), "Report an issue"),
            h("button", { onclick: () => openLink(repo + "/releases") }, icon("download"), "Releases"),
            h("button", { onclick: async () => { await clipboard.writeText(versionText); toast("Version info copied.", "ok"); } }, icon("copy"), "Copy version info")))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("file"), h("h2", {}, "License")),
        h("p", {}, "TermiRustin is free and open-source software, licensed under the ", h("strong", {}, "MIT License"), " or the ",
          h("strong", {}, "Apache License 2.0"), ", at your option. You may use, copy, modify and share it, including commercially, as long as the license and copyright notice are kept."),
        h("p", { class: "muted" }, `Copyright © 2026 ${info.author} (${info.handle}).`),
        h("div", { class: "row-btns" },
          h("button", { onclick: () => showDoc("mit") }, "MIT License"),
          h("button", { onclick: () => showDoc("apache") }, "Apache License 2.0"),
          h("button", { onclick: () => showDoc("third-party") }, `Open-source components${crates ? ` (${Number(crates) + 2})` : ""}`))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("shield"), h("h2", {}, "Terms of use")),
        h("div", { class: "about-points" },
          bullet("check", "Provided as is", "No warranty. You are responsible for the commands you run, the files you change and the servers you manage with it."),
          bullet("key", "Authorised use only", "Use it only with servers, accounts and keys you own or are allowed to access, and within the law."),
          bullet("sparkles", "AI is optional and yours", "AI features use your own Claude API access; what you send is handled under Anthropic's terms. Suggested commands never run without your confirmation."),
          bullet("bot", "You approve every agent", "The Agent Bridge is off until you approve an agent; its commands are logged and shown in a labelled tab.")),
        h("div", { class: "row-btns" }, h("button", { onclick: () => showDoc("terms") }, "Read the full terms"))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("cloud"), h("h2", {}, "Privacy")),
        h("div", { class: "about-points" },
          bullet("x", "No account, no telemetry", "Nothing about you or your usage is sent to the author or to anyone else."),
          bullet("folder", "Your data stays on this computer", "Connections, snippets, history, recordings and logs are stored locally. A password is stored only if you ask for it, in your system's password store; 2FA codes never."),
          bullet("link", "Only what you use leaves it", "SSH traffic goes to your servers, AI requests to Anthropic, and Sync writes one file encrypted with your passphrase.")),
        h("div", { class: "row-btns" }, h("button", { onclick: () => showDoc("privacy") }, "Read the privacy notice"))),
      h("div", { class: "card" },
        h("div", { class: "card-head" }, icon("server"), h("h2", {}, "Details")),
        h("div", { class: "grid2" },
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "Version"), h("span", { class: "v" }, info.version)),
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "Platform"), h("span", { class: "v" }, `${info.os} · ${info.arch}`)),
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "Author"), h("span", { class: "v" }, `${info.author} (@${info.handle})`)),
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "License"), h("span", { class: "v" }, "MIT or Apache-2.0")),
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "Command-line tool"), h("span", { class: "v mono" }, "termirustin about")),
          h("div", { class: "kv-row" }, h("span", { class: "k" }, "Built with"), h("span", { class: "v" }, "Rust, Tauri, xterm.js"))),
        h("div", { class: "hint", style: "margin-top:10px" }, "“Claude” is a trademark of Anthropic, PBC. TermiRustin is an independent project, not affiliated with or endorsed by Anthropic or any other SSH-client vendor."))));
  },
};

// ---------- start ----------

buildNav();
for (const el of document.querySelectorAll("[data-icon]")) el.prepend(icon(el.dataset.icon));
buildTerminalView();
theme.apply();
$("#search").addEventListener("input", renderList);
$("#btn-add").addEventListener("click", () => editConnection(null));
$("#btn-import").addEventListener("click", importSsh);
document.addEventListener("keydown", (e) => {
  const mod = isMac ? e.metaKey : e.ctrlKey;
  if (!mod || $("#modal-root").children.length) return;
  const k = e.key.toLowerCase();
  if (/^[1-9]$/.test(e.key) && !e.shiftKey) {
    const t = term.tabs[Number(e.key) - 1];
    if (t) { e.preventDefault(); go("terminal"); activateTab(t.id); }
  } else if (k === "t" && (isMac ? !e.shiftKey : e.shiftKey)) {
    if (state.selected) { e.preventDefault(); openTerminal(state.selected); }
  } else if (k === "w" && (isMac || e.shiftKey) && state.section === "terminal" && term.active) {
    e.preventDefault(); closeTab(term.active);
  } else if (k === "d" && (isMac ? !e.shiftKey : e.shiftKey) && state.section === "terminal") {
    e.preventDefault(); toggleSplit().then(() => sections.terminal.show());
  } else if (k === "l" && (isMac || e.shiftKey) && state.section === "terminal") {
    e.preventDefault(); toggleAi();
  } else if (k === "f" && !e.shiftKey && WITH_LIST.has(state.section)) {
    e.preventDefault(); $("#search").focus();
  }
}, true);

go("connections");
loadConnections().then(syncConnected);
setInterval(syncConnected, 10000);
