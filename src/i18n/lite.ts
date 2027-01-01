import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { savedLanguage } from './catalogs';

// Lightweight i18next init for auxiliary windows that manage their own inline strings
// and only read/switch `i18n.language`, without loading the full catalogs.
void i18n.use(initReactI18next).init({
  resources: {},
  lng: savedLanguage(),
  fallbackLng: 'zh-CN',
  nsSeparator: false,
  keySeparator: '.',
  interpolation: { escapeValue: false },
  returnNull: false,
});

export default i18n;
