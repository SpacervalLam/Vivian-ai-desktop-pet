import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { parseEnvFile, resolveCredentials } from './prompt-eval-support.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const { values } = parseArgs({ options: {
  live: { type: 'boolean' },
  'output-dir': { type: 'string' },
  packs: { type: 'string' },
} });

function run(command, args, env = process.env) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { cwd: root, env, stdio: 'inherit' });
    child.once('error', reject);
    child.once('exit', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`${command} exited with ${signal ?? code}`));
    });
  });
}

const env = { ...process.env, VIVIAN_MULTI_TURN_LIVE: values.live ? '1' : '0' };
if (values.live) {
  const dotenv = await readFile(path.join(root, '.env.local'), 'utf8').catch((error) => {
    if (error.code !== 'ENOENT') throw error;
    return '';
  });
  const credentials = resolveCredentials(process.env, parseEnvFile(dotenv));
  if (!credentials.complete) throw new Error(`Missing ${credentials.missing.join(', ')}`);
  env.VIVIAN_EVAL_ENDPOINT = credentials.endpoint;
  env.VIVIAN_EVAL_MODEL = credentials.model;
  env.VIVIAN_EVAL_API_KEY = credentials.apiKey;
}

const scratch = await mkdtemp(path.join(tmpdir(), 'vivian-multi-turn-'));
const output = values['output-dir'] ? path.resolve(values['output-dir']) : path.join(scratch, 'review');
const packs = values.packs ? path.resolve(values.packs) : path.join(scratch, 'packs');
await mkdir(output, { recursive: true });
if (!values.packs) {
  await run('python', ['scripts/package-characters.py', '--output', packs, 'vivian', 'nana', 'chatgpt', 'claude', 'deepseek']);
}

await run('cargo', ['test', '--locked', '--manifest-path', 'src-tauri/Cargo.toml', '--lib', '-j', '1',
  'pipeline::prompt_eval::multi_turn::evaluate_five_character_transcripts', '--', '--ignored', '--exact'], {
  ...env,
  VIVIAN_TEST_DATA_DIR: path.join(scratch, 'data'),
  VIVIAN_MULTI_TURN_OUTPUT: output,
  VIVIAN_MULTI_TURN_PACKS: packs,
});

const report = JSON.parse(await readFile(path.join(output, 'review.json'), 'utf8'));
const lines = ['# 五角色多轮对话盲测', '',
  report.mode === 'live' ? '先独立判断角色和表现，再查 answer-key.json。'
    : '离线链路检查使用固定回应。开启 --live 后才能评审对话表现。',
  '', '每组对话评三项。角色辨识、提起旧事的时机、对用户改口和收尾的反应。', ''];
for (const scenario of report.scenarios) {
  lines.push(`## ${scenario.scenario}`, '', scenario.criteria, '');
  for (const transcript of scenario.transcripts) {
    lines.push(`### ${transcript.label}`, '');
    for (const turn of transcript.turns) {
      lines.push(`**用户（${turn.channel === 'wechat_group' ? '群聊' : '私聊'}）** ${turn.input}`,
        '', `**回应** ${turn.reply || '（未回复）'}`, '');
    }
  }
}
await writeFile(path.join(output, 'review.md'), lines.join('\n'), 'utf8');
console.log(`[companion-eval] ${report.model_calls} model calls · ${path.join(output, 'review.md')}`);
