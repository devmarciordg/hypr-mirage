"use strict";
// hypr-mirage interface. State arrives from the Rust backend as one snapshot (`__mirageState`) and
// a lighter status (`__mirageStatus`); every action goes back as `ipc.postMessage({cmd, ...})`.

const $ = (s, r = document) => r.querySelector(s);
const post = (o) => window.ipc.postMessage(JSON.stringify(o));
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const fmtT = (s) => { s = Math.max(0, Math.round(s)); return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0"); };
const IC = {
  pause: '<path d="M6 4v16M18 4v16"/>', play: '<path d="M7 4l13 8-13 8z"/>', mute: '<path d="M4 9v6h4l5 4V5L8 9H4zM17 9l4 6M21 9l-4 6"/>',
  vol: '<path d="M4 9v6h4l5 4V5L8 9H4zM17 8a5 5 0 010 8"/>', reload: '<path d="M20 11a8 8 0 10-2.3 6M20 4v7h-7"/>', next: '<path d="M5 4l10 8-10 8zM19 4v16"/>',
  stop: '<rect x="6" y="6" width="12" height="12"/>', star: '<path d="M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1-5.4-2.9-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z"/>',
};
const icon = (n) => `<svg viewBox="0 0 24 24">${IC[n]}</svg>`;

const S = { snap: null, view: "library", fav: false, q: "", sort: "name", size: "m", sel: null, target: "all", drag: false, sig: {} };
const items = () => (S.snap && S.snap.library) || [];
const byPath = (p) => items().find((i) => i.path === p);
const thumb = (i) => (i ? i.thumb : "");

/* ---------- dropdown ---------- */
let openDd = null;
function closeDd() {
  if (!openDd) return;
  openDd.menu.remove(); openDd.btn.setAttribute("aria-expanded", "false");
  document.removeEventListener("mousedown", ddDown, true); document.removeEventListener("keydown", ddKey, true); window.removeEventListener("scroll", ddScroll, true);
  openDd = null;
}
const ddDown = (e) => { if (openDd && !openDd.menu.contains(e.target) && e.target !== openDd.btn) closeDd(); };
const ddScroll = (e) => { if (openDd && !openDd.menu.contains(e.target)) closeDd(); };
function ddHl(i) { const d = openDd; d.hl = (i + d.els.length) % d.els.length; d.els.forEach((el, n) => el.classList.toggle("hl", n === d.hl)); d.els[d.hl].scrollIntoView({ block: "nearest" }); }
function ddKey(e) {
  if (!openDd) return;
  const k = e.key;
  if (k === "Escape") { e.preventDefault(); const b = openDd.btn; closeDd(); b.focus(); }
  else if (k === "ArrowDown") { e.preventDefault(); ddHl(openDd.hl + 1); }
  else if (k === "ArrowUp") { e.preventDefault(); ddHl(openDd.hl - 1); }
  else if (k === "Enter" || k === " ") { e.preventDefault(); openDd.els[openDd.hl].click(); }
  else if (k === "Tab") closeDd();
}
/** Fills `host` with a dropdown. `opts` is [[value, label], ...]. Returns a setter for the value. */
function dd(host, opts, value, onChange, cls = "") {
  host.innerHTML = "";
  const wrap = document.createElement("div"); wrap.className = "dd " + cls;
  const btn = document.createElement("button"); btn.type = "button"; btn.className = "dd-btn";
  btn.setAttribute("aria-haspopup", "listbox"); btn.setAttribute("aria-expanded", "false");
  wrap.append(btn); host.append(wrap);
  let cur = value;
  const label = () => { const o = opts.find((x) => x[0] === cur); btn.textContent = o ? o[1] : ""; };
  label();
  const open = () => {
    if (openDd && openDd.btn === btn) return closeDd();
    closeDd();
    const menu = document.createElement("div"); menu.className = "dd-menu"; menu.setAttribute("role", "listbox");
    const els = opts.map(([v, l]) => {
      const b = document.createElement("button"); b.type = "button"; b.className = "dd-item" + (v === cur ? " sel" : ""); b.textContent = l;
      b.onmousemove = () => openDd && ddHl(els.indexOf(b));
      b.onclick = () => { cur = v; label(); closeDd(); btn.focus(); onChange(v); };
      menu.append(b); return b;
    });
    document.body.append(menu);
    const r = btn.getBoundingClientRect(); menu.style.minWidth = r.width + "px";
    const below = innerHeight - r.bottom - 8, above = r.top - 8, up = below < 200 && above > below;
    menu.style.maxHeight = Math.max(120, Math.min(420, up ? above : below)) + "px";
    const h = Math.min(menu.offsetHeight, parseFloat(menu.style.maxHeight));
    menu.style.top = Math.round(up ? r.top - h - 4 : r.bottom + 4) + "px";
    menu.style.left = Math.round(Math.max(8, Math.min(r.left, innerWidth - menu.offsetWidth - 8))) + "px";
    btn.setAttribute("aria-expanded", "true");
    openDd = { menu, btn, els, hl: 0 };
    document.addEventListener("mousedown", ddDown, true); document.addEventListener("keydown", ddKey, true); window.addEventListener("scroll", ddScroll, true);
    ddHl(Math.max(0, opts.findIndex((o) => o[0] === cur)));
  };
  btn.onclick = open;
  btn.onkeydown = (e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); open(); } };
  return (v) => { cur = v; label(); };
}

