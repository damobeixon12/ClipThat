"use strict";
/* T("español", "english") y LANG vienen de i18n.js. */
const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const MiB = 1024 * 1024;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

/** Crea un elemento: h("button.btn.primary", {onclick}, "Texto", hijo...) */
function h(spec, attrs = {}, ...kids) {
  const [tag, ...classes] = spec.split(".");
  const n = document.createElement(tag || "div");
  if (classes.length) n.className = classes.join(" ");
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else if (k === "html") n.innerHTML = v;
    else n.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k != null && k !== false) n.append(k);
  return n;
}

const ICON = {
  speaker: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 9h4l5-4v14l-5-4H4z"/><path d="M16.5 8.5a5 5 0 0 1 0 7M19 6a8.5 8.5 0 0 1 0 12"/></svg>',
  speakerOff: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 9h4l5-4v14l-5-4H4z"/><path d="M17 9l5 6M22 9l-5 6"/></svg>',
  mic: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3"/></svg>',
  close: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 7l10 10M17 7L7 17"/></svg>',
  micOff: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3M4 4l16 16"/></svg>',
  star: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3.6l2.6 5.3 5.8.8-4.2 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.2-4.1 5.8-.8z"/></svg>',
  up: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 14l6-6 6 6"/></svg>',
  down: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 10l6 6 6-6"/></svg>',
};
const CHECK = '<svg class="check" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>';

