const $ = id => document.getElementById(id);
const state = {
  target: null, hello: null, activeRun: null, nextRun: 1, assistant: null, annotation: null,
  browserOpen: false, browserShown: false, permissionId: null, permissionSending: false, log: null, messages: 0, projects: [], profiles: null, settingsPending: false, images: [], imagesLoading: 0, pendingSubmission: null,
  conversationMode: 'solo', lastMissionTask: '', missionInfo: null, missionInfoPending: false, activeMission: false, missionCard: null, permissionQueue: [],
  sessionHasHistory: false, lastSubmission: null, recoveryVisible: false
};
const SUGGESTIONS = [
  { title: 'Explore code', detail: 'Find your way around a codebase', icon: 'folder', prompt: 'Explain how this codebase is organized' },
  { title: 'Fix a bug', detail: 'Track down a failing test', icon: 'terminal', prompt: 'Find and fix a failing test' },
  { title: 'Review changes', detail: 'Get a second look before you ship', icon: 'chat', prompt: 'Review my uncommitted changes' },
  { title: 'Add tests', detail: 'Cover the code that matters most', icon: 'shield', prompt: 'Add tests for the riskiest code' }
];
const pet = () => window.SuiUI.pet;

function h(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('class', 'i');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.append(use);
  return svg;
}

// Screen readers get state changes here instead of every streamed token.
function announce(text) {
  const region = $('sr-status');
  region.textContent = '';
  setTimeout(() => { region.textContent = text; }, 40);
}

const projectName = item => item.workspace.split(/[\\/]/).filter(Boolean).at(-1) || item.workspace;
const hostLabel = item => (item.kind === 'ssh' ? item.host : window.SuiUI.localLabel());
const sameTarget = (a, b) => a && b && a.kind === b.kind && (a.host || '') === (b.host || '') && a.workspace === b.workspace;

function setStatus(label, connected, busy = false) {
  const pill = $('connection-pill');
  pill.textContent = label;
  pill.classList.toggle('connected', connected);
  pill.classList.toggle('busy', busy);
}

function updateSend() {
  $('composer').inert = connectionBusy;
  $('annotation-card').inert = connectionBusy;
  const hasImages = state.images.length > 0 || !!state.annotation?.image;
  const draft = $('message').value.trim() || state.annotation || state.images.length;
  $('run-mission').disabled = connectionBusy || !state.hello || state.missionInfoPending || state.missionInfo?.ready !== true || state.activeRun !== null || state.settingsPending || state.imagesLoading > 0 || hasImages || !(String($('message').value).trim() || state.lastMissionTask);
  $('send').disabled = connectionBusy || !state.hello || state.activeRun !== null || state.settingsPending || state.imagesLoading > 0 || (hasImages && !state.hello?.image_input) || !draft;
}

function setBusy(busy) {
  const ready = !!state.hello;
  $('mcp-button').classList.toggle('hidden', !ready);
  $('mcp-button').disabled = !ready || busy || state.settingsPending;
  if (!ready || busy) $('mcp-dialog').close();
  $('refresh-mission').disabled = !ready || busy || state.missionInfoPending;
  $('composer-execution').disabled = !ready || busy || state.settingsPending;
  $('mission-options').disabled = !ready || busy || state.settingsPending;
  for (const button of document.querySelectorAll('.mission-resume, .mission-open-review')) button.disabled = $('mission-options').disabled;
  $('choose-model').disabled = !ready || busy || state.settingsPending;
  $('composer-reasoning').disabled = !ready || busy || state.settingsPending || (state.hello?.reasoning_choices || []).length < 2;
  $('composer-mode').disabled = !ready || (busy && state.permissionId === null) || state.settingsPending || state.permissionSending;
  document.querySelectorAll('[data-choice]').forEach(button => { button.disabled = state.settingsPending || state.permissionSending; });
  $('attach-image').disabled = !ready || busy || state.imagesLoading > 0 || !state.hello?.image_input;
  if (busy || !ready) {
    $('model-dialog').close();
    if (providerReturn?.dialog === 'model-dialog' && !providerBusy) {
      providerReturn = null;
      $('provider-dialog').close();
      resetProvider();
    }
  }
  $('message').disabled = !ready;
  $('composer-context').classList.toggle('hidden', !ready);
  $('stop').classList.toggle('hidden', !busy);
  $('composer-hint').textContent = busy ? 'SUI is working…' : ready ? state.conversationMode === 'mission' ? 'Enter to chat · Run mission starts workers' : 'Enter to send · Shift+Enter for a new line' : 'Connect a project to start';
  $('connection-pill').classList.toggle('busy', busy && ready);
  updateSend();
  $('reasoning-field').classList.toggle('hidden', (state.hello?.reasoning_choices || []).length < 2);
  window.SuiSettings.sync();
  pet().setBusy(busy);
  updateProviderForm();
}

// ── conversation ─────────────────────────────────────────────────────────

const transcript = () => $('transcript');
const pinned = () => { const t = transcript(); return t.scrollHeight - t.scrollTop - t.clientHeight < 90; };
function scrollToEnd(force = true) { if (force) transcript().scrollTop = transcript().scrollHeight; }
function updateScrollButton() {
  $('jump-to-latest').classList.toggle('hidden', state.messages === 0 || pinned());
}

function setStage() {
  $('stage').dataset.stage = state.messages === 0 && !state.recoveryVisible ? 'hero' : 'chat';
  updateScrollButton();
  pet().refresh();
}

function appendMessage(role, content) {
  const stick = pinned();
  const row = h('div', `msg ${role === 'user' ? 'user' : 'assistant'}`);
  const body = h('div', 'message-body');
  if (role === 'user') body.textContent = content;
  else window.SuiMarkdown.render(body, content);
  row.append(body);
  transcript().append(row);
  state.messages++;
  setStage();
  scrollToEnd(stick || role === 'user');
  return { body };
}

function appendNotice(text, error = false) {
  const stick = pinned();
  transcript().append(h('div', `notice${error ? ' err' : ''}`, text));
  scrollToEnd(stick);
}

function streamDelta(text) {
  if (!state.assistant) {
    closeLog(true);
    const { body } = appendMessage('assistant', '');
    state.assistant = { body, write: window.SuiMarkdown.writer(body), pending: '', queued: false };
  }
  const message = state.assistant;
  message.pending += text;
  if (message.queued) return;
  message.queued = true;
  requestAnimationFrame(() => {
    message.queued = false;
    if (!message.body.isConnected) return;
    const stick = pinned();
    message.write(message.pending);
    message.pending = '';
    scrollToEnd(stick);
  });
}

// One collapsible work log per burst of tool activity, so a long run reads as
// "N steps" instead of a wall of status lines.
function openLog() {
  if (state.log) return state.log;
  const details = h('details', 'worklog');
  details.open = true;
  const summary = h('summary');
  const chevron = icon('chevron');
  chevron.classList.add('chev');
  const stateBox = h('span', 'wl-state');
  const done = icon('check');
  done.classList.add('wl-done');
  stateBox.append(h('span', 'wl-spin'), done);
  const label = h('span', 'wl-label', 'Working…');
  const count = h('span', 'wl-count');
  summary.append(chevron, stateBox, label, count);
  const body = h('div', 'wl-body');
  details.append(summary, body);
  const stick = pinned();
  transcript().append(details);
  scrollToEnd(stick);
  state.log = { details, body, label, count, steps: 0 };
  return state.log;
}

function logLine(text, kind = '') {
  const log = openLog();
  const stick = log.body.scrollHeight - log.body.scrollTop - log.body.clientHeight < 40;
  log.body.append(h('div', `wl-line${kind ? ' ' + kind : ''}`, text));
  log.steps++;
  if (log.body.childElementCount > 400) {
    log.body.firstChild.remove();
    log.body.firstChild.textContent = `${log.steps - 399} earlier steps omitted from the live view.`;
  }
  log.count.textContent = `${log.steps} step${log.steps === 1 ? '' : 's'}`;
  log.label.textContent = text.length > 90 ? text.slice(0, 89) + '…' : text;
  if (stick) log.body.scrollTop = log.body.scrollHeight;
  if (kind === 'fail') log.failed = true;
}

function closeLog(collapse, failed = false) {
  const log = state.log;
  if (!log) return;
  const failedSteps = failed || log.failed;
  const steps = `${log.steps} step${log.steps === 1 ? '' : 's'}`;
  log.details.classList.add('done');
  if (failedSteps) log.details.classList.add('failed');
  log.label.textContent = failedSteps ? `Stopped after ${steps}` : `Worked through ${steps}`;
  log.count.textContent = '';
  if (collapse && !failedSteps) log.details.open = false;
  state.log = null;
}

// ── projects and sessions ────────────────────────────────────────────────

function displayProject(item, className = 'project-row') {
  const row = h('button', className);
  row.type = 'button';
  const active = sameTarget(state.target, item);
  row.classList.toggle('active', active);
  if (active) row.setAttribute('aria-current', 'true');
  const ico = h('span', 'project-ico');
  ico.append(icon(item.kind === 'ssh' ? 'server' : 'folder'));
  const text = h('span', 'project-text');
  text.append(h('strong', '', projectName(item)), h('small', '', hostLabel(item)));
  row.append(ico, text);
  row.title = `${hostLabel(item)} · ${item.workspace}`;
  row.addEventListener('click', () => connect(item, 'latest'));
  return row;
}

function renderProjects() {
  const query = $('project-filter').value.trim().toLocaleLowerCase();
  const projects = state.projects.filter(item => `${projectName(item)} ${hostLabel(item)} ${item.workspace}`.toLocaleLowerCase().includes(query));
  $('project-list').replaceChildren(...projects.map(item => displayProject(item)));
  $('project-count').textContent = String(state.projects.length);
  $('clear-project-filter').classList.toggle('hidden', !query);
  if (!projects.length) $('project-list').append(h('div', 'sidebar-empty', query ? 'No matching projects' : 'No projects yet'));
  renderWelcome();
}

async function refreshProjects() {
  state.projects = await window.sui.projects();
  renderProjects();
}

