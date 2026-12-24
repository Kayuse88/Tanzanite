<script lang="ts">
  import {
    Activity,
    List,
    Workflow,
    ListFilter,
    MoreHorizontal,
    SquareTerminal,
    Box,
    ListChecks,
    Search,
    X,
    ChevronDown
  } from '@lucide/svelte';
  import ResourceIcon from './ResourceIcon.svelte';
  import ResourceActions from './ResourceActions.svelte';
  import Graph from './Graph.svelte';
  import Endpoint from './Endpoint.svelte';
  import { buckets, healthColors, stateClass } from './model';
  import type { Resource, ResourceAction, Telemetry } from './types';

  let {
    resources,
    data,
    start,
    end,
    demo,
    inspect,
    execute,
    overview = false
  }: {
    resources: Resource[];
    data: Telemetry;
    start: number;
    end: number;
    demo: boolean;
    inspect: (r: Resource) => void;
    execute: (resource: Resource, action: ResourceAction) => void;
    overview?: boolean;
  } = $props();
  let graph = $state(false);
  let showFilters = $state(false);
  let query = $state('');
  let kind = $state('');
  let statusFilter = $state('');
  let healthFilter = $state('');
  let order = $state('');
  let ascending = $state(true);
  let filtered = $derived.by(() => {
    const result = resources.filter(
      (r) =>
        (!kind || kind === r.kind) &&
        (!statusFilter || statusFilter === r.state) &&
        (!healthFilter || healthFilter === r.health) &&
        (r.name + ' ' + r.command + ' ' + Object.values(r.endpoints).join(' '))
          .toLowerCase()
          .includes(query.toLowerCase().trim())
    );
    if (order === 'name' || order === 'kind' || order === 'state') {
      const prop = order;
      result.sort((a, b) => a[prop].localeCompare(b[prop]) * (ascending ? 1 : -1));
    }
    return result;
  });
  const columns = [
    ['name', 'Name'],
    ['kind', 'Type'],
    ['state', 'Status']
  ];
  function sort(key: string) {
    ascending = order === key ? !ascending : true;
    order = key;
  }
  let activity = $derived.by(() => {
    const byName = new Map<string, number[]>();
    for (const record of [...data.spans, ...data.logs]) {
      const times = byName.get(record.service) || [];
      times.push('start' in record ? record.start : record.time);
      byName.set(record.service, times);
    }
    return new Map(
      resources.map((r) => {
        const values = buckets(byName.get(r.name) || [], start, end, (t) => t, 28).map((rows) => rows.length);
        return [r.name, { values, peak: Math.max(...values), total: values.reduce((a, b) => a + b, 0) }];
      })
    );
  });
  function reset() {
    query = '';
    kind = '';
    statusFilter = '';
    healthFilter = '';
  }
</script>

