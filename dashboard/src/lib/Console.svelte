<script lang="ts">
  import { ArrowDownToLine, Download, Search, WrapText, RefreshCw } from '@lucide/svelte';
  import { download, formatTime } from './model';
  import { api } from './api';
  import type { Session, Telemetry } from './types';
  import { tick } from 'svelte';

  let {
    session,
    data,
    service = $bindable(''),
    paused,
    consoleReload
  }: {
    session?: Session;
    data: Telemetry;
    service: string;
    paused: boolean;
    consoleReload: number;
  } = $props();
  let id = $derived(session?.id);
  let selected = $derived(service || session?.resources[0]?.name || '');
  let resource = $derived(session?.resources.find((r) => r.name === selected));
  let generation = $derived(resource?.generation);
  let replica = $state('');
  let target = $derived(replica && Object.hasOwn(resource?.replicas ?? {}, replica) ? replica : selected);
  let input = $state('');
  let sending = $state(false);
  let inputError = $state('');

  async function sendLine(event: SubmitEvent) {
    event.preventDefault();
    if (!id || !resource?.interactive || sending || resource.state !== 'Running') return;
    if (new TextEncoder().encode(input).length > 511) {
      inputError = 'Input must fit in 511 UTF-8 bytes.';
      return;
    }
    const name = selected;
    const line = input;
    sending = true;
    inputError = '';
    try {
      const response = await api(
        `/api/sessions/${encodeURIComponent(id)}/resources/${encodeURIComponent(name)}/input`,
        { method: 'POST', body: line }
      );
      if (!response.ok) throw new Error((await response.text()).trim() || 'Could not send input.');
      if (selected === name && input === line) input = '';
    } catch (error) {
      if (selected === name) inputError = error instanceof Error ? error.message : 'Could not send input.';
    } finally {
      sending = false;
    }
  }
  $effect(() => {
    void selected;
    void generation;
    replica = '';
    input = '';
    inputError = '';
  });
  let source = $state('stdout');
  let wrap = $state(true);
  let tail = $state(true);
  let query = $state('');
  let output = $state('');
  let failure = $state('');
  let attempt = $state(0);
  let log = $state<HTMLDivElement>();
  let text = $derived(
    id === 'demo'
      ? data.logs
          .filter(
            (l) => l.service === selected &&
              (target === selected || l.attributes['service.instance.id'] === target) &&
              (source === 'stderr') === /ERROR|WARN|FATAL/.test(l.severity)
          )
          .map((l) => {
            const instance = l.attributes['service.instance.id'];
            const prefix = instance && target === selected ? '[' + instance + '] ' : '';
            return prefix + formatTime(l.time, true) + '  ' + l.severity.padEnd(6) + ' ' + l.message;
          })
          .join('\n')
      : output
  );
  let lines = $derived(
    text
      .split('\n')
      .filter((l) => l && l.toLowerCase().includes(query.toLowerCase()))
      .slice(-2000)
  );

  async function read(url: `/api/${string}`, signal: AbortSignal) {
    try {
      const response = await api(url, { signal });
      if (!response.ok || !response.body) throw new Error();
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      while (!signal.aborted) {
        const result = await reader.read();
        if (result.done || signal.aborted) break;
        output = (output + result.value).slice(-1024 * 1024);
      }
    } catch {
      if (!signal.aborted) failure = 'Console disconnected.';
    }
  }
  $effect(() => {
    const controller = new AbortController();
    // Reconnect when DCP replaces this workload, even for containers without a PID.
    void generation;
    void attempt;
    void consoleReload;
    failure = '';
    if (id && id !== 'demo' && selected) {
      output = '';
      const params = new URLSearchParams({ name: target, source, follow: String(!paused) });
      read(`/api/sessions/${id}/logs?${params}`, controller.signal);
    }
    return () => controller.abort();
  });
  $effect(() => {
    if (tail && lines.length)
      tick().then(() => {
        if (log) log.scrollTop = log.scrollHeight;
      });
  });
</script>

