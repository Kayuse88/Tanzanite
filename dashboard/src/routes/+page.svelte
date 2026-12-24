<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { dev as demo } from '$app/environment';
  import { pushState, replaceState } from '$app/navigation';
  import {
    PanelLeft,
    Search,
    LayoutGrid,
    Boxes,
    SquareTerminal,
    Logs,
    Waypoints,
    ChartSpline,
    Settings,
    BookOpen,
    ArrowUpRight,
    Clock3,
    RefreshCw,
    ChevronDown,
    Pause,
    Play,
    Ellipsis,
    Layers3,
    CircleStop,
    Radio,
    ArrowRight,
    X,
    Download,
    Monitor
  } from '@lucide/svelte';
  import type { Resource, ResourceAction, Session, Telemetry } from '$lib/types';
  import {
    sections,
    ranges,
    groupTraces,
    transitioning,
    workspace,
    selectTelemetry,
    download,
    type Section,
    type Navigate
  } from '$lib/model';
  import { exampleSession, demoAction, demoTelemetry } from '$lib/demo';
  import { api, connect, controlResource } from '$lib/api';
  import mark from '$lib/mark.svg?inline';
  import Overview from '$lib/Overview.svelte';
  import ResourceIcon from '$lib/ResourceIcon.svelte';
  import Resources from '$lib/Resources.svelte';
  import ResourceDetails from '$lib/ResourceDetails.svelte';
  import Modal from '$lib/Modal.svelte';
  import Console from '$lib/Console.svelte';
  import Signals from '$lib/Signals.svelte';
  import './theme.css';

  const icons = [LayoutGrid, Boxes, SquareTerminal, Logs, Waypoints, ChartSpline];
  const groups = [
    ['Workspace', 0, 2],
    ['Observability', 2, 6]
  ] as const;
  const empty: Telemetry = { logs: [], spans: [], metrics: [] };
  let page = $state<Section>('Overview');
  let service = $state('');
  let trace = $state('');
  let mode = $state('all');
  const pending = new SvelteMap<string, ResourceAction>();
  const actionErrors = new SvelteMap<string, string>();
  let snapshot = $state.raw<Session>();
  let session = $derived(
    snapshot && pending.size
      ? { ...snapshot, resources: snapshot.resources.map((r) => transitioning(r, pending.get(r.name))) }
      : snapshot
  );
  let source = $state.raw<Telemetry>(empty);
  let loading = $state.raw<Promise<void>>();
  let busy = $derived(!!loading);
  let consoleReload = $state(0);
  let failure = $state('');
  let paused = $state(false);
  let mobile = $state(false);
  let collapsed = $state(false);
  let minutes = $state(15);
  let refresh = $state(5);
  let now = $state(0);
  let origin = $state('');
  let modal = $state<'' | 'settings' | 'search' | 'stop' | 'actions'>('');
  let detail = $state('');
  let completedCommand = $state('');
  let query = $state('');
  let pins = $state<string[]>(demo ? ['web-frontend', 'api-service', 'postgres'] : []);
  let compact = $state(false);
  let stopping = $state(false);
  let stopped = $state(false);
  let resources = $derived(session?.resources || []);
  let resource = $derived(resources.find((r) => r.name === detail));
  let end = $derived(demo ? Math.floor(now / 15000) * 15000 : now);
  let start = $derived(end - minutes * 60_000);
  // Each listener only receives telemetry for this run. Include services whose
  // explicit OTEL_SERVICE_NAME differs from the Host resource name.
  let data = $derived(demo ? demoTelemetry(end, minutes) : selectTelemetry(source, undefined, now, minutes));
  let traces = $derived(groupTraces(data.spans));
  let match = $derived(query.trim().toLowerCase());

  function close() {
    modal = '';
    detail = '';
    completedCommand = '';
    mobile = false;
    query = '';
  }
  const showPage: Navigate = (target, name = '', id = '') => {
    close();
    mode = 'all';
    page = target;
    service = name;
    trace = id;
    document.querySelector('main')?.scrollTo(0, 0);
  };
  const navigate: Navigate = (target, name, id) => {
    showPage(target, name, id);
    const hash = '#' + target.toLowerCase().replace(' ', '-');
    if (location.hash !== hash && (location.hash || target !== 'Overview')) pushState(hash, {});
  };
  function fromLocation() {
    showPage(sections.find((s) => '#' + s.toLowerCase().replace(' ', '-') === location.hash) || 'Overview');
  }
  function inspect(r: Resource) {
    close();
    detail = r.name;
  }
  function pin() {
    pins = pins.includes(detail) ? pins.filter((p) => p !== detail) : [...pins, detail];
    save('pins', JSON.stringify(pins));
  }
  function save(key: string, value: string) {
    try {
      localStorage.setItem(key, value);
    } catch {
      // Keep settings in memory if browser storage is disabled.
    }
  }
  function load() {
    return (loading ??= refreshSession().finally(() => (loading = undefined)));
  }
  async function refreshSession() {
    if (stopped) return;
    if (demo) {
      now = Date.now();
      snapshot ??= exampleSession(now);
      return;
    }
    try {
      const [list, signals] = await Promise.all([
        api('/api/sessions'),
        api(`/api/telemetry?since=${Date.now() - 3600000}`)
      ]);
      if (!list.ok || !signals.ok) throw new Error();
      const [active]: Session[] = await list.json();
      const payload: Telemetry = await signals.json();
      if (!active || (session && session.id !== active.id)) throw new Error();
      if (stopped) return;
      snapshot = active;
      source = payload;
      now = Date.now();
      failure = '';
    } catch {
      if (!stopped) {
        failure = 'Host unavailable. Reopen the full dashboard URL printed in your terminal.';
      }
    }
  }
  async function execute(resource: Resource, action: ResourceAction) {
    const { name } = resource;
    const valid = typeof action === 'string'
      ? resource.actions.includes(action)
      : resource.commands?.includes(action.command);
    if (!snapshot || stopping || stopped || pending.has(name) || !valid) return;
    if (detail === name) completedCommand = '';
    pending.set(name, action);
    actionErrors.delete(name);
    try {
      if (demo) {
        await new Promise((resolve) => setTimeout(resolve, 500));
        snapshot = demoAction(snapshot, name, action);
      } else {
        await controlResource(snapshot.id, name, action);
      }
      if (detail === name && typeof action !== 'string') completedCommand = action.command;
    } catch (error) {
      const reason = error instanceof Error ? error.message : 'Check the Host and try again.';
      actionErrors.set(name, `Could not ${typeof action === 'string' ? action : action.command} ${name}. ${reason}`);
    } finally {
      // A poll already in flight can still contain the previous PID and actions.
      await loading;
      await load();
      pending.delete(name);
    }
  }
  function togglePause() {
    paused = !paused;
    if (!paused) load();
  }
  function focusInput(input: HTMLInputElement) {
    queueMicrotask(() => input.focus());
  }
  function shortcut(event: KeyboardEvent) {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      if (document.querySelector('dialog') && !modal) return;
      if (modal === 'search') close();
      else {
        close();
        modal = 'search';
      }
    } else if (event.key === 'Escape' && mobile) mobile = false;
  }

  async function stop() {
    if (!session || demo || stopping) return;
    stopping = true;
    try {
      const response = await api(`/api/sessions/${session.id}/stop`, { method: 'POST' });
      if (!response.ok) throw new Error();
      close();
      stopped = true;
      failure = '';
      snapshot = undefined;
      source = empty;
      connect('');
    } catch {
      close();
      failure = 'Unable to stop this Host. Check that it is still running.';
    } finally {
      stopping = false;
    }
  }
  onMount(() => {
    origin = location.origin;
    if (!demo) {
      const token = new URLSearchParams(location.hash.slice(1)).get('token');
      // SvelteKit finishes installing the root router after onMount returns.
      if (token !== null) queueMicrotask(() => replaceState(location.pathname, {}));
      connect(token);
    }
    fromLocation();
    try {
      const saved = JSON.parse(localStorage.getItem('pins') || 'null');
      if (Array.isArray(saved)) pins = saved;
      compact = localStorage.getItem('compact') === 'true';
      refresh = Number(localStorage.getItem('refresh')) || 5;
    } catch {
      // Ignore unavailable or stale preferences.
    }
    load();
    const timer = setInterval(() => {
      if (!document.hidden && !paused && !failure && !stopped && Date.now() - now >= refresh * 1000) load();
    }, 1000);
    return () => clearInterval(timer);
  });
