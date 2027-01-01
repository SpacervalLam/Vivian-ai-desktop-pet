import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import { getCharacterId } from '../../characterContext';
import { TtsDrafts, type Resident, type TtsConfigState } from './ttsDrafts';

type Voice = { id: string; name: string; language: string };

async function readResidents() {
  const { characters, active_id } = await invoke<{ characters: Resident[]; active_id?: string }>('list_characters');
  const configs = new Map<string, TtsConfigState>();
  await Promise.all(characters.map(async ({ id }) => {
    try {
      configs.set(id, await invoke<TtsConfigState>('get_tts_config', { characterId: id }));
    } catch (error) {
      console.warn('加载角色语音配置失败', id, error);
    }
  }));
  return { characters, configs, preferred: getCharacterId() ?? active_id };
}

async function writeDraft(characterId: string, config: TtsConfigState) {
  await invoke('set_tts_config', { characterId, config });
  await emit('tts:config-changed', { character_id: characterId, enabled: config.enabled })
    .catch(error => console.warn('通知语音配置变更失败', error));
}

export function useTtsDrafts() {
  const [store] = useState(() => new TtsDrafts());
  const { characters, selected, drafts } = useSyncExternalStore(store.subscribe, store.snapshot);
  const ttsConfig = selected ? drafts.get(selected)?.config ?? null : null;
  const [voices, setVoices] = useState<{ id: string; list: Voice[] } | null>(null);
  const reloadTtsDrafts = useCallback((discard = false) => store.refresh(readResidents, discard), [store]);
  useEffect(() => {
    const refresh = () => { void reloadTtsDrafts().catch(error => console.warn('刷新入住角色失败', error)); };
    window.addEventListener('character-packages:changed', refresh);
    return () => {
      store.cancelLoad();
      window.removeEventListener('character-packages:changed', refresh);
    };
  }, [reloadTtsDrafts, store]);

  useEffect(() => {
    let disposed = false;
    setVoices(null);
    if (selected && ttsConfig?.engine === 'edgetts') {
      void invoke<Voice[]>('list_tts_voices', { characterId: selected, engine: 'edgetts' })
        .then(list => { if (!disposed) setVoices({ id: selected, list: list ?? [] }); })
        .catch(error => { if (!disposed) console.warn('加载 EdgeTTS 语音列表失败', error); });
    }
    return () => { disposed = true; };
  }, [selected, ttsConfig?.engine]);

  // An unavailable peer is unknown, not a reason to turn off a saved setting.
  const allUseGptsovits = characters.length >= 2 && characters.every(
    ({ id }) => drafts.get(id)?.config.engine === 'gptsovits',
  );
  useEffect(() => {
    if (drafts.size === characters.length && !allUseGptsovits && ttsConfig?.gpt_sovits_dual_instance) {
      store.editor()(prev => ({ ...prev, gpt_sovits_dual_instance: false, gpt_sovits_second_port: null }));
    }
  }, [allUseGptsovits, characters.length, drafts, store, ttsConfig]);

  const hasTtsChanges = useMemo(() => store.dirty().length > 0, [store, drafts]);
  const persistTtsConfig = async (config: TtsConfigState) => {
    const draft = selected && drafts.get(selected);
    if (!selected || !draft || store.snapshot().drafts.get(selected)?.identity !== draft.identity) {
      throw new Error('语音配置已更新，请重新选择角色');
    }
    const errors = await store.save(writeDraft, [[selected, { ...draft, config }]]);
    if (errors.length) throw new Error(errors.join(', '));
  };
  return {
    characters, ttsConfig, ttsEditCharId: selected, setTtsConfig: store.editor(),
    switchTtsEditChar: store.select, reloadTtsDrafts, allUseGptsovits,
    edgeTtsVoices: voices?.id === selected ? voices.list : [],
    hasTtsChanges, persistTtsConfig,
    saveTtsDrafts: () => store.save(writeDraft),
  };
}