<div class="section-line">
  {#if overview}<h2>Resources <span class="count">{filtered.length}</span></h2>{:else}<h1>
      Resources <span class="count">{filtered.length}</span>
    </h1>{/if}
  <div class="actions">
    <button
      class="btn"
      class:active={showFilters}
      aria-expanded={showFilters}
      onclick={() => {
        if (showFilters) reset();
        showFilters = !showFilters;
      }}
    >
      <ListFilter size={15} /><span class="filter-label">Filter</span>
    </button>
    <div class="segments" role="group" aria-label="Resource view">
      <button title="List view" aria-label="List view" aria-pressed={!graph} onclick={() => (graph = false)}
        ><List size={16} /></button
      >
      <button
        title="Dependency graph"
        aria-label="Dependency graph"
        aria-pressed={graph}
        onclick={() => (graph = true)}><Workflow size={16} /></button
      >
    </div>
  </div>
</div>
{#if showFilters}
  <div class="toolbar">
    <label class="search"
      ><Search size={15} /><input
        type="search"
        bind:value={query}
        placeholder="Name, command or endpoint"
        aria-label="Filter resources"
      /></label
    >
    <select bind:value={kind} aria-label="Resource type"
      ><option value="">All types</option>{#each new Set(resources.map((r) => r.kind)) as k}<option value={k}
          >{k}</option
        >{/each}</select
    >
    <select bind:value={statusFilter} aria-label="Resource status"
      ><option value="">All statuses</option>{#each new Set(resources.map((r) => r.state)) as s}<option
          >{s}</option
        >{/each}</select
    >
    {#if healthFilter || resources.some((r) => r.health)}
      <select bind:value={healthFilter} aria-label="Resource health">
        <option value="">All health statuses</option>
        {#each Object.keys(healthColors) as health}<option>{health}</option>{/each}
      </select>
    {/if}
    <button class="icon" title="Clear filters" aria-label="Clear filters" onclick={reset}
      ><X size={16} /></button
    >
  </div>
{/if}
{#if !filtered.length}
  <div class="empty">No matching resources. <button class="link" onclick={reset}>Clear filters</button></div>
{:else if graph}
  <Graph resources={filtered} {inspect} />
{:else}
  <div class="table-box">
    <table class="resources">
      <thead>
        <tr>
          {#each columns as [key, label]}
            <th class={key} aria-sort={order === key ? (ascending ? 'ascending' : 'descending') : 'none'}>
              <button onclick={() => sort(key)}
                >{label}
                {#if order === key}<ChevronDown
                    size={13}
                    style={ascending ? 'transform:rotate(180deg)' : ''}
                  />{/if}
              </button>
            </th>
          {/each}
          <th class="endpoint">Endpoint</th>
          <th class="activity" title="Spans and log records in the selected interval">Activity</th>
          <th class="more">Actions</th>
        </tr>
      </thead>
      <tbody>
        {#each filtered as resource (resource.name)}
          {@const entries = Object.entries(resource.endpoints)}
          {@const series = activity.get(resource.name)}
          <tr>
            <td class="name">
              <button class="identity" onclick={() => inspect(resource)}
                ><ResourceIcon {resource} /><span>{resource.name}</span></button
              >
            </td>
            <td class="kind">
              <div class="type">
                {#if resource.kind === 'container'}<Box
                    size={15}
                  />{:else if resource.kind === 'task'}<ListChecks size={15} />{:else}<SquareTerminal
                    size={15}
                  />{/if}
                {resource.kind}{#if resource.replicas} ×{Object.keys(resource.replicas).length}{/if}
              </div>
            </td>
            <td class="state">
              <span class={'status ' + stateClass(resource)}><i></i>{resource.state}</span>
              {#if resource.health}
                <span class="status health" style:color={healthColors[resource.health]}>
                  <Activity size={12} aria-hidden="true" />{resource.health}
                </span>
              {/if}
            </td>
            <td class="endpoint">
              {#if entries.length}
                <Endpoint name={entries[0][0]} address={entries[0][1]} schemes={resource.endpoint_schemes} {demo} />
                {#if entries.length > 1}<button class="count" onclick={() => inspect(resource)}
                    >+{entries.length - 1}</button
                  >{/if}
              {:else}<span class="faint">—</span>{/if}
            </td>
            <td class="activity">
              {#if series}
                <div class="activity-bars" title={series.total + ' spans and log records'}>
                  {#each series.values as n}
                    <i
                      style:height={n ? Math.max(3, Math.round((23 * n) / series.peak)) + 'px' : '2px'}
                      class:inactive={!n}
                    ></i>
                  {/each}
                </div>
              {/if}
            </td>
            <td class="more">
              <div class="controls">
                <ResourceActions {resource} {execute} compact />
                <button
                  class="icon"
                  aria-label={'Details for ' + resource.name}
                  title="Resource details"
                  onclick={() => inspect(resource)}><MoreHorizontal size={17} /></button
                >
              </div>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}

<style>
  .resources {
    table-layout: fixed;
  }
  .name {
    width: 24%;
  }
  .kind {
    width: 17%;
  }
  .state {
    width: 17%;
  }
  .health {
    display: flex;
    gap: 4px;
    font-size: 11px;
  }
  .endpoint {
    width: 24%;
  }
  .activity {
    width: 15%;
  }
  .more {
    width: 106px;
    padding-left: 0;
    white-space: normal;
  }
  th.more {
    text-align: right;
  }
  .controls {
    position: relative;
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 2px;
  }
  th button,
  .type,
  .identity {
    display: flex;
    align-items: center;
    gap: 7px;
  }
  th button:hover {
    color: var(--pale);
  }
  .type {
    text-transform: capitalize;
    color: #b1b4c6;
    font-size: 12.5px;
  }
  .type :global(svg) {
    color: #85899f;
  }
  tbody tr {
    position: relative;
  }
  .identity {
    font-weight: 515;
    color: #e6e8f4;
    gap: 12px;
    max-width: 100%;
  }
  .identity::after {
    content: '';
    position: absolute;
    inset: 0;
  }
  .identity span {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  td.endpoint,
  .activity-bars {
    position: relative;
    pointer-events: none;
  }
  td.endpoint :global(button),
  td.endpoint :global(a),
  .activity-bars {
    pointer-events: auto;
  }
  .endpoint .count {
    margin-left: 5px;
  }
  .activity-bars {
    display: flex;
    height: 24px;
    width: min(112px, 100%);
    align-items: flex-end;
    gap: 2px;
  }
  .activity-bars i {
    min-width: 1px;
    flex: 1;
    background: #9187f7;
    border-radius: 1px;
    opacity: 0.87;
  }
  .activity-bars .inactive {
    background: #43465a;
  }
  @media (max-width: 1080px) {
    .activity {
      display: none;
    }
    .name,
    .endpoint {
      width: 29%;
    }
    .kind,
    .state {
      width: 19%;
    }
  }
  @media (max-width: 900px) {
    .kind {
      display: none;
    }
    .state {
      width: 22%;
    }
    .name,
    .endpoint {
      width: 34%;
    }
  }
  @media (max-width: 630px) {
    .endpoint,
    .filter-label {
      display: none;
    }
    .name {
      width: auto;
    }
    .state {
      width: 90px;
    }
    .more {
      width: 94px;
    }
    .identity {
      gap: 8px;
    }
  }
</style>
