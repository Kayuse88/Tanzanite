import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';

// Include only the single-page client and its notices in the Rust package.
const output = '../crates/tanzanite-host/dashboard-dist';
const html = readFileSync('build/index.html');
const licenses = [
  '@fontsource-variable/inter/LICENSE',
  '@fontsource-variable/jetbrains-mono/LICENSE',
  '@lucide/svelte/LICENSE',
  'simple-icons/LICENSE.md',
  '@sveltejs/kit/LICENSE',
  'svelte/LICENSE.md',
  'clsx/license',
  'devalue/LICENSE',
  'esm-env/LICENSE'
];
const notices = licenses.map((path) => {
  const name = path.slice(0, path.lastIndexOf('/'));
  return `${name}\n\n${readFileSync('node_modules/' + path, 'utf8').trim()}`;
});
mkdirSync(output, { recursive: true });
writeFileSync(output + '/index.html.gz', gzipSync(html, { level: 9 }));
writeFileSync(output + '/THIRD-PARTY-NOTICES.txt', notices.join('\n\n---\n\n') + '\n');
