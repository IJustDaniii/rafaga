<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { open } from "@tauri-apps/plugin-dialog";
  import { onMount, tick } from "svelte";
  import { api, type Download, type PartSet, type Prefs, type ShareState, type Transfer, type UpdateInfo, type ExtensionStatus } from "./api";
  import Ask, { type Question } from "./Ask.svelte";
  import { bytes, folderName, links } from "./format";
  import Icon from "./Icon.svelte";
  import Parts from "./Parts.svelte";
  import Row from "./Row.svelte";
  import Send from "./Send.svelte";
  import Settings from "./Settings.svelte";

  let items = $state<Download[]>([]);
  let sets = $state<PartSet[]>([]);
  let prefs = $state<Prefs | null>(null);
  let inSettings = $state(false);
  let text = $state("");
  /** Carpeta elegida solo para la próxima descarga. */
  let dir = $state<string | null>(null);
  let problem = $state("");
  let question = $state<Question | null>(null);
  let field = $state<HTMLInputElement>();
  let tab = $state<"downloads" | "parts" | "send">("downloads");
  let share = $state<ShareState>({ name: "", contacts: [], transfers: [], running: false });
  let update = $state<UpdateInfo | null>(null);
  let version = $state("");
  let extension = $state<ExtensionStatus | null>(null);
  let extensionBusy = $state(false);
  let extensionNote = $state("");

  const staleExtensions = $derived(extension?.folders.filter((f) => f.outdated) ?? []);

  const speed = $derived(items.reduce((sum, item) => sum + item.speed, 0));
  /** Las partes salen en su pestaña, dentro de su conjunto. */
  const loose = $derived(items.filter((item) => !sets.some((set) => set.id === item.group)));
  const waiting = $derived(
    sets.filter((set) => ["password", "failed", "blocked"].includes(set.phase)).length,
  );
  const finished = $derived(loose.some((item) => item.status === "finished"));
  const folder = $derived(dir ?? prefs?.downloads.downloadDir ?? "");
  const offers = $derived(
    share.transfers.filter((t) => t.direction === "in" && t.phase === "pending").length,
  );

  function fail(error: unknown) {
    problem = String(error);
  }

  function act(action: Promise<unknown>) {
    problem = "";
    action.catch(fail);
  }

  async function reload() {
    [items, sets] = await Promise.all([api.list(), api.partsState()]);
  }

  async function checkExtension() {
    try {
      extension = await api.extensionStatus();
    } catch {
      // Sin ver los navegadores no hay aviso que dar.
    }
  }

  async function updateExtension() {
    extensionBusy = true;
    problem = "";
    try {
      extension = await api.extensionUpdate();
      extensionNote =
        "Extensión actualizada. El navegador la recarga sola en menos de un minuto. " +
        "Si venías de una versión muy antigua, pulsa «Recargar» en la página de extensiones del navegador.";
    } catch (error) {
      fail(error);
    } finally {
      extensionBusy = false;
    }
  }

  async function reloadShare() {
    share = await api.shareState();
  }

  onMount(() => {
    const unlisten = Promise.all([
      listen<Download>("descarga", ({ payload }) => {
        const index = items.findIndex((item) => item.id === payload.id);
        if (index >= 0) items[index] = payload;
        else items.unshift(payload);
      }),
      listen<number>("quitada", ({ payload }) => {
        items = items.filter((item) => item.id !== payload);
      }),
      listen<PartSet>("conjunto", ({ payload }) => {
        const index = sets.findIndex((set) => set.id === payload.id);
        if (index >= 0) sets[index] = payload;
        else sets.unshift(payload);
      }),
      listen<number>("conjunto-quitado", ({ payload }) => {
        sets = sets.filter((set) => set.id !== payload);
      }),
      listen("recargar", () => void reload().catch(fail)),
      listen<Transfer>("envio", ({ payload }) => {
        const index = share.transfers.findIndex((t) => t.id === payload.id);
        if (index >= 0) share.transfers[index] = payload;
        else share.transfers.unshift(payload);
        // Una oferta nueva lleva a la sección donde se acepta.
        if (payload.direction === "in" && payload.phase === "pending") tab = "send";
      }),
      listen<string>("envio-quitado", ({ payload }) => {
        share.transfers = share.transfers.filter((t) => t.id !== payload);
      }),
      listen("envio-contactos", () => void reloadShare().catch(fail)),
      listen<UpdateInfo>("actualizacion", ({ payload }) => (update = payload)),
    ]);
    // Primero escuchar y después pedir la lista, para no perder nada en medio.
    unlisten.then(async () => {
      [prefs, version, update] = await Promise.all([
        api.prefs(),
        api.version(),
        api.updateStatus(),
        reload(),
        reloadShare(),
      ]);
      field?.focus();
      void checkExtension();
    }, fail);
    const timer = setInterval(() => void checkExtension(), 5 * 60 * 1000);
    return () => {
      clearInterval(timer);
      void unlisten.then((stops) => stops.forEach((stop) => stop()));
    };
  });

  async function add(event: SubmitEvent) {
    event.preventDefault();
    problem = "";
    const urls = links(text);
    if (!urls.length) {
      problem = "Pega un enlace que empiece por http:// o https://";
      return;
    }
    try {
      for (const url of urls) await api.add(url, dir);
      text = "";
      dir = null;
    } catch (error) {
      fail(error);
    }
  }

  const pickFolder = (from: string) => open({ directory: true, defaultPath: from });

  async function pick() {
    const chosen = await pickFolder(folder);
    if (chosen) dir = chosen;
  }

  /** Ctrl+V sirve en cualquier parte de la ventana. */
  async function paste(event: ClipboardEvent) {
    if (inSettings || tab !== "downloads" || question || event.target === field) return;
    const found = links(event.clipboardData?.getData("text") ?? "");
    if (!found.length) return;
    event.preventDefault();
    text = found.join(" ");
    await tick();
    field?.focus();
  }