</script>

<svelte:head>
  <title>{page} · Tanzanite</title>
  <link rel="icon" href={mark} />
</svelte:head>
<svelte:window onkeydown={shortcut} onpopstate={fromLocation} />
{#snippet actionError(name: string, message: string)}
  <div role="alert" class="notice" style="overflow-wrap: anywhere; margin-top: 12px">
    {message}
    <button class="icon" aria-label="Dismiss error" onclick={() => actionErrors.delete(name)}>
      <X size={16} />
    </button>
  </div>
{/snippet}
<div class="app" class:collapsed class:mobile class:compact>
  {#if mobile}<button class="scrim" aria-label="Close menu" onclick={() => (mobile = false)}></button>{/if}
  <aside>
    <button class="brand" onclick={() => navigate('Overview')}
      ><img src={mark} alt="" width="27" height="27" /> Tanzanite</button
    >
    <button class="quick" onclick={() => (modal = 'search')}><Search size={15} />Search<kbd>⌘ K</kbd></button>
    <nav>
      {#each groups as [title, first, last]}
        <div class="navgroup">{title}</div>
        {#each sections.slice(first, last) as label, i}
          {@const Icon = icons[first + i]}
          <button aria-current={label === page ? 'page' : undefined} onclick={() => navigate(label)}>
            <Icon size={16.5} />{label}
            {#if label === 'Resources' && resources.length}<span class="navcount">{resources.length}</span
              >{/if}
          </button>
        {/each}
      {/each}
      {#if resources.some((r) => pins.includes(r.name))}
        <div class="navgroup">Pinned</div>
        {#each resources.filter((r) => pins.includes(r.name)) as r}
          <button onclick={() => inspect(r)}
            ><ResourceIcon resource={r} size={16} /><span>{r.name}</span></button
          >
        {/each}
      {/if}
    </nav>
    <footer>
      <a href="https://github.com/Kayuse88/tanzanite#readme" target="_blank" rel="noreferrer"
        ><BookOpen size={16} /> Documentation <ArrowUpRight size={14} /></a
      >
      <button onclick={() => (modal = 'settings')}><Settings size={16} />Settings</button>
    </footer>
  </aside>

  <div class="workspace">
    <header>
      <button
        class="icon"
        aria-label="Toggle sidebar"
        onclick={() => {
          if (matchMedia('(max-width: 800px)').matches) mobile = !mobile;
          else collapsed = !collapsed;
        }}><PanelLeft size={17} /></button
      >
      <span class="divider"></span>
      <div class="workspace-name">
        <Layers3 size={16} /><span>{session ? workspace(session) : 'Host'}</span>
        {#if demo}<small>Demo</small>{/if}
      </div>
      <span class="crumb">/</span><span class="crumb-label">{page}</span>
      <div class="actions push">
        <button
          class="live"
          class:paused={paused || !!failure || stopped}
          title={stopped
            ? 'Session stopped'
            : failure
              ? 'Retry connection'
              : paused
                ? 'Resume updates'
                : 'Pause updates'}
          disabled={stopped}
          onclick={() => (failure ? load() : togglePause())}
        >
          <i></i>{stopped ? 'Stopped' : failure ? 'Offline' : paused ? 'Paused' : 'Live'}
          {#if failure}<RefreshCw size={13} />{:else if !stopped}
            {#if paused}<Play size={13} />{:else}<Pause size={13} />{/if}
          {/if}
        </button>
        {#if session}
          <span class="divider"></span>
          <button
            class="icon"
            aria-label="Session actions"
            title="Session actions"
            aria-haspopup="dialog"
            onclick={() => (modal = 'actions')}><Ellipsis size={19} /></button
          >
        {/if}
      </div>
    </header>

    <main>
      <div class="body">
        {#if stopped}
          <div class="empty">
            <Monitor size={24} />
            <h2>Host session stopped</h2>
            <p>Run <code>tanzanite run --open</code> to start a new session and open its dashboard.</p>
          </div>
        {:else if failure}
          <div class="empty" role="alert">
            <Monitor size={24} />
            <p>{failure}</p>
            <button class="btn" onclick={load} disabled={busy}>Retry</button>
          </div>
        {:else if !session}
          <div class="empty">Connecting to Tanzanite…</div>
        {:else}
          {#each actionErrors as [name, message]}
            {#if detail !== name}{@render actionError(name, message)}{/if}
          {/each}
          {#if page !== 'Resources'}
            <div class="title-row">
              <h1>{page}</h1>
              <div class="actions">
                {#if page !== 'Console logs'}
                  <label class="range btn"
                    ><Clock3 size={15} />{ranges.get(minutes)}<ChevronDown size={14} />
                    <select aria-label="Time range" bind:value={minutes}>
                      {#each ranges as [value, label]}<option {value}>{label}</option>{/each}
                    </select>
                  </label>
                {/if}
                <button
                  class="btn"
                  aria-label="Refresh"
                  title="Refresh"
                  disabled={busy}
                  onclick={() => {
                    consoleReload++;
                    load();
                  }}><RefreshCw size={14} class={busy ? 'spin' : ''} /></button
                >
              </div>
            </div>
          {/if}
          {#if page === 'Overview' || page === 'Resources'}
            {#if page === 'Overview'}
              <Overview
                {session}
                {data}
                {traces}
                {start}
                {end}
                open={(filter) => {
                  navigate('Traces');
                  mode = filter;
                }}
              />
            {/if}
            <Resources {resources} {inspect} {execute} {data} {start} {end} {demo} overview={page === 'Overview'} />
            {#if page === 'Overview'}
              <section class="recent">
                <div class="section-line">
                  <h2>Recent traces</h2>
                  <button class="link" onclick={() => navigate('Traces')}
                    >View all <ArrowRight size={14} /></button
                  >
                </div>
                <Signals
                  view="Traces"
                  recent
                  {traces}
                  {data}
                  {resources}
                  {navigate}
                  {start}
                  {end}
                  configure={() => (modal = 'settings')}
                />
              </section>
            {/if}
          {:else if page === 'Console logs'}
            <Console {session} {data} bind:service {paused} {consoleReload} />
          {:else}
            {#key page}
              <Signals
                view={page}
                {traces}
                {data}
                {resources}
                {navigate}
                {start}
                {end}
                bind:service
                bind:trace
                bind:mode
                configure={() => (modal = 'settings')}
              />
            {/key}
          {/if}
        {/if}
      </div>
    </main>
  </div>
</div>

{#if resource}
  <ResourceDetails
    {resources}
    {resource}
    {inspect}
    {execute}
    {demo}
    {close}
    {navigate}
    {pin}
    pinned={pins.includes(resource.name)}
  >
    {#if completedCommand}
      <p role="status" style="color: var(--green); overflow-wrap: anywhere">
        Command <code>{completedCommand}</code> completed.
      </p>
    {/if}
    {#if actionErrors.has(detail)}{@render actionError(detail, actionErrors.get(detail)!)}{/if}
  </ResourceDetails>
{:else if modal === 'actions'}
  <Modal title="Session actions" {close}>
    {#if session}
      <dl>
        <dt>Workspace</dt>
        <dd>{session.workspace}</dd>
        <dt>Run ID</dt>
        <dd><code>{session.id}</code></dd>
        <dt>Started</dt>
        <dd>{new Date(session.startedAt).toLocaleString()}</dd>
        <dt>Host PID</dt>
        <dd>{session.pid}</dd>
      </dl>
      {#if demo}<p>This demo uses simulated resources and telemetry. Endpoints copy sample addresses.</p>{/if}
    {/if}
    <button class="menu-line" onclick={() => (modal = 'settings')}
      ><Radio size={16} />Connect OpenTelemetry</button
    >
    <button
      class="menu-line"
      onclick={() => download(JSON.stringify({ session, data }, null, 2), 'tanzanite-snapshot.json')}
      ><Download size={16} />Export current snapshot</button
    >
    {#if !demo && session}<button class="menu-line danger" onclick={() => (modal = 'stop')}
        ><CircleStop size={16} />Stop Host session</button
      >{/if}
  </Modal>
{:else if modal === 'stop' && session && !demo}
  <Modal title="Stop Host session?" {close}>
    <p>
      This ends the session for <strong>{workspace(session)}</strong> ({session.id.slice(0, 8)}).
      {#if session.resources.some((r) => r.lifetime === 'Persistent')}
        Processes and session containers will stop. Running persistent containers will stay up.
      {:else}
        All resources will stop.
      {/if}
      Run <code>tanzanite run</code> again to start a new session.
    </p>
    <div class="actions confirm">
      <button class="btn" onclick={close}>Cancel</button><button
        class="btn danger"
        disabled={stopping}
        onclick={stop}>Stop session</button
      >
    </div>
  </Modal>
{:else if modal === 'settings'}
  <Modal title="Settings" {close}>
    <label class="setting"
      >Refresh interval<select
        bind:value={refresh}
        onchange={(e) => save('refresh', e.currentTarget.value)}
      >
        {#each [2, 5, 10, 30] as interval}<option value={interval}>{interval} seconds</option>{/each}
      </select></label
    >
    <label class="setting"
      >Compact rows<input
        type="checkbox"
        bind:checked={compact}
        onchange={(e) => save('compact', String(e.currentTarget.checked))}
      /></label
    >
    <h3>OpenTelemetry</h3>
    {#if demo}
      <p>
        This preview uses simulated data. Run <code>tanzanite run --open</code> in your workspace to view
        a live Host.
      </p>
    {:else if session && !failure}
      <p>
        The Host supplies defaults for local processes and preserves your existing configuration.
        Enable an OpenTelemetry SDK in each service to export logs, traces and metrics.
      </p>
      <pre class="config">OTEL_SERVICE_NAME={resources.find((r) => r.kind === 'process')?.name || 'api-service'}
OTEL_EXPORTER_OTLP_ENDPOINT={origin}
OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf</pre>
      <p>Each session keeps the latest 2,000 records per signal in memory until the Host stops.</p>
    {:else}
      <p>Open a running Host’s dashboard using the URL printed in your terminal.</p>
    {/if}
  </Modal>
{:else if modal === 'search'}
  <Modal title="Quick search" {close}>
    <label class="search"
      ><Search size={16} /><input
        type="search"
        placeholder="Search pages and resources…"
        aria-label="Search pages and resources"
        use:focusInput
        bind:value={query}
        onkeydown={(event) => {
          if (event.key === 'Enter') document.querySelector<HTMLButtonElement>('dialog .menu-line')?.click();
        }}
      /></label
    >
    {#each sections as label, i}
      {@const Icon = icons[i]}
      {#if label.toLowerCase().includes(match)}<button class="menu-line" onclick={() => navigate(label)}
          ><Icon size={16} />{label}<ArrowRight size={14} /></button
        >{/if}
    {/each}
    {#each resources as r}
      {#if r.name.includes(match)}<button class="menu-line" onclick={() => inspect(r)}
          ><ResourceIcon resource={r} size={16} />{r.name}<ArrowRight size={14} /></button
        >{/if}
    {/each}
    {#if !resources.some((r) => r.name.includes(match)) && !sections.some((s) => s
          .toLowerCase()
          .includes(match))}<div class="empty">No matches</div>{/if}
  </Modal>
{/if}
