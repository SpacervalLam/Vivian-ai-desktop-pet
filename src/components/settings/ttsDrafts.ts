import type { MossTtsFields } from './MossTtsSettings';

export interface TtsConfigState extends MossTtsFields {
  enabled: boolean;
  rate: number;
  volume: number;
  voice_id: string | null;
  engine: 'none' | 'edgetts' | 'azure' | 'gptsovits' | 'fishspeech' | 'bertvits2' | 'minimax' | 'doubao' | 'mimo' | 'elevenlabs' | 'gemini' | 'moss';
  fallback_engine: 'none' | 'edgetts' | 'azure' | 'gptsovits' | 'fishspeech' | 'bertvits2' | 'minimax' | 'doubao' | 'mimo' | 'elevenlabs' | 'gemini' | 'moss' | null;
  retry_count: number;
  // Azure
  azure_key: string | null;
  azure_region: string | null;
  azure_style: string | null;
  azure_style_degree: number | null;
  azure_role: string | null;
  azure_pitch: number | null;
  azure_output_format: string | null;
  // GPT-SoVITS
  gpt_sovits_url: string | null;
  gpt_sovits_install_path: string | null;
  gpt_sovits_config_path: string | null;
  gpt_sovits_gpt_model: string | null;
  gpt_sovits_sovits_model: string | null;
  gpt_sovits_gpu: number | null;
  gpt_sovits_port: number | null;
  gpt_sovits_python_path: string | null;
  gpt_sovits_ref_audio: string | null;
  gpt_sovits_prompt_text: string | null;
  gpt_sovits_prompt_lang: string | null;
  gpt_sovits_aux_ref_audios: string[] | null;
  gpt_sovits_parallel_infer: boolean | null;
  gpt_sovits_text_split_method: string | null;
  gpt_sovits_top_k: number | null;
  gpt_sovits_top_p: number | null;
  gpt_sovits_temperature: number | null;
  gpt_sovits_timeout_secs: number | null;
  gpt_sovits_format: string | null;
  gpt_sovits_auto_start: boolean;
  gpt_sovits_dual_instance: boolean;
  gpt_sovits_second_port: number | null;
  // 跨语言 TTS
  display_language: string | null;
  tts_language: string | null;
  translation_provider: string | null;
  translation_api_key: string | null;
  translation_endpoint: string | null;
  // Fish Speech
  fish_speech_url: string | null;
  fish_speech_key: string | null;
  fish_speech_character: string | null;
  fish_speech_format: string | null;
  fish_speech_ref_audio: string | null;
  fish_speech_ref_text: string | null;
  // Fish Speech 本地服务管理（一键启动）
  fish_speech_install_path: string | null;
  fish_speech_python_path: string | null;
  fish_speech_port: number | null;
  fish_speech_auto_start: boolean;
  fish_speech_llama_checkpoint_path: string | null;
  fish_speech_decoder_checkpoint_path: string | null;
  fish_speech_half: boolean;
  fish_speech_compile: boolean;
  // MiniMax
  minimax_key: string | null;
  minimax_voice_id: string | null;
  minimax_model: string | null;
  minimax_format: string | null;
  minimax_sample_rate: number | null;
  // 豆包(火山引擎)
  doubao_appid: string | null;
  doubao_access_token: string | null;
  doubao_cluster: string | null;
  doubao_voice_type: string | null;
  doubao_format: string | null;
  doubao_sample_rate: number | null;
  // 小米 MiMo（语音克隆）
  mimo_key: string | null;
  mimo_voice_audio_path: string | null;
  mimo_model: string | null;
  mimo_endpoint: string | null;
  mimo_style_prompt: string | null;
  // ElevenLabs（云端音色库/克隆）
  elevenlabs_key: string | null;
  elevenlabs_voice_id: string | null;
  elevenlabs_model: string | null;
  elevenlabs_output_format: string | null;
  elevenlabs_endpoint: string | null;
  elevenlabs_stability: number | null;
  elevenlabs_similarity_boost: number | null;
  elevenlabs_style: number | null;
  elevenlabs_speaker_boost: boolean | null;
  // Gemini 3.8 Expressive TTS
  gemini_key: string | null;
  gemini_voice: string | null;
  gemini_model: string | null;
  gemini_endpoint: string | null;
  gemini_style_prompt: string | null;
}

