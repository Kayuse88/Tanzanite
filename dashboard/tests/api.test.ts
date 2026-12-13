import assert from 'node:assert/strict';
import { test } from 'node:test';
import { api, connect } from '../src/lib/api.ts';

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
  await api('/api/sessions/run/stop', { method: 'POST', headers: { 'x-tanzanite': 'dashboard' } });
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
