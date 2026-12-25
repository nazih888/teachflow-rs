import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

A = 'crates/teachflow-app/ui/app.js'

apply(A, [
    ('''  sessions: [], projects: [], settings: {}, browser: { chats: [] }, sites: [], running: null, sandboxed: false,''',
     '''  sessions: [], projects: [], settings: {}, browser: { chats: [] }, sites: [], running: null, sandboxed: false,
  screen: null,    // can this computer have a screen for Teachflow'''),
    ('''  handled: new Set(),
};''', '''  handled: new Set(),
  openedFor: null, // the sign-in question whose page was brought forward
};'''),
    ('''    sites: state.chat_sites, running: state.running, sandboxed: state.sandboxed, version: state.version,
  });''', '''    sites: state.chat_sites, running: state.running, sandboxed: state.sandboxed, version: state.version,
    screen: state.screen,
  });'''),
    ('''  handled: new Set(),
  openedFor: null, // the sign-in question whose page was brought forward
};''', '''  handled: new Set(),
  openedFor: null, // the sign-in question whose page was brought forward
};

const scope = () => (S.settings.work_scope === 'computer' ? 'computer' : 'project');'''),
    # ---- tool words
    ('''    case 'read_file': case 'write_file': case 'edit_file': case 'upload_file': return input.path || '';
    case 'search_files': return input.path ? input.query + ' · ' + input.path : input.query || '';''',
     '''    case 'read_file': case 'write_file': case 'edit_file': case 'upload_file': case 'delete_path': return input.path || '';
    case 'list_dir': return input.path || '';
    case 'copy_file': case 'move_file': return [input.from, input.to].filter(Boolean).join(' → ');
    case 'search_files': return input.path ? input.query + ' · ' + input.path : input.query || '';
    case 'launch_app': return [input.command].concat(input.args || []).join(' ');
    case 'click_at': return input.cell || (typeof input.x === 'number' ? Math.round(input.x * 100) + '%, ' + Math.round(input.y * 100) + '%' : '');
    case 'type_on_screen': return input.text || '';
    case 'press_on_screen': return input.key || '';
    case 'sign_in': case 'sign_up': return input.tab_id ? siteIn(input.tab_id) : '';'''),
    ('''const WORD_TARGETS = ['click', 'type_text', 'select_option', 'extract_text', 'scroll', 'download'];''',
     '''const WORD_TARGETS = ['click', 'type_text', 'select_option', 'extract_text', 'scroll', 'download', 'sign_in', 'sign_up'];
const SCREEN_TOOLS = ['observe_screen', 'click_at', 'type_on_screen', 'press_on_screen'];
const SIGN_IN_TOOLS = ['sign_in', 'sign_up'];

/** The site of the page a step works on, from the timeline. */
function siteIn(tabId) {
  const turn = S.session && S.session.turns[S.session.turns.length - 1];
  const events = (turn && turn.timeline) || [];
  for (let i = events.length - 1; i >= 0; i -= 1) {
    const d = events[i].data || {};
    if (d.tool === 'open_tab' && d.input && d.result && d.result.url) return hostOf(d.result.url);
    if (d.tab_id === tabId && d.url) return hostOf(d.url);
  }
  return '';
}

function hostOf(url) {
  try { return new URL(url).host.replace(/^www\\./, ''); } catch (e) { return String(url || ''); }
}'''),
    ('''  if (result.diff) line.append(...counts(result.diff));
  if (typeof result.lines === 'number') line.append(el('span.stat.muted', null, t('lines', { n: result.lines })));''',
     '''  if (result.diff) line.append(...counts(result.diff));
  if (typeof result.lines === 'number') line.append(el('span.stat.muted', null, t('lines', { n: result.lines })));
  if (result.signed_in && state === 'action') line.append(el('span.stat.plus', null, t('signed_in_to', { site: hostOf(result.site) })));
  else if (SIGN_IN_TOOLS.includes(tool) && state === 'action_failed') stat(t('sign_in_failed_short'));'''),
    ('''  if (result.diff && result.diff.lines.length) body.push(diffView(result.diff));''',
     '''  if (result.diff && result.diff.lines.length) body.push(diffView(result.diff));
  if (result.picture && state === 'action') {
    body.push(el('img.shot', { src: '/api/files?path=' + encodeURIComponent(result.picture) + (S.id ? '&session=' + encodeURIComponent(S.id) : ''), alt: t('picture_of_screen'), loading: 'lazy' }));
  }'''),
    # ---- timeline kinds
    ('''      case 'handoff': case 'brain_handoff': case 'brain_error': case 'observation_failed': case 'tab_open_failed':
        add(event.id, words('p.note.warn', event.detail));
        break;''',
     '''      case 'handoff': case 'brain_handoff': case 'brain_error': case 'observation_failed': case 'tab_open_failed':
      case 'sign_in_failed': case 'computer_denied':
        add(event.id, words('p.note.warn', event.detail));
        break;
      case 'signed_in': case 'sign_in_by_hand':
        add(event.id, () => el('p.note.good', { dir: 'auto' }, event.title + (event.detail ? ' — ' + event.detail : '')));
        break;
      case 'sign_in_requested': case 'computer_requested': case 'computer_granted': case 'sign_in':
        add(event.id, words('p.note', event.title + (event.detail && event.kind !== 'sign_in_requested' ? ' — ' + event.detail : '')));
        break;'''),
    # ---- ask cards
    ('''function drawAsk() {
  const box = $('ask');
  const { pending_approval: approval, pending_prompt: prompt, nonce } = S.live || {};
  const key = (approval || prompt || { id: '' }).id + lang;
  if (box.dataset.key === key) return;
  box.dataset.key = key;
  box.replaceChildren(...(approval ? [approvalCard(approval, nonce)] : prompt ? [promptCard(prompt, nonce)] : []));
}''',
     '''function drawAsk() {
  const box = $('ask');
  const live = S.live || {};
  const { pending_approval: approval, pending_prompt: prompt, nonce } = live;
  // A card whose fields the user is filling in is never drawn again.
  const typing = box.querySelector('.card input:focus, .card select:focus');
  const key = (approval || prompt || { id: '' }).id + '|' + lang + '|' + (live.sign_in ? 'si' : '') + '|' + (live.computer_request ? 'cp' : '');
  if (box.dataset.key === key || (typing && box.dataset.key.split('|')[0] === key.split('|')[0])) return;
  box.dataset.key = key;
  let card = null;
  if (approval) card = approvalCard(approval, nonce);
  else if (live.sign_in && prompt) card = signInCard(live.sign_in);
  else if (live.computer_request && prompt) card = computerCard(live.computer_request);
  else if (prompt) card = promptCard(prompt, nonce);
  box.replaceChildren(...(card ? [card] : []));
  if (card) {
    const first = card.querySelector('input:not([type=checkbox]):not([type=radio])');
    if (first && matchMedia('(pointer: fine)').matches) first.focus();
  }
}'''),
    ('''function promptCard(prompt, nonce) {''', '''const isDesktop = (tool) => SCREEN_TOOLS.includes(tool) || tool === 'launch_app';

/** The question "may Teachflow use this computer?" */
function computerCard(request) {
  const screen = request.screen || {};
  const reply = (answer) => attempt(() => api('/api/computer/answer', { id: request.id, answer }));
  const fact = (name, value) => el('div.fact', null, el('span', null, t(name)), el('bdi', { dir: 'ltr' }, value || '—'));
  const card = el('div.card.computer', { role: 'alertdialog', 'aria-label': t('computer_title') },
    el('h3', { dir: 'auto' }, t('computer_title')),
    el('p', { dir: 'auto' }, el('span.muted', null, t('computer_wants') + ': '), request.why),
    el('div.facts', null, fact('computer_workspace', request.workspace), request.home && fact('computer_home', request.home),
      el('div.fact', null, el('span', null, t('computer_screen')),
        el('b', { dir: 'auto' }, screen.available ? t('screen_ready') : t('screen_missing', { what: (screen.missing || []).join(', ') || '—' })))),
    !screen.available && el('p.note.warn', { dir: 'ltr' }, screen.reason || t('computer_need')),
    el('p.note', { dir: 'auto' }, t('computer_scope_note')),
    el('div.row', null, button(t('computer_allow'), () => reply('allow'), true),
      button(t('computer_once'), () => reply('once')), button(t('computer_deny'), () => reply('deny'))));
  return card;
}

/** The sign-in card: saved login, typed once, a new account, by hand, or skip. */
function signInCard(request) {
  const up = request.kind === 'sign_up';
  const site = request.site;
  const choice = { value: request.default_choice || 'by_hand' };
  const field = (type, name, placeholder, value) => {
    const input = el('input', { type, dir: 'ltr', autocomplete: type === 'password' ? 'current-password' : 'off', spellcheck: false, placeholder: placeholder || '' });
    if (value) input.value = value;
    input.setAttribute('name', name);
    input.setAttribute('autocapitalize', 'off');
    return input;
  };
  const pick = request.saved && request.saved.length ? request.saved[0].id : '';
  const savedPick = el('select', { dir: 'auto', 'aria-label': t('signin_saved') },
    ...request.saved.map((s) => el('option', { value: s.id }, s.label + (s.who && s.who !== s.label ? ' (' + s.who + ')' : ''))));
  savedPick.value = pick;
  const username = field('text', 'username', t('username'));
  const email = field('email', 'email', t('email'));
  const password = field('password', 'password', t('password'));
  const newEmail = field('email', 'new_email', t('email'));
  const remember = el('input', { type: 'checkbox', checked: true });
  const go = () => {
    const answer = { request_id: request.id, choice: choice.value };
    if (choice.value === 'use_saved') answer.login_id = savedPick.value;
    if (choice.value === 'provided') {
      answer.username = username.value.trim();
      answer.email = email.value.trim();
      answer.password = password.value;
      answer.remember = remember.checked;
      if (!answer.password || (!answer.username && !answer.email)) {
        toast(t('signin_need_fields'), true);
        return;
      }
      password.value = '';
    }
    if (choice.value === 'new_account') answer.email = newEmail.value.trim();
    attempt(() => api('/api/signin/answer', answer));
    for (const input of [password, username, email]) input.value = '';
  };
  const way = (value, label, ...more) => el('label.way', null,
    el('input', { type: 'radio', name: 'way-' + request.id, value, checked: choice.value === value, onchange: () => { choice.value = value; refresh(); } }),
    el('span', { dir: 'auto' }, label), ...more);
  const parts = el('div.ways');
  const submit = button('', go, true);
  const refresh = () => {
    const nodes = [];
    if (request.can_use_saved) nodes.push(way('use_saved', t('signin_saved'), savedPick));
    if (request.can_type) {
      const showBoth = request.kind !== 'sign_up';
      nodes.push(way('provided', t('signin_type')),
        choice.value === 'provided' ? el('div.fields', null, ...(showBoth ? [username] : []), email, password,
          el('label.check', null, remember, el('span', { dir: 'auto' }, t('remember_login')))) : null);
    }
    if (request.can_sign_up) {
      nodes.push(way('new_account', t('signin_new')),
        choice.value === 'new_account' ? el('div.fields', null, newEmail, el('p.note', { dir: 'auto' }, t('signin_made_up'))) : null);
    }
    nodes.push(way('by_hand', t('signin_hand')));
    if (request.kind !== 'sign_up' || request.saved.length) nodes.push(way('skip', t('signin_skip')));
    parts.replaceChildren(...nodes.filter(Boolean));
    const label = { use_saved: t('signin_go'), provided: t('signin_go'), new_account: t('signin_go_up'), by_hand: t('signin_hand_open'), skip: t('signin_skip') }[choice.value];
    submit.textContent = label;
  };
  const form = el('div.signin-form', { onsubmit: (e) => { e.preventDefault(); go(); } }, parts,
    el('p.note.safe', { dir: 'auto' }, icon(SHIELD), el('span', null, t('signin_safe'))),
    el('div.row', null, submit));
  form.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.target.tagName === 'INPUT') { e.preventDefault(); go(); } });
  const card = el('div.card.signin', { role: 'dialog', 'aria-label': t(up ? 'signin_title_up' : 'signin_title', { site }) },
    el('h3', { dir: 'auto' }, t(up ? 'signin_title_up' : 'signin_title', { site })),
    request.why && el('p', { dir: 'auto' }, request.why),
    request.kind !== 'sign_up' && !request.saved.length ? el('p.note', { dir: 'auto' }, t('signin_type_hint')) : null,
    form);
  refresh();
  return card;
}

function promptCard(prompt, nonce) {'''),
    ('''function promptCard(prompt, nonce) {
  const brain = prompt.reason.startsWith('brain:');''', '''function promptCard(prompt, nonce) {
  const brain = prompt.reason.startsWith('brain:');
  if (prompt.reason === 'sign_in') {
    const answer = (choice) => attempt(() => api('/api/signin/answer', { request_id: '', choice }));
    return el('div.card', { role: 'dialog' },
      el('h3', { dir: 'auto' }, t('signin_by_hand_now', { site: '' }).replace(/:\\s*$/, '')),
      el('p', { dir: 'auto' }, t('signin_hand_wait')),
      el('div.row', null, button(t('open_browser'), () => openPanel('browser', S.page || { open: true })),
        button(t('signin_hand_done'), () => answer('by_hand_done'), true), button(t('signin_hand_cancel'), () => answer('skip'))));
  }'''),
    # ---- dock
    ('''  $('folderBtn').disabled = !!S.id;
  drawSend();''', '''  $('folderBtn').disabled = !!S.id;
  $('scopeBtn').hidden = false;
  $('scopeBtn').classList.toggle('on', scope() === 'computer');
  $('scopeBtn').firstElementChild.nextElementSibling.textContent = t('scope_' + scope());
  $('scopeBtn').title = t('scope_' + scope() + '_d');
  drawSend();'''),
    ('''function modeMenu() {''', '''function scopeMenu() {
  const set = (work_scope) => () => attempt(async () => {
    S.settings = await api('/api/permissions', { work_scope });
    drawDock();
    toast(t('scope_changed', { what: t('scope_' + scope()) }));
  });
  openMenu($('scopeBtn'), [
    { name: t('scope_project'), about: t('scope_project_d'), on: scope() === 'project', pick: set('project') },
    { name: t('scope_computer'), about: t('scope_computer_d') + (S.screen && !S.screen.available ? ' ' + t('no_screen_here') : ''), on: scope() === 'computer', pick: set('computer') },
  ]);
}

function modeMenu() {'''),
    # ---- start page
    ('''    el('div.links', null,
      el('button.link', { type: 'button', onclick: settingsDialog }, t('use_key')),
      el('button.link', { type: 'button', onclick: demo }, t('use_demo'))));''',
     '''    el('div.links', null,
      el('button.link', { type: 'button', onclick: settingsDialog }, t('use_key')),
      el('button.link', { type: 'button', onclick: demo }, t('use_demo'))),
    ...startExtras());
}

/** Open any site, start a program, look at the screen. */
function startExtras() {
  const site = el('input', { type: 'text', dir: 'ltr', spellcheck: false, autocomplete: 'off', placeholder: t('hand_site_placeholder') });
  const openSite = () => { if (site.value.trim()) openSiteHere(site.value.trim()); };
  site.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); openSite(); } };
  const parts = [el('h3', null, t('open_another')), el('div.inline', null, site, button(t('open'), openSite))];
  const support = S.screen || {};
  if (support.available) {
    const program = el('input', { type: 'text', dir: 'ltr', spellcheck: false, autocomplete: 'off', placeholder: t('start_program_hint') });
    const run = async () => {
      const name = program.value.trim();
      if (!name) return;
      const started = await attempt(() => api('/api/browser/program', { command: name }));
      if (!started) return;
      program.value = '';
      openPanel('browser', { screen: true });
    };
    program.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); run(); } };
    parts.push(el('h3', null, t('start_program')), el('div.inline', null, program, button(t('start_program'), run)));
  } else if (support.reason) {
    parts.push(el('p.note', { dir: 'ltr' }, t('screen_install')));
  }
  if (support.available) {
    parts.push(el('div.links', null,
      el('button.link', { type: 'button', onclick: () => openPanel('browser', { screen: true }) }, t('screen_page')),
      el('button.link', { type: 'button', onclick: signInsDialog }, t('signins_manage'))));
  }
  return parts;
}

/** Open a site in the panel, for the user to look at or sign in. */
async function openSiteHere(address) {
  const page = await attempt(() => api('/api/browser/open', { url: address, ...stageSize() }));
  if (!page) return;
  S.wanted = null;
  S.page = { tab: page.tab_id };
  S.sitePage = originOf(page.url || address);
  drawBrowser();'''),
    ('''    if (S.page && S.page.chat && !viewedChat()) S.page = null;''', '''    if (S.page && S.page.chat && !viewedChat()) S.page = null;'''),
    # ---- pages
    ('''  if (agentTab()) pages.push(tab(t('agent_page'), !!S.page && !!S.page.tab, null, () => openPanel('browser', { tab: agentTab() })));
  pages.push(tab('+', !S.page, null, () => { S.wanted = null; openPanel('browser', null); }));''',
     '''  if (agentTab()) pages.push(tab(t('agent_page'), !!S.page && !!S.page.tab, null, () => openPanel('browser', { tab: agentTab() })));
  if (screenWorthShowing()) pages.push(tab(t('screen_page'), !!S.page && !!S.page.screen, null, () => openPanel('browser', { screen: true })));
  pages.push(tab('+', !S.page, null, () => { S.wanted = null; S.sitePage = null; openPanel('browser', null); }));'''),
    ('''function drawNotice() {
  const chat = viewedChat();
  const box = $('notice');
  const parts = [];
  if (S.page) {
    if (S.info && S.info.popup) parts.push''',
     '''/** Show the screen when a task uses it, or when it is chosen. */
function screenWorthShowing() {
  const live = S.live || {};
  return !!(S.screen && S.screen.available) && (live.screen || (S.page && S.page.screen) || S.showScreen);
}

function drawNotice() {
  const chat = viewedChat();
  const box = $('notice');
  const parts = [];
  const live = S.live || {};
  if (S.page && S.page.screen) {
    parts.push(el('span', null, t('screen_hint')));
    if (agentBusy()) parts.push(el('span.muted', null, t('n_working')));
  } else if (S.page) {
    if (live.sign_in && !live.pending_approval) {
      parts.push(el('b.dot.sign_in'), el('span', null, t('signin_hand_wait')), button(t('signin_hand_done'), () => attempt(() => api('/api/signin/answer', { request_id: '', choice: 'by_hand_done' })), true));
    } else if (S.info && S.info.popup) parts.push'''),
    ('''    } else if (S.browser.separate_window) parts.push(el('span', null, t('in_window')));
  }''', '''    } else if (S.browser.separate_window) parts.push(el('span', null, t('in_window')));
    if (S.notice && !(live.sign_in) && !(S.notice.kind === 'program' && S.page && S.page.screen)) parts.push(...noticeParts(S.notice));
  }'''),
    ('''function drawBrowser() {
  const shown = S.panel === 'browser';
  if (shown) {
    if (S.page && S.page.tab && agentTab() && S.page.tab !== agentTab()) S.page = { tab: agentTab() };
    const starting = !S.page && !!S.wanted;
    drawPages();
    drawNotice();
    $('startPage').hidden = !!S.page || starting;
    $('stage').className = S.page ? (S.page.tab ? 'dim' : '') : 'start';''',
     '''/** A page that did not load, a page that is empty, a program that started. */
function noticeParts(notice) {
  const dismiss = () => attempt(() => api('/api/notice', undefined, 'DELETE'));
  if (notice.kind === 'problem' || notice.kind === 'empty' || notice.kind === 'loading') {
    const url = notice.url || '';
    const say = notice.kind === 'problem' ? t('notice_problem') + (notice.text ? ' — ' + t('notice_problem_says', { what: notice.text }) : '')
      : notice.kind === 'empty' ? t('notice_empty') : t('notice_loading');
    return [el('span.warn', { dir: 'auto' }, say),
      url && button(t('try_again'), () => { dismiss(); go('reload'); }),
      button(t('open_another'), () => { dismiss(); S.sitePage = null; S.page = null; drawBrowser(); }),
      iconButton(CROSS, t('close'), dismiss)];
  }
  if (notice.kind === 'program') {
    return [el('span.good', { dir: 'auto' }, t(notice.on_screen ? 'notice_program_screen' : 'notice_program_plain', { what: notice.text })),
      notice.on_screen && button(t('on_screen'), () => openPanel('browser', { screen: true })),
      iconButton(CROSS, t('close'), dismiss)];
  }
  return [];
}

/** "I am signed in" on a site the user opened to sign in to. */
function drawSignedIn() {
  const on = !!(S.page && S.page.tab && S.sitePage) && !(S.live && S.live.active_tab === S.page.tab);
  $('signedInBtn').hidden = !on;
  if (on) $('signedInBtn').title = t('signed_in_here');
}

async function signedInHere() {
  const done = await attempt(() => api('/api/browser/signed-in', { url: S.sitePage }));
  if (!done) return;
  S.settings.sign_ins = done;
  toast(t('sign_in_hand', { site: hostOf(S.sitePage) }));
  S.sitePage = null;
  drawSignedIn();
}

function drawBrowser() {
  const shown = S.panel === 'browser';
  if (shown) {
    const live = S.live || {};
    // While the user signs in by hand, the page in question stays in view.
    if (S.page && S.page.tab && agentTab() && S.page.tab !== agentTab() && !live.sign_in) S.page = { tab: agentTab() };
    if (S.page && S.page.open) S.page = agentTab() ? { tab: agentTab() } : (live.screen && S.screen && S.screen.available ? { screen: true } : null);
    if (!S.page && !S.wanted && live.sign_in && live.sign_in.tab_id) S.page = { tab: live.sign_in.tab_id };
    if (!S.page && !S.wanted && live.computer_request && S.screen && S.screen.available) S.page = { screen: true };
    const starting = !S.page && !!S.wanted;
    const screenPage = !!(S.page && S.page.screen);
    drawPages();
    drawNotice();
    drawSignedIn();
    $('startPage').hidden = !!S.page || starting;
    $('screenPage').hidden = !screenPage;
    $('stage').className = S.page && !screenPage ? (S.page.tab ? 'dim' : '') : 'start';
    if (screenPage) drawScreenPage();
    if (screenPage) {
      $('address').value = t('screen_page');
      $('backBtn').disabled = $('reloadBtn').disabled = true;
    }'''),
    ('''    $('address').placeholder = t(S.page ? 'address' : 'other_chat');
    if (!S.page && document.activeElement !== $('address')) $('address').value = '';
    $('backBtn').disabled = $('reloadBtn').disabled = !S.page;''',
     '''    $('address').placeholder = t(S.page && !screenPage ? 'address' : 'other_chat');
    if (!S.page && document.activeElement !== $('address')) $('address').value = '';
    if (!screenPage) $('backBtn').disabled = $('reloadBtn').disabled = !S.page;'''),
    ('''  if (!page) {
    watching = null;
    api('/api/browser/hide', {}).catch(() => {});
    return;
  }''', '''  if (!page || page.screen) {
    watching = null;
    if (!page) api('/api/browser/hide', {}).catch(() => {});
    return;
  }'''),
    ('''  const live = () => !!S.page && !$('picture').hidden;''', '''  const live = () => !!S.page && !S.page.screen && !$('picture').hidden;'''),
    ('''  const onPage = (e) => live() && (e.target === stage || e.target === $('picture'));''',
     '''  const onPage = (e) => (live() || screenShown()) && (e.target === stage || e.target === $('picture'));'''),
    ('''function spot(e) {
  const box = $('picture').getBoundingClientRect();
  return { x: (e.clientX - box.left) / box.width, y: (e.clientY - box.top) / box.height, modifiers: modifiers(e) };
}''', '''function spot(e) {
  const box = $('picture').getBoundingClientRect();
  const point = { x: (e.clientX - box.left) / box.width, y: (e.clientY - box.top) / box.height, modifiers: modifiers(e) };
  if (screenShown()) {
    // The screen is a picture to click on; keys go to the focused window.
    point.x = Math.max(0, Math.min(1, point.x));
    point.y = Math.max(0, Math.min(1, point.y));
  }
  return point;
}

const screenShown = () => !!(S.page && S.page.screen && S.panel === 'browser' && !$('picture').hidden);'''),
    ('''    const text = e.key === 'Enter' ? '\\r' : e.key.length === 1 && !shortcut ? e.key : undefined;
    pass({ type: 'key', down, key: e.key, code: e.code, key_code: e.keyCode, text, modifiers: altGr ? 0 : modifiers(e) });''',
     '''    const text = e.key === 'Enter' ? '\\r' : e.key.length === 1 && !shortcut ? e.key : undefined;
    if (screenShown()) {
      if (!down) return;
      if (e.key === 'Enter') pass({ type: 'text', text: '\\n' });
      else if (text && !altGr) pass({ type: 'text', text });
      else if (['Backspace', 'Tab', 'Escape', 'Delete', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) pass({ type: 'screen_key', key: e.key });
      return;
    }
    pass({ type: 'key', down, key: e.key, code: e.code, key_code: e.keyCode, text, modifiers: altGr ? 0 : modifiers(e) });'''),
    ('''  stage.addEventListener('wheel', (e) => {
    if (!onPage(e)) return;
    e.preventDefault();''', '''  stage.addEventListener('wheel', (e) => {
    if (!onPage(e) || screenShown()) return;
    e.preventDefault();'''),
    ('''  const live = () => !!S.page && !S.page.screen && !$('picture').hidden;''', '''  const live = () => !!S.page && !S.page.screen && !$('picture').hidden;
  const typing = () => live() || screenShown();'''),
    ('''  keys.addEventListener('keyup', (e) => { if (live() && !composing(e)) key(e, false); });''',
     '''  keys.addEventListener('keyup', (e) => { if (typing() && !composing(e)) key(e, false); });'''),
    ('''    if (text && live()) pass({ type: 'text', text });
  });''', '''    if (text && typing()) pass({ type: 'text', text });
  });'''),
    ('''    if (keys.value && live()) pass({ type: 'text', text: keys.value });''', '''    if (keys.value && typing()) pass({ type: 'text', text: keys.value });'''),
    # ---- settings
    ('''    el('label', null, t('language'), language),
    el('p.note', null, t(S.sandboxed ? 'sandbox_yes' : 'sandbox_no')),''',
     '''    el('label', null, t('language'), language),
    el('p.note', null, t(S.sandboxed ? 'sandbox_yes' : 'sandbox_no')),
    el('h3', null, t('computer_use')), el('p.muted', null, t('browsing_free')),
    el('div.segmented', { role: 'group', 'aria-label': t('computer_use') },
      ...['project', 'computer'].map((which) => el('button' + (scope() === which ? '.on' : ''), {
        type: 'button', onclick: () => attempt(async () => { S.settings = await api('/api/permissions', { work_scope: which }); settingsDialog(); drawDock(); }),
      }, t('scope_' + which)))),
    el('p.note', { dir: 'auto' }, t('scope_' + scope() + '_d')),
    el('label.check', null, toggle('allow_sign_in'), el('span', { dir: 'auto' }, t('allow_sign_in'))),
    el('label.check', null, toggle('allow_sign_up'), el('span', { dir: 'auto' }, t('allow_sign_up'))),
    el('div.links', null, el('button.link', { type: 'button', onclick: () => signInsDialog() }, t('signins_manage'))),'''),
    ('''  if (!dialog.open) dialog.showModal();
}

// ---------------------------------------------------------------------------
// Drawing everything, events, start''', '''  if (!dialog.open) dialog.showModal();
}

function toggle(name) {
  const box = el('input', { type: 'checkbox', checked: !!S.settings[name] });
  box.onchange = () => attempt(async () => { S.settings = await api('/api/permissions', { [name]: box.checked }); });
  return box;
}

// ---------------------------------------------------------------------------
// Saved sign-ins
// ---------------------------------------------------------------------------

const when = (iso) => {
  try { return new Date(iso).toLocaleDateString(lang, { day: 'numeric', month: 'short', year: 'numeric' }); } catch (e) { return ''; }
};

function signInsDialog(adding) {
  const dialog = $('settingsDialog');
  const data = S.settings.sign_ins || { saved: [], hand: [] };
  const list = el('div.saved');
  const redraw = async () => {
    S.settings.sign_ins = await api('/api/signins');
    signInsDialog();
  };
  const remove = (label, action) => attempt(async () => { await action(); await redraw(); });
  if (data.problem) list.append(el('p.problem', { dir: 'auto' }, t('key_problem', { what: data.problem })));
  if (!data.saved.length) list.append(el('p.muted', { dir: 'auto' }, t('saved_none')));
  for (const item of data.saved) {
    list.append(el('div.saved-row', null,
      el('div', null, el('b', { dir: 'auto' }, item.label), el('small', { dir: 'ltr' }, hostOf(item.origin) + (item.username && item.username !== item.label ? ' · ' + item.username : '')),
        el('small.muted', { dir: 'auto' }, [item.made_up ? t('saved_made_up') : '', item.last_used ? t('saved_used', { when: when(item.last_used) }) : ''].filter(Boolean).join(' · '))),
      iconButton(CROSS, t('saved_delete'), () => remove(t('saved_delete'), () => api('/api/signins/' + encodeURIComponent(item.id), undefined, 'DELETE')))));
  }
  const hand = el('div.saved');
  if (!data.hand.length) hand.append(el('p.muted', { dir: 'auto' }, t('hand_none')));
  for (const item of data.hand) {
    hand.append(el('div.saved-row', null,
      el('div', null, el('b', { dir: 'ltr' }, hostOf(item.origin)), el('small.muted', { dir: 'auto' }, when(item.at))),
      el('span.grow'),
      button(t('open'), () => { dialog.close(); openPanel('browser', null); openSiteHere(item.origin); }),
      button(t('hand_forget'), () => remove(t('hand_forget'), () => api('/api/signins/hand', { origin: item.origin })))));
  }
  const site = el('input', { type: 'text', dir: 'ltr', spellcheck: false, autocomplete: 'off', placeholder: t('site') });
  const label = el('input', { type: 'text', dir: 'auto', autocomplete: 'off', placeholder: t('name_optional') });
  const user = el('input', { type: 'text', dir: 'ltr', autocomplete: 'off', spellcheck: false, placeholder: t('username') });
  const mail = el('input', { type: 'email', dir: 'ltr', autocomplete: 'off', spellcheck: false, placeholder: t('email') });
  const pass = el('input', { type: 'password', dir: 'ltr', autocomplete: 'new-password', placeholder: t('password') });
  const add = () => attempt(async () => {
    await api('/api/signins', { origin: site.value, label: label.value, username: user.value, email: mail.value, password: pass.value });
    pass.value = '';
    S.settings.sign_ins = await api('/api/signins');
    toast(t('saved_done'));
    signInsDialog();
  });
  const handSite = el('input', { type: 'text', dir: 'ltr', spellcheck: false, autocomplete: 'off', placeholder: t('hand_site_placeholder') });
  handSite.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); dialog.close(); openPanel('browser', null); openSiteHere(handSite.value.trim()); } };
  const support = S.screen || {};
  dialog.replaceChildren(
    el('h2', null, t('saved_title')), list,
    el('p.note', { dir: 'auto' }, t('key_' + (data.key_place || 'file'))),
    el('details.add', { open: !!adding }, el('summary', null, t('saved_add')),
      el('div.fields.stack', null, site, label, user, mail, pass), el('div.row', null, button(t('saved_add'), add, true))),
    el('h3', null, t('hand_title')), hand, el('p.muted', { dir: 'auto' }, t('hand_hint')),
    el('div.inline', null, handSite, button(t('open'), () => { if (handSite.value.trim()) { dialog.close(); openPanel('browser', null); openSiteHere(handSite.value.trim()); } })),
    support.reason && !support.available ? el('p.note', { dir: 'ltr' }, t('screen_install')) : null,
    el('div.row', null, el('span.grow'), button(t('close'), () => dialog.close(), true)));
  if (!dialog.open) dialog.showModal();
  if (adding) site.focus();
}

// ---------------------------------------------------------------------------
// Teachflow's own screen, in the same panel as pages
// ---------------------------------------------------------------------------

let screenRun = null;

function drawScreenPage() {
  const box = $('screenPage');
  const support = S.screen || {};
  if (!support.available) {
    box.replaceChildren(el('p.void', { dir: 'ltr' }, support.reason || t('no_screen_here')));
    return;
  }
  if (!box.firstChild) box.replaceChildren(el('p.void', { dir: 'auto' }, t('screen_nothing')));
  if (!screenRun) {
    screenRun = { on: true, last: 0, connected: false };
    screenLoop(screenRun);
  }
  if (!watching || !watching.screen) watchScreen();
}

function watchScreen() {
  const image = $('picture');
  if (image.src) URL.revokeObjectURL(image.src);
  image.removeAttribute('src');
  image.hidden = true;
  watching = { key: '{"screen":true}', page: { screen: true }, screen: true, on: true, last: 0 };
  screenRun = { on: true, last: 0, connected: false };
  pictureLoop(screenRun);
}

async function screenLoop(run) {
  let hadPicture = false;
  const image = $('picture');
  while (run.on && screenRun === run) {
    try {
      if (!S.page || !S.page.screen || S.panel !== 'browser') break;
      const response = await fetch('/api/screen/picture?after=' + run.last);
      if (response.status === 204) continue;
      if (!response.ok) throw new Error('no picture');
      const number = Number(response.headers.get('x-picture'));
      const url = URL.createObjectURL(await response.blob());
      if (!run.on) {
        URL.revokeObjectURL(url);
        return;
      }
      run.last = number;
      const before = image.src;
      image.src = url;
      await image.decode().catch(() => {});
      if (before) URL.revokeObjectURL(before);
      if (!run.on) return;
      image.hidden = false;
      $('loading').hidden = true;
      if (!hadPicture) { hadPicture = true; $('screenPage').hidden = true; }
    } catch (problem) {
      await pause(900);
    }
  }
}

// ---------------------------------------------------------------------------
// Drawing everything, events, start'''),
    ('''  if (event && event.kind === 'action' && ['write_file', 'edit_file'].includes(event.data.tool)) loadChanges();
  drawSoon();''', '''  if (event && event.kind === 'action' && ['write_file', 'edit_file'].includes(event.data.tool)) loadChanges();
  // A page that did not load, or a program that was started.
  S.notice = S.live.notice || S.notice;
  const asked = S.live.computer_request;
  if (asked && S.screen && S.screen.available && S.openedFor !== asked.id) {
    // The screen is about to be used: show it, once.
    S.openedFor = asked.id;
  }
  drawSoon();'''),
    ('''  const event = data.event;
  const prompt = S.live.pending_prompt;''', '''  const event = data.event;
  S.notice = data.live.notice || S.notice;
  const prompt = S.live.pending_prompt;
  if (data.live.sign_in && S.openedFor !== data.live.sign_in.id) {
    // A site wants a sign-in: its page comes forward, once.
    S.openedFor = data.live.sign_in.id;
    if (data.live.sign_in.tab_id) openPanel('browser', { tab: data.live.sign_in.tab_id });
  } else if (data.live.computer_request && S.openedFor !== data.live.computer_request.id) {
    S.openedFor = data.live.computer_request.id;
    if (S.screen && S.screen.available) openPanel('browser', { screen: true });
  }'''),
    ('''    else if (kind === 'settings') {
      S.settings = data;
      drawDock();
      drawTalk();
    }''', '''    else if (kind === 'settings') {
      S.settings = data;
      drawDock();
      drawTalk();
      if ($('settingsDialog').open && $('settingsDialog').dataset.page === 'signins') signInsDialog();
    } else if (kind === 'notice') {
      S.notice = data;
      drawNotice();
    }'''),
    ('''  $('modeBtn').onclick = modeMenu;''', '''  $('modeBtn').onclick = modeMenu;
  $('scopeBtn').onclick = scopeMenu;
  $('keyBtn').onclick = () => signInsDialog();
  $('signedInBtn').onclick = signedInHere;'''),
])
print('ok')
