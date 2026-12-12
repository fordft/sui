// A real disposable repository and a loopback model scripted for one task.
// Shared by the terminal and Electron demos. No network credentials required.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');

async function createWorkspace() {
  const home = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'sui-demo-')));
  const workspace = path.join(home, 'parcel-kit');
  Object.assign(process.env, { HOME: home, SUI_HOME: home, GIT_CONFIG_NOSYSTEM: '1' });
  for (const key of Object.keys(process.env)) {
    if (/^GIT_(?!CONFIG_NOSYSTEM$)|^SUI_(?!HOME$)|_API_KEY$|_TOKEN$/.test(key)) delete process.env[key];
  }
  const git = (...args) => execFileSync('git', args, { cwd: workspace, encoding: 'utf8' }).trim();
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const goal = 'Show delivery times in hours and minutes. Cover short trips, exact hours and mixed units.';
  const before = 'module.exports = minutes => minutes + " min";\n';
  const after = `module.exports = function formatETA(minutes) {
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  if (!hours) return minutes + " min";
  if (!rest) return hours + " hr";
  return hours + " hr " + rest + " min";
};
`;
  const tests = `const assert = require("node:assert/strict");
const eta = require("./eta");
assert.equal(eta(0), "0 min");
assert.equal(eta(45), "45 min");
assert.equal(eta(60), "1 hr");
assert.equal(eta(135), "2 hr 15 min");
`;
  const required = 'node --test eta.test.js';
  let audits = 0;
  let calls = 0;
  function answer(messages) {
    const prompt = messages.find(m => m.role === 'user').content;
    const call = (name, args) => ({ tool_calls: [{ id: 'demo-' + (++calls), index: 0, type: 'function', function: { name, arguments: JSON.stringify(args) } }] });
    const submit = payload => call('submit_result', { payload });
    if (messages.at(-1).role === 'tool') return { content: 'The change is ready for verification.' };
    if (prompt.includes('ROLE: orchestrator')) {
      return submit({
        objective: goal, base_commit: prompt.match(/BASE COMMIT: ([0-9a-f]+)/)[1],
        tasks: [
          { id: 'format', objective: 'Format delivery times', owned_paths: ['eta.js'], acceptance: ['node --check eta.js'] },
          { id: 'coverage', objective: 'Cover the three time formats', owned_paths: ['eta.test.js'], acceptance: ['node --check eta.test.js'] },
        ],
        integration_checks: ['node --test'],
      });
    }
    if (prompt.includes('ROLE: auditor')) {
      assert.ok(prompt.includes('formatETA') && prompt.includes('eta(135)'));
      audits++;
      return submit({ verdict: 'PASS', findings: [], required_fixes: [] });
    }
    if (prompt.includes('TASK format')) return call('write_file', { path: 'eta.js', content: after });
    if (prompt.includes('TASK coverage')) return call('write_file', { path: 'eta.test.js', content: tests });
    throw new Error('Unexpected model prompt in demo: ' + prompt.slice(0, 240));
  }

  const model = http.createServer(async (req, res) => {
    try {
      const chunks = [];
      for await (const bytes of req) chunks.push(bytes);
      const delta = answer(JSON.parse(Buffer.concat(chunks)).messages);
      const choice = { index: 0, delta: { role: 'assistant', ...delta }, finish_reason: delta.tool_calls ? 'tool_calls' : 'stop' };
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      await delay(950);
      res.end('data: ' + JSON.stringify({ choices: [choice] }) + '\n\ndata: [DONE]\n\n');
    } catch (err) {
      console.error(err);
      res.writeHead(400);
      res.end();
    }
  });

  fs.mkdirSync(workspace);
  git('init', '--quiet');
  git('config', 'user.name', 'Sui Demo');
  git('config', 'user.email', 'demo@example.invalid');
  fs.writeFileSync(path.join(workspace, 'eta.js'), before);
  git('add', 'eta.js');
  git('commit', '--quiet', '-m', 'Start with minute-only estimates');
  const base = git('rev-parse', 'HEAD');
  await new Promise((resolve, reject) => model.once('error', reject).listen(0, '127.0.0.1', resolve));
  fs.writeFileSync(path.join(home, 'config.toml'), `[profiles.demo]
kind = "ollama"
model = "local-demo"
base_url = "http://127.0.0.1:${model.address().port}/v1"

[mcp.source]
command = ${JSON.stringify(path.resolve(__dirname, '../../target/debug/sui'))}
args = ["mcp", "serve", "--workspace", ${JSON.stringify(workspace)}]
tools = ["inventory", "code_context"]
`, { mode: 0o600 });

  return { home, workspace, goal, required, delay,
    get audits() { return audits; },
    verify({ complete = true } = {}) {
      if (complete) assert.equal(audits, 2);
      assert.equal(git('rev-parse', 'HEAD'), base);
      assert.equal(git('status', '--porcelain'), '');
      assert.equal(fs.readFileSync(path.join(workspace, 'eta.js'), 'utf8'), before);
    },
    close() {
      model.close();
      fs.rmSync(home, { recursive: true, force: true });
    },
  };
}

module.exports = { createWorkspace };
