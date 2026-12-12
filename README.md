<p align="center">
  <img src="docs/images/sui.svg" alt="Sui" width="100%">
</p>

<h1 align="center">A coding agent for your terminal and desktop</h1>

<p align="center">
  <a href="https://github.com/fordft/sui/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/fordft/sui?color=437cf5&amp;label=download"></a>
  <a href="https://github.com/fordft/sui/actions/workflows/ci.yml"><img alt="Rust checks" src="https://github.com/fordft/sui/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-36b998"></a>
</p>

<p align="center">
  <a href="README.th.md">ภาษาไทย</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#try-the-demo">Try the demo</a> ·
  <a href="docs/settings.md">Settings</a> ·
  <a href="docs/missions.md">Missions</a> ·
  <a href="docs/mcp.md">MCP</a> ·
  <a href="docs/guide.md">User guide</a>
</p>

Sui runs where your code lives, on your computer or an SSH host. Ask a question, work through a change together, or give a team of agents a **Mission**. You get the proposed commit, the checks that ran and a diff you can review before merging.

[![A Sui Desktop Mission creates a delivery-time formatter and its tests, runs checks and opens the diff](docs/images/mission.gif)](#try-the-demo)

*Two workers, one small delivery app. A scripted local model drives this recording. Sui creates real Git worktrees, runs Node tests and checks the original checkout. [View the result](docs/images/mission.png) · [Read the diff](docs/images/review.png).*

## Get started

### Desktop

[Download SUI Desktop](https://github.com/fordft/sui/releases/latest) for **Mac** (Apple Silicon or Intel) or **Linux** (x64 .deb or AppImage). The Mac builds are ad-hoc signed. macOS may ask you to approve the first launch. [Mac installer and first launch](desktop/README.md#install-on-macos) · [Linux setup](desktop/README.md#install-on-linux).

1. Open a folder on this computer, or choose an SSH host and click **Connect & choose folder**. Sui reads host aliases from `~/.ssh/config`.
2. Pick a saved model or click **Add a provider**. Connect ChatGPT, use an API key or choose a model installed in Ollama.
3. Try **“Show me where this project starts and how to run its tests.”** Stay in Solo for hands-on work. Switch to Mission when you want to review a separate candidate.

### Terminal

```sh
brew install fordft/tap/sui-ai
sui
```

Choose a provider on first launch. For an existing Codex sign-in, Sui can detect a local file-based session. Type `/` for commands, `Ctrl+P` for search, or `sui settings` from your shell to go straight to setup. [More installation options](docs/guide.md#install) · [Providers](docs/guide.md#model-planes).

![Sui in a terminal with a 24-hour Mission budget, the required test and a model for each role](docs/images/terminal.png)

## Choose how to work

| You want to… | Start here |
| --- | --- |
| Understand a project or make a change together | **Solo** works in your current folder. Review requests for commands and edits. |
| Discuss a larger change before touching code | **Mission** opens a planning conversation. Enter sends a message. **Run mission** or `/run` starts the workers. |
| Leave a task running and come back later | Choose **Persistent**, set the time and request limits and enable **Keep working after I disconnect**. [Stop or resume](docs/missions.md#resume-a-stopped-mission). |
| Use a different model for review | Choose the auditor under **Mission options**, or set a model for each terminal role in **Settings → Models**. |
| Connect another tool | [Add an MCP server](docs/mcp.md) on the project host. Review access separately for each server. |

### Leave a Mission with a clear finish line

Give Sui the goal and a test it must pass. Workers start from committed Git history, work in separate worktrees and combine their changes. Sui checks the combined result, runs your required tests and asks an auditor to evaluate it. Persistent mode adds a fresh review against the original request and can send the work back for repairs.

[![Workers, time remaining and verified checks during a terminal Mission](docs/images/terminal-mission.png)](docs/images/terminal-changes.png)

**Up to 24 hours** is a limit. Sui can finish early, stop if it cannot make progress, or pause when you stop the job. A run shares its request budget across agents and retries. Model reasoning effort is a separate choice. [Run from the shell](docs/missions.md#run-in-the-background) · [Inspect the accepted commit](docs/missions.md#review-the-result).

> [!IMPORTANT]
> Mission workers run commands automatically as your OS user. Choose a trusted project and host. Git worktrees keep the original checkout separate, but commands can access other files and the network. Sui never merges the candidate into your checkout for you.

### Find the setting you need

Open **Settings** with `⌘,` or `Ctrl+,` in Desktop. The footer tells you whether a change follows this chat or stays on this device. In a terminal, run `sui settings --explain` to see which values apply and where they came from.

| [Desktop settings](docs/settings.md#desktop) | [Terminal settings](docs/settings.md#terminal) |
| --- | --- |
| [![The Chat settings page](docs/images/settings.png)](docs/images/settings.png) | [![The terminal Mission settings page](docs/images/terminal-settings.png)](docs/images/terminal-settings.png) |

## Try the demo

From a source checkout with Git, stable Rust and Node.js 24, run the following in a terminal. No provider account or API key is needed.

```sh
cd desktop
npm ci
npm run demo
```

To try the terminal version, run `npm run demo:terminal` in the same directory. Press Enter on the prepared objective, then open **Changes** after acceptance. `Ctrl+Q` exits. To watch Desktop reconnect to a running job, use `npm run demo -- --background`. [How the demo works](desktop/README.md#try-a-mission-without-an-api-key).

## Explore Sui

- [Settings and permissions](docs/settings.md) · [Keyboard shortcuts](docs/guide.md#the-tui) · [Desktop and SSH](desktop/README.md)
- [Persistent Missions](docs/missions.md) · [MCP client and read-only server](docs/mcp.md) · [Resume chats](docs/guide.md#resume-a-native-session)
- [Code search](docs/guide.md#code-context) · [Browser tests](docs/guide.md#built-in-headless-ui-testing) · [Rust code intelligence](docs/guide.md#rust-code-intelligence)
- [What changed in 0.20.0](CHANGELOG.md) · [Local performance measurements](docs/performance.md) · [Architecture](DESIGN.md) · [Configuration](sui.example.toml)

## Build and contribute

```sh
cargo build --locked --release --bins
cargo fmt --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
```

For Desktop changes, run `npm ci` and `npm test` in `desktop/`. Include a small reproduction and a test with each fix. When [reporting an issue](https://github.com/fordft/sui/issues), share your OS, Sui version and expected behavior. Remove credentials and private project details from logs and screenshots.

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
