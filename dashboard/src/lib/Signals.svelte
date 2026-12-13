<script lang="ts">
  import { Search, Download, ArrowRight, X, CircleCheck, CircleAlert } from '@lucide/svelte';
  import { download, formatNumber, formatTime, type Trace, type Navigate } from './model';
  import type { Resource, Telemetry, LogRecord, Span } from './types';
  import ResourceIcon from './ResourceIcon.svelte';
  import Metrics from './Metrics.svelte';
  import Modal from './Modal.svelte';

  let {
    view,
    traces,
    data,
    resources,
    navigate,
    start,
    end,
    configure,
    recent = false,
    service = $bindable(''),
    mode = $bindable('all'),
    trace = $bindable('')
  }: {
    view: 'Traces' | 'Structured logs' | 'Metrics';
    traces: Trace[];
    data: Telemetry;
    resources: Resource[];
    navigate: Navigate;
    start: number;
    end: number;
    configure: () => void;
    recent?: boolean;
    service?: string;
    mode?: string;
    trace?: string;
  } = $props();
  let query = $state('');
  let severity = $state('');
  let limit = $state(100);
  let selectedLog = $state.raw<LogRecord>();
  let selectedSpan = $state.raw<Span>();
  let search = $derived(query.trim().toLowerCase());
  let records = $derived(view === 'Metrics' ? data.metrics : view === 'Traces' ? data.spans : data.logs);
  let services = $derived(
    new Set([
      ...resources.map((r) => r.name),
      ...records.map((s) => s.service),
      ...(service ? [service] : [])
    ])
  );
  let filtered = $derived.by(() => {
    if (recent) return traces.slice(0, 5);
    if (view !== 'Traces') return [];
    const items = traces.filter(
      (t) =>
        (mode !== 'errors' || t.error) &&
        (!service || t.spans.some((s) => s.service === service)) &&
        (!search ||
          t.id.includes(search) ||
          t.spans.some((s) =>
            (s.service + ' ' + s.name + ' ' + JSON.stringify(s.attributes)).toLowerCase().includes(search)
          ))
    );
    if (mode === 'slow') items.sort((a, b) => b.duration - a.duration);
    return items;
  });
  let longest = $derived(Math.max(...filtered.map((t) => t.duration), 1));
  let logs = $derived(
    view !== 'Structured logs'
      ? []
      : data.logs
          .filter(
            (l) =>
              (!service || service === l.service) &&
              (!severity || severity === l.severity) &&
              (!trace || trace === l.traceId) &&
              (!search || JSON.stringify(l).toLowerCase().includes(search))
          )
          .reverse()
  );
  let detail = $derived(traces.find((t) => t.id === trace));
  let linked = $derived(data.logs.filter((l) => l.traceId === trace));
  let visible = $derived(view === 'Traces' ? filtered.length : logs.length);
  function reset() {
    service = '';
    query = '';
    mode = 'all';
    trace = '';
    severity = '';
  }
  function close() {
    trace = '';
    selectedSpan = undefined;
  }
  function open(t: Trace) {
    if (recent) navigate('Traces', '', t.id);
    else trace = t.id;
  }
</script>

