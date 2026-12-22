"use strict";
/* Idioma: cada texto va escrito en los dos, T("español", "english"). En el HTML, el inglés está en data-en y data-en-*. */
const LANG = localStorage.lang || (navigator.language.startsWith("es") ? "es" : "en");
const T = (es, en) => (LANG === "en" ? en : es);
const DEC = T(",", ".");

/** Recarga la interfaz si el idioma de los ajustes es otro. Devuelve si va a recargar. */
function syncLang(lang) {
  localStorage.lang = lang;
  if (lang === LANG) return false;
  location.reload();
  return true;
}

document.documentElement.lang = LANG;
if (LANG === "en") {
  for (const n of document.querySelectorAll("*")) {
    for (const a of [...n.attributes]) {
      if (a.name === "data-en") n.textContent = a.value;
      else if (a.name.startsWith("data-en-")) n.setAttribute(a.name.slice(8), a.value);
    }
  }
}
