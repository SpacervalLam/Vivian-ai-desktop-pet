import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';

const savedLang =
  (typeof localStorage !== 'undefined' && localStorage.getItem('vivian-lang')) || 'zh-CN';

// Lightweight i18next init for auxiliary windows that manage their own inline strings
// and only read/switch `i18n.language`, avoiding parsing the 556 KB full translation bundle.
void i18n.use(initReactI18next).init({
  resources: {},
  lng: savedLang,
  fallbackLng: 'zh-CN',
  nsSeparator: false,
  keySeparator: '.',
  interpolation: { escapeValue: false },
  returnNull: false,
});

export default i18n;
