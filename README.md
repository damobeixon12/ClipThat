# ClipThat

App de escritorio para Windows que graba en segundo plano y guarda los últimos momentos de una partida con una tecla rápida. Está hecha con Rust (Tauri 2) y una interfaz web integrada en HTML, CSS y JS, sin bundler. Usa FFmpeg para capturar, codificar y comprimir.

## Descargar

1. Baja `ClipThat-v0.1.0-windows-x64.zip` de [Releases](https://github.com/damobeixon12/ClipThat/releases/latest) y descomprímelo en una carpeta fija.
2. Instala FFmpeg: `winget install Gyan.FFmpeg`.
3. Abre `ClipThat.exe`. Tiene que estar junto a `WebView2Loader.dll`.

El ejecutable no está firmado, así que Windows SmartScreen puede avisar la primera vez. Si lo prefieres, compílalo tú con los pasos de abajo.

Compartir automáticamente viene activado: un clip que no quepa en Discord se sube a Catbox con un enlace público. Se apaga en Ajustes, Compartir.

## Requisitos

| Requisito | Para qué | Cómo |
|---|---|---|
| Windows 10/11 | Captura DXGI/GDI, WASAPI, portapapeles | — |
| WebView2 | Interfaz | Viene con Windows 11 |
| **FFmpeg completo** (ffmpeg.exe + ffprobe.exe, con libx264), probado con 9.1 | Captura, compresión, miniaturas | `winget install Gyan.FFmpeg` (se detecta solo, sin reiniciar el PC), ffmpeg.exe junto al ejecutable, o una ruta en Ajustes › Sistema |
| Rust 1.77+ | Compilar | https://rustup.rs |
| Node 18+ (opcional) | Solo para `npm run build` (instalador) | — |

FFmpeg **no** viene incluido. Si falta, la app lo indica en Inicio y en Ajustes, y desactiva la grabación hasta que lo encuentre.

## Compilar

```powershell
cd src-tauri
cargo run
```

Crear el instalador (NSIS):

```powershell
npm install
npm run build
```

> **Toolchain GNU y rutas con espacios.** Con `x86_64-pc-windows-gnu`, `windres` falla si la carpeta de compilación tiene espacios (por ejemplo, `app clip`). Saca la carpeta `target` a otra ruta:
> ```powershell
> $env:CARGO_TARGET_DIR = "C:\dev\clipthat-target"
> ```
> Con el toolchain MSVC no hace falta.

Tests de la lógica (tamaño, audio, editor, detección de juegos, límite de espacio, rutas y enlaces). El del editor usa FFmpeg de verdad:

```powershell
cd src-tauri
cargo test
```

## Estructura

```
ui/index.html, app.js     Interfaz (Inicio, Biblioteca, Ajustes)
ui/editor.js              Editor de clips
ui/overlay.*              Aviso que aparece sobre el juego
src-tauri/src/
  main.rs                 Arranque y comandos que usa la interfaz
  core.rs                 Estado, guardado, teclas rápidas, juegos, vigilancia y bandeja
  settings.rs             Ajustes persistentes (%APPDATA%\com.clipforge.desktop\settings.json); la carpeta conserva el nombre antiguo para no perder ajustes
  ffmpeg.rs               Localiza FFmpeg y prueba qué codificadores funcionan de verdad
  games.rs                Reconoce el juego en primer plano
  capture/sources.rs      Monitores (DXGI), ventanas (Win32), modo «Juego», vista previa y capturas de pantalla
  capture/audio.rs        Audio del sistema (bucle WASAPI) + micrófono, mezclados en Rust
  capture/apps.rs         Audio de aplicaciones concretas (process loopback)
  capture/recorder.rs     Búfer circular: segmentos TS de 2 s, poda y grabación manual
  encode.rs               Une, recorta, comprime y ajusta a un tamaño objetivo
  edit.rs                 Recorte, cámara lenta, zoom, vertical, volumen por pista, montaje y fotogramas
  library.rs              Lista, miniaturas, favoritos, juego, marcas, límite de espacio, papelera
  notify.rs, startup.rs   Aviso con sonido; inicio con Windows
  upload.rs               Portapapeles, proveedor de subida y canales de Discord (webhooks)
```

## Cómo funciona

- **Búfer de repetición.** Un proceso FFmpeg captura sin parar y escribe segmentos de 2 s en `%LOCALAPPDATA%\com.clipforge.desktop\buffer`. Solo se conservan los que cubren la duración elegida. Al pulsar la tecla rápida (por defecto `Alt+F9`), se copian los segmentos y se unen, se recorta lo que sobra y se comprime en la carpeta de clips (por defecto `Vídeos\ClipThat`).
- **Grabación manual.** Usa el mismo motor: marca el segmento inicial y no lo borra hasta que pulsas «Detener y guardar».
- **Captura de vídeo.**
  - *Pantalla:* `ddagrab` (Desktop Duplication, por GPU) si tu FFmpeg lo incluye. Si no, `gdigrab`.
  - *Ventana:* `gdigrab` por título.
  - *Juego:* detecta en qué monitor está la ventana del juego y graba ese monitor por GPU.
- **Audio.** El sonido del sistema se captura en bucle de WASAPI y el micrófono por WASAPI, con `cpal`. Ambos se remuestrean a 48 kHz, se mezclan con su volumen y silencio, que cambian en vivo sin reiniciar, y se envían a FFmpeg por stdin. Si una fuente deja de sonar, se rellena con silencio para no perder la sincronía.
- **Codificación.** El búfer usa NVENC, AMF o Quick Sync si funcionan en tu equipo. Si no, usa x264 `veryfast`. Al guardar se recomprime con x264, x265 o VP9 según el formato y la calidad.
- **Tamaño objetivo.** Si pones un tamaño máximo, se calcula el bitrate necesario. Si los bits por píxel quedan demasiado bajos, se baja primero la resolución y luego los FPS (1080p → 720p → 720p30 → 480p30…), y el aviso explica qué se cambió. Si el resultado aún se pasa, se recodifica una vez más con menos bitrate.
- **Perfiles.**
  - *Mejor calidad:* nativa, 60 FPS, CRF 18.
  - *Equilibrado:* 1080p60, CRF 23.
  - *Más pequeño para Discord:* 720p30 con tamaño máximo igual a tu límite de Discord.

## Funciones

- **Juegos.** Al abrir un juego de Steam, Epic, Riot, Xbox, GOG, EA o Ubisoft, o Roblox o Minecraft, la grabación se enciende sola en su pantalla, y se apaga al cerrarlo. Otros juegos se añaden a mano. Cada uno puede tener su duración, calidad y volúmenes.
- **Teclas rápidas.** `Alt+F9` guarda el clip, `Alt+F10` graba o para, `Alt+F8` marca una jugada, `Alt+F7` hace una captura y `Alt+F11` silencia el micrófono. Se cambian en Ajustes, donde también se pueden asignar teclas para guardar 15 s, 30 s o 2 min.
- **Seguir grabando.** Tras pulsar la tecla se pueden añadir de 5 a 30 s más al clip.
- **Audio.** Cada clip lleva tres pistas: mezcla, juego y micrófono. Se puede elegir qué aplicaciones suenan (todas, solo unas o todas menos unas).
- **Editor.** Recorte, cámara lenta, zoom, vertical 9:16, volumen de juego y micrófono, y guardar un fotograma. Siempre crea un clip nuevo.
- **Biblioteca.** Búsqueda, filtro por juego, favoritos, capturas y montaje de varios clips con transiciones. El juego, los favoritos y las marcas se guardan en `clips.json`, junto a los ajustes.
- **Límite de espacio.** Al superarlo, los clips más antiguos hechos por ClipThat van a la papelera. No se tocan los favoritos, las capturas ni otros vídeos de la carpeta.
- **Bandeja.** Cerrar la ventana la esconde junto al reloj. «Salir» está en el menú del icono, y no deja cerrar a mitad de una grabación o de un guardado.
- **Canales de Discord.** Con la URL de un webhook, un botón envía el clip al canal. La URL se guarda en el Administrador de credenciales de Windows.

## Compartir en Discord y subidas

- Si el clip cabe en tu límite de Discord (configurable: 10 MB gratis, 50 MB Nitro Basic, 500 MB Nitro), «Copiar archivo y abrir Discord» copia el archivo al portapapeles como lo haría el Explorador y abre la app de Discord. Solo tienes que pulsar Ctrl+V en el chat.
- Si no cabe, puedes comprimir una copia que quepa, copiar el archivo o la ruta para compartirlo por otro medio, o subirlo a tu proveedor.
- **Compartir automático (activado por defecto).** Al guardar un clip, si cabe en Discord se copia al portapapeles. Si no cabe, se sube al proveedor y se copia el enlace. Se desactiva en Ajustes › Compartir.
- **Proveedor de subida.** Por defecto se usa [Catbox](https://catbox.moe): gratis, sin cuenta, hasta 200 MB y enlaces permanentes. Además, Discord reproduce sus vídeos en el chat. Hay un botón para cambiar a **Litterbox**, del mismo autor: borra los archivos a las 72 h y admite hasta 1 GB.
  - **Lo que se sube a estos servicios es público para quien tenga el enlace.**
  - Catbox no ofrece borrado anónimo de archivos.
- **Proveedor propio.** También sirve cualquier servicio con subidas HTTP `multipart` que responda con el enlace. Se configuran estos datos:
  - Dirección (solo `https://`, o `http://localhost`).
  - Campo del archivo.
  - Campos extra (p. ej. `reqtype=fileupload`).
  - Cabecera de autenticación.
  - Ruta del enlace en el JSON de respuesta (p. ej. `data.url`).

  El token se guarda en el Administrador de credenciales de Windows, no en el JSON, y solo se envía si hay una cabecera configurada. Solo se muestra un enlace si el proveedor lo devolvió.

## Limitaciones conocidas

- **Requiere FFmpeg externo.** Sin él no hay captura, vista previa, miniaturas ni compresión.
- **Captura de juego con hook (estilo OBS Game Capture): no implementada.** El modo «Juego» graba el monitor donde está el juego. Funciona con juegos en ventana sin bordes y en pantalla completa, pero también graba lo que se superponga.
- **Captura de ventana (GDI):** muchos juegos con DirectX/Vulkan se ven en negro. La ventana no puede estar minimizada, y si cambia de tamaño o de título durante la grabación, la captura se detiene. En esos casos usa «Juego» o «Pantalla».
- **`ddagrab` solo ve las pantallas conectadas a la GPU principal (adaptador 0).** Las demás usan GDI automáticamente, y la etiqueta del origen indica «(GDI)».
- **Escalado de Windows distinto de 100 %:** en modo GDI de pantalla, los desplazamientos pueden no coincidir en monitores secundarios.
- **Sincronía audio/vídeo:** puede haber un desfase inicial de unos 100–200 ms entre la llegada del audio y la del primer fotograma.
- **Grabación manual:** puede incluir hasta 2 s anteriores al clic (granularidad de segmento).
- **Sin control del archivo:** al guardar con el búfer activo, el último segmento se lee mientras se escribe. Si sale truncado, el clip termina un poco antes.
- **Compresión final por CPU:** clips largos a 1080p60 pueden tardar decenas de segundos. Se muestra el progreso.
- **Reproducción interna:** H.265 depende de la extensión HEVC de Windows. Si no se puede reproducir, usa «Abrir en el reproductor».
- **Aviso en pantalla:** Windows no permite ponerlo encima de un juego en pantalla completa exclusiva. Ahí solo se oye el sonido.
- **Elegir qué aplicaciones suenan** necesita Windows 10 2004 o posterior. Una aplicación que empieza a sonar tarda hasta 2 s en entrar en la lista.
- **Detección de juegos:** se basa en la carpeta de instalación y en la ventana que está en primer plano. Si un juego no se reconoce, añádelo en Ajustes, Juegos.
- **Si el juego cambia de resolución,** la captura puede caerse. ClipThat la vuelve a encender sola (hasta cinco intentos), pero se pierde lo que hubiera en el búfer.
- **Clips antiguos o importados con una sola pista:** en el editor solo se puede cambiar el volumen total.
- **Webhooks de Discord:** el límite de tamaño lo pone el servidor (10 MB sin mejoras), aunque tu cuenta tenga Nitro.
- **Inicio con Windows:** guarda la ruta del ejecutable actual. Si lo mueves, abre ClipThat una vez para actualizarla.
- **Toolchain GNU:** el enlazador avisa de «multiple non-default manifests». La app funciona, pero el instalador de producción conviene compilarlo con MSVC.

## Licencia

[MIT](LICENSE).
