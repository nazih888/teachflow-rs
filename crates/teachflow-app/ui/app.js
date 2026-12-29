/* The Teachflow dashboard. Plain JavaScript, no build step.
 *
 * The server owns everything: sessions, the running task, the browser. This
 * file draws it and sends back what the user does. Text from tasks, files and
 * web pages only ever gets in through textContent.
 */
'use strict';

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const $ = (id) => document.getElementById(id);

/** el('button.btn', { onclick }, 'text', child…) */
function el(what, props, ...children) {
  const [tag, ...classes] = what.split('.');
  const node = document.createElement(tag || 'div');
  if (classes.length) node.className = classes.join(' ');
  for (const [key, value] of Object.entries(props || {})) {
    if (key in node) node[key] = value;
    else node.setAttribute(key, value);
  }
  node.append(...children.filter((c) => c !== null && c !== undefined && c !== false && c !== ''));
  return node;
}

const CROSS = 'M4 4l8 8M12 4l-8 8';
const PLUS = 'M8 3v10M3 8h10';
function icon(path) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('aria-hidden', 'true');
  const line = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  line.setAttribute('d', path);
  svg.append(line);
  return svg;
}
const iconButton = (path, label, onclick) => el('button.icon', { type: 'button', title: label, 'aria-label': label, onclick }, icon(path));
const button = (text, onclick, main) => el('button.btn' + (main ? '.main' : ''), { type: 'button', onclick }, text);

const pause = (ms) => new Promise((done) => setTimeout(done, ms));
const nameOf = (path) => String(path || '').replace(/\/+$/, '').split('/').pop() || '/';
const originOf = (url) => { try { return new URL(url).origin; } catch (e) { return ''; } };

async function api(path, body, method) {
  const options = { method: method || (body === undefined ? 'GET' : 'POST') };
  if (body !== undefined) {
    options.headers = { 'content-type': 'application/json' };
    options.body = JSON.stringify(body);
  }
  const response = await fetch(path, options);
  const data = await response.json().catch(() => ({}));
  if (!response.ok) {
    const problem = new Error(data.error || response.statusText);
    problem.code = data.code;
    problem.status = response.status;
    throw problem;
  }
  return data;
}

let toastTimer = 0;
function toast(text, bad) {
  $('toast').textContent = text;
  $('toast').className = bad ? 'bad' : '';
  $('toast').hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $('toast').hidden = true; }, bad ? 7000 : 4000);
}

/** Run an action and show the user when it fails. */
async function attempt(work) {
  try {
    return await work();
  } catch (problem) {
    toast(problem.message, true);
    return null;
  }
}

