<script lang="ts" module>
  import type { CheckId, Outcome } from "./api";

  const CHECKS: Record<CheckId, string> = {
    defender: "Microsoft Defender",
    virusTotal: "VirusTotal",
    fileType: "Nombre y tipo",
    archive: "Contenido",
    signature: "Firma digital",
    yara: "Reglas YARA",
  };
  const OUTCOME: Record<Outcome, { icon: "check" | "alert" | "close" | "minus"; text: string }> = {
    ok: { icon: "check", text: "Correcto" },
    skipped: { icon: "minus", text: "Sin comprobar" },
    warning: { icon: "alert", text: "Duda" },
    danger: { icon: "close", text: "Peligro" },
  };
</script>

<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Report } from "./api";
  import Icon from "./Icon.svelte";

  let {
    report,
    sha256 = null,
    openLink,
    children,
  }: {
    report: Report;
    sha256?: string | null;
    openLink?: () => void;
    /** Botones del final. */
    children?: Snippet;
  } = $props();
</script>

<div class="report">
  <dl>
    {#each report.checks as check (check.id)}
      <dt class={check.outcome}>
        <Icon name={OUTCOME[check.outcome].icon} size={15} />
        <span class="sr">{OUTCOME[check.outcome].text}:</span>
        {CHECKS[check.id]}
      </dt>
      <dd>
        {check.detail}
        {#if check.link && openLink}
          <button class="link" onclick={openLink}>Ver informe</button>
        {/if}
      </dd>
    {/each}
    {#if sha256}
      <dt><Icon name="minus" size={15} />SHA-256</dt>
      <dd class="hash">{sha256}</dd>
    {/if}
  </dl>
  {#if children}
    <div class="more">{@render children()}</div>
  {/if}
</div>

<style>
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

  dt.ok {
    color: var(--green);
  }

  dt.warning {
    color: var(--yellow);
  }

  dt.danger {
    color: var(--red);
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

  .more :global(.soft) {
    background: var(--line);
  }

  .more :global(.soft:hover) {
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
