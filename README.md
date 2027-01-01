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

### Descarga por partes

Para lo que viene partido en varios archivos de **Mega** (o de otra web con enlaces directos).

1. Di cuántas partes son y pega el enlace de cada una. Con todos los enlaces copiados, o con
   el de la carpeta de Mega, basta pegar una vez: se reparten solos.
2. Debajo de cada enlace sale el archivo detectado y su tamaño. Si por los nombres se ve que
   falta una parte o hay una repetida, lo dice antes de descargar nada.
3. Las partes que ya tengas en el PC se añaden con **Elegir las que ya tengo en el PC**: basta con
   elegir una y encuentra las demás de su carpeta. Solo se leen: no se mueven ni se borran.
4. **Descargar y juntar**, o **Juntar** si ya están todas en el PC. Si el comprimido tiene contraseña, ponla ahí o cuando la pida.

Cuando están todas y el análisis de cada una ha terminado, las junta y analiza el resultado:

| Partes | Qué hace |
| --- | --- |
| `.part1.rar`, `.part2.rar`… · `.rar`, `.r00`, `.r01`… | Descomprime (con o sin contraseña) |
| `.7z.001`, `.zip.001`, `.rar.001`… | Las une y descomprime |
| `.iso.001`, `.bin.001`… | Las pega en un solo archivo |
| Varios `.rar`, `.zip` o `.7z` enteros | Descomprime todos en la misma carpeta |
| `.z01`, `.z02`… y `.zip` | Solo las descarga: se abren con 7-Zip o WinRAR |

Trabaja en una carpeta aparte, *«Nombre (juntando)»*, que solo pasa a su sitio si todo salió
bien y las sumas de comprobación cuadran. No pisa nada que ya exista, no escribe fuera de su
carpeta, no ejecuta nada y no toca las partes: se borran solo con **Borrar las partes**, y las
que ya eran tuyas, nunca. Si una
llegó mal, se puede descargar otra vez sin repetir las demás. Con una parte en rojo no se junta.

Hace falta cerca del doble de sitio: las partes y lo que sale de ellas. Mega limita cuánto se
puede descargar gratis; al llegar al tope, Ráfaga dice la hora y sigue sola donde iba.

Un enlace suelto de Mega también vale en la pestaña *Descargas*.

### Enviar a un amigo

La pestaña **Enviar** pasa un archivo cualquiera de tu PC al de un amigo, directo y sin
subirlo a ninguna web, sin límite de tamaño. Los dos necesitáis la **1.2.0 o posterior**.

1. **Añadir amigo → Crear invitación** y pásale el código. Sirve una vez y caduca en 24 h.
   Él lo pega en *Tengo un código*. Desde entonces os veis como contactos.
2. **Elegir archivo**, el amigo y **Enviar**. Al otro le aparece «*Dani* quiere enviarte
   *archivo.zip* (3,2 GB)» con *Aceptar* y *Rechazar*. Hasta que acepta no se crea nada en su disco.
3. El archivo llega byte a byte, verificado con SHA-256, y entra en la lista de descargas:
   se analiza igual que cualquier otra. Venir de un amigo no da el verde.

Si se corta la red o se cierra una de las dos apps, continúa donde iba cuando vuelvan a
estar las dos. Si el original cambia durante el envío, se para y se avisa a los dos lados.
Con el amigo desconectado, el envío queda *Esperando a que se conecte* mientras Ráfaga
siga abierta (también en la bandeja). A los desconocidos se les corta la conexión sin más;
un contacto se quita cuando quieras.

