# SUI Desktop

SUI Desktop is an app shell for SUI's native Rust agent on macOS and Linux. The
app owns the project list, chat surface, SSH connection and browser preview. The
Rust process on the selected machine owns model requests, tools, permission
decisions, journals and session recovery. The desktop does not reimplement the
agent loop.

## Try a Mission without an API key

Install stable Rust, Git and Node.js 24. From this directory run

```sh
npm ci
npm run demo
npm run demo -- --background
npm run demo:terminal
```

The demo creates a temporary project and supplies deterministic model
responses over loopback. It runs real workers and Node tests, checks the
original checkout, opens the resulting diff and removes the fixture.
The background version also replaces the bridge while the job is running.
For the terminal demo, press Enter to start the prepared request, inspect
the Changes tab and press Ctrl+Q to exit.
On a headless Linux host, use `xvfb-run -a npm run demo`. To regenerate
the README walkthrough with FFmpeg, run [test/record-demo.sh](test/record-demo.sh).

## Persistent Missions

Select **Mission** in the composer. Enter discusses the task. **Run mission**
starts execution. In **Mission options**, choose a time limit, request cap,
one to four parallel workers, custom role profiles and any required commands.
Set **Keep working after I disconnect** for runs that should continue on the
host when the app or SSH connection closes. Wait until the background card
appears. Use the same chat later to refresh status, stop the run or review it.
Prompts that need a person are denied when running in the background.

![Persistent Mission options](../docs/images/mission-options.png)

The original checkout stays at its current commit. A successful run
provides a reviewable commit. A stopped run offers **Resume** if the
original base is unchanged. This starts a new budget and validates saved
commits. [See the Mission guide](../docs/missions.md) for recovery limits
and instructions to inspect a run from the host terminal.

## MCP tools

Choose **MCP servers** in the sidebar to inspect permissions and enabled
tools on the connected host. Pause or re-enable a server between turns.
Pausing clears its approvals and affects future work on this connection.
A background job already running uses the permissions it started with.
[Manage server entries on the project host](../docs/mcp.md).

## Settings

Use **Settings** in the sidebar or ⌘, on Mac and Ctrl+, on Linux.
**Chat** follows the active conversation. You can choose a model,
adjust supported reasoning levels, switch mode and open Mission options.
**Permissions** explains the effect of each local choice and links to MCP.
**Appearance** and **Companion** affect only this device.
Use Esc to return from a picker without losing the draft.
[See the illustrated guide](../docs/settings.md).

![Desktop Chat settings](../docs/images/settings.png)

## Interface

- **Layout:** a collapsible sidebar (projects and recent chats), the
  conversation, and an optional browser preview panel. Below 1000 px wide,
  opening one of the sidebar or preview closes the other.
- **Project navigation:** search saved projects by name, path, or host with
  Find a project (⌘/Ctrl+K). Filtering the list keeps the current project open.
- **Recent chats:** search names, initial-message previews, profiles and drafts.
  Use a row's **⋯** menu to rename or pin it. Names and pins are stored on this
  device and remain attached to the conversation when native resume creates a
  new run journal. Search covers up to 200 recent native runs and 200 saved
  local chats, with at most 200 matches shown and explicit limit notices.
- **Starting and following work:** starter cards fill an editable draft without
  sending it. The composer shows the connected model, even in a narrow window.
  Jump to latest returns to the end of a long conversation when you scroll up.
- **Model picker:** click the model badge above the composer to search all
  visible models from connected ChatGPT accounts and the host's configured
  profiles. **+ Add a provider** and **Edit current provider** open on the
  connected host. Saving returns to the model list without sending your draft.
  Leave the key field empty when offered to keep the existing credential for
  the same server. Each account keeps a private 15-minute catalog cache. **Refresh models**
  reloads it. Reasoning levels and defaults follow each account model's metadata.
  Unsupported catalog modes are disabled. Switching models or reasoning carries
  portable conversation text into a fresh native session and preserves the draft.
  **View transferred context** shows the carried text and links back to the previous
  chat. Original user constraints, replies and historical Mission results survive
  repeated switches and restarts. Images, tool output, private reasoning and
  approvals stay in the source; no old commands are rerun. Transfers over 128 KiB
  fail explicitly, leaving the source chat available.
  Switching is disabled while a turn runs. Saved chats restore their selected
  model without changing the account profile or signing in again.
