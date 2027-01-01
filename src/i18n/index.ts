import i18n, { type BackendModule } from 'i18next';
import { initReactI18next } from 'react-i18next';
import { isDeferredLocale, localeLoaders, localeTag, savedLanguage } from './catalogs';

import { stickerTranslations } from './stickers';
import { speechSettingsTranslations } from './speechSettings';
import { recordTranslations } from './records';
import { storageSettingsTranslations } from './storageSettings';
import { appUpdateTranslations } from './appUpdate';
import { modelCompatibilityTranslations } from './modelCompatibility';
import zhCN from './locales/zh-CN';

function translation(language: 'zh-CN' | 'en' | 'ja', messages: object) {
  return {
    stickers: stickerTranslations[language],
    speechSettings: speechSettingsTranslations[language],
    storageSettings: storageSettingsTranslations[language],
    appUpdate: appUpdateTranslations[language],
    modelCompatibility: modelCompatibilityTranslations[language],
    records: recordTranslations[language],
    ...messages,
  };
}

// Keep the fallback available even if a locale chunk fails to load.
// i18next also probes region and base tags such as en-US and zh.
const catalogs: BackendModule = {
  type: 'backend',
  init() {},
  read(language, namespace, done) {
    if (namespace !== 'translation' || !isDeferredLocale(language)) {
      done(null, {});
      return;
    }
    void localeLoaders[language]().then(
      ({ default: messages }) => done(null, translation(language, messages)),
      error => done(error, null),
    );
  },
};

export const languageReady = i18n.use(catalogs).use(initReactI18next).init({
  resources: { 'zh-CN': { translation: translation('zh-CN', zhCN) } },
  // Workbench pages register all languages on demand. Keep them separate so
  // a partial registration cannot mark the main translation bundle as loaded.
  fallbackNS: 'workbench',
  partialBundledLanguages: true,
  lng: savedLanguage(),
  fallbackLng: 'zh-CN',
  nsSeparator: false,
  keySeparator: '.',
  interpolation: { escapeValue: false },
  returnNull: false,
});

// Load into the store before switching. Changing back to a cached language
// must not wait for an older request or be undone when that request finishes.
let revision = 0;
export async function setWindowLanguage(lng: string) {
  const ticket = ++revision;
  const locale = localeTag(lng);
  if (isDeferredLocale(locale) && !i18n.hasResourceBundle(locale, 'translation')) {
    await i18n.reloadResources([locale], ['translation']);
  }
  if (ticket === revision) return i18n.changeLanguage(lng);
}

export const changeLanguage = (lng: string) => {
  if (typeof localStorage !== 'undefined') {
    localStorage.setItem('vivian-lang', lng);
  }
  return setWindowLanguage(lng);
};

export default i18n;
