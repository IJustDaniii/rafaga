import { hostOf, load, parseList } from "./settings.js";

const $ = (id) => document.getElementById(id);
const status = $("status");

let settings = await load();

function paint() {
  $("enabled").checked = settings.enabled;
  $("minSize").value = settings.minSize;
  $("extensions").value = settings.extensions.join(", ");
  $("excludedDomains").value = settings.excludedDomains.join("\n");
  $("skip").disabled = !settings.enabled;
}

async function save(change) {
  settings = { ...settings, ...change };
  await chrome.storage.local.set(change);
  paint();
  await paintSite();
}

/** Botón para excluir la web de la pestaña actual, o volver a incluirla. */
async function paintSite() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const host = /^https?:/.test(tab?.url ?? "") ? hostOf(tab.url).replace(/^www\./, "") : "";
  const button = $("exclude");
  button.hidden = host === "";
  const excluded = settings.excludedDomains.includes(host);
  button.textContent = excluded ? `Volver a usar en ${host}` : `No usar en ${host}`;
  button.onclick = () =>
    save({
      excludedDomains: excluded
        ? settings.excludedDomains.filter((domain) => domain !== host)
        : [...settings.excludedDomains, host],
    });
}

$("enabled").onchange = (event) => save({ enabled: event.target.checked });
$("minSize").onchange = (event) => save({ minSize: Math.max(0, Number(event.target.value) || 0) });
$("extensions").onchange = (event) => save({ extensions: parseList(event.target.value) });
$("excludedDomains").onchange = (event) =>
  save({
    excludedDomains: parseList(event.target.value).map(
      (domain) => hostOf(domain) || hostOf(`https://${domain}`) || domain,
    ),
  });
$("skip").onclick = async () => {
  await chrome.runtime.sendMessage("skip");
  $("skip").textContent = "La próxima se queda en el navegador";
  $("skip").disabled = true;
};

paint();
await paintSite();

const reply = await chrome.runtime.sendMessage("ping");
status.textContent = reply?.ok
  ? "Conectada con la aplicación"
  : "Sin conexión. Abre Ráfaga, entra en Ajustes y pulsa Conectar";
status.classList.toggle("bad", !reply?.ok);