/* ---------- toast ---------- */
let toastTimer = 0;
function toast(kind, msg) {
  const el = $("#toast");
  const k = "toast." + msg;
  el.textContent = STR.en[k] ? t(k) : msg;
  el.className = "toast " + (kind || "");
  el.hidden = false; clearTimeout(toastTimer); toastTimer = setTimeout(() => (el.hidden = true), 3500);
}

/* ---------- header ---------- */
const TABS = ["library", "favorites", "create", "displays", "settings"];
function renderTabs() {
  const favN = items().filter((i) => i.fav).length;
  $("#tabs").innerHTML = TABS.map((v) => {
    const n = v === "library" ? items().length : v === "favorites" ? favN : "";
    return `<button class="tab${S.view === v ? " on" : ""}" role="tab" data-v="${v}" aria-selected="${S.view === v}">${t("tab." + v)}${n !== "" ? `<small>${n}</small>` : ""}</button>`;
  }).join("");
}
function renderNow() {
  const st = (S.snap && S.snap.status) || {};
  const state = st.state || "stopped";
  const title = st.activeTitle ? esc(st.activeTitle) : t("now.none");
  const ram = st.memoryMb != null ? ` · ${t("foot.ram", { mb: st.memoryMb.toFixed(0) })}` : "";
  $("#now").innerHTML = `<div class="pill ${state}"><b class="dot"></b><span>${title}</span><i>${t("state." + state)}${ram}</i></div>
    <div class="ctl">
      <button class="ico" data-a="pause" title="${t(st.paused ? "btn.resume" : "btn.pause")}" ${st.workerCount ? "" : "disabled"}>${icon(st.paused ? "play" : "pause")}</button>
      <button class="ico" data-a="mute" title="${t(st.muted ? "btn.unmute" : "btn.mute")}">${icon(st.muted ? "mute" : "vol")}</button>
      <button class="ico" data-a="reload" title="${t("btn.reload")}" ${st.workerCount ? "" : "disabled"}>${icon("reload")}</button>
      <button class="ico" data-a="next" title="${t("btn.next")}">${icon("next")}</button>
    </div>`;
}
function renderFoot() {
  const s = S.snap; if (!s) return;
  const st = s.status || {};
  $("#foot").innerHTML = `<span>${t("foot.summary", { n: items().length, m: (s.monitors || []).length })}</span>` +
    (st.workerCount ? `<span>${t("foot.workers", { n: st.workerCount })}</span>` : "") + (st.lastError ? `<span style="color:#ff8a7a">${esc(st.lastError)}</span>` : "") +
    `<span style="margin-left:auto">v${esc(s.version)}</span>`;
}

/* ---------- tint from the playing wallpaper ---------- */
const TINT = ["--accent", "--accent-hi", "--accent-soft", "--on-accent"];
let tintFor = null, tintToken = 0;
function dominant(url) {
  return new Promise((res) => {
    const img = new Image();
    img.onload = () => {
      try {
        const c = document.createElement("canvas"); c.width = 32; c.height = 18;
        const g = c.getContext("2d"); g.drawImage(img, 0, 0, 32, 18);
        const d = g.getImageData(0, 0, 32, 18).data, bins = Array.from({ length: 12 }, () => ({ w: 0, r: 0, g: 0, b: 0 }));
        for (let i = 0; i < d.length; i += 4) {
          const [r, gg, b] = [d[i] / 255, d[i + 1] / 255, d[i + 2] / 255], mx = Math.max(r, gg, b), mn = Math.min(r, gg, b), v = mx, s = mx ? (mx - mn) / mx : 0;
          if (s < 0.2 || v < 0.2) continue;
          let h = mx === r ? ((gg - b) / (mx - mn)) % 6 : mx === gg ? (b - r) / (mx - mn) + 2 : (r - gg) / (mx - mn) + 4;
          h = (h * 60 + 360) % 360; const k = bins[Math.floor(h / 30) % 12], w = s * v;
          k.w += w; k.r += r * w; k.g += gg * w; k.b += b * w;
        }
        const best = bins.reduce((a, b) => (b.w > a.w ? b : a));
        if (best.w < 0.5) return res(null);
        res([best.r / best.w, best.g / best.w, best.b / best.w]);
      } catch { res(null); }
    };
    img.onerror = () => res(null); img.src = url;
  });
}
function rgbHsl([r, g, b]) {
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b), l = (mx + mn) / 2, d = mx - mn;
  if (!d) return [0, 0, l];
  const s = d / (1 - Math.abs(2 * l - 1)); let h = mx === r ? ((g - b) / d) % 6 : mx === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [(h * 60 + 360) % 360, s, l];
}
async function applyTint() {
  const st = (S.snap && S.snap.status) || {};
  const it = st.state === "running" || st.state === "paused" ? byPath(st.activePath) : null;
  const key = it ? it.path : null;
  if (key === tintFor) return; tintFor = key;
  const my = ++tintToken, root = document.documentElement.style;
  if (!it) return TINT.forEach((v) => root.removeProperty(v));
  const rgb = await dominant(it.thumb); if (my !== tintToken) return;
  if (!rgb) return TINT.forEach((v) => root.removeProperty(v));
  const [h, s] = rgbHsl(rgb), sat = Math.round(Math.min(0.85, Math.max(0.5, s)) * 100);
  root.setProperty("--accent", `hsl(${h.toFixed(0)} ${sat}% 62%)`); root.setProperty("--accent-hi", `hsl(${h.toFixed(0)} ${sat}% 74%)`);
  root.setProperty("--accent-soft", `hsl(${h.toFixed(0)} ${sat}% 62% / .16)`); root.setProperty("--on-accent", "#0b0c0d");
}

