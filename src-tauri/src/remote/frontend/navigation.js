/* global hideModal, goHome, openPage, availablePetIds, currentCharId, memCharList, charAvatarHtml, escapeHtml, selectStageCharacter */
(() => {
  const drawer=document.getElementById('navigationDrawer');
  const nav=drawer.querySelector('nav');
  const bottom = document.getElementById('bottomNav');
  const records = {memory:'记忆', diary:'日记', notes:'笔记', todo:'待办'};
  let lastRecord = 'memory';
  for (const page of ['home', 'wechat', 'memory', 'work']) {
    const source = nav.querySelector('[data-page="' + page + '"]');
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.tab = page;
    button.append(source.querySelector('svg').cloneNode(true), page === 'memory' ? '记录' : source.textContent);
    button.onclick = () => window.navigateMobile(page === 'memory' ? lastRecord : page);
    bottom.append(button);
  }
  // Keep a single record selector in the current page header.
  const recordNav = document.createElement('nav');
  recordNav.className = 'record-nav';
  recordNav.setAttribute('aria-label', '记录分类');
  for (const [page, label] of Object.entries(records)) {
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.record = page;
    button.textContent = label;
    button.onclick = () => window.navigateMobile(page);
    recordNav.append(button);
  }
  function selectPage(page) {
    const record = Object.keys(records).includes(page);
    if (record) {
      lastRecord = page;
      const header = document.querySelector('.page.open .page-header');
      header.querySelector('.page-title').hidden = true;
      header.append(recordNav);
    }
    for (const button of [...bottom.children, ...recordNav.children]) {
      const active = button.dataset.tab === (record ? 'memory' : page) || button.dataset.record === page;
      if (active) button.setAttribute('aria-current', 'page');
      else button.removeAttribute('aria-current');
    }
  }
  selectPage('home');
  document.addEventListener('mobile:pagechange', event => selectPage(event.detail));

  // Scroll only the strip, without moving a reading page or its visual viewport.
  window.revealSelectedCharacter = strip => {
    const button = strip.querySelector('[aria-pressed="true"]');
    if (!button || strip.scrollWidth <= strip.clientWidth) return;
    const item = button.getBoundingClientRect(), box = strip.getBoundingClientRect();
    if (item.left < box.left || item.right > box.right) {
      strip.scrollLeft += item.left - box.left - (box.width - item.width) / 2;
    }
  };
  // Only build the visible page of choices. Opening the picker never loads a stage sprite.
  const picker = document.getElementById('characterPicker');
  const search = document.getElementById('pickerSearch');
  const results = document.getElementById('pickerResults');
  const prev = document.getElementById('pickerPrev');
  const next = document.getElementById('pickerNext');
  const pageSize = 24;
  let pickerPage = 0;
  function renderChoices(page) {
    const query = search.value.trim().toLowerCase();
    const matches = query ? memCharList.filter(({name,id}) =>
      name.toLowerCase().includes(query) || id.includes(query)) : memCharList;
    const pages = Math.ceil(matches.length / pageSize);
    pickerPage = Math.max(0, Math.min(page, pages - 1));
    const first = pickerPage * pageSize;
    results.replaceChildren();
    for (const {id,name} of matches.slice(first, first + pageSize)) {
      const button = document.createElement('button');
      button.type = 'button';
      button.dataset.character = id;
      button.setAttribute('aria-pressed', String(id === currentCharId));
      const detail = name.toLowerCase() === id && !duplicateNames.has(id) ? '' : '<small>' + escapeHtml(id) + '</small>';
      button.innerHTML = charAvatarHtml(id, 'stage-avatar') +
        '<span><strong>' + escapeHtml(name) + '</strong>' + detail + '</span>';
      button.onclick = () => {
        picker.close();
        if (id !== currentCharId) selectStageCharacter(id);
      };
      results.append(button);
    }
    if (!matches.length) results.textContent = '没有找到匹配的角色';
    results.scrollTop = 0;
    document.getElementById('pickerPages').hidden = pages <= 1;
    document.getElementById('pickerCount').textContent = (pickerPage + 1) + ' / ' + pages;
    prev.disabled = pickerPage === 0;
    next.disabled = pickerPage + 1 >= pages;
  }
  const duplicateNames = new Set();
  function indexNames() {
    const seen = new Set();
    duplicateNames.clear();
    for (const character of memCharList) {
      const name = character.name.toLowerCase();
      if (seen.has(name)) duplicateNames.add(name);
      seen.add(name);
    }
  }
  document.getElementById('stageSelect').onclick = () => {
    search.value = '';
    renderChoices(Math.floor(availablePetIds.indexOf(currentCharId) / pageSize));
    picker.showModal();
    results.querySelector('[aria-pressed="true"]')?.scrollIntoView({block:'nearest'});
  };
  prev.onclick = () => renderChoices(pickerPage - 1);
  next.onclick = () => renderChoices(pickerPage + 1);
  search.oninput = () => renderChoices(0);
  document.getElementById('pickerClose').onclick = () => picker.close();
  picker.onclick = event => { if (event.target === picker) picker.close(); };
  picker.onclose = () => { if (!picker.open) results.replaceChildren(); };
  document.addEventListener('mobile:characters-ready', () => {
    indexNames();
    if (picker.open) renderChoices(pickerPage);
  });
  document.addEventListener('mobile:pagechange', () => { if (picker.open) picker.close(); });

  let previousFocus=null, suppressClickUntil=0, suppressedTarget=null, gesture=null;
  const isOpen=()=>drawer.classList.contains('open');
  window.openNavigation=()=>{
    if(isOpen())return;
    previousFocus=document.activeElement;
    previousFocus?.blur();
    drawer.inert=false;drawer.classList.add('open');drawer.setAttribute('aria-hidden','false');
    document.getElementById('app').inert=true;
    document.querySelectorAll('.modal-overlay').forEach(el=>el.inert=true);
    nav.querySelector('[aria-current="page"]')?.focus({preventScroll:true});
  };
  window.closeNavigation=()=>{
    const opened=isOpen();drawer.classList.remove('open');drawer.setAttribute('aria-hidden','true');
    document.getElementById('app').inert=false;
    document.querySelectorAll('.modal-overlay').forEach(el=>el.inert=false);
    if(opened && previousFocus?.isConnected)previousFocus.focus({preventScroll:true});
    drawer.inert=true;
  };
  window.navigateMobile=page=>{
    window.closeNavigation();
    document.querySelectorAll('.modal-overlay:not(.hidden)').forEach(el=>hideModal(el.id));
    if(page==='home')goHome();else openPage(null,page);
  };
  drawer.querySelector('.navigation-backdrop').onclick=window.closeNavigation;
  const start=(x,y,target)=>{
    const strip = target.closest('.mem-tabs, .mobile-segments');
    gesture = picker.open || target.closest('.panel-grip') || (strip && strip.scrollWidth > strip.clientWidth)
      ? null : {x,y,target,dx:0,dy:0,locked:''};
  };
  const move=(x,y,event)=>{
    if(!gesture)return;
    gesture.dx=x-gesture.x;gesture.dy=y-gesture.y;
    const {dx,dy}=gesture;
    if(!gesture.locked && Math.max(Math.abs(dx),Math.abs(dy))>12) {
      gesture.locked=Math.abs(dx)>Math.abs(dy)*1.4 && ((!isOpen()&&dx>0)||(isOpen()&&dx<0))?'nav':'other';
    }
    if(gesture.locked==='nav' && event.cancelable)event.preventDefault();
  };
  const end=()=>{
    if(gesture?.locked==='nav' && Math.abs(gesture.dx)>=64 && Math.abs(gesture.dx)>Math.abs(gesture.dy)*1.4) {
      suppressClickUntil=performance.now()+350;
      suppressedTarget=gesture.target;
      if(gesture.dx>0)window.openNavigation();else window.closeNavigation();
    }
    gesture=null;
  };
  // Listen on the document so a right swipe can start anywhere, including subpages and forms.
  document.addEventListener('touchstart',event=>{
    if(event.touches.length!==1){gesture=null;return;}
    start(event.touches[0].clientX,event.touches[0].clientY,event.target);
  },{capture:true,passive:true});
  document.addEventListener('touchmove',event=>{
    if(event.touches.length!==1){gesture=null;return;}
    move(event.touches[0].clientX,event.touches[0].clientY,event);
  },{capture:true,passive:false});
  document.addEventListener('touchend',end,{capture:true});
  document.addEventListener('touchcancel',()=>{gesture=null;},{capture:true});
  document.addEventListener('mousedown',event=>{if(event.button===0)start(event.clientX,event.clientY,event.target);},true);
  document.addEventListener('mousemove',event=>{if(event.buttons&1)move(event.clientX,event.clientY,event);},true);
  document.addEventListener('mouseup',end,true);
  document.addEventListener('click',event=>{
    if(performance.now()<suppressClickUntil && !drawer.contains(event.target) && suppressedTarget &&
      (event.target===suppressedTarget || suppressedTarget.contains(event.target) || event.target.contains(suppressedTarget))) {
      event.preventDefault();event.stopImmediatePropagation();suppressClickUntil=0;
    }
  },true);
  document.addEventListener('keydown',event=>{
    if(!isOpen())return;
    if(event.key==='Escape'){event.preventDefault();event.stopImmediatePropagation();window.closeNavigation();}
    if(event.key==='Tab') {
      const buttons=[...nav.querySelectorAll('button:not([disabled])')];
      const first=buttons[0],last=buttons.at(-1);
      if(event.shiftKey&&document.activeElement===first){event.preventDefault();last.focus();}
      else if(!event.shiftKey&&document.activeElement===last){event.preventDefault();first.focus();}
    }
  },true);
  window.closeNavigation();
})();