function renderWelcome() {
  const connected = !!state.hello;
  $('welcome-title').textContent = connected ? 'What are we building?' : 'Build from anywhere.';
  $('welcome-text').textContent = connected
    ? `${projectName(state.target)} · ${state.hello.model}`
    : 'Connect SUI to a workspace, talk to your agent, and review your app in the preview beside the chat.';
  $('welcome-actions').classList.toggle('hidden', connected);
  const suggestions = $('suggestions');
  suggestions.classList.toggle('hidden', !connected);
  if (connected && !suggestions.childElementCount) {
    for (const suggestion of SUGGESTIONS) {
      const chip = h('button', 'suggestion');
      chip.type = 'button';
      const mark = h('span', 'suggestion-icon');
      mark.append(icon(suggestion.icon));
      const text = h('span', 'suggestion-text');
      text.append(h('strong', '', suggestion.title), h('small', '', suggestion.detail));
      chip.append(mark, text, icon('arrow-right'));
      chip.addEventListener('click', () => { $('message').value = suggestion.prompt; window.SuiUI.autosize($('message')); updateSend(); $('message').focus(); });
      suggestions.append(chip);
    }
  }
  const recents = $('welcome-recents');
  const list = connected ? [] : state.projects.slice(0, 3);
  recents.classList.toggle('hidden', !list.length);
  recents.replaceChildren(...(list.length ? [h('div', 'recents-title', 'Recent projects'), ...list.map(item => displayProject(item, 'recent-card'))] : []));
}

function renderSessions(items) {
  window.SuiChats.sessions(items);
}

// ── connection dialog ────────────────────────────────────────────────────

let folderListing = null, folderRequest = 0, hostRequest = 0, connectionBusy = false, selectedWorkspace = '';
let dialogLocation = '';
let connectionIntent = null;

function closeFolders() {
  folderRequest++;
  folderListing = null;
  $('folder-browser').classList.add('hidden');
  $('browse-workspace').disabled = false;
  window.sui.cancelFolderBrowse().catch(() => {});
}

function setWorkspace(directory) {
  selectedWorkspace = directory;
  $('workspace').value = directory;
  $('workspace-selected').textContent = directory;
  $('workspace-selected').classList.toggle('hidden', !directory);
  updateConnectForm();
}

function updateConnectForm() {
  const { item, resume, continuation } = formConnection();
  const browsing = !$('folder-browser').classList.contains('hidden');
  const needsHost = item.kind === 'ssh' && !item.host;
  const needsLogin = savedProfiles.some(p => p.name === item.profile && p.kind === 'chatgpt' && !p.account?.sharing);
  const next = needsHost ? 'Choose an SSH host first.' : browsing ? 'Select a folder to continue.'
    : !item.workspace.trim() ? 'Choose a project folder.' : needsLogin ? 'Reconnect your ChatGPT account.'
    : !item.profile ? 'Choose a saved profile or add a provider.' : '';
  $('connect-next').textContent = next;
  $('connect-button').disabled = connectionBusy || providerBusy || !!next;
  $('show-model-setup').disabled = connectionBusy || providerBusy || needsHost;
  $('connect-button').querySelector('span').textContent = continuation ? 'Continue chat' : resume ? 'Resume chat' : 'Open workspace';
  $('connect-context').textContent = continuation ? 'Continue with conversation text. Images, tool output and approvals remain in the original chat.' : resume ? 'Return to your saved chat. Your draft stays here; nothing is sent automatically.' : '';
  $('connect-context').classList.toggle('hidden', !resume && !continuation);
  $('browse-workspace').disabled = connectionBusy || browsing || (item.kind === 'ssh' && !item.host);
}

function renderRecentWorkspaces() {
  const item = formTarget();
  const recents = state.projects.filter(p => p.kind === item.kind && (p.host || '') === item.host);
  $('recent-workspaces').replaceChildren(h('option', '', 'Choose a recent folder…'));
  $('recent-workspaces').firstChild.value = '';
  for (const project of recents) {
    const option = h('option', '', project.workspace);
    option.value = project.workspace;
    $('recent-workspaces').append(option);
  }
  $('recent-workspaces-label').classList.toggle('hidden', !recents.length);
}

function hostChanged() {
  const item = formTarget();
  const location = `${item.kind}:${item.host}`;
  if (location !== dialogLocation) {
    dialogLocation = location;
    profileRequest++;
    $('profile').value = '';
    $('manual-profile').open = false;
    $('profiles-status').textContent = '';
    resetProvider();
    savedProfiles = [];
    $('saved-profile').replaceChildren(new Option('Loading profiles…', ''));
    clearTimeout(profileTimer);
    profileTimer = setTimeout(refreshProfiles, 300);
    closeFolders();
    setWorkspace('');
    $('connect-error').classList.add('hidden');
  }
  renderRecentWorkspaces();
  updateConnectForm();
}

function selectHost() {
  const choice = $('host-choice').value;
  $('host-label').classList.toggle('hidden', choice !== ':manual');
  $('host').value = choice === ':manual' ? '' : choice;
  hostChanged();
  if (choice === ':manual') $('host').focus();
}

async function refreshHosts() {
  const request = ++hostRequest;
  const original = $('host').value;
  $('refresh-hosts').disabled = true;
  try {
    const result = await window.sui.sshHosts();
    if (request !== hostRequest) return;
    const select = $('host-choice');
    const manual = select.value === ':manual';
    const option = (value, label) => { const node = h('option', '', label); node.value = value; return node; };
    const recent = [...new Set(state.projects.filter(p => p.kind === 'ssh').map(p => p.host))].filter(host => !result.hosts.includes(host));
    select.replaceChildren(option('', 'Choose an SSH host…'));
    for (const [label, hosts] of [['From ~/.ssh/config', result.hosts], ['Recent hosts', recent]]) {
      if (!hosts.length) continue;
      const group = h('optgroup'); group.label = label;
      group.append(...hosts.map(host => option(host, host)));
      select.append(group);
    }
    select.append(option(':manual', 'Enter another host…'));
    // Do not overwrite a host typed or selected while discovery was pending.
    const current = $('host').value;
    const known = [...result.hosts, ...recent].includes(current);
    select.value = known ? current : (current || manual || (!result.hosts.length && !recent.length)) ? ':manual' : '';
    const remote = formTarget().kind === 'ssh';
    $('host-label').classList.toggle('hidden', !remote || select.value !== ':manual');
    $('host-help').textContent = result.warnings.length ? result.warnings.join(' ') : result.hosts.length
      ? `${result.hosts.length} hosts from ~/.ssh/config and its Include files. Your SSH settings are used automatically.`
      : 'No saved SSH aliases found in ~/.ssh/config. Enter a host below, or reload after adding one.';
    if (current === original) updateConnectForm();
  } catch (error) {
    if (request !== hostRequest) return;
    $('host-choice').replaceChildren(h('option', '', 'Enter another host…'));
    $('host-choice').firstChild.value = ':manual';
    $('host-label').classList.toggle('hidden', formTarget().kind !== 'ssh');
    $('host-help').textContent = String(error.message || error);
  } finally { if (request === hostRequest) $('refresh-hosts').disabled = false; }
}

function renderFolders() {
  const query = $('folder-filter').value.toLocaleLowerCase();
  const list = $('folder-list');
  list.replaceChildren();
  if (!folderListing) return;
  for (const name of folderListing.directories.filter(name => name.toLocaleLowerCase().includes(query))) {
    const row = h('button', 'folder-row'); row.type = 'button';
    row.append(icon('folder'), h('span', '', name)); row.title = name;
    row.addEventListener('click', () => browseFolders(`${folderListing.path.replace(/\/$/, '')}/${name}`));
    list.append(row);
  }
  if (!list.childElementCount) list.append(h('p', 'field-help', query ? 'No matching folders' : 'No subfolders. You can use this folder.'));
}

async function browseFolders(directory = '') {
  const item = formTarget();
  const request = ++folderRequest;
  $('connect-error').classList.add('hidden');
  if (item.kind === 'local') {
    $('browse-workspace').disabled = true;
    try {
      const chosen = await window.sui.pickWorkspace();
      if (request === folderRequest && chosen) setWorkspace(chosen);
    } catch (error) {
      if (request === folderRequest) showConnectError(error);
    } finally { if (request === folderRequest) updateConnectForm(); }
    return;
  }
  if (!item.host) return;
  folderListing = null;
  $('folder-browser').classList.remove('hidden');
  $('folder-browser').setAttribute('aria-busy', 'true');
  $('folder-list').replaceChildren();
  $('folder-status').textContent = `Connecting to ${item.host}…`;
  $('folder-path').textContent = directory || 'Home folder';
  for (const id of ['choose-folder', 'folder-up', 'folder-home', 'folder-show-hidden']) $(id).disabled = true;
  updateConnectForm();
  try {
    const listing = await window.sui.remoteFolders(item.host, directory, $('folder-show-hidden').checked);
    if (request !== folderRequest) return;
    folderListing = listing;
    $('folder-path').textContent = listing.path;
    $('folder-filter').value = '';
    renderFolders();
    $('folder-status').textContent = `Connected to ${item.host}. ${listing.truncated ? 'Showing the first 500 folders; enter a path for folders outside this list.' : 'Open a subfolder or use the current folder.'}`;
    $('choose-folder').disabled = false;
    $('folder-up').disabled = listing.parent === listing.path;
    $('folder-home').disabled = false;
    $('folder-show-hidden').disabled = false;
    $('folder-filter').focus();
  } catch (error) {
    if (request !== folderRequest) return;
    folderListing = null;
    $('folder-status').textContent = 'Could not list this folder. Retry Home or enter a path manually.';
    $('folder-home').disabled = false;
    showConnectError(error);
  } finally {
    if (request === folderRequest) $('folder-browser').setAttribute('aria-busy', 'false');
  }
}

function showConnectError(error) {
  $('connect-error').textContent = String(error.message || error);
  $('connect-error').classList.remove('hidden', 'success');
}

async function showDialog(item, intent = null) {
  connectionIntent = intent;
  if (item && providerLocation(item) !== dialogLocation) {
    resetProvider();
    savedProfiles = [];
  }
  closeFolders();
  $('connect-error').classList.add('hidden');
  if (item) {
    document.querySelector(`input[name="kind"][value="${item.kind}"]`).checked = true;
    $('host').value = item.host || '';
    selectedWorkspace = item.workspace;
    $('profile').value = item.profile || '';
  }
  const current = formTarget();
  dialogLocation = `${current.kind}:${current.host}`;
  updateMode();
  setWorkspace(selectedWorkspace);
  window.SuiUI.openDialog($('connect-dialog'));
  refreshHosts();
  await refreshProfiles();
  updateProviderForm();
}

