import type { HealthStatus, Resource, ResourceAction, Session, Span, Telemetry } from './types.ts';

export const sections = [
  'Overview',
  'Resources',
  'Console logs',
  'Structured logs',
  'Traces',
  'Metrics'
] as const;
export type Section = (typeof sections)[number];
export type Navigate = (page: Section, resource?: string, traceId?: string) => void;
export const ranges = new Map([
  [5, 'Last 5 minutes'],
  [15, 'Last 15 minutes'],
  [30, 'Last 30 minutes'],
  [60, 'Last hour']
]);

export function workspace(session: Session) {
  return session.workspace.split(/[\\/]/).filter(Boolean).at(-1) || 'Host';
}

export function transitioning(resource: Resource, action?: ResourceAction): Resource {
  if (!action) return resource;
  const state = { start: 'Starting', stop: 'Stopping', restart: 'Restarting' }[action];
  // Never carry the previous workload's probe result into a new generation.
  return {
    ...resource,
    state,
    actions: [],
    pid: null,
    message: null,
    health: undefined,
    health_message: undefined
  };
}

export const healthColors = {
  Checking: 'var(--muted)',
  Healthy: 'var(--green)',
  Degraded: 'var(--amber)',
  Unhealthy: 'var(--red)'
} satisfies Record<HealthStatus, string>;

export function stateClass(resource: Resource) {
  if (/^running$/i.test(resource.state)) return 'running';
  if (/^(starting|restarting|stopping|pending|waiting|creating)/i.test(resource.state)) return 'waiting';
  if (
    /fail|error|unhealthy|notfound/i.test(resource.state) ||
    /exit code [1-9]/i.test(resource.message || '')
  )
    return 'error';
  return 'idle';
}

export function endpointUrl(name: string, address: string, schemes?: Resource['endpoint_schemes']) {
  const scheme = schemes?.[name] ?? name;
  if (!/^https?$/i.test(scheme) || !/^(?:localhost|127\.\d+\.\d+\.\d+|\[::1\]):\d+$/.test(address)) return null;
  return scheme.toLowerCase() + '://' + address;
}

export function formatTime(ms: number, precise = false) {
  const d = new Date(ms);
  if (!Number.isFinite(d.getTime())) return '—';
  return d.toTimeString().slice(0, 8) + (precise ? '.' + String(d.getMilliseconds()).padStart(3, '0') : '');
}

export function formatNumber(n: number) {
  return n.toLocaleString('en-US', { maximumFractionDigits: n === 0 || Math.abs(n) > 0.01 ? 2 : 5 });
}

export interface Trace {
  id: string;
  name: string;
  service: string;
  start: number;
  duration: number;
  error: boolean;
  spans: Span[];
}

export function groupTraces(spans: Span[]): Trace[] {
  const groups = new Map<string, Span[]>();
  for (const span of spans) {
    const list = groups.get(span.traceId) || [];
    list.push(span);
    groups.set(span.traceId, list);
  }
  return Array.from(groups, ([id, spans]) => {
    spans.sort((a, b) => a.start - b.start);
    const root = spans.find((s) => !s.parentSpanId) || spans[0];
    const start = spans[0].start;
    return {
      id,
      name: root.name,
      service: root.service,
      start,
      duration: Math.max(...spans.map((s) => s.start - start + s.duration)),
      error: spans.some((s) => s.error),
      spans
    };
  }).sort((a, b) => b.start - a.start);
}

export function buckets<T>(
  items: T[],
  start: number,
  end: number,
  timestamp: (item: T) => number,
  count: number
) {
  const result = Array.from({ length: count }, (): T[] => []);
  for (const item of items) {
    const time = timestamp(item);
    if (time < start || time > end) continue;
    const index = Math.min(count - 1, Math.floor((count * (time - start)) / (end - start)));
    result[index].push(item);
  }
  return result;
}

export function summary(traces: Trace[]) {
  const latency = traces.map((t) => t.duration).sort((a, b) => a - b);
  return [
    traces.length,
    latency[Math.ceil(latency.length * 0.95) - 1] || 0,
    traces.length ? (100 * traces.filter((t) => t.error).length) / traces.length : 0
  ];
}

export function selectTelemetry(data: Telemetry, session: Session | undefined, end: number, minutes: number) {
  const start = Math.max(end - 60_000 * minutes, session?.startedAt || 0);
  const names = new Set(session?.resources.map((r) => r.name));
  const within = (t: number, name: string) => t >= start && t <= end && (!session || names.has(name));
  const spans = data.spans.filter((s) => s.start >= start && s.start <= end);
  const traceIds = new Set(spans.filter((s) => !session || names.has(s.service)).map((s) => s.traceId));
  return {
    logs: data.logs.filter((l) => within(l.time, l.service)),
    spans: spans.filter((s) => traceIds.has(s.traceId)),
    metrics: data.metrics.filter((m) => within(m.time, m.service))
  };
}

export function download(text: string, name: string) {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
