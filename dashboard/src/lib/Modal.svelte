<script lang="ts">
  import { onMount, type Snippet } from 'svelte';
  import { X } from '@lucide/svelte';
  let {
    title,
    close,
    drawer = false,
    children
  }: { title: string; close: () => void; drawer?: boolean; children: Snippet } = $props();
  let dialog: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    return () => dialog.close();
  });
</script>

<dialog
  bind:this={dialog}
  class:drawer
  aria-label={title}
  oncancel={close}
  onclick={(event) => {
    if (event.target === dialog) close();
  }}
>
  <div class="sheet">
    <div class="modal-heading">
      <h2>{title}</h2>
      <button class="icon" aria-label="Close" onclick={close}><X size={17} /></button>
    </div>
    {@render children()}
  </div>
</dialog>

<style>
  dialog {
    color: var(--pale);
    width: min(480px, 94vw);
    max-height: 86dvh;
    background: var(--surface);
    margin: auto;
    border: 1px solid #2c2f3e;
    padding: 0;
    border-radius: 13px;
    box-shadow: 0 24px 90px #0009;
    outline: none;
  }
  dialog::backdrop {
    background: #02030998;
    backdrop-filter: blur(2px);
  }
  .drawer {
    width: min(550px, 97vw);
    height: 100dvh;
    max-height: 100dvh;
    margin: 0 0 0 auto;
    border-radius: 0;
    border-width: 0 0 0 1px;
  }
  .sheet {
    padding: 20px 22px 25px;
    min-height: 100%;
  }
  .modal-heading {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 17px;
  }
  .drawer .modal-heading {
    padding-bottom: 16px;
    border-bottom: 1px solid var(--line);
  }
</style>
