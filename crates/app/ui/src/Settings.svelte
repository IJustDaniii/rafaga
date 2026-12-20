<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { onMount } from "svelte";
  import { api, type Category, type Prefs } from "./api";
  import Icon from "./Icon.svelte";

  let {
    prefs = $bindable(),
    back,
    fail,
  }: { prefs: Prefs; back: () => void; fail: (error: unknown) => void } = $props();

  const CATEGORIES: [Category, string][] = [
    ["video", "Vídeo"],
    ["audio", "Audio"],
    ["image", "Imágenes"],
    ["document", "Documentos"],
    ["archive", "Comprimidos"],
    ["program", "Programas"],
  ];
  const SCANS: [keyof Prefs["scan"], string, string][] = [
    ["defender", "Microsoft Defender", "Análisis con el antivirus de Windows"],
    ["virustotal", "VirusTotal", "Consulta la huella del archivo, sin enviarlo. Necesita clave"],
    ["fileType", "Nombre y tipo", "Extensiones falsas o dobles, como .pdf.exe"],
    ["archives", "Contenido de comprimidos", "Programas dentro de ZIP, RAR y 7z"],
    ["signature", "Firma digital", "Quién firma un programa y si se ha modificado"],
    ["yara", "Reglas YARA", "Patrones de la carpeta de reglas, que puedes editar"],
    ["markOfTheWeb", "Marcar como venido de Internet", "Activa los avisos de SmartScreen al abrirlo"],
  ];
  const MIB = 1024 * 1024;

  let hasKey = $state(false);
  let key = $state("");
  let hasToken = $state(false);
  let token = $state("");
  let version = $state("");
  let checking = $state(false);
  let verdict = $state<{ text: string; newer: boolean } | null>(null);
  let browsers = $state<string[]>([]);

  onMount(async () => {
    try {
      [hasKey, browsers, hasToken, version] = await Promise.all([
        api.hasKey(),
        api.browsers(),
        api.hasGithubToken(),
        api.version(),
      ]);
    } catch (error) {
      fail(error);
    }
  });

  async function save() {
    try {
      prefs = await api.setPrefs($state.snapshot(prefs));
    } catch (error) {
      fail(error);
      prefs = await api.prefs();
    }
  }

  async function pick(current: string): Promise<string | null> {
    return open({ directory: true, defaultPath: current });
  }

  async function pickDefault() {
    const dir = await pick(prefs.downloads.downloadDir);
    if (!dir) return;
    prefs.downloads.downloadDir = dir;
    await save();
  }

  async function pickFor(type: Category) {
    const dir = await pick(prefs.downloads.foldersByType[type] ?? prefs.downloads.downloadDir);
    if (!dir) return;
    prefs.downloads.foldersByType[type] = dir;
    await save();
  }

  async function saveKey(value: string) {
    try {
      await api.setKey(value);
      hasKey = value.trim() !== "";
      key = "";
    } catch (error) {
      fail(error);
    }
  }

  async function saveToken(value: string) {
    try {
      await api.setGithubToken(value);
      hasToken = value.trim() !== "";
      token = "";
    } catch (error) {
      fail(error);
    }
  }

  async function checkUpdate() {
    checking = true;
    verdict = null;
    try {
      const found = await api.checkUpdate();
      verdict = found.newer
        ? { text: `Hay una versión nueva: ${found.latest}`, newer: true }
        : { text: `Estás al día: la ${found.current} es la última`, newer: false };
    } catch (error) {
      verdict = { text: String(error), newer: false };
    } finally {
      checking = false;
    }
  }

  async function connect() {
    try {
      await api.connectBrowsers();
      browsers = await api.browsers();
    } catch (error) {
      fail(error);
    }
  }
</script>

<header>
  <button class="icon" title="Volver" aria-label="Volver" onclick={back}><Icon name="back" /></button>
  <h1>Ajustes</h1>
</header>

