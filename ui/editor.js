"use strict";
/* Editor de clips: recorte, cámara lenta, zoom, formato vertical y volumen. Usa los ayudantes de app.js. */

const fmtPrecise = (s) => `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, "0")}`.replace(".", DEC);

/** Tramo con dos tiradores sobre la línea de tiempo. `r` = {from, to}; `onChange(tiempo)` recibe el punto movido. */
function rangeLane(cls, label, duration, r, onChange) {
  const MIN = Math.min(0.3, duration);
  const bar = h("div.lane-bar");
  const lane = h(`div.lane.${cls}`, {}, bar);
  const clamp = (k, v) => (k === "from" ? Math.min(Math.max(0, v), r.to - MIN) : Math.max(Math.min(duration, v), r.from + MIN));
  const set = (k, v) => { r[k] = clamp(k, v); lane.draw(); onChange(r[k]); };
  const handle = (k, name) => {
    const n = h(`button.handle.${k}`, { role: "slider", "aria-label": `${label}: ${name}`, "aria-valuemin": 0, "aria-valuemax": duration.toFixed(1) });
    n.addEventListener("pointerdown", (e) => {
      n.setPointerCapture(e.pointerId);
      const box = lane.getBoundingClientRect();
      n.onpointermove = (m) => set(k, ((m.clientX - box.left) / box.width) * duration);
    });
    n.addEventListener("pointerup", () => (n.onpointermove = null));
    n.addEventListener("pointercancel", () => (n.onpointermove = null));
    n.addEventListener("keydown", (e) => {
      const d = { ArrowLeft: -0.1, ArrowRight: 0.1, PageDown: -1, PageUp: 1 }[e.key];
      if (d) { e.preventDefault(); e.stopPropagation(); set(k, r[k] + d); }
    });
    return n;
  };
  const a = handle("from", T("inicio", "start")), b = handle("to", T("final", "end"));
  lane.append(a, b);
  lane.draw = () => {
    const pc = (v) => `${(v / duration) * 100}%`;
    a.style.left = bar.style.left = pc(r.from);
    b.style.left = pc(r.to);
    bar.style.width = pc(r.to - r.from);
    for (const [n, v] of [[a, r.from], [b, r.to]]) { n.setAttribute("aria-valuenow", v.toFixed(1)); n.setAttribute("aria-valuetext", fmtPrecise(v)); }
  };
  lane.draw();
  return lane;
}