- **Themes:** system, light, or dark, from Settings → Appearance. Fonts are
  bundled (Inter, SIL OFL); Thai and other scripts use your system fonts.
- **Window chrome:** macOS keeps its traffic lights in the title row, Windows
  draws its caption buttons over it, and Linux keeps the native window frame.
- **Conversation:** assistant text renders markdown (code blocks have Copy);
  tool activity collapses into one work log per burst; approvals appear above
  the composer with a scrollable command preview and visible approval buttons.
  Enter sends (not while an input method is composing), Shift+Enter inserts a
  newline, and you can keep drafting while SUI works.
- **Approvals:** Ask, Auto edits, and YOLO can be changed while idle or while
  approval is waiting. YOLO approves all local commands and scripts, including
  destructive actions, and file edits. Switching the dropdown to YOLO releases
  waiting local approvals immediately. Web/browser consent remains independent.
  **Switch to YOLO** also grants local command auto-approval for
  subsequent calls. Ask and Auto edits revoke that command grant. Approval
  choices are never restored from a previous connection.
- **Images:** drag and drop, paste, or attach PNG/JPEG/WebP files, then Send.
  Up to four images (4 MiB each, 8 MiB total) travel over SSH to the native agent.
  The account catalog supplies ChatGPT image capability; other profiles require
  trusted `image_input = true`. Draft images remain visible until sent and are
  restored if sending fails. Replay images live in private, integrity-checked
  files on the workspace host, outside journal text and exports.
- **Reopening:** the app saves its last connection and chat pointer privately
  and reconnects on startup. A project opens its latest meaningful chat; empty
  connections with no draft or label stay out of recent chats. Interrupted tool calls
  are marked as unknown outcomes in a new fork, never rerun automatically.
- **Drafts:** unsent text, images, annotation screenshots and comments persist
  per workspace/conversation, even before the first message. Switching chats or
  projects saves the current draft; reopening it restores that draft. New chat
  starts empty, while model/reasoning changes carry the current draft forward.
  **Clear draft** removes it without deleting history or its name/pin. Storage
  failures are visible and block switching/closing while a draft cannot be saved.
  Private files under the Electron user-data `chats/` directory use atomic saves,
  128 KiB text/comment bounds, a 12 MiB record limit and 64 MiB total across at
  most 1000 records; existing drafts are never evicted to make room. They stay
  on this device, outside the host's journals and model requests until Send.
- **Recovery:** terminal errors offer relevant actions: sign in/configure a
  provider, choose a different model, manage ChatGPT usage, or reconnect to the
  saved chat. Provider repair returns to **Resume chat**, preserving native
  history and the selected ChatGPT model/reasoning. If the repaired settings
  are incompatible, **Continue with conversation text** offers a new chat with
  portable context; images, tool output and approvals remain in the original.
  Selecting another profile in the repair form uses this continuation too.
  A failed reconnect keeps the saved chat pointer, draft and attachments. A
  failed request stays available to restore after reconnecting, alongside a
  newer draft; recovery does not send it automatically. Rejected annotations
  retain their text, comment and selected screenshot. Changing workspace or
  choosing New chat starts a separate conversation.
- **Mission review:** select an agent under **Inspect agent activity** during
  execution. Afterwards, **Review changes & checks** opens runtime-recorded
  gates, audits, agent journals and file diffs pinned to the recorded base and
  accepted commit. Reopened conversations retain their review links. Views are
  bounded and disclose omissions; original checkouts are never changed. Failed
  and stopped runs offer a retained-worktree selector for current tracked and
  untracked changes. These mutable files are labelled unaccepted. Review never
  reruns checks, Git clean/process filters or applies changes; binary untracked
  files have no text preview, and deleted worktrees remain unavailable.
