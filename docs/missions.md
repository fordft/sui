# Persistent Missions

[Overview](../README.md) · [Terminal controls](guide.md#the-tui) · [Settings](settings.md) · [MCP](mcp.md)

Give Sui a concrete goal, tell it what must pass, and decide how long it can keep working. Sui checks the combined changes before offering you a commit. **You decide whether to merge.**

## Start with a small project

Open a trusted Git checkout with at least one commit. A Mission starts from committed `HEAD`. Uncommitted changes and untracked files stay in your checkout. Install the project's toolchain on the machine where you want the work to run.

1. Select **Mission**. Discuss what you want. For example, “How should we display delivery times longer than an hour?” You can plan before creating a Git repo.
2. Open **Mission options**. For a first run, try 30 minutes and two workers. Expand **Models and required tests** and add a command you already use, such as `npm test`. A required check runs on the combined changes.
3. Enter a measurable objective. For example, “Show 45 minutes as 45 min, 60 as 1 hr and 135 as 2 hr 15 min. Keep the public API. Add tests for all three cases.”
4. Select **Run mission**. The card shows the stage, workers, checks, attempts, repairs and outcome. Open **Review changes & checks** to inspect the evidence.

![Desktop time budget, background choice and one required test](images/mission-options.png)

In the terminal, open `sui --mission`. Use `/settings` → **Mission** for budgets and checks. Send a discussion message with Enter. Type `/run` followed by the objective to execute it. `Ctrl+S` stops the current foreground work. Open **Tasks** for progress and **Changes** for the result.

> [!IMPORTANT]
> Mission workers and checks run commands automatically as your OS user. The Solo approval setting applies to Solo. Worktrees separate Git files and commits, but commands can access the rest of the machine and its network. Use a dedicated low-privilege host for unfamiliar projects. Keep secrets out of task descriptions, commands and test output. Tool approvals for MCP, web research and browser actions are independent.

## Choose a budget

| Setting | What it controls |
| --- | --- |
| Standard | A bounded run with limited repair and escalation. The foreground client stays connected. |
| Persistent | A shared time and request budget, checkpoints, repeated repairs and a fresh final review. Stops on acceptance, cancellation, a blocking failure, a stall or a limit. |
| Reasoning effort | How much effort a compatible model can spend on one reply. This does not extend the Mission. |
| Workers | One to four concurrent workers on independent tasks. Dependent changes wait for their prerequisites. Plans contain at most eight tasks. |
| Required checks | Up to 16 commands, each at most 4,096 bytes. The operator sets these before execution. Every command must pass. |

A Persistent run can use **1–1,440 minutes** and **1–10,000 provider attempts**. The CLI defaults are 24 hours and 500 attempts with `--persistent`. Retries and context compaction count. A request cap is not a currency limit. Each attempt can have a different cost, and external tools may charge separately.

Persistent mode can reopen an integrated candidate for up to 32 repairs and escalate up to eight times. Repeating the same work without progress stops the run earlier. A rejected tree cannot pass just because a later model gives it a different verdict. The supervisor reserves each attempt before sending it. The Usage view counts completed request events, so a request in flight can explain a difference.

## Run in the background

In Desktop, select a Persistent duration and **Keep working after I disconnect**. Start the run and wait for the background card before closing the app. Reopen the same chat to check or stop the job. A disconnected SSH client is fine if the host keeps the process running. Sleep, a reboot, or host policy can interrupt it. Sui does not install a system service or restart jobs automatically.

![Background Mission status after reconnecting to the host](images/background.png)

From a macOS or Linux shell, run the following inside a trusted Rust project. Replace `codex` with a working profile on the host and use the project's own test command. Configure a profile with `sui auth codex` or an [alternative provider](guide.md#model-planes). Session-only and terminal keyring credentials are unavailable to a separate command-line process.

```sh
job=$(sui-mission --persistent --detach \
  --control-profile codex --worker-profile codex \
  --minutes 1440 --max-requests 500 --max-workers 2 \
  --task "Fix the failing parser tests and cover empty input" \
  --acceptance "cargo test --locked")
printf '%s\n' "$job"
sui-mission --status "$job"
```

`--detach` prints the ID after a checkpoint exists. A launch error can include an ID to inspect before retrying. Omit `--detach` for foreground operation. In background mode an action requiring an interactive approval is denied. Explicit MCP allowlists still apply.

Use `--auditor-profile NAME` for a separate audit model. The final review uses a fresh control session. Repeat `--acceptance` for additional checks. Add `--trusted-path tests` to run the operator checks on a disposable copy with `tests` restored from the original commit. This protects an existing test suite against changes in the candidate. For new independent tests, keep the harness outside the checkout and reference its absolute path.

## Resume a stopped Mission

Run these commands as the same user on the same host, in the original checkout. Add `--workspace /path/to/project` if needed.

```sh
sui-mission --list
sui-mission --status "$job"
sui-mission --stop "$job"
```

`--list` reports up to 100 recent Persistent runs for this checkout with IDs, including Desktop and terminal jobs. `--stop` asks the host to cancel an active run. Use `--status` again and wait for `active` to become false. When `resumable` is true, choose **Resume** on the Desktop card, use `/missions` in the terminal, or run

```sh
sui-mission --persistent --resume "$job" \
  --control-profile codex --worker-profile codex \
  --minutes 60 --max-requests 120 --max-workers 2
```

Resume starts a **new run with a fresh budget**. Add `--detach` if you want another background run. Sui uses the saved objective, plan, original checks and trusted paths. It validates the base and completed commits, builds new worktrees and reruns checks and review. Incomplete edits remain available for inspection in retained worktrees. Permissions are evaluated again. A recovered task may contact external services again, so check the result of any interrupted external action first.

A live run, an accepted result or a checkpoint already being resumed cannot be resumed. If the original `HEAD` changed, review the old work separately or start a new Mission at the new base. Checkpoints live under `~/.local/share/sui/runs/` on the host. Treat these files as private project data.

## Review the result

![Accepted commit and diff in Desktop](images/review.png)

1. Inspect the decision, failed attempts, final gates and per-file diff. A worker finishing its turn is insufficient for acceptance. The runtime requires a valid plan, ownership checks, successful commands and a valid audit. Persistent mode also requires the final review.
2. In a shell, use `sui-mission --status "$job"` for the original `base` and `result.accepted_sha`. Review their exact difference with `git diff BASE_SHA ACCEPTED_SHA`, replacing both names with the recorded hashes.
3. To run your own tests without changing your current checkout, use `git worktree add --detach ../sui-review ACCEPTED_SHA` with an unused directory. Review any unexpected file or dependency changes before running code.
4. Merge the reviewed commit using your normal Git process. If the result has no accepted SHA, the work is unaccepted. Retained worktrees show their current contents and can change after a run ends.

Use `--keep-worktrees` to retain successful worktrees too. The accepted commit and branch remain available after regular cleanup. [See the terminal diff](images/terminal-changes.png) · [How verification works](../DESIGN.md#budgets-and-recovery).
