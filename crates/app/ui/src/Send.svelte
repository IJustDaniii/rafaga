<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { api, type ShareState, type Transfer } from "./api";
  import type { Question } from "./Ask.svelte";
  import { bytes, duration, folderName } from "./format";
  import Icon from "./Icon.svelte";
  import Strips from "./Strips.svelte";

  let {
    share,
    refresh,
    fail,
    ask,
  }: {
    share: ShareState;
    refresh: () => Promise<void>;
    fail: (error: unknown) => void;
    ask: (question: Question) => void;
  } = $props();

  let file = $state<string | null>(null);
  let chosen = $state("");
  let adding = $state(false);
  let invite = $state("");
  let code = $state("");
  let copied = $state(false);
  let busy = $state(false);

  const target = $derived(
    share.contacts.find((c) => c.id === chosen) ?? (share.contacts.length === 1 ? share.contacts[0] : null),
  );
  const finished = $derived(share.transfers.some((t) => t.phase !== "pending" && isFinal(t)));

  function isFinal(t: Transfer) {
    return ["done", "rejected", "failed", "cancelled"].includes(t.phase);
  }

  async function pickFile() {
    const picked = await open({ multiple: false, directory: false });
    if (typeof picked === "string") file = picked;
  }

  async function send() {
    if (!file || !target) return;
    try {
      await api.shareSend(target.id, file);
      file = null;
      await refresh();
    } catch (error) {
      fail(error);
    }
  }

  async function createInvite() {
    busy = true;
    copied = false;
    try {
      invite = await api.shareInvite();
    } catch (error) {
      fail(error);
    } finally {
      busy = false;
    }
  }

  async function copyInvite() {
    await navigator.clipboard.writeText(invite);
    copied = true;
  }

  async function join(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    try {
      await api.shareJoin(code);
      code = "";
      adding = false;
      invite = "";
      await refresh();
    } catch (error) {
      fail(error);
    } finally {
      busy = false;
    }
  }

  function removeContact(id: string, name: string) {
    ask({
      title: `¿Quitar a ${name}?`,
      text: "Dejará de poder enviarte archivos y tú a él. Lo que estaba a medias se cancela. Para volver a hablar, haréis falta una invitación nueva.",
      action: "Quitar contacto",
      run: () => api.shareRemove(id).then(refresh, fail),
    });
  }

  function cancel(t: Transfer) {
    const run = () => api.shareCancel(t.id).then(refresh, fail);
    if (t.phase === "pending") return void api.shareAnswer(t.id, false).then(refresh, fail);
    ask({
      title: t.direction === "out" ? "¿Cancelar el envío?" : "¿Cancelar la recepción?",
      text: `${t.name} con ${t.peerName}. Lo recibido hasta ahora se borra.`,
      action: "Cancelar",
      run,
    });
  }

  function segments(t: Transfer): number[] {
    const filled = t.size ? (t.done / t.size) * 80 : 0;
    return Array.from({ length: 80 }, (_, i) => Math.round(Math.min(1, Math.max(0, filled - i)) * 100));
  }

  function status(t: Transfer): string {
    const amount = `${bytes(t.done)} de ${bytes(t.size)}`;
    const speed = t.speed ? ` · ${bytes(t.speed)}/s` : "";
    const left =
      t.speed && t.size > t.done ? ` · quedan ${duration((t.size - t.done) / t.speed)}` : "";
    if (t.direction === "out") {
      switch (t.phase) {
        case "offline":
          return `Esperando a que ${t.peerName} se conecte`;
        case "awaiting":
          return `Esperando respuesta de ${t.peerName}`;
        case "active":
          return `Enviando a ${t.peerName} · ${amount}${speed}${left}`;
        case "done":
          return `Enviado a ${t.peerName} · ${bytes(t.size)}`;
        case "rejected":
          return `${t.peerName} lo rechazó`;
        default:
          return t.error ?? "Cancelado";
      }
    }
    switch (t.phase) {
      case "pending":
        return "";
      case "offline":
        return `Esperando a que ${t.peerName} se conecte · ${amount}`;
      case "active":
        return `Recibiendo de ${t.peerName} · ${amount}${speed}${left}`;
      case "done":
        return `Recibido de ${t.peerName} · está en la lista de descargas`;
      case "rejected":
        return "Lo rechazaste";
      default:
        return t.error ?? "Cancelado";
    }
  }

  const live = (t: Transfer) => t.phase === "active" || t.phase === "offline" || t.phase === "awaiting";
  const failed = (t: Transfer) => t.phase === "failed";