/* ---------- library ---------- */
function renderStage() {
  const s = S.snap; if (!s) return;
  const st = s.status || {}, live = st.state === "running" || st.state === "paused";
  const mons = s.monitors || [];
  let map = "";
  if (mons.length) {
    const x0 = Math.min(...mons.map((m) => m.x)), y0 = Math.min(...mons.map((m) => m.y));
    const w = Math.max(...mons.map((m) => m.x + m.width)) - x0, h = Math.max(...mons.map((m) => m.y + m.height)) - y0;
    const stageW = $("#stage").clientWidth, narrow = stageW < 640;
    const k = Math.min((narrow ? Math.min(300, stageW - 36) : Math.max(150, Math.min(300, stageW * 0.34))) / w, (narrow ? 84 : 118) / h);
    map = `<div class="st-map" style="width:${Math.round(w * k)}px;height:${Math.round(h * k)}px">` + mons.map((m) => {
      const it = byPath(m.assigned);
      return `<div class="mon ${it ? "has" : ""}" style="left:${Math.round((m.x - x0) * k)}px;top:${Math.round((m.y - y0) * k)}px;width:${Math.round(m.width * k) - 4}px;height:${Math.round(m.height * k) - 4}px">${it ? `<img src="${esc(it.thumb)}" alt="">` : ""}<span>${esc(m.name)} ${m.width}×${m.height}</span></div>`;
    }).join("") + "</div>";
  }
  const stage = $("#stage"); stage.classList.toggle("live", live);
  stage.innerHTML = `<div><div class="st-kicker">${live ? t("state." + st.state) : t("now.none")}</div><h1 class="st-name">${esc(live && st.activeTitle ? st.activeTitle : t("now.pick"))}</h1></div>${map}`;
}
function visible() {
  const q = S.q.trim().toLowerCase();
  let l = items().filter((i) => (!S.fav || i.fav) && (!q || i.title.toLowerCase().includes(q)));
  l = [...l].sort(S.sort === "recent" ? (a, b) => b.mtime - a.mtime : (a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: "base" }));
  return l;
}
function renderGrid() {
  const g = $("#grid"); g.className = "grid " + S.size;
  const live = new Set(((S.snap && S.snap.monitors) || []).map((m) => m.assigned).filter(Boolean));
  const l = visible();
  if (!l.length) {
    const none = !items().length ? "lib.empty" : S.fav && !S.q ? "lib.noFav" : "lib.noMatch";
    const hint = none === "lib.empty" ? "lib.emptyHint" : none === "lib.noFav" ? "lib.noFavHint" : "";
    g.innerHTML = `<div class="empty"><b>${t(none)}</b>${hint ? t(hint) : ""}</div>`; return;
  }
  g.innerHTML = l.map((i) => `<button class="card${S.sel === i.path ? " sel" : ""}${live.has(i.path) ? " live" : ""}" data-p="${esc(i.path)}" title="${esc(i.title)}"><img src="${esc(i.thumb)}" alt="" loading="lazy">${i.fav ? '<span class="fav">★</span>' : ""}<span class="ct">${esc(i.title)}</span></button>`).join("");
}
function renderInspector() {
  const host = $("#insp"), it = byPath(S.sel), mons = (S.snap && S.snap.monitors) || [];
  const sig = JSON.stringify([it, mons.map((m) => m.name), S.target, S.view]);
  if (sig === S.sig.insp || S.drag) return; S.sig.insp = sig;
  if (!it) { host.innerHTML = `<div class="insp-empty">${t("insp.pick")}</div>`; return; }
  const st = (S.snap.status) || {}, applied = mons.some((m) => m.assigned === it.path);
  host.innerHTML = `
    <div class="prev"><img src="${esc(it.thumb)}" alt=""><button class="ico star" data-a="fav" title="${t("btn.favorite")}" style="${it.fav ? "color:var(--accent)" : ""}">${icon("star")}</button></div>
    <h2>${esc(it.title)}</h2><div class="path">${esc(it.path)}</div>
    <label class="field">${t("insp.display")}<span id="i-mon"></span></label>
    <div class="row"><button class="btn-main grow" data-a="apply">${t("btn.apply")}</button><button class="btn" data-a="stop" ${st.workerCount ? "" : "disabled"}>${t("btn.stop")}</button><button class="ico" data-a="folder" title="${t("btn.openFolder")}"><svg viewBox="0 0 24 24"><path d="M3 7h6l2 2h10v10H3z"/></svg></button></div>
    <h3>${t("insp.audio")}</h3>
    <label class="field chk"><input type="checkbox" id="i-snd" ${it.muted ? "" : "checked"}> ${t("insp.audio")}</label>
    <label class="field">${t("insp.volume")}<span class="row"><input type="range" id="i-vol" min="0" max="100" value="${it.volume ?? 100}" ${it.muted ? "disabled" : ""}><span class="val" id="i-volv">${it.volume ?? 100}%</span></span></label>
    <label class="field">${t("insp.align")}<span id="i-align"></span></label>
    <label class="field">${t("insp.speed")}<span class="row"><input type="range" id="i-spd" min="0.25" max="2" step="0.05" value="${it.speed}"><span class="val" id="i-spdv">${it.speed.toFixed(2)}×</span></span></label>
    ${it.imported ? `<button class="btn" data-a="remove">${t("btn.remove")}</button>` : ""}`;
  dd($("#i-mon"), [["all", t("insp.all")], ...mons.map((m) => [m.name, `${m.name} ${m.width}×${m.height}`])], S.target, (v) => { S.target = v; S.sig.insp = ""; }, "grow");
  dd($("#i-align"), ["cover", "contain", "stretch", "center"].map((a) => [a, t("align." + a)]), it.alignment, (v) => setPrefs({ alignment: v }), "grow");
  const prefs = () => ({ muted: !$("#i-snd").checked, volume: +$("#i-vol").value, speed: +$("#i-spd").value });
  $("#i-snd").onchange = () => setPrefs(prefs());
  const vol = $("#i-vol"), spd = $("#i-spd");
  vol.oninput = () => ($("#i-volv").textContent = vol.value + "%"); spd.oninput = () => ($("#i-spdv").textContent = (+spd.value).toFixed(2) + "×");
  for (const r of [vol, spd]) { r.onpointerdown = () => (S.drag = true); r.onchange = () => { S.drag = false; setPrefs(prefs()); }; r.onblur = () => (S.drag = false); }
}
function setPrefs(p) {
  const it = byPath(S.sel); if (!it) return;
  post({ cmd: "setPrefs", path: it.path, muted: p.muted ?? it.muted, volume: p.volume ?? it.volume ?? 100, alignment: p.alignment ?? it.alignment, speed: p.speed ?? it.speed });
}

