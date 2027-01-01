<script lang="ts" module>
  import type { Found } from "./api";

  interface Slot {
    key: number;
    text: string;
    state: "empty" | "looking" | "ready" | "error";
    found: Found | null;
    /** Ya estaba en el PC: `text` es su ruta. */
    local: boolean;
    error: string;
  }

  const MAX = 500;
  let nextKey = 0;
  const empty = (): Slot => ({
    key: nextKey++,
    text: "",
    state: "empty",
    found: null,
    local: false,
    error: "",
  });
  const blank = () => ({
    slots: [empty(), empty()],
    /** El usuario ha dicho cuántas son. */
    counted: false,
    dir: null as string | null,
    password: "",
  });
  /** Fuera del componente para no perder lo pegado al cambiar de pestaña. */
  const draft = $state(blank());

  /** Enlaces que se preguntan a la vez: muchos de golpe, y Mega los rechaza. */
  const LOOKUPS = 3;
  let running = 0;
  const queue: (() => void)[] = [];

  async function inspect(url: string): Promise<Found[]> {
    if (running >= LOOKUPS) await new Promise<void>((resolve) => queue.push(resolve));
    else running += 1;
    try {
      return await api.partsInspect(url);
    } finally {
      const next = queue.shift();
      if (next) next();
      else running -= 1;
    }
  }
</script>

