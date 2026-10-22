/**
 * `?view=gallery` opens the visual review gallery, in a dev build only. `main.tsx` imports the gallery behind
 * `import.meta.env.DEV`, so a production build does not even contain it.
 */
export function galleryEnabled(isDev: boolean, search: string): boolean {
  return isDev && new URLSearchParams(search).get('view') === 'gallery';
}
