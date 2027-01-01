// node partes.mjs <puerto> [captura.png]
// Descarga y junta las muestras con la copia de prueba que abrió aislada.ps1.
import { execFile } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { promisify } from "node:util";

const [, , port, shot] = process.argv;
const here = import.meta.dirname;
const samples = path.join(here, "../../crates/parts/tests/datos/nuevos");
const run = promisify(execFile);
const cdp = async (...args) =>
  (await run(process.execPath, [path.join(here, "cdp.mjs"), port, "page", ...args])).stdout.trim();
const call = async (command, args = {}) => {
  const code = `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(args)})
    .then((ok) => JSON.stringify({ ok }), (error) => JSON.stringify({ error: String(error) }))`;
  const answer = JSON.parse(await cdp("eval", code));
  if (answer.error) throw new Error(`${command}: ${answer.error}`);
  return answer.ok;
};
const join = async (links, files) => {
  const { id } = await call("parts_create", { links, files, name: "", dir: null, password: null });
  let set;
  for (let i = 0; i < 240; i += 1) {
    set = (await call("parts_state")).find((s) => s.id === id);
    if (["failed", "blocked", "password"].includes(set.phase)) break;
    if (set.phase === "done" && set.annotation?.state === "done") break;
    await wait(1000);
  }
  if (set.phase !== "done" || set.annotation?.state !== "done") {
    throw new Error(`se quedó en «${set.phase}»: ${set.error}`);
  }
  const out = fs.readdirSync(set.path, { recursive: true });
  if (!out.length) throw new Error("no salió ningún archivo");
  console.log("Juntado en", set.path, "→", out.join(", "));
  for (const check of set.annotation.report.checks) console.log(`  ${check.outcome}: ${check.detail}`);
};
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const server = http.createServer((request, response) => {
  const file = path.join(samples, path.basename(decodeURIComponent(request.url)));
  if (!fs.existsSync(file)) return response.writeHead(404).end();
  const data = fs.readFileSync(file);
  response.writeHead(200, {
    "Content-Type": "application/octet-stream",
    "Content-Length": data.length,
  });
  response.end(request.method === "HEAD" ? undefined : data);
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

let failed = false;
try {
  for (let i = 0; ; i += 1) {
    try {
      console.log("Ventana abierta, versión", await call("version"));
      break;
    } catch (error) {
      if (i >= 40) throw error;
      await wait(1000);
    }
  }
  await cdp("eval", `[...document.querySelectorAll('[role=tab]')].find((t) => t.textContent.includes('partes')).click()`);
  const links = [];
  for (const name of fs.readdirSync(samples).sort().reverse()) {
    links.push(...(await call("parts_inspect", { url: `http://127.0.0.1:${server.address().port}/${name}` })));
  }
  console.log("Detectadas:", links.map((link) => `${link.name} (${link.size})`).join(", "));
  await join(links, []);
  // Y otra vez con las partes que ya están en el PC: con una encuentra las demás.
  const before = fs.readdirSync(samples).sort();
  const local = await call("parts_local", { paths: [path.join(samples, before[1])] });
  if (local.length !== before.length) throw new Error(`encontró ${local.length} partes en la carpeta`);
  await join([], local.map((file) => file.path));
  if (fs.readdirSync(samples).sort().join() !== before.join()) throw new Error("tocó las partes del usuario");
  const text = await cdp("eval", "document.body.innerText");
  if (!text.includes("Listo, todo junto")) throw new Error(`la ventana no lo enseña:\n${text}`);
  console.log("TODO BIEN");
} catch (error) {
  failed = true;
  console.error("FALLO:", error.message);
}
if (shot) await cdp("shot", shot).catch(() => {});
process.exit(failed ? 1 : 0);
