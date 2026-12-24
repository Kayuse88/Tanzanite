<script lang="ts">
  import { LoaderCircle, Play, RotateCw, Square, Terminal } from '@lucide/svelte';
  import type { Resource, ResourceAction, LifecycleAction } from './types';
  import Modal from './Modal.svelte';

  let {
    resource,
    execute,
    compact = false
  }: {
    resource: Resource;
    execute: (resource: Resource, action: ResourceAction) => void;
    compact?: boolean;
  } = $props();
  const commands = {
    start: { label: 'Start', icon: Play },
    stop: { label: 'Stop', icon: Square },
    restart: { label: 'Restart', icon: RotateCw }
  };
  let confirm = $state<LifecycleAction>();
  let changing = $derived(/^(Starting|Stopping|Restarting)$/.test(resource.state));

  function request(action: LifecycleAction) {
    if (resource.kind === 'container' && action !== 'stop') confirm = action;
    else execute(resource, action);
  }
</script>

{#if resource.actions.length || changing || resource.executing}
  <div class="actions" class:compact role="group" aria-label={'Controls for ' + resource.name}>
    {#each resource.actions as action}
      {@const command = commands[action]}
      {@const label = command.label + ' ' + resource.name}
      <button
        class={compact ? 'icon' : 'btn'}
        class:stop={action === 'stop'}
        class:start={action === 'start'}
        title={label}
        aria-label={label}
        onclick={() => request(action)}
      >
        <command.icon size={15} />
        {#if !compact}{command.label}{/if}
      </button>
    {:else}
      <span role="status" aria-label={resource.state + ' ' + resource.name}>
        <LoaderCircle class="spin" size={15} />
        {#if !compact}{resource.executing || resource.state}…{/if}
      </span>
    {/each}
  </div>
{/if}

{#if !compact && resource.commands?.length}
  <section aria-label="Custom commands" class="custom">
    <h3>Commands</h3>
    <div class="actions">
      {#each resource.commands as command}
        <button class="btn" onclick={() => execute(resource, { command })}>
          <Terminal size={14} />{command}
        </button>
      {/each}
    </div>
  </section>
{/if}

{#if confirm}
  {@const action = confirm}
  {@const label = commands[action].label}
  <Modal title={label + ' container?'} close={() => (confirm = undefined)}>
    <p>
      {label} <strong>{resource.name}</strong>? Recreating the container can discard data stored in its
      writable layer. Other resources will keep running.
    </p>
    <div class="actions confirm">
      <button class="btn" onclick={() => (confirm = undefined)}>Cancel</button>
      <button
        class="btn danger"
        disabled={!resource.actions.includes(action)}
        onclick={() => {
          execute(resource, action);
          confirm = undefined;
        }}>{label} container</button
      >
    </div>
  </Modal>
{/if}

<style>
  .custom { margin: 16px 0; }
  .custom h3 { font-size: 12px; color: var(--muted); margin: 0 0 8px; }
  .custom .actions { flex-wrap: wrap; }
  .compact {
    gap: 2px;
  }
  button {
    pointer-events: auto;
  }
  button:hover {
    color: var(--accent);
  }
  button.stop:hover {
    color: var(--red);
  }
  button.start {
    color: var(--green);
  }
  button :global(svg) {
    color: inherit;
  }
  span {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    min-width: 28px;
    height: 32px;
    color: var(--amber);
    font-size: 12.5px;
  }
</style>
