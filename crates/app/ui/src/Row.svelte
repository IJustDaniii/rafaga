<script lang="ts">
  import { api, type Bottleneck, type Download } from "./api";
  import { bytes, clock, duration } from "./format";
  import Icon from "./Icon.svelte";
  import Report from "./Report.svelte";
  import Strips from "./Strips.svelte";
  import Verdict from "./Verdict.svelte";
  import type { Question } from "./Ask.svelte";

  let {
    item,
    act,
    ask,
    part = false,
    again,
  }: {
    item: Download;
    act: (action: Promise<unknown>) => void;
    ask: (question: Question) => void;
    /** Es una parte de un conjunto: se quita con él, no suelta. */
    part?: boolean;
    /** Tirarla y descargarla de nuevo. */
    again?: () => void;
  } = $props();

  const BOTTLENECKS: Record<Bottleneck, string> = {
    line: "Al máximo de tu línea o del servidor",
    perConnection: "El servidor limita cada conexión",
    refused: "El servidor no admite más conexiones",
    singleConnection: "El servidor no deja descargar por partes",
  };

  let expanded = $state(false);

  const analysis = $derived(item.annotation);
  const report = $derived(analysis && "report" in analysis ? analysis.report : null);
  const settled = $derived(analysis?.state === "done" ? analysis : null);
  const active = $derived(item.status === "connecting" || item.status === "downloading");
  const retry = $derived(item.status === "paused" ? "Reanudar" : "Reintentar");
  const size = $derived(
    item.total === null
      ? bytes(item.downloaded)
      : `${bytes(item.downloaded)} de ${bytes(item.total)}`,
  );

  const status = $derived.by(() => {
    switch (item.status) {
      case "queued":
        return item.downloaded ? `En cola · ${size}` : "En cola";
      case "connecting":
        return "Conectando…";
      case "paused":
        return `En pausa · ${size}`;
      case "failed":
        return item.retryAt
          ? `${item.error}. Seguirá sola a las ${clock(item.retryAt)}`
          : (item.error ?? "No se pudo descargar");
      case "downloading": {
        const parts = [size];
        if (item.speed) parts.push(`${bytes(item.speed)}/s`);
        if (item.etaSeconds !== null) parts.push(`quedan ${duration(item.etaSeconds)}`);
        if (item.connections > 1) parts.push(`${item.connections} conexiones`);
        return parts.join(" · ");
      }
      case "finished":
        return bytes(item.total ?? item.downloaded);
    }
  });

  function open() {
    if (report?.level !== "yellow") return act(api.openFile(item.id));
    ask({
      title: "¿Abrir este archivo?",
      text: `${item.fileName}. El análisis dejó dudas: ${report.summary}.`,
      action: "Abrir igualmente",
      run: () => act(api.openFile(item.id)),
    });
  }

  function remove() {
    if (item.status === "finished" || !item.downloaded) return act(api.remove(item.id));
    ask({
      title: "¿Cancelar la descarga?",
      text: `Se borrará lo descargado hasta ahora de ${item.fileName} (${bytes(item.downloaded)}).`,
      action: "Cancelar descarga",
      run: () => act(api.remove(item.id)),
    });
  }

  function upload() {
    ask({
      title: "¿Subirlo a VirusTotal?",
      text: "El archivo dejará de ser privado: VirusTotal lo comparte con sus analistas y empresas de seguridad, y no se puede retirar. No lo subas si contiene datos personales.",
      action: "Subir el archivo",
      run: () => act(api.upload(item.id)),
    });
  }
</script>

<li>
  <div class="head">
    <div class="name" title={item.fileName}>{item.fileName}</div>
    <div class="actions">
      {#if active || item.status === "queued"}
        <button class="icon" title="Pausar" aria-label="Pausar" onclick={() => act(api.pause(item.id))}>
          <Icon name="pause" />
        </button>
      {:else if item.status === "paused" || item.status === "failed"}
        <button class="icon" title={retry} aria-label={retry} onclick={() => act(api.resume(item.id))}>
          <Icon name="play" />
        </button>
      {:else if item.status === "finished"}
        {#if !part && settled && !settled.quarantined && settled.report.level !== "red"}
          <button class="icon" title="Abrir archivo" aria-label="Abrir archivo" onclick={open}>
            <Icon name="open" />
          </button>
        {/if}
        <button
          class="icon"
          title="Abrir carpeta"
          aria-label="Abrir carpeta"
          onclick={() => act(api.openFolder(item.id))}
        >
          <Icon name="folder" />
        </button>
      {/if}
      {#if !part}
        <button
          class="icon"
          title={item.status === "finished" ? "Quitar de la lista" : "Cancelar"}
          aria-label={item.status === "finished" ? "Quitar de la lista" : "Cancelar"}
          onclick={remove}
        >
          <Icon name="close" />
        </button>
      {/if}
    </div>
  </div>

  {#if item.status !== "finished" && item.segments.length}
    <Strips segments={item.segments} label={`Progreso de ${item.fileName}`} still={!active} />
  {/if}

  <div class="status">
    <span class={{ red: item.status === "failed" && !item.retryAt }}>{status}</span>
    {#if item.status === "downloading" && item.bottleneck}
      <span>{BOTTLENECKS[item.bottleneck]}</span>
    {/if}
    {#if item.status === "finished"}
      {#if settled}
        <Verdict level={settled.report.level} quarantined={settled.quarantined} bind:expanded />
      {:else if analysis?.state === "uploading"}
        <span>VirusTotal lo está analizando. Puede tardar unos minutos…</span>
      {:else}
        <span>Analizando…</span>
      {/if}
    {/if}
    {#if again}
      <button class="link" onclick={again}>Descargarla otra vez</button>
    {/if}
  </div>
  {#if item.warning}
    <p class="warning">{item.warning}</p>
  {/if}

  {#if expanded && settled}
    {#snippet more()}
      {#if settled.report.level === "red"}
        <button class="solid" onclick={() => act(api.isolate(item.id))}>Mover a cuarentena</button>
      {/if}
      {#if settled.report.unknownToVirustotal}
        <button class="soft" onclick={upload}>Subir a VirusTotal…</button>
      {/if}
      <button class="soft" onclick={() => act(api.rescan(item.id))}>Analizar otra vez</button>
    {/snippet}
    <Report
      report={settled.report}
      sha256={item.sha256}
      openLink={() => act(api.openReport(item.id))}
      children={settled.quarantined ? undefined : more}
    />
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

  .warning {
    color: var(--yellow);
  }

  .red {
    color: var(--red);
  }
</style>