<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { api, type Download, type PartSet } from "./api";
  import type { Question } from "./Ask.svelte";
  import { bytes, folderName, partLinks } from "./format";
  import Icon from "./Icon.svelte";
  import PartCard from "./PartCard.svelte";

  let {
    items,
    sets,
    folder,
    act,
    ask,
    pick,
  }: {
    items: Download[];
    sets: PartSet[];
    /** Carpeta de descargas de los ajustes. */
    folder: string;
    act: (action: Promise<unknown>) => void;
    ask: (question: Question) => void;
    pick: (from: string) => Promise<string | null>;
  } = $props();

  let title = $state("");
  let mismatch = $state("");
  let busy = $state(false);

  const dir = $derived(draft.dir ?? folder);
  const ready = $derived(
    draft.slots.every((slot) => slot.state === "ready")
      ? draft.slots.flatMap((slot) => slot.found ?? [])
      : null,
  );
  /** Todas están ya en el PC: no hay nada que descargar. */
  const onPc = $derived(!!ready && draft.slots.every((slot) => slot.local));
  const names = $derived(JSON.stringify(ready?.map((found) => found.name) ?? []));
  const size = $derived(ready?.reduce((sum, found) => sum + (found.size ?? 0), 0) ?? 0);
  const summary = $derived(
    `${title ? "· " : ""}${ready?.length === 1 ? "1 parte" : `${ready?.length} partes`}` +
      (!size
        ? ""
        : onPc
          ? ` · ${bytes(size)}. Hace falta sitio para lo que salga de juntarlas. Tus archivos no se tocan.`
          : ` · ${bytes(size)}. Necesitarás más o menos el doble libre en el disco: las partes y lo que sale de juntarlas.`),
  );
  const detected = $derived(draft.slots.filter((slot) => slot.state === "ready").length);
  const spanned = $derived(ready?.some((found) => /\.z\d\d$/i.test(found.name)) ?? false);

  // Con todos los nombres se sabe cómo se llama y si falta alguna por en medio.
  $effect(() => {
    const asked = names;
    title = "";
    mismatch = "";
    const list: string[] = JSON.parse(asked);
    if (!list.length) return;
    api.partsTitle(list).then(
      (name) => {
        if (asked === names) title = name;
      },
      (error) => {
        if (asked === names) mismatch = String(error);
      },
    );
  });

  function resize(count: number) {
    if (!Number.isFinite(count)) return;
    count = Math.min(MAX, Math.max(1, Math.round(count)));
    draft.counted = true;
    while (draft.slots.length < count) draft.slots.push(empty());
    // Al reducir solo se quitan las vacías: un enlace pegado no desaparece solo.
    for (let i = draft.slots.length - 1; i >= 0 && draft.slots.length > count; i -= 1) {
      if (!draft.slots[i].text.trim()) draft.slots.splice(i, 1);
    }
  }

  /** La primera casilla libre desde `from`; si no quedan, una nueva. */
  function free(from: number): Slot | null {
    const after = draft.slots.findIndex((slot, i) => i >= from && !slot.text.trim());
    const index = after >= 0 ? after : draft.slots.findIndex((slot) => !slot.text.trim());
    if (index >= 0) return draft.slots[index];
    if (draft.slots.length >= MAX) return null;
    draft.slots.push(empty());
    return draft.slots[draft.slots.length - 1];
  }

  function fill(urls: string[], from = 0) {
    const known = new Set(draft.slots.map((slot) => slot.text.trim()));
    for (const url of urls) {
      if (known.has(url)) continue;
      known.add(url);
      const slot = free(from);
      if (!slot) return;
      slot.text = url;
      void look(slot);
    }
  }

  async function look(slot: Slot) {
    if (slot.local) return;
    const text = slot.text.trim();
    slot.found = null;
    slot.error = "";
    if (!text) {
      slot.state = "empty";
      return;
    }
    const url = partLinks(text)[0];
    if (!url) {
      slot.state = "error";
      slot.error = "Esto no es un enlace";
      return;
    }
    slot.state = "looking";
    const current = () => slot.text.trim() === text && draft.slots.some((s) => s.key === slot.key);
    try {
      const files = await inspect(url);
      if (!current()) return;
      if (!files.length) throw "Esa carpeta está vacía";
      const others = draft.slots.filter((s) => s.key !== slot.key);
      const [first, ...rest] = files.filter((file) => !others.some((s) => s.found?.url === file.url));
      if (!first) throw "Ya lo tienes puesto en otra casilla";
      take(slot, first);
      // Una carpeta de Mega trae varias: cada archivo, en su casilla.
      const index = draft.slots.findIndex((s) => s.key === slot.key);
      for (const file of rest) {
        const next = free(index);
        if (!next) return;
        take(next, file);
      }
    } catch (error) {
      if (!current()) return;
      slot.state = "error";
      slot.error = String(error);
    }
  }

  function take(slot: Slot, file: Found) {
    slot.text = file.url;
    slot.found = file;
    slot.state = "ready";
    slot.error = "";
  }

  /** Con elegir una basta: las demás de su carpeta se encuentran solas. */
  async function fromPc() {
    const picked = await open({ multiple: true, directory: false, title: "Elige las partes" });
    const paths = typeof picked === "string" ? [picked] : picked;
    if (!paths?.length) return;
    const action = api.partsLocal(paths);
    act(action);
    const files = await action.catch(() => []);
    for (const file of files) {
      if (draft.slots.some((slot) => slot.local && slot.text === file.path)) continue;
      const slot = free(0);
      if (!slot) return;
      take(slot, { url: file.path, name: file.name, size: file.size });
      slot.local = true;
    }
    // Si no dijo cuántas son, son las que hay.
    const filled = draft.slots.filter((slot) => slot.text.trim());
    if (!draft.counted && filled.length && filled.every((slot) => slot.local)) draft.slots = filled;
  }

  function paste(event: ClipboardEvent, index: number) {
    const urls = partLinks(event.clipboardData?.getData("text") ?? "");
    const slot = draft.slots[index];
    if (!urls.length || (urls.length === 1 && slot.text.trim())) return;
    event.preventDefault();
    fill(urls, index);
  }

  /** Lo escrito se mira al salir de la casilla; lo pegado, en cuanto llega. */
  function typed(event: Event, slot: Slot) {
    if (event instanceof InputEvent && event.inputType === "insertFromPaste") void look(slot);
  }

  /** Ctrl+V sirve en cualquier parte de la pestaña. */
  function pasteAnywhere(event: ClipboardEvent) {
    if (event.defaultPrevented || event.target instanceof HTMLInputElement) return;
    if (document.querySelector("dialog[open]")) return;
    fill(partLinks(event.clipboardData?.getData("text") ?? ""));
  }

  function clear() {
    Object.assign(draft, blank());
  }

  async function create(event: SubmitEvent) {
    event.preventDefault();
    if (!ready || mismatch) return;
    busy = true;
    const files = draft.slots.filter((slot) => slot.local).map((slot) => slot.text);
    const links = draft.slots.flatMap((slot) => (slot.local ? [] : (slot.found ?? [])));
    const action = api.partsCreate(links, files, title, draft.dir, draft.password || null);
    act(action);
    try {
      await action;
      clear();
    } catch {
      // `act` ya enseña el error; los enlaces se quedan para corregirlos.
    } finally {
      busy = false;
    }
  }

  async function choose() {
    const chosen = await pick(dir);
    if (chosen) draft.dir = chosen;
  }
</script>

<svelte:window onpaste={pasteAnywhere} />

