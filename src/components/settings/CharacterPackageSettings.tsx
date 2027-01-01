import { listen } from '@tauri-apps/api/event';
import { Upload, Download, Info, Check, RotateCw, Trash2, UserRound } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { characterAssetSource, type CharacterPackageStatus } from '../../characterPackages';
import ClearConfirmDialog from '../ClearConfirmDialog';
import { ToggleField } from './SettingsFields';
import { characterPackageCopy } from './characterPackageCopy';
import './CharacterPackageSettings.css';

function CharacterThumbnail({ portrait, idle = null }: { portrait: string | null; idle?: string | null }) {
  const [failedPortrait, setFailedPortrait] = useState<string>();
  const [failedIdle, setFailedIdle] = useState<string>();
  const showPortrait = portrait && portrait !== failedPortrait;
  const source = showPortrait ? portrait : idle;
  return (
    <span className="character-pack-avatar" aria-hidden="true">
      {source && (showPortrait || source !== failedIdle)
        ? <img className={showPortrait ? 'character-pack-portrait' : 'character-pack-idle'}
            src={source} alt="" onError={() => (showPortrait ? setFailedPortrait : setFailedIdle)(source)} />
        : <UserRound size={18} />}
    </span>
  );
}

interface Update {
  id: string;
  name: string;
  current_version: string;
  version: string;
}

interface BatchItem {
  source: string;
  id: string | null;
  error: string | null;
}

