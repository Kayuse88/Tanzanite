import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buckets,
  endpointUrl,
  groupTraces,
  selectTelemetry,
  stateClass,
  summary,
  transitioning
} from '../src/lib/model.ts';
import { demoAction, demoTelemetry, exampleSession } from '../src/lib/demo.ts';
import type { Span, Telemetry } from '../src/lib/types.ts';

const root: Span = {
  traceId: 'a',
  spanId: '1',
  name: 'GET /',
  service: 'web-frontend',
  start: 2000,
  duration: 80,
  error: false,
  attributes: {}
};
const child: Span = {
  ...root,
  parentSpanId: '1',
  spanId: '2',
  service: 'other',
  name: 'db',
  start: 2010,
  duration: 72,
  error: true
};

test('a slow or failed child counts once and does not replace the root operation', () => {
  const traces = groupTraces([child, { ...root, traceId: 'b', start: 3000, duration: 10 }, root]);
  assert.deepEqual(
    traces.map((t) => t.id),
    ['b', 'a']
  );
  assert.equal(traces[1].name, 'GET /');
  assert.equal(traces[1].duration, 82);
  assert.equal(traces[1].error, true);
  assert.deepEqual(summary(traces), [2, 82, 50]);
  assert.deepEqual(summary([]), [0, 0, 0]);
});

test('session bounds include related spans without including other services or earlier runs', () => {
  const session = { ...exampleSession(4000), startedAt: 1900 };
  const data: Telemetry = {
    spans: [root, child, { ...child, traceId: 'unrelated' }, { ...root, traceId: 'old', start: 1800 }],
    metrics: [],
    logs: [{ time: 2100, service: 'other', severity: 'WARN', message: 'not from this run', attributes: {} }]
  };
  assert.deepEqual(selectTelemetry(data, session, 4000, 15), { spans: [root, child], metrics: [], logs: [] });
  assert.deepEqual(selectTelemetry(data, undefined, 4000, 15), data);
});

test('buckets count boundaries once and ignore out-of-range timestamps', () => {
  assert.deepEqual(
    buckets([-2, 0, 4, 5, 6, 10, 11], 0, 10, (n) => n, 2),
    [
      [0, 4],
      [5, 6, 10]
    ]
  );
});

test('demo windows retain trace and log identities as the time range changes', () => {
  const now = 1800000000000;
  const short = demoTelemetry(now, 5);
  const long = demoTelemetry(now, 15);
  assert.ok(long.spans.length > short.spans.length);
  assert.deepEqual(selectTelemetry(long, undefined, now, 5), short);
});

test('health results remain separate from process state and clear on restart', () => {
  const session = exampleSession(0);
  const api = session.resources[1];
  assert.equal(api.health, 'Unhealthy');
  assert.equal(stateClass(api), 'running');
  assert.match(api.health_message!, /503/);
  const pending = transitioning(api, 'restart');
  assert.equal(pending.health, undefined);
  assert.equal(pending.health_message, undefined);
  const restarted = demoAction(session, api.name, 'restart').resources[1];
  assert.equal(restarted.health, 'Healthy');
  assert.equal(restarted.health_message, undefined);
  assert.equal(stateClass(restarted), 'running');
  assert.equal(session.resources.find((r) => r.name === 'worker')?.health, undefined);
});

test('commands suppress further actions until the resource has settled', () => {
  const resource = exampleSession(0).resources[0];
  for (const action of ['start', 'stop', 'restart'] as const) {
    const busy = transitioning(resource, action);
    assert.equal(stateClass(busy), 'waiting');
    assert.deepEqual(busy.actions, []);
    assert.equal(busy.pid, null);
  }
  assert.equal(transitioning(resource), resource);
  assert.deepEqual(resource.actions, ['stop', 'restart']);
});

test('demo controls leave other services and public endpoints intact', () => {
  const initial = exampleSession(0);
  const [web] = initial.resources;
  const stopped = demoAction(initial, web.name, 'stop');
  assert.equal(stopped.resources[0].state, 'Stopped');
  assert.equal(stopped.resources[0].health, undefined);
  assert.deepEqual(stopped.resources[0].actions, ['start']);
  assert.equal(stopped.resources[0].pid, null);
  assert.deepEqual(stopped.resources.slice(1), initial.resources.slice(1));
  const started = demoAction(stopped, web.name, 'start');
  assert.equal(started.resources[0].health, 'Healthy');
  assert.deepEqual(started.resources[0].actions, ['stop', 'restart']);
  assert.notEqual(started.resources[0].pid, web.pid);
  assert.deepEqual(started.resources[0].endpoints, web.endpoints);
  const restarted = demoAction(started, 'postgres', 'restart');
  assert.equal(restarted.resources[0], started.resources[0]);
  const db = restarted.resources.find((r) => r.name === 'postgres')!;
  assert.equal(db.state, 'Running');
  assert.equal(db.generation, 1);
  assert.equal(db.pid, null);
});

test('endpoint schemes override web names and retain loopback link restrictions', () => {
  const schemes = { admin: 'https', http: 'tcp', custom: 'javascript' };
  assert.equal(endpointUrl('admin', '127.0.0.1:5000', schemes), 'https://127.0.0.1:5000');
  assert.equal(endpointUrl('http', '127.0.0.1:5000', schemes), null);
  assert.equal(endpointUrl('https', '[::1]:4000', schemes), 'https://[::1]:4000');
  assert.equal(endpointUrl('custom', 'localhost:5000', schemes), null);
  assert.equal(endpointUrl('admin', '192.168.0.1:5000', schemes), null);
  assert.equal(endpointUrl('admin', 'localhost:5000@example.org', schemes), null);
});

test('links are limited to web endpoints on loopback and exit failures are visible', () => {
  assert.equal(endpointUrl('http', '127.0.0.1:5000'), 'http://127.0.0.1:5000');
  assert.equal(endpointUrl('https', '[::1]:4000'), 'https://[::1]:4000');
  assert.equal(endpointUrl('tcp', '127.0.0.1:6379'), null);
  assert.equal(endpointUrl('http', 'localhost:5000@example.org'), null);
  assert.equal(
    stateClass({ ...exampleSession(0).resources[0], state: 'Exited', message: 'exit code 1' }),
    'error'
  );
});
