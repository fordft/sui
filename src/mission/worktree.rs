use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// Mutating ops serialize here — a parallel wave issues `worktree add` /
/// `branch -D` / `merge` concurrently and they contend on .git/worktrees
/// metadata + ref locks. The ops are milliseconds; the parallel part is
/// the agent run, which stays unlocked. Read-only ops don't take it.
static WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// All git ops are async — they run inside the mission runtime shared
/// with the TUI, so a blocking Command would stall unrelated tasks.
async fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let mut command = tokio::process::Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().context("spawn git")?;
    // Mission cancellation drops this future. Git's hooks must stop too,
    // before they can finish a commit after the mission reports cancellation.
    let _group = GitGroup(child.id());
    let out = child.wait_with_output().await.context("wait for git")?;

    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if args.contains(&"-z") {
        return String::from_utf8(out.stdout).context("Mission needs UTF-8 filenames");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

struct GitGroup(Option<u32>);
impl Drop for GitGroup {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.filter(|&p| p > 0 && p <= i32::MAX as u32) {
            // kill_on_drop covers Git itself; its hooks share this group.
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        }
    }
}

pub async fn head(repo: &Path) -> Result<String> {
    git(repo, &["rev-parse", "HEAD"]).await
}

/// Read-only prerequisite check. Never initialize, stage or commit user files.
pub async fn preflight(repo: &Path) -> Result<String> {
    let inside = git(repo, &["rev-parse", "--is-inside-work-tree"]).await
        .context("Mission execution needs a Git repository with a commit. You can keep chatting with the coordinator without Git; initialize and commit the intended project files before running a mission")?;
    if inside != "true" {
        bail!("Mission execution needs a working Git checkout, not a bare repository");
    }
    head(repo).await.context("Mission execution needs at least one Git commit. Commit the intended project files first; coordinator chat remains available")
}

/// Resolve any ref to a commit sha.
pub async fn git_rev(repo: &Path, r: &str) -> Result<String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{r}^{{commit}}"),
        ],
    )
    .await
}

/// Refuse a name collision. A preexisting branch may still hold user work.
pub async fn add(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    let _g = WRITE_LOCK.lock().await;
    git(
        repo,
        &[
            "worktree",
            "add",
            "-b",
            branch,
            &path.to_string_lossy(),
            base,
        ],
    )
    .await?;
    Ok(())
}

/// Stage everything in the worktree and commit. Returns the commit sha.
/// A clean worktree returns the current HEAD (repair rounds may produce
/// no new diff).
pub async fn commit_all(wt: &Path, msg: &str) -> Result<String> {
    let _g = WRITE_LOCK.lock().await;
    git(wt, &["add", "-A"]).await?;
    let status = git(wt, &["status", "--porcelain"]).await?;
    if !status.is_empty() {
        git(wt, &["commit", "-m", msg]).await?;
    }
    git(wt, &["rev-parse", "HEAD"]).await
}

/// Files changed vs `base` in a worktree (staged or not).
pub async fn changed_files(wt: &Path, base: &str) -> Result<Vec<String>> {
    let args = [
        "diff",
        "--no-ext-diff",
        "--no-renames",
        "--name-only",
        "-z",
        base,
        "--",
    ];
    let (files, untracked) = tokio::try_join!(
        git(wt, &args),
        git(wt, &["ls-files", "--others", "--exclude-standard", "-z"]),
    )?;
    let mut names: Vec<String> = files
        .split_terminator('\0')
        .chain(untracked.split_terminator('\0'))
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// A gate or auditor may inspect a candidate, never replace or dirty it.
pub async fn verify_tip(wt: &Path, expected: &str) -> Result<()> {
    anyhow::ensure!(
        head(wt).await? == expected,
        "candidate commit moved during verification"
    );
    anyhow::ensure!(
        git(wt, &["status", "--porcelain", "-z"]).await?.is_empty(),
        "candidate files changed during verification"
    );
    Ok(())
}

pub async fn tree(repo: &Path, commit: &str) -> Result<String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{commit}^{{tree}}"),
        ],
    )
    .await
}

