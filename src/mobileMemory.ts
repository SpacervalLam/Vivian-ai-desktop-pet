// Browser bundle shares the desktop's evidence rules and canonical conversation projection.
export { cleanMemoryDisplayText, conversationThreads, sharedEventTimeline, isMemorySummary, isVisibleMemoryFact,
  ongoingTaskOf, isVisibleOngoingTask, ongoingLabel, ongoingSearchText,
  workRecordOf, isVisibleWorkRecord, workRecordLabel, workRecordSearchText } from './components/mind-inspector/pages/memoryPresentation';
export { splitActionText } from './utils/ActionText';

export { registerCharacters } from './characters';

import { factEventLabel, type MemoryRecord } from './components/mind-inspector/pages/memoryPresentation';
import { recordText } from './i18n/records.js';
export function factEventText(item: MemoryRecord, now?: Date) {
  const key = factEventLabel(item, now);
  return key ? recordText(key.slice('records.'.length)) : '';
}
