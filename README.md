# ClipThat

**English:** ClipThat is a free, open source Windows app that records your games in the background and saves the last moments when you press a key. No account, no watermark. The interface is available in English and Spanish. [Download the installer](https://github.com/damobeixon12/ClipThat/releases/latest), then press "Install FFmpeg" the first time you open it.

App de escritorio para Windows que graba en segundo plano y guarda los últimos momentos de una partida con una tecla rápida. En español e inglés. Está hecha con Rust (Tauri 2) y una interfaz web integrada en HTML, CSS y JS, sin bundler. Usa FFmpeg para capturar, codificar y comprimir.

## Descargar

1. Baja el instalador (`ClipThat_…_x64-setup.exe`) de [Releases](https://github.com/damobeixon12/ClipThat/releases/latest) y ábrelo. No pide permisos de administrador.
2. Abre ClipThat y pulsa **Instalar FFmpeg** si te lo pide.

El instalador no está firmado, así que Windows SmartScreen puede avisar la primera vez. Si lo prefieres, compílalo tú con los pasos de abajo.

**Qué sale a internet.** Al abrirse, ClipThat consulta en GitHub si hay una versión nueva (se apaga en Ajustes, Aplicación) y solo la instala si pulsas el botón. Ningún clip se sube solo: hay que pulsar el botón o activar «Compartir cada clip al guardarlo».

## Requisitos

| Requisito | Para qué | Cómo |
|---|---|---|
| Windows 10/11 | Captura DXGI/GDI, WASAPI, portapapeles | — |
| WebView2 | Interfaz | Viene con Windows 11 |
| **FFmpeg completo** (ffmpeg.exe + ffprobe.exe, con libx264), probado con 9.1. Desde la 8.1 puede grabar solo la ventana del juego | Captura, compresión, miniaturas | El botón «Instalar FFmpeg» (usa `winget install Gyan.FFmpeg`), ffmpeg.exe junto al ejecutable, o una ruta en Ajustes › Sistema |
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
npm run build -- --no-sign
```

Las actualizaciones automáticas van firmadas. Para publicar una versión hace falta la clave privada (no está en el repositorio): se indica en `TAURI_SIGNING_PRIVATE_KEY_PATH`, se compila sin `--no-sign` y se suben a la Release el instalador y un `latest.json` con su firma. Si haces tu propia versión, genera otra clave con `npx tauri signer generate` y cambia `pubkey` y `endpoints` en `tauri.conf.json`.

> **Toolchain GNU y rutas con espacios.** Con `x86_64-pc-windows-gnu`, `windres` falla si la carpeta de compilación tiene espacios (por ejemplo, `app clip`). Saca la carpeta `target` a otra ruta:
> ```powershell
> $env:CARGO_TARGET_DIR = "C:\dev\clipthat-target"
> ```
> Con el toolchain MSVC no hace falta.

Tests de la lógica (tamaño, audio, búfer, editor, detección de juegos, límite de espacio, rutas y enlaces). Los del editor y el guardado usan FFmpeg de verdad. GitHub los ejecuta con cada cambio:

```powershell
cd src-tauri
cargo test
```

## Estructura

```
ui/index.html, app.js     Interfaz (Inicio, Biblioteca, Ajustes)
ui/editor.js              Editor de clips
ui/i18n.js                Idioma de la interfaz: cada texto va escrito en español e inglés
ui/overlay.*              Aviso que aparece sobre el juego
src-tauri/src/
  main.rs                 Arranque y comandos que usa la interfaz
  core.rs                 Estado, guardado, teclas rápidas, juegos, vigilancia y bandeja
  settings.rs             Ajustes persistentes (%APPDATA%\com.clipforge.desktop\settings.json); la carpeta conserva el nombre antiguo para no perder ajustes
  store.rs                Guarda los JSON sin que un corte de luz los estropee
  i18n.rs                 Idioma de los mensajes del motor
  ffmpeg.rs               Localiza (o instala) FFmpeg y prueba qué codificadores funcionan de verdad
  games.rs                Reconoce el juego en primer plano
  capture/sources.rs      Monitores (DXGI), ventanas (Win32), modo «Juego», vista previa y capturas de pantalla
  capture/audio.rs        Audio del sistema (bucle WASAPI) + micrófono, mezclados en Rust
  capture/apps.rs         Audio de aplicaciones concretas (process loopback)
  capture/recorder.rs     Búfer circular: segmentos TS de 2 s, poda y grabación manual
  encode.rs               Une y guarda los segmentos; comprime y ajusta a un tamaño objetivo
  edit.rs                 Recorte, cámara lenta, zoom, vertical, volumen por pista, montaje y fotogramas
  library.rs              Lista, miniaturas, favoritos, juego, marcas, límite de espacio, papelera
  notify.rs, startup.rs   Aviso con sonido; inicio con Windows
  upload.rs               Portapapeles, proveedor de subida y canales de Discord (webhooks)
```

## Cómo funciona

- **Búfer de repetición.** Un proceso FFmpeg captura sin parar y escribe segmentos de 2 s en `%LOCALAPPDATA%\com.clipforge.desktop\buffer`. Solo se conservan los que cubren la duración elegida. Al pulsar la tecla rápida (por defecto `Alt+F9`), se unen los segmentos en la carpeta de clips (por defecto `Vídeos\ClipThat`). Con MP4 (H.264) y sin tamaño máximo no se recomprime nada: guardar tarda menos de un segundo. Como se corta por segmentos, el clip puede empezar hasta 4 s antes de lo pedido.
- **Grabación manual.** Usa el mismo motor: marca el segmento inicial y no lo borra hasta que pulsas «Detener y guardar».
- **Captura de vídeo.**
  - *Pantalla:* `ddagrab` (Desktop Duplication, por GPU) si tu FFmpeg lo incluye. Si no, `gdigrab`.
  - *Ventana y juego:* `gfxcapture` (Windows Graphics Capture, por GPU) graba solo esa ventana, aunque tenga otras encima. En Ajustes, Juegos, se puede volver a grabar toda la pantalla del juego.
  - Con un FFmpeg anterior a la 8.1, la ventana se graba con `gdigrab` y el juego, con toda su pantalla.
- **Si la captura se cae,** se levanta sola y el búfer se conserva. Al cambiar el juego de resolución se reinicia en unos 2 s; minimizado, se pausa.
- **Audio.** El sonido del sistema se captura en bucle de WASAPI y el micrófono por WASAPI, con `cpal`. Ambos se remuestrean a 48 kHz, se mezclan con su volumen y silencio, que cambian en vivo sin reiniciar, y se envían a FFmpeg por stdin. Si una fuente deja de sonar, se rellena con silencio para no perder la sincronía. Si desconectas los cascos o cambias el dispositivo predeterminado, se vuelve a abrir solo, y te avisa mientras falte.
- **Codificación.** El búfer usa NVENC, AMF o Quick Sync si funcionan en tu equipo. Si no, usa x264 `veryfast`. Si al guardar o editar hay que comprimir, usa la GPU para H.264 y H.265, y el procesador para VP9 y para ajustarse a un tamaño máximo. Va a prioridad baja para no quitarle rendimiento al juego.
- **Tamaño objetivo.** Si pones un tamaño máximo, se calcula el bitrate necesario. Si los bits por píxel quedan demasiado bajos, se baja primero la resolución y luego los FPS (1080p → 720p → 720p30 → 480p30…), y el aviso explica qué se cambió. Si el resultado aún se pasa, se recodifica una vez más con menos bitrate.
- **Perfiles.**
  - *Mejor calidad:* nativa, 60 FPS, poca compresión.
  - *Equilibrado:* 1080p60, compresión media.
  - *Más pequeño para Discord:* 720p30 con tamaño máximo igual a tu límite de Discord.

## Funciones

- **Juegos.** Al abrir un juego de Steam, Epic, Battle.net, Riot, Xbox, GOG, EA, Ubisoft, Rockstar y otras tiendas, o Roblox, Minecraft o cualquiera que la barra de juegos de Windows ya conozca, la grabación se enciende sola en su ventana, y se apaga al cerrarlo. Otros juegos se añaden a mano. Cada uno puede tener su duración, calidad y volúmenes.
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
- **Compartir cada clip al guardarlo (apagado por defecto).** Si el clip cabe en Discord, se copia al portapapeles. Si no cabe, se sube al proveedor sin preguntar y se copia el enlace. Se activa en Ajustes › Compartir. Quien venga de la 0.1.0 conserva lo que tuviera puesto.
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
- **Captura de juego con hook (estilo OBS Game Capture): no implementada.** Si un juego en pantalla completa exclusiva se ve en negro, apaga «Grabar solo la ventana del juego» en Ajustes, Juegos.
- **Ventanas quietas:** Windows solo da imagen de una ventana cuando cambia. Si lleva unos segundos sin moverse nada, ese final puede faltar en el clip. En un juego no suele pasar.
- **Ventanas con FFmpeg anterior a la 8.1 (GDI):** muchos juegos se ven en negro y la captura se detiene si la ventana cambia de tamaño o de título.
- **Cambio de resolución a mitad:** los clips que abarcan el cambio se recomprimen y llevan una sola pista de audio.
- **`ddagrab` solo ve las pantallas conectadas a la GPU principal (adaptador 0).** Las demás usan GDI automáticamente, y la etiqueta del origen indica «(GDI)».
- **Escalado de Windows distinto de 100 %:** en modo GDI de pantalla, los desplazamientos pueden no coincidir en monitores secundarios.
- **Sincronía audio/vídeo:** puede haber un desfase inicial de unos 100–200 ms entre la llegada del audio y la del primer fotograma.
- **Grabación manual:** puede incluir hasta 2 s anteriores al clic (granularidad de segmento).
- **Final del clip:** el último segmento se lee mientras se escribe, así que se descarta la última décima de segundo.
- **Con tamaño máximo o VP9** se comprime con el procesador: clips largos a 1080p60 pueden tardar decenas de segundos. Se muestra el progreso.
- **Reproducción interna:** H.265 depende de la extensión HEVC de Windows. Si no se puede reproducir, usa «Abrir en el reproductor».
- **Aviso en pantalla:** Windows no permite ponerlo encima de un juego en pantalla completa exclusiva. Ahí solo se oye el sonido.
- **Elegir qué aplicaciones suenan** necesita Windows 10 2004 o posterior. Una aplicación que empieza a sonar tarda hasta 2 s en entrar en la lista.
- **Detección de juegos:** se basa en la carpeta de instalación, en la lista de juegos de Windows y en la ventana que está en primer plano. Si un juego no se reconoce, añádelo en Ajustes, Juegos.
- **Clips antiguos o importados con una sola pista:** en el editor solo se puede cambiar el volumen total.
- **Webhooks de Discord:** el límite de tamaño lo pone el servidor (10 MB sin mejoras), aunque tu cuenta tenga Nitro.
- **Inicio con Windows:** guarda la ruta del ejecutable actual. Si lo mueves, abre ClipThat una vez para actualizarla.
- **Toolchain GNU:** el enlazador avisa de «multiple non-default manifests». La app funciona, pero el instalador de producción conviene compilarlo con MSVC.

## Licencia

[MIT](LICENSE).
