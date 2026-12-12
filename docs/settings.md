# Settings that fit the task

[Overview](../README.md) · [ภาษาไทย](../README.th.md) · [Missions](missions.md) · [MCP](mcp.md)

Start with **Solo**, **Ask before changes** and one model you can already use. You can try Sui without setting up workers, deciding on a budget or editing a configuration file.

## Desktop

Open **Settings** at the bottom of the sidebar or press `⌘,` on macOS or `Ctrl+,` on Linux. The line at the bottom tells you where the setting applies. Use **Esc** to return from a picker or an options page.

![Chat settings and their scope](images/settings.png)

| I want to… | Go to |
| --- | --- |
| Pick a model or plan a Mission | **Chat**. The same selection appears above the message box. |
| Change how much a model thinks | **Chat → Reasoning** when the model offers multiple choices. |
| Run longer, choose reviewers or require tests | **Chat → Work mode → Mission**, then **Mission options**. Expand **Models and required tests** for advanced choices. |
| Change what requires a click | **Permissions**. The local options apply to Solo in this chat. The MCP button opens the connected host's server list. |
| Use a light theme or stop motion | **Appearance**. Choose a device theme and a motion preference. |
| Change the slime or hide it | **Companion**. A cosmetic change never answers a permission prompt. |
| Work on another machine | Open the **Projects** menu, select an SSH alias, then **Connect & choose folder**. [Browse a host](../desktop/README.md#use). |

**Chat → Model** lists models on the connected computer. Use **+ Add a provider** to save another account or **Edit current provider** to update the one in use. Leave the API key blank when the form offers to keep your saved key. Saving returns to the model list. Select a model to start using it. Esc goes back one page and keeps your search.

Selecting a different model or reasoning level starts a new session with a copy of the supported conversation context. Your draft stays with you. Choose **View transferred context** to see what moved or **Open previous chat** to return. Wait for an active turn to finish before switching. A new chat starts with fresh approvals.

## Terminal

Run `sui settings` from the shell or type `/settings` in Sui. Use the mouse or these keys.

| Action | Keys |
| --- | --- |
| Switch sections | Left, Right or Tab |
| Choose a row | Up or Down |
| Change a value or open a picker | Enter |
| Return to the preceding screen | Esc |
| Find any command while chatting | `Ctrl+P` or type `/` |
| Switch between chat, tasks, changes, usage and settings | `Ctrl+T` |

![Terminal Settings with the five sections and a hint for the active row](images/terminal-settings.png)

- **Models** connects providers and chooses a profile and model for each role. **Solo** talks to you, the **orchestrator** makes the plan, **workers** implement it and the **auditor** reviews the combined changes. Choose the same profile with different models without changing the account default. Select the profile default to clear a role override. The auditor can follow the orchestrator.
- **Mission** controls work mode, one to four workers, duration, request budget and extra checks. The saved terminal checks apply to future Missions across projects. Remove or change them when switching to a project with a different test command.
- **Permissions** groups local command approval, web research and MCP inspection. A new terminal session asks before changes unless you explicitly opt in to automatic approval.
- **Appearance** controls color, motion, mouse capture and the display of reasoning. Hiding reasoning has no effect on model effort.
- **Project** sets the default folder and lets you export a report.

### Add a connection

![Provider chooser on first launch](images/terminal-first.png)

Select a provider and follow the hint below the fields. Use **Sign in** for account providers. In **Model**, press Enter to browse, or type the exact model ID. **Test connection** makes a small live request that may incur charges. **Save** stores the connection. Use a new connection for a different server.

![Local model connection with a request destination and a hint](images/terminal-provider.png)

For a secret key, choose the OS keyring, a private config file (plaintext), or the current session. New keyring entries follow the profile name and server address. Changing models on the same server keeps your key. A machine without a usable keyring defaults to the config file. For a headless job, use a named environment variable or a private user configuration on that machine. The dedicated `sui-mission` process has no access to a key held by the running terminal interface. Use Desktop to manage a Desktop ChatGPT sign-in.

### Why did Sui choose this value?

```sh
sui settings --explain
sui --workspace . --mission settings --explain
```

These commands show the active terminal folder, mode, model assignments, permissions, budget and appearance with their sources. They work without a configured model and do not launch a tool, contact a provider or write the file. Required commands are shown as a count.

| Choice | How Sui chooses |
| --- | --- |
| Project folder | `--workspace`, then the saved `[ui].workspace`, then the current directory. If a saved folder disappears, use `sui --workspace . settings` to select another. |
| Model | `sui --profile NAME` selects the Solo and orchestrator profile for this terminal launch. Otherwise a saved role wins. An unassigned auditor follows the orchestrator. Automatic selection prefers a configured endpoint over a detected account. |
| Work mode | `--mission` starts in Mission. Otherwise Sui uses the saved mode or starts in Solo. |
| Motion | `SUI_MOTION`, then the saved choice, then the SSH or local default. |
| Terminal web research | `[ui].web_access`, then `SUI_WEB_ACCESS`, then `[web].access`, then off. |

The interactive terminal reads user profiles from `~/.config/sui/config.toml` or `$SUI_HOME/config.toml`. The terminal saves changed fields and keeps unrelated settings and comments. Each save reads the latest version under a lock. The last save to the same setting wins. An invalid file triggers a diagnostic before it can be overwritten.

A project `sui.toml` can supply agent limits. Profiles, secrets and MCP registrations belong in user-owned configuration. For one-shot requests, explicit endpoint flags and `--config` are also available. See the [annotated configuration](../sui.example.toml).

## Permissions

![Desktop approval settings for the current chat](images/permissions.png)

| Solo setting | File edits | Local commands and scripts |
| --- | --- | --- |
| Ask before changes | Ask | Ask |
| Allow file edits | Allow | Ask |
| Allow all local commands (YOLO) | Allow | Allow, including destructive commands |

Changing to automatic local approval can also release a waiting local request. Web, browser and MCP access keep their own rules. Commands themselves run as your OS user and can use the network. **Mission workers** automatically run local commands and checks in separate Git worktrees. Use only a trusted machine and checkout. [Read the Mission guide](missions.md#start-with-a-small-project).
