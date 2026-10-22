import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// Tauri expects a fixed port and must not have its Rust sources watched by Vite.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // three.js is one shared chunk for the orb and the graph (~740 kB: R3F keeps the whole namespace), local,
  // parsed once per window; the default 500 kB warning would always fire for it.
  build: { chunkSizeWarningLimit: 800 },
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
  },
});
