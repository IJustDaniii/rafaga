const number = (digits: number) =>
  new Intl.NumberFormat("es-ES", { maximumFractionDigits: digits, minimumFractionDigits: digits });

export function bytes(value: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${number(unit > 1 && value < 100 ? 1 : 0).format(value)} ${units[unit]}`;
}

export function duration(seconds: number): string {
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  return hours < 48 ? `${hours} h ${minutes % 60} min` : `${Math.round(hours / 24)} días`;
}

export function folderName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/** Enlaces http(s) sueltos dentro de un texto pegado. */
export function links(text: string): string[] {
  return text.split(/\s+/).filter((part) => /^https?:\/\/\S+$/i.test(part));
}
