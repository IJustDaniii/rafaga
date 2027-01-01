<script lang="ts" module>
  import type { Level } from "./api";

  const VERDICTS: Record<Level, string> = {
    green: "Sin amenazas detectadas",
    yellow: "Con dudas",
    red: "Peligroso",
  };
  const LEVEL_ICON = { green: "check", yellow: "alert", red: "close" } as const;
</script>

<script lang="ts">
  import Icon from "./Icon.svelte";

  let {
    level,
    quarantined,
    expanded = $bindable(),
  }: { level: Level; quarantined: boolean; expanded: boolean } = $props();
</script>

<button class={level} aria-expanded={expanded} onclick={() => (expanded = !expanded)}>
  <Icon name={LEVEL_ICON[level]} size={15} />
  {quarantined ? "En cuarentena" : VERDICTS[level]}
  <span class={["chevron", { expanded }]}><Icon name="chevron" size={14} /></span>
</button>

<style>
  button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-weight: 600;
  }

  .green {
    color: var(--green);
  }

  .yellow {
    color: var(--yellow);
  }

  .red {
    color: var(--red);
  }

  .chevron {
    transition: transform 0.15s;
  }

  .chevron.expanded {
    transform: rotate(180deg);
  }
</style>
