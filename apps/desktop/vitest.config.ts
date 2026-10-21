import { defineConfig } from 'vitest/config';

// Tests read stylesheets as text (`?raw`: token contrast, guards); without `css`, Vitest blanks them.
export default defineConfig({ test: { css: true } });
