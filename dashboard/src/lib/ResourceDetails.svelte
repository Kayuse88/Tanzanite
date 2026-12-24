<script lang="ts">
  import { ArrowRight, Star, SquareTerminal, Logs, Waypoints, ChartSpline } from '@lucide/svelte';
  import type { Snippet } from 'svelte';
  import type { Resource, ResourceAction } from './types';
  import { healthColors, stateClass, type Navigate } from './model';
  import Modal from './Modal.svelte';
  import Endpoint from './Endpoint.svelte';
  import ResourceIcon from './ResourceIcon.svelte';
  import ResourceActions from './ResourceActions.svelte';

  let {
    resource,
    demo,
    close,
    navigate,
    pinned,
    pin,
    resources,
    inspect,
    execute,
    children
  }: {
    resource: Resource;
    demo: boolean;
    close: () => void;
    navigate: Navigate;
    pinned: boolean;
    pin: () => void;
    resources: Resource[];
    inspect: (r: Resource) => void;
    execute: (resource: Resource, action: ResourceAction) => void;
    children: Snippet;
  } = $props();
  const links = [
    ['Console logs', SquareTerminal],
    ['Structured logs', Logs],
    ['Traces', Waypoints],
    ['Metrics', ChartSpline]
  ] as const;
</script>

<Modal title="Resource details" drawer {close}>
  <div class="section-line">
    <h2><ResourceIcon {resource} size={22} />{resource.name}</h2>
    <button class="icon" aria-label={pinned ? 'Unpin' : 'Pin'} title={pinned ? 'Unpin' : 'Pin'} onclick={pin}
      ><Star size={18} fill={pinned ? 'var(--accent)' : 'none'} /></button
    >
  </div>
  <ResourceActions {resource} {execute} />
  {@render children()}
  <dl>
    {#if resource.replicas}
      <dt>Replicas</dt>
      <dd>
        {#each Object.entries(resource.replicas) as [name, state]}
          <div>{name} · {state}</div>
        {/each}
      </dd>
    {/if}
    <dt>Status</dt>
    <dd><span class={'status ' + stateClass(resource)}><i></i>{resource.state}</span></dd>
    {#if resource.health}
      <dt>Health</dt>
      <dd>
        <span class="status" style:color={healthColors[resource.health]}><i></i>{resource.health}</span>
        {#if resource.health_message}<div>{resource.health_message}</div>{/if}
      </dd>
    {/if}
    <dt>Type</dt>
    <dd>{resource.kind}</dd>
    {#if resource.command}<dt>{resource.kind === 'container' ? 'Image' : 'Executable'}</dt>
      <dd><code>{resource.command}</code></dd>{/if}
    {#if resource.lifetime}<dt>Lifetime</dt>
      <dd>{resource.lifetime}</dd>{/if}
    {#if resource.pid}<dt>Process ID</dt>
      <dd><code>{resource.pid}</code></dd>{/if}
    {#if resource.message}<dt>Message</dt>
      <dd>{resource.message}</dd>{/if}
    {#each Object.entries(resource.endpoints) as [name, address]}
      <dt>{name.toUpperCase()}</dt>
      <dd><Endpoint {name} {address} schemes={resource.endpoint_schemes} {demo} full /></dd>
    {/each}
  </dl>
  {#each ['Depends on', 'Used by'] as heading, i}
    {@const related = resources.filter((r) =>
      i ? r.dependencies?.includes(resource.name) : resource.dependencies?.includes(r.name)
    )}
    {#if related.length}
      <h3>{heading}</h3>
      {#each related as r}
        <button class="menu-line" onclick={() => inspect(r)}
          ><ResourceIcon resource={r} size={16} />{r.name}<ArrowRight size={14} /></button
        >
      {/each}
    {/if}
  {/each}
  <h3>Observability</h3>
  {#each links as [label, Icon]}
    <button class="menu-line" onclick={() => navigate(label, resource.name)}
      ><Icon size={16} />{label}<ArrowRight size={14} /></button
    >
  {/each}
</Modal>
