<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { api, type Download, type PartSet } from "./api";
  import type { Question } from "./Ask.svelte";
  import { bytes, clock, duration, partLinks } from "./format";
  import Icon from "./Icon.svelte";
  import Report from "./Report.svelte";
  import Row from "./Row.svelte";
  import Strips from "./Strips.svelte";
  import Verdict from "./Verdict.svelte";

  let {
    set,
    items,
    act,
    ask,
  }: {
    set: PartSet;
    items: Download[];
    act: (action: Promise<unknown>) => void;
    ask: (question: Question) => void;
  } = $props();

  let showParts = $state(false);
  let showReport = $state(false);
  let password = $state("");
  let link = $state("");
  let adding = $state(false);

  const parts = $derived(
    set.parts.flatMap((part) => items.find((item) => item.id === part.id) ?? []),
  );
  /** Las que ya estaban en el PC: son del usuario y aquí solo se enseñan. */
  const own = $derived(set.parts.filter((part) => part.path));
  const done = $derived(
    own.length + parts.filter((part) => part.status === "finished").length,
  );
  const live = $derived(
    parts.some((part) => ["queued", "connecting", "downloading"].includes(part.status)),
  );
  const stopped = $derived(parts.some((part) => ["paused", "failed"].includes(part.status)));
  const failures = $derived(parts.filter((part) => part.status === "failed" && !part.retryAt));
  const retryAt = $derived(
    parts.reduce<number | null>(
      (first, part) => (part.retryAt && (!first || part.retryAt < first) ? part.retryAt : first),
      null,
    ),
  );
  const settled = $derived(set.annotation?.state === "done" ? set.annotation : null);
  const weight = $derived(parts.reduce((sum, part) => sum + (part.total ?? part.downloaded), 0));
  /** Lo que ocupan las partes que siguen en su carpeta. */
  const leftover = $derived(
    parts
      .filter((part) => part.status === "finished" && part.path?.startsWith(set.partsDir))
      .reduce((sum, part) => sum + (part.total ?? part.downloaded), 0),
  );
  /** Lo que se podría descargar mal: solo se ofrece cuando no se pudo juntar. */
  const broken = $derived(set.phase === "failed" || set.phase === "blocked");
  const amount = $derived(set.parts.length === 1 ? "1 parte" : `${set.parts.length} partes`);

  /** Las tiras de todas las partes seguidas, unas 80 en total. */
  const segments = $derived.by(() => {
    if (set.phase === "joining") {
      const filled = set.total ? (set.joined / set.total) * 80 : 0;
      return Array.from({ length: 80 }, (_, i) =>
        Math.round(Math.min(1, Math.max(0, filled - i)) * 100),
      );
    }
    const each = Math.max(1, Math.round(80 / Math.max(1, parts.length)));
    return parts.flatMap((part) =>
      Array.from({ length: each }, (_, i) => {
        if (part.status === "finished") return 100;
        const from = Math.floor((i * part.segments.length) / each);
        const to = Math.max(from + 1, Math.floor(((i + 1) * part.segments.length) / each));
        const slice = part.segments.slice(from, to);
        return slice.length ? slice.reduce((sum, value) => sum + value, 0) / slice.length : 0;
      }),
    );
  });

  const status = $derived.by(() => {
    switch (set.phase) {
      case "joining":
        return set.total
          ? `Juntando las partes · ${Math.floor((set.joined / set.total) * 100)} %`
          : "Juntando las partes…";
      case "done":
        return "Listo, todo junto";
      case "password":
      case "failed":
      case "blocked":
        return set.error ?? "No se pudo juntar";
    }
    const count = `${done} de ${amount}`;
    if (!parts.length) return "Empezando a juntarlas…";
    if (done === set.parts.length) return `${count} · Analizándolas antes de juntarlas…`;
    const downloaded = parts.reduce((sum, part) => sum + part.downloaded, 0);
    const known = parts.every((part) => part.total !== null);
    const line = [count, known ? `${bytes(downloaded)} de ${bytes(weight)}` : bytes(downloaded)];
    const speed = parts.reduce((sum, part) => sum + part.speed, 0);
    if (speed) {
      line.push(`${bytes(speed)}/s`);
      if (known) line.push(`quedan ${duration((weight - downloaded) / speed)}`);
    } else if (!live && !retryAt && !failures.length) {
      line.unshift("En pausa");
    }
    return line.join(" · ");
  });

  function remove() {
    const half = parts.some((part) => part.status !== "finished" && part.downloaded);
    if (set.phase === "done" || (!half && !done) || (!parts.length && set.phase !== "joining")) return act(api.partsRemove(set.id));
    ask({
      title: "¿Cancelar este conjunto?",
      text: !parts.length
        ? `${set.name}. Se deja de juntar; tus archivos se quedan donde están.`
        : `${set.name}. Las partes ya completas se quedan en su carpeta; lo que está a medias se borra.`,
      action: "Cancelar conjunto",
      run: () => act(api.partsRemove(set.id)),
    });
  }

  function deleteParts() {
    ask({
      title: "¿Borrar las partes?",
      text: `Se borran las partes descargadas de ${set.name} (${bytes(leftover)}). Lo que ya está junto no se toca. Hazlo cuando hayas comprobado que funciona.`,
      action: "Borrar las partes",
      run: () => act(api.partsDelete(set.id)),
    });
  }

  function redownload(part: Download) {
    ask({
      title: "¿Descargar otra vez esta parte?",
      text: `Se borra ${part.fileName} y se descarga de nuevo desde el mismo enlace.`,
      action: "Descargar otra vez",
      run: () => act(api.partsRedownload(set.id, part.id)),
    });
  }

  function unlock(event: SubmitEvent) {
    event.preventDefault();
    act(api.partsSetPassword(set.id, password));
    password = "";
  }

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const urls = partLinks(link);
    if (!urls.length) return act(Promise.reject("Pega un enlace de Mega"));
    adding = true;
    const action = (async () => {
      const found = [];
      for (const url of urls) found.push(...(await api.partsInspect(url)));
      await api.partsAdd(set.id, found, []);
      link = "";
    })();
    act(action);
    await action.catch(() => {});
    adding = false;
  }

  async function addFromPc() {
    const picked = await open({ multiple: true, directory: false, title: "Elige la parte que falta" });
    const paths = typeof picked === "string" ? [picked] : picked;
    if (paths?.length) act(api.partsAdd(set.id, [], paths));
  }
