<script lang="ts">
  /** El archivo entero de izquierda a derecha: cada tira cae según se completa su parte. */
  let { segments, label, still }: { segments: number[]; label: string; still: boolean } = $props();
  const percent = $derived(
    segments.length ? segments.reduce((sum, s) => sum + s, 0) / segments.length : 0,
  );
</script>

<div
  class={["strips", { still }]}
  role="progressbar"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={Math.round(percent)}
>
  {#each segments as value, i (i)}
    <i style:--fill={value / 100}></i>
  {/each}
</div>

<style>
  .strips {
    display: flex;
    gap: 2px;
    height: 18px;
  }

  i {
    flex: 1;
    min-width: 1px;
    border-radius: 2px;
    background: var(--track);
    overflow: hidden;
  }

  i::after {
    content: "";
    display: block;
    height: 100%;
    background: var(--ink);
    transform: scaleY(var(--fill));
    transform-origin: top;
    transition: transform 0.25s linear;
  }

  .still i::after {
    background: var(--muted);
  }
</style>
