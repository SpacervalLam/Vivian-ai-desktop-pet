import { useState } from 'react';
import { Channel, invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-shell';
import { Download, ExternalLink, RefreshCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';

const releases = 'https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases';

type CheckResult =
  | { status: 'unpublished' | 'current' }
  | { status: 'manual_available'; version: string; reason: 'missing_public_key' | 'unregistered_install' | 'missing_update_package' }
  | { status: 'available' | 'ready'; version: string };

type UpdateState = CheckResult
  | { status: 'idle' | 'checking' | 'installing' }
  | { status: 'downloading'; version: string; percent: number };

export function useAppUpdate() {
  const [state, setState] = useState<UpdateState>({ status: 'idle' });
  const [error, setError] = useState('');

  async function check() {
    setError('');
    setState({ status: 'checking' });
    try {
      setState(await invoke<CheckResult>('check_app_update'));
    } catch (error) {
      setState({ status: 'idle' });
      setError(String(error));
    }
  }

  async function download(version: string) {
    setError('');
    setState({ status: 'downloading', version, percent: 0 });
    const progress = new Channel<number>((percent) => {
      setState((current) => current.status === 'downloading' ? { ...current, percent } : current);
    });
    try {
      await invoke('download_app_update', { version, progress });
      setState({ status: 'ready', version });
    } catch (error) {
      setState({ status: 'available', version });
      setError(String(error));
    }
  }

  async function install() {
    setError('');
    setState({ status: 'installing' });
    try {
      await invoke('install_app_update');
    } catch (error) {
      setState({ status: 'idle' });
      setError(String(error));
    }
  }

  return { state, error, check, download, install, openReleases: () => open(releases).catch((error) => setError(String(error))) };
}

export default function AppUpdateSettings({ update, saving }: { update: ReturnType<typeof useAppUpdate>; saving: boolean }) {
  const { t } = useTranslation();
  const { state, error, check, download, install, openReleases } = update;
  const busy = state.status === 'checking' || state.status === 'downloading' || state.status === 'installing';
  const description = state.status === 'idle' ? '' : t(`appUpdate.${state.status}`, {
    version: 'version' in state ? state.version : undefined,
    percent: state.status === 'downloading' ? state.percent : undefined,
  });

  return <section className="settings-about-meta settings-app-update" aria-label={t('appUpdate.title')}>
    <div className="settings-about-row settings-app-update-actions">
      <h2>{t('appUpdate.title')}</h2>
      <div>
        {state.status !== 'ready' && <button type="button" className="settings-data-button" disabled={busy} onClick={() => void check()}>
          <RefreshCw size={14} aria-hidden="true" />{t('appUpdate.check')}
        </button>}
        {state.status === 'available' && <button type="button" className="settings-data-button settings-data-button-primary" onClick={() => void download(state.version)}>
          <Download size={14} aria-hidden="true" />{t('appUpdate.download')}
        </button>}
        {state.status === 'ready' && <button type="button" className="settings-data-button settings-data-button-primary" disabled={saving} onClick={() => void install()}>
          <RefreshCw size={14} aria-hidden="true" />{t('appUpdate.restart')}
        </button>}
        <button type="button" className="settings-data-button" onClick={() => void openReleases()}>
          <ExternalLink size={14} aria-hidden="true" />{t('appUpdate.releases')}
        </button>
      </div>
    </div>
    {description && <p className="settings-app-update-status" role={state.status === 'downloading' ? undefined : 'status'}>{description}</p>}
    {state.status === 'manual_available' && <p className="settings-app-update-status">{t(`appUpdate.${state.reason}`)}</p>}
    {state.status === 'downloading' && <progress className="settings-app-update-progress" value={state.percent} max={100} aria-label={t('appUpdate.download')} />}
    {state.status === 'ready' && <p className="settings-app-update-status">{t('appUpdate.restartHelp')}</p>}
    {error && <div className="settings-app-update-error">
      <p role="alert">{t('appUpdate.failed')}</p>
      <details><summary>{t('appUpdate.errorDetails')}</summary><p>{error}</p></details>
    </div>}
  </section>;
}
