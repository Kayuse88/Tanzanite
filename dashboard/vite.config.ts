import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [sveltekit()],
  // The Host embeds just index.html, including the two local fonts.
  build: { assetsInlineLimit: 128 * 1024 },
  environments: {
    client: {
      // The inline client has no HMR or external chunks to resolve.
      build: { rolldownOptions: { transform: { define: { 'import.meta': '{}' } } } }
    }
  },
  server: { host: '127.0.0.1', port: 5180 },
  preview: { host: '127.0.0.1', port: 5180 }
});
