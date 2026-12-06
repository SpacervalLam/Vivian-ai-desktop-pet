import React, { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';

interface Preview {
  key: string;
  name: string;
  version: string;
  description: string;
  previous_version: string | null;
  fingerprint: string;
  missing_requirements: string[];
  skills?: string[];
  tool_definitions?: { name: string; description?: string; script?: string }[];
  mcp_servers?: { id: string; name?: string; command?: string; args?: string[]; url?: string }[];
  js_sources?: { path: string; source: string }[];
  protocol_sources?: { path: string; source: string }[];
  data_and_guidance?: { path: string; content: string }[];
  providers?: string | null;
  embeddings?: string | null;
  validation?: { powershell_scripts_checked: number };
}
interface Candidate { id: string; name: string; version: string; activated: boolean }
type Translate = (cn: string, en: string, jp?: string) => string;

function PackageReview({ preview, say }: { preview: Preview; say: Translate }) {
  const tools = preview.tool_definitions ?? [];
  const servers = preview.mcp_servers ?? [];
  const scripts = preview.js_sources ?? [];
  const protocols = preview.protocol_sources ?? [];
  const guidance = preview.data_and_guidance?.filter(file => file.path.toLowerCase().endsWith('.md')).map(file => file.path) ?? preview.skills ?? [];
  const providerFiles = [preview.providers, preview.embeddings].filter(Boolean);
  const scriptCount = preview.validation?.powershell_scripts_checked ?? 0;
  return <div className="plugin-review-content">
    <header>
      <strong>{preview.name}</strong>
      <span>{preview.previous_version ? `${preview.previous_version} → ${preview.version}` : `${say('新插件', 'New plugin', '新規プラグイン')} · ${preview.version}`}</span>
    </header>
    {preview.description && <p>{preview.description}</p>}
    {preview.validation && <p className="plugin-review-check" role="status">{say('结构校验通过', 'Structure validated', '構造検証済み')}{scriptCount > 0 && ` · ${say(`${scriptCount} 个 PowerShell 脚本通过静态检查`, `${scriptCount} PowerShell scripts passed static checks`, `${scriptCount} 件の PowerShell スクリプトの静的検証済み`)}`}</p>}
    {preview.missing_requirements.length > 0 && <div className="plugin-review-missing" role="alert">
      <strong>{say('缺少依赖', 'Missing requirements', '不足している依存関係')}</strong>
      <ul>{preview.missing_requirements.map((item, index) => <li key={index}>{item}</li>)}</ul>
    </div>}
    {tools.length > 0 && <section aria-label={say('PowerShell 工具', 'PowerShell tools', 'PowerShell ツール')}>
      <h4>{say('PowerShell 工具', 'PowerShell tools', 'PowerShell ツール')}</h4>
      <ul>{tools.map(tool => <li key={tool.name}>
        <strong>{tool.name}</strong>{tool.description && <span className="plugin-review-secondary">{tool.description}</span>}
        {tool.script && <details><summary>{say('查看脚本', 'View script', 'スクリプトを表示')}</summary><pre>{tool.script}</pre></details>}
      </li>)}</ul>
    </section>}
    {servers.length > 0 && <section aria-label={say('MCP 服务', 'MCP services', 'MCP サービス')}>
      <h4>{say('MCP 服务', 'MCP services', 'MCP サービス')}</h4>
      <ul>{servers.map(server => <li key={server.id}>
        <strong>{server.name || server.id}</strong>
        {server.url && <code>{server.url}</code>}
        {server.command && <code>{[server.command, ...(server.args ?? []).map(arg => JSON.stringify(arg))].join(' ')}</code>}
      </li>)}</ul>
    </section>}
    {(scripts.length > 0 || protocols.length > 0) && <section aria-label={say('扩展代码', 'Extension code', '拡張コード')}>
      <h4>{say('扩展代码', 'Extension code', '拡張コード')}</h4>
      {[...scripts, ...protocols].map((file, index) => <details key={index}><summary>{file.path}</summary><pre>{file.source}</pre></details>)}
    </section>}
    {(guidance.length > 0 || providerFiles.length > 0) && <section aria-label={say('技能和预设', 'Skills and presets', 'スキルとプリセット')}>
      <h4>{say('技能和预设', 'Skills and presets', 'スキルとプリセット')}</h4>
      <ul>{[...guidance, ...providerFiles].map((path, index) => <li key={index}>{path}</li>)}</ul>
    </section>}
    <details className="plugin-review-raw"><summary>{say('完整内容和指纹', 'Full contents and fingerprint', '全体の内容と指紋')}</summary>
      <code>{preview.fingerprint}</code><pre>{JSON.stringify(preview, null, 2)}</pre>
    </details>
  </div>;
}
export default function PluginInstallPanel({ onInstalled }: { onInstalled: () => Promise<void> }) {
  const { i18n } = useTranslation();
  const zh = i18n.language.startsWith('zh'), ja = i18n.language.startsWith('ja');
  const say = (cn: string, en: string, jp = en) => zh ? cn : ja ? jp : en;
  const [source, setSource] = useState('');
  const [preview, setPreview] = useState<Preview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [candidates, setCandidates] = useState<Candidate[]>([]);
  const [candidateReview, setCandidateReview] = useState<{ id: string; preview: Preview } | null>(null);
  const [candidateError, setCandidateError] = useState('');
  const refreshCandidates = useCallback(async () => {
    const items = await invoke<Candidate[]>('list_plugin_candidates');
    setCandidates(items.filter(item => !item.activated));
  }, []);
  useEffect(() => {
    const refresh = () => { void refreshCandidates().catch(error => console.debug('Plugin candidates unavailable', error)); };
    refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => window.clearInterval(timer);
  }, [refreshCandidates]);
  const button: React.CSSProperties = { padding: '5px 12px', border: '1px solid var(--panel-border)', borderRadius: 7, background: 'var(--panel-surface)', color: 'var(--panel-text)', cursor: 'pointer' };
  const select = async (directory: boolean) => {
    setError(''); setMessage('');
    try {
      const path = await open({ directory, multiple: false, ...(directory ? {} : { filters: [{ name: 'Plugin ZIP', extensions: ['zip'] }] }) });
      if (typeof path !== 'string') return;
      setBusy(true); setPreview(null); setSource(path);
      setPreview(await invoke<Preview>('inspect_plugin_package', { source: path }));
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  const install = async () => {
    if (!preview) return;
    setBusy(true); setError('');
    try {
      await invoke('install_plugin_package', { source, fingerprint: preview.fingerprint });
      setPreview(null);
      setMessage(say('已安装。请在下方检查插件并信任，然后启用；更新后的内容需要重新信任。', 'Installed. Review and trust the plugin below before enabling it. Changed packages require renewed trust.', 'インストール完了。下の一覧で内容を確認し、信頼してから有効にしてください。'));
      await onInstalled();
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  const testCandidate = async (id: string) => {
    setBusy(true); setError(''); setMessage(''); setCandidateError(''); setCandidateReview(null);
    try {
      const preview = await invoke<Preview>('test_plugin_candidate', { id });
      setCandidateReview({ id, preview });
    } catch (error) { setCandidateError(String(error)); }
    finally { setBusy(false); }
  };
  const publishCandidate = async () => {
    if (!candidateReview) return;
    setBusy(true); setCandidateError('');
    try {
      await invoke('publish_plugin_candidate', { id: candidateReview.id, fingerprint: candidateReview.preview.fingerprint });
      setCandidateReview(null);
      setMessage(say('已启用审阅过的插件版本。', 'The reviewed plugin version is active.', '確認済みのプラグインを有効にしました。'));
      await Promise.all([refreshCandidates(), onInstalled()]);
    } catch (error) { setCandidateError(String(error)); }
    finally { setBusy(false); }
  };
  return <div style={{ border: '1px solid var(--panel-border)', borderRadius: 9, padding: 12 }}>
    <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
      <button type="button" disabled={busy} style={button} onClick={() => void select(false)}>{say('导入 / 更新 ZIP', 'Import / update ZIP', 'ZIP をインポート・更新')}</button>
      <button type="button" disabled={busy} style={button} onClick={() => void select(true)}>{say('从目录导入', 'Import folder', 'フォルダーからインポート')}</button>
    </div>
    {busy && <p role="status">{say('正在检查或安装…', 'Inspecting or installing…', '確認・インストール中…')}</p>}
    {error && <p role="alert" style={{ color: 'var(--panel-danger, #b33)' }}>{error}</p>}
    {message && <p role="status">{message}</p>}
    {preview && <div style={{ marginTop: 12 }}>
      <PackageReview preview={preview} say={say} />
      <div style={{ display: 'flex', gap: 8, marginTop: 9 }}><button type="button" disabled={busy} style={button} onClick={() => void install()}>{say('确认安装', 'Install package', 'インストール')}</button><button type="button" disabled={busy} style={button} onClick={() => setPreview(null)}>{say('取消', 'Cancel', 'キャンセル')}</button></div>
    </div>}
    {candidates.length > 0 && <section className="plugin-review-section" aria-label={say('待审阅插件', 'Plugin candidates', 'プラグイン候補')}>
      <h3>{say('待审阅插件', 'Plugin candidates', 'プラグイン候補')}</h3>
      <ul className="plugin-review-candidates">{candidates.map(candidate => <li key={candidate.id}>
        <span>{candidate.name} · {candidate.version}</span>{' '}
        <button type="button" style={button} disabled={busy} onClick={() => void testCandidate(candidate.id)}>{say('验证并查看', 'Validate and review', '検証して確認')}</button>
      </li>)}</ul>
      {candidateError && <p role="alert" className="plugin-review-missing">{candidateError}</p>}
      {candidateReview && <div className="plugin-review-card">
        <PackageReview preview={candidateReview.preview} say={say} />
        <div className="plugin-review-actions"><button type="button" style={button} disabled={busy || candidateReview.preview.missing_requirements.length > 0} onClick={() => void publishCandidate()}>{say('批准并启用此版本', 'Approve and activate this version', '承認してこの版を有効化')}</button>
          <button type="button" style={button} disabled={busy} onClick={() => { setCandidateReview(null); setCandidateError(''); }}>{say('结束审阅', 'Close review', '確認を閉じる')}</button>
        </div>
      </div>}
    </section>}
  </div>;
}
