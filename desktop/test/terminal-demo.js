// Let the user run the very same Mission from the TUI, with a disposable home,
// no saved profiles and a model that only knows how to perform the demo.
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const path = require('node:path');
const fs = require('node:fs');
const { createWorkspace } = require('./demo-workspace');

async function main() {
  if (!process.stdin.isTTY || !process.stdout.isTTY) throw new Error('Open a terminal to run this demo.');
  const demo = await createWorkspace();
  try {
    const { home, workspace, required } = demo;
    fs.appendFileSync(path.join(home, 'config.toml'), `
[ui]
mode = "mission"
orchestrator_profile = "demo"
worker_profile = "demo"
worker_count = 2
persistent_minutes = 60
mission_requests = 40
acceptance = [${JSON.stringify(required)}]
`);
    const binary = path.resolve(__dirname, '../../target/debug/sui');
    const child = spawn(binary, ['--mission', 'tui', '--draft', '/run ' + demo.goal], { stdio: 'inherit', cwd: workspace });
    const [code] = await once(child, 'exit');
    if (code !== 0) throw new Error('Terminal exited before completing the demo.');
    const complete = demo.audits >= 2;
    demo.verify({ complete: complete || process.argv.includes('--verify') });
    console.log(complete ? 'Two reviews ran. The original checkout is unchanged.' : 'Demo closed before both reviews. The original checkout is unchanged.');
  } finally {
    demo.close();
  }
}
main().catch(err => { console.error(err); process.exitCode = 1; });
