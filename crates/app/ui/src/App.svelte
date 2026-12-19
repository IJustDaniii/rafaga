<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { open } from "@tauri-apps/plugin-dialog";
  import { onMount, tick } from "svelte";
  import { api, type Download, type Prefs } from "./api";
  import Ask, { type Question } from "./Ask.svelte";
  import { bytes, folderName, links } from "./format";
  import Icon from "./Icon.svelte";
  import Row from "./Row.svelte";
  import Settings from "./Settings.svelte";

  let items = $state<Download[]>([]);
  let prefs = $state<Prefs | null>(null);
  let inSettings = $state(false);
  let text = $state("");
  /** Carpeta elegida solo para la próxima descarga. */
  let dir = $state<string | null>(null);
  let problem = $state("");
  let question = $state<Question | null>(null);
  let field = $state<HTMLInputElement>();

  const speed = $derived(items.reduce((sum, item) => sum + item.speed, 0));
  const finished = $derived(items.some((item) => item.status === "finished"));
  const folder = $derived(dir ?? prefs?.downloads.downloadDir ?? "");

  function fail(error: unknown) {
    problem = String(error);
  }

  function act(action: Promise<unknown>) {
    problem = "";
    action.catch(fail);
  }

  async function reload() {
    items = await api.list();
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
      listen("recargar", () => void reload().catch(fail)),
    ]);
    // Primero escuchar y después pedir la lista, para no perder nada en medio.
    unlisten.then(async () => {
      [prefs] = await Promise.all([api.prefs(), reload()]);
      field?.focus();
    }, fail);
    return () => void unlisten.then((stops) => stops.forEach((stop) => stop()));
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

  async function pick() {
    const chosen = await open({ directory: true, defaultPath: folder });
    if (chosen) dir = chosen;
  }

  /** Ctrl+V sirve en cualquier parte de la ventana. */
  async function paste(event: ClipboardEvent) {
    if (inSettings || question || event.target === field) return;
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
      <button
        type="button"
        class="icon"
        title="Ajustes"
        aria-label="Ajustes"
        onclick={() => (inSettings = true)}
      >
        <Icon name="settings" />
      </button>
    </form>

    <main>
      {#if items.length}
        <ul>
          {#each items as item (item.id)}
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
    {#if speed}<strong>{bytes(speed)}/s</strong>{/if}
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

  form {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 20px 16px 16px 24px;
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