- **Browser preview:** enter a full URL or a bare address such as
  `www.google.com` or `localhost:5173`. Bare loopback addresses use HTTP;
  other bare hosts use HTTPS. SSH **Forward & open** waits for the tunnel
  to listen before loading the page and reports SSH startup errors.
- **Companion:** a slime that lives in a strip above the composer, so it never
  covers messages on its own. It runs back and forth while SUI works, bounces
  and asks `?` when it needs an approval (the buttons remain the only way to
  approve), cheers or frets when a run ends, naps after 45 seconds, follows your
  cursor, looks down while you type, and can be clicked or picked up. Choose its
  color, accessory, size, and name — or turn it off — in Settings → Companion. Motion can be Full, Calm (it stays put), or Off; it defaults to Calm
  when the system asks for reduced motion.
- **Shortcuts** (⌘ on macOS, Ctrl elsewhere): B sidebar, J preview, K project
  search, N new chat, `,` Settings.

Appearance choices are stored on this device only and never sent to SUI.

## Development on macOS and Linux

Install Rust, Node.js 22.12+ and npm. From this directory:

```bash
npm ci
npm run dev
```

`npm run dev` builds `target/debug/sui`, installs Electron's runtime if needed,
and opens the app. To create an ad-hoc-signed Mac DMG and ZIP on a Mac:

```bash
npm run dist:mac
```

Artifacts appear in `desktop/dist/`. The GitHub `Desktop` workflow builds both
Apple Silicon and Intel DMG/ZIP files, verifies both bundles' signatures and
architectures, runs the bundled Rust executable, and checks that the packaged
app stays running on Mac runners. It also exercises installation and replacement
with local release artifacts before attaching the packages to a tagged GitHub
Release after the core release is ready.
The same workflow runs the real Electron interface test on Linux, including
project search, starter drafts, transcript navigation, annotations, and the
minimum window size; Desktop publishing requires that test to pass too.
The app's sidebar checks GitHub Releases for a newer Mac build and can download,
verify, and open its DMG. Drag the app to Applications to finish updating.

## Install on macOS

