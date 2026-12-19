export const DEFAULTS = {
  enabled: true,
  /** En MB. Lo más pequeño se queda en el navegador. */
  minSize: 1,
  /** Vacío: todas. */
  extensions: [],
  excludedDomains: [],
};

export async function load() {
  return { ...DEFAULTS, ...(await chrome.storage.local.get(DEFAULTS)) };
}

/** «.ZIP, exe  rar» → ["zip", "exe", "rar"] */
export function parseList(text) {
  const parts = text.toLowerCase().split(/[\s,;]+/);
  return [...new Set(parts.map((part) => part.replace(/^[*.]+/, "")).filter(Boolean))];
}

export function hostOf(url) {
  try {
    return new URL(url).hostname;
  } catch {
    return "";
  }
}

function inDomains(url, domains) {
  const host = hostOf(url);
  return host !== "" && domains.some((d) => host === d || host.endsWith(`.${d}`));
}

/** ¿Debe ir esta descarga a Ráfaga? */
export function wants(settings, { url, referrer, fileName, totalBytes }) {
  if (!settings.enabled || !/^https?:\/\//i.test(url)) return false;
  // Si el tamaño no se conoce todavía, no se descarta por pequeño.
  if (totalBytes > 0 && totalBytes < settings.minSize * 1024 * 1024) return false;
  if ([url, referrer].some((u) => u && inDomains(u, settings.excludedDomains))) return false;
  const extension = /\.([^.]+)$/.exec(fileName)?.[1]?.toLowerCase() ?? "";
  return !settings.extensions.length || settings.extensions.includes(extension);
}
