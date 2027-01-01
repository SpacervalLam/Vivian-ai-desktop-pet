/* global MemoryPresentation, api, memActiveChar, memCharList, currentCharId, charName */
(() => {
  const { cleanMemoryDisplayText, conversationThreads, sharedEventTimeline, isVisibleMemoryFact, isMemorySummary, splitActionText,
    isVisibleOngoingTask, ongoingTaskOf, ongoingLabel, ongoingSearchText,
    isVisibleWorkRecord, workRecordOf, workRecordLabel, workRecordSearchText, factEventText } = MemoryPresentation;
  const tabs = [
    ['facts', '长期记忆', '事实、偏好和约定', 'M20 4c-3-3-6-1-8 1-2-2-5-4-8-1-4 4 2 10 8 15 6-5 12-11 8-15Z'],
    ['episodes', '共同经历', '跨会话的事件与进展', 'M12 6c-3-3-7-3-9-2v15c3-1 6-1 9 2 3-3 6-3 9-2V4c-2-1-6-1-9 2Zm0 0v15'],
    ['recent', '对话记录', '每次交流的原始发言', 'M21 11a8 8 0 0 1-8 8H7l-4 3V5a2 2 0 0 1 2-2h8a8 8 0 0 1 8 8Z']
  ];
  const phases = { planned: '计划与约定', started: '开始', progressed: '进展', completed: '已完成', cancelled: '已取消' };
  const topicNames = { preference: '偏好', identity: '身份', user_profile: '关于你', project_context: '项目', relationship: '关系', health: '健康', reference: '参考', knowledge: '知识' };
  const state = { owner: '', layer: 'facts', query: '', items: [], records: [], loading: false, request: 0, expanded: new Set(), summaryViews: new Set(), organizing: '', error: '', notice: '' };
  const $ = id => document.getElementById(id);
  const e = text => String(text ?? '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;').replace(/'/g,'&#39;');
  const idAttr = id => e(encodeURIComponent(id));
  const date = (value, includeYear = false) => {
    const time = Number(value); if (!Number.isFinite(time) || time <= 0) return '时间未知';
    return new Date(time < 1e12 ? time * 1000 : time).toLocaleString('zh-CN', { year:includeYear?'numeric':undefined, month:'numeric', day:'numeric', hour:'2-digit', minute:'2-digit' });
  };
  function highlighted(value) {
    const text = String(value ?? ''), term = state.query.trim();
    if (!term) return e(text);
    let cursor = 0, index = 0, result = '';
    const lower = text.toLowerCase(), search = term.toLowerCase();
    while ((index = lower.indexOf(search, cursor)) >= 0) {
      result += e(text.slice(cursor,index)) + '<mark class="memory-highlight">' + e(text.slice(index,index+term.length)) + '</mark>';
      cursor = index + term.length;
    }
    return result + e(text.slice(cursor));
  }
  const dialogue = text => splitActionText(text).map(part => part.action ? '<em class="memory-action-text">'+highlighted(part.text)+'</em>' : highlighted(part.text)).join('');
  const button = (action, id, label, disabled = false) => `<button type="button" data-action="${action}" data-id="${idAttr(id)}"${disabled?' disabled':''}>${e(label)}</button>`;
  const matches = text => String(text).toLowerCase().includes(state.query.trim().toLowerCase());
  const empty = (title, copy) => `<div class="memory-empty"><strong>${e(title)}</strong><p>${e(copy)}</p></div>`;
  const endpoint = () => '/api/characters/' + encodeURIComponent(state.owner);

  let projectionCache;
  function derived() {
    if (projectionCache?.owner===state.owner && projectionCache.items===state.items && projectionCache.records===state.records) return projectionCache.value;
    const facts = state.items.filter(item => isVisibleMemoryFact(item) || isVisibleOngoingTask(item) || isVisibleWorkRecord(item))
      .sort((a,b) => Number(ongoingTaskOf(b)?.updated_at ?? workRecordOf(b)?.updated_at ?? b.metadata?.ended_at ?? b.created_at) - Number(ongoingTaskOf(a)?.updated_at ?? workRecordOf(a)?.updated_at ?? a.metadata?.ended_at ?? a.created_at));
    const threads = conversationThreads(state.records, state.owner);
    const events = sharedEventTimeline(state.items, state.records);
    const summaries = new Map(state.items.filter(item => isMemorySummary(item) && !item.consolidated && item.metadata?.index_active !== false).map(item => [String(item.metadata?.conversation_id ?? ''), item]));
    const value = { facts, threads, events, summaries };
    projectionCache = {owner:state.owner,items:state.items,records:state.records,value};
    return value;
  }
  function renderControls(counts) {
    $('memTabs').replaceChildren();
    const characters = memCharList.length ? memCharList : [{id:state.owner,name:charName(state.owner)}];
    characters.forEach(character => {
      const b = document.createElement('button'); b.type = 'button'; b.className = 'mem-tab' + (character.id === state.owner ? ' active' : '');
      b.textContent = character.name; b.setAttribute('aria-pressed', String(character.id === state.owner));
      b.onclick = () => { memActiveChar = character.id; void window.loadMemories(); }; $('memTabs').appendChild(b);
    });
    revealSelectedCharacter($('memTabs'));
    $('memoryLayers').innerHTML = tabs.map(([key,title,subtitle,path]) => `<button class="memory-layer" data-layer="${key}" aria-pressed="${state.layer===key}"><span class="memory-layer-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="${path}"/></svg></span><strong>${title}</strong><small>${subtitle}</small><span class="memory-layer-count">${state.loading?'—':counts[key]}</span></button>`).join('');
    $('memoryRefresh').disabled = state.loading;
  }
  function factCard(item, threads) {
    const meta = item.metadata || {}, hooks = (item.open_hooks || []).filter(h => h.closed_at == null);
    const task = ongoingTaskOf(item);
    const work = workRecordOf(item);
    const status = !task && !work && factEventText(item);
    const category = task ? ongoingLabel('ongoing')+' · '+ongoingLabel(task.status) : work ? workRecordLabel('work_record')+' · '+workRecordLabel(work.status) : hooks.length ? '约定与待办' : item.tags.includes('preference') ? '偏好' : item.tags.includes('relationship') ? '关系' : item.tags.includes('user_profile') ? '关于你' : item.tags.includes('project_context') ? '共同话题' : '事实与资料';
    const quote = typeof meta.source_quote === 'string' ? cleanMemoryDisplayText(meta.source_quote) : '';
    const body = cleanMemoryDisplayText(task?.goal ?? (work ? (work.summary || work.objective || item.content) : item.content));
    const original = threads.some(t => t.id === meta.conversation_id);
    const sources = Array.isArray(meta.evidence_sources) ? meta.evidence_sources
      .filter(s => s && typeof s.quote === 'string')
      .map(s => ({ ...s, quote: cleanMemoryDisplayText(s.quote) }))
      .filter(s => s.quote && s.quote !== quote) : [];
    const workDetailCount = work ? work.milestones.length + work.deliverables.length + work.remaining_work.length + work.review_notes.length + work.lessons.length : 0;
    const workDetails = work && (workDetailCount > 0 || (work.objective && cleanMemoryDisplayText(work.objective) !== body))
      ? `<details class="memory-evidence memory-ongoing-collection memory-work-record"${state.query.trim()?' open':''}><summary>${e(workRecordLabel('process'))}${workDetailCount?' · '+workDetailCount:''}</summary>`
        + (work.objective && cleanMemoryDisplayText(work.objective) !== body ? `<p><strong>${e(workRecordLabel('objective'))}</strong>：${highlighted(cleanMemoryDisplayText(work.objective))}</p>` : '')
        + (work.milestones.length ? `<p><strong>${e(workRecordLabel('milestones'))}</strong></p><ul>${work.milestones.map(step=>`<li>${highlighted(cleanMemoryDisplayText(step))}</li>`).join('')}</ul>` : '')
        + ['review_notes','lessons'].map(key=>work[key].length ? `<p><strong>${e(workRecordLabel(key))}</strong></p><ul>${work[key].map(item=>`<li>${highlighted(cleanMemoryDisplayText(item))}</li>`).join('')}</ul>` : '').join('')
        + (work.deliverables.length ? `<p><strong>${e(workRecordLabel('deliverables'))}</strong></p><ul>${work.deliverables.map(file=>`<li>${highlighted(file)}</li>`).join('')}</ul>` : '')
        + (work.remaining_work.length ? `<p><strong>${e(workRecordLabel('remaining'))}</strong></p><ul>${work.remaining_work.map(rem=>`<li>${highlighted(cleanMemoryDisplayText(rem))}</li>`).join('')}</ul>` : '')
        + '</details>'
      : '';
    return `<article class="memory-entry"><div class="memory-entry-top"><span class="memory-kind">${e(category)}</span><time>${date(task?.updated_at ?? work?.updated_at ?? meta.source_timestamp ?? meta.started_at ?? item.created_at, true)}</time></div>
      ${status ? `<div class="memory-thread-meta">${e(status)}</div>` : ''}
      ${task?`<h4>${highlighted(cleanMemoryDisplayText(task.title))}</h4>`:work?`<h4>${highlighted(cleanMemoryDisplayText(work.title))}</h4>`:typeof meta.title==='string'?`<h4>${highlighted(cleanMemoryDisplayText(meta.title))}</h4>`:''}<p class="memory-copy">${highlighted(body)}</p>
      ${task?.entries.length?`<details class="memory-evidence memory-ongoing-collection"${state.query.trim()?' open':''}><summary>${ongoingLabel('collection')} · ${task.entries.length}</summary><ul>${task.entries.map(entry=>`<li><strong>${highlighted(entry.label)}</strong> · ${e(ongoingLabel(entry.state))}<p>${highlighted(cleanMemoryDisplayText(entry.detail))}</p><p>「${highlighted(cleanMemoryDisplayText(entry.evidence.quote))}」</p></li>`).join('')}</ul></details>`:''}
      ${workDetails}
      ${Array.isArray(meta.topics)?`<div class="memory-tags">${meta.topics.filter(t=>typeof t==='string').slice(0,5).map(t=>`<span>${e(topicNames[t]||t)}</span>`).join('')}</div>`:''}
      ${quote && quote!==body?`<div class="memory-evidence">来自原话<br>「${highlighted(quote)}」</div>`:''}
      ${hooks.map(h=>`<div class="memory-hook">待跟进 · ${highlighted(cleanMemoryDisplayText(h.condition))}</div>`).join('')}
      ${sources.length?`<details class="memory-evidence"><summary>更多原话证据 · ${sources.length} 条</summary>${sources.map(s=>`<p>「${highlighted(s.quote)}」</p>${threads.some(t=>t.id===s.conversation_id)?`<div class="memory-actions">${button('original',s.conversation_id,'查看来源会话')}</div>`:''}`).join('')}</details>`:''}
      <div class="memory-actions">${original?button('original',meta.conversation_id,'查看原始会话 ↗'):work?`<span>${e(workRecordLabel('work_record'))}${typeof work.turns==='number'&&work.turns>0?' · '+work.turns:''}${typeof work.verified_count==='number'&&work.verified_count>0?' · '+e(workRecordLabel('verified'))+' '+work.verified_count:''}</span>`:`<span>${quote?'原话提取':'未标注证据'}</span>`}</div></article>`;
  }
  function eventCard(event) {
    return `<article class="memory-entry"><h4>${highlighted(event.title)}</h4><div class="memory-thread-meta">${event.conversationIds.length} 次会话 · ${event.progress.length} 条进展</div><ol class="memory-event-progress">${event.progress.map(p=>`<li><div class="memory-entry-top"><span class="memory-phase ${p.phase}">${phases[p.phase]}</span><time>记录于 ${date(p.recorded_at)}</time></div><p class="memory-copy">${highlighted(p.detail)}</p><details class="memory-evidence"><summary>原话依据</summary><p>「${highlighted(p.source_quote)}」</p><div class="memory-actions">${button('original',p.conversationId,'查看来源会话 ↗')}</div></details></li>`).join('')}</ol></article>`;
  }
  function threadCard(thread, summaries) {
    const summary = summaries.get(thread.id), viewSummary = state.summaryViews.has(thread.id) && summary?.content;
    const turns = state.expanded.has(thread.id) || state.query.trim() ? thread.turns : thread.turns.slice(0,6);
    return `<article class="memory-entry" id="mobile-conversation-${idAttr(thread.id)}"><h4>${highlighted(thread.title)}</h4><div class="memory-thread-meta">${thread.turns.length} 条消息 · ${date(thread.startedAt)}${thread.startedAt!==thread.time?' — '+date(thread.time):''}</div>
      ${thread.participants.length?`<div class="memory-thread-meta">${highlighted(thread.participants.join(' · '))}</div>`:''}
      ${viewSummary?`<p class="memory-copy">${highlighted(cleanMemoryDisplayText(summary.content))}</p>`:turns.map(turn=>`<div class="memory-turn"><span class="memory-speaker" title="${e(turn.audience?'对 '+turn.audience+' 说':'')}">${e(turn.speaker)}</span><div><p>${dialogue(turn.text)}</p>${turn.sticker?`<img class="memory-sticker" loading="lazy" src="/api/characters/${idAttr(turn.sticker.character_id)}/stickers/${idAttr(turn.sticker.id)}/${idAttr(turn.sticker.version)}" alt="${e(turn.sticker.label||'贴纸')}">`:''}</div></div>`).join('')}
      <div class="memory-actions">${!viewSummary&&thread.turns.length>6&&!state.query.trim()?button('expand',thread.id,state.expanded.has(thread.id)?'收起':'展开全部 '+thread.turns.length+' 条消息'):''}
      ${button('organize',thread.id,state.organizing===state.owner+':'+thread.id?'正在整理…':summary?.metadata?.summary_status==='partial'?'继续整理':summary?'更新摘要':'整理这次对话',!!state.organizing)}
      ${summary?.content?button('summary',thread.id,viewSummary?'查看原始会话':'查看会话摘要'):''}</div>
      ${summary?.metadata?.summary_status==='partial'?`<div class="memory-thread-meta">阶段摘要 · ${e(summary.metadata.completed_parts)}/${e(summary.metadata.total_parts)} 段</div>`:''}</article>`;
  }
  function render() {
    const {facts,threads,events,summaries} = derived(), counts = {facts:facts.length,recent:threads.length,episodes:events.length};
    renderControls(counts);
    const tab = tabs.find(t=>t[0]===state.layer);
    $('memoryLayerTitle').textContent = tab[1];
    $('memoryCount').textContent = `${counts[state.layer]} ${state.layer==='recent'?'组':'条'}`;
    $('memoryLayerNote').textContent = state.layer==='recent'?'每张卡片保留一次交流的原始消息和会话摘要；具体事件的进展单独汇入共同经历。':state.layer==='episodes'?'同一事件的计划、进展与结果串成时间线。时间表示原话记录时间，计划不代表已经发生。':'';
    $('memoryStatus').textContent = state.error || state.notice; $('memoryStatus').classList.toggle('is-error',!!state.error);
    $('memoryList').setAttribute('aria-busy',String(state.loading));
    if (state.loading) { $('memoryList').innerHTML = empty('正在读取记忆…',''); return; }
    if (state.error && !state.items.length && !state.records.length) { $('memoryList').innerHTML = empty('暂时无法读取记忆','请检查电脑端连接后点击刷新重试。'); return; }
    const visible = state.layer==='facts'?facts.filter(item=>matches([cleanMemoryDisplayText(item.content),ongoingSearchText(item),workRecordSearchText(item),cleanMemoryDisplayText(item.metadata?.title||''),cleanMemoryDisplayText(item.metadata?.source_quote||''),...(Array.isArray(item.metadata?.topics)?item.metadata.topics:[]),...(item.open_hooks||[]).map(h=>cleanMemoryDisplayText(h.condition))].join(' '))):state.layer==='episodes'?events.filter(event=>matches(event.searchText)):threads.filter(thread=>matches(thread.searchText));
    $('memoryList').innerHTML = visible.length?visible.map(item=>state.layer==='facts'?factCard(item,threads):state.layer==='episodes'?eventCard(item):threadCard(item,summaries)).join(''):empty(state.query?'没有找到匹配的记忆':`还没有${tab[1]}的记录`,state.query?'试试其他关键词':state.layer==='episodes'?'整理对话后，有原话依据的事件会出现在这里。':'有新的交流时，这里会慢慢丰富起来。');
  }
  window.loadMemories = async () => {
    const owner = memActiveChar || currentCharId; if (!owner) return;
    memActiveChar = owner;
    if (state.owner!==owner) { state.owner=owner; state.items=[]; state.records=[]; state.expanded.clear(); state.summaryViews.clear(); state.notice=''; }
    const request = ++state.request; state.loading=true; state.error=''; render();
    try {
      const memory = await api(endpoint()+'/memory');
      if (state.request!==request || state.owner!==owner) return;
      state.loading=false;
      state.items=memory.memories||[]; state.records=memory.conversations||[];
    } catch (error) {
      if (state.request!==request || state.owner!==owner) return;
      state.loading=false;
      state.error = '记忆读取失败：'+error.message;
    }
    render();
  };
  $('memoryLayers').addEventListener('click',event=>{
    const layer = event.target.closest('[data-layer]')?.dataset.layer;
    if (layer) { state.layer=layer; render(); }
  });
  window.selectMemoryLayer = layer => {
    if (!tabs.some(tab=>tab[0]===layer)) return;
    state.layer=layer;
    if (state.owner) render();
  };
  $('memorySearch').addEventListener('input',event=>{ state.query=event.target.value; render(); });
  async function organize(id) {
    if (state.organizing) return;
    const owner=state.owner; state.organizing=owner+':'+id; state.error=''; state.notice=''; render();
    try {
      const summary = await api(endpoint()+'/memory/conversations/'+encodeURIComponent(id)+'/summarize',{method:'POST'});
      if (state.owner!==owner) return;
      state.notice = summary.metadata?.summary_status==='no_content'?'这次交流无需额外摘要，原始消息已保留。':summary.metadata?.summary_status==='partial'?'阶段摘要已保存，剩余内容可以继续整理。':'会话摘要已更新，有依据的事件进展会进入共同经历。';
      await window.loadMemories();
    } catch(error) { if (state.owner===owner) state.error='整理失败：'+error.message; }
    finally { state.organizing=''; render(); }
  }
  function showOriginal(id) {
    state.layer='recent'; state.query=''; $('memorySearch').value=''; state.expanded.add(id); state.summaryViews.delete(id); render();
    requestAnimationFrame(()=>document.getElementById('mobile-conversation-'+encodeURIComponent(id))?.scrollIntoView({block:'start',behavior:matchMedia('(prefers-reduced-motion: reduce)').matches?'auto':'smooth'}));
  }
  $('memoryList').addEventListener('click',event=>{
    const b=event.target.closest('button[data-action]');if(!b)return;
    const id=decodeURIComponent(b.dataset.id),action=b.dataset.action;
    if(action==='original')showOriginal(id);
    else if(action==='organize')void organize(id);
    else if(action==='expand'||action==='summary'){const set=action==='expand'?state.expanded:state.summaryViews;set.has(id)?set.delete(id):set.add(id);render();}
  });
})();
