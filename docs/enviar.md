# Sección «Enviar»

Pasar un archivo cualquiera del PC de Dani al de un amigo, directamente y sin subirlo a
ninguna web. No tiene que haberse descargado con Ráfaga: suelen ser archivos que Dani ha
modificado y deben llegar tal cual, byte a byte.

## Lo que pidió Dani

- Una sección nueva, **Enviar**: elegir el archivo, elegir a quién y pulsar Enviar.
- Sin límite de tamaño.
- Al otro le aparece «**Dani** quiere enviarte **archivo.zip** (3,2 GB)», con Aceptar y Rechazar.
- Si acepta, se descarga desde el PC de Dani y lo tiene con sus cambios.

## Cómo se elige a quién: contactos

Cada Ráfaga tiene una identidad propia (la clave de `iroh`) y un nombre que pone el usuario.
Hay que conocerse una sola vez:

1. Dani pulsa **Añadir amigo** y copia un código de invitación. Sirve una vez y caduca en 24 h.
2. El amigo lo pega en su Ráfaga. Los dos se guardan como contactos.
3. Desde entonces, Dani elige el nombre y envía.

Solo un contacto puede ofrecer archivos. A los desconocidos se les corta la conexión sin
mostrar nada. Un contacto se puede quitar en cualquier momento.

## Cómo viaja

- `iroh` 1.x (1.7.0 el 20-12-2026): QUIC cifrado de extremo a extremo entre los dos PC, sin
  abrir puertos. Consulta su documentación actual: no te fíes de la memoria para la API.
- Los PC se encuentran con los servidores públicos de n0. Si la red impide la conexión directa,
  los datos pasan cifrados por un intermediario, más despacio; la interfaz debe decirlo.
- Protocolo propio y versionado (ALPN `rafaga/enviar/1`), **sin** `iroh-blobs`: aún no es 1.0
  y su almacén podría duplicar en disco archivos enormes. Se lee el original por tramos.
- Mensajes: invitación, oferta (id, nombre, tamaño), respuesta, petición de tramo, datos,
  cancelación y fin con SHA-256. Tamaño máximo en todos los mensajes de control.
- Reutiliza de `core` lo que encaje: `.part` con estado para reanudar, `RangeSet`, el escritor
  con SHA-256 y el límite de velocidad. Antes de mezclarlo, valora un crate `crates/share`.

## Comportamiento

- El que recibe no crea nada en disco hasta aceptar. Comprueba el espacio libre antes.
- El nombre que llega es texto ajeno: pasa por `sanitize_file_name`, nunca es una ruta y
  nunca sobrescribe otro archivo.
- Al terminar se compara el SHA-256, se pone la marca de Internet y se analiza como cualquier
  descarga. Venir de un amigo no da el verde. Aparece en la lista normal.
- Si se corta la red o se cierra una app, continúa donde iba al volver a estar los dos.
- Si el original cambia durante el envío (tamaño o fecha), se para y se avisa en ambos lados.
- Con el amigo desconectado, la oferta queda «Esperando a que se conecte» y se reintenta
  mientras Ráfaga siga abierta, también en la bandeja.
- Si la ventana está cerrada, una oferta la abre para que se vea.
- Quien envía ve: esperando respuesta, enviando (progreso y velocidad), enviado, rechazado.
- Límites contra abusos: una oferta pendiente por contacto y archivo, y un máximo razonable en total.
- La clave privada se guarda en el Administrador de credenciales; los contactos, en los datos.
- `iroh` solo arranca cuando hay contactos o se crea una invitación.

## Fuera de esta versión

Carpetas (se envían comprimidas), varios destinatarios a la vez, chat y móvil.

## Hecho cuando

- [x] Pruebas automáticas sin red externa (`crates/share/tests/enviar.rs`): invitación,
      caducidad y reutilización, aceptar, rechazar, desconocido, corte y reanudación (también
      cerrando y reabriendo una app), original modificado, nombre malicioso, disco sin espacio
      y SHA-256 distinto, además de cancelar, duplicados y carpetas.
- [x] Dos copias aisladas en este PC (`scripts/pruebas/aislada.ps1 a|b`) completan el recorrido
      en la interfaz real, con los servidores públicos de n0: invitación, oferta, aceptar,
      archivo idéntico (SHA-256 comprobado a mano) y análisis normal. Capturas en claro, oscuro
      y estrecho revisadas.
- [x] Un archivo de 4 GB + 12 345 B llega idéntico (`cargo test -p rafaga-share --release --
      --ignored grande`). Pico de memoria del proceso de prueba: 35 MB. Lo creado se borró.
- [x] Velocidad medida: 362 MB/s en bucle local (4 GB), 400 MB en ~1,5 s entre las dos copias.
      Memoria en reposo (memoria privada del proceso principal): 1.1.0 ≈ 13,8 MB; 1.2.0 sin
      contactos ≈ 7 MB (iroh no arranca); 1.2.0 con un contacto ≈ 10 MB. No empeora.
- [x] README, versión 1.2.0 e instalador. El amigo también necesita la 1.2.0.
- [x] Dicho con claridad: dos copias en un PC no demuestran que funcione entre dos casas
      (NAT, cortafuegos, intermediario). Esa prueba la hacen Dani y su amigo.

## Añadido después

- El nombre que cada uno pone se manda en cada oferta, y los contactos lo actualizan.
- Búsqueda de versiones nuevas en las *releases* de GitHub (`crates/app/src/update.rs`),
  con franja amarilla, versión en el pie y botón en Ajustes. Con repositorio privado hace
  falta un token de solo lectura (Credential Manager o `RAFAGA_GITHUB_TOKEN`).