<main>
  <section>
    <h2>Descargas</h2>
    <div class="row">
      <div>
        Carpeta
        <small>{prefs.downloads.downloadDir}</small>
      </div>
      <button class="soft" onclick={pickDefault}>Cambiar</button>
    </div>
    <label class="row">
      <span>
        Buscar la máxima velocidad
        <small>Abre más conexiones, hasta 32, mientras la descarga se acelere</small>
      </span>
      <input
        type="checkbox"
        role="switch"
        bind:checked={prefs.downloads.autoConnections}
        onchange={save}
      />
    </label>
    {#if !prefs.downloads.autoConnections}
      <label class="row">
        <span>Conexiones por descarga</span>
        <input type="number" min="1" max="32" bind:value={prefs.downloads.connections} onchange={save} />
      </label>
    {/if}
    <label class="row">
      <span>Descargas a la vez</span>
      <input type="number" min="1" max="20" bind:value={prefs.downloads.maxConcurrent} onchange={save} />
    </label>
    <label class="row">
      <span>
        Límite de velocidad
        <small>En MB/s, entre todas las descargas. 0 es sin límite</small>
      </span>
      <input
        type="number"
        min="0"
        step="0.5"
        value={prefs.downloads.speedLimit / MIB}
        onchange={(event) => {
          prefs.downloads.speedLimit = Math.round(Math.max(0, Number(event.currentTarget.value)) * MIB);
          void save();
        }}
      />
    </label>
    <details>
      <summary>Carpeta distinta por tipo de archivo</summary>
      {#each CATEGORIES as [type, label] (type)}
        <div class="row">
          <div>
            {label}
            <small>{prefs.downloads.foldersByType[type] ?? "La carpeta general"}</small>
          </div>
          {#if prefs.downloads.foldersByType[type]}
            <button
              class="link"
              onclick={() => {
                delete prefs.downloads.foldersByType[type];
                void save();
              }}>Quitar</button
            >
          {/if}
          <button class="soft" onclick={() => pickFor(type)}>Elegir</button>
        </div>
      {/each}
    </details>
  </section>

  <section>
    <h2>Navegador</h2>
    <div class="row">
      <div>
        {browsers.length ? "Conectado" : "Sin conectar"}
        <small>
          {browsers.length
            ? browsers.join(", ")
            : "Permite que la extensión de Ráfaga envíe aquí las descargas"}
        </small>
      </div>
      <button class="soft" onclick={connect}>{browsers.length ? "Reparar" : "Conectar"}</button>
    </div>
    <label class="row">
      <span>Mostrar la ventana al recibir una descarga</span>
      <input type="checkbox" role="switch" bind:checked={prefs.showOnBrowserDownload} onchange={save} />
    </label>
    <label class="row">
      <span>
        Seguir en la bandeja al cerrar la ventana
        <small>Las descargas continúan y el navegador responde al instante</small>
      </span>
      <input type="checkbox" role="switch" bind:checked={prefs.runInBackground} onchange={save} />
    </label>
  </section>

  <section>
    <h2>Seguridad</h2>
    <form
      class="row"
      onsubmit={(event) => {
        event.preventDefault();
        void saveKey(key);
      }}
    >
      <label for="key">
        Clave de VirusTotal
        <small>
          {hasKey
            ? "Guardada en el Administrador de credenciales de Windows"
            : "Gratis al crear una cuenta en virustotal.com"}
        </small>
      </label>
      {#if hasKey}
        <button type="button" class="soft" onclick={() => saveKey("")}>Quitar</button>
      {:else}
        <input id="key" type="password" autocomplete="off" spellcheck="false" bind:value={key} />
        <button class="soft" disabled={!key.trim()}>Guardar</button>
      {/if}
    </form>
    {#each SCANS as [id, label, help] (id)}
      <div class="row">
        <label for={id}>{label}<small>{help}</small></label>
        {#if id === "yara"}
          <button class="link" onclick={() => api.openRules().catch(fail)}>Abrir carpeta</button>
        {/if}
        <input {id} type="checkbox" role="switch" bind:checked={prefs.scan[id]} onchange={save} />
      </div>
    {/each}
  </section>

  <section>
    <h2>Actualizaciones</h2>
    <label class="row">
      <span>
        Buscar versiones nuevas al abrir
        <small>Consulta las versiones publicadas en GitHub. No envía nada tuyo</small>
      </span>
      <input type="checkbox" role="switch" bind:checked={prefs.checkUpdates} onchange={save} />
    </label>
    <form
      class="row"
      onsubmit={(event) => {
        event.preventDefault();
        void saveToken(token);
      }}
    >
      <label for="token">
        Token de GitHub (solo si el repositorio es privado)
        <small>
          {hasToken
            ? "Guardado en el Administrador de credenciales de Windows"
            : "De solo lectura; con el repositorio público no hace falta"}
        </small>
      </label>
      {#if hasToken}
        <button type="button" class="soft" onclick={() => saveToken("")}>Quitar</button>
      {:else}
        <input id="token" type="password" autocomplete="off" spellcheck="false" bind:value={token} />
        <button class="soft" disabled={!token.trim()}>Guardar</button>
      {/if}
    </form>
    <div class="row">
      <div>
        Ráfaga {version}
        {#if verdict}
          <small class={{ news: verdict.newer }} role="status">{verdict.text}</small>
        {/if}
      </div>
      <button class="solid" disabled={checking} onclick={checkUpdate}>
        {checking ? "Buscando…" : "Buscar actualizaciones"}
      </button>
    </div>
  </section>
</main>

<style>
  header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 18px 20px 10px 14px;
  }

  h1 {
    font-size: 18px;
    font-weight: 600;
  }

  main {
    flex: 1;
    overflow-y: auto;
    padding: 0 24px 32px;
    scrollbar-gutter: stable;
  }

  section {
    max-width: 620px;
    margin: 0 auto;
    padding-top: 22px;
  }

  h2 {
    margin-bottom: 4px;
    font-size: 15px;
    font-weight: 600;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 54px;
    padding: 9px 0;
    border-bottom: 1px solid var(--line);
  }

  .row > :first-child {
    flex: 1;
    min-width: 0;
  }

  small {
    display: block;
    color: var(--muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  input:not([type="checkbox"]) {
    height: 34px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--raised);
  }

  input[type="number"] {
    width: 76px;
  }

  input[type="password"] {
    width: 200px;
  }

  input[type="checkbox"] {
    appearance: none;
    position: relative;
    flex: none;
    width: 38px;
    height: 22px;
    margin: 0;
    border-radius: 11px;
    background: light-dark(#b9b9b5, #55555b);
    cursor: pointer;
    transition: background 0.15s;
  }

  input[type="checkbox"]::after {
    content: "";
    position: absolute;
    inset: 3px auto auto 3px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--paper);
    transition: transform 0.15s;
  }

  input[type="checkbox"]:checked {
    background: var(--ink);
  }

  input[type="checkbox"]:checked::after {
    transform: translateX(16px);
  }

  .news {
    color: var(--yellow);
    font-weight: 600;
  }

  summary {
    padding: 14px 0;
    cursor: pointer;
  }
</style>