Viaja cifrado de extremo a extremo con [iroh](https://iroh.computer) (QUIC) sobre un
protocolo propio (`rafaga/enviar/1`). Se encuentran con los servidores públicos de n0, que
solo ven claves públicas y direcciones; si la red impide la conexión directa, los datos
pasan cifrados por un intermediario, más despacio, y la ventana lo dice. La clave privada
vive en el Administrador de credenciales. Las carpetas no se envían (comprímelas antes).

### Actualizaciones

El texto de abajo a la derecha es la versión instalada. Ráfaga busca versiones nuevas al
abrir y cada 6 horas (se puede desactivar), y también con **Ajustes → Buscar actualizaciones**.
Si hay una, aparece una franja amarilla abajo con la versión y un enlace a su página.
Solo lee las *releases* de GitHub; no descarga ni instala nada por su cuenta.

Funciona con el repositorio público sin hacer nada. Si es **privado**, GitHub lo oculta
a quien no tiene permiso: crea un token de solo lectura (fine-grained, solo ese repositorio,
permiso *Contents: read*) y pégalo en *Ajustes → Actualizaciones*. Se guarda en el
Administrador de credenciales y solo se envía a `api.github.com`.

### Extensión

1. Abre `chrome://extensions` (o `edge://extensions`) y activa *Modo de desarrollador*.
2. *Cargar descomprimida* → `%LOCALAPPDATA%\Ráfaga\extension` (pega la ruta en la barra
   del explorador). Con `instalar.ps1`, la carpeta es `C:\AppsClaude\Extensiones\Rafaga`.

Sirve para Helium, Chrome, Edge, Brave, Vivaldi, Opera y Chromium. Para que una
descarga concreta se quede en el navegador: *Saltar la próxima descarga* en la
extensión, o clic derecho en el enlace → *Descargar con el navegador, sin Ráfaga*.

Si otro gestor (IDM, por ejemplo) intercepta descargas en el mismo navegador,
desactiva su extensión o la de Ráfaga: las dos compiten por la misma descarga.

#### Actualizar la extensión

La aplicación lleva dentro la extensión de su misma versión. Cada 5 minutos (y al abrir)
lee, en las preferencias de Chrome, Edge, Brave, Helium, Vivaldi, Opera y demás, la carpeta
donde cada navegador tiene cargada la extensión y compara su versión con la que lleva. Si la
del navegador es más antigua, aparece una franja amarilla con **Actualizar extensión**: copia
los archivos nuevos en esa carpeta (solo en la que anota el navegador, nunca en otra) y la
extensión se recarga sola en menos de un minuto. Si la tuya es anterior a la 1.2.1, esa
primera vez hay que pulsar *Recargar* en la página de extensiones del navegador, porque la
versión antigua aún no sabe recargarse.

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
| `crates/parts` | Descarga por partes: ordena el conjunto, lo descarga con el motor y lo junta. Sin interfaz. |
| `crates/scanner` | Defender, VirusTotal, tipo real, comprimidos, firma, YARA, marca de Internet y cuarentena. |
| `crates/app` | Ventana, bandeja y puente entre ambos. La interfaz está en `ui/`. |
| `crates/share` | Enviar: contactos, invitaciones y protocolo de transferencia sobre iroh. Sin interfaz. |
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
- **Mega se descifra al vuelo.** Los archivos van cifrados y la clave está en el enlace, detrás
  de `#`: no se manda a Mega. Al acabar se comprueba la suma que trae la propia clave.
- **El orden de las partes sale del nombre**, no de cómo se pegaron los enlaces.
- **Verde exige un antivirus.** Sin Defender ni VirusTotal, lo máximo es amarillo.

### Datos y privacidad

- Ajustes, lista y cuarentena: `%LOCALAPPDATA%\Rafaga`.
- Clave de VirusTotal, clave privada de Enviar y token de GitHub (opcional): Administrador de credenciales de Windows.
- Contactos y envíos: `enviar.json`, en la misma carpeta.
- Conjuntos de partes: `partes.json`, en la misma carpeta. La contraseña del comprimido va
  cifrada con DPAPI y se olvida al acabar.
- Cookies de descargas sin terminar: cifradas con DPAPI para tu usuario. Solo se
  mandan al sitio de origen.
- Reglas YARA: carpeta `rules`, junto al ejecutable.
- Registro: con la variable `RAFAGA_LOG=info`. No incluye cookies, claves ni enlaces.

## Límites conocidos

- Los ejecutables no están firmados: SmartScreen puede avisar la primera vez.
- No descarga vídeo en *streaming* (HLS/DASH) ni torrents.
- Los enlaces que caducan no se pueden reanudar pasado su plazo.
- Las ventanas de incógnito no se interceptan.
- El contenido de comprimidos con contraseña no se puede revisar. Al juntar partes sí se
  analiza lo que sale de ellas.
- Mega: solo enlaces públicos, sin iniciar sesión; no se salta su cuota gratuita. Descarga por
  partes no junta los ZIP repartidos en `.z01`.
- Enviar: solo archivos (no carpetas), a un destinatario cada vez; sin chat ni móvil. Para
  que continúe tras un corte, el emisor tiene que seguir con Ráfaga abierta.
