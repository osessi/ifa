import { describe, expect, it } from 'vitest';
import mainSrc from '../main.tsx?raw';
import { galleryEnabled } from './galleryEnabled';

describe('dev gallery', () => {
  it('gallery_ignored_in_production', () => {
    expect(galleryEnabled(false, '?view=gallery')).toBe(false);
    expect(galleryEnabled(true, '?view=settings')).toBe(false);
    expect(galleryEnabled(true, '?view=gallery')).toBe(true);
    // The only import of the gallery sits behind the build-time DEV flag, so production drops the chunk.
    const imports = mainSrc.split('\n').filter((l) => l.includes("'./dev/Gallery'"));
    expect(imports.length).toBe(1);
    expect(imports[0]).toMatch(/import\.meta\.env\.DEV\b.*\?\s*import\('\.\/dev\/Gallery'\)/);
  });
});
