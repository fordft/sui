use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::Path;

/// Typed, validated task-plan artifact the orchestrator must produce.
/// The runtime owns everything downstream of this point.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MissionPlan {
    pub objective: String,
    /// Commit the whole mission branches from; must resolve in the repo.
    pub base_commit: String,
    pub tasks: Vec<TaskContract>,
    /// Deterministic gates run on the integration candidate.
    #[serde(default)]
    pub integration_checks: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TaskContract {
    pub id: String,
    pub objective: String,
    /// Paths this task exclusively owns. A trailing "/**" or "/" means a
    /// directory prefix; anything else is an exact file.
    pub owned_paths: Vec<String>,
    #[serde(default)]
    pub read_paths: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Deterministic acceptance commands run in the worker worktree.
    pub acceptance: Vec<String>,
    pub max_turns: Option<usize>,
}

const MAX_TASKS: usize = 8;

/// Full validation: shape invariants + the base revision resolves in-repo.
/// Async — the rev-parse must not block the mission runtime's executor.
pub async fn validate(plan: &MissionPlan, repo: &Path) -> Result<()> {
    validate_shape(plan)?;
    super::worktree::git_rev(repo, &plan.base_commit)
        .await
        .with_context(|| format!("plan: base_commit '{}' does not resolve", plan.base_commit))?;
    Ok(())
}

pub fn validate_commands(commands: &[String]) -> Result<()> {
    if commands.len() > 16
        || commands
            .iter()
            .any(|c| c.trim().is_empty() || c.contains('\0') || c.len() > 4096)
    {
        bail!("provide up to 16 nonempty checks of at most 4096 bytes each");
    }
    Ok(())
}

pub fn validate_trusted(paths: &[String]) -> Result<()> {
    for path in paths {
        if path.len() > 4096
            || path.contains('\0')
            || path
                .split('/')
                .any(|p| matches!(p, "" | "." | ".." | ".git"))
        {
            bail!("trusted paths must be literal paths inside the repository");
        }
    }
    Ok(())
}