</script>

<main>
  <section class="sender" aria-label="Enviar un archivo">
    {#if share.contacts.length}
      <div class="line">
        <button class="pick" onclick={pickFile} title={file ?? "Elegir el archivo que quieres enviar"}>
          <Icon name="open" size={16} /><span>{file ? folderName(file) : "Elegir archivo"}</span>
        </button>
        {#if share.contacts.length > 1}
          <select bind:value={chosen} aria-label="Enviar a">
            <option value="" disabled>¿A quién?</option>
            {#each share.contacts as contact (contact.id)}
              <option value={contact.id}>{contact.name}</option>
            {/each}
          </select>
        {:else}
          <span class="to">a <strong>{share.contacts[0].name}</strong></span>
        {/if}
        <button class="solid" disabled={!file || !target} onclick={send}>Enviar</button>
      </div>
      <p class="note">
        Va directo a su PC, cifrado y sin subirlo a ninguna web. Puede pesar lo que quieras.
      </p>
    {:else}
      <p class="lead">Envía un archivo a un amigo, directo de tu PC al suyo.</p>
      <p class="note">
        Primero hay que conoceros una vez: crea una invitación y que la pegue en su Ráfaga (hace falta
        la versión 1.2 o posterior).
      </p>
    {/if}
  </section>

  {#if share.transfers.length}
    <section class="transfers" aria-label="Envíos">
      <ul>
        {#each share.transfers as t (t.id)}
          <li>
            <div class="head">
              <div class="name" title={t.name}>
                {#if t.phase === "pending"}
                  <strong>{t.peerName}</strong> quiere enviarte <strong>{t.name}</strong>
                  <span class="size">({bytes(t.size)})</span>
                {:else}
                  {t.name}
                {/if}
              </div>
              <div class="actions">
                {#if t.phase === "pending"}
                  <button class="solid" onclick={() => api.shareAnswer(t.id, true).then(refresh, fail)}>Aceptar</button>
                  <button class="soft" onclick={() => cancel(t)}>Rechazar</button>
                {:else if live(t)}
                  <button class="icon" title="Cancelar" aria-label="Cancelar" onclick={() => cancel(t)}>
                    <Icon name="close" />
                  </button>
                {/if}
              </div>
            </div>
            {#if t.phase === "active" || (t.phase === "offline" && t.done > 0)}
              <Strips segments={segments(t)} label={`Progreso de ${t.name}`} still={t.phase !== "active"} />
            {/if}
            {#if t.phase !== "pending"}
              <div class="status">
                <span class={{ red: failed(t) }}>{status(t)}</span>
                {#if t.relay}
                  <span>Conexión indirecta, por un intermediario: irá más despacio</span>
                {/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      {#if finished}
        <button class="link clear" onclick={() => api.shareClear().then(refresh, fail)}>
          Quitar las terminadas de la lista
        </button>
      {/if}
    </section>
  {/if}
  <section class="friends">
    <div class="title">
      <h2>Amigos</h2>
      <button class="soft" onclick={() => (adding = !adding)} aria-expanded={adding}>
        {adding ? "Cerrar" : "Añadir amigo"}
      </button>
    </div>
    {#if adding}
      <div class="add">
        <div class="step">
          <strong>Quiero invitar a alguien</strong>
          <small>El código sirve una sola vez y caduca en 24 horas.</small>
          {#if invite}
            <div class="code">
              <input readonly value={invite} aria-label="Código de invitación" onfocus={(e) => e.currentTarget.select()} />
              <button class="soft" onclick={copyInvite}>{copied ? "Copiado" : "Copiar"}</button>
            </div>
          {:else}
            <button class="soft" disabled={busy} onclick={createInvite}>Crear invitación</button>
          {/if}
        </div>
        <form class="step" onsubmit={join}>
          <strong>Me han pasado un código</strong>
          <div class="code">
            <input
              bind:value={code}
              placeholder="Pega aquí el código"
              aria-label="Código recibido"
              autocomplete="off"
              spellcheck="false"
            />
            <button class="solid" disabled={busy || !code.trim()}>Añadir</button>
          </div>
        </form>
      </div>
    {/if}
    {#each share.contacts as contact (contact.id)}
      <div class="contact">
        <span class="who">{contact.name}</span>
        <small>{contact.connected ? "Conectado ahora" : ""}</small>
        <button class="link" onclick={() => removeContact(contact.id, contact.name)}>Quitar</button>
      </div>
    {/each}
    <label class="me">
      <span>Tu nombre<small>Así te verán tus amigos</small></span>
      <input
        value={share.name}
        maxlength="40"
        onchange={(e) => void api.shareSetName(e.currentTarget.value).then(refresh, fail)}
      />
    </label>
  </section>

</main>

<style>
  main {
    flex: 1;
    overflow-y: auto;
    padding: 0 24px 24px;
  }

  section {
    max-width: 640px;
    margin: 0 auto;
  }

  .sender {
    padding: 18px 0 20px;
  }

  .line {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .pick {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 8px;
    min-width: 0;
    height: 40px;
    padding: 0 12px;
    border: 1px dashed var(--muted);
    border-radius: 8px;
    color: var(--muted);
  }

  .pick:hover {
    color: var(--ink);
    border-color: var(--ink);
  }

  .pick span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .to {
    white-space: nowrap;
  }

  select,
  input:not([type="checkbox"]) {
    height: 34px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--raised);
  }

  .lead {
    font-size: 16px;
    font-weight: 600;
  }

  .note {
    margin-top: 8px;
    color: var(--muted);
    font-size: 12.5px;
  }

  .title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
  }

  h2 {
    font-size: 15px;
    font-weight: 600;
  }

  .add {
    display: grid;
    gap: 14px;
    margin: 12px 0;
    padding: 16px;
    border-radius: 10px;
    background: var(--raised);
  }

  .step {
    display: grid;
    gap: 6px;
  }

  small {
    display: block;
    color: var(--muted);
    font-size: 12.5px;
  }

  .code {
    display: flex;
    gap: 8px;
  }

  .code input {
    flex: 1;
    min-width: 0;
    background: var(--paper);
    font: 12px/1 "Cascadia Mono", Consolas, monospace;
  }

  .friends {
    padding-top: 6px;
  }

  .contact,
  .me {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 46px;
    border-bottom: 1px solid var(--line);
  }

  .contact .who {
    font-weight: 600;
  }

  .contact small {
    flex: 1;
  }

  .me > span {
    flex: 1;
  }

  .me input {
    width: 180px;
  }

  .transfers {
    padding-bottom: 20px;
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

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
    overflow-wrap: anywhere;
  }

  .name :global(strong),
  li > .head > .name:not(:has(strong)) {
    font-weight: 600;
  }

  .size {
    color: var(--muted);
    white-space: nowrap;
  }

  .actions {
    display: flex;
    gap: 8px;
    margin-right: -7px;
  }

  .head + :global(.strips) {
    margin: 8px 0;
  }

  .status {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 14px;
    margin-top: 4px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .red {
    color: var(--red);
  }

  .clear {
    margin: 16px 0 8px;
    color: var(--muted);
  }
</style>
