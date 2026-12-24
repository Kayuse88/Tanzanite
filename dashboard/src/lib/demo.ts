import type { Resource, ResourceAction, Session, Telemetry } from './types.ts';

// A local, deterministic session for exploring the UI before starting a Host.
function resource(
  name: string,
  command: string,
  port: number,
  protocol: string,
  dependencies: string[],
  pid: number | null
): Resource {
  return {
    name,
    kind: pid === null ? 'container' : 'process',
    command,
    pid,
    state: 'Running',
    health: protocol === 'http' ? 'Healthy' : undefined,
    actions: ['stop', 'restart'],
    endpoints: port ? { [protocol]: 'localhost:' + port } : {},
    dependencies,
    message: null
  };
}

export function demoAction(session: Session, name: string, action: ResourceAction): Session {
  if (typeof action !== 'string') return session;
  const running = action !== 'stop';
  return {
    ...session,
    resources: session.resources.map((r, index) => {
      if (r.name !== name || !r.actions.includes(action)) return r;
      const generation = (r.generation ?? 0) + Number(running);
      return {
        ...r,
        generation,
        state: running ? 'Running' : 'Stopped',
        health: running && r.endpoints.http ? 'Healthy' : undefined,
        health_message: undefined,
        actions: running ? ['stop', 'restart'] : ['start'],
        pid: running && r.kind === 'process' && !r.replicas ? 11000 + generation * 100 + index : null,
        replicas: r.replicas && Object.fromEntries(
          Object.keys(r.replicas).map((name) => [name, running ? 'Running' : 'Stopped'])
        )
      };
    })
  };
}

export function exampleSession(now: number): Session {
  return {
    id: 'demo',
    workspace: 'storefront',
    pid: 10834,
    startedAt: now - 5250000,
    resources: [
      resource('web-frontend', 'svelte-kit', 5173, 'http', ['api-service', 'auth-service'], 10912),
      {
        ...resource('api-service', 'rust-api', 8080, 'http', ['postgres', 'redis', 'rabbitmq'], 10913),
        health: 'Unhealthy',
        health_message: 'HTTP health check returned 503'
      },
      resource('auth-service', 'node', 3001, 'http', ['postgres', 'redis'], 10915),
      {
        ...resource('worker', 'python3', 0, '', ['rabbitmq', 'postgres'], 10918),
        pid: null,
        replicas: { 'worker-1': 'Running', 'worker-2': 'Running', 'worker-3': 'Running' }
      },
      resource('postgres', 'postgres:16', 5432, 'tcp', [], null),
      resource('redis', 'redis:7', 6379, 'tcp', [], null),
      resource('rabbitmq', 'rabbitmq:3-management', 15672, 'http', [], null)
    ]
  };
}

const routes = [
  'GET /api/products',
  'POST /api/cart',
  'GET /api/orders',
  'GET /api/products/:id',
  'POST /auth/session',
  'GET /api/categories',
  'GET /api/cart',
  'POST /api/checkout'
];
const hex = (n: number, length: number) => Math.trunc(n).toString(16).padStart(length, '0');
const noise = (x: number) => Math.abs(Math.sin(x * 17.827) * 1712.13) % 1;

