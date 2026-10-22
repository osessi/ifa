import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// Tauri expects a fixed port and must not have its Rust sources watched by Vite.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // The orb's chunk is three.js (~550 kB, local, parsed once by the orb window only): the default
  // 500 kB warning would always fire for it.
  build: { chunkSizeWarningLimit: 600 },
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
  },
});
