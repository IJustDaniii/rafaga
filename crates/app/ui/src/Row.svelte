<script lang="ts">
  import { api, type Bottleneck, type CheckId, type Download, type Level, type Outcome } from "./api";
  import { bytes, duration } from "./format";
  import Icon from "./Icon.svelte";
  import Strips from "./Strips.svelte";
  import type { Question } from "./Ask.svelte";

  let {
    item,
    act,
    ask,
  }: {
    item: Download;
    act: (action: Promise<unknown>) => void;
    ask: (question: Question) => void;
  } = $props();

  const CHECKS: Record<CheckId, string> = {
    defender: "Microsoft Defender",
    virusTotal: "VirusTotal",
    fileType: "Nombre y tipo",
    archive: "Contenido",
    signature: "Firma digital",
    yara: "Reglas YARA",
  };
  const VERDICTS: Record<Level, string> = {
    green: "Sin amenazas detectadas",
    yellow: "Con dudas",
    red: "Peligroso",
  };
  const LEVEL_ICON = { green: "check", yellow: "alert", red: "close" } as const;
  const OUTCOME: Record<Outcome, { icon: "check" | "alert" | "close" | "minus"; text: string }> = {
    ok: { icon: "check", text: "Correcto" },
    skipped: { icon: "minus", text: "Sin comprobar" },
    warning: { icon: "alert", text: "Duda" },
    danger: { icon: "close", text: "Peligro" },
  };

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
        return item.error ?? "No se pudo descargar";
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
        {#if settled && !settled.quarantined && settled.report.level !== "red"}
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
      <button
        class="icon"
        title={item.status === "finished" ? "Quitar de la lista" : "Cancelar"}
        aria-label={item.status === "finished" ? "Quitar de la lista" : "Cancelar"}
        onclick={remove}
      >
        <Icon name="close" />
      </button>
    </div>
  </div>

  {#if item.status !== "finished" && item.segments.length}
    <Strips segments={item.segments} label={`Progreso de ${item.fileName}`} still={!active} />
  {/if}

  <div class="status">
    <span class={{ red: item.status === "failed" }}>{status}</span>
    {#if item.status === "downloading" && item.bottleneck}
      <span>{BOTTLENECKS[item.bottleneck]}</span>
    {/if}
    {#if item.status === "finished"}
      {#if settled}
        <button
          class="verdict {settled.report.level}"
          aria-expanded={expanded}
          onclick={() => (expanded = !expanded)}
        >
          <Icon name={LEVEL_ICON[settled.report.level]} size={15} />
          {settled.quarantined ? "En cuarentena" : VERDICTS[settled.report.level]}
          <span class={["chevron", { expanded }]}><Icon name="chevron" size={14} /></span>
        </button>
      {:else if analysis?.state === "uploading"}
        <span>VirusTotal lo está analizando. Puede tardar unos minutos…</span>
      {:else}
        <span>Analizando…</span>
      {/if}
    {/if}
  </div>
  {#if item.warning}
    <p class="warning">{item.warning}</p>
  {/if}

  {#if expanded && settled}
    <div class="report">
      <dl>
        {#each settled.report.checks as check (check.id)}
          <dt class={check.outcome}>
            <Icon name={OUTCOME[check.outcome].icon} size={15} />
            <span class="sr">{OUTCOME[check.outcome].text}:</span>
            {CHECKS[check.id]}
          </dt>
          <dd>
            {check.detail}
            {#if check.link}
              <button class="link" onclick={() => act(api.openReport(item.id))}>Ver informe</button>
            {/if}
          </dd>
        {/each}
        {#if item.sha256}
          <dt><Icon name="minus" size={15} />SHA-256</dt>
          <dd class="hash">{item.sha256}</dd>
        {/if}
      </dl>
      {#if !settled.quarantined}
        <div class="more">
          {#if settled.report.level === "red"}
            <button class="solid" onclick={() => act(api.isolate(item.id))}>Mover a cuarentena</button>
          {/if}
          {#if settled.report.unknownToVirustotal}
            <button class="soft" onclick={upload}>Subir a VirusTotal…</button>
          {/if}
          <button class="soft" onclick={() => act(api.rescan(item.id))}>Analizar otra vez</button>
        </div>
      {/if}
    </div>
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

  .verdict {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-weight: 600;
  }

  .green,
  .ok {
    color: var(--green);
  }

  .yellow {
    color: var(--yellow);
  }

  .red,
  .danger {
    color: var(--red);
  }

  dt.warning {
    color: var(--yellow);
  }

  .chevron {
    transition: transform 0.15s;
  }

  .chevron.expanded {
    transform: rotate(180deg);
  }

  .report {
    margin-top: 12px;
    padding: 16px;
    border-radius: 10px;
    background: var(--raised);
  }

  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 8px 18px;
    margin: 0;
  }

  dt {
    display: flex;
    align-items: center;
    gap: 7px;
    height: 20px;
    color: var(--muted);
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .hash {
    font: 12px/20px "Cascadia Mono", Consolas, monospace;
    user-select: all;
  }

  .more {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 16px;
  }

  .more .soft {
    background: var(--line);
  }

  .more .soft:hover {
    background: var(--track);
  }

  .sr {
    position: absolute;
    clip-path: inset(50%);
    width: 1px;
    height: 1px;
    overflow: hidden;
  }

  @media (max-width: 560px) {
    dl {
      grid-template-columns: 1fr;
      gap: 2px;
    }

    dd {
      margin: 0 0 10px 22px;
    }
  }
</style>