</script>

<li>
  <div class="head">
    <div class="name" title={set.name}>{set.name}</div>
    <div class="actions">
      {#if set.phase === "downloading"}
        {#if live}
          <button class="icon" title="Pausar" aria-label="Pausar" onclick={() => act(api.partsPause(set.id))}>
            <Icon name="pause" />
          </button>
        {:else if stopped}
          <button class="icon" title="Reanudar" aria-label="Reanudar" onclick={() => act(api.partsResume(set.id))}>
            <Icon name="play" />
          </button>
        {/if}
      {/if}
      <button
        class="icon"
        title="Abrir carpeta"
        aria-label="Abrir carpeta"
        onclick={() => act(api.partsOpen(set.id))}
      >
        <Icon name="folder" />
      </button>
      <button
        class="icon"
        title={set.phase === "done" ? "Quitar de la lista" : "Cancelar"}
        aria-label={set.phase === "done" ? "Quitar de la lista" : "Cancelar"}
        onclick={remove}
      >
        <Icon name="close" />
      </button>
    </div>
  </div>

  {#if set.phase === "downloading" || set.phase === "joining"}
    <Strips
      {segments}
      label={set.phase === "joining" ? `Juntando ${set.name}` : `Progreso de ${set.name}`}
      still={set.phase === "downloading" && !live}
    />
  {/if}

  <div class="status">
    <span class={{ red: broken }}>{status}</span>
    {#if set.phase === "done"}
      {#if settled}
        <Verdict level={settled.report.level} quarantined={false} bind:expanded={showReport} />
      {:else}
        <span>Analizando…</span>
      {/if}
    {/if}
    {#if set.parts.length}
      <button class="parts" aria-expanded={showParts} onclick={() => (showParts = !showParts)}>
        {showParts ? "Ocultar las partes" : "Ver las partes"}
        <span class={["chevron", { expanded: showParts }]}><Icon name="chevron" size={14} /></span>
      </button>
    {/if}
  </div>

  {#if set.phase === "downloading"}
    {#if retryAt}
      <p>Se agotó la cuota gratuita de Mega. Seguirá sola a las {clock(retryAt)}: no cierres Ráfaga.</p>
    {/if}
    {#each failures.slice(0, 3) as part (part.id)}
      <p class="red">{part.fileName}: {part.error}</p>
    {/each}
  {:else if set.phase === "password"}
    <form onsubmit={unlock}>
      <input
        type="password"
        autocomplete="new-password"
        bind:value={password}
        aria-label={`Contraseña de ${set.name}`}
        placeholder="Contraseña (suele estar en la página de la descarga)"
      />
      <button class="solid" disabled={!password}>Juntar</button>
    </form>
  {:else if broken}
    <p>Las partes están intactas en su carpeta.</p>
    <form onsubmit={add}>
      <input
        bind:value={link}
        autocomplete="off"
        spellcheck="false"
        aria-label={`Añadir una parte a ${set.name}`}
        placeholder="Si falta una parte, pega su enlace"
      />
      <button class="soft" disabled={!link.trim() || adding}>{adding ? "Buscando…" : "Añadir parte"}</button>
      <button type="button" class="soft" onclick={addFromPc}>Elegir en el PC</button>
      <button type="button" class="solid" onclick={() => act(api.partsRetry(set.id))}>Reintentar</button>
    </form>
  {:else if set.phase === "done"}
    {#if set.notice}<p>{set.notice}</p>{/if}
    {#if own.length}<p>Las partes que ya tenías siguen donde estaban: Ráfaga no las borra.</p>{/if}
    {#if settled?.report.level === "red"}
      <p class="red">No abras nada de esa carpeta: {settled.report.summary}</p>
    {/if}
    {#if showReport && settled}
      <Report report={settled.report}>
        <button class="soft" onclick={() => act(api.partsRescan(set.id))}>Analizar otra vez</button>
      </Report>
    {/if}
    {#if leftover}
      <button class="link free" onclick={deleteParts}>Borrar las partes y liberar {bytes(leftover)}</button>
    {/if}
  {/if}

  {#if showParts}
    <ul>
      {#each own as part (part.path)}
        <li class="own" title={part.path}>
          <span>{part.name}</span>
          <small>{bytes(part.size)} · en tu PC</small>
        </li>
      {/each}
      {#each parts as part (part.id)}
        <Row
          item={part}
          {act}
          {ask}
          part
          again={broken && part.status === "finished" ? () => redownload(part) : undefined}
        />
      {/each}
    </ul>
  {/if}
</li>

<style>
  li {
    padding: 14px 0 16px;
    border-bottom: 1px solid var(--line);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }

  .actions {
    display: flex;
    margin-right: -7px;
  }

  .head + :global(.strips) {
    margin: 6px 0 8px;
  }

  .status {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 14px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .parts {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .parts:hover {
    color: var(--ink);
  }

  .chevron {
    transition: transform 0.15s;
  }

  .chevron.expanded {
    transform: rotate(180deg);
  }

  p {
    margin-top: 4px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }

  .red {
    color: var(--red);
  }

  form {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }

  input {
    flex: 1;
    min-width: 200px;
    height: 34px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--raised);
  }

  input::placeholder {
    color: var(--muted);
  }

  .free {
    margin-top: 8px;
    color: var(--muted);
  }

  ul {
    margin: 10px 0 0;
    padding: 0 0 0 16px;
    border-left: 2px solid var(--line);
    list-style: none;
  }

  .own {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 14px;
    padding: 10px 0;
    overflow-wrap: anywhere;
  }

  .own small {
    color: var(--muted);
  }

  ul > :global(li:last-child) {
    border-bottom: 0;
    padding-bottom: 4px;
  }
</style>
