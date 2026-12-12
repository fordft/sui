// Settings is a second view of the current workspace controls. Keep one source
// of truth for approvals, provider changes, disabled states and Mission options.
// Opening, navigating and closing Settings never sends a command.
window.SuiSettings = (() => {
  const $ = id => document.getElementById(id);
  const tabs = () => [...document.querySelectorAll('.settings-nav button')];
  let page = 'tab-chat';
  let returnTo = null;
  let lastError = '';

  function section(id) {
    page = id;
    for (const tab of tabs()) {
      const active = id === tab.id;
      $(tab.getAttribute('aria-controls')).classList.toggle('hidden', !active);
      if (active) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    }
    document.querySelector('.settings-content').scrollTop = 0;
    sync();
  }

  function open(id = 'tab-chat') {
    returnTo = null;
    lastError = '';
    section(id);
    window.SuiUI.openDialog($('appearance-dialog'));
    sync();
    $(id).focus();
  }

  function mirror(id, source) {
    const original = $(source);
    const select = $(id);
    // Preserve a focused select while a background event updates the UI.
    if (select.options.length !== original.options.length || [...original.options].some((o, i) => !o.isEqualNode(select.options[i]))) select.replaceChildren(...[...original.options].map(o => o.cloneNode(true)));
    select.value = original.value;
    select.disabled = original.disabled;
  }

  function sync() {
    if (!$('appearance-dialog').open) return;
    const ready = !!state.hello;
    const busy = state.activeRun !== null;
    const mission = state.conversationMode === 'mission';
    const saving = state.settingsPending;
    const scope = page === 'tab-chat' || page === 'tab-access';
    $('settings-scope').textContent = scope ? (saving ? 'Applying change…' : ready ? 'Changes apply to this chat' : 'No project connected') : 'Saved on this device';
    $('settings-offline').classList.toggle('hidden', ready);
    $('settings-fields').classList.toggle('hidden', !ready);
    $('settings-project').textContent = ready ? $('composer-target').textContent : '';
    $('settings-busy').textContent = busy ? 'Finish or stop this task to change its model or work mode.' : '';
    $('settings-work-help').textContent = mission ? 'Plan together. Start workers with Run mission.' : 'Work directly in your project with one agent.';
    $('settings-model-name').textContent = $('composer-model').textContent;
    $('settings-model').disabled = $('choose-model').disabled || connectionBusy;
    $('settings-connect').disabled = connectionBusy;
    $('settings-connect').textContent = connectionBusy ? 'Connecting…' : 'Open a project';
    $('settings-options').classList.toggle('hidden', !mission);
    $('settings-options').disabled = $('mission-options').disabled || connectionBusy;
    $('settings-mission-summary').textContent = $('mission-summary').textContent;
    $('settings-effort').classList.toggle('hidden', $('composer-reasoning').options.length < 2);
    mirror('settings-reasoning', 'composer-reasoning');
    mirror('settings-execution', 'composer-execution');
    $('settings-grants').disabled = $('composer-mode').disabled || connectionBusy;
    for (const radio of document.querySelectorAll('[name="settings-approval"]')) {
      radio.checked = ready && radio.value === (saving ? $('composer-mode').value : state.hello.approval || 'ask');
    }
    $('settings-access-help').textContent = !ready ? 'Open a project to change permissions.' : mission
      ? 'These rules apply to Solo. Mission workers run commands automatically in separate copies of your code.'
      : 'Local actions in Solo. Web, browser and MCP tools have separate permissions.';
    $('settings-access-status').textContent = lastError || (saving ? 'Waiting for your project host…' : '');
    $('settings-mcp').disabled = $('mcp-button').disabled || connectionBusy;
    $('settings-mcp-summary').textContent = ready ? $('mcp-count').textContent || 'Manage servers and tool access' : 'Connect a project first';
  }

  function change(id, value) {
    const control = $(id);
    if (control.disabled || connectionBusy) { sync(); return; }
    lastError = '';
    control.value = value;
    control.dispatchEvent(new Event('change'));
    sync();
  }

  // Only explicit Back/Cancel restores the settings page. An applied model
  // change can recreate the bridge and should return directly to the chat.
  function drill(button, target, dialog) {
    $(button).addEventListener('click', () => {
      if ($(target).disabled) return;
      const scroll = document.querySelector('.settings-content').scrollTop;
      $('appearance-dialog').close();
      $(target).click();
      if ($(dialog).open) returnTo = { dialog, page, button, scroll };
    });
    $(dialog).addEventListener('close', () => {
      if ($(dialog).open || returnTo?.dialog !== dialog) return;
      if (providerReturn?.dialog === dialog && $('provider-dialog').open) return;
      returnTo = null;
    });
    $(dialog).addEventListener('cancel', event => {
      if (returnTo?.dialog !== dialog) return;
      event.preventDefault();
      back(dialog);
    });
  }

  function back(dialog) {
    const prior = returnTo;
    returnTo = null;
    $(dialog).close();
    if (prior?.dialog === dialog && (state.hello || dialog === 'connect-dialog')) {
      open(prior.page);
      document.querySelector('.settings-content').scrollTop = prior.scroll;
      $(prior.button).focus({ preventScroll: true });
    }
  }

  function setup() {
    for (const tab of tabs()) tab.addEventListener('click', () => { section(tab.id); tab.focus(); });
    document.querySelector('.settings-nav').addEventListener('keydown', e => {
      const step = { ArrowUp: -1, ArrowLeft: -1, ArrowRight: 1, ArrowDown: 1 }[e.key];
      if (!step) return;
      e.preventDefault();
      const list = tabs();
      const tab = list[(list.findIndex(t => t.id === page) + step + list.length) % list.length];
      section(tab.id);
      tab.focus();
    });
    drill('settings-connect', 'add-project', 'connect-dialog');
    $('settings-execution').addEventListener('change', e => change('composer-execution', e.target.value));
    $('settings-reasoning').addEventListener('change', e => {
      $('appearance-dialog').close();
      change('composer-reasoning', e.target.value);
    });
    $('settings-grants').addEventListener('change', e => change('composer-mode', e.target.value));
    drill('settings-model', 'choose-model', 'model-dialog');
    drill('settings-mcp', 'mcp-button', 'mcp-dialog');
    drill('settings-options', 'mission-options', 'mission-settings');
  }
  document.addEventListener('DOMContentLoaded', setup);
  return { open, sync, back, error(message) { lastError = message; sync(); } };
})();
