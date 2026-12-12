// Host-owned execution. This renderer keeps only the current chat's options
// and a bounded view of events. Starting a saved job always takes two clicks.
window.SuiMission = (() => {
  const defaults = () => ({ max_workers: 1, worker_profile: null, auditor_profile: null, acceptance: [] });
  let choices = defaults();
  let selected = null;
  let clock;
  let resumeRun;
  const jobs = new Map();
  const duration = minutes => minutes < 60 ? `${minutes}m` : `${minutes / 60}h`;

  function summary() {
    const count = choices.max_workers;
    const mode = choices.persistent_minutes ? `${choices.background ? 'Background' : 'Persistent'} · ${duration(choices.persistent_minutes)}` : 'Standard';
    const checks = choices.acceptance.length;
    $('mission-summary').textContent = `${mode} · ${count} worker${count > 1 ? 's' : ''}${checks ? ` · ${checks} check${checks > 1 ? 's' : ''}` : ''}`;
    $('mission-options').title = 'Mission options · ' + $('mission-summary').textContent;
  }

  function budget() {
    const enabled = Number($('mission-duration').value) > 0;
    $('mission-budget').classList.toggle('hidden', !enabled);
    $('mission-requests').disabled = !enabled;
    $('mission-background').disabled = !enabled;
    $('mission-background-info').textContent = $('mission-background').checked
      ? 'Runs on the project host after you close SUI. Tools that need a prompt are denied. Reopen this chat to check progress or stop.'
      : 'Keep this connection open to answer permission requests.';
  }

  function configure(result = null) {
    if ($('mission-options').disabled || $('mission-settings').open) return;
    selected = result;
    const previous = result?.checkpoint;
    $('mission-title').textContent = previous ? 'Resume Mission' : 'Mission options';
    $('mission-description').textContent = previous
      ? `${previous.completed.length} of ${previous.total ?? '?'} tasks saved. A fresh run will check the saved commits again. Your draft stays here.`
      : 'Workers run commands automatically on a copy of your last Git commit. Review changes before merging.';
    const mode = $('mission-duration');
    mode.options[0].disabled = !!previous;
    mode.value = String(previous ? Math.ceil(previous.seconds / 60) : choices.persistent_minutes || 0);
    if (!mode.value) mode.value = '60';
    $('mission-requests').value = previous?.max_requests || choices.max_requests || 500;
    $('mission-workers').value = choices.max_workers;
    $('mission-background').checked = !previous && !!choices.background;
    $('mission-worker').value = choices.worker_profile || '';
    $('mission-auditor').value = choices.auditor_profile || '';
    $('mission-acceptance').value = previous ? '' : choices.acceptance.join('\n');
    $('mission-acceptance').setCustomValidity('');
    $('mission-more').open = !!(choices.worker_profile || choices.auditor_profile || choices.acceptance.length);
    extraSummary();
    $('mission-check-field').classList.toggle('hidden', !!previous);
    $('mission-check-info').textContent = previous
      ? 'Uses the original objective and required checks. Only committed work is restored. Previous approvals expire.'
      : 'Every command must pass on the combined changes before approval. Leave secrets out of commands.';
    $('mission-apply').textContent = previous ? 'Resume mission' : 'Apply options';
    budget();
    window.SuiUI.openDialog($('mission-settings'));
    mode.focus();
  }

  function extraSummary() {
    const count = [$('mission-worker').value, $('mission-auditor').value, $('mission-acceptance').value.trim()].filter(Boolean).length;
    $('mission-advanced-summary').textContent = selected ? 'Saved tests' : count ? 'Customized' : 'Optional';
  }

  function submit(event) {
    event.preventDefault();
    const field = $('mission-acceptance');
    const commands = field.value.split('\n').map(line => line.trim()).filter(Boolean);
    if (commands.length > 16 || commands.some(line => new TextEncoder().encode(line).length > 4096)) {
      field.setCustomValidity('Use up to 16 commands of at most 4096 bytes each.');
      $('mission-more').open = true;
      field.reportValidity();
      return;
    }
    const minutes = Number($('mission-duration').value);
    const options = {
      max_workers: Number($('mission-workers').value),
      worker_profile: $('mission-worker').value || null,
      auditor_profile: $('mission-auditor').value || null,
      acceptance: selected ? [] : commands,
      ...(minutes && $('mission-background').checked ? { background: true } : {}),
      ...(minutes ? { persistent_minutes: minutes, max_requests: Number($('mission-requests').value) } : {})
    };
    if (selected) {
      $('mission-settings').close();
      resumeRun({ ...options, resume: selected.run_dir });
    } else {
      choices = options;
      summary();
      window.SuiSettings.back('mission-settings');
    }
    selected = null;
  }

  function setup(onResume) {
    resumeRun = onResume;
    $('mission-options').addEventListener('click', () => configure());
    $('close-mission-settings').addEventListener('click', () => window.SuiSettings.back('mission-settings'));
    $('mission-cancel').addEventListener('click', () => window.SuiSettings.back('mission-settings'));
    $('mission-more').addEventListener('input', extraSummary);
    $('mission-duration').addEventListener('change', budget);
    $('mission-background').addEventListener('change', budget);
    $('mission-form').addEventListener('submit', submit);
    $('mission-acceptance').addEventListener('input', event => event.currentTarget.setCustomValidity(''));
    summary();
  }

  function disconnect() {
    for (const job of jobs.values()) {
      clearTimeout(job.timer);
      job.note.textContent = 'Disconnected. Reopen this chat to check the host.';
      job.stop.disabled = job.refresh.disabled = true;
    }
    jobs.clear();
  }

  function reset() {
    disconnect();
    clearInterval(clock);
    $('mission-settings').close();
    choices = defaults();
    selected = null;
    summary();
  }

  function track(root, result) {
    const directory = result.run_dir;
    if (jobs.has(directory)) return;
    root.classList.remove('mission-history', 'settled');
    root.classList.add('mission-card', 'mission-background-card');
    const stage = h('strong');
    const header = h('header', 'mission-heading');
    header.append(icon('branch'), stage);
    const metrics = h('div', 'mission-metrics');
    const progress = h('progress', 'mission-progress');
    progress.setAttribute('aria-label', 'Tasks with a verified commit');
    const note = h('p', 'mission-result');
    const refresh = h('button', 'btn btn-soft btn-sm', 'Refresh');
    const stop = h('button', 'btn btn-stop btn-sm', 'Stop mission');
    stop.type = refresh.type = 'button';
    root.replaceChildren(header, progress, metrics, note, refresh, stop);
    const job = { root, stage, note, refresh, stop, metrics, progress, timer: null };
    jobs.set(directory, job);
    stop.addEventListener('click', () => query(directory, true));
    refresh.addEventListener('click', () => query(directory));
    status(result);
  }

  async function query(directory, stopping = false) {
    const job = jobs.get(directory);
    if (!job) return;
    clearTimeout(job.timer);
    job.refresh.disabled = true;
    if (stopping) job.stop.disabled = true;
    job.timer = setTimeout(() => status({ run_dir: directory, error: 'No response from the project host. Refresh to try again.' }), 15000);
    try { await window.sui.command({ type: stopping ? 'stop_mission' : 'mission_status', directory }); }
    catch (error) { if (jobs.get(directory) === job) status({ run_dir: directory, error: error.message }); }
  }

  function status(event) {
    const directory = event.run_dir;
    const job = jobs.get(directory);
    if (!job) return;
    clearTimeout(job.timer);
    const { root, stage, progress, metrics, note, stop, refresh } = job;
    const saved = event.checkpoint;
    refresh.disabled = false;
    if (event.error || !saved) {
      note.textContent = event.error || 'Status is unavailable. Refresh to try again.';
      stop.disabled = false;
      return;
    }
    progress.classList.toggle('hidden', !saved.total);
    progress.max = saved.total || 1;
    progress.value = saved.completed.length;
    const remaining = Math.max(0, Math.ceil((saved.seconds - saved.elapsed_seconds) / 60));
    const timeLabel = [Math.floor(remaining / 60) && `${Math.floor(remaining / 60)}h`, remaining % 60 && `${remaining % 60}m`].filter(Boolean).join(' ') || '<1m';
    metrics.replaceChildren(
      h('span', '', saved.total ? `${saved.completed.length} / ${saved.total} tasks saved` : 'Preparing plan'),
      h('span', '', `${saved.requests} / ${saved.max_requests} requests`),
      h('span', '', saved.active ? `${timeLabel} left` : `${saved.repairs} repairs`)
    );
    if (saved.active) {
      stage.textContent = `Background Mission · ${saved.stop_requested ? 'Stopping…' : saved.stage}`;
      note.textContent = 'Running on the project host. You can leave SUI and reopen this chat later.';
      stop.disabled = saved.stop_requested;
      job.timer = setTimeout(() => query(directory), saved.stop_requested ? 600 : 3000);
      return;
    }
    jobs.delete(directory);
    refresh.remove();
    stop.remove();
    const result = saved.result || { outcome: 'Interrupted' };
    const accepted = !!result.accepted_sha;
    root.classList.toggle('accepted', accepted);
    stage.textContent = `Background Mission · ${accepted ? 'Accepted' : saved.resumable ? 'Paused' : saved.stage}`;
    note.textContent = accepted ? `${result.branch} @ ${result.accepted_sha}\nReview this candidate before merging. Your checkout is unchanged.`
      : String(result.outcome).slice(0, 2000) + (saved.base_matches ? '' : ' · HEAD has changed.');
    actions(root, { ...result, run_dir: directory, checkpoint: saved });
    announce(stage.textContent);
  }

  function actions(root, result, historical = false) {
    if (result.checkpoint?.active) { track(root, result); return; }
    const review = h('button', 'btn btn-soft btn-sm', historical ? `Review mission · ${String(result.outcome).split('\n')[0].slice(0, 90)}` : 'Review changes & checks');
    review.type = 'button';
    review.classList.add('mission-open-review');
    review.disabled = state.activeRun !== null;
    review.addEventListener('click', () => window.SuiReview.open(result.run_dir));
    root.append(review);
    if (result.checkpoint?.resumable) {
      const resume = h('button', 'btn btn-primary btn-sm mission-resume', 'Resume…');
      resume.type = 'button';
      resume.disabled = state.activeRun !== null;
      resume.setAttribute('aria-haspopup', 'dialog');
      resume.addEventListener('click', () => configure(result));
      root.append(resume);
    }
  }

  function begin(run, options) {
    clearInterval(clock);
    const root = h('section', 'mission-card');
    root.setAttribute('aria-label', 'Mission progress');
    const header = h('header', 'mission-heading');
    const stage = h('strong', '', 'Mission · Starting');
    const timer = h('span', 'mission-elapsed');
    const start = Date.now();
    let seconds = options.persistent_minutes * 60;
    const tick = () => {
      const elapsed = Math.floor((Date.now() - start) / 1000);
      const time = n => [Math.floor(n / 3600), Math.floor(n / 60) % 60, n % 60].map(v => String(v).padStart(2, '0')).join(':');
      timer.textContent = seconds ? `${time(Math.max(0, seconds - elapsed))} left` : time(elapsed);
    };
    tick();
    clock = setInterval(tick, 1000);
    header.append(icon('branch'), stage, timer);
    const progress = h('progress', 'mission-progress hidden');
    progress.setAttribute('aria-label', 'Tasks with a verified commit');
    const metrics = h('div', 'mission-metrics');
    const tasks = h('ul', 'mission-tasks');
    const checks = h('details', 'mission-checks hidden');
    const checksTitle = h('summary');
    const checksList = h('ol');
    checks.append(checksTitle, checksList);
    const audit = h('div', 'mission-audits');
    const result = h('p', 'mission-result');
    root.append(header, progress, metrics, tasks, checks, audit, result);
    transcript().append(root);
    const record = window.SuiReview.live(root);
    let checked = 0;
    let passed = 0;
    const verdicts = new Map();
    let settled = false;

    function finish(label) {
      if (settled) return;
      settled = true;
      clearInterval(clock);
      root.classList.add('settled');
      seconds = 0;
      tick();
      stage.textContent = `Mission · ${label}`;
    }
    function event(e) {
      if (settled || (e.run !== undefined && e.run !== run)) return;
      record(e);
      switch (e.type) {
        case 'mission_state':
          stage.textContent = `Mission · ${String(e.state).slice(0, 100)}`;
          if (e.state === 'Repairing') {
            verdicts.clear();
            audit.replaceChildren();
          }
          break;
        case 'mission_progress':
          seconds = e.seconds;
          metrics.replaceChildren(
            h('span', '', e.total ? `${e.completed} / ${e.total} tasks saved` : 'Preparing plan'),
            h('span', '', `${e.used} / ${e.limit} requests`),
            h('span', '', `${e.repairs} repair${e.repairs === 1 ? '' : 's'}`)
          );
          progress.classList.toggle('hidden', !e.total);
          progress.max = e.total || 1;
          progress.value = e.completed;
          break;
        case 'task_rows':
          if (!Array.isArray(e.rows)) break;
          tasks.replaceChildren(...e.rows.slice(0, 20).map(row => {
            const item = h('li');
            const status = String(row.status || 'planned');
            const success = ['ok', 'ok_after_escalation', 'restored', 'repaired'].includes(status);
            const title = h('span', 'mission-objective', String(row.objective || (row.owned_paths || []).join(', ')).slice(0, 512));
            title.title = title.textContent;
            item.dataset.state = success ? 'done' : ['working', 'repairing'].includes(status) ? 'active' : 'queued';
            item.append(h('code', '', String(row.id || '?').slice(0, 100)), title, h('span', 'mission-task-status', status === 'ok' ? 'Passed' : status.replaceAll('_', ' ').slice(0, 100)));
            return item;
          }));
          if (e.rows.length > 20) tasks.append(h('li', '', `${e.rows.length - 20} more tasks omitted`));
          break;
        case 'mission_check': {
          checked++;
          if (e.ok) passed++;
          checks.classList.remove('hidden');
          checksTitle.textContent = `${passed} of ${checked} checks passed across all attempts${checked > 40 ? ' · latest 40 shown' : ''}`;
          const line = h('li');
          const cmd = h('code', '', e.command);
          line.append(h('span', e.ok ? 'check-success' : 'check-failed', e.ok ? 'Pass' : 'Fail'), cmd, h('span', '', `${e.elapsed_ms} ms`));
          checksList.prepend(line);
          if (checksList.childElementCount > 40) checksList.lastChild.remove();
          break;
        }
        case 'audit_result': {
          const label = e.result?.stage === 'review' ? 'Final review' : 'Audit';
          const verdict = String(e.result?.verdict || 'recorded').slice(0, 100);
          verdicts.set(label, h('span', verdict === 'PASS' ? 'check-success' : 'check-failed', `${label} · ${verdict}`));
          audit.replaceChildren(...verdicts.values());
          break;
        }
        case 'change_set': result.textContent = `Candidate files · ${(e.files || []).slice(0, 20).join(', ').slice(0, 3000)}`; break;
        case 'mission_result': {
          if (e.checkpoint?.active) { finish('Background'); track(root, e); break; }
          finish(e.accepted_sha ? 'Accepted' : e.checkpoint?.resumable ? 'Paused' : 'Unfinished');
          root.classList.toggle('accepted', !!e.accepted_sha);
          const records = h('details', 'mission-records');
          records.append(h('summary', '', 'Run details'));
          if (e.accepted_sha) {
            const short = e.accepted_sha.slice(0, 12);
            const copy = h('button', 'mission-sha', short);
            copy.type = 'button';
            copy.title = 'Copy commit ' + e.accepted_sha;
            copy.setAttribute('aria-label', copy.title);
            copy.append(icon('copy'));
            copy.addEventListener('click', async () => {
              try {
                await navigator.clipboard.writeText(e.accepted_sha);
                copy.replaceChildren('Copied');
              } catch { records.open = true; return; }
              setTimeout(() => copy.replaceChildren(short, icon('copy')), 1400);
            });
            records.append(h('code', '', e.branch + ' @ ' + e.accepted_sha));
            result.replaceChildren('Candidate ', copy, ' · Your checkout is unchanged. Review before merging.');
          } else result.textContent = String(e.outcome).slice(0, 2000);
          records.append(h('code', '', e.run_dir));
          actions(root, e);
          root.append(root.querySelector('.worker-review'), records);
          break;
        }
      }
    }
    return { run, root, event, finish };
  }
  return { setup, reset, actions, begin, status, disconnect, options: () => choices };
})();
