import assert from 'node:assert/strict';
import { build, buildSync } from 'esbuild';
import { readFileSync } from 'node:fs';
import { PROVIDER_PRESETS, programCredential, findProviderPresetByEndpoint, presetMatches, resolveProviderForm } from '../src/components/settings/providerPresets.ts';

import { invalidRelayLine } from '../src/components/settings/quicRelays.ts';

const relay = 'tunnel+tls://relay.example:443/alpha';
assert.equal(invalidRelayLine(''), undefined);
assert.equal(invalidRelayLine(relay + '\r\ntunnel+udp://[::1]:8000/bravo'), undefined);
for (const bad of [relay, 'tunnel+udp://other:443/alpha', 'https://example.org:443/abc',
  'tunnel+udp://user:pass@localhost:8888/bravo', 'tunnel+udp://localhost:8888/abc?secret',
  'tunnel+udp://relay:0/bravo', 'tunnel+udp://relay/bravo', 'tunnel+tls://relay:443/x/y']) {
  assert.equal(invalidRelayLine(relay + '\n\n' + bad), 3);
}

const openai = findProviderPresetByEndpoint('https://API.OPENAI.COM/v1/');
assert.equal(openai?.id, 'openai');
assert.equal(findProviderPresetByEndpoint('https://api.openai.com/v1/responses?stream=true')?.id, 'openai');
assert.equal(findProviderPresetByEndpoint('https://api.deepseek.com/v1')?.id, 'deepseek');
assert.equal(findProviderPresetByEndpoint('https://api.minimaxi.com/anthropic/v1/messages')?.id, 'minimax');
for (const endpoint of ['', 'invalid', 'https://example.com/v1',
  'https://api.openai.com.evil.test/v1', 'https://api.openai.com/v10',
  'http://api.openai.com/v1', 'https://api.openai.com:8080/v1']) {
  assert.equal(findProviderPresetByEndpoint(endpoint), undefined, endpoint);
}
assert.equal(presetMatches(openai, 'chat_completions', 'https://api.openai.com/v1'), true);
assert.equal(presetMatches(openai, 'anthropic', ''), false);

const plugin = JSON.parse(readFileSync(new URL('../src-tauri/plugins/llm-providers/providers.json',import.meta.url)));
assert.deepEqual(PROVIDER_PRESETS.slice(0, plugin.length), plugin);
const gemini = plugin.find(row => row.id === 'gemini');
const sampling = (protocol,model) => resolveProviderForm(plugin,protocol,gemini.endpoint,model).sampling;
assert.equal(sampling('gemini','gemini-4-hydrogen').temperaturePath,null);
assert.equal(sampling('gemini','new-model').temperaturePath,'/generationConfig/temperature');
assert.equal(sampling('gemini_interactions','new-model').maxTokensPath,'/generation_config/max_output_tokens');
gemini.adapters[0].sampling.temperaturePath='/settings/heat';
assert.equal(sampling('gemini','new-model').temperaturePath,'/settings/heat');
assert.equal(sampling('gemini','gemini-4-hydrogen').temperaturePath,null);
assert.equal(resolveProviderForm(plugin,'gemini','https://other.example','new-model').adapter,undefined);

const signed = { providerType: 'signed', endpoint: 'https://example.com/api' };
const signedRows = [{...signed, adapters:[{...signed, native:{codec:'program',program:{
  headers:{'x-signature':{$hmac:[{$get:'/secret'},{$get:'/body'}]}}
}}}]}];
assert.equal(programCredential(signedRows, 'signed', signed.endpoint, 'secret'),true);
assert.equal(programCredential(signedRows, 'signed', signed.endpoint, 'appId'),false);
assert.equal(programCredential(signedRows, 'signed', 'https://example.com/else', 'secret'),undefined);

// Exercise the actual shared form, replacing only the leaf input widgets.
const controls = await build({
  entryPoints: ['src/components/settings/ProviderSamplingFields.tsx'],
  bundle: true, write: false, format: 'esm', platform: 'node', jsx: 'automatic',
  plugins: [{ name: 'sampling-fields', setup(builder) {
    builder.onResolve({filter: /^\.\/SettingsFields$/}, () => ({path:'fields',namespace:'mock'}));
    builder.onLoad({filter: /.*/,namespace:'mock'}, () => ({
      contents: "export const ToggleField='toggle', SliderField='slider', NumberField='number';",
    }));
  }}],
});
const { default: Form } = await import('data:text/javascript;base64,' + Buffer.from(controls.outputFiles[0].contents).toString('base64'));
function fields(node) {
  if (!node) return [];
  if (Array.isArray(node)) return node.flatMap(fields);
  return node.props.label ? [node.props] : fields(node.props.children);
}
for (const prefix of ['ai','routing_matrix.example','routing_matrix.translation','work']) {
  const writes = [];
  const profile = { provider_type:'gemini', provider:'gemini', endpoint:gemini.endpoint, model:'gemini-4-hydrogen', send_temperature:true };
  const target = prefix === 'work' ? {work:profile,patch:v=>writes.push(v)}
    : {prefix,setNested:(path,value)=>writes.push({[path]:value})};
  const render = () => fields(Form({presets:plugin,t:key=>key,target,
    get:(path,fallback)=>path.startsWith(prefix+'.') ? profile[path.slice(prefix.length+1)] ?? fallback : fallback}));
  assert.ok(!render().some(field=>field.label.includes('temperature')));
  profile.model = 'new-model';
  render().find(field=>field.label==='config.field_temperature').onChange(0.35);
  assert.deepEqual(writes,[prefix==='work' ? {temperature:0.35} : {[`${prefix}.temperature`]:0.35}]);
  const original = gemini.adapters[0].sampling.maxTokensPath;
  gemini.adapters[0].sampling.maxTokensPath = null;
  assert.ok(!render().some(field=>field.label.includes('max_tokens')));
  gemini.adapters[0].sampling.maxTokensPath = original;
}

// Shared data must stay usable without pulling in settings UI, React or native IPC.
const bundle = buildSync({ entryPoints: ['src/components/settings/providerPresets.ts'],
  bundle: true, write: false, metafile: true, format: 'esm', platform: 'node' });
assert.deepEqual(Object.keys(bundle.metafile.inputs), ['src-tauri/plugins/llm-providers/providers.json', 'src/components/settings/providerPresets.ts']);

const appBundle = buildSync({ entryPoints: ['src/App.tsx'], bundle: true, write: false,
  metafile: true, format: 'esm', platform: 'browser', packages: 'external',
  loader: { '.css': 'empty' } });
for (const file of Object.keys(appBundle.metafile.inputs)) {
  assert.ok(!/\/(ConfigWindow|ModelSettings)\.tsx$/.test(file),
    `Pet entry must not eagerly load settings UI: ${file}`);
}
console.log('Provider presets: endpoint boundaries, protocol matching, shared sampling forms and UI-independent imports passed.');
