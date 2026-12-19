<script lang="ts" module>
  export interface Question {
    title: string;
    text: string;
    action: string;
    run: () => void;
  }
</script>

<script lang="ts">
  let { question, close }: { question: Question; close: () => void } = $props();
  let dialog: HTMLDialogElement;
  $effect(() => dialog.showModal());
</script>

<dialog bind:this={dialog} onclose={close} aria-labelledby="ask-title">
  <h2 id="ask-title">{question.title}</h2>
  <p>{question.text}</p>
  <div>
    <button class="soft" onclick={() => dialog.close()}>Cancelar</button>
    <button
      class="solid"
      onclick={() => {
        question.run();
        dialog.close();
      }}>{question.action}</button
    >
  </div>
</dialog>

<style>
  dialog {
    width: min(420px, calc(100vw - 40px));
    padding: 22px;
    border: 1px solid var(--line);
    border-radius: 14px;
    background: var(--paper);
    color: var(--ink);
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 0.35);
  }

  h2 {
    font-size: 16px;
    font-weight: 600;
  }

  p {
    margin: 8px 0 20px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }

  div {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
