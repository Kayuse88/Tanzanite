import type { ResourceAction } from './types.ts';

// A dashboard token is scoped to one Host and this browser tab. Only the
// first visit includes it in the URL. A refresh can recover it from storage.
const storageKey = 'tanzanite.dashboard.token';
let token = '';

export function connect(fragmentToken: string | null) {
  token = fragmentToken ?? '';
  try {
    if (fragmentToken === null) token = sessionStorage.getItem(storageKey) || '';
    else sessionStorage.setItem(storageKey, token);
  } catch {
    // Storage may be disabled. The initial URL still works in memory.
  }
}

export async function api(path: `/api/${string}`, options: RequestInit = {}) {
  if (!token) throw new Error('Missing dashboard token');
  const headers = new Headers(options.headers);
  headers.set('x-tanzanite-token', token);
  if (options.method === 'POST') headers.set('x-tanzanite', 'dashboard');
  return fetch(path, {
    ...options,
    headers,
    mode: 'same-origin',
    referrerPolicy: 'origin',
    redirect: 'error',
    cache: 'no-store'
  });
}

export async function controlResource(id: string, name: string, action: ResourceAction) {
  const path = typeof action === 'string' ? action : 'commands/' + encodeURIComponent(action.command);
  const response = await api(
    `/api/sessions/${encodeURIComponent(id)}/resources/${encodeURIComponent(name)}/${path}`,
    { method: 'POST' }
  );
  if (!response.ok) throw new Error((await response.text()).trim() || `Host returned HTTP ${response.status}.`);
}
