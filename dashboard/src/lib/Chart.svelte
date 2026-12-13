<script lang="ts">
  import { formatNumber, formatTime } from './model';
  let {
    values,
    color,
    start,
    end,
    unit = '',
    label,
    height = 65,
    times
  }: {
    values: number[];
    color: string;
    start: number;
    end: number;
    unit?: string;
    label: string;
    height?: number;
    times?: number[];
  } = $props();

  const uid = $props.id();
  let hover = $state<number | null>(null);
  let low = $derived(Math.min(...values));
  let high = $derived(Math.max(...values));
  let scale = $derived(high - low || 1);
  let points = $derived(
    values.map((value, i) => ({
      x: times ? (400 * (times[i] - start)) / (end - start) : (400 * i) / Math.max(1, values.length - 1),
      y: (height - 18) * (1 - (value - low) / scale) + 7
    }))
  );
  let line = $derived(
    points
      .map((point, i) => {
        if (i === 0) return 'M' + point.x + ' ' + point.y;
        const prev = points[i - 1];
        const dist = (point.x - prev.x) * 0.38;
        return ['C', prev.x + dist, prev.y, point.x - dist, point.y, point.x, point.y].join(' ');
      })
      .join(' ')
  );
  function move(event: PointerEvent & { currentTarget: HTMLDivElement }) {
    const rect = event.currentTarget.getBoundingClientRect();
    const x = (400 * (event.clientX - rect.left)) / rect.width;
    hover = points.reduce((best, p, i) => (Math.abs(p.x - x) < Math.abs(points[best].x - x) ? i : best), 0);
  }
</script>

<div
  class="chart"
  style:height={height + 'px'}
  role="img"
  aria-label={label}
  onpointermove={move}
  onpointerleave={() => (hover = null)}
>
  {#if points.length}
    <svg width="100%" {height} viewBox={'0 0 400 ' + height} preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <linearGradient id={uid} x2="0" y2="1">
          <stop stop-color={color} stop-opacity=".31" />
          <stop offset="1" stop-color={color} stop-opacity=".025" />
        </linearGradient>
      </defs>
      {#each [0.17, 0.5, 0.83] as frac}
        <line
          x1="0"
          x2="400"
          y1={height * frac}
          y2={height * frac}
          stroke="#ffffff10"
          stroke-dasharray="4,4"
        />
      {/each}
      <path d={line + ' V' + height + ' H' + points[0].x + ' Z'} fill={'url(#' + uid + ')'} />
      <path d={line} vector-effect="non-scaling-stroke" fill="none" stroke={color} stroke-width="1.75" />
      {#if times || points.length === 1}
        <circle cx={points[points.length - 1].x} cy={points[points.length - 1].y} r="3" fill={color} />
      {/if}
    </svg>
    {#if hover !== null && points[hover]}
      {@const x = points[hover].x / 4}
      <div class="guide" style:left={x + '%'}>
        <i style:top={points[hover].y + 'px'} style:background={color}></i>
        <span class:right={x > 52}
          >{formatTime(times?.[hover] ?? start + ((end - start) * x) / 100)} · {formatNumber(
            values[hover]
          )}{unit}</span
        >
      </div>
    {/if}
  {/if}
</div>

<style>
  .chart {
    position: relative;
    width: 100%;
    pointer-events: auto;
  }
  .guide {
    position: absolute;
    inset-block: 0;
    border-left: 1px dashed #b7bad077;
    pointer-events: none;
  }
  .guide i {
    position: absolute;
    left: -4px;
    width: 7px;
    height: 7px;
    transform: translateY(-3px);
    border-radius: 50%;
    box-shadow: 0 0 0 2px var(--surface);
  }
  .guide span {
    position: absolute;
    left: 8px;
    top: 1px;
    font: 11px var(--mono);
    white-space: nowrap;
    color: var(--pale);
    background: #1c1f2c;
    box-shadow: 0 4px 12px #0004;
    padding: 5px 7px;
    border: 1px solid #ffffff16;
    border-radius: 5px;
  }
  .guide .right {
    left: auto;
    right: 8px;
  }
</style>
