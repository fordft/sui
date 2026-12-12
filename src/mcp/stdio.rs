//! Local MCP servers run as the current user, never through a shell.
//! Keep stdout exclusively for JSON-RPC. An abandoned child and any
//! descendants in its process group must not outlive the client.
use anyhow::{Context, Result};
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context as TaskContext, Poll};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub(super) struct Process(Child);
impl Process {
    pub(super) async fn shutdown(mut self) {
        self.terminate();
        // A cancelled tool is not done until the child has been reaped.
        // Bound waiting for uninterruptible system calls.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.0.wait()).await;
    }
    fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.0.id().filter(|v| *v > 1 && *v <= i32::MAX as u32) {
            // The child is the leader of the process group created below.
            unsafe {
                libc::kill(-(id as i32), libc::SIGKILL);
            }
        }
        let _ = self.0.start_kill();
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}

pub(super) struct Lines<R> {
    stdout: R,
    len: usize,
}
impl<R> Lines<R> {
    pub(super) fn new(stdout: R) -> Self {
        Self { stdout, len: 0 }
    }
}
impl<R: AsyncRead + Unpin> AsyncRead for Lines<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.stdout).poll_read(cx, buf))?;
        for b in &buf.filled()[before..] {
            self.len = if *b == b'\n' { 0 } else { self.len + 1 };
            if self.len > super::MAX_WIRE {
                buf.set_filled(before);
                return Poll::Ready(Err(std::io::Error::other("MCP line exceeds 2 MiB")));
            }
        }
        Poll::Ready(Ok(()))
    }
}

pub(super) fn launch(
    workspace: &Path,
    executable: &Path,
    args: &[String],
) -> Result<(Process, (Lines<ChildStdout>, ChildStdin))> {
    let mut cmd = Command::new(executable);
    cmd.args(args)
        .current_dir(workspace)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for k in [
        "HOME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TZ",
        "SystemRoot",
    ] {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .context("start MCP process. Check the absolute command path")?;
    let stdout = child.stdout.take().context("no MCP stdout")?;
    let stdin = child.stdin.take().context("no MCP stdin")?;
    Ok((Process(child), (Lines::new(stdout), stdin)))
}