/* ---------- displays ---------- */
function renderDisplays() {
  const mons = (S.snap && S.snap.monitors) || [], host = $("#v-displays");
  const sig = JSON.stringify([mons, items().map((i) => i.path)]);
  if (sig === S.sig.disp) return; S.sig.disp = sig;
  host.innerHTML = `<h2>${t("disp.title")}</h2><p class="sub">${t("disp.sub")}</p><div class="mons">` + mons.map((m, n) => {
    const it = byPath(m.assigned);
    return `<div class="mcard"><h4>${esc(m.name)}<small>${m.width}×${m.height}</small></h4>
      <div class="mprev">${it ? `<img src="${esc(it.thumb)}" alt="">` : t("disp.none")}</div>
      <div class="row"><span class="grow" id="d-${n}"></span><button class="btn" data-clear="${esc(m.name)}" ${it ? "" : "disabled"}>${t("btn.clear")}</button></div></div>`;
  }).join("") + `</div>`;
  mons.forEach((m, n) => dd($(`#d-${n}`), [["", t("disp.choose")], ...items().map((i) => [i.path, i.title])], m.assigned || "", (v) => v && post({ cmd: "apply", path: v, monitor: m.name }), "grow"));
}

/* ---------- settings ---------- */
/* Performance block of the Settings tab: what this machine is, and how hard the worker may work. */
function perfHtml(set, hw) {
  const cur = set.performanceProfile || "auto", rec = hw.recommended || "balanced";
  const line = t("set.hwLine", { cores: hw.cores ?? "?", ram: Math.round((hw.ramMb || 0) / 1024), gpu: esc(hw.gpu || "?") }) + (hw.battery ? " · " + t("set.battery") : "");
  const card = (id) => `<button class="pcard${cur === id ? " on" : ""}" role="radio" aria-checked="${cur === id}" data-prof="${id}"><b>${t("prof." + id)}</b>${id === "auto" ? `<i>${t("prof.autoPick", { p: t("prof." + rec) })}</i>` : id === rec ? `<em>${t("prof.rec")}</em>` : ""}<span>${t("prof." + id + "D")}</span></button>`;
  return `<h3>${t("set.perf")}</h3><p class="sub" id="s-hw-line">${line}</p>
    <div class="perf" role="radiogroup" aria-label="${t("set.perf")}">${["auto", "low", "balanced", "high"].map(card).join("")}</div>
    <p class="sub">${t("set.active", { p: t("prof." + (hw.active || rec)) })}</p>
    <label class="field">${t("set.fpsCap")}<span id="s-fps"></span></label>
    <label class="field chk"><input type="checkbox" id="s-hw" ${set.hardwareDecode === false ? "" : "checked"}> ${t("set.hwdec")}</label>
    <p class="sub">${t("set.hwdecHint")}</p>`;
}