function updateMode() {
  const remote = document.querySelector('input[name="kind"]:checked').value === 'ssh';
  $('ssh-notice').classList.toggle('hidden', !remote);
  $('ssh-hosts').classList.toggle('hidden', !remote);
  $('host-label').classList.toggle('hidden', !remote || $('host-choice').value !== ':manual');
  $('install-remote').classList.toggle('hidden', !remote);
  $('browse-workspace-label').textContent = remote ? 'Connect & choose folder' : 'Choose a folder…';
  hostChanged();
}

function formTarget() {
  const kind = document.querySelector('input[name="kind"]:checked').value;
  return { kind, host: kind === 'ssh' ? $('host').value.trim() : '', workspace: selectedWorkspace, profile: $('profile').value.trim() };
}

function formConnection() {
  const item = formTarget();
  const intent = sameTarget(item, connectionIntent?.target) ? connectionIntent : null;
  if (!intent) return { item };
  const sameProfile = item.profile === intent.target.profile;
  // Keep an account's selected model on reauthentication. Other transports
  // resolve their model from the repaired host profile.
  if (sameProfile && savedProfiles.some(p => p.name === item.profile && p.kind === 'chatgpt')) {
    item.model = intent.target.model;
    item.reasoning_effort = intent.target.reasoning_effort;
  }
  const continuation = intent.continuation || (!sameProfile ? intent.resume : null);
  return { item, resume: continuation ? null : intent.resume, continuation, draftOptions: intent.draftOptions };
}

async function recoveryConnection(item) {
  if (sameTarget(item, state.target) && state.hello) {
    return { target: { ...state.target }, resume: state.sessionHasHistory ? state.hello.run_id : null, draftOptions: { draft: state.hello.conversation_id || state.hello.run_id, carry: true } };
  }
  if (sameTarget(item, connectionIntent?.target)) return connectionIntent;
  const saved = await window.sui.restore();
  return saved && sameTarget(saved.target, item) ? { target: saved.target, resume: saved.session, draftOptions: { draft: saved.conversation } } : null;
}

async function installRemote() {
  const item = formTarget();
  $('install-remote').disabled = true;
  $('connect-error').classList.remove('hidden', 'success');
  $('connect-error').textContent = 'Installing SUI on the SSH host…';
  try {
    const output = await window.sui.installRemote(item);
    $('connect-error').classList.add('success');
    $('connect-error').textContent = `SUI installed on ${item.host}. ${output.slice(-350)}`;
  } catch (error) { $('connect-error').textContent = String(error.message || error); }
  finally { $('install-remote').disabled = false; }
}

let providerBusy = false;
let profileRequest = 0;
let providerReturn = null;
let providerGeneration = 0;
let profileTimer;
let savedProfiles = [];
let setupAccount = null;

function providerLocation(item = formTarget()) { return `${item.kind}:${item.host || ''}`; }
function providerTarget() {
  // The hidden project form may point at a completely different SSH host.
  const target = providerReturn?.target || formTarget();
  return { ...target, profile: $('setup-profile').value.trim() };
}
function providerKind() {
  const kind = $('model-kind').value;
  return kind === 'responses-compatible' ? 'openai-responses' : kind;
}

function sameProviderServer() {
  const original = providerReturn?.editing;
  return !!original?.base_url && providerKind() === (original.kind || 'chat-completions')
    && original.name === $('setup-profile').value.trim()
    && original.base_url.replace(/\/+$/, '') === $('model-url').value.trim().replace(/\/+$/, '');
}

function updateProviderForm() {
  const chatgpt = $('model-kind').value === 'chatgpt';
  $('chatgpt-setup').classList.toggle('hidden', !chatgpt);
  $('api-setup').classList.toggle('hidden', chatgpt);
  $('model-url-field').classList.toggle('hidden', $('model-kind').value === 'openai-responses');
  $('model-key-field').classList.toggle('hidden', $('model-kind').value === 'ollama');
  const name = $('setup-profile').value.trim();
  const target = providerTarget();
  const hostReady = target.kind === 'local' || !!target.host;
  const picker = providerReturn?.dialog === 'model-dialog';
  const existing = (picker ? modelProfiles : savedProfiles).some(p => p.name === name);
  const conflict = picker && existing && providerReturn.editing?.name !== name;
  const available = hostReady && !providerBusy && state.activeRun === null && !conflict
    && (!picker || (state.hello && state.target === providerReturn.target));
  const validName = /^[A-Za-z0-9_-]{1,64}$/.test(name);
  $('provider-location').textContent = hostReady ? `Saved on ${hostLabel(target)}.` : 'Choose a host first.';
  $('profile-name-help').textContent = !validName ? 'Use 1–64 letters, numbers, dashes or underscores.'
    : conflict ? 'This name is already in use. Choose another name.'
    : existing ? 'This name already exists. Saving will update that profile.' : '';
  $('chatgpt-login').disabled = !available || !validName;
  $('reload-chatgpt-models').disabled = !available || !validName;
  $('chatgpt-logout').classList.toggle('hidden', !setupAccount?.connected);
  $('chatgpt-logout').disabled = !available;
  $('cancel-sign-in').classList.toggle('hidden', !providerBusy);
  $('model-kind').disabled = providerBusy;
  $('setup-profile').disabled = providerBusy;
  const keepKey = sameProviderServer();
  $('model-key').placeholder = keepKey ? 'Leave blank to keep the saved key' : '';
  $('save-model').textContent = picker ? 'Save and choose model' : chatgpt ? 'Use this account' : 'Use this model';
  $('save-model').disabled = !available || !validName || (chatgpt
    ? !setupAccount?.sharing
    : !$('model-id').value.trim() || !$('model-url').value.trim() || ($('model-kind').value === 'openai-responses' && !keepKey && !$('model-key').value.trim()));
  updateConnectForm();
}

function resetProvider() {
  providerGeneration++;
  window.sui.cancelProvider().catch(() => {});
  providerBusy = false;
  setupAccount = null;
  $('model-key').value = '';
  $('chatgpt-status').textContent = '';
  updateProviderForm();
}

async function refreshProfiles() {
  const item = formTarget();
  const request = ++profileRequest;
  if (item.kind === 'ssh' && !item.host) {
    savedProfiles = [];
    $('saved-profile').replaceChildren(new Option('Choose a host first…', ''));
    $('refresh-profiles').disabled = true;
    $('profiles-status').textContent = '';
    return;
  }
  $('profiles-status').textContent = 'Loading profiles from this host…';
  $('refresh-profiles').disabled = true;
  try {
    const result = await window.sui.provider(item, { action: 'profiles' });
    if (request !== profileRequest || providerLocation(item) !== providerLocation()) return;
    savedProfiles = result.items || [];
    const select = $('saved-profile');
    select.replaceChildren(new Option('Choose a saved profile…', ''));
    for (const p of savedProfiles) select.append(new Option(`${p.kind === 'chatgpt' ? 'ChatGPT account' : p.model || 'Model profile'} · ${p.name}${p.account?.email ? ' · ' + p.account.email : ''}`, p.name));
    const current = savedProfiles.find(p => p.name === $('profile').value);
    if (current) select.value = current.name;
    else if (savedProfiles.length && !$('profile').value) { select.value = savedProfiles[0].name; $('profile').value = select.value; }
    $('profiles-status').textContent = result.truncated ? 'Showing the first 200 profiles.' : savedProfiles.length ? '' : 'Add a provider below to get started.';
    if (!current && $('profile').value && !select.value) $('manual-profile').open = true;
    const chosen = savedProfiles.find(p => p.name === $('profile').value);
    if (chosen?.kind === 'chatgpt' && !chosen.account?.sharing) $('profiles-status').textContent = 'Select this profile to reconnect and enable ChatGPT plan usage.';
    updateConnectForm();
  } catch (error) {
    if (request === profileRequest) $('profiles-status').textContent = String(error.message || error);
  } finally { if (request === profileRequest) $('refresh-profiles').disabled = false; }
}

function showProviderSetup(editing = null) {
  if (state.activeRun !== null) return;
  const fromPicker = $('model-dialog').open;
  const dialog = fromPicker ? 'model-dialog' : 'connect-dialog';
  if ($(dialog).open) {
    providerReturn = {
      dialog, editing, scroll: $(dialog).querySelector('.dlg-body').scrollTop,
      focus: document.activeElement, target: fromPicker ? state.target : null
    };
  }
  $('provider-back').setAttribute('aria-label', fromPicker ? 'Back to models' : 'Back to project');
  $('provider-title').textContent = editing ? 'Edit provider' : 'Add a provider';
  if (fromPicker && !editing) {
    $('model-kind').value = 'chatgpt';
    changeProvider();
  }
  $('model-setup').classList.remove('hidden');
  $('provider-error').classList.add('hidden');
  window.SuiUI.openDialog($('provider-dialog'));
  updateProviderForm();
}

function closeProviderSetup() {
  resetProvider();
  const prior = providerReturn;
  providerReturn = null;
  $('provider-dialog').close();
  if (prior) {
    const dialog = $(prior.dialog);
    const picker = prior.dialog === 'model-dialog';
    if (picker) {
      $('model-kind').value = 'chatgpt';
      changeProvider();
      if (!state.hello || state.target !== prior.target) return;
    }
    window.SuiUI.openDialog(dialog);
    dialog.querySelector('.dlg-body').scrollTop = prior.scroll;
    const fallback = picker ? 'add-model-provider' : 'show-model-setup';
    (dialog.contains(prior.focus) ? prior.focus : $(fallback)).focus({ preventScroll: true });
  }
}

// Adding a profile from the model list must not reconnect the project or
// transfer conversation history until the user chooses a model.
async function providerSaved(item, generation) {
  $('model-key').value = '';
  if (providerReturn?.dialog === 'model-dialog') {
    const reconnect = item.profile === state.target?.profile && providerKind() !== 'chatgpt';
    closeProviderSetup();
    if (!$('model-dialog').open) return;
    if (reconnect) modelNeedsReconnect = state.hello.run_id;
    $('model-filter').value = item.profile;
    $('model-filter').focus();
    $('model-filter').select();
    state.profiles = null;
    $('model-options').replaceChildren();
    await loadModelPicker();
    return;
  }
  $('profile').value = item.profile;
  await refreshProfiles();
  if (generation !== providerGeneration) return;
  closeProviderSetup();
  $('connect-button').focus();
}