export function demoTelemetry(now: number, minutes: number): Telemetry {
  const data: Telemetry = { logs: [], spans: [], metrics: [] };
  const step = 15000;
  const count = (minutes * 60000) / step;
  // Each interval includes HTTP requests plus downstream calls.
  const end = Math.floor(now / step) * step;
  for (let i = 0; i < count; i++) {
    const start = end - (count - i) * step;
    const x = start / step;
    const rate = Math.floor(16 + 6 * Math.sin(x / 3) + 5 * Math.cos(x / 1.5) + noise(x) * 12);
    const latency = 35 + 10 * Math.cos(x / 4) + noise(x + 13) * 19;
    const failures = noise(x - 7) > 0.8 ? Math.ceil(noise(x + 7) * 2) : 0;
    const durations: number[] = [];
    for (let j = 0; j < rate; j++) {
      const time = Math.round(start + ((j + 0.25) / rate) * step);
      const traceId = hex(time * 37, 32);
      const route = routes[Math.floor(noise(time) * routes.length)];
      const auth = route.includes('auth');
      const service = auth ? 'auth-service' : 'api-service';
      const duration = Math.round(latency * (0.32 + 0.78 * noise(time - 5)));
      if (!auth) durations.push(duration * 0.82);
      const error = j < failures;
      const backend = error || noise(time + 17) < 0.5 ? 'postgres' : j % 5 === 0 ? 'rabbitmq' : 'redis';
      const db = backend === 'postgres' ? 'SELECT' : backend === 'redis' ? 'GET' : 'publish';
      const status = error ? '503' : '200';
      const spanId = hex(time, 16);
      data.spans.push(
        {
          traceId,
          spanId,
          service: 'web-frontend',
          name: route,
          start: time,
          duration,
          error,
          attributes: { 'http.request.method': route.split(' ')[0], 'http.response.status_code': status }
        },
        {
          traceId,
          spanId: hex(time + 1, 16),
          parentSpanId: spanId,
          service,
          name: route,
          start: time + 2,
          duration: duration * 0.82,
          error,
          attributes: { 'http.response.status_code': status, 'server.port': auth ? '3001' : '8080' }
        },
        {
          traceId,
          spanId: hex(time + 2, 16),
          parentSpanId: hex(time + 1, 16),
          service: backend,
          name: db,
          start: time + 4,
          duration: duration * 0.47,
          error,
          attributes: { 'db.system': backend }
        }
      );
      data.logs.push({
        service,
        traceId,
        spanId: hex(time + 1, 16),
        time,
        severity: error ? 'ERROR' : j === 2 ? 'WARN' : 'INFO',
        message: error
          ? 'Database connection timed out'
          : j === 2
            ? 'Retrying request after cache miss'
            : route + ' ' + status + ' in ' + duration + 'ms',
        attributes: {
          'http.route': route.split(' ')[1],
          'http.response.status_code': status,
          'duration.ms': String(duration)
        }
      });
      if (j % 3 === 0)
        data.logs.push({
          service: 'web-frontend',
          traceId,
          spanId,
          time,
          severity: 'INFO',
          message: 'Request received · ' + route,
          attributes: {}
        });
      if (j % 4 === 0)
        data.logs.push({
          service: backend,
          time,
          traceId,
          severity: 'DEBUG',
          message: db + ' completed in ' + (duration * 0.47).toFixed(1) + ' ms',
          attributes: {}
        });
      if (j % 6 === 0)
        data.logs.push({
          service: 'worker',
          time,
          severity: 'INFO',
          message: 'Processed job ' + hex(time, 8),
          attributes: { 'service.instance.id': 'worker-' + (1 + ((x + j / 6) % 3 + 3) % 3) }
        });
    }
    for (const [index, service] of [
      'api-service',
      'web-frontend',
      'worker',
      'auth-service',
      'postgres',
      'redis',
      'rabbitmq'
    ].entries()) {
      data.metrics.push(
        {
          service,
          name: 'process.cpu.utilization',
          time: start,
          value: 7 + index + noise(x + index) * 8 + 4 * Math.sin(x / 6),
          unit: '%',
          attributes: {}
        },
        {
          service,
          name: 'process.memory.usage',
          time: start,
          value: 60 + index * 37 + noise(x + index) * 12 + 10 * Math.sin(x / 15),
          unit: 'MiB',
          attributes: {}
        }
      );
    }
    if (durations.length) {
      const bounds = [10, 20, 30, 40, 50];
      const buckets = [...bounds, null].map((upper, index) => {
        const lower = bounds[index - 1] ?? null;
        const count = durations.filter((d) => d > (lower ?? -Infinity) && d <= (upper ?? Infinity)).length;
        return { lower, upper, count };
      });
      const metric = { service: 'api-service', time: start, attributes: {} };
      data.metrics.push(
        {
          ...metric,
          name: 'http.server.request.duration.count',
          value: durations.length,
          unit: '1',
          distribution: { unit: 'ms', buckets }
        },
        {
          ...metric,
          name: 'http.server.request.duration.mean',
          value: durations.reduce((sum, d) => sum + d, 0) / durations.length,
          unit: 'ms'
        }
      );
    }
  }
  return data;
}
