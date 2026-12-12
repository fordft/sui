// A repeatable Desktop demo. Only the model is scripted. Sui runs the real
// bridge, Git worktrees, checks, reviewer sessions and diff viewer.
const { app, BrowserWindow } = require('electron');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const background = process.argv.includes('--background');
const output = process.env.SUI_DEMO_DIR && path.resolve(process.env.SUI_DEMO_DIR);
const { createWorkspace } = require('./demo-workspace');
let demo;
async function run() {
  if (output) fs.mkdirSync(output, { recursive: true });
  demo = await createWorkspace();
  const { home, workspace, goal, required, delay } = demo;
  app.setPath('userData', home);
  app.setPath('home', home);
  require('../main');
  await app.whenReady();
  for (let n = 0; n < 150 && !BrowserWindow.getAllWindows().length; n++) await delay(40);
  const [win] = BrowserWindow.getAllWindows();
  assert.ok(win, 'Sui window opened');
  win.setContentSize(1180, 840);
  win.center();
  const ui = code => win.webContents.executeJavaScript(code);
  async function wait(code) {
    for (let n = 0; n < 320; n++) {
      if (await ui(code)) return;
      await delay(60);
    }
    throw new Error(code + ' timed out\n' + await ui('document.body.innerText.slice(-1900)'));
  }
  async function show(name, ms = 1500) {
    // Capture after the dialog and backdrop have fully settled, even on
    // a shared software-rendered Linux runner.
    if (output) await ui(`Promise.all([...document.querySelectorAll('dialog[open]')]
      .flatMap(dialog => dialog.getAnimations().map(animation => animation.finished.catch(() => {}))))`);
    await delay(320);
    if (output) fs.writeFileSync(path.join(output, name + '.png'), (await win.capturePage()).toPNG());
    else await delay(ms);
  }
  await wait('document.getElementById("connect-dialog")?.open && !!window.sui');
  await ui(`document.querySelector('input[name="theme"][value="dark"]').click();
    connect(${JSON.stringify({ kind: 'local', workspace, profile: 'demo', host: '' })})`);
  await wait('$("connection-pill").textContent === "Local" && state.hello?.mcp?.length === 1');
  assert.equal(await ui('$("workspace-title").title'), workspace);
  assert.equal(await ui('$("workspace-subtitle").textContent.includes($("workspace-title").title)'), false);
  await ui(`$("composer-execution").value = "mission";
    $("composer-execution").dispatchEvent(new Event("change"));
    $("message").value = ${JSON.stringify(goal)};
    $("message").dispatchEvent(new Event("input"))`);
  await wait('state.missionInfo?.ready && !$("run-mission").disabled');
  await ui(`$("mission-options").click();
    $("mission-workers").value = "2";
    $("mission-duration").value = "1440";
    $("mission-duration").dispatchEvent(new Event("change"));
    $("mission-requests").value = "120";
    $("mission-more").open = true;
    $("mission-acceptance").value = ${JSON.stringify(required)};
    $("mission-acceptance").dispatchEvent(new Event("input", { bubbles: true }))`);
  if (background) await ui('$("mission-background").click()');
  await show('options');
  assert.ok(await ui('$("mission-check-info").getBoundingClientRect().top > $("mission-acceptance").getBoundingClientRect().bottom'), 'check instructions clear the input');
  await ui('$("mission-apply").click()');
  await ui('$("open-appearance").click()');
  await show('settings');
  await ui('$("tab-access").click()');
  await show('permissions');
  await ui('$("done-appearance").click()');
  await show('start');
  await ui('$("run-mission").click()');
  if (background) {
    await wait('document.querySelector(".mission-background-card .btn-stop") && state.activeRun === null');
    const previous = await ui('state.hello.run_id');
    await ui('connect(state.target, state.hello.run_id)');
    assert.notEqual(await ui('state.hello.run_id'), previous, 'reconnected on a fresh bridge');
    await wait('document.querySelector(".mission-background-card .btn-stop")');
    assert.equal(await ui('transcript().textContent.includes("<runtime_observation>")'), false);
    await delay(1500);
    await ui('document.querySelector(".mission-background-card .btn-soft").click()');
    await show('background', 0);
  } else {
    await wait('document.querySelectorAll(".mission-tasks li").length === 2');
    await show('workers', 0);
    await wait('document.querySelector(".mission-audits")?.textContent.includes("PASS")');
    await show('audit', 0);
  }
  await wait('document.querySelector(".mission-card.accepted") && state.activeRun === null');
  if (background) {
    const journal = path.join(home, '.local/share/sui/runs', await ui('state.hello.run_id'), 'solo.jsonl');
    const events = fs.readFileSync(journal, 'utf8').trim().split('\n').map(line => JSON.parse(line));
    const finished = events.filter(event => event.type === 'mission_result' && event.data.accepted_sha);
    assert.equal(finished.length, 1, 'the coordinator receives exactly one final observation');
  }
  demo.verify();
  await show('mission');
  assert.ok(await ui('document.querySelector(".mission-open-review").getBoundingClientRect().bottom < transcript().getBoundingClientRect().bottom'), 'review action is visible');
  await ui('document.querySelector(".mission-card > button").click()');
  await wait('Array.from($("review-files").options).some(option => option.value === "eta.js")');
  await ui('$("review-files").value = "eta.js"; $("review-files").dispatchEvent(new Event("change"))');
  await wait('$("review-content").textContent.includes("formatETA")');
  assert.equal(await ui('document.querySelector(".diff-added").textContent.includes("formatETA")'), true);
  await show('review', 2700);
  await ui('$("close-mission-review").click(); $("mcp-button").click()');
  await wait('$("mcp-servers").textContent.includes("code_context")');
  await show('mcp');
  await ui('window.sui.disconnect()');
  console.log('Desktop demo passed. Two workers, both reviews, a real diff and a clean original checkout.');
}

run().catch(err => { console.error(err); process.exitCode = 1; }).finally(() => {
  demo?.close();
  app.exit(process.exitCode || 0);
});