{#if !session}
  <div class="empty">Console logs require a running Host.</div>
{:else}
  <div class="toolbar">
    <select
      value={selected}
      aria-label="Resource"
      onchange={(event) => (service = event.currentTarget.value)}
    >
      {#each session.resources as r}<option value={r.name}>{r.name}</option>{/each}
    </select>
    {#if resource?.replicas}
      <select aria-label="Replica" value={target === selected ? '' : target}
        onchange={(event) => (replica = event.currentTarget.value)}>
        <option value="">All replicas</option>
        {#each Object.keys(resource.replicas) as name}<option value={name}>{name}</option>{/each}
      </select>
    {/if}
    <select bind:value={source} aria-label="Stream"><option>stdout</option><option>stderr</option></select>
    <label class="search"
      ><Search size={15} /><input
        type="search"
        bind:value={query}
        aria-label="Search console"
        placeholder="Search console…"
      /></label
    >
    <button
      class="btn"
      class:active={wrap}
      title="Wrap lines"
      aria-label="Wrap lines"
      aria-pressed={wrap}
      onclick={() => (wrap = !wrap)}><WrapText size={15} /></button
    >
    <button
      class="btn"
      class:active={tail}
      title="Follow output"
      aria-label="Follow output"
      aria-pressed={tail}
      onclick={() => (tail = !tail)}><ArrowDownToLine size={15} /></button
    >
    <button
      class="btn"
      title="Download visible logs"
      aria-label="Download visible logs"
      onclick={() => download(lines.join('\n'), target + '-' + source + '.log')}
      ><Download size={15} /></button
    >
  </div>
  {#if failure}
    <div class="notice">
      {failure}<button class="btn" onclick={() => attempt++}><RefreshCw size={14} />Reconnect</button>
    </div>
  {/if}
  <div bind:this={log} class="console" class:interactive={resource?.interactive} class:wrap role="log" aria-live="off">
    {#each lines as line, i}
      <div class:error={/\b(ERROR|FATAL)\b/i.test(line)} class:warn={/\bWARN(ING)?\b/i.test(line)}>
        <span>{i + 1}</span><code>{line}</code>
      </div>
    {:else}
      <p>{query ? 'No matching lines' : paused ? 'No console output' : 'Waiting for ' + source + '…'}</p>
    {/each}
  </div>
  {#if resource?.interactive}
    <form onsubmit={sendLine}>
      <label class="search">
        <span aria-hidden="true">›</span>
        <input aria-label={'Send input to ' + selected} placeholder={'Send a line to ' + selected}
          bind:value={input} maxlength={511} autocomplete="off" spellcheck={false}
          disabled={resource.state !== 'Running' || sending} />
      </label>
      <button class="btn" type="submit" disabled={resource.state !== 'Running' || sending}>Send</button>
    </form>
    {#if inputError}<div role="alert" class="notice">{inputError}</div>{/if}
  {/if}
{/if}

<style>
  form { margin-top: 10px; display: flex; gap: 8px; }
  form label { flex: 1; }
  form input { font-family: var(--mono); }
  .console.interactive { height: calc(100dvh - 284px); }
  .console {
    height: calc(100dvh - 230px);
    min-height: 280px;
    overflow: auto;
    border: 1px solid var(--line);
    border-radius: 10px;
    padding: 13px;
    background: #08090f;
    color: #c2c7dd;
  }
  .console div {
    display: flex;
    gap: 18px;
    width: max-content;
    min-width: 100%;
    line-height: 1.9;
  }
  .console div:hover {
    background: #ffffff07;
  }
  .console span {
    user-select: none;
    color: #676c84;
    width: 35px;
    text-align: right;
    font: 11px/2 var(--mono);
    flex-shrink: 0;
  }
  .console code {
    white-space: pre;
  }
  .console .error {
    color: var(--red);
  }
  .console .warn {
    color: var(--amber);
  }
  .wrap code {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .wrap div {
    width: 100%;
  }
  .btn.active :global(svg) {
    color: var(--accent);
  }
</style>