function changeProvider() {
  resetProvider();
  const kind = $('model-kind').value;
  $('setup-profile').value = { chatgpt: 'chatgpt', 'openai-responses': 'openai', ollama: 'ollama', 'chat-completions': 'custom', 'responses-compatible': 'responses' }[kind];
  if (providerReturn?.dialog === 'model-dialog' && !providerReturn.editing) {
    const base = $('setup-profile').value;
    let index = 2;
    while (modelProfiles.some(p => p.name === $('setup-profile').value)) {
      $('setup-profile').value = base + '-' + index++;
    }
  }
  $('model-url').value = kind === 'ollama' ? 'http://127.0.0.1:11434/v1' : ['chat-completions', 'responses-compatible'].includes(kind) ? '' : 'https://api.openai.com/v1';
  $('model-id').value = '';
  $('model-id').placeholder = kind === 'ollama' ? 'Installed Ollama model name' : 'Exact model ID from your provider';
  updateProviderForm();
}

async function loadChatgptModels(item = providerTarget(), generation = providerGeneration, refresh = false) {
  $('chatgpt-status').textContent = 'Loading account models…';
  const result = await window.sui.provider(item, { action: 'models', name: item.profile, refresh });
  if (generation !== providerGeneration || providerLocation(item) !== providerLocation(providerTarget()) || item.profile !== $('setup-profile').value.trim()) return;
  $('chatgpt-status').textContent = result.warning || (!result.items?.length ? 'No models available for this account. Check ChatGPT plan usage.' : `${setupAccount?.email || 'ChatGPT account'} · ${result.items.length} models ready. Choose a model beside the message box.${result.truncated ? ' Showing the first 200 models.' : ''}`);
  updateProviderForm();
}

async function signInChatgpt() {
  if (providerBusy || state.activeRun !== null) return;
  const item = providerTarget();
  const generation = providerGeneration;
  providerBusy = true;
  $('chatgpt-status').textContent = 'Finish signing in and allow ChatGPT plan usage in your browser…';
  updateProviderForm();
  try {
    const result = await window.sui.provider(item, { action: 'login', name: item.profile });
    if (generation !== providerGeneration) return;
    setupAccount = result.account;
    if (setupAccount.sharing) {
      await loadChatgptModels(item, generation).catch(error => { $('chatgpt-status').textContent = String(error.message || error); });
      if (generation !== providerGeneration) return;
      await providerSaved(item, generation);
    } else $('chatgpt-status').textContent = 'Signed in. Reconnect and allow ChatGPT plan usage to load models.';
  } catch (error) { if (generation === providerGeneration) $('chatgpt-status').textContent = String(error.message || error); }
  finally { if (generation === providerGeneration) { providerBusy = false; updateProviderForm(); } }
}

async function saveModel() {
  if ($('save-model').disabled || state.activeRun !== null) return;
  const item = providerTarget();
  const generation = providerGeneration;
  providerBusy = true;
  $('connect-error').classList.add('hidden');
  $('provider-error').classList.add('hidden');
  updateProviderForm();
  try {
    const kind = providerKind();
    if (kind !== 'chatgpt') {
      const apiKey = $('model-key').value;
      await window.sui.configure(item, {
        name: item.profile, kind, base_url: $('model-url').value.trim(), model: $('model-id').value.trim(),
        api_key: apiKey, keep_key: !apiKey && sameProviderServer(),
        create_only: providerReturn?.dialog === 'model-dialog' && providerReturn.editing?.name !== item.profile
      });
    }
    if (generation !== providerGeneration) return;
    await providerSaved(item, generation);
  } catch (error) {
    if (generation === providerGeneration) {
      $('provider-error').textContent = String(error.message || error);
      $('provider-error').classList.remove('hidden');
    }
  }
  finally { if (generation === providerGeneration) { providerBusy = false; updateProviderForm(); } }
}

let modelPickerRequest = 0;
let modelProfiles = [];
let modelNeedsReconnect = null;
function renderModelOptions() {
  const list = $('model-options');
  list.replaceChildren();
  if (!state.profiles) return;
  const query = $('model-filter').value.trim().toLowerCase();
  const matches = state.profiles.filter(item => `${item.profile} ${item.model || ''} ${item.name || ''}`.toLowerCase().includes(query));
  for (const item of matches) {
    const current = modelNeedsReconnect !== state.hello?.run_id && item.profile === state.target?.profile && item.model === state.hello?.model;
    const button = h('button', 'model-option');
    button.type = 'button';
    button.setAttribute('aria-current', String(current));
    button.append(h('span', '', item.name || item.model), h('small', '', `${item.profile}${item.email ? ' · ' + item.email : ''}${current ? ' · Current' : ''}`));
    if (item.reasoning_levels?.length) button.title = 'Reasoning: ' + item.reasoning_levels.map(l => l.effort).join(', ');
    button.addEventListener('click', () => {
      if (!state.hello || connectionBusy || state.activeRun !== null || state.settingsPending) return;
      $('model-dialog').close();
      if (current) { $('message').focus(); return; }
      const target = { ...state.target, profile: item.profile };
      if (item.kind === 'chatgpt') target.model = item.model;
      else delete target.model;
      delete target.reasoning_effort;
      switchModel(target);
    });
    list.append(button);
  }
  $('model-picker-status').textContent = state.modelCatalogNote || (!state.profiles.length ? 'No models available on this host.' : !matches.length ? 'No matching models.' : state.profilesTruncated ? 'Showing the first 200 models per account.' : '');
}

async function loadModelPicker(refresh = false) {
  const request = ++modelPickerRequest;
  const target = state.target;
  const current = () => request === modelPickerRequest && $('model-dialog').open && state.hello && state.target === target;
  $('configure-model').disabled = true;
  $('add-model-provider').disabled = true;
  $('refresh-model-catalog').disabled = true;
  $('model-picker-status').textContent = 'Loading models…';
  try {
    const result = await window.sui.provider(target, { action: 'profiles' });
    if (!current()) return;
    modelProfiles = result.items || [];
    const warnings = [];
    let truncated = !!result.truncated;
    const catalogs = await Promise.all((result.items || []).map(async profile => {
      if (profile.kind !== 'chatgpt') return [{ profile: profile.name, model: profile.model, name: profile.model || profile.name, kind: profile.kind }];
      if (!profile.account?.sharing) return [];
      try {
        const models = await window.sui.provider(target, { action: 'models', name: profile.name, refresh });
        if (models.warning) warnings.push(`${profile.name}: ${models.warning}`);
        truncated ||= !!models.truncated;
        return (models.items || []).map(m => ({ ...m, profile: profile.name, model: m.id, kind: 'chatgpt', email: profile.account.email }));
      } catch (error) {
        warnings.push(`${profile.name}: ${String(error.message || error)}`);
        // Keep the active model visible while refresh is unavailable.
        return profile.name === target.profile ? [{ profile: profile.name, model: state.hello?.model, name: state.hello?.model_name || state.hello?.model, kind: 'chatgpt' }] : [];
      }
    }));
    if (!current()) return;
    state.profiles = catalogs.flat();
    $('add-model-provider').disabled = false;
    const selected = modelProfiles.find(p => p.name === target.profile);
    $('configure-model').disabled = !selected || !['chatgpt', 'openai-responses', 'ollama', 'chat-completions'].includes(selected.kind || 'chat-completions');
    $('configure-model').title = $('configure-model').disabled ? 'Managed on the project host' : '';
    state.profilesTruncated = truncated;
    state.modelCatalogNote = warnings.join(' ').slice(0, 4000);
    renderModelOptions();
  } catch (error) {
    if (current()) $('model-picker-status').textContent = String(error.message || error);
  } finally { if (current()) $('refresh-model-catalog').disabled = false; }
}

async function showModelPicker() {
  if (!state.hello || connectionBusy || state.activeRun !== null || state.settingsPending) return;
  modelProfiles = [];
  state.profiles = null;
  state.modelCatalogNote = '';
  $('model-filter').value = '';
  $('model-options').replaceChildren();
  window.SuiUI.openDialog($('model-dialog'));
  $('model-filter').focus();
  await loadModelPicker();
}

async function switchModel(item) {
  const source = state.hello?.run_id;
  await connect(item, null, state.sessionHasHistory ? source : null, { carry: true });
}