<main>
  <form onsubmit={create} autocomplete="off">
    <div class="count">
      <label for="count">¿Cuántas partes son?</label>
      <div class="stepper">
        <button
          type="button"
          aria-label="Una parte menos"
          disabled={draft.slots.length <= 1}
          onclick={() => resize(draft.slots.length - 1)}>−</button
        >
        <input
          id="count"
          inputmode="numeric"
          value={draft.slots.length}
          onchange={(e) => {
            resize(Number(e.currentTarget.value));
            e.currentTarget.value = String(draft.slots.length);
          }}
        />
        <button type="button" aria-label="Una parte más" onclick={() => resize(draft.slots.length + 1)}
          >+</button
        >
      </div>
    </div>
    <p class="note">
      Pega el enlace de Mega de cada parte. Puedes pegarlos todos de golpe, o el de la carpeta entera:
      se reparten solos.
    </p>
    <div class="own">
      <button type="button" class="soft" onclick={fromPc}>Elegir las que ya tengo en el PC</button>
      <span>Elige una y encuentra las demás de su carpeta.</span>
    </div>

    <ol>
      {#each draft.slots as slot, i (slot.key)}
        <li>
          <span class="number">{i + 1}</span>
          <div class="field">
            <input
              bind:value={slot.text}
              readonly={slot.local}
              title={slot.local ? slot.text : undefined}
              aria-label={slot.local ? `Archivo de la parte ${i + 1}` : `Enlace de la parte ${i + 1}`}
              aria-invalid={slot.state === "error"}
              aria-describedby={`slot-${slot.key}`}
              placeholder="https://mega.nz/file/…"
              spellcheck="false"
              onpaste={(e) => paste(e, i)}
              oninput={(e) => typed(e, slot)}
              onchange={() => void look(slot)}
            />
            <small id={`slot-${slot.key}`} class={{ red: slot.state === "error" }} aria-live="polite">
              {#if slot.state === "looking"}
                Buscando el archivo…
              {:else if slot.state === "error"}
                {slot.error}
              {:else if slot.found}
                <strong>{slot.found.name}</strong>
                {#if slot.found.size !== null}· {bytes(slot.found.size)}{/if}
                {#if slot.local}· en tu PC{/if}
              {/if}
            </small>
          </div>
          {#if slot.state === "error"}
            <button type="button" class="link" onclick={() => void look(slot)}>Reintentar</button>
          {/if}
          {#if draft.slots.length > 1}
            <button
              type="button"
              class="icon"
              title="Quitar esta parte"
              aria-label={`Quitar la parte ${i + 1}`}
              onclick={() => draft.slots.splice(i, 1)}
            >
              <Icon name="close" size={16} />
            </button>
          {/if}
        </li>
      {/each}
    </ol>

    <div class="options">
      <button type="button" class="where" title={dir} onclick={choose}>
        <Icon name="folder" size={16} /><span>{folderName(dir)}</span>
      </button>
      <input
        class="password"
        type="password"
        autocomplete="new-password"
        bind:value={draft.password}
        aria-label="Contraseña del comprimido, si tiene"
        placeholder="Contraseña, si tiene"
      />
      <button class="solid" disabled={!ready || !!mismatch || busy}
        >{onPc ? "Juntar" : "Descargar y juntar"}</button
      >
    </div>

    {#if mismatch}
      <p class="note red" role="alert">{mismatch}. Revisa las partes.</p>
    {:else if ready}
      <p class="note">
        {#if title}<strong>{title}</strong>{/if}
        {summary}
      </p>
      {#if spanned}
        <p class="note">
          Ráfaga no sabe juntar estas partes (.z01, .z02… y .zip), solo descargarlas: abre el .zip con
          7-Zip o WinRAR.
        </p>
      {/if}
    {:else if detected}
      <p class="note">{detected} de {draft.slots.length} partes detectadas</p>
    {/if}
  </form>

  {#if sets.length}
    <ul>
      {#each sets as set (set.id)}
        <PartCard {set} {items} {act} {ask} />
      {/each}
    </ul>
  {/if}
</main>

<style>
  main {
    flex: 1;
    overflow-y: auto;
    padding: 0 24px 24px;
  }

  form {
    padding: 18px 0 20px;
    border-bottom: 1px solid var(--line);
  }

  .count {
    display: flex;
    align-items: center;
    gap: 14px;
  }

  label {
    font-size: 16px;
    font-weight: 600;
  }

  .stepper {
    display: flex;
    border-radius: 8px;
    background: var(--raised);
  }

  .stepper button {
    width: 34px;
    height: 34px;
    border-radius: 8px;
    font-size: 17px;
  }

  .stepper button:hover {
    background: var(--line);
  }

  .stepper input {
    width: 44px;
    border: 0;
    background: none;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: center;
  }

  .note {
    margin-top: 10px;
    color: var(--muted);
    font-size: 12.5px;
  }

  .own {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    margin-top: 12px;
    color: var(--muted);
    font-size: 12.5px;
  }

  .note strong {
    color: var(--ink);
  }

  ol,
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  ol {
    margin: 12px 0 16px;
  }

  li {
    display: flex;
    align-items: start;
    gap: 10px;
  }

  .number {
    min-width: 20px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
    line-height: 34px;
    text-align: right;
  }

  .field {
    flex: 1;
    min-width: 0;
  }

  .field input {
    width: 100%;
    height: 34px;
    padding: 0;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: none;
    text-overflow: ellipsis;
    outline: 0;
  }

  .field input:focus {
    border-color: var(--ink);
  }

  input::placeholder {
    color: var(--muted);
  }

  small {
    display: block;
    min-height: 22px;
    padding-top: 2px;
    color: var(--muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  small strong {
    color: var(--ink);
    font-weight: 600;
  }

  li > .link {
    line-height: 34px;
  }

  .options {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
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
    max-width: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .password {
    flex: 1;
    min-width: 150px;
    height: 34px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--raised);
  }

  .red {
    color: var(--red);
  }
</style>
