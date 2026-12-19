# Ráfaga

Gestor de descargas para Windows: rápido, sin anuncios ni telemetría, y con un
análisis de seguridad de cada archivo. Hecho en Rust, con ventana Tauri 2 y Svelte.

## Instalar

Descarga `Rafaga-<versión>-instalador.exe` de *Releases* y ábrelo. Se instala solo
para tu usuario, sin administrador, y conecta los navegadores. No está firmado, así
que SmartScreen puede avisar. Después carga la extensión, como se explica abajo.

Al actualizar se sustituye `rules\rafaga.yar`: guarda tus reglas en otro archivo `.yar`.

## Uso

- **Descargar:** pega uno o varios enlaces con Ctrl+V y pulsa *Descargar*. El botón
  de la carpeta cambia el destino solo para esa descarga.
- **La barra** es el archivo entero: cada tira se llena cuando llega su trozo.
- **Color** solo tiene el veredicto: verde, amarillo (dudas) o rojo (peligro). Púlsalo
  para ver qué dijo cada comprobación. Un archivo rojo no se puede abrir desde
  Ráfaga; se puede mover a cuarentena. Nada se borra solo.
- **Al cerrar la ventana** sigue en la bandeja. Se cierra del todo con *Salir*.

> Un resultado verde no garantiza que el archivo sea seguro.

### Extensión

1. Abre `chrome://extensions` (o `edge://extensions`) y activa *Modo de desarrollador*.
2. *Cargar descomprimida* → `%LOCALAPPDATA%\Ráfaga\extension` (pega la ruta en la barra
   del explorador). Con `instalar.ps1`, la carpeta es `C:\AppsClaude\Extensiones\Rafaga`.

Sirve para Helium, Chrome, Edge, Brave, Vivaldi, Opera y Chromium. Para que una
descarga concreta se quede en el navegador: *Saltar la próxima descarga* en la
extensión, o clic derecho en el enlace → *Descargar con el navegador, sin Ráfaga*.

Si otro gestor (IDM, por ejemplo) intercepta descargas en el mismo navegador,
desactiva su extensión o la de Ráfaga: las dos compiten por la misma descarga.

### VirusTotal

Es opcional. Crea una cuenta gratuita en virustotal.com, copia tu clave de API y
pégala en *Ajustes → Seguridad*. Solo se envía la huella SHA-256. El archivo se
sube únicamente si lo confirmas, porque deja de ser privado.

## Compilar

Hace falta Rust, Node 20 o posterior y las Build Tools de Visual Studio.

```powershell
.\scripts\instalar.ps1 -Compilar   # compila, instala y conecta los navegadores
.\scripts\instalar.ps1 -Quitar     # deshace el registro y el acceso directo
.\scripts\publicar.ps1             # genera el instalador y la extensión en dist\
```

Desarrollo y comprobaciones:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test scripts/extension.test.mjs
cargo test -p rafaga-scanner --test eicar -- --ignored   # Defender avisará: es el archivo de prueba EICAR
cargo run --release -p rafaga-core --example banco       # benchmark
cargo run --release -p rafaga-core --example escenarios  # situaciones reales simuladas
```

## Arquitectura

| Parte | Qué hace |
| --- | --- |
| `crates/core` | Motor: trozos, reanudación, cola, límites y hash. No sabe nada de la interfaz. |
| `crates/scanner` | Defender, VirusTotal, tipo real, comprimidos, firma, YARA, marca de Internet y cuarentena. |
| `crates/app` | Ventana, bandeja y puente entre ambos. La interfaz está en `ui/`. |
| `crates/native-host` | Programa mínimo que lanza el navegador. Valida y pasa los mensajes a la app. |
| `extension` | Extensión Manifest V3. |

```
navegador → extensión → rafaga-host.exe → canal con nombre → Ráfaga → core → scanner
```

### Decisiones

- **Solo HTTP/1.1.** HTTP/2 mete todas las peticiones en una conexión, y el servidor
  que limita por conexión las limitaría juntas.
- **Conexiones automáticas.** Empieza con 8 y abre hasta 32 mientras acelere; si no
  mejora, vuelve atrás. Si el servidor rechaza conexiones, se usan menos.
- **Trozos a medida.** Cada conexión recibe unos dos segundos de trabajo según lo
  rápida que sea. Al final, las libres parten el trozo más atrasado, y si una se queda
  parada se vuelve a pedir lo suyo.
- **Reanudar es seguro.** Se exige el mismo ETag o Last-Modified. Si cambió, se avisa
  y se empieza de cero.
- **Ninguna descarga se pierde.** El navegador no cancela la suya hasta que Ráfaga
  comprueba que obtiene el mismo archivo. Las que nacen de un formulario (POST) o no
  coinciden se quedan en el navegador.
- **Verde exige un antivirus.** Sin Defender ni VirusTotal, lo máximo es amarillo.

### Datos y privacidad

- Ajustes, lista y cuarentena: `%LOCALAPPDATA%\Rafaga`.
- Clave de VirusTotal: Administrador de credenciales de Windows.
- Cookies de descargas sin terminar: cifradas con DPAPI para tu usuario. Solo se
  mandan al sitio de origen.
- Reglas YARA: carpeta `rules`, junto al ejecutable.
- Registro: con la variable `RAFAGA_LOG=info`. No incluye cookies, claves ni enlaces.

## Límites conocidos

- Los ejecutables no están firmados: SmartScreen puede avisar la primera vez.
- No descarga vídeo en *streaming* (HLS/DASH) ni torrents.
- Los enlaces que caducan no se pueden reanudar pasado su plazo.
- Las ventanas de incógnito no se interceptan.
- El contenido de comprimidos con contraseña no se puede revisar.