/// Hydrate only the worker's committed tree. The new branch always starts
/// at this run's verified base and never merges the old branch history.
pub async fn restore_tree(wt: &Path, from: &str, to: &str, base: &str) -> Result<()> {
    let same = tree(wt, from).await? == tree(wt, base).await?;
    let _g = WRITE_LOCK.lock().await;
    if same {
        git(wt, &["read-tree", "--reset", "-u", to]).await?;
    } else {
        // An upstream task may have been repaired since this worker ran.
        // Carry over only its committed difference, preserving the new base.
        git(
            wt,
            &["read-tree", "-m", "--aggressive", "-u", from, base, to],
        )
        .await?;
        anyhow::ensure!(
            git(wt, &["ls-files", "-u"]).await?.is_empty(),
            "checkpoint conflicts with repaired dependencies"
        );
    }
    Ok(())
}

/// Check paths against the immutable base, before a worker can add
/// a new file that happens to match a requested path.
pub async fn verify_trusted(repo: &Path, base: &str, paths: &[String]) -> Result<()> {
    for item in paths {
        git(repo, &["cat-file", "-e", &format!("{base}:{item}")])
            .await
            .with_context(|| format!("trusted path is absent from base: {item}"))?;
    }
    Ok(())
}

/// A clean final diff alone does not prove that earlier commits on the
/// branch stayed within the contract. Check pre-committed work as well.
pub async fn verify_worker_history(wt: &Path, base: &str, owned: &[String]) -> Result<()> {
    let tip = head(wt).await?;
    if tip == base {
        return Ok(());
    }
    git(wt, &["merge-base", "--is-ancestor", base, &tip])
        .await
        .context("worker moved away from its assigned base")?;
    let range = format!("{base}..{tip}");
    anyhow::ensure!(
        git(wt, &["rev-list", "--merges", "-1", &range])
            .await?
            .is_empty(),
        "worker merged another branch into its task"
    );
    let paths = git(
        wt,
        &[
            "log",
            "--format=",
            "--name-only",
            "--no-renames",
            "-z",
            &range,
            "--",
        ],
    )
    .await?;
    anyhow::ensure!(
        paths
            .split_terminator('\0')
            .filter(|s| !s.is_empty())
            .all(|f| super::plan::path_owned(f, owned)),
        "worker commit history contains out-of-scope paths"
    );
    Ok(())
}

pub async fn verification_tree(
    repo: &Path,
    path: &Path,
    sha: &str,
    base: &str,
    trusted: &[String],
) -> Result<()> {
    verify_trusted(repo, base, trusted).await?;
    let _g = WRITE_LOCK.lock().await;
    git(
        repo,
        &["worktree", "add", "--detach", &path.to_string_lossy(), sha],
    )
    .await?;
    for item in trusted {
        git(
            path,
            &[
                "--literal-pathspecs",
                "restore",
                "--source",
                base,
                "--worktree",
                "--",
                item,
            ],
        )
        .await?;
    }
    Ok(())
}

/// Diff base..wt (bounded by caller).
pub async fn diff(wt: &Path, base: &str) -> Result<String> {
    git(wt, &["diff", base]).await
}

/// Merge `branch` into the integration worktree. On conflict, abort the
/// merge and report the conflicted files.
pub async fn merge(integration_wt: &Path, branch: &str) -> Result<()> {
    let _g = WRITE_LOCK.lock().await;
    match git(
        integration_wt,
        &["merge", "--no-ff", "-m", &format!("merge {branch}"), branch],
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(e) => {
            let conflicts = git(integration_wt, &["diff", "--name-only", "--diff-filter=U"])
                .await
                .unwrap_or_default();
            let _ = git(integration_wt, &["merge", "--abort"]).await;
            bail!("merge conflict on {branch}: {conflicts} ({e:#})")
        }
    }
}

/// Reset a worktree hard to a ref (re-integration after repair).
pub async fn reset_hard(wt: &Path, to: &str) -> Result<()> {
    let _g = WRITE_LOCK.lock().await;
    git(wt, &["reset", "--hard", to]).await?;
    Ok(())
}

pub async fn remove(repo: &Path, path: &Path) {
    let _g = WRITE_LOCK.lock().await;
    let _ = git(
        repo,
        &["worktree", "remove", "--force", &path.to_string_lossy()],
    )
    .await;
}

/// Delete a scratch branch (control worktree) — unlike task/integration
/// branches it carries no deliverable, so it must not linger.
pub async fn branch_delete(repo: &Path, branch: &str) {
    let _g = WRITE_LOCK.lock().await;
    let _ = git(repo, &["branch", "-D", branch]).await;
}

pub fn worktrees_dir(run_dir: &Path) -> PathBuf {
    run_dir.join("worktrees")
}
