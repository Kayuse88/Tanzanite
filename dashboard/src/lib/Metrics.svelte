<script lang="ts">
  import Chart from './Chart.svelte';
  import { formatNumber, formatTime } from './model';
  import type { Metric } from './types';
  let {
    metrics,
    service,
    search,
    start,
    end,
    reset
  }: { metrics: Metric[]; service: string; search: string; start: number; end: number; reset: () => void } =
    $props();
  let limit = $state(20);
  let series = $derived.by(() => {
    const groups = new Map<string, Metric[]>();
    for (const metric of metrics) {
      const key = JSON.stringify([
        metric.name,
        metric.service,
        metric.unit,
        Object.entries(metric.attributes).sort()
      ]);
      if ((service && service !== metric.service) || (search && !key.toLowerCase().includes(search)))
        continue;
      const list = groups.get(key) || [];
      list.push(metric);
      groups.set(key, list);
    }
    return [...groups.values()];
  });
</script>

{#if series.length}
  <div class="charts">
    {#each series.slice(0, limit) as group, i}
      {@const latest = group[group.length - 1]}
      <article>
        <div class="section-line"><strong>{latest.name}</strong><span>{latest.service}</span></div>
        <h2>{formatNumber(latest.value)} {latest.unit}</h2>
        <Chart
          color={['#9687ff', '#57bafa', '#55d5b1'][i % 3]}
          values={group.map((m) => m.value)}
          times={group.map((m) => m.time)}
          {start}
          {end}
          label={latest.name}
          unit={latest.unit}
          height={128}
        />
        <div class="axis"><span>{formatTime(start)}</span><span>{formatTime(end)}</span></div>
        {#if latest.distribution}
          {@const dist = latest.distribution}
          {@const max = Math.max(1, ...dist.buckets.map((b) => b.count))}
          <details open>
            <summary>Latest distribution {dist.unit ? '(' + dist.unit + ')' : ''}</summary>
            <div class="histogram" role="table" aria-label={latest.name + ' distribution'}>
              {#each dist.buckets as b}
                <div role="row">
                  <span role="cell">
                    {b.lower === null ? '−∞' : formatNumber(b.lower)} – {b.upper === null ? '∞' : formatNumber(b.upper)}
                  </span>
                  <span role="cell"><i style:width={100 * b.count / max + '%'}></i></span>
                  <span role="cell">{b.count.toLocaleString()}</span>
                </div>
              {/each}
            </div>
          </details>
        {/if}
        {#if Object.keys(latest.attributes).length}
          <details>
            <summary>Attributes</summary>
            <dl>
              {#each Object.entries(latest.attributes) as [key, value]}<dt>{key}</dt>
                <dd>{value}</dd>{/each}
            </dl>
          </details>
        {/if}
      </article>
    {/each}
  </div>
  {#if series.length > limit}<button class="btn" onclick={() => (limit += 20)}>Load more</button>{/if}
{:else}
  <div class="empty">No matching metrics. <button class="link" onclick={reset}>Clear filters</button></div>
{/if}

<style>
  .histogram {
    max-height: 215px;
    overflow: auto;
    margin-top: 8px;
    font: 11px/1.75 var(--mono);
    color: var(--muted);
  }
  .histogram div {
    display: grid;
    grid-template-columns: minmax(92px, 34%) 1fr minmax(42px, auto);
    align-items: center;
    gap: 10px;
  }
  .histogram span:last-child { text-align: right; color: var(--text); }
  .histogram i { display: block; background: var(--accent); height: 9px; border-radius: 2px; }
  .charts {
    display: grid;
    gap: 15px;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 380px), 1fr));
    margin-bottom: 20px;
  }
  article {
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: 10px;
    padding: 19px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .section-line {
    flex-wrap: wrap;
  }
  .section-line strong {
    font-weight: 520;
  }
  .section-line span,
  summary {
    color: var(--muted);
    font-size: 12px;
  }
  h2 {
    font-size: 23px;
    margin: 5px 0 13px;
  }
  .axis {
    display: flex;
    justify-content: space-between;
    font: 11px var(--mono);
    color: var(--subtle);
    margin-top: 6px;
  }
  summary {
    cursor: pointer;
    margin-top: 10px;
  }
</style>
