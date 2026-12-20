import { load, wants } from "./settings.js";

const HOST = "com.rafaga.descargas";

/** Margen para saltarse la siguiente descarga desde la ventana de la extensión. */
const SKIP_FOR = 60_000;

/** Descargas que se están entregando ahora: no se recarga la extensión a mitad. */
let busy = 0;

const baseName = (path) => (path ?? "").split(/[\\/]/).pop();

async function send(message) {
  try {
    return (await chrome.runtime.sendNativeMessage(HOST, message)) ?? { ok: false };
  } catch (error) {
    return { ok: false, error: error.message };
  }
}

async function cookiesFor(url, storeId) {
  const cookies = await chrome.cookies.getAll(storeId ? { url, storeId } : { url });
  return cookies.map(({ name, value }) => `${name}=${value}`).join("; ");
}

async function request(url, referrer) {
  const message = { type: "download", url, userAgent: navigator.userAgent };
  if (/^https?:\/\//i.test(referrer ?? "")) message.referrer = referrer;
  const cookies = await cookiesFor(url);
  if (cookies) message.cookies = cookies;
  return message;
}

/** Consume el «saltar la próxima», si está puesto. */
async function skipsThisOne() {
  const { skipUntil = 0 } = await chrome.storage.session.get("skipUntil");
  if (Date.now() > skipUntil) return false;
  await chrome.storage.session.remove("skipUntil");
  await badge();
  return true;
}

async function badge(text = "", title = "Ráfaga") {
  await chrome.action.setBadgeText({ text });
  await chrome.action.setBadgeBackgroundColor({ color: "#66666b" });
  await chrome.action.setTitle({ title });
}

/**
 * Ofrece la descarga a Ráfaga y solo la cancela en el navegador cuando la
 * aplicación confirma que obtiene el mismo archivo. Si algo falla, sigue aquí
 * como si nada: nunca se pierde una descarga.
 */
async function handOver(item) {
  busy += 1;
  try {
    await handOverNow(item);
  } finally {
    busy -= 1;
  }
}

async function handOverNow(item) {
  // Las ventanas de incógnito no se mezclan con la aplicación.
  if (item.incognito || item.state !== "in_progress") return;
  const settings = await load();
  const url = item.finalUrl || item.url;
  const fileName = baseName(item.filename);
  const facts = { url, referrer: item.referrer, fileName, totalBytes: item.totalBytes };
  if (!wants(settings, facts) || (await skipsThisOne())) return;

  // Pausar ahorra tráfico, pero puede fallar si ya llegó todo: no importa,
  // porque la descarga no se completa hasta que se le confirma el nombre.
  const paused = await chrome.downloads.pause(item.id).then(
    () => true,
    () => false,
  );
  const message = await request(url, item.referrer);
  if (fileName) message.fileName = fileName;
  if (item.totalBytes > 0) message.totalBytes = item.totalBytes;
  if (item.mime) message.mime = item.mime;
  const reply = await send(message);
  if (reply.ok) {
    await chrome.downloads.cancel(item.id).catch(() => {});
    await chrome.downloads.erase({ id: item.id }).catch(() => {});
    await badge();
    return;
  }
  if (paused) await chrome.downloads.resume(item.id).catch(() => {});
  await badge("!", `Sigue en el navegador: ${reply.error ?? "Ráfaga no respondió"}`);
}

chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
  if (item.byExtensionId === chrome.runtime.id) return false;
  handOver(item)
    .catch((error) => console.error(error))
    // Siempre se responde, o la descarga se quedaría esperando. El nombre no se toca.
    .finally(() => suggest());
  return true;
});

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "rafaga",
      title: "Descargar con Ráfaga",
      contexts: ["link", "image", "video", "audio"],
    });
    chrome.contextMenus.create({
      id: "navegador",
      title: "Descargar con el navegador, sin Ráfaga",
      contexts: ["link"],
    });
  });
});

chrome.contextMenus.onClicked.addListener(async (info) => {
  const url = info.linkUrl ?? info.srcUrl;
  if (!/^https?:\/\//i.test(url ?? "")) return;
  if (info.menuItemId === "navegador") {
    // `byExtensionId` la distingue: no se intercepta.
    await chrome.downloads.download({ url });
    return;
  }
  const reply = await send(await request(url, info.frameUrl ?? info.pageUrl));
  if (reply.ok) await badge();
  else await badge("!", `No se pudo enviar: ${reply.error ?? "Ráfaga no respondió"}`);
});

chrome.runtime.onMessage.addListener((message, _sender, respond) => {
  if (message === "ping") {
    void send({ type: "ping" }).then(respond);
    return true;
  }
  if (message === "skip") {
    const skipUntil = Date.now() + SKIP_FOR;
    void chrome.storage.session
      .set({ skipUntil })
      .then(() => badge("1", "La próxima descarga se queda en el navegador"))
      .then(() => respond(true));
    return true;
  }
  return false;
});

/**
 * La aplicación sustituye los archivos de esta carpeta cuando hay una versión nueva.
 * El navegador no lo nota solo: se compara el manifiesto del disco con el cargado
 * y, si difieren, la extensión se recarga a sí misma.
 */
async function reloadIfUpdated() {
  if (busy > 0) return;
  try {
    const response = await fetch(chrome.runtime.getURL("manifest.json"), { cache: "no-store" });
    const onDisk = await response.json();
    if (onDisk.version !== chrome.runtime.getManifest().version) chrome.runtime.reload();
  } catch {
    // Sin lectura no hay nada que comparar: se prueba en el siguiente aviso.
  }
}

// Se crea en cada arranque del proceso; con el mismo nombre sustituye al anterior.
chrome.alarms.create("version", { periodInMinutes: 1 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === "version") void reloadIfUpdated();
});
