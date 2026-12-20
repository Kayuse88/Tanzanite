<script lang="ts">
  import {
    ArrowUpRight,
    Activity,
    Timer,
    CircleAlert,
    Radio,
    Network,
    Layers3,
    Logs,
    ChartSpline
  } from '@lucide/svelte';
  import Chart from './Chart.svelte';
  import { buckets, formatNumber, stateClass, summary, type Trace } from './model';
  import type { Session, Telemetry } from './types';
  let {
    traces,
    data,
    session,
    start,
    end,
    open
  }: {
    traces: Trace[];
    session?: Session;
    data: Telemetry;
    start: number;
    end: number;
    open: (mode: string) => void;
  } = $props();

  const charts = [
    { label: 'Total traces', unit: '', icon: Activity, color: '#9283ff', mode: 'all' },
    { label: 'P95 latency', unit: 'ms', icon: Timer, color: '#55bcf7', mode: 'slow' },
    { label: 'Error rate', unit: '%', icon: CircleAlert, color: '#ed887e', mode: 'errors' }
  ];
  let values = $derived(summary(traces));
  let series = $derived(buckets(traces, start, end, (t) => t.start, 60).map(summary));
  // A Host does not have to be instrumented to expose useful status.
  let seconds = $derived(Math.max(0, Math.floor((end - (session?.startedAt ?? end)) / 1000)));
  let elapsed = $derived(
    seconds >= 3600
      ? Math.floor(seconds / 3600) + 'h ' + Math.floor((seconds % 3600) / 60) + 'm'
      : Math.floor(seconds / 60) + 'm ' + (seconds % 60) + 's'
  );
  let stats = $derived(
    session
      ? [
          {
            label: 'Running',
            icon: Radio,
            color: 'var(--green)',
            value:
              session.resources.filter((r) => stateClass(r) === 'running').length +
              ' / ' +
              session.resources.length
          },
          {
            label: 'Endpoints',
            icon: Network,
            color: '#55bcf7',
            value: session.resources.reduce((n, r) => n + Object.keys(r.endpoints).length, 0)
          },
          { label: 'Uptime', icon: Timer, color: 'var(--accent)', value: elapsed }
        ]
      : [
          {
            label: 'Services',
            icon: Layers3,
            color: 'var(--accent)',
            value: new Set([...data.logs, ...data.metrics].map((item) => item.service)).size
          },
          { label: 'Log records', icon: Logs, color: '#55bcf7', value: formatNumber(data.logs.length) },
          {
            label: 'Metric points',
            icon: ChartSpline,
            color: 'var(--green)',
            value: formatNumber(data.metrics.length)
          }
        ]
  );
</script>

<div class="summaries">
  {#if traces.length}
    {#each charts as chart, i}
      <button
        class="summary"
        onclick={() => open(chart.mode)}
        title={'Inspect ' + chart.label.toLowerCase() + ' in Traces'}
      >
        <span class="summary-label"
          ><chart.icon size={16} color={chart.color} />{chart.label}
          <ArrowUpRight size={15} class="corner" />
        </span>
        <span class="value"
          >{formatNumber(values[i])}{#if chart.unit}<small>{chart.unit}</small>{/if}</span
        >
        <Chart
          values={series.map((s) => s[i])}
          color={chart.color}
          {start}
          {end}
          unit={chart.unit}
          label={chart.label}
        />
      </button>
    {/each}
  {:else}
    {#each stats as stat}
      <div class="summary stat">
        <span class="summary-label"><stat.icon size={16} color={stat.color} />{stat.label}</span>
        <span class="value">{stat.value}</span>
      </div>
    {/each}
  {/if}
</div>

<style>
  .summaries {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 16px;
    margin-bottom: 32px;
  }
  .summary {
    display: block;
    text-align: left;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 11px;
    background: var(--surface);
    padding: 17px 0 0;
  }
  button.summary:hover {
    border-color: #3b3d51;
    background: #10121c;
  }
  .summary-label,
  .value {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 19px;
  }
  .summary-label {
    color: #c0c3d3;
    font-weight: 480;
  }
  .summary-label :global(.corner) {
    margin-left: auto;
    color: #75788e;
  }
  button.summary:hover :global(.corner) {
    color: var(--pale);
  }
  .value {
    margin: 9px 0 7px;
    font-size: 29px;
    line-height: 1.17;
    letter-spacing: -0.045em;
    font-weight: 555;
    align-items: baseline;
    gap: 4px;
    font-variant-numeric: tabular-nums;
  }
  .value small {
    font-size: 18px;
    color: var(--muted);
    font-weight: 460;
  }
  .stat {
    padding-bottom: 12px;
  }
  @media (max-width: 760px) {
    .summaries {
      gap: 7px;
      margin-bottom: 22px;
    }
    .summary {
      padding-top: 12px;
      border-radius: 8px;
    }
    .value,
    .summary-label {
      padding: 0 10px;
      font-size: 11px;
      gap: 3px;
    }
    .value {
      font-size: 20px;
      margin-block: 8px 0;
    }
    .value small {
      font-size: 13px;
    }
    .summary-label :global(svg) {
      display: none;
    }
    .stat .value {
      font-size: 17px;
    }
  }
</style>