function renderSettings() {
  const s = S.snap; if (!s) return;
  const set = s.settings || {}, host = $("#v-settings");
  const sig = JSON.stringify([set, s.roots, s.configPath, s.hardware]);
  if (sig === S.sig.set || S.drag) return; S.sig.set = sig;
  const dirs = set.extraLibraryDirs || [];
  host.innerHTML = `<div class="set"><h2>${t("set.title")}</h2>
    <label class="field">${t("set.language")}<span id="s-lang"></span></label>
    <label class="field chk"><input type="checkbox" id="s-fs" ${set.pauseOnFullscreen ? "checked" : ""}> ${t("set.pauseFs")}</label>
    <label class="field chk"><input type="checkbox" id="s-mute" ${set.muted ? "checked" : ""}> ${t("set.muteAll")}</label>
    <label class="field">${t("set.master")}<span class="row"><input type="range" id="s-vol" min="0" max="100" value="${set.masterVolume ?? 100}"><span class="val" id="s-volv">${set.masterVolume ?? 100}%</span></span></label>
    ${perfHtml(set, s.hardware || {})}
    <h3>${t("set.folders")}</h3>
    <div class="list">${dirs.length ? dirs.map((d) => `<div class="item"><span>${esc(d)}</span></div>`).join("") : `<div class="sub">${t("set.noFolders")}</div>`}</div>
    <div class="row wrap"><button class="btn" data-a="addfolder">${t("btn.addFolder")}</button><button class="btn" data-a="logs">${t("set.logs")}</button></div>
    <h3>${t("set.about")}</h3><p class="sub">${t("set.aboutText")}</p><div class="path" style="font:11px var(--mono);color:var(--dim)">${t("set.config")}: ${esc(s.configPath)}</div></div>`;
  dd($("#s-lang"), [["auto", t("set.auto")], ["pt-BR", "Português (Brasil)"], ["en", "English"]], set.language || "auto", (v) => { post({ cmd: "setLanguage", language: v }); setTimeout(() => location.reload(), 200); });
  $("#s-fs").onchange = (e) => post({ cmd: "saveSettings", pauseOnFullscreen: e.target.checked });
  $("#s-mute").onchange = (e) => post({ cmd: "saveSettings", muted: e.target.checked });
  host.querySelectorAll(".pcard").forEach((b) => (b.onclick = () => post({ cmd: "saveSettings", performanceProfile: b.dataset.prof })));
  dd($("#s-fps"), [["0", t("set.fpsDefault")], ["15", "15 fps"], ["24", "24 fps"], ["30", "30 fps"], ["60", "60 fps"]], String(set.fpsCap || 0), (x) => post({ cmd: "saveSettings", fpsCap: +x }), "grow");
  $("#s-hw").onchange = (e) => post({ cmd: "saveSettings", hardwareDecode: e.target.checked });
  const v = $("#s-vol"); v.oninput = () => ($("#s-volv").textContent = v.value + "%");
  v.onpointerdown = () => (S.drag = true); v.onchange = () => { S.drag = false; post({ cmd: "saveSettings", masterVolume: +v.value }); };
}

