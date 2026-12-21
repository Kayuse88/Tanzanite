<script lang="ts">
  import { ArrowUpRight, Check, Copy } from '@lucide/svelte';
  import { endpointUrl } from './model';
  import type { Resource } from './types';
  let {
    name,
    address,
    schemes,
    demo,
    full = false
  }: {
    name: string;
    address: string;
    schemes?: Resource['endpoint_schemes'];
    demo: boolean;
    full?: boolean;
  } = $props();
  let href = $derived(endpointUrl(name, address, schemes));
  let copied = $state(false);
  async function copy() {
    await navigator.clipboard.writeText(href || address);
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }
</script>

<span class="endpoint">
  {#if href && !demo}
    <a {href} target="_blank" rel="noreferrer" onclick={(event) => event.stopPropagation()}
      >{full ? href : address}<ArrowUpRight size={14} /></a
    >
  {:else}
    <button
      class:sample={demo && href}
      title="Copy endpoint"
      onclick={(event) => {
        event.stopPropagation();
        copy();
      }}
    >
      {full && href ? href : address}
      {#if copied}<Check size={13} color="var(--green)" />{:else if demo && href}<Copy size={12} />{/if}
    </button>
  {/if}
  {#if full && href && !demo}
    <button aria-label="Copy endpoint" onclick={copy}
      >{#if copied}<Check size={14} color="var(--green)" />{:else}<Copy size={14} />{/if}</button
    >
  {/if}
</span>

<style>
  .endpoint,
  a,
  button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font: 12px var(--mono);
    color: #b6bacd;
  }
  .endpoint {
    gap: 10px;
  }
  a,
  .sample {
    color: var(--accent);
  }
  a:hover,
  button:hover {
    color: white;
  }
  button :global(svg) {
    opacity: 0.72;
  }
</style>