/// Repo-free plan invariants checked before repository validation.
pub fn validate_shape(plan: &MissionPlan) -> Result<()> {
    if plan.objective.trim().is_empty() {
        bail!("plan: empty objective");
    }
    if plan.tasks.is_empty() {
        bail!("plan: no tasks");
    }
    if plan.tasks.len() > MAX_TASKS {
        bail!("plan: {} tasks exceeds cap {MAX_TASKS}", plan.tasks.len());
    }

    validate_commands(&plan.integration_checks)?;
    let mut ids = HashSet::new();
    for t in &plan.tasks {
        // Task ids become worktree dir names (wt_dir.join(&id) — a
        // "../" id would make remove_dir_all delete arbitrary paths),
        // git branch names, journal filenames, and session keys. Restrict to a filesystem-and-ref-safe alphabet
        // and reserve the control-plane names so a task can't collide
        // with orchestrator/auditor/escalation session keys.
        if !valid_task_id(&t.id) || !ids.insert(t.id.to_ascii_lowercase()) {
            bail!("plan: duplicate or invalid task id '{}'", t.id);
        }
        if t.objective.trim().is_empty() || t.max_turns == Some(0) {
            bail!(
                "plan: task {} needs an objective and a positive turn limit",
                t.id
            );
        }
        validate_commands(&t.acceptance)?;
        if t.owned_paths.is_empty() {
            bail!("plan: task {} has no owned_paths", t.id);
        }
        if t.acceptance.is_empty() {
            bail!("plan: task {} has no acceptance commands", t.id);
        }
        for p in &t.owned_paths {
            let root = match parse_owned(p) {
                Owned::Dir(r) | Owned::Exact(r) => r,
            };
            if root.is_empty()
                || root == "."
                || root == "**"
                || root.contains('\0')
                || root
                    .split('/')
                    .any(|component| matches!(component, "" | "." | ".." | ".git"))
            {
                bail!("plan: task {} owns the whole tree — must be bounded", t.id);
            }
        }
    }
    for t in &plan.tasks {
        for d in &t.depends_on {
            if !plan.tasks.iter().any(|task| &task.id == d) {
                bail!("plan: task {} depends on unknown task {}", t.id, d);
            }
            if d == &t.id {
                bail!("plan: task {} depends on itself", t.id);
            }
        }
    }
    // acyclic (Kahn)
    {
        let mut indeg: std::collections::HashMap<&str, usize> = Default::default();
        for t in &plan.tasks {
            indeg.entry(&t.id).or_insert(0);
            for _ in &t.depends_on {
                *indeg.entry(&t.id).or_insert(0) += 1;
            }
        }
        let mut q: VecDeque<&str> = indeg
            .iter()
            .filter(|(_, &d)| d == 0)
            .map(|(&k, _)| k)
            .collect();
        let mut seen = 0;
        while let Some(k) = q.pop_front() {
            seen += 1;
            for t in &plan.tasks {
                if t.depends_on.iter().any(|d| d == k) {
                    let e = indeg.get_mut(t.id.as_str()).unwrap();
                    *e -= 1;
                    if *e == 0 {
                        q.push_back(&t.id);
                    }
                }
            }
        }
        if seen != plan.tasks.len() {
            bail!("plan: dependency cycle");
        }
    }
    // ownership must be pairwise disjoint — this is what prevents conflicts
    for (i, a) in plan.tasks.iter().enumerate() {
        for b in &plan.tasks[i + 1..] {
            for pa in &a.owned_paths {
                for pb in &b.owned_paths {
                    if patterns_overlap(pa, pb) {
                        bail!(
                            "plan: tasks {} and {} overlap on ownership ({} vs {})",
                            a.id,
                            b.id,
                            pa,
                            pb
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Safe task-id alphabet: worktree dir component, git branch suffix,
/// journal filename, session key. Reserved names are control-plane
/// session keys — a task using one would hijack the shared pool.
fn valid_task_id(id: &str) -> bool {
    const RESERVED: &[&str] = &[
        "orchestrator",
        "auditor",
        "escalation",
        "control",
        "integration",
    ];
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && !RESERVED.contains(&id.to_ascii_lowercase().as_str())
        && !id.ends_with("-repair")
}

/// Parsed `owned_paths` pattern — the single implementation of the
/// convention documented on `TaskContract`: a trailing `/**` or `/`
/// means a directory prefix, otherwise an exact file. `Dir` carries
/// the canonical root with every trailing `/**`/`/` stripped.
enum Owned<'a> {
    Dir(&'a str),
    Exact(&'a str),
}

fn parse_owned(p: &str) -> Owned<'_> {
    let mut s = p;
    loop {
        if let Some(r) = s.strip_suffix("/**") {
            s = r;
        } else if let Some(r) = s.strip_suffix('/') {
            s = r;
        } else {
            break;
        }
    }
    if s.len() == p.len() {
        Owned::Exact(p)
    } else {
        Owned::Dir(s)
    }
}

/// Does a changed file path fall inside an owned pattern?
pub fn path_owned(path: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pat| match parse_owned(pat) {
        Owned::Dir(root) => path.starts_with(&format!("{root}/")),
        Owned::Exact(f) => path == f,
    })
}

/// Do two owned patterns possibly cover the same file?
fn patterns_overlap(a: &str, b: &str) -> bool {
    let (pa, a_dir) = match parse_owned(a) {
        Owned::Dir(r) => (r, true),
        Owned::Exact(f) => (f, false),
    };
    let (pb, b_dir) = match parse_owned(b) {
        Owned::Dir(r) => (r, true),
        Owned::Exact(f) => (f, false),
    };
    if a == b || pa == pb {
        return true;
    }
    // dir prefix vs anything under it
    if a_dir && (pb.starts_with(&format!("{pa}/")) || pb == pa) {
        return true;
    }
    if b_dir && (pa.starts_with(&format!("{pb}/")) || pa == pb) {
        return true;
    }
    // file pattern can't overlap a different file pattern
    // dir pattern vs file: dir owns files beneath it
    if a_dir && !b_dir && b.starts_with(&format!("{pa}/")) {
        return true;
    }
    if b_dir && !a_dir && a.starts_with(&format!("{pb}/")) {
        return true;
    }
    false
}

/// Execution waves: tasks grouped so every task's deps are in earlier waves.
pub fn waves(plan: &MissionPlan) -> Vec<Vec<usize>> {
    let mut done: HashSet<&str> = HashSet::new();
    let mut remaining: Vec<usize> = (0..plan.tasks.len()).collect();
    let mut out = Vec::new();
    while !remaining.is_empty() {
        let wave: Vec<usize> = remaining
            .iter()
            .copied()
            .filter(|&i| {
                plan.tasks[i]
                    .depends_on
                    .iter()
                    .all(|d| done.contains(d.as_str()))
            })
            .collect();
        if wave.is_empty() {
            break; // cycle — validate() already rejects
        }
        for &i in &wave {
            done.insert(&plan.tasks[i].id);
        }
        remaining.retain(|i| !wave.contains(i));
        out.push(wave);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_rules() {
        assert!(patterns_overlap("src/a.rs", "src/a.rs"));
        assert!(patterns_overlap("src/**", "src/a.rs"));
        assert!(patterns_overlap("src/**", "src/sub/**"));
        assert!(patterns_overlap("src/", "src/a.rs"));
        assert!(!patterns_overlap("src/a.rs", "src/b.rs"));
        assert!(!patterns_overlap("src/**", "lib/x.rs"));
    }

    #[test]
    fn path_owned_rules() {
        let own = vec!["src/**".to_string(), "exact.txt".to_string()];
        assert!(path_owned("src/deep/x.rs", &own));
        assert!(path_owned("exact.txt", &own));
        assert!(!path_owned("other/x.rs", &own));
        assert!(!path_owned("exact2.txt", &own));
    }

    // membership and disjointness read the same parse: a file inside a
    // pattern must always be flagged as overlapping it, and a file
    // outside must never be.
    #[test]
    fn owned_and_overlap_agree() {
        for pat in ["src/**", "src/", "exact.txt", "a/**", "a/b/c.rs"] {
            for f in [
                "src/x.rs",
                "src/deep/y.rs",
                "exact.txt",
                "a/b/c.rs",
                "a/z.rs",
                "other.txt",
            ] {
                let owned = path_owned(f, &[pat.to_string()]);
                assert_eq!(
                    owned,
                    patterns_overlap(pat, f),
                    "{pat} vs {f}: membership and disjointness disagree"
                );
            }
        }
    }
}