[Download SUI Desktop](https://github.com/fordft/sui/releases/latest).
Choose the `arm64.dmg` for Apple Silicon or `x64.dmg` for Intel.
The app and its embedded binaries are ad-hoc signed, with the JIT and library
validation entitlements Electron needs on Apple Silicon. Ad-hoc signatures
verify package integrity; they do not provide Apple Developer ID trust or
notarization. Gatekeeper can still block a downloaded DMG app.

The explicit [Desktop installer](../install-desktop.sh) verifies the release's
SHA-256 checksum, bundle identity, architectures, and signatures before copying
the app to `~/Applications/SUI Desktop.app`. It removes download quarantine from
that copy only, runs the bundled SUI version check, and then replaces an existing
SUI Desktop installation. It leaves the existing app in place if verification
fails and restores it if replacement fails. It needs no sudo or Apple account.

```bash
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/fordft/sui/releases/latest/download/install-desktop.sh | sh
open "$HOME/Applications/SUI Desktop.app"
```

To inspect the installer first, download it to a file and run
`sh install-desktop.sh`. An optional absolute directory argument changes the
installation location; `SUI_TAG=v0.20.0 sh install-desktop.sh` pins a release.
Use the same location for later updates. If you installed manually in
`/Applications`, pass `/Applications` when it is writable to your user, or
remove the older copy after installing to `~/Applications`.

The in-app update button opens a DMG for manual installation.
If macOS blocks an app you trust, see
[Apple’s first-launch instructions](https://support.apple.com/en-us/102445).
Confirm the source of the app and the release checksum before proceeding.

## Install on Linux

Open [Releases](https://github.com/fordft/sui/releases/latest) and download a
Linux x64 build. Match its SHA-256 digest against the accompanying
`SUI-Desktop-<version>-SHA256SUMS.txt`. Both packages include the Rust engine.

- **Debian and Ubuntu.** Choose the `linux-amd64.deb` package and open it
  in the system software installer. Then launch **SUI Desktop**.
- **Other x64 distributions.** Make the `linux-x86_64.AppImage` executable
  with your file manager or `chmod +x`, then open it. The AppImage needs
  FUSE support and a system that permits Chromium sandboxing. If user
  namespaces are unavailable, use the Debian package on a compatible system
  or install the [terminal app](../docs/guide.md#install).
- **Source builds.** `npm run dist:linux` builds both formats for the host
  architecture. CI verifies the x64 packages, compares their embedded
  engine and app files, and starts the installed app with the sandbox enabled.

Native Windows Desktop packages are unavailable. The CLI also runs in WSL2.

## Use

1. Choose **This Mac / This computer → Choose a folder** to use the system's
   folder chooser. For SSH, select a host alias imported from `~/.ssh/config`
   (including `Include` files), or choose **Enter another host** for a new
   `user@host`. **Reload SSH config** picks up changes without restarting SUI.
   **Connect & choose folder** opens a folder browser on that host, starting
   at your home directory. Open subfolders, go Up or Home, filter names, or
   show hidden folders, then choose **Use this folder → Open workspace**.
   Browsing does not start the agent and does not require SUI on the host.
   Recent folders are offered separately for each host; a manual path remains
   available. SSH uses your normal user, port, keys, agent and jump-host
   configuration. New host keys are saved on first connection; changed keys
   are rejected. Password/passphrase prompts are noninteractive; unlock your
   key in ssh-agent or macOS Keychain before connecting. If needed, choose
   **Install or update SUI on SSH host** in the dialog. It runs the repository's
   checksum-checking `install.sh` over SSH on that host.
2. Choose a saved model profile from the host's dropdown, or choose **Add a
   provider**. For **ChatGPT**, click **Continue with ChatGPT**, approve ChatGPT
   plan usage in your system browser, then open the workspace. Choose or switch
   account models beside the message box; no repeat sign-in or API key is needed. **OpenAI API** uses an API key and
   its preset Responses endpoint; **Ollama** uses a local endpoint without a key.
   Other compatible Chat Completions and Responses endpoints can be entered too.
3. Send a task, optionally with image attachments. The app streams output and
   keeps each tool approval's buttons visible even for long commands. Switch
   approval mode beside the composer or directly from a pending prompt. Recent
   chats resume when native replay checks allow it; reopening the app restores
   the last connection and chat without running old commands.
4. Open an HTTP(S) URL in the browser panel. For a web app listening on a
   remote machine's loopback address, enter its port under **Remote preview**;
   the app creates an SSH port forward.
5. Choose **Annotate**, click an element or drag an area, then write a comment
   beside the chat and send it. SUI receives the page URL, DOM selector, nearby
   text, viewport and selected bounds with the comment. Page text is labeled
   untrusted. A screenshot of the visible selected area appears in the draft
   and is sent with your comment. Captures are scaled to at most 1600 pixels
   on their longest edge and share the normal four-image/8 MiB submission limit.
   Choose an image-capable model or explicitly remove the screenshot for a
   text-only annotation. Images travel through the existing private image
   transport and replay storage, never through connection preferences.

Desktop 0.20.0 uses protocol 7. Update the Rust host and Desktop together. Older hosts fail before starting a session or model call.
The new CLI still accepts older Desktop protocols, and existing journals stay
compatible. Device-local draft files are additive; an older Desktop ignores
them without deleting them. The
remote workspace must exist. The remote installation button requires HTTPS
access to GitHub Releases on that host; it installs the latest released SUI, so
the release must include `desktop-bridge`, `desktop-setup`, and `desktop-provider`
for this app.
The app first uses `~/.sui/bin/sui`, then `sui` from the remote PATH. API keys
entered in the setup dialog travel through local stdio or
SSH stdin and are stored by SUI in the selected host's owner-only global config.
The app stores project locations, profile/model/reasoning choices, and the last
chat pointer locally, never API keys or saved permission grants.

ChatGPT setup follows OpenAI's [Sign in with ChatGPT guide](https://developers.openai.com/cookbook/articles/sign-in-with-chatgpt).
Plan access depends on account eligibility and the permissions actually granted.
The model list uses the account's catalog, cached privately on the workspace
host with its reasoning metadata. Explicit refresh bypasses the cache. Cached
choices from an expired catalog are marked when a network/server refresh fails;
authentication failures never fall back to stale access. Display names are labels,
and only the exact model slug is sent to the public Responses API. This is a
separate `kind = "chatgpt"` transport; existing `codex-oauth` profiles and API-key
profiles keep their existing behavior. ChatGPT plan cost remains unknown.

Credentials stay in protected, atomic, owner-only files under
`$SUI_HOME/chatgpt/` (default `~/.config/sui/chatgpt/`). Each named account profile
keeps its registration separate; use a different profile name to add an account
or workspace. Returning sign-in reuses its issued client ID and verified account.
Signing out clears its tokens and attempts remote revocation, while retaining the
registration. Unconfirmed revocation is shown explicitly. **Manage usage** opens
ChatGPT Settings → Usage and remains available beside the connected model.

For SSH, sign-in completes locally, then the main process transfers the protected
credential record over SSH stdio. Tokens never reach the renderer or argv. The
remote host retains its own installation ID and owns subsequent refreshes;
the local transfer store retains registration metadata without access or refresh
tokens. Both machines need a SUI build supporting `desktop-provider`. This follows
OpenAI's [self-hosted VM flow](https://developers.openai.com/siwc/token-sharing-open-source/self-hosted-vms).
Cancelling sign-in or closing the connection dialog stops the pending login.
Host discovery reads only aliases, without evaluating config commands or
reading key files. OpenSSH interprets the connection settings when you connect.
Wildcard and negated `Host` patterns are settings, not selectable host names.
Discovery is bounded to 64 config files, 256 KiB per file, 2 MiB total and 500
aliases; a warning reports any limit reached. The remote folder browser shows
at most 500 folders per directory and reports truncation; a manual path can
reach folders outside that list. Closing the browser, changing host or closing
the dialog cancels its pending SSH request. An SSH listing times out after
20 seconds and never changes the currently connected project.

## Verification

```bash
npm test
# Linux GUI smoke test, when Xvfb is installed:
xvfb-run -a node_modules/.bin/electron --no-sandbox test/electron-smoke.js
# Workspace flow through a temporary loopback SSH server (openssh-server):
xvfb-run -a node_modules/.bin/electron --no-sandbox test/workspace-smoke.js
```

`npm test` covers the bridge command construction, the markdown renderer, the
companion's math and preference validation, and the page shell (every asset
exists and is packaged, markup stays inside the CSP, every element the scripts
use exists, every preload call is exposed). Host discovery, safe directory
names, listing bounds, SSH failures, timeouts and cancellation are covered too.

The GUI smoke test opens the actual Electron window, connects to a local SUI
bridge, opens a test web page and checks element annotation, then that the
native preview view steps aside for dialogs and leaves with its panel. The
workspace smoke test uses real OpenSSH, temporary keys and an isolated config
to import a host, browse and filter remote folders, then open a workspace in
the native bridge. It also covers provider repair after a 401, failed reconnect
and retry, native image history, and explicit continuation after incompatible
profile changes. The local smoke covers ChatGPT reauthentication using account
fixtures. CI runs both. External SSH hosts, macOS's native chooser UI
and live model requests require separate validation on those systems.
