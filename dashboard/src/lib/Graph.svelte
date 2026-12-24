<script lang="ts">
  import Icon from './ResourceIcon.svelte';
  import { download, healthColors, mermaid, stateClass } from './model';
  import type { Resource } from './types';

  let { resources, inspect }: { resources: Resource[]; inspect: (resource: Resource) => void } = $props();

  type Point = { x: number; y: number };

  function layout(rows: Resource[], available: number) {
    const names = new Set(rows.map((r) => r.name));
    const outgoing = new Map(
      rows.map((r) => [r.name, [...new Set(r.dependencies)].filter((id) => names.has(id))])
    );
    const edges = [...outgoing].flatMap(([source, targets]) => targets.map((target) => ({ source, target })));
    const connected = new Set(edges.flatMap((e) => [e.source, e.target]));
    const isolated = rows.filter((r) => !connected.has(r.name));

    // Place each resource one column before its deepest dependency. A back
    // edge to the active path is routed around the graph instead of recursing.
    const depth = new Map<string, number>();
    function rank(name: string): number {
      if (depth.has(name)) return depth.get(name)!;
      depth.set(name, -1);
      const level = Math.max(0, ...outgoing.get(name)!.map((id) => rank(id) + 1));
      depth.set(name, level);
      return level;
    }
    const columns: Resource[][] = [];
    for (const row of rows) {
      if (connected.has(row.name)) (columns[rank(row.name)] ??= []).push(row);
    }
    columns.reverse();

    // Reduce crossings by aligning neighbors, first upstream then downstream.
    const incoming = new Map(rows.map((r) => [r.name, [] as string[]]));
    for (const { source, target } of edges) incoming.get(target)!.push(source);
    for (const neighbors of [outgoing, incoming]) {
      const order = new Map<string, number>();
      for (const col of columns) col.forEach((r, index) => order.set(r.name, index));
      const scores = new Map<string, number>();
      for (const [name, adjacent] of neighbors) {
        if (adjacent.length) {
          scores.set(name, adjacent.reduce((total, id) => total + order.get(id)!, 0) / adjacent.length);
        }
      }
      const score = (r: Resource) => scores.get(r.name) ?? order.get(r.name)!;
      for (const col of columns) col.sort((a, b) => score(a) - score(b));
    }

    // Switch to a top-down diagram on small screens. Work in the direction
    // of the arrows first, then transpose both the cards and the SVG paths.
    const vertical = available < 720 && columns.length > 0;
    const cardWidth = vertical ? Math.max(116, Math.min(144, Math.floor((available - 44) / 3))) : 198;
    const cardHeight = vertical ? 80 : 68;
    const length = vertical ? cardHeight : cardWidth,
      breadth = vertical ? cardWidth : cardHeight;
    const gap = vertical ? 64 : 122,
      pitch = breadth + (vertical ? 12 : 48);
    const along = columns.length ? columns.length * (length + gap) - gap : 0;
    const across = Math.max(0, ...columns.map((col) => (col.length - 1) * pitch + breadth));
    const networkWidth = vertical ? across : along,
      networkHeight = vertical ? along : across;
    const perRow = Math.min(4, Math.max(1, Math.floor((available - 32) / (cardWidth + 20))));
    const width = Math.max(networkWidth, Math.min(perRow, isolated.length) * (cardWidth + 20) - 20);
    const gridTop = networkHeight ? networkHeight + 48 : 0;
    const height = isolated.length
      ? gridTop + Math.ceil(isolated.length / perRow) * (cardHeight + 20) - 20
      : networkHeight;
    const points = new Map<string, Point>();
    columns.forEach((col, i) =>
      col.forEach((r, j) => {
        const x = i * (length + gap);
        const y = (across - breadth) / 2 + (j - (col.length - 1) / 2) * pitch;
        points.set(r.name, { x: (width - networkWidth) / 2 + (vertical ? y : x), y: vertical ? x : y });
      })
    );
    isolated.forEach((r, i) => {
      const rowSize = Math.min(perRow, isolated.length - (i - (i % perRow)));
      points.set(r.name, {
        x: (width - cardWidth) / 2 + ((i % perRow) - (rowSize - 1) / 2) * (cardWidth + 20),
        y: gridTop + Math.floor(i / perRow) * (cardHeight + 20)
      });
    });
    const anchor = (name: string) => {
      const { x, y } = points.get(name)!;
      return { x: vertical ? y : x, y: (vertical ? x : y) + breadth / 2 };
    };
    const links = edges.map((e) => ({
      ...e,
      path: connect(anchor(e.source), anchor(e.target), length, gap)
    }));
    return { width, height, points, links, cardWidth, cardHeight, vertical };
  }

  function connect(from: Point, to: Point, length: number, gap: number) {
    const x = from.x + length,
      y = from.y;
    const end = to.x - 2,
      bottom = to.y;
    const path =
      to.x - x === gap
        ? `C ${x + gap * 0.56} ${y}, ${end - gap * 0.56} ${bottom}, ${end} ${bottom}`
        : `h 12 q 12 0 12 -12 V -8 q 0 -12 -12 -12 H ${end - 12}
         q -12 0 -12 12 V ${bottom - 12} q 0 12 12 12 H ${end}`;
    return `M ${x} ${y} ${path} m -5 -4 l 5 4 -5 4`;
  }

  let viewport: HTMLDivElement;
  let width = $state(1000),
    height = $state(500);
  let graph = $derived(layout(resources, width));
  let fit = $derived(
    Math.min(
      1,
      Math.max(1, width - (graph.vertical ? 20 : 64)) / graph.width,
      Math.max(1, height - 92) / graph.height
    )
  );
  let scale = $derived(Math.max(0.75, fit));
  let scaledWidth = $derived(graph.width * scale);
  let scaledHeight = $derived(graph.height * scale);
  let hover = $state(''),
    focus = $state('');
  let active = $derived(hover || focus);
  let drag = $state<Point>();

  // Reserve half a viewport of scroll space on each side so even a small
  // graph can be panned. Only recenter on size changes, not status refreshes.
  function center() {
    viewport.scrollLeft = scaledWidth / 2;
    viewport.scrollTop = scaledHeight / 2;
  }
  $effect(center);

  function start(event: PointerEvent) {
    if (event.pointerType === 'touch' || event.button !== 0 || (event.target as Element).closest('button'))
      return;
    viewport.setPointerCapture(event.pointerId);
    drag = { x: viewport.scrollLeft + event.clientX, y: viewport.scrollTop + event.clientY };
  }

  function move(event: PointerEvent) {
    if (!drag || !viewport.hasPointerCapture(event.pointerId)) return;
    viewport.scrollLeft = drag.x - event.clientX;
    viewport.scrollTop = drag.y - event.clientY;
  }