/** Keep nodes whose content did not change, so that opened steps stay open. */
function reconcile(parent, items) {
  const old = new Map(Array.from(parent.children).map((node) => [node.dataset.key, node]));
  let at = parent.firstElementChild;
  for (const { key, sign, make } of items) {
    let node = old.get(key);
    if (!node || node.dataset.sign !== sign) {
      const fresh = make();
      fresh.dataset.key = key;
      fresh.dataset.sign = sign;
      if (node) {
        if (node.open) fresh.open = true;
        if (at === node) at = fresh;
        node.replaceWith(fresh);
      }
      node = fresh;
    }
    old.delete(key);
    if (node === at) at = at.nextElementSibling;
    else parent.insertBefore(node, at);
  }
  old.forEach((node) => node.remove());
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

const S = {
  sessions: [], projects: [], settings: {}, browser: { chats: [] }, sites: [], running: null, sandboxed: false,
  id: null,        // the open session; null while a new one is being written
  session: null,
  live: null,      // what the running task is doing, when it is in this session
  folder: null,    // project of the next new session
  panel: null,     // browser, changes, plan, or null
  page: null,      // { chat: id } | { tab: id } | null for the start page
  info: null,      // address and title of the page in the panel
  wanted: null,    // origin of the chat that was just picked
  signingIn: null, // origin of the chat the user is connecting
  hand: null,       // { origin, tab_id } while the user signs in by hand
  recent: [],      // the last events of the running task
  drafts: {},
  handled: new Set(),
};

const model = () => S.settings.model;
const modelChat = () => (model() && model().kind === 'chat'
  ? S.browser.chats.find((c) => originOf(c.url) === originOf(model().url)) : null);
const usable = (status) => status === 'ready' || status === 'guest';
const working = () => !!S.live;
const agentBusy = () => !!S.live && ['analyzing', 'planning', 'running', 'starting'].includes(S.live.phase);

async function loadState() {
  const state = await api('/api/state');
  Object.assign(S, {
    sessions: state.sessions, projects: state.projects, settings: state.settings, browser: state.browser,
    sites: state.chat_sites, running: state.running, sandboxed: state.sandboxed, version: state.version,
  });
  const bv = $('brandVersion');
  if (bv) bv.textContent = S.version || '';
  if (!S.folder || !S.projects.includes(S.folder)) S.folder = S.projects[0];
}

async function loadSession(id) {
  const session = await api('/api/sessions/' + encodeURIComponent(id));
  if (S.id !== id) return;
  S.session = session;
  S.live = session.live;
  // Events that came while this was on its way are newer than what it says.
  if (S.live) S.recent.forEach(takeEvent);
}

async function openSession(id) {
  S.drafts[S.id || 'new'] = $('goalInput').value;
  S.id = id;
  S.session = null;
  S.live = null;
  S.recent = [];
  $('goalInput').value = S.drafts[id || 'new'] || '';
  $('talk').replaceChildren();
  showCount(0);
  history.replaceState(null, '', id ? '#' + id : location.pathname);
  if (id) {
    try {
      await loadSession(id);
    } catch (problem) {
      if (S.id === id) await openSession(null);
      return;
    }
    if (S.id !== id) return;
    S.folder = S.session.workspace;
  }
  drawAll();
  grow();
  toEnd();
  loadChanges();
  $('goalInput').focus();
}

// ---------------------------------------------------------------------------
// Sessions list
// ---------------------------------------------------------------------------

function drawSessions() {
  $('projects').replaceChildren(...S.projects.map((path, i) => {
    const mine = S.sessions.filter((s) => s.workspace === path);
    return el('div.project', null,
      el('div.project-head', { title: path },
        el('span', null, el('bdi', null, nameOf(path))),
        i > 0 && !mine.length && iconButton(CROSS, t('forget'), () => forgetProject(path)),
        iconButton(PLUS, t('new_session'), () => { S.folder = path; openSession(null); })),
      ...mine.map((s) => el('div.session' + (s.id === S.id ? '.on' : ''), null,
        el('button', { type: 'button', title: s.title, onclick: () => openSession(s.id) },
          s.id === S.running && el('i.spin'), el('span', null, el('bdi', null, s.title))),
        iconButton(CROSS, t('delete_session'), () => deleteSession(s)))));
  }));
}

function forgetProject(path) {
  attempt(async () => {
    S.projects = (await api('/api/projects/forget', { path })).projects;
    if (S.folder === path) S.folder = S.projects[0];
    drawAll();
  });
}

function deleteSession(session) {
  confirmFirst(t('confirm_delete', { title: session.title }), t('delete_session'), () => attempt(async () => {
    await api('/api/sessions/' + encodeURIComponent(session.id), undefined, 'DELETE');
    await loadState();
    if (S.id === session.id) await openSession(null); else drawSessions();
  }));
}

function confirmFirst(text, yes, action) {
  const dialog = $('settingsDialog');
  dialog.replaceChildren(el('p', { dir: 'auto' }, text), el('div.row', null,
    button(t('cancel'), () => dialog.close()),
    button(yes, () => { dialog.close(); action(); }, true)));
  dialog.showModal();
}

// ---------------------------------------------------------------------------
// Conversation
// ---------------------------------------------------------------------------

const SILENT_TOOLS = ['finish', 'ask_user', 'update_state'];
const COMMANDS = ['terminal_exec', 'terminal_spawn'];
/** Steps whose target is words from a page rather than a path or a command. */
const WORD_TARGETS = ['click', 'type_text', 'select_option', 'extract_text', 'scroll', 'download'];

function targetOf(tool, input) {
  input = input || {};
  switch (tool) {
    case 'read_file': case 'write_file': case 'edit_file': case 'upload_file': return input.path || '';
    case 'search_files': return input.path ? input.query + ' · ' + input.path : input.query || '';
    case 'terminal_exec': case 'terminal_spawn': return input.command || '';
    case 'terminal_read': case 'terminal_kill': case 'terminal_write': return input.job_id || '';
    case 'open_tab': case 'navigate': return input.url || '';
    case 'click': case 'extract_text': case 'scroll': return input.element || '';
    case 'type_text': return [input.text, input.element].filter(Boolean).join(' → ');
    case 'select_option': return [input.value, input.element].filter(Boolean).join(' → ');
    case 'press': return input.key || '';
    case 'download': return input.filename || input.element || '';
    case 'wait': return input.ms ? input.ms / 1000 + ' s' : '';
    case 'launch_app': return input.command || '';
    case 'observe_screen': case 'click_at': case 'type_on_screen': case 'press_on_screen': return input.cell || '';
    case 'sign_in': case 'sign_up': return input.url || input.tab_id || '';
    case 'list_dir': case 'delete_path': return input.path || '';
    case 'copy_file': case 'move_file': return [input.from, input.to].filter(Boolean).join(' \u2192 ');
    default: return '';
  }
}

function diffView(diff) {
  const rows = diff.lines.map((l) => {
    if (l.kind === '@') return el('div.gap', null, '⋯');
    const kind = l.kind === '+' ? '.p' : l.kind === '-' ? '.m' : '';
    return el('div' + kind, null, el('i', null, String(l.old || '')), el('i', null, String(l.new || '')),
      el('span', null, l.kind + ' ' + l.text));
  });
  if (diff.cut) rows.push(el('div.gap', null, t('more_cut')));
  return el('div.diff', { tabIndex: 0 }, ...rows);
}

const counts = (diff) => [el('span.stat.plus', null, '+' + diff.added), el('span.stat.minus', null, '−' + diff.removed)];

/** A step: what was done, on what, and the result when it is opened. */
function stepView(event, state) {
  const data = event.data || {};
  const tool = data.tool;
  const result = data.result || {};
  const target = targetOf(tool, data.input);
  const isCommand = COMMANDS.includes(tool);
  // A finished command shows its result, not the command itself: the
  // command was on screen while it ran, and afterwards only what the user
  // needs to read stays.
  const finishedCommand = isCommand && state === 'action';
  const output = result.output || '';
  const firstOut = output.split('\n').map((s) => s.trim()).find(Boolean) || '';
  const line = el('summary', null, el('b', null, t(tool)));
  const stat = (text) => line.append(el('span.stat.bad', null, text));
  if (target && !finishedCommand) line.append(el('span.on-what' + (WORD_TARGETS.includes(tool) ? '.words' : ''), { title: target }, target.split('\n')[0]));
  else if (finishedCommand && firstOut) line.append(el('span.on-what.words', { title: firstOut, dir: 'auto' }, firstOut));
  if (result.diff) line.append(...counts(result.diff));
  if (typeof result.lines === 'number') line.append(el('span.stat.muted', null, t('lines', { n: result.lines })));
  if (state === 'policy_denied') stat(t('not_allowed'));
  else if (state === 'approval_denied') stat(t('you_refused'));
  else if (result.exit_code) stat(result.timed_out ? t('failed') : t('exit', { n: result.exit_code }));
  else if (state === 'action_failed') stat(t('failed'));

  const body = [];
  if (isCommand && target.includes('\n') && !finishedCommand) body.push(el('pre', { tabIndex: 0 }, target));
  if (result.diff && result.diff.lines.length) body.push(diffView(result.diff));
  if (result.output) body.push(el('pre', { tabIndex: 0 }, result.output));
  else if (state === 'action_failed') body.push(el('pre', { tabIndex: 0 }, data.error || event.detail));
  else if (state === 'policy_denied') body.push(el('p.note', { dir: 'auto' }, data.reason || event.detail));
  else if (tool === 'terminal_exec' && state === 'action') body.push(el('p.note', null, t('no_output')));
  if (!body.length) {
    line.onclick = (e) => e.preventDefault();
    line.tabIndex = -1;
  }
  return el('details.step' + (body.length ? '' : '.flat') + (state === 'now' ? '.now' : ''),
    finishedCommand && output ? { open: true } : null, line, ...body);
}

const OUTCOMES = ['action', 'action_failed', 'policy_denied', 'approval_denied'];
const EMPTY_ANSWER = /^\((confirmed|continue|no extra details)\)$/;

function turnItems(turn, live) {
  const items = [];
  const add = (key, make, sign) => items.push({ key, sign: sign || lang, make });
  const words = (kind, text) => () => el(kind, { dir: 'auto' }, text);
  add('said', words('div.said', turn.prompt));
  const events = turn.timeline || [];
  const settled = new Set(events.filter((e) => OUTCOMES.includes(e.kind)).map((e) => e.cycle));
  let open = false;
  let tool = '';
  events.forEach((event) => {
    const data = event.data || {};
    switch (event.kind) {
      case 'decision': {
        const purpose = (data.purpose || '').trim();
        if (data.tool !== 'finish' && purpose) add(event.id, words('p.told', purpose));
        if (live && data.has_action && !SILENT_TOOLS.includes(data.tool) && !settled.has(event.cycle)) {
          open = true;
          add(event.id + '-now', () => stepView(event, 'now'));
        }
        break;
      }
      case 'action': case 'action_failed': case 'policy_denied': case 'approval_denied':
        tool = data.tool;
        add(event.id, () => stepView(event, event.kind));
        break;
      case 'artifact':
        if (!['write_file', 'edit_file'].includes(tool)) {
          const href = '/api/files?path=' + encodeURIComponent(data.path) + '&session=' + encodeURIComponent(S.id);
          add(event.id, () => el('p.note', null, el('a', { href, target: '_blank', rel: 'noopener' }, data.name)));
        }
        break;
      case 'ask_user': case 'clarification': case 'recovery_ask_user': case 'recovery_pause':
        add(event.id, words('p.told', event.detail));
        break;
      case 'user_reply': case 'clarification_answered': case 'intervention':
        if (event.detail && !EMPTY_ANSWER.test(event.detail)) add(event.id, words('div.said', event.detail));
        break;
      case 'handoff': case 'brain_handoff': case 'brain_error': case 'observation_failed': case 'tab_open_failed':
        add(event.id, words('p.note.warn', event.detail));
        break;
      default:
    }
  });
  if (live) {
    if (!open && agentBusy()) {
      const text = live.phase === 'starting' ? t('busy_starting') : t('busy_think', { model: turn.model });
      add('busy', () => el('div.busy', null, el('span.spin'), text, el('span', null, '· ' + t('esc'))), text);
    }
    return items;
  }
  if (turn.answer) add('answer', () => markdown(turn.answer), String(turn.answer.length));
  if (turn.status === 'failed') add('error', words('div.problem', turn.error || t('failed')));
  if (turn.status === 'stopped') add('stopped', words('p.note', t('stopped')));
  add('meta', () => metaLine(turn));
  return items;
}

function metaLine(turn) {
  const seconds = turn.finished_at ? Math.max(0, (new Date(turn.finished_at) - new Date(turn.started_at)) / 1000) : 0;
  const time = seconds >= 60 ? Math.floor(seconds / 60) + ' min ' + Math.round(seconds % 60) + ' s' : seconds.toFixed(1) + ' s';
  const claimed = (turn.completion && turn.completion.claimed_only) || [];
  return el('div.meta', null, el('span', { dir: 'ltr' }, turn.model + ' · ' + time),
    turn.status === 'completed' && claimed.length > 0
      && el('div.warn', { dir: 'auto' }, t('unconfirmed', { what: claimed.join('; ') })));
}

const atEnd = () => { const s = $('scroll'); return s.scrollHeight - s.scrollTop - s.clientHeight < 90; };
const toEnd = () => { const s = $('scroll'); s.scrollTop = s.scrollHeight; $('downBtn').hidden = true; };

function drawTalk() {
  const follow = atEnd();
  const turns = (S.session && S.session.turns) || [];
  $('empty').hidden = !!S.id;
  $('emptyHint').textContent = model() && model().kind === 'local' ? t('hint_embedded') : model() ? t('hint_ready', { folder: nameOf(S.folder) }) : t('hint_model');
  const old = new Map(Array.from($('talk').children).map((n) => [n.dataset.id, n]));
  turns.forEach((turn, i) => {
    let box = old.get(turn.id);
    if (!box) {
      box = el('div.turn');
      box.dataset.id = turn.id;
      $('talk').append(box);
    }
    old.delete(turn.id);
    reconcile(box, turnItems(turn, i === turns.length - 1 ? S.live : null));
  });
  old.forEach((n) => n.remove());
  if (follow) toEnd();
  else $('downBtn').hidden = atEnd();
}

// ---------------------------------------------------------------------------
// Markdown: enough for what chats write. Builds nodes, never HTML text.
// ---------------------------------------------------------------------------

function inline(text) {
  const parts = [];
  const rule = /(`+)([\s\S]+?)\1|\*\*([\s\S]+?)\*\*|(^|[^\w*])\*([^*\s][^*]*?)\*(?![\w*])|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)|(https?:\/\/[^\s<>()"']*[^\s<>()"'.,;:!?])/g;
  let from = 0;
  for (const m of text.matchAll(rule)) {
    if (m.index > from) parts.push(text.slice(from, m.index));
    if (m[2] !== undefined) parts.push(el('code', null, m[2].trim()));
    else if (m[3] !== undefined) parts.push(el('strong', null, ...inline(m[3])));
    else if (m[5] !== undefined) parts.push(m[4], el('em', null, ...inline(m[5])));
    else parts.push(el('a', { href: m[7] || m[8], target: '_blank', rel: 'noopener noreferrer' }, m[6] || m[8]));
    from = m.index + m[0].length;
  }
  if (from < text.length) parts.push(text.slice(from));
  return parts;
}

const LIST_LINE = /^(\s*)([-*+•]|\d+[.)])\s+(.*)$/;
const RULE_LINE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const TABLE_LINE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function markdown(source) {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const box = el('div.answer', { dir: 'auto' });
  const cells = (row) => row.trim().replace(/\\\|/g, '\0').replace(/^\||\|$/g, '').split('|').map((c) => c.trim().replace(/\0/g, '|'));
  const isTable = (at) => lines[at].includes('|') && (lines[at + 1] || '').includes('-') && TABLE_LINE.test(lines[at + 1] || '');
  const starts = (at) => /^\s*(```|~~~|>)|^#{1,6}\s/.test(lines[at]) || LIST_LINE.test(lines[at]) || RULE_LINE.test(lines[at]) || isTable(at);
  let i = 0;

  function list(indent) {
    const marker = LIST_LINE.exec(lines[i])[2];
    const numbered = /\d/.test(marker);
    const node = el(numbered ? 'ol' : 'ul', { dir: 'auto' });
    if (numbered) node.start = parseInt(marker, 10);
    let item = null;
    while (i < lines.length) {
      const m = LIST_LINE.exec(lines[i]);
      if (m && item && m[1].length > indent + 1) item.append(list(m[1].length));
      else if (m && m[1].length >= indent - 1 && /\d/.test(m[2]) === numbered) {
        item = el('li', null, ...inline(m[3]));
        node.append(item);
        i += 1;
      } else if (!m && item && /^\s+\S/.test(lines[i])) {
        item.append(' ', ...inline(lines[i].trim()));
        i += 1;
      } else break;
    }
    return node;
  }

  while (i < lines.length) {
    const line = lines[i];
    const fence = /^\s*(```+|~~~+)/.exec(line);
    const heading = /^(#{1,6})\s+(.*?)\s*#*$/.exec(line);
    if (!line.trim()) i += 1;
    else if (fence) {
      const body = [];
      for (i += 1; i < lines.length && !lines[i].trim().startsWith(fence[1]); i += 1) body.push(lines[i]);
      i += 1;
      box.append(el('pre', { tabIndex: 0 }, el('code', null, body.join('\n'))));
    } else if (heading) {
      box.append(el('h' + Math.min(heading[1].length, 4), { dir: 'auto' }, ...inline(heading[2])));
      i += 1;
    } else if (RULE_LINE.test(line)) {
      box.append(el('hr'));
      i += 1;
    } else if (/^\s*>/.test(line)) {
      const body = [];
      for (; i < lines.length && /^\s*>/.test(lines[i]); i += 1) body.push(lines[i].replace(/^\s*>\s?/, ''));
      box.append(el('blockquote', { dir: 'auto' }, ...inline(body.join('\n'))));
    } else if (LIST_LINE.test(line)) {
      box.append(list(LIST_LINE.exec(line)[1].length));
    } else if (isTable(i)) {
      const row = (kind, text) => el('tr', null, ...cells(text).map((c) => el(kind, { dir: 'auto' }, ...inline(c))));
      const table = el('table', null, row('th', line));
      for (i += 2; i < lines.length && lines[i].includes('|'); i += 1) table.append(row('td', lines[i]));
      box.append(table);
    } else {
      const text = el('p', { dir: 'auto' }, ...inline(line));
      for (i += 1; i < lines.length && lines[i].trim() && !starts(i); i += 1) text.append(el('br'), ...inline(lines[i]));
      box.append(text);
    }
  }
  return box;
}

// ---------------------------------------------------------------------------
// Decisions the user has to make
// ---------------------------------------------------------------------------

function drawAsk() {
  const box = $('ask');
  const live = S.live || {};
  const { pending_approval: approval, pending_prompt: prompt, nonce, sign_in: signIn, computer_request: computer } = live;
  const key = (approval || signIn || computer || prompt || { id: '' }).id + lang;
  if (box.dataset.key === key) return;
  box.dataset.key = key;
  const cards = approval ? [approvalCard(approval, nonce)]
    : signIn ? [signInCard(signIn)]
    : computer ? [computerCard(computer)]
    : prompt ? [promptCard(prompt, nonce)] : [];
  box.replaceChildren(...cards);
  // A human check needs eyes on the page: open it right away.
  if (prompt && prompt.reason.startsWith('brain:challenge')) {
    const chat = modelChat();
    if (chat) openPanel('browser', { chat: chat.id });
  }
  if (prompt && prompt.reason.startsWith('blocker:') && prompt.reason.includes('aptcha') && agentTab()) {
    openPanel('browser', { tab: agentTab() });
  }
}

function approvalCard(approval, nonce) {
  const action = approval.action;
  const command = COMMANDS.includes(action.tool);
  const why = el('input', { type: 'text', placeholder: t('deny_why'), dir: 'auto' });
  const reply = (approved) => attempt(() => api('/api/approvals', { id: approval.id, approved, note: approved ? '' : why.value, nonce }));
  why.onkeydown = (e) => { if (e.key === 'Enter') reply(false); };
  const target = command ? '' : targetOf(action.tool, action);
  const card = el('div.card', { role: 'alertdialog', 'aria-label': t('allow_title') },
    el('h3', null, t(action.tool) + ' ', target && el('bdi.mono', null, target)));
  if (approval.purpose) card.append(el('p', { dir: 'auto' }, approval.purpose));
  if (command) card.append(el('pre', { tabIndex: 0 }, action.command));
  if (action.tool === 'terminal_write') card.append(el('pre', { tabIndex: 0 }, action.text));
  if (action.tool === 'write_file') card.append(el('pre', { tabIndex: 0 }, action.content));
  if (action.tool === 'edit_file') {
    const rows = (kind, text) => text.split('\n').map((line) => ({ kind, text: line }));
    card.append(diffView({ lines: rows('-', action.old_text).concat(rows('+', action.new_text)) }));
  }
  card.append(el('p.note', { dir: 'auto' }, approval.reason),
    el('div.row', null, button(t('allow'), () => reply(true), true), button(t('deny'), () => reply(false)), why));
  return card;
}

function promptCard(prompt, nonce) {
  const brain = prompt.reason.startsWith('brain:');
  const go = () => attempt(() => api('/api/prompts', { id: prompt.id, answer: '', nonce }));
  const row = el('div.row');
  if (brain) {
    row.append(button(t('open_browser'), showModelChat, true),
      button(t(prompt.reason.endsWith('_optional') ? 'continue_guest' : 'done'), go));
  } else {
    if (agentTab()) row.append(button(t('open_browser'), () => openPanel('browser', { tab: agentTab() })));
    row.append(button(t('done'), go, true));
  }
  // The question itself is already the last thing in the conversation.
  return el('div.card', null, el('h3', null, t(brain ? 'chat_needs_you' : 'waiting_title')), row);
}

/** The sign-in card: a saved login, typing it once, a new account, by
 * hand, or skip. The password goes to the server only; the AI chat that
 * steers the task never sees it. */
function signInCard(req) {
  const up = req.kind === 'sign_up';
  const title = t(up ? 'signin_title_up' : 'signin_title', { site: req.site });
  const card = el('div.card', { role: 'alertdialog', 'aria-label': title }, el('h3', null, title));
  if (req.why) card.append(el('p', { dir: 'auto' }, req.why));
  card.append(el('p.note', null, t('signin_why')));
  const bodies = [];
  const radioRow = (label, body, checked) => {
    const input = el('input', { type: 'radio', name: 'signin-choice', checked: checked || undefined });
    if (body) {
      bodies.push(body);
      if (!checked) body.hidden = true;
      input.onchange = () => bodies.forEach((b) => { b.hidden = b !== body; });
    }
    return [input, el('div.choice', null, el('label', null, input, ' ' + label), body)];
  };
  (req.providers || []).forEach((provider) => {
    card.append(el('div.row', null, button(t('provider_with', { provider }), () =>
      attempt(() => api('/api/signins/answer', { request_id: req.id, choice: 'provider', login_id: provider })))));
  });
  if (req.can_use_saved) {
    req.saved.forEach((saved, i) => {
      const body = el('div.choice-body', { 'data-login': saved.id },
        el('span.muted', { dir: 'ltr' }, saved.who + (saved.made_up ? ' · ' + t('saved_made_up') : '')));
      const [input, row] = radioRow(t('signin_saved') + (req.saved.length > 1 ? ': ' + (saved.label || saved.who) : ''),
        body, req.default_choice === 'use_saved' && i === 0);
      input.value = 'use_saved';
      card.append(row);
    });
  }
  let userInput; let passInput; let rememberInput;
  if (req.can_type) {
    userInput = el('input', { type: 'text', dir: 'ltr', autocomplete: 'off', placeholder: t('username') });
    passInput = el('input', { type: 'password', dir: 'ltr', autocomplete: 'new-password', placeholder: t('password') });
    rememberInput = el('input', { type: 'checkbox', checked: true });
    const body = el('div.choice-body', null, userInput, passInput,
      el('label.check', null, rememberInput, ' ' + t('remember_login')));
    const [input, row] = radioRow(t('signin_type'), body, req.default_choice === 'provided');
    input.value = 'provided';
    card.append(row);
  }
  let emailInput;
  if (req.can_sign_up) {
    emailInput = el('input', { type: 'email', dir: 'ltr', autocomplete: 'off', placeholder: t('email') });
    const body = el('div.choice-body', null, el('p.note', null, t('signin_made_up')), emailInput,
      el('p.note', null, t('signin_new_login_note')));
    const [input, row] = radioRow(t('signin_new'), body, req.default_choice === 'new_account');
    input.value = 'new_account';
    card.append(row);
  }
  card.append(el('p.note', null, t('signin_safe')));
  const answer = (extra) => attempt(() => api('/api/signins/answer', { request_id: req.id, ...extra }));
  const row = el('div.row');
  if (req.can_use_saved || req.can_type || req.can_sign_up) {
    row.append(button(t(up ? 'signin_go_up' : 'signin_go'), () => {
      const picked = card.querySelector('input[name="signin-choice"]:checked');
      const value = picked ? picked.value : req.default_choice;
      if (value === 'use_saved') {
        const body = picked.closest('.choice').querySelector('.choice-body');
        answer({ choice: 'use_saved', login_id: body ? body.dataset.login : '' });
      } else if (value === 'new_account') {
        answer({ choice: 'new_account', email: emailInput.value.trim() });
      } else {
        answer({ choice: 'provided', username: userInput.value.trim(), password: passInput.value, remember: rememberInput.checked });
      }
    }, true));
  }
  row.append(button(t('signin_hand_open'), () => {
    S.hand = { origin: req.origin, tab_id: req.tab_id };
    openPanel('browser', { tab: req.tab_id });
    answer({ choice: 'by_hand' });
    drawBrowser();
  }));
  row.append(button(t('signin_skip'), () => answer({ choice: 'skip' })));
  card.append(row);
  return card;
}

/** "May Teachflow use this computer?" — once, or until the user says no. */
function computerCard(req) {
  const card = el('div.card', { role: 'alertdialog', 'aria-label': t('computer_title') },
    el('h3', null, t('computer_title')));
  if (req.why) card.append(el('p', { dir: 'auto' }, req.why));
  const fact = (label, value) => el('div.fact', null, el('span.muted', null, label), el('span', { dir: 'auto' }, value));
  const facts = el('div.facts');
  if (req.workspace) facts.append(fact(t('computer_workspace'), req.workspace));
  if (req.home) facts.append(fact(t('computer_home'), req.home));
  const sup = req.screen || {};
  facts.append(fact(t('computer_screen'),
    sup.available ? t('screen_ready') : t('screen_missing', { what: (sup.missing || []).join(', ') || sup.reason || '' })));
  card.append(facts, el('p.note', null, t('computer_scope_note')));
  const answer = (a) => attempt(() => api('/api/computer/answer', { request_id: req.id, answer: a }));
  card.append(el('div.row', null,
    button(t('computer_allow'), () => answer('allow'), true),
    button(t('computer_once'), () => answer('once')),
    button(t('computer_deny'), () => answer('deny'))));
  return card;
}

// ---------------------------------------------------------------------------
// Message box
// ---------------------------------------------------------------------------

function grow() {
  const box = $('goalInput');
  // An empty box has no text to take the direction from.
  box.dir = box.value ? 'auto' : document.documentElement.dir;
  box.style.height = 'auto';
  box.style.height = box.scrollHeight + 'px';
  drawSend();
}

function drawSend() {
  const empty = !$('goalInput').value.trim();
  const stops = working() && empty;
  const label = t(stops ? 'stop' : 'send');
  $('startBtn').classList.toggle('stop', stops);
  $('startBtn').disabled = empty && !stops;
  $('startBtn').setAttribute('aria-label', label);
  $('startBtn').title = label;
}

function mode() {
  if (S.settings.approval_mode === 'review') return 'ask';
  return S.settings.auto_approve_terminal ? 'full' : 'auto';
}

function modelState() {
  if (!model()) return '';
  if (model().kind !== 'chat') return 'ready';
  const chat = modelChat();
  if (chat) return chat.status;
  return S.browser.busy ? 'opening' : S.browser.error ? 'closed' : '';
}

function drawDock() {
  const prompt = (S.live || {}).pending_prompt;
  const question = prompt && !prompt.reason.startsWith('brain:');
  const folder = S.session ? S.session.workspace : S.folder;
  $('goalInput').placeholder = t(question ? 'answer_here' : working() ? 'steer' : 'ask_anything');
  $('modeBtn').firstElementChild.textContent = t('mode_' + mode());
  $('modelBtn').children[0].className = 'dot ' + modelState();
  $('modelBtn').children[1].textContent = model() ? model().name : t('choose_model');
  $('modelBtn').title = modelChat() ? t('st_' + modelState()) : S.browser.error || '';
  $('scopeBtn').children[1].textContent = t('scope_' + (S.settings.work_scope === 'computer' ? 'computer' : 'project'));
  $('attachBtn').firstElementChild.textContent = t('attach_btn');
  $('planBtn').firstElementChild.textContent = t('plan_button');
  $('folderBtn').firstElementChild.textContent = nameOf(folder);
  $('folderBtn').title = folder || '';
  $('folderBtn').disabled = !!S.id;
  drawSend();
}

async function send() {
  const box = $('goalInput');
  const text = box.value.trim();
  if (!text) {
    if (working()) stop();
    return;
  }
  if (!model()) {
    openPanel('browser', null);
    return;
  }
  box.value = '';
  grow();
  try {
    const sent = await api('/api/messages', { text, session_id: S.id, folder: S.id ? undefined : S.folder, attachment: attachedFile ? attachedFile.path : undefined });
    attachedFile = null;
    renderAttachChip();
    if (sent.session_id !== S.id) {
      S.drafts.new = '';
      S.id = sent.session_id;
      history.replaceState(null, '', '#' + S.id);
    }
    await Promise.all([loadSession(S.id), loadState()]);
    drawAll();
    toEnd();
  } catch (problem) {
    if (!box.value) box.value = text;
    grow();
    if (problem.code === 'choose_model') openPanel('browser', null);
    else toast(problem.message, true);
  }
}

const stop = () => attempt(() => api('/api/control/stop', {}));
const control = (action) => attempt(() => api('/api/control/' + action, {}));

function openMenu(anchor, entries) {
  const menu = $('menu');
  menu.replaceChildren(...entries.map((entry) => el('button' + (entry.on ? '.on' : ''), {
    type: 'button', onclick: () => { menu.hidden = true; entry.pick(); },
  }, entry.name, el('small', null, entry.about))));
  menu.hidden = false;
  const at = anchor.getBoundingClientRect();
  const size = menu.getBoundingClientRect();
  const above = at.top > size.height + 12;
  menu.style.top = (above ? at.top - size.height - 6 : at.bottom + 6) + 'px';
  menu.style.left = Math.max(8, Math.min(at.left, innerWidth - size.width - 8)) + 'px';
  menu.querySelector('button').focus();
}

function modeMenu() {
  const set = (approval_mode, auto_approve_terminal) => () => attempt(async () => {
    S.settings = await api('/api/permissions', { approval_mode, auto_approve_terminal });
    drawDock();
  });
  openMenu($('modeBtn'), [
    { name: t('mode_auto'), about: t('mode_auto_d'), on: mode() === 'auto', pick: set('automatic', false) },
    { name: t('mode_ask'), about: t('mode_ask_d'), on: mode() === 'ask', pick: set('review', false) },
    { name: t('mode_full'), about: t('mode_full_d') + (S.sandboxed ? '' : ' ' + t('mode_full_open')), on: mode() === 'full', pick: set('automatic', true) },
  ]);
}

// ---------------------------------------------------------------------------
// Panel: changes and plan
// ---------------------------------------------------------------------------

function scopeMenu() {
  const set = (work_scope) => () => attempt(async () => {
    S.settings = await api('/api/permissions', { work_scope });
    toast(t('scope_changed', { what: t('scope_' + work_scope) }));
    drawDock();
  });
  const cur = S.settings.work_scope === 'computer' ? 'computer' : 'project';
  openMenu($('scopeBtn'), [
    { name: t('scope_project'), about: t('scope_project_d'), on: cur === 'project', pick: set('project') },
    { name: t('scope_computer'), about: t('scope_computer_d'), on: cur === 'computer', pick: set('computer') },
  ]);
}

function openPanel(tab, page) {
  S.panel = tab;
  if (tab === 'browser' && page !== undefined) S.page = page;
  drawPanel();
}

function closePanel() {
  S.panel = null;
  S.signingIn = null;
  drawPanel();
}

function drawPanel() {
  document.body.classList.toggle('with-panel', !!S.panel);
  $('panel').hidden = !S.panel;
  document.querySelectorAll('[data-panel]').forEach((b) => b.classList.toggle('on', b.dataset.panel === S.panel));
  $('browserPane').hidden = S.panel !== 'browser';
  $('changesPane').hidden = S.panel !== 'changes';
  $('planPane').hidden = S.panel !== 'plan';
  if (S.panel === 'plan') drawPlan();
  drawBrowser();
}

function drawPlan() {
  const turn = S.session && S.session.turns[S.session.turns.length - 1];
  const steps = (S.live && S.live.plan) || (turn && turn.plan) || [];
  $('planPane').replaceChildren(steps.length
    ? el('ol', null, ...steps.map((s) => el('li.' + s.status, { dir: 'auto' }, s.title)))
    : el('p.void', null, t('no_plan')));
}

const showCount = (n) => document.querySelectorAll('.count').forEach((b) => { b.textContent = n || ''; });

async function loadChanges() {
  const id = S.id;
  let changes = [];
  if (id) {
    try {
      changes = (await api('/api/sessions/' + encodeURIComponent(id) + '/changes')).changes;
    } catch (problem) { /* the session was deleted meanwhile */ }
  }
  if (S.id !== id) return;
  showCount(changes.length);
  const pane = $('changesPane');
  if (!changes.length) {
    pane.replaceChildren(el('p.void', null, t('no_changes')));
    return;
  }
  pane.querySelectorAll('.void').forEach((n) => n.remove());
  reconcile(pane, changes.map((change) => ({
    key: change.path,
    sign: lang + JSON.stringify(change),
    make: () => el('details.file', { open: changes.length < 4 },
      el('summary', null, el('span.path', { title: change.path }, change.path), el('span.kind', null, t(change.status)),
        ...(change.diff ? counts(change.diff) : [])),
      change.diff ? diffView(change.diff) : el('p.void', null, t('no_diff'))),
  })));
}

// ---------------------------------------------------------------------------
// Panel: the mini browser
// ---------------------------------------------------------------------------

const viewedChat = () => (S.page && S.page.chat ? S.browser.chats.find((c) => c.id === S.page.chat) : null);
const agentTab = () => (S.live && S.live.active_tab) || null;

/** The model button: straight to the chat, or to the start page. */
function showModelChat() {
  const chat = modelChat();
  if (chat && chat.status !== 'closed') openPanel('browser', { chat: chat.id });
  else if (model() && model().kind === 'chat') pickChat(model().url);
  else openPanel('browser', null);
}

async function pickChat(url) {
  S.wanted = 'any';
  openPanel('browser', null);
  try {
    S.settings = await api('/api/model', { kind: 'chat', url });
    S.wanted = originOf(S.settings.model.url);
    if (S.running) toast(t('provider_now', { name: S.settings.model.name }));
    S.signingIn = S.wanted;
    followWanted();
  } catch (problem) {
    S.wanted = null;
    toast(problem.message, true);
  }
  drawDock();
  drawTalk();
  drawBrowser();
}

/** Show the chat that was picked as soon as its window exists. */
function followWanted() {
  const chat = S.browser.chats.find((c) => originOf(c.url) === S.wanted && c.status !== 'closed');
  if (chat) {
    S.wanted = null;
    S.page = { chat: chat.id };
  } else if (S.browser.error && !S.browser.busy) {
    S.wanted = null;
  }
}

/** The user signed in: the browser goes to the background. */
function noticeSignIn() {
  const chat = S.browser.chats.find((c) => originOf(c.url) === S.signingIn);
  if (!chat || chat.status !== 'ready') return;
  S.signingIn = null;
  toast(t('connected', { name: chat.name }));
  if (S.panel === 'browser' && S.page && S.page.chat === chat.id) {
    closePanel();
    $('goalInput').focus();
  }
}

function onBrowser(view) {
  S.browser = view;
  if (S.wanted) followWanted();
  if (S.page && S.page.chat && !viewedChat()) S.page = null;
  noticeSignIn();
  drawDock();
  if (S.panel === 'browser') drawBrowser();
}

function drawPages() {
  const tab = (name, on, dot, open, shut) => el('div.page-tab' + (on ? '.on' : ''), null,
    el('button', { type: 'button', onclick: open }, dot && el('b.dot.' + dot), el('span', null, name)),
    shut && iconButton(CROSS, t('close'), shut));
  const pages = S.browser.chats.map((c) => tab(c.name, !!S.page && S.page.chat === c.id, c.status,
    () => openPanel('browser', { chat: c.id }),
    !S.running && (() => attempt(() => api('/api/browser/chats/' + c.id, undefined, 'DELETE')))));
  if (agentTab()) pages.push(tab(t('agent_page'), !!S.page && !!S.page.tab, null, () => openPanel('browser', { tab: agentTab() })));
  if ((S.live && S.live.screen) || S.settings.work_scope === 'computer') {
    pages.push(tab(t('screen_page'), !!S.page && !!S.page.screen, null, () => openPanel('browser', { screen: true })));
  }
  pages.push(tab('+', !S.page, null, () => { S.wanted = null; openPanel('browser', null); }));
  $('pages').replaceChildren(...pages);
}

function drawNotice() {
  if (!S.live) S.hand = null;
  const chat = viewedChat();
  const box = $('notice');
  const parts = [];
  const notice = S.live && S.live.notice;
  if (notice && notice.kind) {
    if (notice.kind === 'problem') {
      parts.push(el('span', null, t('notice_problem') + (notice.text ? ' — ' + t('notice_problem_says', { what: notice.text }) : '')));
    } else if (notice.kind === 'empty') {
      parts.push(el('span', null, t('notice_empty')));
    } else if (notice.kind === 'loading') {
      parts.push(el('span', null, t('notice_loading')));
    } else if (notice.kind === 'program') {
      parts.push(el('span', null, t(notice.on_screen ? 'notice_program_screen' : 'notice_program_plain', { what: notice.text })));
    }
    parts.push(button(t('close'), () => attempt(() => api('/api/notice/clear', {})), true));
  } else if (S.hand && S.live) {
    parts.push(el('span', null, t('signin_hand_wait')));
  }
  if (S.page) {
    if (S.info && S.info.popup) parts.push(el('span', null, t('n_popup')), button(t('close_window'), () => go('close_popup')));
    else if (S.page.tab && S.live && S.live.phase === 'user_control') parts.push(el('span', null, t('ph_user_control')), button(t('give_back'), () => control('return')));
    else if (agentBusy()) {
      parts.push(el('span', null, t('n_working')));
      if (S.page.tab) parts.push(button(t('take_over'), () => control('take')));
    } else if (chat && ['sign_in', 'guest', 'challenge'].includes(chat.status)) {
      parts.push(el('b.dot.' + chat.status), el('span', null, t('n_' + chat.status) + (S.browser.windowless && !usable(chat.status) ? ' ' + t('n_windowless') : '')));
    } else if (S.browser.separate_window) parts.push(el('span', null, t('in_window')));
  }
  box.hidden = !parts.length;
  box.replaceChildren(...parts);
}

function drawStart() {
  const state = (url) => {
    const chat = S.browser.chats.find((c) => originOf(c.url) === originOf(url));
    if (!chat) return '';
    return chat === modelChat() && usable(chat.status) ? t('st_in_use') : t('st_' + chat.status);
  };
  const others = S.browser.chats.filter((c) => !S.sites.some((s) => originOf(s.url) === originOf(c.url)));
  const localModel = () => attempt(async () => {
    S.settings = await api('/api/model', { kind: 'local' });
    drawAll();
  });
  const linkOllama = () => attempt(async () => {
    S.settings = await api('/api/model/connect', { base_url: 'http://127.0.0.1:11434/v1', model: 'qwen2.5:3b-instruct' });
    drawAll();
  });
  $('startPage').replaceChildren(
    el('h2', null, t('start_title')), el('p.muted', null, t('start_text')),
    el('div.sites', null, ...S.sites.concat(others).map((site) => el('button.site', { type: 'button', onclick: () => pickChat(site.url) },
      el('span', null, site.name), el('small', null, new URL(site.url).host), el('span.state', null, state(site.url))))),
    el('div.custom-provider', null,
      el('input', { type: 'text', id: 'customSite', placeholder: t('custom_site_ph'), dir: 'ltr' }),
      el('button.link', { type: 'button', onclick: () => { const v = $('customSite').value.trim(); if (v) pickChat(v); } }, t('custom_site_add'))),
    el('p.muted', null, t('custom_site_hint')),
    ...(S.settings.local_status ? [el('p.muted', null, S.settings.local_status)] : []),
    ...(S.browser.error ? [el('div.problem', { dir: 'auto' }, S.browser.error)] : []),
    el('div.links', null,
      el('button.link', { type: 'button', onclick: localModel }, t('use_local')),
      el('button.link', { type: 'button', onclick: linkOllama }, t('link_ollama')),
      el('button.link', { type: 'button', onclick: settingsDialog }, t('use_key'))));
}

function drawBrowser() {
  const shown = S.panel === 'browser';
  if (shown) {
    if (S.page && S.page.tab && agentTab() && S.page.tab !== agentTab()) S.page = { tab: agentTab() };
    const starting = !S.page && !!S.wanted;
    drawPages();
    drawNotice();
    $('startPage').hidden = !!S.page || starting;
    $('stage').className = S.page ? (S.page.tab ? 'dim' : '') : 'start';
    if (!S.page && !starting) drawStart();
    $('loading').hidden = !starting && (!S.page || (!S.page.screen && !$('picture').hidden));
    $('screenPage').hidden = !(S.page && S.page.screen);
    if (S.page && S.page.screen) buildScreenPage();
    $('signedInBtn').hidden = !S.hand;
    $('windowBtn').hidden = !!(S.page && S.page.screen);
    $('loading').lastElementChild.textContent = t('busy_starting');
    $('address').placeholder = t(S.page ? 'address' : 'other_chat');
    if (!S.page && document.activeElement !== $('address')) $('address').value = '';
    $('backBtn').disabled = $('reloadBtn').disabled = !S.page || !!S.page.screen;
    const label = t(S.browser.separate_window ? 'separate_off' : 'separate_on');
    $('windowBtn').title = label;
    $('windowBtn').setAttribute('aria-label', label);
  }
  watchPage(shown ? S.page : null);
}

/* Pictures of the page. One loop runs per shown page. */
let watching = null;

function stageSize() {
  const box = $('stage').getBoundingClientRect();
  return { width: Math.round(box.width), height: Math.round(box.height) };
}

function watchPage(page) {
  const key = page ? JSON.stringify(page) : '';
  if ((watching ? watching.key : '') === key) return;
  if (watching) watching.on = false;
  const image = $('picture');
  if (image.src) URL.revokeObjectURL(image.src);
  image.removeAttribute('src');
  image.hidden = true;
  $('choices').hidden = true;
  S.info = null;
  if (!page) {
    watching = null;
    api('/api/browser/hide', {}).catch(() => {});
    return;
  }
  $('loading').hidden = false;
  watching = { key, page, on: true, last: 0 };
  if (page.screen) {
    buildScreenPage();
    screenLoop(watching);
  } else {
    pictureLoop(watching);
    infoLoop(watching);
  }
}

function buildScreenPage() {
  const box = $('screenPage');
  if (box.children.length) return;
  const img = el('img', { id: 'screenImg', alt: '', draggable: false, hidden: true });
  const note = el('p.void', { id: 'screenNote' }, t('screen_nothing'));
  img.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    $('keys').focus();
    const r = img.getBoundingClientRect();
    if (r.width && r.height) {
      api('/api/screen/input', { action: 'click', x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height }).catch(() => {});
    }
  });
  box.replaceChildren(img, note);
}

/* Pictures of Teachflow's own screen, while its page is shown. */
async function screenLoop(run) {
  const img = $('screenImg');
  const note = $('screenNote');
  let shown = false;
  while (run.on) {
    try {
      const response = await fetch('/api/screen/picture');
      if (!run.on) return;
      if (!response.ok) throw new Error('no screen');
      const url = URL.createObjectURL(await response.blob());
      const before = img.src;
      img.src = url;
      await img.decode().catch(() => {});
      if (before) URL.revokeObjectURL(before);
      if (!run.on) return;
      img.hidden = false;
      note.hidden = true;
      shown = true;
    } catch (problem) {
      img.hidden = true;
      note.textContent = t(shown ? 'no_screen_here' : 'screen_nothing');
      note.hidden = false;
    }
    await pause(shown ? 1500 : 3000);
  }
}

async function pictureLoop(run) {
  let connected = false;
  const image = $('picture');
  while (run.on) {
    try {
      if (!connected) {
        await api('/api/browser/view', { ...run.page, ...stageSize() });
        connected = true;
      }
      const response = await fetch('/api/browser/picture?after=' + run.last);
      if (response.status === 204) continue;
      if (!response.ok) throw new Error('no picture');
      const number = Number(response.headers.get('x-picture'));
      if (number && number <= run.last) continue;
      const url = URL.createObjectURL(await response.blob());
      const probe = new Image();
      probe.src = url;
      await probe.decode().catch(() => {});
      if (!run.on) {
        URL.revokeObjectURL(url);
        return;
      }
      run.last = number;
      const before = image.src;
      image.src = url;
      if (before && before.startsWith('blob:')) URL.revokeObjectURL(before);
      if (!run.on) return;
      image.hidden = false;
      $('loading').hidden = true;
    } catch (problem) {
      connected = false;
      await pause(700);
    }
  }
}

async function infoLoop(run) {
  while (run.on) {
    try {
      const info = await api('/api/browser/page');
      if (!run.on) return;
      const changed = JSON.stringify(info) !== JSON.stringify(S.info);
      S.info = info;
      if (changed) {
        if (document.activeElement !== $('address')) $('address').value = info.url;
        drawNotice();
      }
    } catch (problem) { /* the picture loop connects again */ }
    await pause(900);
  }
}

const go = (action, url) => attempt(() => api('/api/browser/go', { action, url }));

function openAddress(raw) {
  const text = raw.trim();
  if (!text) return;
  // On a page the address moves inside its site. Anywhere else it names a chat.
  const url = text.includes('://') ? text : 'https://' + text;
  const chat = viewedChat();
  if (S.page && (S.page.tab || (chat && originOf(url) === originOf(chat.url)))) go('open', url);
  else pickChat(text);
}

/* Mouse and keyboard, sent in order and one request at a time. */
let queue = [];
let sending = false;

function pass(event) {
  const last = queue[queue.length - 1];
  if (last && last.type === 'move' && event.type === 'move') queue[queue.length - 1] = event;
  else if (last && last.type === 'wheel' && event.type === 'wheel') {
    last.dx += event.dx;
    last.dy += event.dy;
  } else queue.push(event);
  flush();
}

async function flush() {
  if (sending) return;
  sending = true;
  while (queue.length) {
    const events = queue;
    queue = [];
    try {
      const answer = await api('/api/browser/input', { events });
      if (answer.list) showChoices(answer.list);
      if (answer.copied && navigator.clipboard) navigator.clipboard.writeText(answer.copied).then(() => toast(t('copied')), () => {});
    } catch (problem) {
      // Moving the mouse over a page that is in use is no reason to complain.
      if (problem.status === 409 && events.some((e) => e.type === 'down' || e.type === 'key')) toast(problem.message);
      queue = [];
    }
  }
  sending = false;
}

const modifiers = (e) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
const BUTTONS = ['left', 'middle', 'right'];

function spot(e) {
  const box = $('picture').getBoundingClientRect();
  return { x: (e.clientX - box.left) / box.width, y: (e.clientY - box.top) / box.height, modifiers: modifiers(e) };
}

/** The list of a select field, which is not part of the picture. */
function showChoices(list) {
  const box = $('choices');
  const picture = $('picture').getBoundingClientRect();
  box.replaceChildren(...list.options.map((option, index) => el('button' + (index === list.selected ? '.on' : ''), {
    type: 'button', disabled: option.disabled, dir: 'auto',
    onclick: () => {
      box.hidden = true;
      pass({ type: 'pick', index });
      $('keys').focus();
    },
  }, option.label || '\u00a0')));
  box.hidden = false;
  box.style.left = list.x * picture.width + 'px';
  box.style.minWidth = list.width * picture.width + 'px';
  box.style.top = Math.max(0, Math.min(list.y * picture.height, $('stage').clientHeight - box.offsetHeight)) + 'px';
  const on = box.querySelector('.on') || box.querySelector('button');
  if (on) on.focus();
}

function wireStage() {
  const stage = $('stage');
  const keys = $('keys');
  const live = () => !!S.page && !$('picture').hidden;
  const onPage = (e) => live() && (e.target === stage || e.target === $('picture'));
  const press = { count: 1, time: 0 };

  stage.addEventListener('pointermove', (e) => { if (onPage(e)) pass({ type: 'move', buttons: e.buttons, ...spot(e) }); });
  stage.addEventListener('pointerdown', (e) => {
    if (!onPage(e)) return;
    e.preventDefault();
    $('choices').hidden = true;
    keys.focus();
    stage.setPointerCapture(e.pointerId);
    press.count = performance.now() - press.time < 420 ? press.count + 1 : 1;
    press.time = performance.now();
    pass({ type: 'down', button: BUTTONS[e.button] || 'left', clicks: press.count, ...spot(e) });
  });
  stage.addEventListener('pointerup', (e) => {
    if (onPage(e)) pass({ type: 'up', button: BUTTONS[e.button] || 'left', clicks: press.count, ...spot(e) });
  });
  stage.addEventListener('contextmenu', (e) => { if (onPage(e)) e.preventDefault(); });
  stage.addEventListener('wheel', (e) => {
    if (!onPage(e)) return;
    e.preventDefault();
    const scale = e.deltaMode === 1 ? 32 : 1;
    pass({ type: 'wheel', dx: e.deltaX * scale, dy: e.deltaY * scale, ...spot(e) });
  }, { passive: false });

  const key = (e, down) => {
    // AltGr types characters like @ on many keyboards; it is no shortcut.
    const altGr = e.getModifierState('AltGraph');
    const shortcut = (e.ctrlKey || e.metaKey) && !altGr;
    const text = e.key === 'Enter' ? '\r' : e.key.length === 1 && !shortcut ? e.key : undefined;
    pass({ type: 'key', down, key: e.key, code: e.code, key_code: e.keyCode, text, modifiers: altGr ? 0 : modifiers(e) });
  };
  const composing = (e) => e.isComposing || ['Dead', 'Process', 'Unidentified'].includes(e.key);
  keys.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (composing(e)) return;
    if (S.page && S.page.screen) {
      e.preventDefault();
      const key = e.key === ' ' ? 'space' : e.key === 'Enter' ? 'Return' : e.key === 'Backspace' ? 'BackSpace' : e.key;
      if (key.length === 1 || ['Return', 'BackSpace', 'Tab', 'Escape', 'Delete', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown'].includes(key)) {
        api('/api/screen/input', { action: 'key', key }).catch(() => {});
      }
      return;
    }
    if (!live()) return;
    const shortcut = (e.ctrlKey || e.metaKey) && !e.shiftKey ? e.key.toLowerCase() : '';
    if (shortcut === 'v') return; // arrives as a paste
    if (shortcut === 'c' || shortcut === 'x') pass({ type: 'copy' });
    e.preventDefault();
    if (shortcut !== 'c') key(e, true);
  });
  keys.addEventListener('keyup', (e) => { if (live() && !composing(e)) key(e, false); });
  keys.addEventListener('paste', (e) => {
    e.preventDefault();
    const text = e.clipboardData.getData('text/plain');
    if (text && live()) pass({ type: 'text', text });
  });
  // Accents and other input methods write into the field first.
  const drain = () => {
    if (keys.value && live()) pass({ type: 'text', text: keys.value });
    keys.value = '';
  };
  keys.addEventListener('compositionend', () => setTimeout(drain));
  keys.addEventListener('input', (e) => { if (!e.isComposing) drain(); });

  let timer = 0;
  new ResizeObserver(() => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (watching && watching.page.chat) api('/api/browser/view', { ...watching.page, ...stageSize() }).catch(() => {});
    }, 350);
  }).observe(stage);
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

function folderDialog() {
  const dialog = $('folderDialog');
  const path = el('input', { type: 'text', dir: 'ltr', spellcheck: false, 'aria-label': t('open_folder') });
  const list = el('div.folders');
  const show = async (to) => {
    const found = await attempt(() => api('/api/folders?path=' + encodeURIComponent(to || '')));
    if (!found) return;
    path.value = found.path;
    const base = found.path.replace(/\/$/, '') + '/';
    list.replaceChildren(
      ...(found.parent ? [el('button.muted', { type: 'button', onclick: () => show(found.parent) }, '..  ' + t('up'))] : []),
      ...found.folders.map((name) => el('button', { type: 'button', onclick: () => show(base + name) }, name)));
    list.scrollTop = 0;
  };
  const choose = () => attempt(async () => {
    const opened = await api('/api/projects', { path: path.value });
    S.projects = opened.projects;
    S.folder = opened.path;
    dialog.close();
    await openSession(null);
  });
  path.style.width = '100%';
  path.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); show(path.value); } };
  dialog.replaceChildren(el('h2', null, t('open_folder')), path, list,
    el('div.row', null, button(t('cancel'), () => dialog.close()), button(t('open'), choose, true)));
  dialog.showModal();
  show(S.folder);
}

let attachedFile = null;
function chatAttach(saved, dataUrl) {
  attachedFile = { ...saved, dataUrl };
  renderAttachChip();
}
function renderAttachChip() {
  const chip = $('attachChip');
  chip.replaceChildren();
  chip.hidden = !attachedFile;
  if (!attachedFile) return;
  if (attachedFile.kind === 'image') chip.appendChild(el('img', { src: attachedFile.dataUrl, alt: '' }));
  chip.appendChild(el('span', null, attachedFile.name + ' (' + Math.round(attachedFile.size / 1024) + ' KB)'));
  chip.appendChild(button(t('plan_remove'), () => { attachedFile = null; renderAttachChip(); }));
}

function planDialog() {
  const dialog = $('planDialog');
  const goal = el('textarea', { rows: 2, dir: 'auto', spellcheck: false, placeholder: t('plan_goal_ph') });
  goal.style.width = '100%';
  const picker = el('input', { type: 'file', accept: 'image/*,.txt,.md,.csv,.json,.py,.pdf,.zip,.blend' });
  picker.hidden = true;
  let attached = null;
  const chip = el('span', null, '');
  const renderChip = () => {
    chip.replaceChildren();
    if (!attached) return;
    if (attached.kind === 'image' && attached.dataUrl) {
      const thumb = el('img', { src: attached.dataUrl, alt: '' });
      thumb.style.height = '36px';
      thumb.style.verticalAlign = 'middle';
      thumb.style.marginRight = '6px';
      chip.appendChild(thumb);
    }
    chip.appendChild(document.createTextNode(attached.name + ' (' + Math.round(attached.size / 1024) + ' KB) '));
    chip.appendChild(button(t('plan_remove'), () => { attached = null; picker.value = ''; renderChip(); status.textContent = ''; }));
  };
  const attachRow = el('div.row', null, button(t('plan_attach'), () => picker.click()), chip);
  attachRow.style.justifyContent = 'flex-start';
  attachRow.style.marginTop = '8px';
  const effortSel = el('select', null,
    el('option', { value: 'low' }, t('effort_low')),
    el('option', { value: 'medium' }, t('effort_medium')),
    el('option', { value: 'high' }, t('effort_high')),
    el('option', { value: 'xhigh' }, t('effort_xhigh')),
    el('option', { value: 'max' }, t('effort_max')));
  effortSel.value = 'medium';
  const effortRow = el('div.row', null, el('span', null, t('plan_effort')), effortSel);
  effortRow.style.justifyContent = 'flex-start';
  effortRow.style.marginTop = '8px';

  picker.onchange = async () => {
    const file = picker.files && picker.files[0];
    if (!file) return;
    status.textContent = t('plan_asking');
    const dataUrl = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result);
      reader.onerror = reject;
      reader.readAsDataURL(file);
    }).catch(() => null);
    const saved = dataUrl ? await attempt(() => api('/api/attach', { name: file.name, data: String(dataUrl).split(',')[1] || '' })) : null;
    if (!saved) { status.textContent = ''; return; }
    attached = { ...saved, dataUrl: String(dataUrl) };
    renderChip();
    status.textContent = t('plan_attached');
  };

  const status = el('p.muted', null, '');
  const planHead = el('h3', null, t('plan_steps'));
  planHead.hidden = true;
  const planBox = el('pre.planbox', null, '');
  planBox.hidden = true;
  const scriptHead = el('h3', null, t('plan_script'));
  scriptHead.hidden = true;
  const scriptBox = el('pre.planbox', null, '');
  scriptBox.hidden = true;
  const criteriaList = el('ul', null, '');
  criteriaList.hidden = true;
  let current = null;
  const runBtn = button(t('plan_run'), async () => {
    if (!current) return;
    status.textContent = t('plan_doing');
    const done = await attempt(() => api('/api/plan/run', { goal: current.goal, text: current.text, script: current.script || undefined, effort: effortSel.value, attachment: attached ? attached.path : undefined }));
    if (done) {
      let msg = done.message || t('plan_ready');
      if (Array.isArray(done.verify) && done.verify.length) {
        msg += ' · ' + t('plan_checks') + ': ' + done.verify.filter((v) => v.ok).length + '/' + done.verify.length;
      }
      status.textContent = msg;
    }
  }, true);
  runBtn.hidden = true;
  const askBtn = button(t('plan_ask'), async () => {
    const text = goal.value.trim();
    if (!text) { status.textContent = t('plan_need_goal'); return; }
    status.textContent = t('plan_asking');
    runBtn.hidden = true;
    const plan = await attempt(() => api('/api/plan', { goal: text, effort: effortSel.value, attachment: attached ? attached.path : undefined }));
    if (!plan) { status.textContent = ''; return; }
    current = plan;
    planBox.textContent = plan.text || '';
    planBox.hidden = !plan.text;
    planHead.hidden = !plan.text;
    scriptBox.textContent = plan.script || '';
    scriptBox.hidden = !plan.script;
    scriptHead.hidden = !plan.script;
    status.textContent = plan.app === 'blender' ? t('plan_blender_ready') : t('plan_ready');
    criteriaList.replaceChildren(...(plan.criteria || []).map((c) => el('li', null, c)));
    criteriaList.hidden = !(plan.criteria && plan.criteria.length);
    runBtn.hidden = false;
  }, true);
  dialog.replaceChildren(
    el('h2', null, t('plan_title')),
    goal, attachRow, effortRow, status,
    planHead, planBox,
    scriptHead, scriptBox, criteriaList,
    el('div.row', null, button(t('cancel'), () => dialog.close()), askBtn, runBtn));
  dialog.showModal();
  goal.focus();
}

function settingsDialog() {
  const dialog = $('settingsDialog');
  const http = model() && model().kind === 'http' ? model() : {};
  const language = el('select', null, el('option', { value: 'en' }, 'English'), el('option', { value: 'ar' }, 'العربية'));
  language.value = lang;
  language.onchange = () => {
    lang = language.value;
    localStorage.setItem('lang', lang);
    speak();
    drawAll();
    grow();
    loadChanges();
    settingsDialog();
  };
  const base = el('input', { type: 'text', dir: 'ltr', value: http.base_url || 'https://api.openai.com/v1' });
  const name = el('input', { type: 'text', dir: 'ltr', value: http.model || '', placeholder: 'gpt-4o-mini' });
  const secret = el('input', { type: 'password', dir: 'ltr', autocomplete: 'off', placeholder: http.has_api_key ? t('key_saved') : '' });
  const use = () => attempt(async () => {
    S.settings = await api('/api/model', { kind: 'http', base_url: base.value, model: name.value, api_key: secret.value || undefined });
    dialog.close();
    closePanel();
    drawAll();
  });
  const connStatus = el('p.muted', null, S.settings.local_status || '');
  const connectLocal = (url, modelName) => async () => {
    base.value = url;
    if (modelName) name.value = modelName;
    connStatus.textContent = t('api_connecting');
    try {
      S.settings = await api('/api/model/connect', { base_url: url, model: modelName || undefined });
      connStatus.textContent = S.settings.local_status || '';
      if (model() && model().kind === 'http' && model().model) name.value = model().model;
      drawAll();
    } catch (problem) {
      connStatus.textContent = problem.message || String(problem);
    }
  };
  const allowIn = el('input', { type: 'checkbox', checked: !!S.settings.allow_sign_in });
  allowIn.onchange = () => attempt(async () => { S.settings = await api('/api/permissions', { allow_sign_in: allowIn.checked }); });
  const allowUp = el('input', { type: 'checkbox', checked: !!S.settings.allow_sign_up });
  allowUp.onchange = () => attempt(async () => { S.settings = await api('/api/permissions', { allow_sign_up: allowUp.checked }); });
  const themeSel = el('select', null, ...['midnight', 'daylight', 'desert'].map((v) => el('option', { value: v }, t('theme_' + v))));
  themeSel.value = S.settings.theme || 'midnight';
  themeSel.onchange = () => attempt(async () => { S.settings = await api('/api/permissions', { theme: themeSel.value }); applyTheme(); });
  const advisorFirst = el('input', { type: 'checkbox', checked: !!S.settings.advisor_first });
  advisorFirst.onchange = () => attempt(async () => { S.settings = await api('/api/permissions', { advisor_first: advisorFirst.checked }); });
  dialog.replaceChildren(
    el('h2', null, t('settings')),
    el('label', null, t('language'), language),
    el('label', null, t('theme'), themeSel),
    el('p.note', null, t(S.sandboxed ? 'sandbox_yes' : 'sandbox_no')),
    el('h3', null, t('api_title')), el('p.muted', null, t('api_text')),
    el('div.row', null,
      button('DeepSeek API', () => { base.value = 'https://api.deepseek.com/v1'; name.value = 'deepseek-chat'; }),
      button('OpenAI API', () => { base.value = 'https://api.openai.com/v1'; name.value = 'gpt-4o-mini'; })),
    el('div.row', null,
      button(t('api_local_ollama'), connectLocal('http://localhost:11434/v1', 'qwen2.5:3b-instruct')),
      button(t('api_local_lmstudio'), connectLocal('http://localhost:1234/v1', '')),
      button(t('api_local_llama'), connectLocal('http://localhost:8080/v1', ''))),
    el('div.row', null,
      button(t('api_local_15'), connectLocal('http://localhost:11434/v1', 'qwen2.5:1.5b-instruct')),
      button(t('api_local_coder'), connectLocal('http://localhost:11434/v1', 'qwen2.5-coder:1.5b')),
      button(t('api_local_bitnet'), connectLocal('http://localhost:8080/v1', 'BitNet-b1.58-2B-4T'))),
    el('div.row', null,
      button(t('api_local_feather'), connectLocal('http://localhost:8080/v1', 'BitNet-b1.58-2B-4T'))),
    el('div.row', null,
      button(t('api_network_exo'), connectLocal('http://localhost:52415/v1', '')),
      button(t('api_network_mesh'), connectLocal('http://localhost:9337/v1', '')),
      button(t('api_network_lan'), () => { base.value = 'http://192.168.1.100:8080/v1'; name.value = ''; })),
    el('p.muted', null, t('api_tip')),
    connStatus,
    el('label.check', null, advisorFirst, ' ' + t('advisor_first')),
    el('label', null, t('base_url'), base), el('label', null, t('model'), name), el('label', null, t('api_key'), secret),
    el('h3', null, t('computer_use')), el('p.muted', null, t('browsing_free')),
    el('label.check', null, allowIn, ' ' + t('allow_sign_in')),
    el('label.check', null, allowUp, ' ' + t('allow_sign_up')),
    el('div.row', null, button(t('signins_manage'), signInsDialog)),
    el('h3', null, t('skills_title')), el('p.muted', null, t('skills_hint')),
    ...((S.settings.skills || []).length
      ? S.settings.skills.map((sk) => el('div.saved-row', null, el('span', null, sk.name), el('span.muted', null, sk.description)))
      : [el('p.muted', null, t('skills_none'))]),
    el('div.row', null, el('span.note', { dir: 'ltr' }, 'Teachflow ' + (S.version || '')), el('span.grow'),
      button(t('use_model'), use), button(t('close'), () => dialog.close(), true)));
  if (!dialog.open) dialog.showModal();
}

async function signInsDialog() {
  const dialog = $('settingsDialog');
  let list = [];
  try { list = (await api('/api/signins')).signins || []; } catch (problem) { /* the list below says so */ }
  const settings = S.settings || {};
  const head = [el('h2', null, t('saved_title'))];
  if (settings.vault_key) head.push(el('p.note', null, t('key_' + settings.vault_key)));
  if (settings.vault_problem) head.push(el('p.problem', { dir: 'auto' }, t('key_problem', { what: settings.vault_problem })));
  const rows = list.length ? list.map((si) => el('div.saved-row', null,
    el('span', null, si.label || si.origin),
    el('span.muted', { dir: 'ltr' }, si.email || si.username || ''),
    si.made_up && el('span.tag', null, t('saved_made_up')),
    el('span.grow'),
    iconButton(CROSS, t('saved_delete'), () => attempt(async () => {
      await api('/api/signins/' + encodeURIComponent(si.id), undefined, 'DELETE');
      signInsDialog();
    })))) : [el('p.muted', null, t('saved_none'))];
  const origin = el('input', { type: 'text', dir: 'ltr', placeholder: t('hand_site_placeholder') });
  const who = el('input', { type: 'text', dir: 'ltr', placeholder: t('email') });
  const pass = el('input', { type: 'password', dir: 'ltr', autocomplete: 'off', placeholder: t('password') });
  const handRows = (settings.hand_sign_ins || []).map((h) => el('div.saved-row', null,
    el('span', null, h.label || h.origin),
    el('span.grow'),
    button(t('hand_forget'), () => attempt(async () => {
      await api('/api/signins/forget-hand', { origin: h.origin });
      await loadState();
      signInsDialog();
    }))));
  const handAddr = el('input', { type: 'text', dir: 'ltr', placeholder: t('hand_site_placeholder') });
  dialog.replaceChildren(
    ...head,
    ...rows,
    el('h3', null, t('saved_add')),
    el('label', null, t('site'), origin),
    el('label', null, t('username') + ' / ' + t('email'), who),
    el('label', null, t('password'), pass),
    el('div.row', null,
      button(t('saved_add'), () => attempt(async () => {
        await api('/api/signins', { origin: origin.value, username: who.value, password: pass.value });
        signInsDialog();
      }), true),
      el('span.grow'),
      button(t('close'), () => dialog.close())),
    el('h3', null, t('hand_title')),
    ...handRows,
    ...(handRows.length ? [] : [el('p.muted', null, t('hand_none'))]),
    el('p.note', null, t('hand_hint')),
    el('label', null, t('site'), handAddr),
    el('div.row', null,
      button(t('hand_add'), () => attempt(async () => {
        const url = handAddr.value.trim();
        if (!url) return;
        const full = url.includes('://') ? url : 'https://' + url;
        const opened = await api('/api/browser/open', { url: full });
        S.hand = { origin: originOf(full), tab_id: opened.tab_id };
        dialog.close();
        openPanel('browser', { tab: opened.tab_id });
      }))));
  if (!dialog.open) dialog.showModal();
}

// ---------------------------------------------------------------------------
// Drawing everything, events, start
// ---------------------------------------------------------------------------

function drawTop() {
  const phase = S.live ? S.live.phase : 'idle';
  const needs = phase.startsWith('waiting') || phase === 'user_control' || phase === 'paused';
  $('title').textContent = S.session ? S.session.title : t('new_session');
  $('where').textContent = S.session ? S.session.workspace : '';
  $('phasePill').textContent = t('ph_' + phase);
  $('phasePill').className = 'pill' + (needs ? ' need' : S.live ? ' work' : '');
  document.title = (needs ? '● ' : '') + 'Teachflow';
}

function applyTheme() {
  const theme = (S.settings && S.settings.theme) || 'midnight';
  document.documentElement.dataset.theme = theme === 'midnight' ? '' : theme;
}

function drawAll() {
  applyTheme();
  drawSessions();
  drawTop();
  drawTalk();
  drawAsk();
  drawDock();
  drawPanel();
}

/** Put the words of the chosen language on the fixed parts of the page. */
function speak() {
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === 'ar' ? 'rtl' : 'ltr';
  document.querySelectorAll('[data-t]').forEach((n) => { n.textContent = t(n.dataset.t); });
  document.querySelectorAll('[data-label]').forEach((n) => {
    n.setAttribute('aria-label', t(n.dataset.label));
    if (n.tagName === 'BUTTON') n.title = t(n.dataset.label);
  });
}

let drawing = 0;
function drawSoon() {
  if (drawing) return;
  drawing = requestAnimationFrame(() => {
    drawing = 0;
    drawTop();
    drawTalk();
    drawAsk();
    drawDock();
    if (S.panel === 'plan') drawPlan();
    if (S.panel === 'browser') drawBrowser();
  });
}

/** Add an event to its turn. False when that turn is not loaded yet. */
function takeEvent(data) {
  const turn = S.session && data.session_id === S.id && S.session.turns.find((x) => x.id === data.turn_id);
  if (!turn) return false;
  const event = data.event;
  if (event && !turn.timeline.some((e) => e.id === event.id)) turn.timeline.push(event);
  S.live = data.live;
  return true;
}

function onTurn(data) {
  S.recent.push(data);
  if (S.recent.length > 60) S.recent.shift();
  if (!takeEvent(data)) return;
  const event = data.event;
  const prompt = S.live.pending_prompt;
  if (prompt && prompt.reason.startsWith('brain:') && modelChat() && !S.handled.has(data.turn_id + prompt.reason)) {
    // The chat needs the user: bring its page forward, once.
    S.handled.add(data.turn_id + prompt.reason);
    S.signingIn = originOf(modelChat().url);
    openPanel('browser', { chat: modelChat().id });
  }
  if (event && event.kind === 'sign_in_requested' && S.live && S.live.sign_in) {
    const req = S.live.sign_in;
    const key = 'si-' + req.id;
    if (!S.handled.has(key)) {
      S.handled.add(key);
      openPanel('browser', { tab: req.tab_id });
    }
  }
  if (event && event.kind === 'action' && ['write_file', 'edit_file'].includes(event.data.tool)) loadChanges();
  drawSoon();
}

async function refresh(sessionId) {
  await loadState();
  if (S.id && (!sessionId || sessionId === S.id)) {
    await loadSession(S.id).catch(() => {});
    loadChanges();
  }
  drawAll();
}

function listen() {
  const events = new EventSource('/api/events');
  let lost = false;
  events.onopen = () => {
    if (!lost) return;
    lost = false;
    $('toast').hidden = true;
    refresh().catch(() => {});
  };
  events.onerror = () => {
    if (!lost) toast(t('lost'), true);
    lost = true;
  };
  events.onmessage = (message) => {
    const { kind, data } = JSON.parse(message.data);
    if (kind === 'turn') onTurn(data);
    else if (kind === 'browser') onBrowser(data);
    else if (kind === 'settings') {
      S.settings = data;
      drawDock();
      drawTalk();
    } else if (kind === 'session') refresh(data.session_id).catch(() => {});
    else refresh().catch(() => {});
  };
}

function wire() {
  $('composer').onsubmit = (e) => { e.preventDefault(); send(); };
  $('goalInput').oninput = grow;
  $('goalInput').onkeydown = (e) => {
    if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
    e.preventDefault();
    if (e.target.value.trim()) send();
  };
  $('newBtn').onclick = () => openSession(null);
  $('openFolderBtn').onclick = folderDialog;
  $('folderBtn').onclick = folderDialog;
  $('settingsBtn').onclick = settingsDialog;
  $('modeBtn').onclick = modeMenu;
  $('planBtn').onclick = planDialog;
  $('attachBtn').onclick = () => $('attachPicker').click();
  $('attachPicker').onchange = async () => {
    const picker = $('attachPicker');
    const file = picker.files && picker.files[0];
    if (!file) return;
    const dataUrl = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result);
      reader.onerror = reject;
      reader.readAsDataURL(file);
    }).catch(() => null);
    const saved = dataUrl ? await attempt(() => api('/api/attach', { name: file.name, data: String(dataUrl).split(',')[1] || '' })) : null;
    picker.value = '';
    if (saved) chatAttach(saved, String(dataUrl));
  };

  $('scopeBtn').onclick = scopeMenu;
  $('keyBtn').onclick = () => signInsDialog();
  $('signedInBtn').onclick = () => attempt(async () => {
    S.hand = null;
    await api('/api/signins/answer', { request_id: '', choice: 'by_hand_done' });
    drawBrowser();
  });
  $('modelBtn').onclick = () => {
    // A second click puts the browser away again.
    const already = S.panel === 'browser' && (S.page ? !!viewedChat() && viewedChat() === modelChat() : !model());
    if (already) closePanel(); else showModelChat();
  };
  $('downBtn').onclick = toEnd;
  $('scroll').onscroll = () => { $('downBtn').hidden = atEnd(); };
  $('closePanel').onclick = closePanel;
  document.querySelectorAll('[data-panel]').forEach((b) => {
    b.onclick = () => {
      const tab = b.dataset.panel;
      if (tab !== 'browser' || S.page) openPanel(tab);
      else if (agentTab()) openPanel(tab, { tab: agentTab() });
      else openPanel(tab, modelChat() ? { chat: modelChat().id } : null);
    };
  });
  $('addressBar').onsubmit = (e) => { e.preventDefault(); openAddress($('address').value); $('address').blur(); };
  $('address').onfocus = (e) => e.target.select();
  $('backBtn').onclick = () => go('back');
  $('reloadBtn').onclick = () => go('reload');
  $('windowBtn').onclick = () => attempt(() => api('/api/browser/separate', { on: !S.browser.separate_window }));
  wireStage();

  document.addEventListener('pointerdown', (e) => { if (!$('menu').contains(e.target)) $('menu').hidden = true; });
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || document.querySelector('dialog[open]')) return;
    if (!$('menu').hidden) $('menu').hidden = true;
    else if (!$('choices').hidden) $('choices').hidden = true;
    else if (working()) stop();
    else if (S.panel) closePanel();
  });
  addEventListener('hashchange', () => {
    const id = location.hash.slice(1) || null;
    if (id !== S.id) openSession(id);
  });

  const split = $('split');
  split.onpointerdown = (e) => {
    split.setPointerCapture(e.pointerId);
    split.onpointermove = (move) => {
      const width = document.documentElement.dir === 'rtl' ? move.clientX : innerWidth - move.clientX;
      const size = Math.max(380, Math.min(width, innerWidth - 360)) + 'px';
      document.documentElement.style.setProperty('--panel', size);
      localStorage.setItem('panel', size);
    };
    split.onpointerup = () => { split.onpointermove = null; };
  };
  const size = localStorage.getItem('panel');
  if (size) document.documentElement.style.setProperty('--panel', size);
}

async function start() {
  speak();
  wire();
  await loadState();
  listen();
  await openSession(location.hash.slice(1) || null);
}

start().catch((problem) => toast(problem.message, true));
