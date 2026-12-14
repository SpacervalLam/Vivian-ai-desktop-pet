import React from 'react';
import { useTranslation } from 'react-i18next';
import { open as openShell } from '@tauri-apps/plugin-shell';
import { ExternalLink } from 'lucide-react';
import { sectionTitleStyle } from './SettingsFields';
import AppUpdateSettings, { useAppUpdate } from './AppUpdateSettings';

const PROJECT_URL = 'https://github.com/SpacervalLam/Vivian-ai-desktop-pet';

const AboutAvatar: React.FC = () => (
  <img src="/favicon.ico" alt="Vivian" />
);

interface AboutTabProps {
  appVersion: string;
  osInfo: string;
  appUpdate: ReturnType<typeof useAppUpdate>;
  saving: boolean;
}

const AboutTab: React.FC<AboutTabProps> = ({ appVersion, osInfo, appUpdate, saving }) => {
  const { t } = useTranslation();
  const openProject = (event: React.MouseEvent) => {
    event.preventDefault();
    void openShell(PROJECT_URL).catch(() => window.open(PROJECT_URL, '_blank', 'noopener,noreferrer'));
  };
  return (
    <>
      <div data-settings-section="true" style={sectionTitleStyle}>{t('config.section_about')}</div>
      <div className="settings-about-hero">
        <div className="settings-about-avatar">
          <AboutAvatar />
        </div>
        <div className="settings-about-name">Vivian</div>
        <div className="settings-about-sub">
          {t('config.about_subtitle')}
        </div>
        {appVersion && (
          <div className="settings-about-version">
            v{appVersion}
          </div>
        )}
      </div>
      <AppUpdateSettings update={appUpdate} saving={saving} />
      <div className="settings-about-meta">
        {[
          {
            label: t('config.about_project'),
            value: (
              <a
                href={PROJECT_URL}
                onClick={openProject}
                className="settings-about-link"
              >
                github.com/SpacervalLam/Vivian-ai-desktop-pet
                <ExternalLink size={12} aria-hidden="true" />
              </a>
            ),
          },
          { label: t('config.about_contact'), value: 'spacervallam@gmail.com' },
          ...(osInfo ? [{ label: t('config.about_os'), value: osInfo }] : []),
        ].map((row) => (
          <div key={row.label} className="settings-about-row">
            <span className="settings-about-row-label">{row.label}</span>
            <span className="settings-about-row-value">{row.value}</span>
          </div>
        ))}
      </div>
    </>
  );
};

export default React.memo(AboutTab);