{#if !recent}
  <div class="toolbar">
    <select bind:value={service} aria-label="Resource">
      <option value="">All resources</option>
      {#each services as name}<option value={name}>{name}</option>{/each}
    </select>
    {#if view === 'Traces'}
      <select bind:value={mode} aria-label="Trace filter">
        <option value="all">Latest first</option><option value="slow">Slowest first</option><option
          value="errors">Errors only</option
        >
      </select>
    {:else if view === 'Structured logs'}
      <select bind:value={severity} aria-label="Severity">
        <option value="">All levels</option>
        {#each new Set(data.logs.map((l) => l.severity)) as level}<option>{level}</option>{/each}
      </select>
      {#if trace}<button class="btn" onclick={() => (trace = '')}
          >Trace {trace.slice(-8)}<X size={14} /></button
        >{/if}
    {/if}
    <label class="search"
      ><Search size={15} /><input
        bind:value={query}
        type="search"
        aria-label={'Search ' + view}
        placeholder={'Search ' + view.toLowerCase() + '…'}
      /></label
    >
    {#if view !== 'Metrics'}
      <button
        class="btn"
        title="Download filtered records"
        aria-label="Download filtered records"
        onclick={() =>
          download(
            JSON.stringify(view === 'Traces' ? filtered : logs, null, 2),
            'tanzanite-' + view.toLowerCase().replace(' ', '-') + '.json'
          )}><Download size={15} /></button
      >
    {/if}
  </div>
{/if}
{#if view === 'Metrics' && records.length}
  <Metrics metrics={data.metrics} {service} {search} {start} {end} {reset} />
{:else if !visible}
  <div class="empty">
    {#if !records.length}
      No {view.toLowerCase()} received in this time range.
      <button class="link" onclick={configure}>Connect OpenTelemetry <ArrowRight size={14} /></button>
    {:else}
      No matching {view.toLowerCase()}. <button class="link" onclick={reset}>Clear filters</button>
    {/if}
  </div>
{:else if view === 'Traces'}
  <div class="table-box">
    <table>
      <thead
        ><tr
          ><th>Operation</th><th class="optional">Root service</th><th class="optional">Spans</th><th
            >Duration</th
          ><th class="time">Start time</th></tr
        ></thead
      >
      <tbody>
        {#each filtered.slice(0, limit) as t (t.id)}
          {@const r = resources.find((r) => r.name === t.service)}
          <tr>
            <td>
              <button class="row" onclick={() => open(t)}>
                {#if t.error}<CircleAlert size={15} color="var(--red)" />{:else}<CircleCheck
                    size={15}
                    color="var(--green)"
                  />{/if}
                <code>{t.name}</code>
              </button>
            </td>
            <td class="optional"
              ><span class="row"
                >{#if r}<ResourceIcon resource={r} size={15} />{/if}{t.service}</span
              ></td
            >
            <td class="optional">{t.spans.length}</td>
            <td
              ><div class="row">
                <span class="track"
                  ><i style:width={(100 * t.duration) / longest + '%'} class:bad={t.error}></i></span
                ><code>{formatNumber(t.duration)} ms</code>
              </div></td
            >
            <td class="time"><code>{formatTime(t.start)}</code></td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{:else}
  <div class="table-box">
    <table class="logs">
      <thead
        ><tr><th class="time">Time</th><th>Level</th><th class="optional">Resource</th><th>Message</th></tr
        ></thead
      >
      <tbody>
        {#each logs.slice(0, limit) as item}
          <tr>
            <td class="time"><code>{formatTime(item.time, true)}</code></td>
            <td><code class={item.severity}>{item.severity}</code></td>
            <td class="optional">{item.service}</td>
            <td
              ><button class="row message" onclick={() => (selectedLog = item)}
                ><code>{item.message || '(empty)'}</code></button
              ></td
            >
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}
{#if visible > limit}<button class="btn more" onclick={() => (limit += 100)}
    >Load more · {visible - limit} remaining</button
  >{/if}

{#if selectedLog}
  <Modal title="Log details" drawer close={() => (selectedLog = undefined)}>
    <pre>{selectedLog.message}</pre>
    <dl>
      <dt>Resource</dt>
      <dd>{selectedLog.service}</dd>
      <dt>Time</dt>
      <dd>{formatTime(selectedLog.time, true)}</dd>
      <dt>Severity</dt>
      <dd class={selectedLog.severity}>{selectedLog.severity}</dd>
      {#if selectedLog.traceId}<dt>Trace ID</dt>
        <dd><code>{selectedLog.traceId}</code></dd>{/if}
      {#if selectedLog.spanId}<dt>Span ID</dt>
        <dd><code>{selectedLog.spanId}</code></dd>{/if}
      {#each Object.entries(selectedLog.attributes) as [key, value]}<dt>{key}</dt>
        <dd><code>{value}</code></dd>{/each}
    </dl>
    {#if selectedLog.traceId}
      <button class="link" onclick={() => navigate('Traces', '', selectedLog?.traceId)}
        >View trace <ArrowRight size={15} /></button
      >
    {/if}
  </Modal>
{:else if view === 'Traces' && trace}
  <Modal title="Trace details" drawer {close}>
    {#if detail}
      <h2>{detail.name}</h2>
      <dl>
        <dt>Trace ID</dt>
        <dd><code>{detail.id}</code></dd>
        <dt>Start</dt>
        <dd>{formatTime(detail.start, true)}</dd>
        <dt>Duration</dt>
        <dd>{formatNumber(detail.duration)} ms</dd>
        <dt>Status</dt>
        <dd class={detail.error ? 'ERROR' : 'INFO'}>{detail.error ? 'Error' : 'OK'}</dd>
      </dl>
      <h3>Waterfall · {detail.spans.length} spans</h3>
      {#each detail.spans as span}
        <button
          class="span"
          class:selected={selectedSpan?.spanId === span.spanId}
          onclick={() => (selectedSpan = span)}
        >
          <strong>{span.service}</strong><code>{span.name}</code><small
            >{formatNumber(span.duration)} ms</small
          >
          <span class="track"
            ><i
              class:bad={span.error}
              style:margin-left={((span.start - detail.start) / Math.max(0.001, detail.duration)) * 100 + '%'}
              style:width={(span.duration / Math.max(0.001, detail.duration)) * 100 + '%'}
            ></i></span
          >
        </button>
      {/each}
      {#if selectedSpan}
        <dl>
          <dt>Span ID</dt>
          <dd><code>{selectedSpan.spanId}</code></dd>
          {#if selectedSpan.parentSpanId}<dt>Parent</dt>
            <dd><code>{selectedSpan.parentSpanId}</code></dd>{/if}
          {#each Object.entries(selectedSpan.attributes) as [key, value]}<dt>{key}</dt>
            <dd><code>{value}</code></dd>{/each}
        </dl>
      {/if}
      <h3>Related logs</h3>
      <button class="link" onclick={() => navigate('Structured logs', '', trace)}
        >View {linked.length} log records <ArrowRight size={14} /></button
      >
    {:else}
      <p>This trace is outside the current time range or no longer available.</p>
    {/if}
  </Modal>
{/if}

<style>
  tr {
    position: relative;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 9px;
    font-size: 12.5px;
  }
  button.row {
    color: #e5e6f3;
    text-align: left;
    width: 100%;
  }
  button.row::after {
    content: '';
    position: absolute;
    inset: 0;
  }
  .row code {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: min(350px, 28vw);
  }
  .message code {
    max-width: 45vw;
  }
  .time {
    color: #9296ab;
    text-align: right;
  }
  .logs .time {
    text-align: left;
  }
  .track {
    background: #232433;
    width: clamp(55px, 7vw, 100px);
    border-radius: 2px;
    height: 5px;
    display: block;
  }
  .track i {
    background: #8d81f7;
    min-width: 2px;
    display: block;
    height: 100%;
    border-radius: 2px;
  }
  .track i.bad {
    background: var(--red);
  }
  .more {
    margin: 16px auto;
    display: flex;
  }
  .INFO {
    color: var(--green);
  }
  .ERROR,
  .FATAL {
    color: var(--red);
  }
  .WARN {
    color: var(--amber);
  }
  .DEBUG,
  .TRACE {
    color: var(--accent);
  }
  .span {
    width: 100%;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 9px;
    padding: 11px 10px;
    border-radius: 6px;
    overflow-wrap: anywhere;
  }
  .span:hover,
  .span.selected {
    background: var(--hover);
  }
  .span small {
    color: var(--muted);
    margin-left: auto;
  }
  .span .track {
    width: 100%;
    height: 8px;
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 42vh;
    overflow: auto;
  }
  h2,
  dl {
    overflow-wrap: anywhere;
  }
  @media (max-width: 1080px) {
    td .track {
      display: none;
    }
  }
  @media (max-width: 900px) {
    .optional {
      display: none;
    }
    .row code {
      max-width: 41vw;
    }
  }
  @media (max-width: 630px) {
    .time {
      display: none;
    }
    .row code {
      max-width: 49vw;
    }
    .message code {
      max-width: 62vw;
    }
  }
</style>
