import assert from 'node:assert/strict';
import { test } from 'node:test';
import { api, connect, controlResource } from '../src/lib/api.ts';

test('only authenticated dashboard requests reach the Host and reloads reuse the tab token', async (t) => {
  const storage = new Map<string, string>();
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
  Object.defineProperty(globalThis, 'sessionStorage', {
    configurable: true,
    value: { getItem: storage.get.bind(storage), setItem: storage.set.bind(storage) }
  });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'sessionStorage', previous);
    else Reflect.deleteProperty(globalThis, 'sessionStorage');
  });
  const requests: Request[] = [];
  t.mock.method(globalThis, 'fetch', (path: string, options: RequestInit) => {
    requests.push(new Request(new URL(path, 'http://127.0.0.1:5000'), options));
    return Promise.resolve(new Response());
  });

  connect(null);
  await assert.rejects(api('/api/sessions'));
  connect('test-secret');
  await api('/api/sessions');
  connect(null);
  await api('/api/sessions/run/logs?name=web&follow=true');
  await api('/api/sessions/run/stop', { method: 'POST' });
  connect('');
  await assert.rejects(api('/api/sessions'));

  assert.equal(requests.length, 3);
  for (const request of requests) {
    assert.equal(request.headers.get('x-tanzanite-token'), 'test-secret');
    assert.equal(request.mode, 'same-origin');
    assert.equal(request.redirect, 'error');
    assert.ok(!request.url.includes('test-secret'));
  }
  assert.equal(requests[2].method, 'POST');
  assert.equal(requests[2].headers.get('x-tanzanite'), 'dashboard');
});

test('resource commands target only the named service and surface Host errors', async (t) => {
  const requests: Request[] = [];
  t.mock.method(globalThis, 'fetch', (path: string, options: RequestInit) => {
    requests.push(new Request(new URL(path, 'http://127.0.0.1:5000'), options));
    return Promise.resolve(
      path.endsWith('/restart')
        ? new Response('Already starting', { status: 409 })
        : new Response(null, { status: 204 })
    );
  });
  connect('test-secret');
  t.after(() => connect(''));
  await controlResource('run', 'web', 'stop');
  await controlResource('run', 'web', 'start');
  await assert.rejects(controlResource('run', 'api/v2', 'restart'), /Already starting/);
  assert.deepEqual(requests.map((r) => new URL(r.url).pathname), [
    '/api/sessions/run/resources/web/stop',
    '/api/sessions/run/resources/web/start',
    '/api/sessions/run/resources/api%2Fv2/restart'
  ]);
  for (const request of requests) {
    assert.equal(request.method, 'POST');
    assert.equal(request.headers.get('x-tanzanite-token'), 'test-secret');
    assert.equal(request.headers.get('x-tanzanite'), 'dashboard');
  }
});
