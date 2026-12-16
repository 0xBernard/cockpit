import { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { createServer } from 'vite';

// Compile the actual Svelte store without starting a web server or calling a provider.
export const server = await createServer({
  root: fileURLToPath(new URL('../', import.meta.url)),
  configFile: false,
  plugins: [svelte()],
  resolve: { alias: { $lib: fileURLToPath(new URL('../src/lib', import.meta.url)) } },
  server: { middlewareMode: true, hmr: false, watch: null, ws: false },
  // SSR-only tests don't need the client bundle. Parallel Vite servers would
  // otherwise race to replace the same dependency cache.
  optimizeDeps: { noDiscovery: true, exclude: ['svelte'] }
});
after(() => server.close());
export const { cockpit } = await server.ssrLoadModule('/src/lib/stores/cockpit.svelte.ts');
export const { transport, GateConflictError } = await server.ssrLoadModule('/src/lib/transport/client.ts');