export default function CharacterPackageSettings({ autoUpdate, onAutoUpdateChange }: {
  autoUpdate: boolean;
  onAutoUpdateChange: (enabled: boolean) => void;
}) {
  const { i18n } = useTranslation();
  const copy = characterPackageCopy[i18n.language.startsWith('zh') ? 'zh' : i18n.language.startsWith('ja') ? 'ja' : 'en'];
  const [status, setStatus] = useState<CharacterPackageStatus>();
  const [busy, setBusy] = useState<'checking' | 'importing' | 'updating' | 'uninstalling'>();
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [batch, setBatch] = useState<BatchItem[]>();
  const [updates, setUpdates] = useState<Update[]>();
  const [selected, setSelected] = useState<string[]>([]);
  const [uninstallTarget, setUninstallTarget] = useState<{ id: string; name: string } | null>(null);
  const [deleteData, setDeleteData] = useState(false);
  const statusRevision = useRef(0);
  const refresh = useCallback(async () => {
    const revision = ++statusRevision.current;
    const value = await invoke<CharacterPackageStatus>('character_package_status');
    if (revision === statusRevision.current) setStatus(value);
  }, []);
  useEffect(() => {
    let disposed = false;
    function load() {
      if (!disposed) void refresh().catch(err => { if (!disposed) setError(String(err)); });
    }
    const changed = listen('character-package:changed', load);
    const automatic = listen<BatchItem[]>('character-package:auto-update', event => {
      if (!disposed) setBatch(event.payload);
      load();
    });
    void Promise.all([changed, automatic]).then(() => { if (!disposed) load(); })
      .catch(err => { if (!disposed) setError(String(err)); });
    return () => {
      disposed = true;
      statusRevision.current++;
      for (const subscription of [changed, automatic]) void subscription.then(stop => stop()).catch(() => undefined);
    };
  }, [refresh]);

  const available = updates?.filter(update => status?.installed.some(pkg =>
    pkg.id === update.id && pkg.version === update.current_version && !pkg.pending_update)) ?? [];
  const chosen = available.filter(update => selected.includes(update.id));

  async function run(action: NonNullable<typeof busy>, operation: () => Promise<void>) {
    setBusy(action);
    setError('');
    setNotice('');
    setBatch(undefined);
    try {
      await operation();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(undefined);
    }
  }

  const canUninstallAny = (status?.installed.length ?? 0) > 1;

  const confirmUninstall = () => {
    if (!uninstallTarget) return;
    const target = uninstallTarget;
    const keepData = !deleteData;
    void run('uninstalling', async () => {
      try {
        const removal = await invoke<{ warning?: string; cleanup_pending: boolean }>('uninstall_character_package', { id: target.id, keepData });
        setUpdates(list => list?.filter(update => update.id !== target.id));
        setSelected(ids => ids.filter(id => id !== target.id));
        setUninstallTarget(null);
        setDeleteData(false);
        await refresh();
        if (!removal?.cleanup_pending) setNotice(copy.uninstalledNotice(target.name, keepData));
        if (removal?.warning) setError(removal.warning);
      } catch (err) {
        setUninstallTarget(null);
        setDeleteData(false);
        throw err;
      }
    });
  };

  const importPackages = () => run('importing', async () => {
    const sources = await open({ multiple: true, filters: [{ name: copy.title, extensions: ['zip'] }] });
    if (!sources?.length) return;
    setBatch(await invoke<BatchItem[]>('import_character_packages', { sources }));
    await refresh();
  });

  const check = () => run('checking', async () => {
    setUpdates(undefined);
    const found = await invoke<Update[]>('check_character_package_updates');
    setUpdates(found);
    setSelected(found.map(update => update.id));
    await refresh();
  });

  const updatePackages = () => run('updating', async () => {
    const results = await invoke<BatchItem[]>('update_character_packages', {
      updates: chosen.map(({ id, version }) => ({ id, version })),
    });
    setBatch(results);
    setUpdates(list => list?.filter(update => !results.some(item => item.id === update.id)));
    await refresh();
  });

  return <section className="character-pack-settings" aria-label={copy.title}>
    <header className="character-pack-toolbar">
      <div><h4>{copy.title}</h4><p>{copy.description}</p></div>
      <div className="character-pack-actions">
        <button type="button" disabled={!!busy} onClick={() => void check()}><RotateCw size={14} aria-hidden="true"/>{busy === 'checking' ? copy.checking : copy.check}</button>
        <button type="button" disabled={!!busy} onClick={() => void importPackages()}><Upload size={14} aria-hidden="true"/>{busy === 'importing' ? copy.importing : copy.import}</button>
      </div>
    </header>
    <ToggleField label={copy.autoUpdate} help={copy.autoHelp} value={autoUpdate} onChange={onAutoUpdateChange} />
    {available.length > 0 && <fieldset className="character-pack-updates" disabled={!!busy}>
      <legend>{copy.available}</legend>
      <div className="character-pack-update-toolbar">
        <label><input type="checkbox" checked={chosen.length === available.length}
          onChange={event => setSelected(event.target.checked ? available.map(update => update.id) : [])} />{copy.selectAll}</label>
        <button type="button" disabled={!chosen.length} onClick={() => void updatePackages()}>
          <Download size={14} aria-hidden="true"/>{busy === 'updating' ? copy.updating : copy.updateSelected(chosen.length)}
        </button>
      </div>
      {available.map(update => <label className="character-pack-update-row" key={update.id}>
        <input type="checkbox" checked={selected.includes(update.id)} onChange={event => {
          const checked = event.target.checked;
          setSelected(ids => checked ? [...ids, update.id] : ids.filter(id => id !== update.id));
        }} />
        <span>{update.name}</span><small>v{update.current_version} → v{update.version}</small>
      </label>)}
    </fieldset>}
    <div className="character-pack-residents">
      {status?.installed.map(pkg => {
        const active = status.active.some(item => item.manifest.id === pkg.id);
        const pending = pkg.pending_update || !active;
        const initialized = status.initialized?.includes(pkg.id) ?? active;
        const label = pkg.pending_update ? copy.waiting : !active ? copy.preparing : initialized ? copy.resident
          : status.initializing ? copy.initializing : copy.initializationFailed;
        return <div className="character-pack-resident" key={pkg.id}><CharacterThumbnail
          key={pkg.avatar_path ?? pkg.idle_path ?? pkg.id}
          portrait={pkg.avatar_path ? convertFileSrc(pkg.avatar_path) : null}
          idle={pkg.idle_path
            ? convertFileSrc(pkg.idle_path)
            : (characterAssetSource(`/chibi/${pkg.id}-idle-animated.webp`)
              ?? characterAssetSource(`/chibi/${pkg.id}-idle-sheet.webp`)
              ?? characterAssetSource(`/chibi/motion/${pkg.id}/${pkg.id}-idle-animated.webp`)
              ?? characterAssetSource(`/chibi/motion/${pkg.id}/${pkg.id}-idle-sheet.webp`))}
        /><div><strong>{pkg.name}</strong><small>v{pkg.version}</small></div>
          <span className={`character-state${pending ? ' is-pending' : ''}`}>{pending ? <RotateCw size={11} aria-hidden="true"/> : <Check size={11} aria-hidden="true"/>}{label}</span>
          <button
            type="button"
            className="character-pack-uninstall-btn"
            disabled={!!busy || !canUninstallAny}
            title={canUninstallAny ? copy.uninstall : copy.uninstallDisabledLast}
            aria-label={canUninstallAny ? `${copy.uninstall} ${pkg.name}` : copy.uninstallDisabledLast}
            onClick={() => {
              setDeleteData(false);
              setUninstallTarget({ id: pkg.id, name: pkg.name });
            }}
          >
            <Trash2 size={13} aria-hidden="true" />
          </button>
        </div>;
      })}
    </div>
    <p className="character-pack-hint"><Info size={12} aria-hidden="true"/><span>{copy.hint}</span></p>
    {status?.errors?.map((error,i)=><p role="alert" key={i}>{error}</p>)}
    {status?.pending_cleanup?.map(({ id, ticket, error: reason }) => (
      <div role="alert" key={ticket}>
        <p>{copy.cleanupPending(id)} {reason}</p>
        <button type="button" disabled={!!busy} onClick={() => void run('uninstalling', async () => {
          try {
            await invoke('retry_character_cleanup', { id, ticket });
            setNotice(copy.uninstalledNotice(id, false));
          } finally { await refresh(); }
        })}>{copy.retryCleanup}</button>
      </div>
    ))}
    {notice && <p role="status"><Check size={13} aria-hidden="true"/><span>{notice}</span></p>}
    {updates?.length === 0 && !batch && !notice && <p role="status">{copy.noUpdates}</p>}
    {error && <p role="alert">{error}</p>}
    {batch && <>
      <p role="status">{copy.batchResult(batch.filter(item => !item.error).length, batch.filter(item => item.error).length)}</p>
      {batch.map((item, index) => item.error && <p role="alert" key={`${index}-${item.source}`}>{item.source} · {item.error}</p>)}
    </>}
    <ClearConfirmDialog
      open={uninstallTarget !== null}
      loading={busy === 'uninstalling'}
      danger
      title={uninstallTarget ? copy.uninstallTitle(uninstallTarget.name) : undefined}
      message={uninstallTarget ? copy.uninstallMessage(uninstallTarget.name) : undefined}
      confirmLabel={copy.uninstallConfirm}
      cancelLabel={copy.uninstallCancel}
      loadingLabel={copy.uninstalling}
      onCancel={() => {
        setUninstallTarget(null);
        setDeleteData(false);
      }}
      onConfirm={confirmUninstall}
    >
      <div className="character-pack-uninstall-option">
        <label className="character-pack-uninstall-check">
          <input
            type="checkbox"
            checked={deleteData}
            disabled={busy === 'uninstalling'}
            onChange={event => setDeleteData(event.target.checked)}
          />
          <span>{copy.deleteDataLabel}</span>
        </label>
        <p className={`character-pack-uninstall-note${deleteData ? ' is-danger' : ''}`}>
          {deleteData ? copy.deleteDataHelpPurge : copy.deleteDataHelpKeep}
        </p>
      </div>
    </ClearConfirmDialog>
  </section>;
}