</script>

<div class="graph" class:compact={graph.vertical}>
  <div
    class="viewport"
    role="region"
    aria-label="Resource dependencies"
    bind:this={viewport}
    bind:clientWidth={width}
    bind:clientHeight={height}
    class:dragging={drag}
    onpointerdown={start}
    onpointermove={move}
    onlostpointercapture={() => (drag = undefined)}
  >
    <div
      class="paper"
      style:width={`calc(100% + ${scaledWidth}px)`}
      style:height={`calc(100% + ${scaledHeight}px)`}
    >
      <div
        class="diagram"
        style:width="{graph.width}px"
        style:height="{graph.height}px"
        style:transform={`translate(-50%, -50%) scale(${scale})`}
      >
        <svg width={graph.width} height={graph.height} aria-hidden="true">
          <g transform={graph.vertical ? 'matrix(0 1 1 0 0 0)' : undefined}>
            {#each graph.links as link}
              {@const highlight = active === link.source || active === link.target}
              <path d={link.path} class:highlight class:dim={active && !highlight} />
            {/each}
          </g>
        </svg>
        {#each resources as resource (resource.name)}
          {@const point = graph.points.get(resource.name)!}
          {@const label = [resource.name, resource.kind, resource.state, resource.health]
            .filter(Boolean)
            .join(', ')}
          <button
            class="node"
            style:left="{point.x}px"
            style:top="{point.y}px"
            style:width="{graph.cardWidth}px"
            style:height="{graph.cardHeight}px"
            title={label}
            aria-label={resource.dependencies?.length
              ? `${label}. Depends on ${resource.dependencies.join(', ')}`
              : label}
            onmouseenter={() => (hover = resource.name)}
            onmouseleave={() => (hover = '')}
            onfocus={() => (focus = resource.name)}
            onblur={() => (focus = '')}
            onclick={() => inspect(resource)}
          >
            <span class="symbol"><Icon {resource} size={18} /></span>
            <span class="label">
              <strong>{resource.name}</strong>
              <span class="metadata">
                <i class={stateClass(resource)}></i>{resource.state}<span>·</span>
                {#if resource.health}
                  <span style:color={healthColors[resource.health]}>{resource.health}</span>
                {:else}
                  {resource.kind}
                {/if}
              </span>
            </span>
          </button>
        {/each}
      </div>
    </div>
  </div>
  {#if graph.links.length}
    <span class="legend">
      <svg width="24" height="12" aria-hidden="true"><path d="M1 6h21m-5 -4 5 4 -5 4" /></svg>
      Depends on
    </span>
  {/if}
  <button class="btn export" title="Download the visible graph as Mermaid"
    onclick={() => download(mermaid(resources), 'tanzanite.mmd')}>Export Mermaid</button>
  <div class="zoom">
    <button aria-label="Zoom out" disabled={scale <= 0.3} onclick={() => (scale = Math.max(0.3, scale - 0.1))}
      >−</button
    >
    <button
      aria-label="Fit graph to view"
      title="Fit to view"
      onclick={() => {
        scale = fit;
        center();
      }}
    >
      {Math.round(scale * 100)}%
    </button>
    <button aria-label="Zoom in" disabled={scale >= 1.6} onclick={() => (scale = Math.min(1.6, scale + 0.1))}
      >+</button
    >
  </div>
</div>

<style>
  .export { position: absolute; top: 14px; right: 14px; font-size: 12px; background: var(--surface); }
  .graph {
    position: relative;
    height: clamp(370px, 58dvh, 700px);
    isolation: isolate;
    overflow: hidden;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: #090b12;
  }
  .viewport {
    height: 100%;
    overflow: auto;
    scrollbar-width: none;
    cursor: grab;
    user-select: none;
  }
  .viewport::-webkit-scrollbar {
    display: none;
  }
  .dragging {
    cursor: grabbing;
  }
  .paper {
    overflow: hidden;
    position: relative;
    background: radial-gradient(circle, #272938 0.8px, transparent 1px) center / 18px 18px;
  }
  .diagram {
    position: absolute;
    top: 50%;
    left: 50%;
  }
  .diagram > svg {
    position: absolute;
    inset: 0;
    overflow: visible;
  }
  path {
    fill: none;
    stroke: #686e9f;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
    transition:
      opacity 0.14s,
      stroke 0.14s;
  }
  .highlight {
    stroke: var(--accent);
    stroke-width: 2.25;
  }
  .dim {
    opacity: 0.32;
  }
  .node {
    position: absolute;
    display: flex;
    align-items: center;
    gap: 11px;
    padding: 0 14px;
    text-align: left;
    background: linear-gradient(115deg, #181a27, #12141e);
    border: 1px solid #36394a;
    border-radius: 10px;
    box-shadow:
      inset 0 1px #ffffff05,
      0 4px 10px #0003;
    color: var(--pale);
    cursor: pointer;
  }
  .node:hover,
  .node:focus-visible {
    border-color: #898fe4;
    box-shadow: 0 0 0 3px #777ce51f;
  }
  .symbol {
    width: 32px;
    height: 32px;
    flex: none;
    display: grid;
    place-items: center;
    border: 1px solid #ffffff0f;
    background: var(--surface);
    border-radius: 8px;
  }
  .label {
    overflow: hidden;
    white-space: nowrap;
  }
  strong {
    display: block;
    font-size: 13px;
    font-weight: 550;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .metadata {
    margin-top: 5px;
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--muted);
    font-size: 11px;
    text-transform: capitalize;
  }
  .compact {
    height: clamp(430px, 65dvh, 540px);
  }
  .compact .node {
    flex-direction: column;
    justify-content: center;
    gap: 7px;
    padding: 0 4px;
    text-align: center;
  }
  .compact .symbol {
    width: auto;
    height: auto;
    background: transparent;
    border: 0;
  }
  .compact .label {
    max-width: 100%;
  }
  .compact strong {
    font-size: 12px;
  }
  .compact .metadata {
    font-size: 10px;
    justify-content: center;
    gap: 3px;
  }
  i {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--muted);
    flex: none;
  }
  i.running {
    background: var(--green);
  }
  i.waiting {
    background: #e9b668;
  }
  i.error {
    background: #f17689;
  }
  .legend,
  .zoom {
    position: absolute;
    bottom: 14px;
    display: flex;
    align-items: center;
    color: var(--muted);
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: 7px;
  }
  .legend {
    left: 14px;
    padding: 8px 10px;
    gap: 7px;
    font-size: 11px;
    pointer-events: none;
  }
  .zoom {
    right: 14px;
  }
  .zoom button {
    width: 32px;
    height: 31px;
    border-radius: 5px;
    font-size: 17px;
  }
  .zoom button:nth-child(2) {
    font: 11px var(--mono);
    width: 48px;
  }
  .zoom button:hover:enabled {
    color: var(--pale);
    background: #1f2131;
  }
  .zoom button:disabled {
    cursor: default;
    opacity: 0.4;
  }
  @media (max-width: 540px) {
    .legend {
      left: 8px;
      bottom: 8px;
    }
    .zoom {
      right: 8px;
      bottom: 8px;
    }
  }
</style>
