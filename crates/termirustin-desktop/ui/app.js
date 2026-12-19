// TermiRustin desktop window. Plain JavaScript on top of Tauri's global API.
"use strict";

// Errors are kept for debugging and shown to the user as a toast.
window.__errors = [];
window.addEventListener("error", (e) => {
  window.__errors.push(`${e.message} @${e.lineno}:${e.colno}`);
  const t = document.getElementById("toasts");
  if (t) t.append(Object.assign(document.createElement("div"), { className: "toast bad", textContent: "Internal error: " + e.message }));
});
window.addEventListener("unhandledrejection", (e) => window.__errors.push("promise: " + (e.reason && e.reason.message || e.reason)));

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
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}
/** Replace an element's children, skipping null/false like h() does. */
function fill(el, ...children) {
  el.replaceChildren(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
}
function bytes(n) {
  if (!Number.isFinite(n)) return "—";
  const u = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return (i === 0 ? n.toFixed(0) : n.toFixed(1)) + " " + u[i];
}
function duration(s) {
  s = Math.floor(s);
  const d = Math.floor(s / 86400), hh = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${hh}h` : hh ? `${hh}h ${m}m` : `${m}m`;
}
function status(text) { $("#status-text").textContent = text || ""; }
function toast(text, kind = "") {
  const el = h("div", { class: "toast " + kind }, text);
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

// ---------- modal ----------

function modal({ title, body, buttons = [], wide = false, onClose }) {
  const back = h("div", { class: "modal-back" });
  const box = h("div", { class: "modal" + (wide ? " wide" : "") });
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
  const onKey = (e) => {
    if (e.key === "Escape") { e.stopPropagation(); close(undefined); }
    if (e.key === "Enter" && !e.shiftKey && e.target.tagName !== "TEXTAREA") {
      const primary = footer.querySelector("button.primary");
      if (primary) { e.preventDefault(); e.stopPropagation(); primary.click(); }
    }
  };
  document.addEventListener("keydown", onKey, true);
  $("#modal-root").append(back);
  const first = box.querySelector("input, textarea, select");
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
      if (!shown.length) list.append(h("div", { class: "empty", style: "padding:12px" }, "Nothing here."));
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
      body: h("pre", { class: "fingerprint" }, message),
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
        kind === "secret" ? h("div", { class: "hint", style: "margin-top:6px" }, "Used for this login only; never saved.") : null),
      buttons: [
        { label: "Cancel", action: () => answer(null) },
        { label: "Continue", class: "primary", action: () => answer(input.value) },
      ],
      onClose: () => answer(null),
    });
  }
});
listen("notice", (ev) => toast(ev.payload));

// ---------- state ----------

const state = {
  conns: [],
  selected: null,
  tabs: [],
  active: null,
  nextTab: 1,
};
const connected = new Set();

function conn(name) { return state.conns.find((c) => c.name === name); }

async function loadConnections() {
  try {
    state.conns = await call("list_connections");
  } catch (e) { toast(e.message, "bad"); }
  if (!state.selected && state.conns.length) state.selected = state.conns[0].name;
  if (state.selected && !conn(state.selected)) state.selected = state.conns[0] ? state.conns[0].name : null;
  renderSidebar();
  refreshHome();
}

function renderSidebar() {
  const q = $("#search").value.toLowerCase();
  const list = $("#conn-list");
  fill(list);
  const shown = state.conns.filter((c) =>
    !q || [c.name, c.destination, c.group || "", (c.tags || []).join(" "), c.notes || ""].join(" ").toLowerCase().includes(q));
  if (!state.conns.length) {
    list.append(h("div", { class: "empty", style: "padding:10px" }, "No connections yet."));
    return;
  }
  const groups = new Map();
  for (const c of shown) {
    const g = c.favorite ? "★ Favorites" : c.group || "Ungrouped";
    if (!groups.has(g)) groups.set(g, []);
    groups.get(g).push(c);
  }
  const order = [...groups.keys()].sort((a, b) =>
    (a === "★ Favorites" ? -1 : b === "★ Favorites" ? 1 : a === "Ungrouped" ? 1 : b === "Ungrouped" ? -1 : a.localeCompare(b)));
  for (const g of order) {
    if (groups.size > 1 || g !== "Ungrouped") list.append(h("div", { class: "group-title" }, g));
    for (const c of groups.get(g)) {
      list.append(h("div", {
        class: "conn" + (c.name === state.selected ? " selected" : ""),
        title: "Double-click to open a terminal",
        onclick: () => { state.selected = c.name; renderSidebar(); activate("home"); refreshHome(); },
        ondblclick: () => openTerminal(c.name),
      },
      h("span", { class: "dot" + (connected.has(c.name) ? " on" : "") }),
      h("div", { class: "meta" }, h("div", { class: "name" }, c.name), h("div", { class: "dest" }, c.destination)),
      c.favorite ? h("span", { class: "star" }, "★") : null));
    }
  }
}

// ---------- tabs ----------

function addTab({ kind, title, conn: connName, el, onShow, onHide, dispose, agent }) {
  const tab = { id: "t" + state.nextTab++, kind, title, conn: connName, el, onShow, onHide, dispose, agent, ended: false, recording: false };
  el.classList.add("view");
  $("#views").append(el);
  state.tabs.push(tab);
  renderTabs();
  activate(tab.id);
  return tab;
}

function findTab(id) { return state.tabs.find((t) => t.id === id); }

function activate(id) {
  const prev = findTab(state.active);
  if (prev && prev.id !== id && prev.onHide) prev.onHide();
  state.active = id;
  for (const t of state.tabs) t.el.classList.toggle("active", t.id === id);
  renderTabs();
  const t = findTab(id);
  if (t && t.onShow) t.onShow();
  $("#status-right").textContent = t && t.conn ? (conn(t.conn) || {}).destination || "" : "";
}

function closeTab(id) {
  const i = state.tabs.findIndex((t) => t.id === id);
  if (i < 0 || state.tabs[i].kind === "home") return;
  const t = state.tabs[i];
  if (t.dispose) t.dispose();
  t.el.remove();
  state.tabs.splice(i, 1);
  if (state.active === id) activate(state.tabs[Math.max(0, i - 1)].id);
  renderTabs();
}

function renderTabs() {
  const bar = $("#tabbar");
  fill(bar);
  for (const t of state.tabs) {
    bar.append(h("div", {
      class: "tab" + (t.id === state.active ? " active" : "") + (t.ended ? " ended" : ""),
      role: "tab",
      title: t.conn ? `${t.title} — ${(conn(t.conn) || {}).destination || ""}` : t.title,
      onclick: () => activate(t.id),
      onauxclick: (e) => { if (e.button === 1) closeTab(t.id); },
    },
    t.recording ? h("span", { class: "rec", title: "Recording" }, "●") : null,
    h("span", { class: "label" }, t.title),
    t.agent ? h("span", { class: "agent" }, `[${t.agent}]`) : null,
    t.kind === "home" ? null : h("span", { class: "x", title: "Close", onclick: (e) => { e.stopPropagation(); closeTab(t.id); } }, "×")));
  }
}

function activeTerminal() {
  const t = findTab(state.active);
  if (t && t.kind === "term" && !t.ended) return t;
  return null;
}

// ---------- home ----------

const home = { el: h("div", { class: "page" }) };

function refreshHome() {
  const el = home.el;
  fill(el);
  const c = conn(state.selected);
  if (!c) {
    el.append(h("div", { class: "welcome" },
      h("h2", {}, "Welcome to TermiRustin"),
      h("p", { class: "sub" }, "An SSH workspace: terminals in tabs, files, live monitoring, Docker, security audit, network checks, AI help and a bridge for AI agents."),
      h("ul", {},
        h("li", {}, "Add a server with ", h("b", {}, "+ New connection"), ", or import the hosts from ~/.ssh/config."),
        h("li", {}, "Double-click a connection to open a terminal tab."),
        h("li", {}, "Connections, keys and settings are shared with the termirustin command-line tool.")),
      h("div", { class: "row" },
        h("button", { class: "primary", onclick: () => editConnection(null) }, "+ New connection"),
        h("button", { onclick: importSsh }, "Import ~/.ssh/config"))));
    return;
  }
  const action = (title, desc, fn) => h("button", { class: "action", onclick: fn }, h("b", {}, title), h("span", {}, desc));
  const flag = (label, key, value, hint) => h("label", { class: "switch", title: hint || "" },
    h("input", { type: "checkbox", checked: value, onchange: async (e) => {
      try { await call("set_flag", { name: c.name, flag: key, value: e.target.checked }); await loadConnections(); }
      catch (err) { toast(err.message, "bad"); e.target.checked = !e.target.checked; }
    } }), label);
  el.append(
    h("div", { class: "hero" },
      h("div", { style: "flex:1" },
        h("div", { class: "title" }, c.name, c.favorite ? h("span", { class: "star", style: "color:var(--warn)" }, " ★") : null),
        h("div", { class: "sub mono" }, c.destination)),
      h("div", { class: "row" },
        h("button", { onclick: () => editConnection(c) }, "Edit"),
        h("button", { onclick: () => installKey(c) , title: "Generate a key if needed, install it on the server and use it from now on" }, "Use key login"),
        connected.has(c.name) ? h("button", { onclick: async () => { await call("disconnect", { name: c.name }); connected.delete(c.name); renderSidebar(); refreshHome(); } }, "Disconnect") : null,
        h("button", { class: "danger", onclick: () => deleteConnection(c) }, "Delete"))),
    h("div", { class: "actions" },
      action("Terminal", "Open a shell in a new tab", () => openTerminal(c.name)),
      action("Files", "Two-pane SFTP browser", () => openFiles(c.name)),
      action("Monitor", "Live CPU, memory, disk, network", () => openMonitor(c.name)),
      action("Docker", "Containers and Compose projects", () => openDocker(c.name)),
      action("Security audit", "Brute force and suspicious logins", () => openSecurity(c.name)),
      action("Network check", "Latency, throughput, packet loss", () => openNet(c.name))),
    h("h3", {}, "Details"),
    h("dl", { class: "kv" },
      h("dt", {}, "Host"), h("dd", {}, c.host),
      h("dt", {}, "Port"), h("dd", {}, String(c.port)),
      h("dt", {}, "User"), h("dd", {}, c.user),
      h("dt", {}, "Key"), h("dd", { class: "mono" }, c.identity_file || "ssh-agent / default keys / password"),
      h("dt", {}, "Jump host"), h("dd", {}, c.proxy_jump || "—"),
      h("dt", {}, "Group"), h("dd", {}, c.group || "—"),
      h("dt", {}, "Tags"), h("dd", {}, (c.tags || []).join(", ") || "—"),
      h("dt", {}, "Traffic quota"), h("dd", {}, c.quota ? `${c.quota.limit_gb} GB per month, resets on day ${c.quota.reset_day}` : "—"),
      h("dt", {}, "Notes"), h("dd", {}, c.notes || "—")),
    h("h3", {}, "Settings"),
    h("div", { class: "row", style: "gap:22px" },
      flag("Favorite", "favorite", c.favorite),
      flag("AI agents may use this server", "agent_allowed", c.agent_allowed, "Lets approved agents use this connection through the Agent Bridge"),
      flag("Scheduled network checks", "netcheck", c.netcheck, "Checked by `termirustin net watch`")));
}

async function installKey(c) {
  status(`Installing a key on ${c.name}…`);
  try { toast(await call("install_key", { name: c.name }), "ok"); connected.add(c.name); await loadConnections(); }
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
    reset: f("reset", c && c.quota ? c.quota.reset_day : "1", { type: "number", min: "1", max: "31" }),
  };
  const browse = h("button", { class: "small", onclick: async () => {
    const p = await dialog.open({ title: "Choose a private key", multiple: false, directory: false });
    if (p) fields.identity_file.value = p;
  } }, "Browse…");
  const row = (label, el) => [h("label", {}, label), el];
  modal({
    title: c ? `Edit ${c.name}` : "New connection",
    body: h("div", { class: "form" },
      row("Name", fields.name),
      row("Destination", fields.destination),
      row("Group", fields.group),
      row("Private key", h("div", { class: "row", style: "flex-wrap:nowrap" }, fields.identity_file, browse)),
      row("Jump host", fields.proxy_jump),
      row("Tags", fields.tags),
      row("Notes", fields.notes),
      row("Traffic quota", h("div", { class: "row", style: "flex-wrap:nowrap" }, fields.quota, h("span", { class: "hint" }, "reset day"), fields.reset)),
      h("div", { class: "hint full" }, "Passwords are never saved: you are asked when connecting. Unknown host keys are shown for you to confirm.")),
    buttons: [
      { label: "Cancel" },
      { label: c ? "Save" : "Add", class: "primary", action: async () => {
        const form = {};
        for (const k of ["name", "destination", "group", "identity_file", "proxy_jump", "tags", "notes"]) form[k] = fields[k].value;
        await call("save_connection", { form, original: c ? c.name : null });
        const q = parseFloat(fields.quota.value);
        await call("set_quota", { name: form.name.trim(), limitGb: q > 0 ? q : null, resetDay: parseInt(fields.reset.value, 10) || 1 });
        state.selected = form.name.trim();
        await loadConnections();
        activate(state.tabs[0].id);
      } },
    ],
  });
}

// ---------- terminal ----------

const termTheme = {
  background: "#11121a", foreground: "#d7dae6", cursor: "#f7763e", selectionBackground: "#3b4261",
  black: "#15161e", red: "#f7768e", green: "#9ece6a", yellow: "#e0af68", blue: "#7aa2f7", magenta: "#bb9af7", cyan: "#7dcfff", white: "#a9b1d6",
  brightBlack: "#414868", brightRed: "#ff899d", brightGreen: "#9fe044", brightYellow: "#faba4a", brightBlue: "#8db0ff", brightMagenta: "#c7a9ff", brightCyan: "#a4daff", brightWhite: "#c0caf5",
};

async function openTerminal(name, opts = {}) {
  const c = conn(name);
  if (!c) { toast(`No connection named ${name}`, "bad"); return null; }
  const host = h("div", { class: "term-host" });
  const wrap = h("div", { class: "term-wrap" }, host);
  const btn = (label, key, fn, title) => h("button", { onclick: fn, title: [title, key ? MOD + key : ""].filter(Boolean).join(" — ") }, label, key ? h("kbd", {}, MOD + key) : null);
  const recBtn = h("button", { title: "Record this tab (encrypted when a vault exists)" }, "● Record");
  const toolbar = h("div", { class: "toolbar" },
    btn("History", "J", () => termHistory(tab), "Pick a command you ran on this server"),
    btn("Snippets", "S", () => termSnippet(tab), "Insert a saved command"),
    btn("AI command", "K", () => termAi(tab), "Describe what you need; the command is inserted, not run"),
    btn("Explain", "L", () => termExplain(tab), "Explain the selection or the screen"),
    btn("Copy", "C", () => copySel(tab)),
    btn("Paste", "V", () => pasteInto(tab)),
    recBtn,
    h("span", { class: "spacer" }),
    btn("Files", "", () => openFiles(name)),
    btn("Monitor", "", () => openMonitor(name)));
  const el = h("div", {}, toolbar, wrap);
  const term = new Terminal({
    fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--mono"),
    fontSize: 13, cursorBlink: true, scrollback: 10000, allowProposedApi: false, theme: termTheme,
    macOptionIsMeta: true,
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  const tab = addTab({ kind: "term", title: name, conn: name, el, agent: opts.agent });
  tab.term = term;
  term.open(host);
  try { fit.fit(); } catch (_) {}
  const ro = new ResizeObserver(() => {
    if (!el.classList.contains("active")) return;
    try { fit.fit(); } catch (_) {}
  });
  ro.observe(host);
  tab.onShow = () => { setTimeout(() => { try { fit.fit(); } catch (_) {} term.focus(); }, 0); };
  tab.dispose = () => { ro.disconnect(); if (tab.termId) invoke("term_close", { id: tab.termId }); term.dispose(); };

  term.attachCustomKeyEventHandler((e) => {
    // Keys meant for a dialog never reach the shell.
    if ($("#modal-root").children.length) return false;
    if (e.type !== "keydown") return true;
    const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey;
    if (!mod) return true;
    const k = e.key.toLowerCase();
    const map = { j: termHistory, s: termSnippet, k: termAi, l: termExplain, c: copySel, v: pasteInto };
    if (map[k]) { e.preventDefault(); map[k](tab); return false; }
    return true;
  });
  term.onData((data) => { if (tab.termId && !tab.ended) invoke("term_write", { id: tab.termId, data }); });
  term.onResize(({ cols, rows }) => { if (tab.termId && !tab.ended) invoke("term_resize", { id: tab.termId, cols, rows }); });
  recBtn.addEventListener("click", async () => {
    if (!tab.termId) return;
    try {
      const r = await call("term_record", { id: tab.termId, cols: term.cols, rows: term.rows });
      tab.recording = r.recording;
      recBtn.classList.toggle("active", r.recording);
      recBtn.textContent = r.recording ? "■ Stop recording" : "● Record";
      renderTabs();
      toast(r.message, "ok");
    } catch (e) { toast(e.message, "bad"); }
  });

  const channel = new T.core.Channel();
  channel.onmessage = (ev) => {
    if (ev.kind === "data") term.write(b64ToBytes(ev.data));
    else if (ev.kind === "exit") ended(ev.code);
  };
  const ended = (code) => {
    if (tab.ended) return;
    tab.ended = true;
    tab.recording = false;
    renderTabs();
    wrap.append(h("div", { class: "ended-bar" },
      `Session ended${code !== null && code !== undefined ? ` (exit ${code})` : ""}.`,
      h("button", { class: "small", onclick: () => { closeTab(tab.id); openTerminal(name, opts); } }, "Reconnect"),
      h("button", { class: "small", onclick: () => closeTab(tab.id) }, "Close tab")));
  };

  term.write(`\x1b[2mConnecting to ${c.destination}…\x1b[0m\r\n`);
  status(`Connecting to ${name}…`);
  try {
    tab.termId = await call("open_terminal", { name, cols: term.cols, rows: term.rows, agent: opts.agent || null, onEvent: channel });
    connected.add(name);
    renderSidebar();
    status("");
    if (state.active === tab.id) term.focus();
  } catch (e) {
    status("");
    term.write(`\x1b[31m${e.message}\x1b[0m\r\n`);
    ended(null);
    if (opts.onError) opts.onError(e.message);
  }
  return tab;
}

async function termHistory(tab) {
  try {
    const items = (await call("history_list", { name: tab.conn })).map((c) => ({ label: c, value: c }));
    const v = await pick({ title: `History on ${tab.conn} — Enter inserts`, items });
    if (v) await call("term_insert", { id: tab.termId, text: v });
  } catch (e) { toast(e.message, "bad"); }
  tab.term.focus();
}

async function termSnippet(tab) {
  try {
    const snippets = await call("snippets_list");
    const items = snippets.map((s) => ({ label: s.name + (s.description ? ` — ${s.description}` : ""), second: s.command, value: s.command }));
    const cmd = await pick({ title: "Snippets — Enter inserts", items });
    if (!cmd) { tab.term.focus(); return; }
    const names = await call("snippet_placeholders", { command: cmd });
    const values = [];
    for (const n of names) {
      const v = await askText({ title: "Snippet value", label: `Value for {{${n}}}` });
      if (v === null) { tab.term.focus(); return; }
      values.push([n, v]);
    }
    await call("term_insert", { id: tab.termId, text: await call("snippet_render", { command: cmd, values }) });
  } catch (e) { toast(e.message, "bad"); }
  tab.term.focus();
}

async function termAi(tab) {
  const req = await askText({ title: "AI command", label: `Describe what you want to do on ${tab.conn}. The command is inserted at the prompt; nothing runs until you press Enter.` });
  if (!req || !req.trim()) { tab.term.focus(); return; }
  status("Asking Claude…");
  try {
    const s = await call("ai_suggest", { name: tab.conn, request: req });
    status("");
    modal({
      title: "Suggested command",
      wide: true,
      body: h("div", {},
        s.dangerous ? h("div", { class: "alert bad" }, "⚠ This command can destroy data. Read it before running it.") : null,
        h("pre", { class: "out" }, s.text)),
      buttons: [{ label: "Cancel" }, { label: "Insert at prompt", class: "primary", action: () => call("term_insert", { id: tab.termId, text: s.insert }) }],
      onClose: () => tab.term.focus(),
    });
  } catch (e) { status(""); toast(e.message, "bad"); tab.term.focus(); }
}

function screenText(term) {
  const sel = term.getSelection();
  if (sel && sel.trim()) return sel;
  const buf = term.buffer.active;
  const lines = [];
  const end = buf.baseY + term.rows;
  for (let i = Math.max(0, end - 120); i < end; i++) {
    const l = buf.getLine(i);
    if (l) lines.push(l.translateToString(true));
  }
  return lines.join("\n").replace(/\n+$/, "");
}

async function termExplain(tab) {
  const text = screenText(tab.term);
  if (!text.trim()) { toast("Nothing to explain."); return; }
  status("Asking Claude to explain…");
  try {
    const answer = await call("ai_explain", { name: tab.conn, text });
    status("");
    showText("Explanation", answer);
  } catch (e) { status(""); toast(e.message, "bad"); }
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

// ---------- agents opening tabs ----------

listen("agent-open", async (ev) => {
  const { connection, agent, command } = ev.payload;
  const current = state.active;
  toast(`AI agent ${agent} opened a tab on ${connection}:\n${command}`);
  const tab = await openTerminal(connection, {
    agent,
    onError: (msg) => invoke("agent_open_failed", { connection, agent, error: msg }),
  });
  // Keep the user's tab in front.
  if (tab && current) activate(current);
});
listen("agent-command", (ev) => {
  const { connection, agent, command } = ev.payload;
  status(`Agent ${agent} on ${connection}: ${command}`);
  const t = state.tabs.find((x) => x.kind === "term" && x.conn === connection && x.agent === agent && !x.ended);
  if (t && t.id !== state.active) {
    t.title = connection + " •";
    renderTabs();
    const restore = t.onShow;
    t.onShow = () => { t.title = connection; renderTabs(); t.onShow = restore; restore && restore(); };
  }
});

// ---------- monitor ----------

function spark(values, max) {
  const w = 200, hgt = 40;
  const m = max || Math.max(1, ...values);
  const pts = values.map((v, i) => `${(i / Math.max(1, values.length - 1)) * w},${hgt - (v / m) * (hgt - 2) - 1}`).join(" ");
  return `<svg class="spark" viewBox="0 0 ${w} ${hgt}" preserveAspectRatio="none"><polyline fill="none" stroke="#7aa2f7" stroke-width="1.5" points="${pts}"/></svg>`;
}
function barClass(p) { return p >= 90 ? "bar bad" : p >= 75 ? "bar warn" : "bar"; }

function openMonitor(name) {
  const page = h("div", { class: "page" }, h("div", { class: "empty" }, "Connecting…"));
  const el = h("div", {}, page);
  const hist = { cpu: [], mem: [], rx: [], tx: [] };
  let timer = null, quotaTimer = null, quota = null, busy = false, lastErr = null;
  const render = (m) => {
    const card = (k, v, d, extra = "") => `<div class="card"><div class="k">${k}</div><div class="v">${v}</div><div class="d">${d}</div>${extra}</div>`;
    const bar = (p) => `<div class="${barClass(p)}"><i style="width:${Math.min(100, p).toFixed(1)}%"></i></div>`;
    let html = `<div class="row"><h2>${m.hostname}</h2>${m.in_container ? '<span class="badge warn">container limits</span>' : ""}<span class="spacer"></span><span class="sub" style="margin:0">every 2 s</span></div>
      <div class="sub">${conn(name).destination} · up ${duration(m.uptime_secs)} · load ${m.load.map((x) => x.toFixed(2)).join(" ")}</div>
      <div class="cards">
        ${card("CPU", m.cpu_percent.toFixed(1) + "%", `${m.cpus} cores`, bar(m.cpu_percent) + spark(hist.cpu, 100))}
        ${card("Memory", m.mem_percent.toFixed(1) + "%", `${bytes(m.mem_used_kb * 1024)} of ${bytes(m.mem_total_kb * 1024)}`, bar(m.mem_percent) + spark(hist.mem, 100))}
        ${card("Disk /", m.disk_percent.toFixed(1) + "%", `${bytes(m.disk_used_kb * 1024)} of ${bytes(m.disk_total_kb * 1024)}`, bar(m.disk_percent))}
        ${card("Swap", m.swap_percent.toFixed(1) + "%", "", bar(m.swap_percent))}
        ${card("Network in", bytes(m.rx_bytes_per_sec) + "/s", `total ${bytes(m.rx_total)}`, spark(hist.rx))}
        ${card("Network out", bytes(m.tx_bytes_per_sec) + "/s", `total ${bytes(m.tx_total)}`, spark(hist.tx))}`;
    if (quota) {
      const p = quota.percent;
      html += card("Traffic this period", p.toFixed(1) + "%", `${(quota.used_bytes / 1e9).toFixed(2)} of ${(quota.limit_bytes / 1e9).toFixed(0)} GB · projected ${(quota.projected_bytes / 1e9).toFixed(1)} GB`, bar(p));
    }
    html += "</div>";
    if (lastErr) html += `<div class="alert warn">${lastErr}</div>`;
    page.innerHTML = html;
  };
  const tick = async () => {
    if (busy) return;
    busy = true;
    try {
      const { metrics: m } = await call("monitor_sample", { name });
      lastErr = null;
      for (const [k, v] of [["cpu", m.cpu_percent], ["mem", m.mem_percent], ["rx", m.rx_bytes_per_sec], ["tx", m.tx_bytes_per_sec]]) {
        hist[k].push(v); if (hist[k].length > 60) hist[k].shift();
      }
      connected.add(name);
      render(m);
    } catch (e) {
      fill(page, h("div", { class: "alert bad" }, e.message), h("button", { onclick: tick }, "Retry"));
    }
    busy = false;
  };
  const loadQuota = async () => {
    if (!(conn(name) || {}).quota) return;
    try { quota = await call("quota_status", { name }); } catch (e) { lastErr = "Traffic quota: " + e.message; }
  };
  const tab = addTab({ kind: "monitor", title: `Monitor · ${name}`, conn: name, el });
  tab.onShow = () => {
    if (!timer) { tick(); timer = setInterval(tick, 2000); }
    if (!quotaTimer) { loadQuota(); quotaTimer = setInterval(loadQuota, 60000); }
  };
  tab.onHide = () => { clearInterval(timer); timer = null; clearInterval(quotaTimer); quotaTimer = null; };
  tab.dispose = tab.onHide;
  tab.onShow();
}

// ---------- files ----------

function openFiles(name) {
  const mkPane = (side) => {
    const p = { side, path: "", entries: [], sel: null };
    p.input = h("input", { spellcheck: "false", onkeydown: (e) => { if (e.key === "Enter") load(p, p.input.value); } });
    p.body = h("div", { class: "pane-body" });
    p.el = h("div", { class: "pane" },
      h("div", { class: "pane-head" },
        h("span", { class: "title" }, side === "local" ? "This computer" : name),
        p.input,
        h("button", { class: "small", title: "Up", onclick: () => load(p, side === "local" ? joinLocal(p.path, "..") : joinRemote(p.path, "..")) }, "↑"),
        h("button", { class: "small", title: "Refresh", onclick: () => load(p, p.path) }, "⟳"),
        h("button", { class: "small", title: "New folder", onclick: () => mkdir(p) }, "+ Folder"),
        h("button", { class: "small danger", title: "Delete", onclick: () => del(p) }, "Delete"),
        side === "remote" ? h("button", { class: "small", title: "Edit a text file", onclick: () => edit(p) }, "Edit") : null),
      p.body);
    return p;
  };
  const local = mkPane("local"), remote = mkPane("remote");
  const progress = h("div", { class: "progress", style: "display:none" });
  const panes = h("div", { class: "panes" },
    local.el,
    h("div", { class: "mid" },
      h("button", { title: "Upload the selected local file", onclick: () => copy("up") }, "Upload →"),
      h("button", { title: "Download the selected remote file", onclick: () => copy("down") }, "← Download")),
    remote.el);
  const el = h("div", {}, panes, progress);

  async function load(p, path) {
    try {
      const r = p.side === "local" ? await call("local_list", { path }) : await call("remote_list", { name, path });
      p.path = r.path; p.entries = r.entries; p.sel = null;
      p.input.value = r.path;
      render(p);
    } catch (e) { toast(e.message, "bad"); p.input.value = p.path; }
  }
  function render(p) {
    const rows = [{ name: "..", kind: "dir", size: 0 }, ...p.entries.filter((e) => !e.name.startsWith(".") || showHidden)];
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
      h("td", { class: "name" + (isDir ? " is-dir" : "") }, isDir && e.name !== ".." ? e.name + "/" : e.name),
      h("td", { class: "num" }, isDir ? "" : bytes(e.size)),
      h("td", { class: "mono", style: "color:var(--muted)" }, e.modified ? new Date(e.modified * 1000).toLocaleString() : "")));
    }
    fill(p.body, h("table", {}, tbody));
  }
  let showHidden = false;
  const selected = (p) => p.entries.find((e) => e.name === p.sel);
  async function copy(dir) {
    const src = dir === "up" ? local : remote;
    const e = selected(src);
    if (!e || e.kind !== "file") { toast("Select a file first (folders are copied one file at a time).", "bad"); return; }
    const id = "x" + Date.now();
    progress.style.display = "flex";
    fill(progress, h("span", {}, `${dir === "up" ? "Uploading" : "Downloading"} ${e.name}`), h("div", { class: "bar" }, h("i", { id, style: "width:0%" })));
    try {
      const msg = dir === "up"
        ? await call("upload", { name, local: joinLocal(local.path, e.name), remoteDir: remote.path, transferId: id })
        : await call("download", { name, remote: joinRemote(remote.path, e.name), localDir: local.path, total: e.size, transferId: id });
      toast(msg, "ok");
      await load(dir === "up" ? remote : local, (dir === "up" ? remote : local).path);
    } catch (err) { toast(err.message, "bad"); }
    progress.style.display = "none";
  }
  async function mkdir(p) {
    const n = await askText({ title: "New folder", label: `In ${p.path}` });
    if (!n) return;
    try {
      if (p.side === "remote") await call("remote_mkdir", { name, path: joinRemote(p.path, n) });
      else toast("Create local folders with your file manager.");
      await load(p, p.path);
    } catch (e) { toast(e.message, "bad"); }
  }
  async function del(p) {
    const e = selected(p);
    if (!e || e.name === "..") return;
    if (p.side === "local") { toast("Delete local files with your file manager."); return; }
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
    area.addEventListener("keydown", (ev) => {
      if (ev.key === "Tab") { ev.preventDefault(); const s = area.selectionStart; area.setRangeText("\t", s, area.selectionEnd, "end"); }
    });
    modal({
      title: `${name}:${path}`, wide: true, body: area,
      buttons: [{ label: "Cancel" }, { label: "Save to server", class: "primary", action: async () => {
        if (area.value === text) return;
        await call("remote_write_text", { name, path, content: area.value });
        toast(`Saved ${path}`, "ok");
        await load(p, p.path);
      } }],
    });
  }
  const off = listen("transfer-progress", (ev) => {
    const bar = document.getElementById(ev.payload.id);
    if (bar) bar.style.width = (ev.payload.total ? (100 * ev.payload.done) / ev.payload.total : 100) + "%";
  });
  const tab = addTab({ kind: "files", title: `Files · ${name}`, conn: name, el });
  tab.dispose = () => off.then((f) => f());
  const hiddenToggle = h("label", { class: "switch hint", style: "margin-top:6px" }, h("input", { type: "checkbox", onchange: (e) => { showHidden = e.target.checked; render(local); render(remote); } }), "hidden files");
  panes.querySelector(".mid").append(hiddenToggle);
  load(local, null);
  load(remote, null);
}

// ---------- docker ----------

function openDocker(name) {
  const page = h("div", { class: "page" }, h("div", { class: "empty" }, "Loading…"));
  const el = h("div", {}, page);
  const act = async (fn, args, label) => {
    status(label);
    try { await call(fn, args); toast(label.replace("…", " done."), "ok"); } catch (e) { toast(e.message, "bad"); }
    status("");
    load();
  };
  async function load() {
    try {
      const d = await call("docker_overview", { name });
      // docker's own field names, as `docker ... --format json` prints them
      const containers = d.containers.map((c) => ({ name: c.Names, image: c.Image, state: c.State, status: c.Status, ports: c.Ports }));
      const compose = d.compose.map((p) => ({ name: p.Name, status: p.Status, config_files: p.ConfigFiles }));
      const stats = new Map(d.stats.map((s) => [s.Name, { cpu: s.CPUPerc, mem_usage: s.MemUsage }]));
      const rows = containers.map((c) => {
        const s = stats.get(c.name);
        const running = c.state === "running";
        return h("tr", {},
          h("td", {}, h("b", {}, c.name), h("div", { class: "hint mono" }, c.image)),
          h("td", {}, h("span", { class: "badge " + (running ? "ok" : c.state === "exited" ? "bad" : "warn") }, c.state), h("div", { class: "hint" }, c.status)),
          h("td", { class: "num" }, s ? s.cpu : "—"),
          h("td", { class: "num" }, s ? s.mem_usage : "—"),
          h("td", { class: "mono hint" }, c.ports || ""),
          h("td", {}, h("div", { class: "row", style: "flex-wrap:nowrap" },
            running ? h("button", { class: "small", onclick: () => act("docker_container", { name, container: c.name, action: "stop" }, `Stopping ${c.name}…`) }, "Stop")
                    : h("button", { class: "small", onclick: () => act("docker_container", { name, container: c.name, action: "start" }, `Starting ${c.name}…`) }, "Start"),
            h("button", { class: "small", onclick: () => act("docker_container", { name, container: c.name, action: "restart" }, `Restarting ${c.name}…`) }, "Restart"),
            h("button", { class: "small", onclick: async () => { try { showText(`Logs · ${c.name}`, await call("docker_logs", { name, container: c.name })); } catch (e) { toast(e.message, "bad"); } } }, "Logs"))));
      });
      fill(page, 
        h("div", { class: "row" }, h("h2", {}, `Docker on ${name}`), h("span", { class: "spacer" }), h("button", { onclick: load }, "Refresh")),
        h("div", { class: "sub" }, `${containers.length} containers, ${containers.filter((c) => c.state === "running").length} running`),
        containers.length ? h("table", {}, h("thead", {}, h("tr", {}, ...["Container", "State", "CPU", "Memory", "Ports", ""].map((x, i) => h("th", { class: i === 2 || i === 3 ? "num" : "" }, x)))), h("tbody", {}, rows)) : h("div", { class: "empty" }, "No containers."),
        h("h3", {}, "Compose projects"),
        compose.length ? h("table", {}, h("tbody", {}, compose.map((p) => h("tr", {},
          h("td", {}, h("b", {}, p.name)), h("td", {}, p.status), h("td", { class: "mono hint" }, p.config_files || ""),
          h("td", {}, h("div", { class: "row", style: "flex-wrap:nowrap" },
            ...["start", "stop", "restart"].map((a) => h("button", { class: "small", onclick: () => act("docker_compose", { name, project: p.name, action: a }, `${a} ${p.name}…`) }, a))))))))
          : h("div", { class: "empty" }, "No Compose projects."));
    } catch (e) {
      fill(page, h("h2", {}, `Docker on ${name}`), h("div", { class: "alert bad" }, e.message), h("button", { onclick: load }, "Retry"));
    }
  }
  addTab({ kind: "docker", title: `Docker · ${name}`, conn: name, el });
  load();
}

// ---------- security ----------

function openSecurity(name) {
  const page = h("div", { class: "page" });
  const el = h("div", {}, page);
  async function run() {
    fill(page, h("h2", {}, `Security audit · ${name}`), h("div", { class: "empty" }, "Reading the SSH auth log (read-only)…"));
    try {
      const r = await call("security_audit", { name });
      const ipRows = (list, bad) => list.map((ip) => h("tr", {},
        h("td", { class: "mono" }, ip.ip), h("td", { class: "num" }, String(ip.failures)), h("td", { class: "num" }, String(ip.successes)),
        h("td", { class: "hint" }, (ip.users_tried || []).slice(0, 6).join(", ")), h("td", { class: "hint" }, ip.first_seen || ""), h("td", { class: "hint" }, ip.last_seen || ""),
        h("td", {}, bad ? h("span", { class: "badge bad" }, "logged in after failures") : h("span", { class: "badge warn" }, "brute force"))));
      const head = h("thead", {}, h("tr", {}, ...["Address", "Failed", "Succeeded", "Users tried", "First", "Last", ""].map((x, i) => h("th", { class: i === 1 || i === 2 ? "num" : "" }, x))));
      fill(page, 
        h("div", { class: "row" }, h("h2", {}, `Security audit · ${name}`), h("span", { class: "spacer" }), h("button", { onclick: run }, "Run again")),
        h("div", { class: "sub" }, `${r.lines_read} log lines · ${r.total_failures} failed logins · ${r.total_successes} successful logins`),
        r.likely_compromised.length
          ? h("div", { class: "alert bad" }, h("b", {}, "⚠ Possible successful brute force. "), "These addresses logged in after many failures. Check those logins now.")
          : h("div", { class: "alert ok" }, "✓ No address logged in successfully after 5 or more failures."),
        r.likely_compromised.length ? h("table", {}, head.cloneNode(true), h("tbody", {}, ipRows(r.likely_compromised, true))) : null,
        h("h3", {}, "Suspicious addresses"),
        r.suspicious.length ? h("table", {}, head, h("tbody", {}, ipRows(r.suspicious, false))) : h("div", { class: "empty" }, "None."),
        h("h3", {}, "Recent successful logins"),
        r.accepted && r.accepted.length ? h("table", {}, h("tbody", {}, r.accepted.slice(-30).reverse().map(([time, user, ip, method]) => h("tr", {},
          h("td", { class: "hint" }, time), h("td", {}, user), h("td", { class: "mono" }, ip), h("td", { class: "hint" }, method))))) : h("div", { class: "empty" }, "None in the log."));
    } catch (e) {
      fill(page, h("h2", {}, `Security audit · ${name}`), h("div", { class: "alert bad" }, e.message), h("button", { onclick: run }, "Retry"));
    }
  }
  addTab({ kind: "security", title: `Security · ${name}`, conn: name, el });
  run();
}

// ---------- network ----------

function openNet(name) {
  const page = h("div", { class: "page" });
  const el = h("div", {}, page);
  const fmt = (v, unit, d = 1) => (v === null || v === undefined ? "—" : v.toFixed(d) + " " + unit);
  const pingTxt = (p) => (p ? `${p.loss_percent.toFixed(0)}% loss · ${fmt(p.avg_ms, "ms")}` : "—");
  function table(history) {
    if (!history.length) return h("div", { class: "empty" }, "No results yet.");
    return h("table", {},
      h("thead", {}, h("tr", {}, ...["Time", "SSH RTT", "Jitter", "Download", "Upload", "Ping here→server", "Ping server→internet"].map((x) => h("th", {}, x)))),
      h("tbody", {}, history.slice(0, 50).map((r) => h("tr", {},
        h("td", { class: "hint" }, new Date(r.time).toLocaleString()),
        h("td", {}, fmt(r.ssh_rtt_ms, "ms")), h("td", {}, fmt(r.jitter_ms, "ms")),
        h("td", {}, fmt(r.down_mbps, "Mbit/s")), h("td", {}, fmt(r.up_mbps, "Mbit/s")),
        h("td", {}, pingTxt(r.local_ping)), h("td", {}, pingTxt(r.remote_ping))))));
  }
  async function show() {
    let history = [];
    try { history = await call("net_history", { name }); } catch (_) {}
    fill(page, 
      h("div", { class: "row" }, h("h2", {}, `Network · ${name}`), h("span", { class: "spacer" }), h("button", { class: "primary", onclick: run }, "Run check")),
      h("div", { class: "sub" }, "Measures SSH round trip, throughput over SSH (4 MiB each way) and packet loss. Results are kept for 7 days; each run is compared with the median of the last 24 hours. Schedule checks with `termirustin net watch`."),
      h("h3", {}, "History"), table(history));
  }
  async function run() {
    page.querySelector("button.primary").disabled = true;
    status(`Checking the network path to ${name}…`);
    try {
      const v = await call("net_check", { name });
      const worse = v.comparisons.filter((c) => c.degraded);
      fill(page, 
        h("div", { class: "row" }, h("h2", {}, `Network · ${name}`), h("span", { class: "spacer" }), h("button", { class: "primary", onclick: run }, "Run again")),
        worse.length ? h("div", { class: "alert warn" }, "⚠ Worse than the 24-hour median: " + worse.map((c) => `${c.metric} (${c.value.toFixed(1)} vs ${c.median_24h.toFixed(1)})`).join(", "))
                     : h("div", { class: "alert ok" }, "✓ In line with the last 24 hours."),
        v.result.errors && v.result.errors.length ? h("div", { class: "alert bad" }, v.result.errors.join("\n")) : null,
        h("div", { class: "cards" },
          ...[["SSH round trip", fmt(v.result.ssh_rtt_ms, "ms"), "jitter " + fmt(v.result.jitter_ms, "ms")],
              ["Download", fmt(v.result.down_mbps, "Mbit/s"), "server → here"],
              ["Upload", fmt(v.result.up_mbps, "Mbit/s"), "here → server"],
              ["Here → server", pingTxt(v.result.local_ping), "ICMP ping"],
              ["Server → internet", pingTxt(v.result.remote_ping), "ping from the server"]].map(([k, val, d]) =>
            h("div", { class: "card" }, h("div", { class: "k" }, k), h("div", { class: "v", style: "font-size:18px" }, val), h("div", { class: "d" }, d)))),
        h("h3", {}, "History"), table(v.history));
    } catch (e) { toast(e.message, "bad"); show(); }
    status("");
  }
  addTab({ kind: "net", title: `Network · ${name}`, conn: name, el });
  show();
}

// ---------- tools: snippets ----------

function openTool(kind) {
  const existing = state.tabs.find((t) => t.kind === kind);
  if (existing) { activate(existing.id); if (existing.reload) existing.reload(); return; }
  ({ snippets: openSnippets, recordings: openRecordings, agents: openAgents, sync: openSync })[kind]();
}

function openSnippets() {
  const page = h("div", { class: "page" });
  const el = h("div", {}, page);
  async function load() {
    let list = [];
    try { list = await call("snippets_list"); } catch (e) { toast(e.message, "bad"); }
    fill(page, 
      h("div", { class: "row" }, h("h2", {}, "Snippets"), h("span", { class: "spacer" }), h("button", { class: "primary", onclick: () => edit(null) }, "+ New snippet")),
      h("div", { class: "sub" }, `Saved commands. {{placeholders}} are asked for when you insert one (${MOD}S in a terminal).`),
      list.length ? h("table", {}, h("tbody", {}, list.map((s) => h("tr", {},
        h("td", {}, h("b", {}, s.name), s.description ? h("div", { class: "hint" }, s.description) : null),
        h("td", { class: "mono" }, s.command),
        h("td", {}, h("div", { class: "row", style: "flex-wrap:nowrap" },
          h("button", { class: "small", onclick: () => insert(s) }, "Insert in terminal"),
          h("button", { class: "small", onclick: () => edit(s) }, "Edit"),
          h("button", { class: "small danger", onclick: async () => { await call("snippet_delete", { name: s.name }); load(); } }, "Delete")))))))
        : h("div", { class: "empty" }, "No snippets yet."));
  }
  async function insert(s) {
    const t = state.tabs.filter((x) => x.kind === "term" && !x.ended).pop();
    if (!t) { toast("Open a terminal first.", "bad"); return; }
    const names = await call("snippet_placeholders", { command: s.command });
    const values = [];
    for (const n of names) {
      const v = await askText({ title: "Snippet value", label: `Value for {{${n}}}` });
      if (v === null) return;
      values.push([n, v]);
    }
    await call("term_insert", { id: t.termId, text: await call("snippet_render", { command: s.command, values }) });
    activate(t.id);
  }
  function edit(s) {
    const name = h("input", { value: s ? s.name : "", placeholder: "restart-web" });
    const command = h("textarea", { rows: "3", style: "font-family:var(--mono)" });
    command.value = s ? s.command : "";
    const desc = h("input", { value: s ? s.description || "" : "" });
    modal({
      title: s ? `Edit ${s.name}` : "New snippet",
      body: h("div", { class: "form" }, h("label", {}, "Name"), name, h("label", {}, "Command"), command, h("label", {}, "Description"), desc,
        h("div", { class: "hint full" }, "Example: sudo systemctl restart {{service}}")),
      buttons: [{ label: "Cancel" }, { label: "Save", class: "primary", action: async () => {
        if (s && s.name !== name.value.trim()) await call("snippet_delete", { name: s.name });
        await call("snippet_save", { snippet: { name: name.value.trim(), command: command.value.trim(), description: desc.value.trim() || null, tags: [] } });
        load();
      } }],
    });
  }
  const tab = addTab({ kind: "snippets", title: "Snippets", el });
  tab.reload = load;
  load();
}

// ---------- tools: recordings ----------

let vaultPass = null;
async function getVaultPass() {
  if (vaultPass) return vaultPass;
  const p = await askText({ title: "Recording vault", label: "Passphrase of the recording vault", secret: true });
  if (p) vaultPass = p;
  return p;
}

function openRecordings() {
  const page = h("div", { class: "page" });
  const el = h("div", {}, page);
  async function load() {
    let v;
    try { v = await call("recordings"); } catch (e) { fill(page, h("div", { class: "alert bad" }, e.message)); return; }
    const search = h("input", { placeholder: "Search the text of all recordings…", style: "flex:1" });
    const results = h("div");
    const doSearch = async () => {
      if (!search.value.trim()) return;
      const needPass = v.recordings.some((r) => r.encrypted);
      const pass = needPass ? await getVaultPass() : null;
      try {
        const [hits, locked] = await call("recordings_search", { query: search.value, passphrase: pass });
        fill(results, 
          locked ? h("div", { class: "hint" }, `${locked} encrypted recording(s) skipped.`) : null,
          hits.length ? h("table", {}, h("tbody", {}, hits.map((x) => h("tr", { class: "clickable", onclick: () => play(x.file, x.time) },
            h("td", { class: "hint" }, x.file.split(/[\\/]/).pop()), h("td", { class: "num hint" }, x.time.toFixed(1) + " s"), h("td", { class: "mono" }, x.line)))))
            : h("div", { class: "empty" }, "No matches."));
      } catch (e) { vaultPass = null; toast(e.message, "bad"); }
    };
    search.addEventListener("keydown", (e) => { if (e.key === "Enter") doSearch(); });
    fill(page, 
      h("div", { class: "row" }, h("h2", {}, "Recordings"), h("span", { class: "spacer" }), h("button", { onclick: load }, "Refresh")),
      v.exists
        ? h("div", { class: "alert ok" }, `🔒 Encrypted recordings are on (vault created ${v.created}). Recording needs no passphrase; replaying and searching do.`)
        : h("div", { class: "alert warn" }, "Recordings are stored unencrypted. ",
            h("button", { class: "small", onclick: initVault }, "Create an encrypted vault")),
      h("div", { class: "sub" }, "Record a terminal with ● Record in its toolbar."),
      h("div", { class: "row" }, search, h("button", { onclick: doSearch }, "Search")),
      results,
      h("h3", {}, "All recordings"),
      v.recordings.length ? h("table", {}, h("tbody", {}, v.recordings.map((r) => h("tr", { class: "clickable", onclick: () => play(r.path, 0) },
        h("td", {}, r.name), h("td", {}, r.encrypted ? h("span", { class: "badge ok" }, "encrypted") : h("span", { class: "badge warn" }, "plain")), h("td", { class: "num" }, bytes(r.size))))))
        : h("div", { class: "empty" }, "No recordings yet."));
  }
  async function initVault() {
    const p = await askText({ title: "Create vault", label: "Choose a passphrase (8+ characters). It cannot be recovered.", secret: true });
    if (!p) return;
    const again = await askText({ title: "Create vault", label: "Repeat the passphrase", secret: true });
    if (again !== p) { toast("The passphrases do not match.", "bad"); return; }
    try { await call("vault_init", { passphrase: p }); vaultPass = p; toast("Vault created: new recordings are encrypted.", "ok"); } catch (e) { toast(e.message, "bad"); }
    load();
  }
  async function play(path, from) {
    let cast;
    try { cast = await call("recording_load", { path, passphrase: null }); }
    catch (e) {
      if (!/encrypted/.test(e.message)) { toast(e.message, "bad"); return; }
      const pass = await getVaultPass();
      if (!pass) return;
      try { cast = await call("recording_load", { path, passphrase: pass }); } catch (e2) { vaultPass = null; toast(e2.message, "bad"); return; }
    }
    openPlayer(path.split(/[\\/]/).pop(), cast, from);
  }
  const tab = addTab({ kind: "recordings", title: "Recordings", el });
  tab.reload = load;
  load();
}

function openPlayer(title, cast, from) {
  const host = h("div", { class: "term-host" });
  const speedSel = h("select", {}, ...[1, 2, 4, 8].map((s) => h("option", { value: s }, s + "×")));
  const pos = h("span", { class: "hint" });
  const toolbar = h("div", { class: "toolbar" }, h("button", { onclick: () => restart() }, "↺ Restart"), speedSel, pos);
  const el = h("div", {}, toolbar, h("div", { class: "term-wrap" }, host));
  const term = new Terminal({ cols: cast.width, rows: cast.height, theme: termTheme, fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--mono"), fontSize: 13, disableStdin: true });
  let timer = null;
  let i = 0;
  const restart = () => {
    clearTimeout(timer);
    term.reset();
    i = 0;
    // Jump straight to `from` (a search hit), then play on.
    while (i < cast.events.length && cast.events[i][0] < from) term.write(cast.events[i++][1]);
    step();
  };
  const step = () => {
    if (i >= cast.events.length) { pos.textContent = "finished"; return; }
    term.write(cast.events[i][1]);
    pos.textContent = `${cast.events[i][0].toFixed(1)} s`;
    const next = cast.events[i + 1];
    const wait = next ? Math.min(2, next[0] - cast.events[i][0]) / Number(speedSel.value) : 0;
    i++;
    timer = setTimeout(step, wait * 1000);
  };
  const tab = addTab({ kind: "player", title: `▶ ${title}`, el });
  term.open(host);
  tab.dispose = () => { clearTimeout(timer); term.dispose(); };
  restart();
}

// ---------- tools: agents ----------

function openAgents() {
  const page = h("div", { class: "page" });
  const el = h("div", {}, page);
  async function load() {
    let v;
    try { v = await call("agents_overview"); } catch (e) { fill(page, h("div", { class: "alert bad" }, e.message)); return; }
    const set = async (name, approved) => { try { await call("agent_set", { name, approved }); load(); } catch (e) { toast(e.message, "bad"); } };
    fill(page, 
      h("div", { class: "row" }, h("h2", {}, "AI agents"), h("span", { class: "spacer" }), h("button", { onclick: load }, "Refresh")),
      h("div", { class: "sub" }, "Agents such as Claude Code reach your servers through the Agent Bridge. While this window is open, their commands run in a tab labelled with the agent's name, so you see what they do."),
      h("pre", { class: "out" }, "claude mcp add termirustin -- termirustin agent serve\n# without run_command:\nclaude mcp add termirustin -- termirustin agent serve --read-only"),
      h("h3", {}, "Waiting for approval"),
      v.registry.pending.length ? h("table", {}, h("tbody", {}, v.registry.pending.map((a) => h("tr", {},
        h("td", {}, h("b", {}, a.name)), h("td", { class: "hint" }, "asked " + a.first_seen),
        h("td", {}, h("button", { class: "small primary", onclick: () => set(a.name, true) }, "Approve"), " ", h("button", { class: "small", onclick: () => set(a.name, false) }, "Deny"))))))
        : h("div", { class: "empty" }, "No agent is waiting."),
      h("h3", {}, "Approved agents"),
      v.registry.approved.length ? h("table", {}, h("tbody", {}, v.registry.approved.map((a) => h("tr", {},
        h("td", {}, h("b", {}, a.name)), h("td", { class: "hint" }, "since " + a.approved_at),
        h("td", {}, h("button", { class: "small danger", onclick: () => set(a.name, false) }, "Revoke"))))))
        : h("div", { class: "empty" }, "None."),
      h("h3", {}, "Servers agents may use"),
      h("div", {}, v.allowed.length ? v.allowed.join(", ") : h("span", { class: "hint" }, "None. Turn it on per connection under Settings on its page.")),
      h("h3", {}, "Activity (latest first)"),
      v.log.length ? h("table", {}, h("thead", {}, h("tr", {}, ...["Time", "Agent", "Tool", "Server", "Arguments", "Outcome"].map((x) => h("th", {}, x)))),
        h("tbody", {}, v.log.map((e) => h("tr", {},
          h("td", { class: "hint" }, e.time), h("td", {}, e.agent), h("td", {}, e.tool), h("td", {}, e.connection || ""),
          h("td", { class: "mono" }, e.arguments && e.arguments.command ? e.arguments.command : JSON.stringify(e.arguments || {})),
          h("td", {}, h("span", { class: "badge " + (e.outcome.startsWith("ok") ? "ok" : "bad") }, e.outcome))))))
        : h("div", { class: "empty" }, "No agent activity yet."));
  }
  const tab = addTab({ kind: "agents", title: "AI agents", el });
  tab.reload = load;
  load();
}

// ---------- tools: sync ----------

function openSync() {
  const folder = h("input", { placeholder: "A folder synced between your devices (Dropbox, iCloud Drive, Syncthing…)", style: "flex:1" });
  const keys = h("input", { type: "checkbox", checked: true });
  const out = h("div");
  const pass = async (confirmNew) => {
    const p = await askText({ title: "Sync passphrase", label: "The same passphrase on every device. It cannot be recovered.", secret: true });
    if (!p || !confirmNew) return p;
    return p;
  };
  const page = h("div", { class: "page" },
    h("h2", {}, "Encrypted sync"),
    h("div", { class: "sub" }, "Connections, snippets and (optionally) the private keys they use, in one file encrypted with your passphrase (Argon2id + XChaCha20-Poly1305). The folder's provider never sees what is inside."),
    h("div", { class: "row" }, folder, h("button", { onclick: async () => { const p = await dialog.open({ directory: true, title: "Sync folder" }); if (p) folder.value = p; } }, "Choose folder…")),
    h("label", { class: "switch", style: "margin:10px 0" }, keys, "Include private keys"),
    h("div", { class: "row" },
      h("button", { class: "primary", onclick: async () => {
        if (!folder.value) { toast("Choose a folder first.", "bad"); return; }
        const p = await pass(true); if (!p) return;
        try { fill(out, h("div", { class: "alert ok" }, await call("sync_export", { folder: folder.value, passphrase: p, includeKeys: keys.checked }))); } catch (e) { toast(e.message, "bad"); }
      } }, "Export from this device"),
      h("button", { onclick: async () => {
        if (!folder.value) { toast("Choose a folder first.", "bad"); return; }
        const p = await pass(false); if (!p) return;
        try { fill(out, h("div", { class: "alert ok", style: "white-space:pre-wrap" }, await call("sync_import", { folder: folder.value, passphrase: p }))); await loadConnections(); } catch (e) { toast(e.message, "bad"); }
      } }, "Import into this device")),
    out,
    h("p", { class: "hint" }, "Import replaces entries with the same name and keeps the others. Existing local keys are never overwritten."));
  addTab({ kind: "sync", title: "Sync", el: h("div", {}, page) });
}

// ---------- start ----------

$("#search").addEventListener("input", renderSidebar);
$("#btn-add").addEventListener("click", () => editConnection(null));
$("#btn-import").addEventListener("click", importSsh);
for (const b of document.querySelectorAll("[data-tool]")) b.addEventListener("click", () => openTool(b.dataset.tool));
document.addEventListener("keydown", (e) => {
  const mod = isMac ? e.metaKey : e.ctrlKey;
  if (!mod || $("#modal-root").children.length) return;
  if (/^[1-9]$/.test(e.key) && !e.shiftKey) {
    const t = state.tabs[Number(e.key) - 1];
    if (t) { e.preventDefault(); activate(t.id); }
  } else if (e.key.toLowerCase() === "t" && e.shiftKey && !isMac || (isMac && e.key === "t" && !e.shiftKey)) {
    if (state.selected) { e.preventDefault(); openTerminal(state.selected); }
  } else if (e.key.toLowerCase() === "w" && (e.shiftKey || isMac)) {
    e.preventDefault(); closeTab(state.active);
  }
}, true);

addTab({ kind: "home", title: "Home", el: home.el });
loadConnections();