export type Resident = { id: string; name: string; online: boolean };
type Draft = { config: TtsConfigState; baseline: string; identity: symbol };
type DraftState = {
  characters: Resident[];
  selected: string | null;
  drafts: ReadonlyMap<string, Draft>;
};

function loadedConfig(tts: TtsConfigState): Draft {
  const config = {
    ...tts,
    gpt_sovits_dual_instance: tts.gpt_sovits_dual_instance ?? false,
    gpt_sovits_second_port: tts.gpt_sovits_second_port ?? 9881,
    fish_speech_auto_start: tts.fish_speech_auto_start ?? false,
    fish_speech_half: tts.fish_speech_half ?? false,
    fish_speech_compile: tts.fish_speech_compile ?? false,
  };
  return { config, baseline: JSON.stringify(config), identity: Symbol() };
}

function changed(draft: Draft) {
  return JSON.stringify(draft.config) !== draft.baseline;
}

// Keep the resident, draft and last successfully persisted value together. An
// asynchronous picker/save belonging to an older selection cannot edit a new one.
export class TtsDrafts {
  private state: DraftState = { characters: [], selected: null, drafts: new Map() };
  private listeners = new Set<() => void>();
  private request = 0;
  private selection = 0;

  snapshot = () => this.state;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  private publish(state: DraftState) {
    this.state = state;
    for (const listener of this.listeners) listener();
  }

  cancelLoad = () => { this.request++; };

  async refresh(
    read: () => Promise<{ characters: Resident[]; preferred?: string | null; configs: Map<string, TtsConfigState> }>,
    discard = false,
  ) {
    const request = ++this.request;
    const { characters, preferred, configs } = await read();
    if (request !== this.request) return;
    const drafts = new Map<string, Draft>();
    for (const { id } of characters) {
      const current = this.state.drafts.get(id);
      const config = configs.get(id);
      if (!discard && current && (changed(current) || !config)) drafts.set(id, current);
      else if (config) drafts.set(id, loadedConfig(config));
    }
    const selected = [this.state.selected, preferred, characters[0]?.id]
      .find(id => id && characters.some(c => c.id === id)) ?? null;
    if (discard || selected !== this.state.selected) this.selection++;
    this.publish({ characters, selected, drafts });
  }

  select = (id: string) => {
    if (this.state.selected === id || !this.state.characters.some(c => c.id === id)) return;
    this.selection++;
    this.publish({ ...this.state, selected: id });
  };

  editor() {
    const selection = this.selection;
    return (update: TtsConfigState | ((prev: TtsConfigState) => TtsConfigState)) => {
      const { selected, drafts } = this.state;
      if (selection !== this.selection || !selected) return;
      const draft = drafts.get(selected);
      if (!draft) return;
      const config = typeof update === 'function' ? update(draft.config) : update;
      this.publish({ ...this.state, drafts: new Map(drafts).set(selected, { ...draft, config }) });
    };
  }

  dirty() {
    return Array.from(this.state.drafts).filter(([, draft]) => changed(draft));
  }

  async save(
    write: (id: string, config: TtsConfigState) => Promise<void>,
    pending = this.dirty(),
  ) {
    const failures: string[] = [];
    for (const [id, draft] of pending) {
      if (this.state.drafts.get(id)?.identity !== draft.identity) continue;
      try {
        await write(id, draft.config);
        const current = this.state.drafts.get(id);
        if (current?.identity !== draft.identity) continue;
        // Preserve edits made while the write was in flight.
        const saved = { ...current, baseline: JSON.stringify(draft.config) };
        this.publish({ ...this.state, drafts: new Map(this.state.drafts).set(id, saved) });
      } catch (error) {
        failures.push(`TTS (${id}): ${error}`);
      }
    }
    return failures;
  }
}
