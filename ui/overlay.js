"use strict";
window.__TAURI__.event.listen("overlay", ({ payload: p }) => {
  const card = document.getElementById("card");
  document.getElementById("title").textContent = p.title;
  document.getElementById("text").textContent = p.text;
  card.className = "card " + p.kind;
  void card.offsetWidth; // reinicia la animación si llega otro aviso seguido
  card.classList.add("in");
});