/* ---------- views ---------- */
function showView(v) {
  closeDd(); S.view = v; S.fav = v === "favorites";
  for (const id of ["library", "create", "displays", "settings"]) $("#v-" + id).classList.toggle("on", id === (v === "favorites" ? "library" : v));
  S.sig = {}; if (v === "create") buildCreate();
  renderAll();
}
function renderAll() {
  renderTabs(); renderNow(); renderFoot();
  if (!S.snap) return;
  if (S.view === "library" || S.view === "favorites") { renderStage(); renderGrid(); renderInspector(); }
  else if (S.view === "displays") renderDisplays(); else if (S.view === "settings") renderSettings(); else if (S.view === "create") syncCreateTargets();
  applyTint();
}

/* ---------- create (wallpaper editor) ---------- */
const PRESETS = [["1920×1080", 1920, 1080], ["1600×900", 1600, 900], ["2560×1440", 2560, 1440], ["2560×1080", 2560, 1080], ["3440×1440", 3440, 1440], ["3840×2160", 3840, 2160], ["1080×1920 " + "(vertical)", 1080, 1920]];
const CR = { probe: null, seq: 0, job: null, busy: false, built: false, target: "1920x1080", fit: "fill", fps: "30", q: "balanced" };
const num = (id) => parseFloat($("#" + id).value);
function targetOpts() {
  const mons = (S.snap && S.snap.monitors) || [];
  return [...mons.map((m) => [`${m.width}x${m.height}`, `${m.name} ${m.width}×${m.height}`]), ...PRESETS.map((p) => [`${p[1]}x${p[2]}`, p[0].replace("(vertical)", t("cr.vertical"))])];
}
let setTarget = null;
function syncCreateTargets() {
  if (!CR.built) return;
  const o = targetOpts(), sig = JSON.stringify(o); if (sig === S.sig.crt) return; S.sig.crt = sig;
  const cur = o.some((x) => x[0] === CR.target) ? CR.target : o[0][0]; CR.target = cur;
  setTarget = dd($("#c-target"), o, cur, (v) => { CR.target = v; crLater(); }, "grow");
}
function crSpec() {
  const p = CR.probe || {}, [w, h] = CR.target.split("x").map(Number);
  return { src: p.path || "", isImage: !!p.isImage, hasAudio: !!p.hasAudio, duration: p.duration || 0, srcFps: p.fps || 30, start: num("c-start") || 0, end: num("c-end") || 0, speed: num("c-speed") || 1,
    width: w, height: h, fit: CR.fit, focusX: num("c-fx") / 100, focusY: num("c-fy") / 100, fps: +CR.fps, brightness: num("c-br") / 100, contrast: num("c-co") / 100, saturation: num("c-sa") / 100,
    loopFade: num("c-fade") || 0, audio: $("#c-audio").checked, quality: CR.q, title: $("#c-title").value };
}
function crStatus(txt, bad) { const s = $("#c-msg"); s.textContent = txt || ""; s.classList.toggle("bad", !!bad); }
function crPreview() { if (!CR.probe) return; CR.seq++; post({ cmd: "createPreview", spec: crSpec(), at: (num("c-at") / 1000) * (num("c-end") - num("c-start")), seq: CR.seq }); }
let crTimer = 0; const crLater = () => { clearTimeout(crTimer); crTimer = setTimeout(crPreview, 350); };
function buildCreate() {
  if (CR.built) return; CR.built = true;
  const f = (id, label, input, cls = "") => `<label class="field ${cls}">${label}${input}</label>`;
  $("#v-create").innerHTML = `<div class="cols"><section>
      <div class="row wrap" style="margin-bottom:12px"><button class="btn-main" id="c-choose">${t("cr.choose")}</button><span class="msg" id="c-meta" style="margin:0">${t("cr.none")}</span></div>
      <div class="frame" id="c-frame"><img id="c-img" alt="" hidden><span id="c-hint">${t("cr.previewHint")}</span></div>
      <div class="row wrap" style="margin-top:10px"><input type="range" id="c-at" min="0" max="1000" value="0" disabled class="grow"><button class="btn" id="c-prev" disabled>${t("cr.previewBtn")}</button></div>
      <div class="note" id="c-warn" hidden>${t("cr.hdr")}</div></section>
    <section><h3 style="margin-top:0">${t("cr.trim")}</h3><div class="fgrid">
      ${f("", t("cr.start"), '<input type="number" id="c-start" min="0" step="0.5" value="0">')}${f("", t("cr.end"), '<input type="number" id="c-end" min="1" step="0.5" value="0">')}
      ${f("", t("cr.speed"), '<input type="number" id="c-speed" min="0.25" max="4" step="0.25" value="1">')}</div>
      <h3>${t("cr.output")}</h3><div class="fgrid">
      <label class="field w2">${t("cr.target")}<span id="c-target"></span></label>
      <label class="field">${t("cr.fit")}<span id="c-fit"></span></label><label class="field">${t("cr.fps")}<span id="c-fps"></span></label>
      ${f("", t("cr.fx"), '<input type="range" id="c-fx" min="0" max="100" value="50">')}${f("", t("cr.fy"), '<input type="range" id="c-fy" min="0" max="100" value="50">')}</div>
      <h3>${t("cr.color")}</h3><div class="fgrid">
      ${f("", t("cr.brightness"), '<input type="range" id="c-br" min="-30" max="30" value="0">')}${f("", t("cr.contrast"), '<input type="range" id="c-co" min="50" max="200" value="100">')}
      ${f("", t("cr.saturation"), '<input type="range" id="c-sa" min="0" max="200" value="100">')}</div>
      <h3>${t("cr.loop")}</h3><div class="fgrid">${f("", t("cr.fade"), '<input type="number" id="c-fade" min="0" max="3" step="0.5" value="1">')}
      <label class="field chk" style="align-self:end;height:32px"><input type="checkbox" id="c-audio"> ${t("cr.audio")}</label></div>
      <h3>${t("cr.export")}</h3><div class="fgrid">${f("", t("cr.title"), `<input type="text" id="c-title" maxlength="80" placeholder="${t("cr.titlePh")}">`, "w2")}
      <label class="field">${t("cr.quality")}<span id="c-q"></span></label></div>
      <div class="row" style="margin-top:12px"><button class="btn-main" id="c-export" disabled>${t("cr.exportBtn")}</button><button class="btn" id="c-cancel" hidden>${t("cr.cancel")}</button></div>
      <div class="meter" id="c-bar" hidden><i id="c-fill"></i></div><div class="msg" id="c-msg"></div></section></div>`;
  syncCreateTargets();
  dd($("#c-fit"), [["fill", t("cr.fill")], ["fit", t("cr.fitBars")], ["stretch", t("cr.stretch")]], CR.fit, (v) => { CR.fit = v; crLater(); }, "grow");
  const setFps = dd($("#c-fps"), [["24", "24"], ["30", "30"], ["60", "60"]], CR.fps, (v) => { CR.fps = v; }, "grow"); CR.setFps = setFps;
  dd($("#c-q"), [["balanced", t("cr.balanced")], ["high", t("cr.high")], ["compact", t("cr.compact")]], CR.q, (v) => (CR.q = v), "grow");
  $("#c-choose").onclick = () => post({ cmd: "createPick" });
  $("#c-prev").onclick = crPreview; $("#c-at").oninput = crLater;
  for (const id of ["c-start", "c-end", "c-speed", "c-fx", "c-fy", "c-br", "c-co", "c-sa", "c-fade", "c-audio"]) $("#" + id).onchange = crLater;
  $("#c-export").onclick = () => { crStatus(t("cr.starting")); CR.busy = true; $("#c-export").disabled = true; post({ cmd: "createExport", spec: crSpec() }); };
  $("#c-cancel").onclick = () => CR.job && post({ cmd: "createCancel", id: CR.job });
}
const errText = (e) => (STR.en["err." + e] ? t("err." + e) : e);
window.__mirageCreate = (ev) => {
  if (!CR.built) buildCreate();
  if (ev.type === "probe") {
    CR.probe = ev; const dur = ev.isImage ? 0 : ev.duration;
    $("#c-meta").textContent = `${ev.path.split("/").pop()} · ${ev.width}×${ev.height}${ev.isImage ? "" : " · " + ev.fps.toFixed(2) + " fps · " + fmtT(dur)}${ev.hasAudio ? " · audio" : ""}`;
    $("#c-start").value = 0; $("#c-end").value = ev.isImage ? 10 : +dur.toFixed(1);
    for (const id of ["c-start", "c-end", "c-speed", "c-fade"]) $("#" + id).disabled = ev.isImage;
    $("#c-audio").disabled = !ev.hasAudio || ev.isImage; if ($("#c-audio").disabled) $("#c-audio").checked = false;
    CR.fps = String(ev.fps >= 50 ? 60 : ev.fps >= 27 ? 30 : 24); CR.setFps(CR.fps);
    if (!$("#c-title").value) $("#c-title").value = ev.path.split("/").pop().replace(/\.[^.]+$/, "").slice(0, 80);
    $("#c-at").disabled = $("#c-prev").disabled = false; $("#c-export").disabled = CR.busy; $("#c-warn").hidden = !ev.hdr;
    crStatus(t(ev.encoder === "h264_nvenc" ? "cr.encNv" : "cr.encCpu")); crPreview();
  } else if (ev.type === "preview") {
    if (ev.seq === CR.seq) { $("#c-img").src = ev.url; $("#c-img").hidden = false; $("#c-hint").hidden = true; }
  } else if (ev.type === "progress") {
    CR.job = ev.id; $("#c-bar").hidden = false; $("#c-cancel").hidden = false; $("#c-fill").style.width = ev.pct.toFixed(1) + "%";
    crStatus(t("cr.progress", { pct: ev.pct.toFixed(0), speed: ev.speed.toFixed(1), eta: fmtT(ev.etaSec) }));
  } else if (ev.type === "state") {
    CR.busy = false; CR.job = null; $("#c-cancel").hidden = true; $("#c-export").disabled = !CR.probe;
    $("#c-fill").style.width = ev.state === "done" ? "100%" : "0%"; $("#c-bar").hidden = ev.state !== "done";
    crStatus(ev.state === "done" ? t("cr.saved") : ev.state === "cancelled" ? t("cr.cancelled") : errText(ev.error || t("cr.failed")), ev.state === "failed");
  } else if (ev.type === "error") { CR.busy = false; $("#c-export").disabled = !CR.probe; crStatus(errText(ev.error), true); }
};