const fmtSize = (b) => (b >= 1024 * MiB ? `${(b / 1024 / MiB).toFixed(2)} GB` : `${(b / MiB).toFixed(1)} MB`).replace(".", DEC);
const fmtDur = (s) => { s = Math.max(0, Math.round(s || 0)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`; };
const fmtSecs = (s) => (s >= 60 && s % 60 === 0 ? `${s / 60} min` : `${s} s`);
const dateFmt = new Intl.DateTimeFormat(LANG, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
const fmtDate = (unix) => dateFmt.format(new Date(unix * 1000));
const errText = (e) => (typeof e === "string" ? e : e?.message || JSON.stringify(e));

let S = null;          // ajustes
let FF = null;         // estado de FFmpeg
let ST = null;         // estado de captura
let SRC = { monitors: [], windows: [], inputs: [], outputs: [] };
let tokenSet = false;
let version = "";
let clips = [];
let page = "home";
const jobDone = new Map(); // id de trabajo -> callback al terminar

/* ---------------- avisos ---------------- */
function toast(message, kind = "info", actions = [], stay = false) {
  const close = h("button.icon-btn", { "aria-label": T("Cerrar aviso", "Dismiss"), onclick: () => t.remove(), html: ICON.close });
  const t = h(`div.toast.${kind}`, {}, h("div.row.between", {}, h("span.toast-msg", {}, message), close));
  if (actions.length) t.append(h("div.row", {}, actions.map(([label, fn]) => h("button.btn", { onclick: () => { t.remove(); fn(); } }, label))));
  $("#toasts").append(t);
  if (!stay) setTimeout(() => t.remove(), kind === "error" ? 12000 : 7000);
}
const fail = (e) => toast(errText(e), "error");

/* ---------------- navegación ---------------- */
function go(p) {
  page = p;
  $$(".nav").forEach((b) => (b.dataset.page === p ? b.setAttribute("aria-current", "page") : b.removeAttribute("aria-current")));
  $$(".page").forEach((s) => (s.hidden = s.id !== `page-${p}`));
  if (p === "library") loadClips();
  if (p === "home") refreshPreview();
  if (p === "settings") renderSettings();
}
$$(".nav").forEach((b) => b.addEventListener("click", () => go(b.dataset.page)));

/* ---------------- ajustes ---------------- */
async function saveSettings(patch) {
  const next = { ...S, ...patch };
  try {
    ST = await invoke("update_settings", { new: next });
    S = next;
  } catch (e) {
    fail(e);
  }
  renderHome();
  if (page === "settings") renderSettings();
}

const PROFILES = {
  best: { resolution: 0, fps: 60, format: "mp4_h264", quality: "high", target_mb: 0 },
  balanced: { resolution: 1080, fps: 60, format: "mp4_h264", quality: "medium", target_mb: 0 },
  discord: () => ({ resolution: 720, fps: 30, format: "mp4_h264", quality: "medium", target_mb: S.discord_limit_mb }),
};

/* ---------------- inicio ---------------- */
const bufSecs = () => ST?.buffer_seconds ?? S.buffer_seconds; // los del juego abierto, si tiene ajustes propios
function renderTape() {
  const tape = $("#tape");
  const secs = bufSecs();
  const n = Math.min(60, secs);
  if (tape.children.length !== n) tape.replaceChildren(...Array.from({ length: n }, () => h("i")));
  const rec = ST?.recording != null;
  const filled = rec ? Math.min(n, Math.floor(ST.recording) % (n + 1)) : ST?.running ? Math.min(n, Math.floor((ST.uptime / secs) * n)) : 0;
  [...tape.children].forEach((t, i) => t.classList.toggle("on", i < filled));
  tape.classList.toggle("rec", rec);
  const pill = $("#livePill");
  pill.className = "pill" + (rec ? " rec" : ST?.running ? " on" : "");
  pill.textContent = rec ? `REC ${fmtDur(ST.recording)}` : ST?.running ? T("Búfer activo", "Buffer on") : T("En pausa", "Paused");
  $("#preview").classList.toggle("recording", rec);
  const meta = $("#tapeMeta");
  if (rec) meta.innerHTML = T(`Grabando clip: <b>${fmtDur(ST.recording)}</b>${ST.markers ? `, ${ST.markers} ${ST.markers === 1 ? "marca" : "marcas"}` : ""}`, `Recording clip: <b>${fmtDur(ST.recording)}</b>${ST.markers ? `, ${ST.markers} ${ST.markers === 1 ? "marker" : "markers"}` : ""}`);
  else if (ST?.running) meta.innerHTML = T(`<b>${fmtDur(Math.min(ST.uptime, secs))}</b> de ${fmtDur(secs)} listos para guardar`, `<b>${fmtDur(Math.min(ST.uptime, secs))}</b> of ${fmtDur(secs)} ready to save`);
  else meta.textContent = T("El búfer está vacío. Activa la grabación en segundo plano.", "The buffer is empty. Turn on background recording.");
}

function renderHome() {
  if (!S) return;
  const ffOk = FF?.ok;
  const running = ST?.running;
  const rec = ST?.recording != null;

  const banner = $("#ffmpegBanner");
  banner.hidden = !!ffOk;
  if (!ffOk) {
    banner.replaceChildren(
      h("strong", {}, FF ? T("Falta FFmpeg", "FFmpeg is missing") : T("Comprobando FFmpeg…", "Checking FFmpeg…")),
      h("p", {}, FF?.error || T("ClipThat usa FFmpeg para capturar y comprimir vídeo.", "ClipThat uses FFmpeg to capture and compress video.")),
      FF ? h("div.row", {}, h("button.btn.primary", { onclick: installFfmpeg, disabled: installing }, installing ? T("Instalando…", "Installing…") : T("Instalar FFmpeg", "Install FFmpeg")), h("button.btn", { onclick: checkFfmpeg }, T("Volver a comprobar", "Check again")), h("button.btn.ghost", { onclick: pickFfmpeg }, T("Elegir ffmpeg.exe", "Choose ffmpeg.exe"))) : ""
    );
  }

  let title, sub;
  if (rec) { title = T("Grabando clip", "Recording clip"); sub = T("Pulsa «Detener y guardar» cuando acabes. El clip aparecerá en la Biblioteca.", "Press \"Stop and save\" when you're done. The clip will appear in your Library."); }
  else if (running) { title = T("Grabando en segundo plano", "Recording in the background"); sub = T(`Pulsa ${S.hotkey} en cualquier momento, también dentro del juego, para guardar los últimos ${fmtSecs(bufSecs())}${S.post_seconds ? ` y los ${S.post_seconds} s siguientes` : ""}.`, `Press ${S.hotkey} at any time, even inside the game, to save the last ${fmtSecs(bufSecs())}${S.post_seconds ? ` and the next ${S.post_seconds} s` : ""}.`); }
  else if (ST?.error) { title = ST.buffer_on ? T("Esperando para grabar", "Waiting to record") : T("La captura se detuvo", "The capture stopped"); sub = ST.error; }
  else { title = T("Grabación en pausa", "Recording paused"); sub = T(`Activa la grabación en segundo plano para poder guardar los últimos ${fmtSecs(bufSecs())} con ${S.hotkey}.`, `Turn on background recording to save the last ${fmtSecs(bufSecs())} with ${S.hotkey}.`); }
  if (ST?.game && running && !rec) title = T(`Grabando ${ST.game.name}`, `Recording ${ST.game.name}`);
  $("#homeTitle").textContent = title;
  $("#homeSub").textContent = sub;

  const save = $("#btnSave");
  save.replaceChildren(T(`Guardar últimos ${fmtSecs(bufSecs())}`, `Save last ${fmtSecs(bufSecs())}`), h("kbd", {}, S.hotkey));
  // Con el juego minimizado la captura se pausa, pero lo grabado sigue ahí.
  const canSave = running || !!ST?.buffer_on;
  save.disabled = !canSave || !ffOk;
  save.title = canSave ? "" : T("Activa la grabación en segundo plano primero", "Turn on background recording first");
  const recBtn = $("#btnRecord");
  recBtn.textContent = rec ? T("Detener y guardar", "Stop and save") : T("Grabar clip", "Record clip");
  recBtn.classList.toggle("active", rec);
  recBtn.disabled = !ffOk;
  const markBtn = $("#btnMark");
  markBtn.hidden = !rec;
  markBtn.replaceChildren(T("Marcar jugada", "Mark moment"), ...(S.hotkeys.marker ? [h("kbd", {}, S.hotkeys.marker)] : []));
  $("#btnShot").disabled = !ffOk;
  $("#btnShot").title = T(`Captura de pantalla${S.hotkeys.shot ? ` (${S.hotkeys.shot})` : ""}`, `Screenshot${S.hotkeys.shot ? ` (${S.hotkeys.shot})` : ""}`);
  const why = !ffOk ? T("Los botones se activan cuando ClipThat encuentre FFmpeg.", "The buttons turn on once ClipThat finds FFmpeg.")
    : rec ? ""
    : !running ? T(`«Guardar últimos ${fmtSecs(bufSecs())}» necesita la grabación en segundo plano activada.`, `"Save last ${fmtSecs(bufSecs())}" needs background recording to be on.`) : "";
  $("#actionHint").textContent = why;
  $("#actionHint").hidden = !why;

  const sw = $("#bufSwitch");
  sw.setAttribute("aria-checked", String(!!ST?.buffer_on));
  sw.disabled = !ffOk;
  $("#bufSeconds").value = String(S.buffer_seconds);
  if (!$(`#bufSeconds option[value="${S.buffer_seconds}"]`)) $("#bufSeconds").append(h("option", { value: S.buffer_seconds, selected: true }, fmtSecs(S.buffer_seconds)));

  $("#postSeconds").value = String(S.post_seconds);
  if (!$("#postSeconds").value) $("#postSeconds").append(h("option", { value: S.post_seconds, selected: true }, T(`${S.post_seconds} s más`, `${S.post_seconds} s more`)));
  const own = ST?.game && S.games.find((g) => g.exe === ST.game.exe)?.custom;
  $("#gameHint").textContent = !ST?.game ? (S.auto_game ? T("La grabación se encenderá al abrir un juego y se apagará al cerrarlo.", "Recording will turn on when you open a game and off when you close it.") : "")
    : own ? T(`${ST.game.name} está abierto y usa sus propios ajustes (Ajustes, Juegos).`, `${ST.game.name} is open and uses its own settings (Settings, Games).`)
    : ST.game.auto ? T(`${ST.game.name} está abierto. La grabación se apagará al cerrarlo.`, `${ST.game.name} is open. Recording will turn off when you close it.`) : T(`${ST.game.name} está abierto.`, `${ST.game.name} is open.`);
  renderToggles();
  const n = S.app_audio.apps.length;
  $("#appsValue").textContent = S.app_audio.mode === "all" ? T("Todas", "All") : `${S.app_audio.mode === "only" ? T("Solo", "Only") : T("Todas menos", "All except")} ${n}`;

  $$("#srcKind button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.kind === S.source.kind)));
  renderSourcePick();
  $("#sourceLabel").textContent = ST?.label || "";

  for (const row of $$(".audio-row")) {
    const a = S[row.dataset.src];
    const isMic = row.dataset.src === "mic";
    const mute = $(".mute", row);
    mute.setAttribute("aria-pressed", String(a.muted));
    mute.innerHTML = a.muted ? (isMic ? ICON.micOff : ICON.speakerOff) : isMic ? ICON.mic : ICON.speaker;
    row.classList.toggle("muted", a.muted);
    const range = $("input", row);
    if (document.activeElement !== range) range.value = Math.round(a.volume * 100);
    $("output", row).textContent = `${range.value}%`;
    range.style.setProperty("--p", `${range.value / 2}%`);
  }
  const warn = $("#audioWarn");
  warn.hidden = !ST?.warnings?.length;
  warn.textContent = (ST?.warnings || []).join(" ");

  renderTape();
  renderRail();
}

function renderRail() {
  const rec = ST?.recording != null;
  const dot = h("span.dot" + (rec ? ".rec" : ST?.running ? ".on" : ""));
  const label = rec ? T(`Grabando ${fmtDur(ST.recording)}`, `Recording ${fmtDur(ST.recording)}`) : ST?.running ? T("Búfer activo", "Buffer on") : T("Búfer apagado", "Buffer off");
  $("#railStatus").replaceChildren(h("div.state", {}, dot, label), h("div", {}, T("Guardar clip: ", "Save clip: "), h("kbd", {}, S.hotkey)));
}

function renderSourcePick() {
  const pick = $("#srcPick");
  const kind = S.source.kind;
  let opts;
  if (kind === "monitor") {
    opts = SRC.monitors.map((m) => h("option", { value: m.index }, `${m.name}: ${m.width}×${m.height}${m.primary ? T(", principal", ", main") : ""}`));
    pick.replaceChildren(...opts);
    pick.value = String(S.source.monitor);
  } else {
    const titles = SRC.windows.map((w) => w.title);
    if (S.source.window_title && !titles.includes(S.source.window_title)) titles.unshift(S.source.window_title);
    opts = [h("option", { value: "" }, kind === "game" ? T("Elige la ventana del juego…", "Choose the game window…") : T("Elige una ventana…", "Choose a window…")), ...titles.map((t) => h("option", { value: t }, t))];
    pick.replaceChildren(...opts);
    pick.value = S.source.window_title;
  }
  const oneWindow = !FF?.ok || FF.info.has_gfxcapture;
  const hints = {
    monitor: !FF?.ok || FF.info.has_ddagrab
      ? T("Graba el monitor completo con captura por GPU. Recomendado para juegos a pantalla completa.", "Records the whole display using the GPU. Everything on it will be in the clip.")
      : T("Graba el monitor completo (modo compatibilidad GDI: tu FFmpeg no tiene captura por GPU, los juegos en pantalla completa exclusiva pueden verse en negro).", "Records the whole display (GDI compatibility mode: your FFmpeg has no GPU capture, so games in exclusive full screen may look black)."),
    window: oneWindow
      ? T("Graba solo esa ventana, aunque tenga otras encima.", "Records only that window, even if others cover it.")
      : T("Graba solo esa ventana, aunque tenga otras encima. Con tu versión de FFmpeg, algunos juegos se ven en negro; si te pasa, usa «Juego» o actualiza FFmpeg.", "Records only that window, even if others cover it. With your FFmpeg version some games look black; if so, use \"Game\" or update FFmpeg."),
    game: !oneWindow
      ? T("Graba toda la pantalla en la que está el juego, porque tu FFmpeg es anterior a la 8.1. Actualízalo para grabar solo su ventana.", "Records the whole display the game is on, because your FFmpeg is older than 8.1. Update it to record only the game window.")
      : S.game_window_only
      ? T("Graba solo la ventana del juego: si sales con Alt+Tab, lo demás no aparece.", "Records only the game window: if you Alt+Tab out, nothing else appears.")
      : T("Graba toda la pantalla en la que está el juego. Puedes cambiarlo en Ajustes, Juegos.", "Records the whole display the game is on. You can change it in Settings, Games."),
  };
  $("#srcHint").textContent = hints[kind];
}

let previewBusy = false;
async function refreshPreview() {
  const img = $("#previewImg"), msg = $("#previewMsg");
  if (FF && !FF.ok) { img.hidden = true; msg.hidden = false; msg.textContent = T("La vista previa y la grabación necesitan FFmpeg.", "The preview and recording need FFmpeg."); return; }
  if (previewBusy || page !== "home" || !FF || document.hidden) return;
  previewBusy = true;
  try {
    const path = await invoke("capture_preview");
    await new Promise((ok, ko) => { img.onload = ok; img.onerror = ko; img.src = `${convertFileSrc(path)}?t=${Date.now()}`; });
    img.hidden = false;
    msg.hidden = true;
  } catch (e) {
    img.hidden = true;
    msg.hidden = false;
    msg.textContent = errText(e) || T("No se pudo cargar la vista previa.", "Couldn't load the preview.");
  } finally {
    previewBusy = false;
  }
}

async function loadSources() {
  try { SRC = await invoke("list_sources"); } catch (e) { fail(e); }
  renderHome();
}

/* Interruptores que corresponden a un ajuste booleano. */
function renderToggles() {
  $$("[data-toggle]").forEach((b) => b.setAttribute("aria-checked", String(!!S[b.dataset.toggle])));
}
$$("[data-toggle]").forEach((b) => b.addEventListener("click", () => saveSettings({ [b.dataset.toggle]: !S[b.dataset.toggle] })));

/** Qué aplicaciones suenan en los clips. Los cambios se aplican al momento. */
async function openApps() {
  const MODES = [["all", T("Todas", "All"), T("Se graba todo lo que suena en el PC.", "Everything that plays on the PC is recorded.")], ["only", T("Solo las elegidas", "Only the chosen ones"), T("Por ejemplo, solo el juego.", "For example, only the game.")], ["except", T("Todas menos las elegidas", "All except the chosen ones"), T("Por ejemplo, sin Spotify ni Discord.", "For example, without Spotify or Discord.")]];
  const modes = h("div.card.list", { role: "radiogroup", "aria-label": T("Qué se graba", "What is recorded") });
  const apps = h("div.card.list");
  const state = h("p.group-foot");
  let found = [];
  const set = async (patch) => { await saveSettings({ app_audio: { ...S.app_audio, ...patch } }); draw(); };
  function draw() {
    const { mode, apps: picked } = S.app_audio;
    modes.replaceChildren(...MODES.map(([v, l, d]) => h("button.cell.choice", { role: "radio", "aria-checked": String(v === mode), onclick: () => set({ mode: v }) }, h("span", {}, h("strong", {}, l), h("small", {}, d)), h("span.check-slot", { html: CHECK }))));
    const names = [...new Set([...picked, ...found])].sort();
    apps.hidden = mode === "all" || !names.length;
    apps.replaceChildren(...names.map((n) => h("button.cell.choice", { role: "checkbox", "aria-checked": String(picked.includes(n)), onclick: () => set({ apps: picked.includes(n) ? picked.filter((x) => x !== n) : [...picked, n] }) }, h("span", {}, h("strong", {}, n.replace(/\.exe$/, ""))), h("span.check-slot", { html: CHECK }))));
    state.textContent = mode === "all" ? "" : !names.length ? T("Ahora mismo no suena ninguna aplicación. Pon algo a sonar y pulsa «Actualizar».", "No app is playing sound right now. Play something and press \"Refresh\".") : mode === "only" && !picked.length ? T("No has elegido ninguna: los clips saldrán sin sonido del PC.", "You haven't chosen any: clips won't have PC sound.") : T("Aparecen las que están sonando ahora y las que ya elegiste.", "These are the apps playing now and the ones you already chose.");
  }
  const load = async () => { try { found = await invoke("list_apps"); } catch (e) { fail(e); } draw(); };
  draw();
  showDialog(h("div.dlg", {}, h("h2", {}, T("Aplicaciones que suenan", "Apps you hear")), modes, apps, state, h("div.dlg-actions", {}, h("button.btn.ghost", { onclick: load }, T("Actualizar", "Refresh")), closeBtn(T("Listo", "Done")))));
  load();
}

/* Controles de Inicio */
$("#appsBtn").addEventListener("click", openApps);
$("#postSeconds").addEventListener("change", (e) => saveSettings({ post_seconds: Number(e.target.value) }));
$("#btnMark").addEventListener("click", async () => {
  try { const n = await invoke("add_marker"); toast(T(`Marca ${n} puesta. La verás al editar el clip.`, `Marker ${n} added. You'll see it when you edit the clip.`), "success"); ST = await invoke("get_status"); renderTape(); } catch (e) { fail(e); }
});
$("#btnShot").addEventListener("click", () => invoke("take_screenshot").catch(fail));
$("#bufSwitch").addEventListener("click", async () => {
  try { ST = await invoke("set_buffer", { on: !ST?.buffer_on }); S.buffer_enabled = ST.buffer_on; }
  catch (e) { fail(e); ST = await invoke("get_status"); }
  renderHome();
});
$("#bufSeconds").addEventListener("change", (e) => saveSettings({ buffer_seconds: Number(e.target.value) }));
$$("#srcKind button").forEach((b) => b.addEventListener("click", async () => {
  await saveSettings({ source: { ...S.source, kind: b.dataset.kind } });
  loadSources();
  refreshPreview();
}));
$("#srcPick").addEventListener("change", async (e) => {
  const v = e.target.value;
  await saveSettings({ source: S.source.kind === "monitor" ? { ...S.source, monitor: Number(v) } : { ...S.source, window_title: v } });
  refreshPreview();
});
$("#srcRefresh").addEventListener("click", () => { loadSources(); refreshPreview(); });

for (const row of $$(".audio-row")) {
  const key = row.dataset.src;
  let timer;
  $(".mute", row).addEventListener("click", () => saveSettings({ [key]: { ...S[key], muted: !S[key].muted } }));
  $("input", row).addEventListener("input", (e) => {
    $("output", row).textContent = `${e.target.value}%`;
    e.target.style.setProperty("--p", `${e.target.value / 2}%`);
    clearTimeout(timer);
    timer = setTimeout(() => saveSettings({ [key]: { ...S[key], volume: Number(e.target.value) / 100 } }), 150);
  });
}

$("#btnSave").addEventListener("click", async () => {
  try { await invoke("save_clip"); } catch (e) { fail(e); }
});
$("#btnRecord").addEventListener("click", async () => {
  try {
    if (ST?.recording != null) await invoke("stop_recording");
    else ST = await invoke("start_recording");
  } catch (e) { fail(e); }
  ST = await invoke("get_status");
  renderHome();
});

/* ---------------- trabajos ---------------- */
listen("job", ({ payload: j }) => {
  let card = $(`#job-${j.id}`);
  if (j.state === "running") {
    if (!card) {
      card = h(`div.job`, { id: `job-${j.id}` }, h("span", {}, j.title), h("progress", { max: 1, value: 0, "aria-label": j.title }));
      $("#jobs").append(card);
      if (/^(Guardando los últimos|Saving the last)/.test(j.title)) { $("#tape").classList.remove("flash"); void $("#tape").offsetWidth; $("#tape").classList.add("flash"); }
    }
    $("progress", card).value = j.progress;
    return;
  }
  card?.remove();
  const cb = jobDone.get(j.id);
  jobDone.delete(j.id);
  if (j.state === "error") return toast(j.message, "error");
  const c = j.clip;
  const notes = c.notes?.length ? ` ${c.notes.join(" ")}` : "";
  toast(T(`Clip guardado: ${fmtDur(c.duration)}, ${fmtSize(c.size)}.${notes}`, `Clip saved: ${fmtDur(c.duration)}, ${fmtSize(c.size)}.${notes}`), "success", [[T("Ver en la Biblioteca", "See in Library"), () => go("library")]]);
  if (page === "library") loadClips();
  cb?.(c);
});
listen("notice", ({ payload: n }) => toast(n.message, n.kind || "info",
  n.url ? [[T("Copiar enlace", "Copy link"), () => invoke("copy_text", { text: n.url }).then(() => toast(T("Enlace copiado.", "Link copied."), "success"), fail)], [T("Abrir Discord", "Open Discord"), () => invoke("open_discord").catch(fail)]] : []));
listen("settings", ({ payload }) => { S = payload; renderHome(); if (page === "settings") renderSettings(); });
listen("library", () => { if (page === "library") loadClips(); });
listen("ffmpeg", ({ payload }) => { FF = payload; renderHome(); refreshPreview(); if (page === "settings") renderSettings(); });

/* ---------------- biblioteca ---------------- */
const LIB = { text: "", game: "", filter: "all", merge: null }; // merge: clips elegidos para juntar, en orden

async function loadClips() {
  if (!clips.length) $("#clipGrid").replaceChildren(h("p.hint", {}, T("Cargando clips…", "Loading clips…")));
  try { clips = await invoke("list_clips"); } catch (e) { fail(e); }
  renderClips();
}

function renderClips() {
  const grid = $("#clipGrid");
  const games = [...new Set(clips.map((c) => c.game).filter(Boolean))].sort((a, b) => a.localeCompare(b));
  if (!games.includes(LIB.game)) LIB.game = "";
  $("#libGame").replaceChildren(h("option", { value: "" }, T("Todos los juegos", "All games")), ...games.map((g) => h("option", { value: g }, g)));
  $("#libGame").value = LIB.game;
  $("#libGame").hidden = !games.length;
  $$("#libFilter button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.filter === LIB.filter)));
  $("#libTools").hidden = !clips.length;
  $("#libMerge").disabled = clips.filter((c) => !c.image).length < 2;
  $("#libMerge").title = $("#libMerge").disabled ? T("Necesitas al menos dos clips", "You need at least two clips") : "";
  $("#mergeBar").hidden = !LIB.merge;
  if (LIB.merge) {
    $("#mergeCount").textContent = LIB.merge.length ? `${LIB.merge.length} ${LIB.merge.length === 1 ? T("clip elegido", "clip chosen") : T("clips elegidos", "clips chosen")}` : T("Elige los clips en el orden en que deben verse", "Choose the clips in the order they should play");
    $("#mergeNext").disabled = LIB.merge.length < 2;
  }
  if (!clips.length) {
    $("#libCount").textContent = "";
    grid.replaceChildren(h("div.empty", {}, h("strong", {}, T("Aún no hay clips", "No clips yet")),
      h("p", {}, T(`Activa la grabación en segundo plano y pulsa ${S.hotkey} durante una partida. Tus clips aparecerán aquí.`, `Turn on background recording and press ${S.hotkey} during a game. Your clips will appear here.`)),
      h("button.btn.primary", { onclick: () => go("home") }, T("Ir a Inicio", "Go to Home"))));
    return;
  }
  const text = LIB.text.toLowerCase();
  const show = clips.filter((c) => (!LIB.merge || !c.image) && (!LIB.game || c.game === LIB.game) && (!text || `${c.name} ${c.game}`.toLowerCase().includes(text))
    && (LIB.filter === "all" || (LIB.filter === "fav" ? c.favorite : c.image === (LIB.filter === "image"))));
  const total = `${show.length === clips.length ? "" : T(`${show.length} de `, `${show.length} of `)}${clips.length} ${clips.length === 1 ? T("elemento", "item") : T("elementos", "items")}`;
  $("#libCount").textContent = `${total}, ${fmtSize(show.reduce((a, c) => a + c.size, 0))}${S.max_gb ? T(` de ${S.max_gb} GB`, ` of ${S.max_gb} GB`) : ""}`;
  if (!show.length) return grid.replaceChildren(h("p.hint", {}, T("Ningún clip coincide con esa búsqueda.", "No clip matches that search.")));
  grid.replaceChildren(...show.map((c) => {
    const at = LIB.merge ? LIB.merge.indexOf(c.path) : -1;
    return h("div.clip-wrap", {},
      h("button.clip" + (at >= 0 ? ".picked" : ""), {
        "aria-label": `${c.name}, ${c.image ? T("captura", "screenshot") : fmtDur(c.duration)}, ${fmtSize(c.size)}`, "aria-pressed": LIB.merge ? String(at >= 0) : null,
        onclick: () => {
          if (!LIB.merge) return openPlayer(c);
          if (at >= 0) LIB.merge.splice(at, 1); else LIB.merge.push(c.path);
          renderClips();
        },
      },
        h("div.thumb", {}, c.thumb ? h("img", { src: convertFileSrc(c.thumb), alt: "", loading: "lazy" }) : null, h("span.dur", {}, c.image ? T("Captura", "Screenshot") : fmtDur(c.duration)), at >= 0 ? h("span.pick", {}, String(at + 1)) : null),
        h("div.clip-name", {}, c.name),
        h("div.clip-meta", {}, c.game ? h("span.clip-game", {}, c.game) : null, h("span", {}, fmtSize(c.size)), h("span", {}, fmtDate(c.modified)))),
      LIB.merge ? null : favButton(c, renderClips));
  }));
}

function favButton(c, after) {
  const b = h("button.fav", {
    "aria-pressed": String(!!c.favorite), "aria-label": c.favorite ? T("Quitar de favoritos", "Remove from favorites") : T("Añadir a favoritos", "Add to favorites"), title: c.favorite ? T("Quitar de favoritos", "Remove from favorites") : T("Añadir a favoritos", "Add to favorites"), html: ICON.star,
    onclick: async () => {
      try { await invoke("set_clip_meta", { path: c.path, favorite: !c.favorite, game: c.game }); c.favorite = !c.favorite; after(); } catch (e) { fail(e); }
    },
  });
  return b;
}

$("#libRefresh").addEventListener("click", loadClips);
$("#libFolder").addEventListener("click", () => invoke("open_folder").catch(fail));
$("#libSearch").addEventListener("input", (e) => { LIB.text = e.target.value.trim(); renderClips(); });
$("#libGame").addEventListener("change", (e) => { LIB.game = e.target.value; renderClips(); });
$$("#libFilter button").forEach((b) => b.addEventListener("click", () => { LIB.filter = b.dataset.filter; renderClips(); }));
$("#libMerge").addEventListener("click", () => { LIB.merge = LIB.merge ? null : []; renderClips(); });
$("#mergeCancel").addEventListener("click", () => { LIB.merge = null; renderClips(); });
$("#mergeNext").addEventListener("click", openMerge);

/** Orden y transición del montaje. */
function openMerge() {
  const order = LIB.merge.map((p) => clips.find((c) => c.path === p)).filter(Boolean);
  const list = h("div.card.list.scroll");
  const move = (i, d) => { const [c] = order.splice(i, 1); order.splice(i + d, 0, c); draw(); };
  function draw() {
    list.replaceChildren(...order.map((c, i) => h("div.cell", {}, h("span.cell-label", {}, `${i + 1}. ${c.name}`, h("small", {}, fmtDur(c.duration))),
      h("div.row", {}, h("button.icon-btn", { "aria-label": T(`Subir ${c.name}`, `Move ${c.name} up`), disabled: i === 0, onclick: () => move(i, -1), html: ICON.up }),
        h("button.icon-btn", { "aria-label": T(`Bajar ${c.name}`, `Move ${c.name} down`), disabled: i === order.length - 1, onclick: () => move(i, 1), html: ICON.down })))));
  }
  draw();
  const tr = h("select", {}, [["fade", T("Fundido", "Fade")], ["fadeblack", T("Fundido a negro", "Fade to black")], ["slideleft", T("Deslizar", "Slide")], ["wipeleft", T("Barrido", "Wipe")], ["none", T("Corte directo", "Straight cut")]].map(([v, l]) => h("option", { value: v }, l)));
  showDialog(h("div.dlg", {}, h("h2", {}, T("Juntar clips", "Join clips")), list, h("label.field", {}, h("span", {}, T("Transición", "Transition")), tr),
    h("p.hint", {}, T("Se crea un clip nuevo con el formato y la calidad de Ajustes. Los originales no se tocan.", "Creates a new clip with the format and quality from Settings. The originals aren't touched.")),
    h("div.dlg-actions", {}, closeBtn(T("Cancelar", "Cancel")), h("button.btn.primary", {
      onclick: async () => {
        try { await invoke("merge_clips", { paths: order.map((c) => c.path), transition: tr.value }); LIB.merge = null; dlg.close(); renderClips(); } catch (e) { fail(e); }
      },
    }, T("Juntar", "Join")))));
}

const dlg = $("#dlg");
function showDialog(content, wide = false) {
  dlg.className = wide ? "wide" : "";
  dlg.replaceChildren(content);
  if (!dlg.open) dlg.showModal();
}
dlg.addEventListener("close", () => { const v = $("video", dlg); if (v) v.pause(); });
dlg.addEventListener("click", (e) => { if (e.target === dlg) dlg.close(); });
const closeBtn = (label = T("Cerrar", "Close")) => h("button.btn.ghost", { onclick: () => dlg.close() }, label);

/** Deslizador con su valor. `show` convierte el número en texto. */
function slider(value, min, max, step, onInput, show, label) {
  const out = h("output", {});
  const r = h("input", { type: "range", min, max, step, value, "aria-label": label });
  const paint = () => { out.textContent = show(Number(r.value)); r.style.setProperty("--p", `${((r.value - min) / (max - min)) * 100}%`); };
  r.addEventListener("input", () => { paint(); onInput(Number(r.value)); });
  paint();
  const box = h("div.slider", {}, r, out);
  box.set = (v) => { r.value = v; paint(); };
  return box;
}

function openPlayer(c) {
  const media = c.image ? h("img", { src: convertFileSrc(c.path), alt: c.name })
    : h("video", { src: convertFileSrc(c.path), controls: true, autoplay: true, "aria-label": T(`Reproducir ${c.name}`, `Play ${c.name}`) });
  const videoErr = h("p.note.warn", { hidden: true }, T("Este formato no se puede reproducir dentro de la app. Usa «Abrir en el reproductor».", "This format can't be played inside the app. Use \"Open in player\"."));
  media.addEventListener("error", () => (videoErr.hidden = false));
  const name = h("input", { value: c.name, "aria-label": T("Nombre del clip", "Clip name") });
  const game = h("input", { value: c.game || "", placeholder: T("Sin juego", "No game"), maxlength: 60, list: "gameNames" });
  const form = h("form.stack", {
    onsubmit: async (e) => {
      e.preventDefault();
      try {
        await invoke("set_clip_meta", { path: c.path, favorite: c.favorite, game: game.value });
        c.game = game.value.trim();
        if (name.value.trim() !== c.name) {
          c.path = await invoke("rename_clip", { path: c.path, name: name.value });
          c.name = name.value.trim();
        }
        toast(T("Cambios guardados.", "Changes saved."), "success");
        loadClips();
      } catch (err) { fail(err); }
    },
  }, h("label.field", {}, h("span", {}, T("Nombre", "Name")), name), h("label.field", {}, h("span", {}, T("Juego", "Game")), game),
    h("datalist", { id: "gameNames" }, [...new Set([...S.games.map((g) => g.name), ...clips.map((x) => x.game)])].filter(Boolean).map((g) => h("option", { value: g }))),
    h("button.btn", { type: "submit" }, T("Guardar cambios", "Save changes")));
  const favSlot = h("div.fav-slot");
  const drawFav = () => favSlot.replaceChildren(favButton(c, () => { drawFav(); renderClips(); }), h("span", {}, c.favorite ? T("Favorito", "Favorite") : T("Añadir a favoritos", "Add to favorites")));
  drawFav();
  showDialog(h("div.player", {},
    h("div.player-media", {}, media),
    h("div.player-side", {},
      favSlot, form,
      h("dl", {},
        c.image ? null : [h("dt", {}, T("Duración", "Length")), h("dd", {}, fmtDur(c.duration))],
        h("dt", {}, T("Tamaño", "Size")), h("dd", {}, fmtSize(c.size)),
        h("dt", {}, T("Fecha", "Date")), h("dd", {}, fmtDate(c.modified)),
        h("dt", {}, T("Formato", "Format")), h("dd", {}, c.path.split(".").pop().toUpperCase())),
      videoErr,
      h("div.stack", {},
        c.image ? null : h("button.btn.primary", { onclick: () => openEditor(c) }, T("Editar", "Edit")),
        h("button.btn" + (c.image ? ".primary" : ""), { onclick: () => shareDiscord(c) }, T("Compartir en Discord", "Share on Discord")),
        c.image ? null : h("button.btn", { onclick: () => openRecompress(c) }, T("Volver a comprimir", "Compress again")),
        h("button.btn", { onclick: () => invoke("reveal_clip", { path: c.path }).catch(fail) }, T("Mostrar en la carpeta", "Show in folder")),
        h("button.btn", { onclick: () => invoke("open_clip", { path: c.path }).catch(fail) }, c.image ? T("Abrir en otra app", "Open in another app") : T("Abrir en el reproductor", "Open in player")),
        h("button.btn.danger", { onclick: () => confirmDelete(c) }, T("Mover a la papelera", "Move to Recycle Bin"))),
      closeBtn())), true);
}

function confirmDelete(c) {
  showDialog(h("div.dlg", {},
    h("h2", {}, T("¿Mover a la papelera?", "Move to Recycle Bin?")),
    h("p", {}, T(`«${c.name}» irá a la Papelera de reciclaje de Windows. Podrás restaurarlo desde allí.`, `"${c.name}" will go to the Windows Recycle Bin. You can restore it from there.`)),
    h("div.dlg-actions", {}, closeBtn(T("Cancelar", "Cancel")), h("button.btn.primary", {
      onclick: async () => {
        try { await invoke("delete_clip", { path: c.path }); dlg.close(); toast(T("Clip movido a la papelera.", "Clip moved to the Recycle Bin."), "success"); loadClips(); }
        catch (e) { fail(e); }
      },
    }, T("Mover a la papelera", "Move to Recycle Bin")))));
}

/* ---------------- juegos ---------------- */
const saveGame = (exe, patch) => saveSettings({ games: S.games.map((g) => (g.exe === exe ? { ...g, ...patch } : g)) });

function openGame(g) {
  const v = { ...g };
  const pick = (key, label, options, num = true) => {
    const s = h("select", {}, options.map(([val, l]) => h("option", { value: val }, l)));
    if (!options.some(([val]) => String(val) === String(v[key]))) s.append(h("option", { value: v[key] }, String(v[key])));
    s.value = String(v[key]);
    s.addEventListener("change", () => (v[key] = num ? Number(s.value) : s.value));
    return h("label.cell", {}, h("span.cell-label", {}, label), s);
  };
  const vol = (key, label) => h("div.cell", {}, h("span.cell-label", {}, label), slider(v[key] * 100, 0, 200, 5, (x) => (v[key] = x / 100), (x) => `${x}%`, label));
  const own = h("div.card.list", {},
    pick("buffer_seconds", T("Guardar los últimos", "Save the last"), [[15, "15 s"], [30, "30 s"], [60, "1 min"], [120, "2 min"], [300, "5 min"]]),
    pick("resolution", T("Resolución", "Resolution"), [[0, T("Nativa", "Native")], [1440, "1440p"], [1080, "1080p"], [720, "720p"], [480, "480p"]]),
    pick("fps", "FPS", [[30, "30"], [60, "60"], [120, "120"]]),
    pick("quality", T("Calidad", "Quality"), [["high", T("Alta", "High")], ["medium", T("Media", "Medium")], ["low", T("Baja", "Low")]], false),
    vol("system_volume", T("Sistema y juego", "System and game")), vol("mic_volume", T("Micrófono", "Microphone")));
  own.hidden = !v.custom;
  const name = h("input", { value: g.name, maxlength: 60 });
  const custom = h("button.switch", { role: "switch", "aria-checked": String(v.custom), "aria-label": T("Usar ajustes propios", "Use its own settings"), onclick: () => { v.custom = !v.custom; custom.setAttribute("aria-checked", String(v.custom)); own.hidden = !v.custom; } }, h("span"));
  showDialog(h("div.dlg", {}, h("h2", {}, g.name),
    h("div.card.list", {}, h("label.cell", {}, h("span.cell-label", {}, T("Nombre", "Name")), name), h("div.cell", {}, h("span.cell-label", {}, T("Usar ajustes propios", "Use its own settings")), custom)), own,
    h("p.hint", {}, T(`Programa: ${g.exe}. Si lo quitas y es de una tienda conocida, volverá a la lista al abrirlo; para no grabarlo, apaga su interruptor.`, `Program: ${g.exe}. If you remove it and it comes from a known store, it will return to the list when you open it; to stop recording it, turn off its switch.`)),
    h("div.dlg-actions", {}, h("button.btn.danger", { onclick: async () => { await saveSettings({ games: S.games.filter((x) => x.exe !== g.exe) }); dlg.close(); } }, T("Quitar de la lista", "Remove from list")), closeBtn(T("Cancelar", "Cancel")),
      h("button.btn.primary", { onclick: async () => { await saveGame(g.exe, { ...v, name: name.value.trim() || g.name }); dlg.close(); } }, T("Guardar", "Save")))));
}

$("#gameAdd").addEventListener("click", async () => {
  await loadSources();
  const known = new Set(S.games.map((g) => g.exe));
  const open = SRC.windows.filter((w) => w.exe && !known.has(w.exe));
  const add = async (w) => {
    await saveSettings({ games: [...S.games, { exe: w.exe, name: w.title.slice(0, 60), enabled: true, custom: false, buffer_seconds: S.buffer_seconds, resolution: S.resolution, fps: S.fps, quality: S.quality, system_volume: S.system_audio.volume, mic_volume: S.mic.volume }] });
    dlg.close();
  };
  showDialog(h("div.dlg", {}, h("h2", {}, T("Añadir juego", "Add game")),
    h("p.hint", {}, open.length ? T("Elige la ventana del juego. Tiene que estar abierto.", "Choose the game window. The game has to be open.") : T("Abre el juego y vuelve a intentarlo.", "Open the game and try again.")),
    h("div.card.list.scroll", {}, open.map((w) => h("button.cell.choice", { onclick: () => add(w) }, h("span", {}, h("strong", {}, w.title), h("small", {}, w.exe))))),
    h("div.dlg-actions", {}, closeBtn(T("Cancelar", "Cancel")))));
});

/* ---------------- canales de Discord ---------------- */
$("#hookAdd").addEventListener("click", () => {
  const name = h("input", { placeholder: "clips", maxlength: 40, required: true });
  const url = h("input", { type: "password", placeholder: "https://discord.com/api/webhooks/…", autocomplete: "off", required: true });
  const go = h("button.btn.primary", { type: "submit" }, T("Añadir canal", "Add channel"));
  showDialog(h("form.dlg", {
    onsubmit: async (e) => {
      e.preventDefault();
      go.disabled = true;
      try { await invoke("add_webhook", { name: name.value, url: url.value }); dlg.close(); toast(T("Canal añadido.", "Channel added."), "success"); }
      catch (err) { fail(err); go.disabled = false; }
    },
  }, h("h2", {}, T("Añadir canal de Discord", "Add Discord channel")),
    h("p.hint", {}, T("En Discord: Editar canal, Integraciones, Webhooks, Nuevo webhook, Copiar URL del webhook. Quien tenga esa dirección puede publicar en el canal: no la compartas.", "In Discord: Edit Channel, Integrations, Webhooks, New Webhook, Copy Webhook URL. Anyone with that address can post in the channel: don't share it.")),
    h("label.field", {}, h("span", {}, T("Nombre del canal", "Channel name")), name), h("label.field", {}, h("span", {}, T("URL del webhook", "Webhook URL")), url),
    h("div.dlg-actions", {}, h("button.btn.ghost", { type: "button", onclick: () => dlg.close() }, T("Cancelar", "Cancel")), go)));
});

/** Botones para publicar en los canales guardados. `path` = adjuntar el archivo; si no, solo el mensaje. */
function channelButtons(message, path = null) {
  return S.webhooks.map((n) => {
    const label = T(`Enviar a ${n}`, `Send to ${n}`);
    const b = h("button.btn", {
      onclick: async () => {
        b.disabled = true; b.textContent = T("Enviando…", "Sending…");
        try { await invoke("send_webhook", { name: n, message, path }); b.textContent = T(`Enviado a ${n}`, `Sent to ${n}`); toast(T(`Enviado a ${n}.`, `Sent to ${n}.`), "success"); }
        catch (e) { fail(e); b.disabled = false; b.textContent = label; }
      },
    }, label);
    return b;
  });
}

/** Diálogo de recompresión con estimación previa. `preset` rellena los campos (p. ej. para Discord). */
function openRecompress(c, preset = null, onDone = null) {
  const spec = preset || { height: S.resolution, fps: S.fps, format: S.format, quality: S.quality, target_mb: S.target_mb };
  const sel = (key, options) => {
    const s = h("select", {}, options.map(([v, l]) => h("option", { value: v }, l)));
    s.value = String(spec[key]);
    s.addEventListener("change", () => { spec[key] = key === "format" || key === "quality" ? s.value : Number(s.value); estimate(); });
    return s;
  };
  const target = h("input", { type: "number", min: 0, step: 1, value: spec.target_mb });
  target.addEventListener("input", () => { spec.target_mb = Number(target.value) || 0; estimate(); });
  const est = h("div.note", {}, T("Calculando…", "Calculating…"));
  const go = h("button.btn.primary", {}, T("Comprimir", "Compress"));
  let seq = 0;
  async function estimate() {
    const my = ++seq;
    try {
      const p = await invoke("estimate", { path: c.path, spec });
      if (my !== seq) return;
      est.className = p.notes.length ? "note warn" : "note";
      est.replaceChildren(h("div", {}, T(`Resultado: ${p.height}p a ${p.fps} FPS, ${p.video_kbps ? "unos" : "aprox."} ${p.estimate_mb.toFixed(1).replace(".", DEC)} MB (ahora pesa ${fmtSize(c.size)}).`, `Result: ${p.height}p at ${p.fps} FPS, about ${p.estimate_mb.toFixed(1)} MB (now it's ${fmtSize(c.size)}).`)), ...p.notes.map((n) => h("div", {}, n)));
      go.disabled = false;
    } catch (e) {
      if (my !== seq) return;
      est.className = "note warn";
      est.textContent = errText(e);
      go.disabled = true;
    }
  }
  go.addEventListener("click", async () => {
    try {
      const id = await invoke("recompress_clip", { path: c.path, spec });
      if (onDone) jobDone.set(id, onDone);
      dlg.close();
    } catch (e) { fail(e); }
  });
  showDialog(h("div.dlg", {},
    h("h2", {}, T("Volver a comprimir", "Compress again")),
    h("p.hint", {}, T("Se crea una copia nueva; el clip original no se toca.", "Creates a new copy; the original clip isn't touched.")),
    h("div.grid2", {},
      h("label.field", {}, h("span", {}, T("Resolución", "Resolution")), sel("height", [[0, T("Igual que el original", "Same as the original")], [1440, "1440p"], [1080, "1080p"], [720, "720p"], [480, "480p"]])),
      h("label.field", {}, h("span", {}, "FPS"), sel("fps", [[30, "30"], [60, "60"], [120, "120"]])),
      h("label.field", {}, h("span", {}, T("Formato", "Format")), sel("format", [["mp4_h264", "MP4 (H.264)"], ["mp4_hevc", "MP4 (H.265)"], ["webm_vp9", "WebM (VP9)"]])),
      h("label.field", {}, h("span", {}, T("Calidad", "Quality")), sel("quality", [["high", T("Alta", "High")], ["medium", T("Media", "Medium")], ["low", T("Baja", "Low")]])),
      h("label.field", {}, h("span", {}, T("Tamaño máximo (MB, 0 = sin límite)", "Maximum size (MB, 0 = no limit)")), target)),
    est,
    h("div.dlg-actions", {}, closeBtn(T("Cancelar", "Cancel")), go)));
  estimate();
}

/* ---------------- compartir en Discord ---------------- */
async function copyAndOpenDiscord(c) {
  try { await invoke("copy_clip_file", { path: c.path }); } catch (e) { return fail(e); }
  try {
    await invoke("open_discord");
    toast(T("Archivo copiado y Discord abierto. Entra en el chat y pulsa Ctrl+V para adjuntarlo.", "File copied and Discord opened. Go to the chat and press Ctrl+V to attach it."), "success");
  } catch (e) {
    toast(T(`Archivo copiado. ${errText(e)}`, `File copied. ${errText(e)}`), "info");
  }
}

function shareDiscord(c) {
  const limitMb = S.discord_limit_mb;
  const fits = c.size <= limitMb * MiB;
  const copyFile = () => invoke("copy_clip_file", { path: c.path }).then(() => toast(T("Archivo copiado. Pégalo con Ctrl+V donde quieras compartirlo.", "File copied. Paste it with Ctrl+V wherever you want to share it."), "success"), fail);
  const copyPath = () => invoke("copy_text", { text: c.path }).then(() => toast(T("Ruta copiada.", "Path copied."), "success"), fail);

  if (fits) {
    return showDialog(h("div.dlg", {},
      h("h2", {}, T("Listo para Discord", "Ready for Discord")),
      h("p", {}, T(`Pesa ${fmtSize(c.size)}, por debajo de tu límite de ${limitMb} MB. Copia el archivo y pégalo con Ctrl+V en cualquier chat de Discord${S.webhooks.length ? ", o envíalo a uno de tus canales" : ""}.`, `It's ${fmtSize(c.size)}, under your ${limitMb} MB limit. Copy the file and paste it with Ctrl+V in any Discord chat${S.webhooks.length ? ", or send it to one of your channels" : ""}.`)),
      S.webhooks.length ? h("div.stack", {}, channelButtons(c.name, c.path)) : null,
      h("div.dlg-actions", {}, h("button.btn.ghost", { onclick: copyPath }, T("Copiar ruta", "Copy path")), h("button.btn", { onclick: copyFile }, T("Copiar solo el archivo", "Copy file only")),
        h("button.btn.primary", { onclick: () => { dlg.close(); copyAndOpenDiscord(c); } }, T("Copiar archivo y abrir Discord", "Copy file and open Discord")))));
  }

  const up = S.uploader;
  const configured = !!up.endpoint?.trim();
  const host = configured ? (() => { try { return new URL(up.endpoint).host; } catch { return up.endpoint; } })() : "";
  const result = h("div.stack");
  const uploadBtn = h("button.btn", {
    onclick: async () => {
      uploadBtn.disabled = true;
      uploadBtn.textContent = T("Subiendo…", "Uploading…");
      result.replaceChildren(h("p.hint", {}, T(`Enviando ${fmtSize(c.size)} a ${host}…`, `Sending ${fmtSize(c.size)} to ${host}…`)));
      try {
        const url = await invoke("upload_clip", { path: c.path });
        const box = h("input", { value: url, readonly: true, "aria-label": T("Enlace del clip", "Clip link") });
        result.replaceChildren(h("p", {}, T(`Subido a ${up.name || host}. Este es el enlace que devolvió el proveedor:`, `Uploaded to ${up.name || host}. This is the link the provider returned:`)),
          h("div.link-box", {}, box, h("button.btn.primary", { onclick: () => invoke("copy_text", { text: url }).then(() => toast(T("Enlace copiado. Pégalo en Discord.", "Link copied. Paste it into Discord."), "success"), fail) }, T("Copiar enlace", "Copy link"))), ...channelButtons(`${c.name}: ${url}`));
        uploadBtn.textContent = T("Subido", "Uploaded");
      } catch (e) {
        result.replaceChildren(h("p.note.warn", {}, errText(e)));
        uploadBtn.disabled = false;
        uploadBtn.textContent = T(`Reintentar subida`, `Try uploading again`);
      }
    },
  }, T(`Subir a ${up.name || host} y obtener enlace`, `Upload to ${up.name || host} and get a link`));

  showDialog(h("div.dlg", {},
    h("h2", {}, T("Demasiado grande para Discord", "Too large for Discord")),
    h("p", {}, T(`Pesa ${fmtSize(c.size)} y tu límite es ${limitMb} MB. Puedes comprimir una copia que quepa o compartir un enlace.`, `It's ${fmtSize(c.size)} and your limit is ${limitMb} MB. You can compress a copy that fits or share a link.`)),
    h("div.stack", {},
      h("button.btn.primary", { onclick: () => openRecompress(c, { height: S.resolution, fps: S.fps, format: "mp4_h264", quality: "medium", target_mb: limitMb }, (nc) => shareDiscord({ ...nc, name: nc.path.split(/[\\/]/).pop(), modified: Date.now() / 1000 })) }, T(`Comprimir una copia de menos de ${limitMb} MB`, `Compress a copy under ${limitMb} MB`)),
      configured ? uploadBtn : null),
    configured
      ? h("p.hint", {}, T(`La subida va a ${host} solo cuando pulses el botón.`, `It's uploaded to ${host} only when you press the button. Anyone with the link can see it.`))
      : h("div.note", {}, h("div", {}, T("Para compartir un enlace necesitas configurar un proveedor de subida (tu propio servidor o un servicio compatible) en Ajustes › Compartir.", "To share a link you need to set up an upload provider (your own server or a compatible service) in Settings › Sharing.")),
          h("div.row", { style: "margin-top:8px" }, h("button.btn", { onclick: () => { dlg.close(); go("settings"); $("#sUp").scrollIntoView(); } }, T("Configurar proveedor", "Set up provider")))),
    result,
    h("div.dlg-actions", {}, h("button.btn.ghost", { onclick: copyPath }, T("Copiar ruta", "Copy path")), h("button.btn.ghost", { onclick: copyFile }, T("Copiar archivo para otra app", "Copy file for another app")), closeBtn())));
}

/* ---------------- pantalla de ajustes ---------------- */
const HOTKEYS = [["main", T("Guardar clip", "Save clip")], ["save:15", T("Guardar los últimos 15 s", "Save the last 15 s")], ["save:30", T("Guardar los últimos 30 s", "Save the last 30 s")], ["save:120", T("Guardar los últimos 2 min", "Save the last 2 min")],
  ["record", T("Grabar clip o parar", "Record clip or stop")], ["marker", T("Marcar jugada", "Mark moment")], ["shot", T("Captura de pantalla", "Screenshot")], ["mic", T("Silenciar micrófono", "Mute microphone")]];
let listening = false; // mientras se espera una tecla no se repinta la lista

function renderSettings() {
  if (!S) return;
  renderToggles();
  if (!listening) $("#hotkeyList").replaceChildren(...HOTKEYS.map(([action, label]) => {
    const key = action === "main" ? S.hotkey : S.hotkeys[action];
    const save = (k) => saveSettings(action === "main" ? { hotkey: k } : { hotkeys: { ...S.hotkeys, [action]: k } });
    const btn = h("button.btn.ghost.small", { "aria-label": T(`Cambiar tecla: ${label}`, `Change shortcut: ${label}`), onclick: () => listenKey(btn, save) }, key ? T("Cambiar", "Change") : T("Asignar", "Set"));
    return h("div.cell", {}, h("span.cell-label", {}, label), h("div.row", {}, key ? h("kbd", {}, key) : null,
      key && action !== "main" ? h("button.btn.ghost.small", { "aria-label": T(`Quitar tecla: ${label}`, `Remove shortcut: ${label}`), onclick: () => save("") }, T("Quitar", "Remove")) : null, btn));
  }));
  $("#hotkeyWarn").textContent = (ST?.hotkey_errors || []).join(" ");
  $("#gameList").replaceChildren(...(S.games.length ? S.games.map((g) => h("div.cell", {},
    h("span.cell-label", {}, g.name, h("small", {}, g.custom ? T(`Ajustes propios: ${fmtSecs(g.buffer_seconds)}, ${g.resolution ? g.resolution + "p" : "nativa"}, ${g.fps} FPS`, `Its own settings: ${fmtSecs(g.buffer_seconds)}, ${g.resolution ? g.resolution + "p" : "native"}, ${g.fps} FPS`) : T("Ajustes generales", "General settings"))),
    h("div.row", {}, h("button.btn.ghost.small", { onclick: () => openGame(g), "aria-label": T(`Ajustes de ${g.name}`, `${g.name} settings`) }, T("Ajustar", "Adjust")),
      h("button.switch", { role: "switch", "aria-checked": String(g.enabled), "aria-label": T(`Grabar ${g.name} automáticamente`, `Record ${g.name} automatically`), onclick: () => saveGame(g.exe, { enabled: !g.enabled }) }, h("span")))))
    : [h("p.cell.muted", {}, T("Aún no hay juegos. Abre uno o añádelo tú.", "No games yet. Open one or add it yourself."))]));
  $("#hookList").replaceChildren(...(S.webhooks.length ? S.webhooks.map((n) => h("div.cell", {}, h("span.cell-label", {}, n),
    h("button.btn.ghost.small", { "aria-label": T(`Quitar canal ${n}`, `Remove channel ${n}`), onclick: () => invoke("remove_webhook", { name: n }).then(() => toast(T("Canal quitado.", "Channel removed."), "success"), fail) }, T("Quitar", "Remove"))))
    : [h("p.cell.muted", {}, T("Aún no hay canales.", "No channels yet."))]));
  if (document.activeElement !== $("#maxGb")) $("#maxGb").value = S.max_gb;
  $$("#profiles button").forEach((b) => b.setAttribute("aria-checked", String(b.dataset.profile === S.profile)));
  $$("[data-key]").forEach((i) => (i.value = String(S[i.dataset.key])));
  const devSel = (sel, list, cur, label) => {
    const names = [...new Set([...(cur && !list.includes(cur) ? [cur] : []), ...list])];
    sel.replaceChildren(h("option", { value: "" }, label), ...names.map((n) => h("option", { value: n }, n)));
    sel.value = cur;
  };
  devSel($("#devOut"), SRC.outputs, S.system_audio.device, T("Salida predeterminada de Windows", "Windows default output"));
  devSel($("#devIn"), SRC.inputs, S.mic.device, T("Micrófono predeterminado de Windows", "Windows default microphone"));
  $("#outDir").textContent = S.output_dir;
  $("#discordLimit").value = S.discord_limit_mb;
  $("#autoShare").setAttribute("aria-checked", String(!!S.auto_share));
  $$("[data-preset]").forEach((b) => b.setAttribute("aria-checked", String(UPLOAD_PRESETS[b.dataset.preset].endpoint === S.uploader.endpoint)));
  $$("[data-up]").forEach((i) => { if (document.activeElement !== i) i.value = S.uploader[i.dataset.up] || ""; });
  $("#tokenState").textContent = tokenSet ? T("Hay un token guardado en el Administrador de credenciales de Windows. Deja el campo vacío y pulsa «Guardar token» para borrarlo.", "A token is saved in Windows Credential Manager. Leave the field empty and press \"Save token\" to delete it.") : T("No hay token guardado. Solo hace falta si tu proveedor lo pide.", "No token saved. You only need one if your provider asks for it.");
  $("#ffPath").value = S.ffmpeg_path;
  $("#ffInstall").hidden = !FF || FF.ok;
  $("#ffInstall").disabled = installing;
  $("#ffInstall").textContent = installing ? T("Instalando…", "Installing…") : T("Instalar FFmpeg", "Install FFmpeg");
  $("#gameWindowFoot").classList.toggle("warn", !!FF?.ok && !FF.info.has_gfxcapture);
  if (FF?.ok && !FF.info.has_gfxcapture) $("#gameWindowFoot").textContent = T("Tu FFmpeg es anterior a la versión 8.1 y no puede grabar solo una ventana: de los juegos se graba toda la pantalla.", "Your FFmpeg is older than version 8.1 and can't record a single window: games are recorded with their whole display.");
  $("#language").value = S.language;
  $("#appVersion").textContent = `ClipThat ${version}`;
  const f = $("#ffStatus");
  if (FF?.ok) {
    const i = FF.info;
    const enc = { h264_nvenc: "NVIDIA NVENC", h264_amf: "AMD AMF", h264_qsv: "Intel Quick Sync", libx264: T("procesador (x264), no se detectó codificación por GPU", "processor (x264), no GPU encoding found") }[i.live_encoder];
    f.replaceChildren(
      h("div", {}, h("span.ok", {}, T("FFmpeg disponible. ", "FFmpeg is available. ")), i.version),
      h("div.hint", {}, T(`Ubicación: ${i.ffmpeg}`, `Location: ${i.ffmpeg}`)),
      h("div.hint", {}, T(`Codificación en vivo: ${enc}. Captura por GPU (Desktop Duplication): ${i.has_ddagrab ? "sí" : "no, se usa GDI"}. H.265: ${i.has_x265 ? "sí" : "no"}. VP9: ${i.has_vp9 ? "sí" : "no"}.`, `Live encoding: ${enc}. GPU capture (Desktop Duplication): ${i.has_ddagrab ? "yes" : "no, GDI is used"}. H.265: ${i.has_x265 ? "yes" : "no"}. VP9: ${i.has_vp9 ? "yes" : "no"}.`)));
  } else {
    f.replaceChildren(h("div", {}, h("span.bad", {}, T("FFmpeg no disponible. ", "FFmpeg isn't available. ")), FF?.error || T("Comprobando…", "Checking…")),
      h("div.hint", {}, T("El botón lo instala con winget, el gestor de paquetes de Windows. También puedes descargar una compilación completa y elegir ffmpeg.exe aquí.", "The button installs it with winget, the Windows package manager. You can also download a full build and choose ffmpeg.exe here.")));
  }
}

$$("#profiles button").forEach((b) => b.addEventListener("click", () => {
  const p = b.dataset.profile;
  const vals = typeof PROFILES[p] === "function" ? PROFILES[p]() : PROFILES[p] || {};
  saveSettings({ profile: p, ...vals });
}));
$$("[data-key]").forEach((i) => i.addEventListener("change", () => {
  const k = i.dataset.key;
  const v = k === "format" || k === "quality" ? i.value : Number(i.value) || 0;
  saveSettings({ [k]: v, profile: "custom" });
}));
$("#devOut").addEventListener("change", (e) => saveSettings({ system_audio: { ...S.system_audio, device: e.target.value } }));
$("#devIn").addEventListener("change", (e) => saveSettings({ mic: { ...S.mic, device: e.target.value } }));
$("#outPick").addEventListener("click", async () => { const d = await invoke("pick_folder"); if (d) { await saveSettings({ output_dir: d }); clips = []; } });
$("#outOpen").addEventListener("click", () => invoke("open_folder").catch(fail));
$("#discordLimit").addEventListener("change", (e) => {
  const v = Math.max(1, Number(e.target.value) || 10);
  saveSettings({ discord_limit_mb: v, ...(S.profile === "discord" ? { target_mb: v } : {}) });
});
const UPLOAD_PRESETS = {
  catbox: { name: "Catbox", endpoint: "https://catbox.moe/user/api.php", file_field: "fileToUpload", url_json_path: "", auth_header: "", extra_fields: "reqtype=fileupload" },
  litterbox: { name: "Litterbox (72 h)", endpoint: "https://litterbox.catbox.moe/resources/internals/api.php", file_field: "fileToUpload", url_json_path: "", auth_header: "", extra_fields: "reqtype=fileupload&time=72h" },
};
$$("[data-preset]").forEach((b) => b.addEventListener("click", async () => {
  await saveSettings({ uploader: { ...UPLOAD_PRESETS[b.dataset.preset] } });
  toast(T(`Proveedor: ${S.uploader.name}.`, `Provider: ${S.uploader.name}.`), "success");
}));
$("#maxGb").addEventListener("change", (e) => saveSettings({ max_gb: Math.max(0, Number(e.target.value) || 0) }));
$("#autoShare").addEventListener("click", () => saveSettings({ auto_share: !S.auto_share }));
$("#uploaderSave").addEventListener("click", async () => {
  const up = { ...S.uploader };
  $$("[data-up]").forEach((i) => (up[i.dataset.up] = i.value.trim()));
  await saveSettings({ uploader: up });
  if (S.uploader.endpoint === up.endpoint) toast(up.endpoint ? T("Proveedor guardado.", "Provider saved.") : T("Proveedor eliminado.", "Provider removed."), "success");
});
$("#tokenSave").addEventListener("click", async () => {
  try {
    tokenSet = await invoke("set_upload_token", { token: $("#tokenInput").value });
    $("#tokenInput").value = "";
    toast(tokenSet ? T("Token guardado de forma segura.", "Token saved securely.") : T("Token borrado.", "Token deleted."), "success");
  } catch (e) { fail(e); }
  renderSettings();
});

async function checkFfmpeg() {
  FF = { ok: false, error: T("Comprobando…", "Checking…") };
  renderHome(); renderSettings();
  FF = await invoke("refresh_ffmpeg");
  renderHome(); renderSettings();
  if (FF.ok) refreshPreview();
}
let installing = false;
async function installFfmpeg() {
  if (installing) return;
  installing = true;
  renderHome(); renderSettings();
  toast(T("Instalando FFmpeg. Son unos 200 MB y puede tardar unos minutos.", "Installing FFmpeg. It's about 200 MB and may take a few minutes."));
  try { FF = await invoke("install_ffmpeg"); if (FF.ok) toast(T("FFmpeg instalado. Ya puedes grabar.", "FFmpeg installed. You can record now."), "success"); } catch (e) { fail(e); }
  installing = false;
  renderHome(); renderSettings();
  if (FF?.ok) refreshPreview();
}
$("#ffInstall").addEventListener("click", installFfmpeg);

/* ---------------- idioma y versiones ---------------- */
$("#language").addEventListener("change", async (e) => {
  await saveSettings({ language: e.target.value });
  syncLang((await invoke("get_state")).lang);
});
/** `quiet`: al abrir, solo se dice algo si hay una versión nueva. */
async function checkUpdate(quiet) {
  try {
    const v = await invoke("check_update");
    if (v) toast(T(`Hay una versión nueva: ClipThat ${v}.`, `There's a new version: ClipThat ${v}.`), "info", [[T("Actualizar ahora", "Update now"), installUpdate]], true);
    else if (!quiet) toast(T("Ya tienes la última versión.", "You already have the latest version."), "success");
  } catch (e) { if (!quiet) fail(e); }
}
async function installUpdate() {
  toast(T("Descargando la actualización. ClipThat se cerrará para instalarla.", "Downloading the update. ClipThat will close to install it."), "info", [], true);
  try { await invoke("install_update"); } catch (e) { fail(e); }
}
$("#updateCheck").addEventListener("click", () => checkUpdate(false));

async function pickFfmpeg() {
  const p = await invoke("pick_ffmpeg");
  if (p) { await saveSettings({ ffmpeg_path: p }); checkFfmpeg(); }
}
$("#ffPick").addEventListener("click", pickFfmpeg);
$("#ffCheck").addEventListener("click", async () => {
  const v = $("#ffPath").value.trim();
  if (v !== S.ffmpeg_path) await saveSettings({ ffmpeg_path: v });
  checkFfmpeg();
});

/** Escucha la siguiente combinación de teclas y se la pasa a `save`. */
const MODS = ["Control", "Alt", "Shift", "Meta"];
function listenKey(btn, save) {
  if (listening) return;
  listening = true;
  btn.textContent = T("Pulsa la combinación… (Esc cancela)", "Press the shortcut… (Esc cancels)");
  const onKey = async (e) => {
    e.preventDefault();
    if (MODS.includes(e.key)) return;
    window.removeEventListener("keydown", onKey, true);
    listening = false;
    const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean);
    const isF = /^F\d{1,2}$/.test(e.code);
    if (e.key === "Escape") return renderSettings();
    if (!mods.length && !isF) { renderSettings(); return toast(T("Usa al menos Ctrl, Alt o Shift con la tecla, o una tecla de función (F1–F12), para no chocar con los controles del juego.", "Use at least Ctrl, Alt or Shift with the key, or a function key (F1–F12), so it doesn't clash with the game controls."), "error"); }
    await save([...mods, e.code.replace(/^Key/, "").replace(/^Digit/, "")].join("+"));
    renderSettings();
  };
  window.addEventListener("keydown", onKey, true);
}

/* ---------------- arranque ---------------- */
async function poll() {
  try {
    ST = await invoke("get_status");
    if (page === "home") renderTape(), renderRail();
    else renderRail();
    // Cambios de estado relevantes (error, inicio/fin) repintan todo Inicio.
    const sig = [ST.running, ST.buffer_on, ST.recording != null, ST.error, ST.warnings?.length, ST.label, ST.buffer_seconds, ST.game?.exe, ST.game?.auto].join("|");
    if (sig !== poll.sig) { poll.sig = sig; renderHome(); }
  } catch {}
  setTimeout(poll, 1000);
}

(async function init() {
  const st = await invoke("get_state");
  if (syncLang(st.lang)) return; // se recarga en el otro idioma
  S = st.settings; ST = st.status; tokenSet = st.upload_token; version = st.version;
  FF = st.ffmpeg.ok || !/^(Buscando|Looking for) FFmpeg/.test(st.ffmpeg.error) ? st.ffmpeg : null;
  renderHome();
  await loadSources();
  refreshPreview();
  poll();
  setInterval(refreshPreview, 5000);
  st.notes.forEach((n) => toast(n, "error", [], true));
  if (S.check_updates) checkUpdate(true);
})();