</script>

<svelte:window onpaste={paste} />

<div class="app">
  {#if inSettings && prefs}
    <Settings bind:prefs back={() => (inSettings = false)} {fail} />
  {:else}
    <nav>
      <div class="tabs" role="tablist">
        <button role="tab" aria-selected={tab === "downloads"} onclick={() => (tab = "downloads")}>
          Descargas
        </button>
        <button role="tab" aria-selected={tab === "parts"} onclick={() => (tab = "parts")}>
          Descarga por partes{#if waiting}<span class="badge" title="Conjuntos que te necesitan">{waiting}</span>{/if}
        </button>
        <button role="tab" aria-selected={tab === "send"} onclick={() => (tab = "send")}>
          Enviar{#if offers}<span class="badge" title="Ofertas esperando respuesta">{offers}</span>{/if}
        </button>
      </div>
      <button
        type="button"
        class="icon"
        title="Ajustes"
        aria-label="Ajustes"
        onclick={() => (inSettings = true)}
      >
        <Icon name="settings" />
      </button>
    </nav>

    {#if tab === "downloads"}
    <form onsubmit={add}>
      <input
        bind:this={field}
        bind:value={text}
        aria-label="Enlace"
        placeholder="Pega un enlace"
        autocomplete="off"
        spellcheck="false"
      />
      <button type="button" class="where" title={folder} onclick={pick}>
        <Icon name="folder" size={16} /><span>{folderName(folder)}</span>
      </button>
      <button class="solid" disabled={!text.trim()}>Descargar</button>
    </form>

    <main>
      {#if loose.length}
        <ul>
          {#each loose as item (item.id)}
            <Row {item} {act} ask={(q) => (question = q)} />
          {/each}
        </ul>
        {#if finished}
          <button class="link clear" onclick={() => act(api.clearFinished())}>
            Quitar las terminadas de la lista
          </button>
        {/if}
      {:else if prefs}
        <div class="empty">
          <svg viewBox="0 0 80 64" aria-hidden="true">
            {#each [20, 39, 60, 39, 20] as height, i (i)}
              <rect x={4 + i * 15} y="0" width="11" {height} rx="5.5" />
            {/each}
          </svg>
          <p>Las descargas aparecerán aquí</p>
        </div>
      {/if}
    </main>
    {:else if tab === "parts"}
      <Parts {items} {sets} folder={prefs?.downloads.downloadDir ?? ""} {act} ask={(q) => (question = q)} pick={pickFolder} />
    {:else}
      <Send {share} refresh={reloadShare} {fail} ask={(q) => (question = q)} />
    {/if}
  {/if}

  {#if update?.newer}
    <div class="update" role="status">
      <span>Hay una versión nueva: <strong>{update.latest}</strong> (tienes la {update.current})</span>
      <button class="link" onclick={() => act(api.openUpdate())}>Ver y descargar</button>
    </div>
  {/if}
  {#if staleExtensions.length}
    <div class="update" role="status">
      <span>
        La extensión del navegador ({staleExtensions
          .flatMap((f) => f.browsers)
          .filter((b, i, all) => all.indexOf(b) === i)
          .join(", ")}) está desactualizada: <strong>{staleExtensions[0].version ?? "?"}</strong> →
        <strong>{extension?.bundled}</strong>
      </span>
      <button class="link" disabled={extensionBusy} onclick={updateExtension}>
        {extensionBusy ? "Actualizando…" : "Actualizar extensión"}
      </button>
    </div>
  {:else if extensionNote}
    <div class="update" role="status">
      <span>{extensionNote}</span>
      <button class="link" onclick={() => (extensionNote = "")}>Entendido</button>
    </div>
  {/if}
  {#if problem}
    <div class="problem" role="alert">
      <span>{problem}</span>
      <button class="icon" aria-label="Cerrar aviso" onclick={() => (problem = "")}>
        <Icon name="close" size={16} />
      </button>
    </div>
  {/if}
  <footer>
    <span>Un resultado verde no garantiza que el archivo sea seguro</span>
    <span class="right">
      {#if speed}<strong>{bytes(speed)}/s</strong>{/if}
      {#if version}<span class="version">Ráfaga {version}</span>{/if}
    </span>
  </footer>
</div>

{#if question}
  <Ask {question} close={() => (question = null)} />
{/if}

<style>
  .app {
    display: flex;
    flex-direction: column;
    height: 100vh;
  }

  nav {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 16px 0 24px;
  }

  .tabs {
    display: flex;
    gap: 22px;
  }

  .tabs button {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 0 7px;
    border-bottom: 2px solid transparent;
    color: var(--muted);
    font-weight: 600;
  }

  .tabs button:hover {
    color: var(--ink);
  }

  .tabs button[aria-selected="true"] {
    color: var(--ink);
    border-color: var(--ink);
  }

  .badge {
    min-width: 18px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--ink);
    color: var(--paper);
    font-size: 11.5px;
    line-height: 18px;
    text-align: center;
  }

  form {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 14px 16px 16px 24px;
  }

  form input {
    flex: 1;
    min-width: 0;
    height: 38px;
    border: 0;
    border-bottom: 2px solid var(--line);
    background: none;
    font-size: 18px;
    outline: 0;
  }

  form input:focus {
    border-color: var(--ink);
  }

  form input::placeholder {
    color: var(--muted);
  }

  .where {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 34px;
    padding: 0 10px;
    border-radius: 8px;
    color: var(--muted);
  }

  .where:hover {
    color: var(--ink);
    background: var(--raised);
  }

  .where span {
    max-width: 130px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  main {
    flex: 1;
    overflow-y: auto;
    padding: 0 24px;
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .clear {
    margin: 16px 0 24px;
    color: var(--muted);
  }

  .empty {
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 20px;
    height: 100%;
    color: var(--muted);
  }

  .empty svg {
    width: 80px;
    fill: var(--track);
  }

  .problem {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin: 0 24px 8px;
    padding: 4px 4px 4px 14px;
    border-radius: 10px;
    background: var(--raised);
    color: var(--red);
  }

  footer {
    display: flex;
    justify-content: space-between;
    gap: 16px;
    padding: 10px 24px 12px;
    border-top: 1px solid var(--line);
    color: var(--muted);
    font-size: 12.5px;
  }

  .update {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin: 0 24px 8px;
    padding: 8px 14px;
    border-radius: 10px;
    background: color-mix(in srgb, var(--yellow) 16%, transparent);
    color: var(--yellow);
  }

  .update .link {
    color: inherit;
    font-weight: 600;
    white-space: nowrap;
  }

  .right {
    display: flex;
    gap: 16px;
    white-space: nowrap;
  }

  footer strong {
    color: var(--ink);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }

  @media (max-width: 560px) {
    .where span {
      display: none;
    }
  }
</style>
