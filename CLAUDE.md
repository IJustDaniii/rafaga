# Ráfaga

Gestor de descargas para Windows de Dani: motor en Rust, ventana Tauri 2 + Svelte 5 y
extensión Chromium. El uso, la arquitectura y las decisiones están en `README.md`.

- Instalada en `C:\AppsClaude\Apps\Rafaga`; la extensión, en `C:\AppsClaude\Extensiones\Rafaga`.
- GitHub: `IJustDaniii/rafaga` (público). Subir o publicar, solo si Dani lo pide.
- Su navegador es Helium. Responde en español claro; textos y comentarios, en español.

## Estado (01-01-2027)

- 1.4.0: juntar partes que ya están en el PC (`crates/parts/src/local.rs`). Son del usuario: solo se
  leen (`keep` en `join.rs`). Se analiza el resultado, no cada parte.
- 1.3.0: pestaña «Descarga por partes» (`crates/parts`, `crates/app/src/partes.rs`, `Parts.svelte`
  y `PartCard.svelte`) y enlaces de Mega en el motor (`crates/core/src/mega.rs`). Hecha y probada
  en Linux con Wine y un Mega simulado. **Falta probar con enlaces reales de Mega**,
  además de la comprobación que hace GitHub con unas partes de muestra (sin Mega).
- 1.2.1: actualizador de la extensión (`crates/app/src/extension.rs`). La app lleva dentro la
  extensión (`include_bytes!`), lee en las preferencias de los navegadores dónde la tienen cargada,
  avisa en amarillo y la sustituye con un botón; `extension/background.js` se recarga sola
  (alarma de 1 min que compara el manifiesto del disco con el cargado). Al añadir o quitar un
  archivo de `extension/`, actualiza `FILES` (una prueba lo vigila) y sube la versión del manifiesto.
- 1.2.0: sección «Enviar» (`crates/share`, diseño en `docs/enviar.md`) y búsqueda de
  actualizaciones (`crates/app/src/update.rs`). Release v1.2.0.
- Idea pendiente, sin encargar: si un servidor rechaza conexiones, volver a probar de una
  en una en vez de rendirse (`refused` en `crates/core/src/engine.rs`).
- Falta la prueba real entre dos casas (NAT, intermediario): la hacen Dani y su amigo.

## Comprobar

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test scripts/extension.test.mjs
cargo run --release -p rafaga-core --example escenarios   # velocidad en casos simulados
```

Las carreras entre conexiones solo fallan a veces: repite las pruebas del motor unas 10 veces.

- `scripts/pruebas/aislada.ps1 a -Puerto 9341` abre una copia de prueba (usa `b`, `c`… para
  más copias: cada una con datos, clave de Enviar y canal propios) y `scripts/pruebas/cdp.mjs`
  la maneja y hace capturas. Una orden de la app: `window.__TAURI_INTERNALS__.invoke('share_state')`.
- `cargo test -p rafaga-share --release -- --ignored grande` mueve un archivo de más de 4 GB.
- `scripts/publicar.ps1` crea el instalador en `dist/`; `scripts/instalar.ps1` instala en
  este PC. La versión está en `Cargo.toml` y en `crates/app/tauri.conf.json`.
- Publicar: sube la versión, escribe `docs/versiones/<versión>.md` y crea la etiqueta `v<versión>`
  (las sesiones en la nube no pueden: Dani la crea en la web con *Releases → Draft a new release*).
  `.github/workflows/publicar.yml` prueba en Windows, compila y crea la release. También prueba las
  ramas `claude/**`. `scripts/pruebas/partes.mjs` junta unas partes de muestra con la ventana real.
- `tauri build` modifica `crates/app/Cargo.toml`: deshazlo antes del commit.
- `target/` pasa de 10 GB: `cargo clean` al acabar.
- Juntar partes: `cargo test -p rafaga-parts`. Las muestras de `tests/datos` son RAR y 7z reales.

## Cuidado

- **No cierres la Ráfaga de Dani** sin su permiso: puede estar descargando. Mira antes
  `Get-Process Rafaga | select Id, Path` y cierra solo lo que hayas abierto tú.
- Desde las herramientas de Claude, los cambios en HKCU y en `%LOCALAPPDATA%` van a una copia
  privada. Para instalar de verdad, ejecuta el script en la terminal de Dani.
- Probar el autorrecargado de la extensión: Edge o Chrome con `--user-data-dir` temporal,
  `--disable-features=DisableLoadExtensionCommandLineSwitch --load-extension=<copia>` y CDP
  (`Extensions.loadUnpacked` no vale: el navegador la descarga al recargarse). Mata solo lo tuyo.
- La prueba EICAR (`--ignored`) hace saltar un aviso de Defender: avisa a Dani antes.

## Reglas del proyecto

- Sin `unwrap()`/`expect()` en producción; errores con `thiserror`; un commit por cambio importante.
- Nunca ejecutar lo descargado ni borrar archivos del usuario por cuenta propia.
- Claves en el Administrador de credenciales. En los registros, ni cookies, ni claves, ni enlaces.
- Todo lo que llega de fuera (navegador, red, otra persona) se valida.
- Diseño mínimo y monocromo: el color se reserva para el veredicto. Reutiliza `app.css`.
- El aviso «Un resultado verde no garantiza que el archivo sea seguro» siempre está visible.