/* ---------- wiring ---------- */
window.__mirageState = (s) => { S.snap = s; if (s.toast) toast(s.toast.kind, s.toast.message); if (!S.sel && items().length) S.sel = null; renderAll(); };
window.__mirageStatus = (st) => {
  if (!S.snap) return;
  // The backend pushes every 2 s; redraw only what a change in the status can alter.
  const key = JSON.stringify([st.state, st.activePath, st.paused, st.muted, st.workerCount, st.activeTitle, st.lastError, st.memoryMb]);
  const grid = JSON.stringify([st.state, st.activePath]);
  const gridChanged = grid !== S.sig.statusGrid;
  S.snap.status = st;
  if (key === S.sig.status) return;
  S.sig.status = key; S.sig.statusGrid = grid;
  renderNow(); renderFoot();
  if (gridChanged && (S.view === "library" || S.view === "favorites")) { renderStage(); renderGrid(); }
  applyTint();
};

document.addEventListener("DOMContentLoaded", () => {
  document.documentElement.lang = LANG === "pt" ? "pt-BR" : "en";
  $("#q").placeholder = t("lib.search"); $("#b-refresh").textContent = t("btn.refresh"); $("#b-import").textContent = t("btn.importFile"); $("#b-folder").textContent = t("btn.addFolder");
  dd($("#dd-sort"), [["name", t("sort.name")], ["recent", t("sort.recent")]], S.sort, (v) => { S.sort = v; renderGrid(); });
  const sz = $("#sizes"); const mark = () => sz.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.s === S.size)); mark();
  sz.onclick = (e) => { const b = e.target.closest("button"); if (b) { S.size = b.dataset.s; mark(); renderGrid(); } };
  $("#q").oninput = (e) => { S.q = e.target.value; renderGrid(); };
  $("#b-refresh").onclick = () => post({ cmd: "refresh" }); $("#b-import").onclick = () => post({ cmd: "importFile" }); $("#b-folder").onclick = () => post({ cmd: "addFolder" });
  $("#tabs").onclick = (e) => { const b = e.target.closest(".tab"); if (b) showView(b.dataset.v); };
  $("#grid").onclick = (e) => { const c = e.target.closest(".card"); if (c) { S.sel = c.dataset.p; S.sig.insp = ""; renderGrid(); renderInspector(); } };
  $("#grid").ondblclick = (e) => { const c = e.target.closest(".card"); if (c) post({ cmd: "apply", path: c.dataset.p, monitor: S.target }); };
  $("#now").onclick = (e) => { const b = e.target.closest("[data-a]"); if (!b) return; post({ cmd: { pause: "togglePause", mute: "toggleMute", reload: "reload", next: "next" }[b.dataset.a] }); };
  $("#insp").onclick = (e) => {
    const b = e.target.closest("[data-a]"); if (!b || !S.sel) return; const a = b.dataset.a;
    if (a === "apply") post({ cmd: "apply", path: S.sel, monitor: S.target }); else if (a === "stop") post({ cmd: "stop" });
    else if (a === "fav") post({ cmd: "toggleFavorite", path: S.sel }); else if (a === "folder") post({ cmd: "openFolder", path: S.sel });
    else if (a === "remove") { post({ cmd: "removeImported", path: S.sel }); S.sel = null; }
  };
  $("#v-displays").onclick = (e) => { const b = e.target.closest("[data-clear]"); if (b) post({ cmd: "clear", monitor: b.dataset.clear }); };
  $("#v-settings").onclick = (e) => { const b = e.target.closest("[data-a]"); if (!b) return; if (b.dataset.a === "addfolder") post({ cmd: "addFolder" }); else if (b.dataset.a === "logs") post({ cmd: "openLogs" }); };
  document.addEventListener("keydown", (e) => { if (e.key === "/" && !/INPUT|TEXTAREA/.test(document.activeElement.tagName)) { e.preventDefault(); showView("library"); $("#q").focus(); } });
  window.addEventListener("resize", () => { closeDd(); if (S.view === "library" || S.view === "favorites") renderStage(); });
  document.addEventListener("pointerup", () => setTimeout(() => (S.drag = false), 50));
  showView("library");
  post({ cmd: "bootstrap" });
});
