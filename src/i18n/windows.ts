import { isDeferredLocale, localeLoaders, localeTag, savedLanguage } from './catalogs';

export async function initializeWindowLanguage(lite: boolean) {
  if (lite) return import('./lite');

  // Start the selected catalog alongside the fallback bundle. ES modules
  // share this request with the backend, which handles any load failure.
  const locale = localeTag(savedLanguage());
  if (isDeferredLocale(locale)) void localeLoaders[locale]().catch(() => {});
  const full = await import('./index');
  await full.languageReady;
  return full;
}