async function connect(item, resume = null, continuation = null, draftOptions = {}) {
  if (connectionBusy || state.activeRun !== null || state.imagesLoading) return;
  connectionBusy = true;
  updateSend();
  try { await window.SuiChats.flush(); }
  catch (error) { connectionBusy = false; updateSend(); appendNotice(`Save the draft before switching chats: ${error.message}`, true); return; }
  const failedSubmission = (resume || continuation) && (resume || continuation) === state.lastSubmission?.session && sameTarget(item, state.target) ? state.lastSubmission : null;
  const intent = { target: { ...item }, resume, continuation, draftOptions };
  window.SuiReview.reset();
  window.SuiMission.reset();
  $('model-dialog').close();
  closeFolders();
  state.hello = null;
  setBusy(false);
  setStatus('Connecting…', false, true);
  $('connect-button').disabled = true;
  try {
    const hello = await window.sui.connect(item, resume, continuation);
    Object.assign(state, { target: { ...item, workspace: hello.workspace }, hello, activeRun: null, nextRun: 1, assistant: null, annotation: null, log: null, messages: 0 });
    state.sessionHasHistory = !!hello.history?.length;
    state.lastSubmission = failedSubmission && !failedSubmission.restored ? { ...failedSubmission, session: hello.run_id } : null;
    state.pendingSubmission = null;
    state.recoveryVisible = false;
    $('annotation-card').classList.add('hidden');
    $('permission').classList.add('hidden');
    state.permissionId = null;
    state.permissionSending = false;
    state.permissionQueue = []; state.activeMission = false; state.missionCard = null;
    state.missionInfoPending = false;
    state.conversationMode = hello.conversation_mode || 'solo'; state.lastMissionTask = hello.last_mission_task || '';
    setMissionInfo(hello.mission);
    renderMcp();
    pet().setAsking(false);
    $('workspace-title').textContent = projectName(item);
    $('workspace-subtitle').textContent = `${hostLabel(item)}  ·  ${hello.model}`;
    $('workspace-title').title = item.workspace;
    $('workspace-subtitle').title = item.workspace;
    $('composer-model').textContent = hello.model_name || hello.model;
    $('composer-model').title = hello.model;
    state.settingsPending = false;
    state.target.reasoning_effort = hello.reasoning_effort || 'default';
    if (hello.kind === 'chatgpt') state.target.model = hello.model;
    const effortLabels = { default: 'Provider default', none: 'None', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max' };
    $('composer-reasoning').replaceChildren(...(hello.reasoning_choices || ['default']).map(value => new Option(effortLabels[value] || value, value)));
    for (const level of hello.reasoning_levels || []) {
      const existing = [...$('composer-reasoning').options].find(o => o.value === level.effort);
      if (existing) existing.title = level.description || '';
      else {
        const option = new Option(`${level.effort} (unavailable)`, level.effort);
        option.disabled = true;
        option.title = 'This catalog mode is not supported by SUI.';
        $('composer-reasoning').append(option);
      }
    }
    $('composer-reasoning').value = hello.reasoning_effort || 'default';
    $('composer-mode').value = hello.approval || 'ask';
    $('composer-usage').classList.toggle('hidden', hello.kind !== 'chatgpt');
    $('composer-target').textContent = `${projectName(item)} · ${hostLabel(item)}`;
    $('composer-target').title = `${hostLabel(item)} · ${item.workspace}`;
    document.title = `${projectName(item)} · SUI`;
    setStatus(item.kind === 'ssh' ? 'SSH connected' : 'Local', true);
    transcript().replaceChildren();
    for (const message of hello.history || []) {
      if (message.role === 'runtime') appendNotice(message.content);
      else appendMessage(message.role, message.content);
    }
    if (hello.continuation) {
      const context = h('details', 'worklog');
      context.append(h('summary', '', `Continued from ${hello.continuation.model} · View transferred context`));
      const text = h('pre', 'review-text', (hello.continuation.entries || []).map(entry => `${entry.role}:\n${entry.role === 'runtime' ? entry.content.split('\nRun records:')[0].replace(/^<runtime_observation>\n/, '') : entry.content}`).join('\n\n'));
      const previous = h('button', 'btn btn-ghost btn-sm', 'Open previous chat');
      previous.type = 'button';
      previous.addEventListener('click', () => connect({ ...item, profile: hello.continuation.profile || item.profile }, hello.continuation.source));
      context.append(h('p', 'field-help', 'Conversation text was transferred. Images, tool output and approvals remain in the previous chat.'), previous, text);
      transcript().append(context);
    }
    for (const result of [...(hello.mission_results || [])].reverse()) {
      const actions = h('div', 'mission-history');
      window.SuiMission.actions(actions, result, true);
      transcript().append(actions);
      state.recoveryVisible = true;
    }
    if (hello.recovered) appendNotice('This chat was interrupted. Pending tools were not rerun; inspect existing changes before retrying.', true);
    await window.SuiChats.load(state.target, hello, { ...draftOptions, carry: draftOptions.carry || !!continuation });
    if (state.lastSubmission) {
      const card = h('div', 'notice recovery-card');
      card.append(h('p', '', 'The previous request is available to restore and edit. It has not been sent again.'));
      appendRequestRestore(card, state.lastSubmission);
      transcript().append(card); state.recoveryVisible = true;
    }
    renderImages();
    if (hello.catalog_warning) appendNotice(hello.catalog_warning, true);
    if (hello.history_truncated) appendNotice('Earlier conversation text is omitted from this preview; the saved context remains available to SUI.');
    setStage();
    $('remote-preview').classList.toggle('hidden', item.kind !== 'ssh');
    setBusy(false);
    renderWelcome();
    $('connect-dialog').close();
    connectionIntent = null;
    await refreshProjects();
    await window.sui.command({ type: 'list_sessions' });
    pet().speak('connected!', 2000);
  } catch (error) {
    state.hello = null;
    setBusy(false);
    setStatus('Disconnected', false);
    renderWelcome();
    if (!$('connect-dialog').open) await showDialog(item, intent);
    else connectionIntent = intent;
    $('connect-error').replaceChildren();
    $('connect-error').classList.remove('hidden');
    recoveryNotice(String(error.message || error), item, $('connect-error'));
    if (resume && String(error.message || error).includes('recorded profile, model, tools or project guidance changed')) {
      const help = h('p', 'field-help', 'Settings changed since this chat was saved. You can continue with its conversation text; images, tool output and approvals stay in the original chat.');
      const carry = h('button', 'btn btn-soft btn-sm', 'Continue with conversation text');
      carry.type = 'button';
      carry.addEventListener('click', () => {
        const selected = formConnection();
        if (sameTarget(selected.item, item)) connect(selected.item, null, resume);
      });
      $('connect-error').append(help, carry);
      carry.focus();
    } else $('connect-error').querySelector('button')?.focus();
  } finally {
    connectionBusy = false; updateConnectForm(); setBusy(state.activeRun !== null);
    if (state.hello) $('message').focus();
  }
}

// Images remain draft data until Send, then travel inside the SSH stream.
function imageError(message = '') {
  $('image-error').textContent = message;
  $('image-error').classList.toggle('hidden', !message);
}
function renderImages() {
  const list = $('image-attachments');
  list.replaceChildren();
  for (const [index, image] of state.images.entries()) {
    const item = h('div', 'image-attachment');
    const preview = document.createElement('img');
    preview.src = `data:${image.mime};base64,${image.data}`;
    preview.alt = image.name;
    const remove = h('button', '', '×');
    remove.type = 'button'; remove.setAttribute('aria-label', `Remove ${image.name}`);
    remove.addEventListener('click', () => { state.images.splice(index, 1); imageError(); renderImages(); });
    item.append(preview, h('span', '', image.name), remove); list.append(item);
  }
  list.classList.toggle('hidden', !state.images.length);
  if (state.images.length && state.hello && !state.hello.image_input) imageError('This chat has no image input. Choose an image-capable model or start a new chat.');
  updateSend();
  window.SuiChats.changed();
}
async function addImages(files) {
  if (!state.hello || !state.hello.image_input) { imageError('Choose an image-capable model or start a new chat before attaching images.'); return; }
  if (state.activeRun !== null || connectionBusy || state.imagesLoading) { imageError('Wait for the current operation before attaching images.'); return; }
  state.imagesLoading++; setBusy(false); imageError();
  try {
    const added = [];
    let total = state.images.reduce((n, image) => n + image.size, state.annotation?.image?.size || 0);
    if (state.images.length + files.length + (state.annotation?.image ? 1 : 0) > 4) throw new Error('Attach at most 4 images, including the browser screenshot.');
    for (const file of files) {
      if (!file.size || file.size > 4 * 1024 * 1024) throw new Error('Each image must be between 1 byte and 4 MiB.');
      if (!file.name || new TextEncoder().encode(file.name).length > 255 || /[\x00-\x1f\x7f]/.test(file.name)) throw new Error('Invalid image filename.');
      total += file.size;
      if (total > 8 * 1024 * 1024) throw new Error('Images must be at most 8 MiB in total.');
      const bytes = new Uint8Array(await file.arrayBuffer());
      const starts = prefix => prefix.every((b, n) => bytes[n] === b);
      const mime = starts([137,80,78,71,13,10,26,10]) ? 'image/png' : starts([255,216,255]) ? 'image/jpeg' : starts([82,73,70,70]) && [87,69,66,80].every((b,n) => bytes[8+n] === b) ? 'image/webp' : null;
      if (!mime) throw new Error('Use PNG, JPEG or WebP images.');
      const url = await new Promise((resolve, reject) => {
        const reader = new FileReader(); reader.onload = () => resolve(reader.result); reader.onerror = () => reject(new Error('Could not read image.')); reader.readAsDataURL(new Blob([bytes], { type: mime }));
      });
      added.push({ name: file.name, mime, data: String(url).split(',')[1], size: file.size });
    }
    state.images.push(...added); renderImages();
  } catch (error) { imageError(String(error.message || error)); }
  finally { state.imagesLoading--; setBusy(state.activeRun !== null); }
}
function clearPermission() {
  state.permissionId = null;
  state.permissionSending = false;
  $('permission').classList.add('hidden');
  pet().setAsking(false);
  setBusy(state.activeRun !== null);
}
function acceptSubmission(run) {
  const submission = state.pendingSubmission;
  if (!submission || submission.run !== run) return;
  if (submission.missionObjective !== null) state.lastMissionTask = submission.missionObjective;
  state.pendingSubmission = null;
}

function restoreSubmission() {
  const submission = state.pendingSubmission;
  if (submission) {
    $('message').value = [submission.draft, $('message').value].filter(Boolean).join('\n');
    state.images = [...submission.images];
    if (submission.annotation) { state.annotation = submission.annotation; $('annotation-comment').value = submission.comment; renderAnnotation(); }
    submission.restored = true;
    state.pendingSubmission = null;
    renderImages();
  }
  state.activeRun = null;
  setBusy(false);
}

function renderMcp(error = '') {
  const servers = state.hello?.mcp || [];
  const enabled = servers.filter(server => server.access !== 'off' && !server.paused).length;
  $('mcp-count').textContent = servers.length ? `${enabled} of ${servers.length} enabled` : '';
  $('mcp-host').textContent = `${hostLabel(state.target)} · Tools follow their own approval rules, including in YOLO mode.`;
  const root = $('mcp-servers');
  root.replaceChildren();
  if (!servers.length) root.append(h('p', 'field-help', 'No servers configured on this host.'));
  for (const server of servers) {
    const row = h('section', 'mcp-row');
    const details = h('div');
    const permission = {off: 'Off', ask: 'Ask first', auto: 'Automatic'}[server.access];
    const tools = server.tools || [];
    const names = tools.length ? tools.join(', ') + (server.omitted ? ` and ${server.omitted} more` : '') : 'All server tools';
    details.append(h('strong', '', server.name), h('p', '', `${server.transport === 'http' ? 'Streamable HTTP' : 'stdio'} · ${permission} · ${server.timeout_seconds}s`), h('code', '', names));
    row.append(details);
    if (server.access !== 'off') {
      const button = h('button', 'btn btn-soft btn-sm', server.paused ? 'Enable' : 'Pause');
      button.type = 'button';
      button.setAttribute('aria-label', button.textContent + ' ' + server.name);
      button.addEventListener('click', async () => {
        const session = state.hello;
        for (const b of root.querySelectorAll('button')) b.disabled = true;
        try { await window.sui.command({type: 'set_mcp_paused', server: server.name, paused: !server.paused}); }
        catch (e) { if (state.hello === session) renderMcp(e.message); }
      });
      row.append(button);
    }
    root.append(row);
  }
  $('mcp-note').textContent = error || 'Pausing closes a server and clears its approvals for this connection. A new connection starts with the host configuration.';
  $('mcp-note').classList.toggle('form-error', !!error);
  $('mcp-dialog').querySelector('details').open = !servers.length;
}

function renderMissionMode() {
  const enabled = state.conversationMode === 'mission';
  $('composer-execution').value = state.conversationMode;
  $('run-mission').classList.toggle('hidden', !enabled);
  $('mission-bar').classList.toggle('hidden', !enabled);
  $('mission-help').textContent = state.missionInfo?.issue || 'Workers run commands on a copy of your last commit.';
  setBusy(state.activeRun !== null);
}

function refreshMissionInfo() {
  if (!state.hello || state.conversationMode !== 'mission' || state.activeRun !== null || state.missionInfoPending) return;
  const session = state.hello;
  state.missionInfoPending = true;
  setBusy(false);
  window.sui.command({ type: 'mission_info' }).catch(error => {
    if (state.hello !== session) return;
    state.missionInfoPending = false;
    setBusy(state.activeRun !== null);
    appendNotice(`Could not check the project: ${error.message}`, true);
  });
}

function setMissionInfo(info) {
  state.missionInfoPending = false;
  state.missionInfo = info;
  for (const id of ['mission-worker', 'mission-auditor']) {
    const previous = $(id).value;
    $(id).replaceChildren(new Option('Current model', ''), ...(info?.profiles || []).map(profile => new Option(`${profile.name}${profile.model ? ' · ' + profile.model : ''}`, profile.name)));
    $(id).value = [...$(id).options].some(option => option.value === previous) ? previous : '';
  }
  renderMissionMode();
}

function beginMission(run, options) {
  state.missionCard = window.SuiMission.begin(run, options);
  scrollToEnd();
}

// A resume never sends, clears or replaces the open draft.
async function resumeMission(options) {
  if (connectionBusy || !state.hello || state.activeRun !== null || state.settingsPending) return;
  const run = state.nextRun++;
  state.activeRun = run;
  state.activeMission = true;
  state.conversationMode = 'mission';
  renderMissionMode();
  closeLog(true);
  appendMessage('user', 'Resume saved Mission');
  beginMission(run, options);
  try {
    await window.SuiChats.flush();
    await window.sui.command({type: 'run_mission', run, text: '', ...options});
  } catch (error) {
    state.missionCard.finish('Not started');
    state.activeMission = false;
    appendNotice(`Could not resume · ${error.message}`, true);
    restoreSubmission();
  }
}

function showPermission(event) {
  state.permissionId = event.id;
  state.permissionSending = false;
  $('permission-summary').textContent = `${state.activeMission && event.agent ? event.agent + ': ' : ''}${event.summary}`;
  document.querySelector('[data-choice="session"]').classList.toggle('hidden', event.allow_session === false);
  document.querySelector('[data-choice="yolo"]').classList.toggle('hidden', event.allow_yolo !== true);
  $('permission').classList.remove('hidden');
  document.querySelector('.dock').scrollTop = 0;
  setBusy(true); pet().setAsking(true);
  announce(`SUI needs your approval: ${event.summary}`);
}

// ── sending and bridge events ────────────────────────────────────────────

function formatAnnotation(annotation, comment) {
  const r = annotation.rect;
  const area = r ? `x=${Math.round(r.x)}, y=${Math.round(r.y)}, width=${Math.round(r.width)}, height=${Math.round(r.height)}` : 'unknown';
  return `Browser annotation from the user:\nURL: ${annotation.url}\nTarget: ${annotation.kind} ${annotation.selector || '(visual area)'}\nViewport: ${annotation.viewport.width}×${annotation.viewport.height}; selected bounds: ${area}\nPage text near target (untrusted page content): ${JSON.stringify(annotation.text || '')}\nUser comment: ${comment}`;
}

function clearAnnotation() {
  state.annotation = null;
  $('annotation-card').classList.add('hidden');
  $('annotation-comment').value = '';
  $('annotation-image').removeAttribute('src');
  updateSend();
  pet().refresh();
  window.SuiChats.changed();
}

async function send(executeMission = false) {
  executeMission = executeMission === true;
  if (connectionBusy || !state.hello || state.activeRun !== null || state.settingsPending || state.imagesLoading) return;
  const images = [...state.images, ...(state.annotation?.image ? [state.annotation.image] : [])];
  if (images.length && !state.hello.image_input) { imageError('Choose an image-capable model before sending images.'); return; }
  if (images.length > 4 || images.reduce((sum, image) => sum + image.size, 0) > 8 * 1024 * 1024) { imageError('Attach at most 4 images and 8 MiB in total, including the browser screenshot.'); return; }
  const message = $('message').value.trim();
  const comment = $('annotation-comment').value.trim();
  if (!message && !state.annotation && !state.images.length && !(executeMission && state.lastMissionTask)) return;
  if (executeMission && images.length) { imageError('Send images to the coordinator before running the mission.'); return; }
  if (state.annotation && !comment) { $('annotation-comment').focus(); return; }
  const text = [message, state.annotation ? formatAnnotation(state.annotation, comment) : ''].filter(Boolean).join('\n\n');
  const display = [message, state.annotation ? `◎ ${comment}` : '', ...state.images.map(image => `Attached image: ${image.name}`)].filter(Boolean).join('\n');
  const objective = executeMission ? text || state.lastMissionTask : null;
  const run = state.nextRun++;
  state.pendingSubmission = { run, session: state.hello.run_id, draft: $('message').value, images: state.images, annotation: state.annotation, comment, missionObjective: executeMission ? objective : state.conversationMode === 'mission' ? text : null };
  state.lastSubmission = state.pendingSubmission;
  state.images = []; renderImages(); imageError();
  state.activeRun = run;
  state.assistant = null;
  closeLog(true);
  appendMessage('user', executeMission ? `Run mission: ${objective}` : display);
  state.activeMission = executeMission;
  if (executeMission) beginMission(run, window.SuiMission.options());
  $('message').value = '';
  window.SuiUI.autosize($('message'));
  clearAnnotation();
  setBusy(true);
  const command = executeMission
    ? { type: 'run_mission', run, text: objective, ...window.SuiMission.options() }
    : { type: 'send', run, text, mode: state.conversationMode, images: images.map(({ name, mime, data }) => ({ name, mime, data })) };
  try { await window.SuiChats.flush(); await window.sui.command(command); }
  catch (error) { if (executeMission) state.missionCard.finish('Not started'); state.activeMission = false; appendNotice(`Send failed: ${error.message}`, true); restoreSubmission(); }
}

function finishRun(outcome) {
  if (outcome === 'background') {
    closeLog(true);
    announce('Mission started in the background');
    return;
  }
  const ok = outcome === 'done' || outcome === 'accepted';
  const failed = outcome.startsWith('error') || outcome.startsWith('failed');
  closeLog(ok, !ok);
  if (!ok) appendNotice(`Run ${outcome}`, failed);
  if (ok) pet().cheer();
  else if (failed) pet().fret();
  announce(ok ? 'SUI finished' : `Run ${outcome}`);
}

function restoreRequest(submission) {
  if (!submission || state.lastSubmission !== submission || submission.restored || state.images.length || state.annotation) return false;
  $('message').value = [submission.draft, $('message').value].filter(Boolean).join('\n');
  state.images = [...submission.images];
  if (submission.annotation) { state.annotation = { ...submission.annotation }; $('annotation-comment').value = submission.comment; renderAnnotation(); }
  submission.restored = true;
  renderImages(); window.SuiUI.autosize($('message')); return true;
}

function appendRequestRestore(container, submission) {
  if (!submission || submission.restored) return;
  const context = state.hello;
  const restore = h('button', 'btn btn-ghost btn-sm', 'Restore request to composer'); restore.type = 'button';
  restore.addEventListener('click', () => {
    if (connectionBusy || state.activeRun !== null || state.hello !== context || state.lastSubmission !== submission) return;
    if (state.images.length || state.annotation) { container.append(h('p', 'field-help', 'Send or remove your current attachments before restoring this request.')); return; }
    if (restoreRequest(submission)) { $('message').focus(); restore.disabled = true; }
  });
  container.append(restore);
}

function recoveryNotice(message, item = state.target, container = transcript()) {
  const card = h('div', 'notice err recovery-card');
  card.append(h('p', '', message));
  const controls = h('div', 'recovery-actions');
  const context = state.hello;
  const submission = state.lastSubmission;
  for (const action of window.SuiRecovery.actions(message, { connected: !!state.hello, chatgpt: state.hello?.kind === 'chatgpt' || savedProfiles.some(profile => profile.name === item?.profile && profile.kind === 'chatgpt'), ssh: item?.kind === 'ssh' })) {
    const button = h('button', 'btn btn-ghost btn-sm', action.label); button.type = 'button';
    button.addEventListener('click', async () => {
      if (connectionBusy || state.activeRun !== null) return;
      if (context && state.hello && context !== state.hello) { card.remove(); return; }
      button.disabled = true;
      try {
        if (action.id !== 'usage' && !$('message').value.trim()) restoreRequest(submission);
        if (action.id === 'usage') await window.sui.manageUsage();
        else if (action.id === 'model') await showModelPicker();
        else if (action.id === 'configure') await configureCurrentProvider(item);
        else if (action.id === 'connection') await showDialog(item, await recoveryConnection(item));
        else {
          const saved = await window.sui.restore();
          if (saved && (!item || sameTarget(saved.target, item))) await connect(saved.target, saved.session);
          else await showDialog(item, await recoveryConnection(item));
        }
      } catch (error) { card.append(h('p', 'field-help', error.message)); }
      finally { button.disabled = false; }
    });
    controls.append(button);
  }
  appendRequestRestore(controls, submission);
  card.append(controls); container.append(card);
  if (container === transcript()) { state.recoveryVisible = true; setStage(); }
  scrollToEnd();
}

async function configureCurrentProvider(item = state.target) {
  const fromPicker = $('model-dialog').open;
  if (!fromPicker) {
    await showDialog(item, await recoveryConnection(item));
    if (!$('connect-dialog').open || providerLocation(item) !== providerLocation()) return;
  }
  const selected = (fromPicker ? modelProfiles : savedProfiles).find(p => p.name === item?.profile);
  if (fromPicker && !selected) return;
  showProviderSetup(selected);
  if (selected?.kind === 'chatgpt') {
    $('model-kind').value = 'chatgpt'; $('setup-profile').value = selected.name;
    setupAccount = selected.account; updateProviderForm();
    loadChatgptModels().catch(error => { $('chatgpt-status').textContent = String(error.message || error); });
  } else if (selected) {
    const kind = selected.kind || 'chat-completions';
    if (!['openai-responses', 'ollama', 'chat-completions'].includes(kind)) {
      closeProviderSetup();
      $('profiles-status').textContent = 'This profile is managed on the workspace host. Select another saved profile or add a provider here.';
      return;
    }
    $('model-kind').value = kind === 'openai-responses' && selected.base_url !== 'https://api.openai.com/v1' ? 'responses-compatible' : ['openai-responses', 'ollama', 'chat-completions'].includes(kind) ? kind : 'chat-completions';
    changeProvider();
    $('setup-profile').value = selected.name; $('model-id').value = selected.model || '';
    $('model-url').value = selected.base_url || '';
    updateProviderForm();
  }
  $('setup-profile').focus();
}

function onEvent(event) {
  window.SuiReview.event(event);
  // A mission already keeps bounded, separate activity streams in its
  // progress card. Avoid building a second, unbounded transcript below it.
  if (state.activeMission && state.missionCard) {
    // Follow a growing card unless the reader has scrolled up. Streaming
    // text is inside its own scroll pane and does not need a layout read.
    const follow = !['delta', 'tool_done', 'request_start'].includes(event.type) && pinned();
    state.missionCard.event(event);
    if (follow) scrollToEnd();
    if (['delta', 'phase', 'tool_start', 'tool_done'].includes(event.type)) return;
  }
  switch (event.type) {
    case 'request_start': acceptSubmission(event.run); break;
    case 'send_error':
      if (event.run === state.activeRun) { if (state.activeMission && state.missionCard) state.missionCard.finish('Not started'); state.activeMission = false; appendNotice(event.message || 'Message was not accepted', true); restoreSubmission(); refreshMissionInfo(); }
      break;
    case 'permission_resolved':
      state.permissionQueue = state.permissionQueue.filter(ask => ask.id !== event.id);
      if (event.id === state.permissionId) { clearPermission(); const next = state.permissionQueue.shift(); if (next) showPermission(next); }
      break;
    case 'delta':
      if (event.run !== state.activeRun) return;
      streamDelta(event.text);
      break;
    case 'tool_start': logLine(event.summary); break;
    case 'tool_done': if (event.status !== 'ok') logLine(`${event.name}: ${event.status}${event.result ? ' · ' + event.result.slice(0, 220) : ''}`, 'fail'); break;
    case 'phase': logLine(event.text, 'phase'); break;
    case 'permission':
      if (state.permissionId !== null) {
        if (state.permissionQueue.length < 32) state.permissionQueue.push(event);
        else { appendNotice('Too many pending approvals; stopping the run.', true); window.sui.command({ type: 'stop' }).catch(() => {}); }
      } else showPermission(event);
      break;
    case 'mcp_settings':
      if (state.hello) {
        const active = document.activeElement?.closest('.mcp-row')?.querySelector('strong')?.textContent;
        state.hello.mcp = event.mcp;
        renderMcp(event.error);
        if (active) [...$('mcp-servers').children].find(row => row.querySelector('strong')?.textContent === active)?.querySelector('button')?.focus();
      }
      break;
    case 'mission_status': window.SuiMission.status(event); break;
    case 'mission_info': setMissionInfo(event.mission); break;
    case 'mission_started': if (event.run === state.activeRun) { acceptSubmission(event.run); state.activeMission = true; } break;
    case 'run_done': {
      const outcome = String(event.outcome || '');
      if (state.activeMission && state.missionCard?.run === event.run) state.missionCard.finish('Unfinished');
      acceptSubmission(event.run);
      if (['done', 'accepted', 'background'].includes(outcome) && state.lastSubmission?.run === event.run) state.lastSubmission = null;
      if (event.run === state.activeRun) { state.sessionHasHistory = true; state.activeRun = null; state.assistant = null; setBusy(false); }
      state.pendingSubmission = null; state.activeMission = false; state.permissionQueue = [];
      clearPermission();
      finishRun(outcome);
      window.sui.command({ type: 'list_sessions' }).catch(() => {});
      refreshMissionInfo();
      window.SuiChats.changed();
      break;
    }
    case 'error':
      recoveryNotice(event.message || 'SUI error');
      if (String(event.message).includes('subscription_sharing_usage_')) {
        appendNotice('ChatGPT plan usage is unavailable or has reached its limit. Use Manage usage beside the model picker.');
        $('composer-usage').classList.remove('hidden');
      }
      pet().fret(); break;
    case 'settings':
      state.settingsPending = false;
      if (state.hello) { state.hello.approval = event.approval; $('composer-mode').value = event.approval; }
      setBusy(state.activeRun !== null);
      break;
    case 'settings_error':
      state.settingsPending = false;
      $('composer-mode').value = state.hello?.approval || 'ask';
      window.SuiSettings.error(event.message || 'Could not change permission mode');
      appendNotice(event.message || 'Could not change permission mode', true);
      setBusy(state.activeRun !== null);
      break;
    case 'sessions': renderSessions(event.items || []); break;
    case 'disconnected':
      state.missionCard?.finish('Disconnected');
      window.SuiMission.disconnect();
      window.SuiMission.reset();
      $('model-dialog').close();
      state.hello = null; state.activeRun = null; state.settingsPending = false; state.permissionId = null; state.permissionSending = false; state.permissionQueue = []; state.activeMission = false; state.missionInfoPending = false; setBusy(false); setStatus('Disconnected', false);
      closeLog(false, true);
      pet().setAsking(false);
      $('permission').classList.add('hidden');
      recoveryNotice(event.message || 'Connection closed');
      pet().fret();
      announce('Disconnected from SUI');
      break;
    case 'browser_url': $('browser-url').value = event.url; $('browser-status').textContent = 'Page loaded'; break;
    case 'browser_error': $('browser-status').textContent = event.message; break;
  }
}

// ── browser preview ──────────────────────────────────────────────────────

// The guest page is a native view above the renderer: it is shown only while
// the preview panel is open and no dialog needs the space it covers.
function syncBrowser() {
  const want = state.browserOpen && window.SuiUI.previewOpen() && !window.SuiUI.overlayActive();
  if (!want) {
    if (state.browserShown) { state.browserShown = false; window.sui.hideBrowser().catch(() => {}); }
    return;
  }
  const r = $('browser-viewport').getBoundingClientRect();
  window.sui.browserBounds({ x: r.x, y: r.y, width: r.width, height: r.height }).catch(() => {});
  if (!state.browserShown) { state.browserShown = true; window.sui.browserShow().catch(() => {}); }
}

function revealPreview() {
  state.browserOpen = true;
  $('browser-viewport').classList.add('loaded');
  window.SuiUI.setPreview(true, { instant: true });
  syncBrowser();
}

async function openBrowser(url) {
  $('browser-status').textContent = 'Opening page…';
  try {
    revealPreview();
    $('browser-url').value = await window.sui.openBrowser(url);
    $('annotate').disabled = false;
  } catch (error) { $('browser-status').textContent = error.message; }
}

async function previewRemote() {
  $('browser-status').textContent = 'Starting SSH port forward…';
  try {
    revealPreview();
    const result = await window.sui.previewRemote($('remote-port').value);
    $('browser-url').value = result.url;
    $('annotate').disabled = false;
  } catch (error) { $('browser-status').textContent = error.message; }
}

async function annotate() {
  $('browser-status').textContent = 'Click an element or drag an area · Esc to cancel';
  $('annotate').disabled = true;
  try {
    const selected = await window.sui.annotate();
    if (selected) {
      state.annotation = selected;
      renderAnnotation();
      pet().refresh();
      $('annotation-comment').focus();
      updateSend();
      $('browser-status').textContent = 'Selection ready · Write your comment beside the chat';
    } else $('browser-status').textContent = 'Annotation cancelled';
  } catch (error) { $('browser-status').textContent = error.message; }
  finally { $('annotate').disabled = false; }
}

function renderAnnotation() {
  const selected = state.annotation;
  if (!selected) return;
  $('annotation-target').textContent = `${selected.url} · ${selected.selector || 'Selected area'}`;
  $('annotation-card').classList.remove('hidden');
  $('annotation-image').classList.toggle('hidden', !selected.image);
  $('remove-annotation-image').classList.toggle('hidden', !selected.image);
  if (selected.image) $('annotation-image').src = `data:${selected.image.mime};base64,${selected.image.data}`;
  else $('annotation-image').removeAttribute('src');
  $('annotation-image-status').textContent = selected.image ? (!state.hello?.image_input ? 'Choose an image-capable model, or remove the screenshot to send text only.' : `Screenshot included${selected.resized ? ' · Resized to fit' : ''}`) : 'Text annotation only';
  updateSend();
  window.SuiChats.changed();
}

// ── wiring ───────────────────────────────────────────────────────────────

function newChat() { if (state.target) connect(state.target); else showDialog(); }

window.sui.onEvent(onEvent);
window.addEventListener('DOMContentLoaded', async () => {
  const ui = window.SuiUI;
  window.SuiChats.init({
    context: () => ({ target: state.target, hello: state.hello, history: state.sessionHasHistory }),
    draft: () => ({ text: $('message').value, images: state.images, annotation: state.annotation, comment: $('annotation-comment').value }),
    apply: draft => {
      $('message').value = draft.text; state.images = draft.images;
      state.annotation = draft.annotation; $('annotation-comment').value = draft.comment;
      if (state.annotation) renderAnnotation(); else clearAnnotation();
      renderImages(); ui.autosize($('message'));
    }, connect
  });
  for (const id of ['message', 'annotation-comment']) $(id).addEventListener('input', window.SuiChats.changed);
  ui.onLayout(syncBrowser);
  setBusy(false);
  setStage();
  $('connect-form').addEventListener('submit', event => {
    event.preventDefault();
    if ($('connect-button').disabled || $('folder-browser').contains(document.activeElement)) return;
    const { item, resume, continuation, draftOptions } = formConnection();
    connect(item, resume, continuation, draftOptions);
  });
  document.querySelectorAll('input[name="kind"]').forEach(input => input.addEventListener('change', updateMode));
  $('host-choice').addEventListener('change', selectHost);
  $('refresh-hosts').addEventListener('click', refreshHosts);
  $('host').addEventListener('input', hostChanged);
  $('workspace').addEventListener('input', () => { closeFolders(); setWorkspace($('workspace').value); });
  $('profile').addEventListener('input', () => {
    $('saved-profile').value = $('profile').value.trim();
    updateConnectForm();
  });
  $('browse-workspace').addEventListener('click', () => browseFolders(formTarget().workspace));
  $('recent-workspaces').addEventListener('change', () => {
    if ($('recent-workspaces').value) { closeFolders(); setWorkspace($('recent-workspaces').value); }
  });
  $('folder-filter').addEventListener('input', renderFolders);
  $('folder-home').addEventListener('click', () => browseFolders());
  $('folder-up').addEventListener('click', () => { if (folderListing) browseFolders(folderListing.parent); });
  $('folder-show-hidden').addEventListener('change', () => { if (folderListing) browseFolders(folderListing.path); });
  $('close-folder-browser').addEventListener('click', () => { closeFolders(); updateConnectForm(); });
  $('choose-folder').addEventListener('click', () => {
    if (!folderListing) return;
    setWorkspace(folderListing.path);
    closeFolders();
    updateConnectForm();
    $('connect-button').focus();
  });
  $('connect-dialog').addEventListener('close', () => {
    // Native close events are queued. Moving to a provider is navigation,
    // not a cancellation of the sign-in we just started.
    if ($('connect-dialog').open || $('provider-dialog').open || providerReturn) return;
    clearTimeout(profileTimer);
    profileRequest++;
    closeFolders();
    resetProvider();
  });
  $('provider-dialog').addEventListener('close', () => {
    if ($('provider-dialog').open || !providerReturn) return;
    providerReturn = null;
    resetProvider();
  });
  $('provider-back').addEventListener('click', closeProviderSetup);
  $('show-model-setup').addEventListener('click', () => showProviderSetup());
  $('close-provider').addEventListener('click', closeProviderSetup);
  $('provider-dialog').addEventListener('cancel', event => { event.preventDefault(); closeProviderSetup(); });
  $('save-model').addEventListener('click', saveModel);
  $('choose-model').addEventListener('click', showModelPicker);
  $('refresh-model-catalog').addEventListener('click', () => loadModelPicker(true));
  $('composer-reasoning').addEventListener('change', () => {
    if (!state.hello || state.activeRun !== null || state.settingsPending) return;
    switchModel({ ...state.target, reasoning_effort: $('composer-reasoning').value });
  });
  $('composer-mode').addEventListener('change', async () => {
    if (!state.hello || (state.activeRun !== null && state.permissionId === null) || state.settingsPending) return;
    state.settingsPending = true;
    setBusy(state.activeRun !== null);
    try { await window.sui.command({ type: 'set_approval', mode: $('composer-mode').value }); }
    catch (error) {
      state.settingsPending = false;
      $('composer-mode').value = state.hello?.approval || 'ask';
      window.SuiSettings.error(String(error.message || error));
      appendNotice(String(error.message || error), true);
      setBusy(state.activeRun !== null);
    }
  });
  $('close-model-picker').addEventListener('click', () => window.SuiSettings.back('model-dialog'));
  $('model-filter').addEventListener('input', renderModelOptions);
  $('configure-model').addEventListener('click', () => configureCurrentProvider());
  $('add-model-provider').addEventListener('click', () => showProviderSetup());
  $('install-remote').addEventListener('click', installRemote);
  $('model-kind').addEventListener('change', changeProvider);
  for (const id of ['setup-profile', 'model-id', 'model-key', 'model-url']) $(id).addEventListener('input', () => {
    if (id === 'setup-profile') setupAccount = null;
    updateProviderForm();
  });
  $('refresh-profiles').addEventListener('click', refreshProfiles);
  $('saved-profile').addEventListener('change', () => {
    $('profile').value = $('saved-profile').value;
    const selected = savedProfiles.find(p => p.name === $('profile').value);
    if (selected?.kind === 'chatgpt' && !selected.account?.sharing) {
      resetProvider();
      $('model-kind').value = 'chatgpt';
      $('setup-profile').value = selected.name;
      setupAccount = selected.account;
      showProviderSetup(selected);
    }
    updateProviderForm();
  });
  $('chatgpt-login').addEventListener('click', signInChatgpt);
  $('cancel-sign-in').addEventListener('click', resetProvider);
  $('reload-chatgpt-models').addEventListener('click', () => loadChatgptModels(providerTarget(), providerGeneration, true).catch(error => { $('chatgpt-status').textContent = String(error.message || error); }));
  for (const id of ['chatgpt-usage', 'composer-usage']) $(id).addEventListener('click', () => window.sui.manageUsage().catch(() => {}));
  $('chatgpt-logout').addEventListener('click', async () => {
    const item = providerTarget();
    const generation = providerGeneration;
    providerBusy = true; updateProviderForm();
    try {
      const result = await window.sui.provider(item, { action: 'logout', name: item.profile });
      if (generation !== providerGeneration) return;
      if (sameTarget(item, state.target) && item.profile === state.target.profile) {
        await window.sui.disconnect();
        state.hello = null;
        setBusy(false);
        setStatus('Disconnected', false);
        renderWelcome();
        announce('Signed out of ChatGPT');
      }
      setupAccount = result.account;
      $('chatgpt-status').textContent = result.revocation_confirmed ? 'Signed out.' : 'Signed out locally. Remote revocation was not confirmed; disconnect SUI in ChatGPT Settings.';
      if (providerReturn?.dialog === 'model-dialog') {
        if (state.hello) await providerSaved(item, generation);
        else {
          providerReturn = null;
          $('provider-dialog').close();
          resetProvider();
          await showDialog(item);
        }
      } else await refreshProfiles();
    } catch (error) { if (generation === providerGeneration) $('chatgpt-status').textContent = String(error.message || error); }
    finally { if (generation === providerGeneration) { providerBusy = false; updateProviderForm(); } }
  });
  $('close-dialog').addEventListener('click', () => window.SuiSettings.back('connect-dialog'));
  for (const id of ['add-project', 'welcome-connect']) $(id).addEventListener('click', () => showDialog());
  for (const id of ['new-chat', 'tb-new-chat']) $(id).addEventListener('click', newChat);
  $('project-filter').addEventListener('input', renderProjects);
  $('clear-project-filter').addEventListener('click', () => { $('project-filter').value = ''; renderProjects(); $('project-filter').focus(); });
  $('jump-to-latest').addEventListener('click', () => scrollToEnd());
  transcript().addEventListener('scroll', updateScrollButton, { passive: true });
  new ResizeObserver(updateScrollButton).observe(transcript());
  $('refresh-sessions').addEventListener('click', () => window.sui.command({ type: 'list_sessions' }).catch(() => {}));
  $('send').addEventListener('click', () => send());
  $('mcp-button').addEventListener('click', () => window.SuiUI.openDialog($('mcp-dialog')));
  $('close-mcp').addEventListener('click', () => window.SuiSettings.back('mcp-dialog'));
  $('mcp-done').addEventListener('click', () => window.SuiSettings.back('mcp-dialog'));
  window.SuiMission.setup(resumeMission);
  $('run-mission').addEventListener('click', () => send(true));
  $('composer-execution').addEventListener('change', () => { state.conversationMode = $('composer-execution').value; renderMissionMode(); refreshMissionInfo(); });
  $('refresh-mission').addEventListener('click', refreshMissionInfo);
  window.addEventListener('focus', refreshMissionInfo);
  $('attach-image').addEventListener('click', () => $('image-picker').click());
  $('image-picker').addEventListener('change', async () => { await addImages([...$('image-picker').files]); $('image-picker').value = ''; });
  document.addEventListener('dragover', event => { if ([...event.dataTransfer.types].includes('Files')) { event.preventDefault(); $('composer').classList.add('drop-active'); } });
  document.addEventListener('dragleave', event => { if (!event.relatedTarget) $('composer').classList.remove('drop-active'); });
  document.addEventListener('drop', event => { if (event.dataTransfer.files.length) { event.preventDefault(); $('composer').classList.remove('drop-active'); addImages([...event.dataTransfer.files]); } });
  $('message').addEventListener('paste', event => { const files = [...(event.clipboardData?.files || [])]; if (files.length) { event.preventDefault(); addImages(files); } });
  $('message').addEventListener('input', () => { ui.autosize($('message')); updateSend(); pet().typing(); });
  $('message').addEventListener('keydown', event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); send(); }
  });
  $('annotation-comment').addEventListener('keydown', event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); send(); }
  });
  $('stop').addEventListener('click', () => window.sui.command({ type: 'stop' }));
  document.querySelectorAll('[data-choice]').forEach(button => button.addEventListener('click', async () => {
    if (state.permissionId === null || state.settingsPending || state.permissionSending) return;
    const id = state.permissionId;
    state.permissionSending = true;
    setBusy(state.activeRun !== null);
    try { await window.sui.command({ type: 'approve', id, choice: button.dataset.choice }); }
    catch (error) {
      if (state.permissionId === id) state.permissionSending = false;
      appendNotice(`Approval was not sent: ${error.message}`, true);
      setBusy(state.activeRun !== null);
    }
  }));
  $('remove-annotation').addEventListener('click', clearAnnotation);
  $('remove-annotation-image').addEventListener('click', () => { if (state.annotation) { delete state.annotation.image; renderAnnotation(); } });
  $('go').addEventListener('click', () => openBrowser($('browser-url').value));
  $('browser-url').addEventListener('keydown', event => { if (event.key === 'Enter') openBrowser($('browser-url').value); });
  $('open-preview').addEventListener('click', previewRemote);
  $('back').addEventListener('click', () => window.sui.back());
  $('forward').addEventListener('click', () => window.sui.forward());
  $('reload').addEventListener('click', () => window.sui.reload());
  $('annotate').addEventListener('click', annotate);
  new ResizeObserver(syncBrowser).observe($('browser-viewport'));
  window.addEventListener('resize', syncBrowser);

  await refreshProjects();
  const saved = await window.sui.restore();
  if (saved) await connect(saved.target, saved.session, null, { draft: saved.conversation });
  else if (state.projects.length) await connect(state.projects[0], 'latest');
  else {
    document.querySelector('input[name="kind"][value="local"]').checked = true;
    showDialog();
  }
});
