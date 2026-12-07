import catalogue from '../../../workSlashCommands.json';

export type SlashGroup = 'task' | 'context' | 'workspace' | 'support';
export type SlashCommand = (typeof catalogue)[number];
export interface SlashOption {
  command: SlashCommand;
  value: string;
  title: string;
  detail: string;
}

const findCommand = (name: string) => catalogue.find(command => command.name === name || command.aliases.includes(name));
const whitespace = /[\s\u0085]/u;

export function parseSlashInput(text: string) {
  const match = text.trimStart().match(/^\/([^\s\u0085]*)(?:[\s\u0085]+([\s\S]*))?$/u);
  if (!match) return null;
  const [, rawName, arg] = match;
  const name = rawName.toLowerCase();
  if (name && !/^[a-z][a-z0-9_-]*$/i.test(rawName)) return null;
  if (!name && arg?.trim()) return null;
  return { name, command: findCommand(name), arg };
}

export function slashNeedsModel(text: string): boolean {
  const parsed = parseSlashInput(text);
  if (!parsed) return true;
  const arg = parsed.arg?.trim() ?? '';
  switch (parsed.command?.name) {
    case 'goal':
      return ['resume', '继续'].includes(arg.toLowerCase()) ||
        (!!arg && !['status', '状态', 'pause', '暂停', 'clear', '-clear', '清除'].includes(arg.toLowerCase()) &&
          arg.split(whitespace)[0].toLowerCase() !== 'edit');
    case 'plan':
      return !['', 'on', 'off', '-off', 'status'].includes(arg.toLowerCase());
    case 'memory':
      return ['提炼', '-distill', '重试'].includes(arg);
    case 'compact':
      return !arg;
    default:
      return false;
  }
}

export function slashQuery(text: string): string | null {
  const draft = text.trimStart();
  if (/^\/[^/\\\s\u0085.]*$/u.test(draft)) return draft;
  const parsed = parseSlashInput(text);
  if (!parsed || parsed.arg === undefined) return null;
  const args = parsed.command?.args ?? [];
  if (!parsed.arg && !args.length) return `/${parsed.name}`;
  const prefix = parsed.arg.toLowerCase();
  return args.some(arg => arg.toLowerCase().startsWith(prefix)) ? draft : null;
}

const languageIndex = (language: string) => /^zh/i.test(language) ? 0 : /^ja/i.test(language) ? 2 : 1;

function isSubsequence(name: string, query: string) {
  let index = 0;
  for (const character of name) {
    if (character === query[index]) index += 1;
    if (index === query.length) return true;
  }
  return false;
}

export function slashOptions(query: string, language: string): SlashOption[] {
  const locale = languageIndex(language);
  const delimiter = query.search(whitespace);
  if (delimiter !== -1) {
    const parsed = parseSlashInput(query);
    if (!parsed?.command) return [];
    const command = parsed.command;
    const prefix = (parsed.arg ?? '').toLowerCase();
    return command.args.filter(arg => arg.toLowerCase().startsWith(prefix)).map(arg => ({
      command,
      value: `/${command.name} ${arg}`,
      title: command.title[locale],
      detail: command.detail[locale],
    }));
  }
  const text = query.slice(1).toLowerCase();
  return catalogue
    .map(command => {
      const title = command.title[locale];
      const detail = command.detail[locale];
      const names = [command.name, ...command.aliases];
      const score = !text ? 1 : names.includes(text) ? 5 : names.some(name => name.startsWith(text)) ? 4
        : title.toLowerCase().includes(text) ? 3
        : names.some(name => isSubsequence(name, text)) ? 2
        : detail.toLowerCase().includes(text) ? 1 : 0;
      return { command, value: `/${command.name}`, title, detail, score };
    })
    .filter(option => option.score > 0)
    .sort((a, b) => b.score - a.score);
}

export function slashCompletion(option: SlashOption): string {
  return option.value.includes(' ') || (option.command.args.length === 0 && !option.command.usage.includes(' '))
    ? option.value
    : `${option.value} `;
}

export const SLASH_UI = {
  menu: ['斜杠命令', 'Slash commands', 'スラッシュコマンド'],
  task: ['任务与会话', 'Tasks & chats', 'タスクと会話'],
  context: ['上下文与设置', 'Context & settings', 'コンテキストと設定'],
  workspace: ['工作区工具', 'Workspace tools', 'ワークスペース'],
  support: ['帮助与记录', 'Help & records', 'ヘルプと履歴'],
  action: ['可用操作', 'Available actions', '利用できる操作'],
  empty: ['没有匹配的命令。输入 /help 查看用法。', 'No matching commands. Try /help.', '一致するコマンドがありません。/help をお試しください。'],
  navigate: ['选择', 'Navigate', '選択'],
  complete: ['补全', 'Complete', '補完'],
  close: ['关闭', 'Close', '閉じる'],
  noSession: ['当前没有可分支的会话。', 'There is no chat to fork yet.', '分岐できる会話がありません。'],
  forkBusy: ['请等当前回复结束后再创建分支。', 'Wait for the current reply to finish before forking.', '応答が完了してから分岐してください。'],
  noArgs: ['此命令无需参数。', 'This command takes no arguments.', 'このコマンドに引数は不要です。'],
  attachments: ['此命令无需附件。请先移除附件或另发一条消息。', 'Remove the attachments or send them separately to use this command.', '添付を外すか別のメッセージで送信してください。'],
  active: ['进行中', 'Active', '実行中'],
  paused: ['已暂停', 'Paused', '一時停止'],
  blocked: ['受阻', 'Blocked', '保留中'],
  completeGoal: ['已完成', 'Completed', '完了'],
  pauseGoal: ['暂停', 'Pause', '一時停止'],
  resumeGoal: ['继续目标', 'Resume goal', '目標を続行'],
  goalTooLong: ['目标最多 4000 字', 'Goal limit: 4,000 characters', '目標は 4,000 文字までです'],
  planPending: ['方案待批准', 'Ready for approval', '承認待ち'],
  planApproved: ['方案已批准', 'Plan approved', '計画を承認済み'],
  clearPlan: ['清除方案', 'Clear plan', '計画をクリア'],
} as const;

export function slashLabel(key: keyof typeof SLASH_UI, language: string) {
  return SLASH_UI[key][languageIndex(language)];
}
