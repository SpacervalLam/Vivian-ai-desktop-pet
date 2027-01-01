export function savedLanguage() {
  return (typeof localStorage !== 'undefined' && localStorage.getItem('vivian-lang')) || 'zh-CN';
}

export const localeLoaders = {
  en: () => import('./locales/en'),
  ja: () => import('./locales/ja'),
};

export function isDeferredLocale(language: string): language is keyof typeof localeLoaders {
  return Object.prototype.hasOwnProperty.call(localeLoaders, language);
}

export function localeTag(language: string) {
  return language.split('-')[0].toLowerCase();
}