function openEditor(c) {
  const D = c.duration;
  if (!D) return toast(T("No se pudo leer la duración de este clip.", "Couldn't read this clip's length."), "error");
  const ar = c.width && c.height ? c.width / c.height : 16 / 9;
  const trim = { from: 0, to: D };
  const slow = { on: false, from: D * 0.4, to: D * 0.6, speed: 0.5 };
  const zoom = { on: false, from: D * 0.4, to: D * 0.6, factor: 2, x: 0.5, y: 0.5 };
  const E = { vertical: false, center: 0.5, game: 1, mic: 1, target: false };

  const video = h("video", { src: convertFileSrc(c.path), preload: "auto", playsinline: true, "aria-label": T(`Vista previa de ${c.name}`, `Preview of ${c.name}`) });
  const frame = h("div.crop-frame", { hidden: true });
  const stage = h("div.ed-stage", { style: `aspect-ratio:${ar}; max-width:calc(52vh * ${ar})` }, video, frame);
  const head = h("div.playhead");
  const time = h("span.ed-time");
  const play = h("button.btn.small", {}, T("Reproducir", "Play"));
  const result = h("p.hint");
  const seek = (t) => { video.pause(); video.currentTime = Math.min(Math.max(0, t), D - 0.05); };

  /* Pistas: recorte siempre; cámara lenta y zoom al activarlos. */
  const lanes = {
    trim: rangeLane("trim", T("Recorte", "Trim"), D, trim, (t) => { seek(t); update(); }),
    slow: rangeLane("slow", T("Cámara lenta", "Slow motion"), D, slow, (t) => { seek(t); update(); }),
    zoom: rangeLane("zoom", "Zoom", D, zoom, (t) => { seek(t); update(); }),
  };
  const ticks = c.markers.map((m, i) => h("i.tick", { style: `left:${(m / D) * 100}%`, title: T(`Marca ${i + 1}`, `Marker ${i + 1}`) }));
  const row = (label, lane) => h("div.lane-row", {}, h("span", {}, label), lane);
  const rows = { slow: row(T("Lenta", "Slow"), lanes.slow), zoom: row("Zoom", lanes.zoom) };
  const scrub = h("div.scrub", { "aria-hidden": "true" }, ticks);
  scrub.addEventListener("pointerdown", (e) => {
    scrub.setPointerCapture(e.pointerId);
    const go = (m) => { const b = scrub.getBoundingClientRect(); seek(((m.clientX - b.left) / b.width) * D); };
    go(e);
    scrub.onpointermove = go;
  });
  scrub.addEventListener("pointerup", () => (scrub.onpointermove = null));
  scrub.append(head);
  const timeline = h("div.timeline", {}, row(T("Ir a", "Go to"), scrub), row(T("Recorte", "Trim"), lanes.trim), rows.slow, rows.zoom);

  const within = (r, t) => r.on && t >= r.from && t < r.to;
  const zoomBox = () => { const w = 1 / zoom.factor; const at = (v) => Math.min(Math.max(0, v - w / 2), 1 - w); return [at(zoom.x), at(zoom.y)]; };

  function paint() {
    const t = video.currentTime;
    head.style.left = `${(t / D) * 100}%`;
    time.textContent = `${fmtPrecise(t)} / ${fmtPrecise(D)}`;
    const rate = within(slow, t) ? slow.speed : 1;
    if (video.playbackRate !== rate) video.playbackRate = rate;
    const [l, u] = zoomBox();
    video.style.transform = within(zoom, t) ? `scale(${zoom.factor}) translate(${-l * 100}%, ${-u * 100}%)` : "";
    if (!video.paused && t >= trim.to) { video.pause(); video.currentTime = trim.from; }
    if (stage.isConnected) requestAnimationFrame(paint);
  }

  function length() {
    const len = trim.to - trim.from;
    const s = slow.on ? Math.max(0, Math.min(slow.to, trim.to) - Math.max(slow.from, trim.from)) : 0;
    return len - s + s / slow.speed;
  }
  function update() {
    rows.slow.hidden = !slow.on;
    rows.zoom.hidden = !zoom.on;
    slowOpts.hidden = !slow.on;
    zoomOpts.hidden = !zoom.on;
    vertOpts.hidden = frame.hidden = !E.vertical;
    const w = Math.min(1, 9 / 16 / ar);
    frame.style.width = `${w * 100}%`;
    frame.style.left = `${(1 - w) * E.center * 100}%`;
    stage.classList.toggle("aiming", zoom.on);
    result.textContent = T(`El clip nuevo durará ${fmtPrecise(length())}. El original no se toca.`, `The new clip will be ${fmtPrecise(length())} long. The original isn't touched.`);
  }

  play.addEventListener("click", () => {
    if (!video.paused) return video.pause();
    if (video.currentTime < trim.from || video.currentTime >= trim.to - 0.1) video.currentTime = trim.from;
    video.play().catch(fail);
  });
  video.addEventListener("play", () => (play.textContent = T("Pausar", "Pause")));
  video.addEventListener("pause", () => (play.textContent = T("Reproducir", "Play")));
  const error = h("p.note.warn", { hidden: true }, T("Este formato no se puede previsualizar aquí, pero los cambios se aplican igual al crear el clip.", "This format can't be previewed here, but the changes are still applied when you create the clip."));
  video.addEventListener("error", () => (error.hidden = false));

  /* Tocar la imagen elige el centro del zoom. */
  stage.addEventListener("click", (e) => {
    if (!zoom.on) return;
    const b = stage.getBoundingClientRect();
    let x = (e.clientX - b.left) / b.width, y = (e.clientY - b.top) / b.height;
    if (video.style.transform) { const [l, u] = zoomBox(); x = l + x / zoom.factor; y = u + y / zoom.factor; }
    zoom.x = x; zoom.y = y;
    zx.set(x * 100); zy.set(y * 100);
    if (!within(zoom, video.currentTime)) seek(zoom.from + 0.01);
  });

  const pct = (x) => `${Math.round(x)}%`;
  const field = (label, ctl) => h("div.cell", {}, h("span.cell-label", {}, label), ctl);
  const toggle = (obj, key, label, onOn) => {
    const b = h("button.switch", { role: "switch", "aria-checked": String(obj[key]), "aria-label": label }, h("span"));
    b.addEventListener("click", () => { obj[key] = !obj[key]; b.setAttribute("aria-checked", String(obj[key])); if (obj[key]) onOn?.(); update(); });
    return field(label, b);
  };
  /* Al activar un efecto, su tramo empieza donde está el cabezal y cae dentro del recorte. */
  const place = (r, lane) => () => {
    const len = Math.min(2, trim.to - trim.from);
    r.from = Math.min(Math.max(trim.from, video.currentTime), trim.to - len);
    r.to = r.from + len;
    lane.draw();
  };
  const speed = h("select", { "aria-label": T("Velocidad", "Speed") }, [[0.75, "75%"], [0.5, "50%"], [0.25, "25%"]].map(([v, l]) => h("option", { value: v }, l)));
  speed.value = "0.5";
  speed.addEventListener("change", () => { slow.speed = Number(speed.value); update(); });
  const zx = slider(50, 0, 100, 1, (v) => (zoom.x = v / 100), pct, T("Centro del zoom en horizontal", "Horizontal zoom center"));
  const zy = slider(50, 0, 100, 1, (v) => (zoom.y = v / 100), pct, T("Centro del zoom en vertical", "Vertical zoom center"));
  const slowOpts = field(T("Velocidad", "Speed"), speed);
  const zoomOpts = h("div.sub-cells", {},
    field(T("Aumento", "Magnification"), slider(200, 120, 400, 10, (v) => (zoom.factor = v / 100), (v) => `${(v / 100).toFixed(1).replace(".", DEC)}×`, T("Aumento del zoom", "Zoom magnification"))),
    field("Horizontal", zx), field("Vertical", zy), h("p.hint.cell", {}, T("Toca la imagen para elegir el centro.", "Click the picture to choose the center.")));
  const vertOpts = field(T("Parte visible", "Visible part"), slider(50, 0, 100, 1, (v) => { E.center = v / 100; update(); }, pct, T("Parte visible en vertical", "Visible part in vertical")));

  const effects = h("div.card.list", {}, toggle(slow, "on", T("Cámara lenta", "Slow motion"), place(slow, lanes.slow)), slowOpts, toggle(zoom, "on", "Zoom", place(zoom, lanes.zoom)), zoomOpts, toggle(E, "vertical", "Vertical (9:16)"), vertOpts);
  const vol = (key, label) => field(label, slider(100, 0, 200, 5, (v) => (E[key] = v / 100), pct, label));
  const audio = c.audio >= 3 ? [vol("game", T("Juego", "Game")), vol("mic", T("Micrófono", "Mic"))] : c.audio ? [vol("game", T("Volumen", "Volume"))] : [];

  const create = h("button.btn.primary", {
    onclick: async () => {
      create.disabled = true;
      const part = ({ on, ...r }) => (on ? r : null);
      const edit = { start: trim.from, end: trim.to, vertical: E.vertical, center: E.center, slow: part(slow), zoom: part(zoom), game_volume: E.game, mic_volume: E.mic };
      try { await invoke("edit_clip", { path: c.path, edit, targetMb: E.target ? S.discord_limit_mb : 0 }); dlg.close(); } catch (e) { fail(e); create.disabled = false; }
    },
  }, T("Crear clip nuevo", "Create new clip"));
  const shot = h("button.btn.small", {
    onclick: async () => {
      try { await invoke("save_frame", { path: c.path, at: video.currentTime }); toast(T("Fotograma guardado en la Biblioteca.", "Frame saved to your Library."), "success"); loadClips(); } catch (e) { fail(e); }
    },
  }, T("Guardar fotograma", "Save frame"));

  showDialog(h("div.editor", {},
    h("div.ed-main", {}, stage, error,
      h("div.row.between", {}, h("div.row", {}, play, shot), time), timeline,
      c.markers.length ? h("div.row", {}, h("span.hint", {}, T("Marcas", "Markers")), c.markers.map((m, i) => h("button.btn.small", {
        title: T("Recorta desde 20 s antes hasta 5 s después de la marca", "Trims from 20 s before to 5 s after the marker"),
        onclick: () => { trim.from = Math.max(0, m - 20); trim.to = Math.min(D, Math.max(m + 5, trim.from + 0.5)); lanes.trim.draw(); update(); seek(trim.from); },
      }, `${i + 1}: ${fmtDur(m)}`))) : null),
    h("div.player-side", {}, h("h2", {}, T("Editar clip", "Edit clip")), effects,
      audio.length ? h("div.card.list", {}, audio) : null,
      audio.length ? h("p.hint", {}, c.audio >= 3 ? T("Los volúmenes se aplican al crear el clip; aquí sigues oyendo la mezcla original.", "Volumes are applied when the clip is created; here you still hear the original mix.") : T("Este clip tiene el audio ya mezclado: no se puede separar tu voz del juego.", "This clip's audio is already mixed: your voice can't be separated from the game.")) : null,
      h("div.card.list", {}, toggle(E, "target", T(`Que quepa en Discord (${S.discord_limit_mb} MB)`, `Fit in Discord (${S.discord_limit_mb} MB)`))),
      result, h("div.dlg-actions", {}, h("button.btn.ghost", { onclick: () => openPlayer(c) }, T("Volver", "Back")), create))), true);
  update();
  requestAnimationFrame(paint);
}
