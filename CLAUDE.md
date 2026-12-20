# Ráfaga

Gestor de descargas para Windows de Dani: motor en Rust, ventana Tauri 2 + Svelte 5 y
extensión Chromium. El uso, la arquitectura y las decisiones están en `README.md`.

- Instalada en `C:\AppsClaude\Apps\Rafaga`; la extensión, en `C:\AppsClaude\Extensiones\Rafaga`.
- GitHub: `IJustDaniii/rafaga` (privado). Subir o publicar, solo si Dani lo pide.
- Su navegador es Helium. Responde en español claro; textos y comentarios, en español.

## Estado (20-12-2026)

- 1.2.0: sección «Enviar» (`crates/share`, diseño en `docs/enviar.md`) y búsqueda de
  actualizaciones (`crates/app/src/update.rs`). Publicada en GitHub como release v1.2.0.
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
- `tauri build` modifica `crates/app/Cargo.toml`: deshazlo antes del commit.
- `target/` pasa de 10 GB: `cargo clean` al acabar.

## Cuidado

- **No cierres la Ráfaga de Dani** sin su permiso: puede estar descargando. Mira antes
  `Get-Process Rafaga | select Id, Path` y cierra solo lo que hayas abierto tú.
- Desde las herramientas de Claude, los cambios en HKCU y en `%LOCALAPPDATA%` van a una copia
  privada. Para instalar de verdad, ejecuta el script en la terminal de Dani.
- La prueba EICAR (`--ignored`) hace saltar un aviso de Defender: avisa a Dani antes.

## Reglas del proyecto

- Sin `unwrap()`/`expect()` en producción; errores con `thiserror`; un commit por cambio importante.
- Nunca ejecutar lo descargado ni borrar archivos del usuario por cuenta propia.
- Claves en el Administrador de credenciales. En los registros, ni cookies, ni claves, ni enlaces.
- Todo lo que llega de fuera (navegador, red, otra persona) se valida.
- Diseño mínimo y monocromo: el color se reserva para el veredicto. Reutiliza `app.css`.
- El aviso «Un resultado verde no garantiza que el archivo sea seguro» siempre está visible.
