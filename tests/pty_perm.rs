//! PTY regression: run the real `sui tui` binary in a pseudo-terminal,
//! drive the permission modal with raw keystrokes (no newlines), and
//! verify tool gating end to end.
//!
//! Regression target: shortcut keys must decide the modal on a single
//! byte — no Enter — and a session approval must release the gate for
//! every later protected tool without another prompt.

mod common;

use common::{sse, tc};
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static FIXTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn write_file_call(id: &str, path: &str) -> String {
    sse(
        json!({"choices": [{"index": 0, "delta": {"role": "assistant",
        "tool_calls": [tc(id, "write_file",
            &json!({"path": path, "content": "wrote"}).to_string())]},
        "finish_reason": "tool_calls"}]}),
    )
}

fn text_done() -> String {
    sse(
        json!({"choices": [{"index": 0, "delta": {"role": "assistant",
        "content": "done"}, "finish_reason": "stop"}]}),
    )
}

/// Two protected calls in sequence: request → write_file(perm1); after a
/// successful tool result → write_file(perm2); after a denied result or
/// two tool results → text. Any refusal must come back as a tool message
/// containing "denied" (the gate's denial result text).
fn mock() -> u16 {
    common::serve(|_raw, msgs| {
        let tools: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
        let last_tool = tools
            .last()
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        if last_tool.contains("denied") || tools.len() >= 2 {
            text_done()
        } else if tools.len() == 1 {
            write_file_call("w2", "out/perm2.txt")
        } else {
            write_file_call("w1", "out/perm1.txt")
        }
    })
}

fn fixture() -> (PathBuf, PathBuf) {
    let tag = format!(
        "sui-pty-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        FIXTURE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let repo = std::env::temp_dir().join(format!("{tag}-repo"));
    let home = std::env::temp_dir().join(format!("{tag}-home"));
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir_all(home.join(".config/sui")).unwrap();
    let git = |a: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(a)
            .output()
            .unwrap();
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(repo.join("README.md"), "# fixture\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);
    (repo, home)
}

struct Pty {
    repo: PathBuf,
    buf: Arc<Mutex<Vec<u8>>>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Box<dyn portable_pty::MasterPty + Send>,
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            let bytes = self.buf.lock().unwrap_or_else(|error| error.into_inner());
            let tail = &bytes[bytes.len().saturating_sub(2500)..];
            eprintln!(
                "PTY fixture {} output tail: {:?}",
                self.repo.display(),
                String::from_utf8_lossy(tail)
            );
        }
    }
}

/// Spawn `sui tui` under a real pty against the mock provider.
fn spawn(port: u16, repo: &PathBuf, home: &PathBuf) -> Pty {
    spawn_with(port, repo, home, &["tui"])
}

fn spawn_with(port: u16, repo: &PathBuf, home: &PathBuf, args: &[&str]) -> Pty {
    std::fs::write(
        home.join(".config/sui/config.toml"),
        format!(
            "[profiles.mock]\nbase_url = \"http://127.0.0.1:{port}\"\nmodel = \"mock-model\"\n\n[ui]\nworkspace = \"{}\"\nmode = \"solo\"\nsolo_profile = \"mock\"\n",
            repo.display()
        ),
    )
    .unwrap();
    let pair = NativePtySystem::default()
        .openpty(PtySize {
            rows: 40,
            cols: 140,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_sui"));
    for arg in args {
        cmd.arg(arg);
    }
    cmd.cwd(repo);
    cmd.env("HOME", home);
    cmd.env("TERM", "xterm-256color");
    let child = pair.slave.spawn_command(cmd).unwrap();
    let mut reader = pair.master.try_clone_reader().unwrap();
    let writer = pair.master.take_writer().unwrap();
    let buf = Arc::new(Mutex::new(Vec::new()));
    let sink = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = reader.read(&mut chunk) {
            if n == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
    });
    Pty {
        repo: repo.clone(),
        buf,
        writer,
        child,
        master: pair.master,
    }
}

#[test]
fn pty_draft_waits_for_enter_and_settings_remains_a_separate_screen() {
    let (repo, home) = fixture();
    let mut p = spawn_with(
        mock(),
        &repo,
        &home,
        &["tui", "--draft", "review-the-parcel-status"],
    );
    wait_for("unsent draft", Duration::from_secs(10), || {
        count(&p.buf, "review-the-parcel-status") > 0
    });
    send(&mut p, b"\x14\x14\x14\x14");
    wait_for("models settings", Duration::from_secs(5), || {
        count(&p.buf, "Providers & roles") > 0
    });
    send(&mut p, b"\t");
    wait_for("next page", Duration::from_secs(5), || {
        count(&p.buf, "mission budget") > 0
    });
    assert_eq!(count(&p.buf, "deny"), 0);
    send(&mut p, b"\x1b");
    wait_for("draft restored", Duration::from_secs(5), || {
        count(&p.buf, "review-the-parcel-status") > 1
    });
    send(&mut p, b"\r");
    wait_for("send only after Enter", Duration::from_secs(10), || {
        count(&p.buf, "deny") > 0
    });
    send(&mut p, b"\x11");
}

fn count(buf: &Arc<Mutex<Vec<u8>>>, pat: &str) -> usize {
    let b = buf.lock().unwrap();
    let s = String::from_utf8_lossy(&b);
    s.matches(pat).count()
}

fn wait_for<F: Fn() -> bool>(what: &str, timeout: Duration, f: F) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn send(p: &mut Pty, bytes: &[u8]) {
    p.writer.write_all(bytes).unwrap();
    p.writer.flush().unwrap();
}

/// Wait for the first full paint, send the task, wait for the modal.
fn to_modal(p: &mut Pty) {
    wait_for("initial paint", Duration::from_secs(10), || {
        count(&p.buf, "Enter") > 0
    });
    send(p, b"do it\r");
    wait_for("permission modal", Duration::from_secs(15), || {
        count(&p.buf, "deny") > 0
    });
}

/// 'a' (lowercase) must approve the session on a single byte — no Enter —
/// and the next protected tool must run without another prompt.
#[test]
fn pty_a_session_single_byte() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);
    send(&mut p, b"a");
    let f1 = repo.join("out/perm1.txt");
    let f2 = repo.join("out/perm2.txt");
    wait_for("first file", Duration::from_secs(10), || f1.exists());
    // session approval: second protected call runs unprompted — nothing
    // else is sent, so a second modal would deadlock this wait
    wait_for("second file (unprompted)", Duration::from_secs(15), || {
        f2.exists()
    });
    wait_for("AUTO badge", Duration::from_secs(5), || {
        count(&p.buf, "AUTO") > 0
    });
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// Same for uppercase 'A'.
#[test]
fn pty_upper_a_session_single_byte() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);
    send(&mut p, b"A");
    wait_for("first file", Duration::from_secs(10), || {
        repo.join("out/perm1.txt").exists()
    });
    wait_for("second file (unprompted)", Duration::from_secs(15), || {
        repo.join("out/perm2.txt").exists()
    });
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// 'Y' must approve only the current action: the next protected tool
/// prompts again; a follow-up 'y' then completes the run.
#[test]
fn pty_y_once_still_prompts() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);
    send(&mut p, b"Y");
    let f1 = repo.join("out/perm1.txt");
    let f2 = repo.join("out/perm2.txt");
    wait_for("first file", Duration::from_secs(10), || f1.exists());
    // once-only: second write must NOT happen on its own
    std::thread::sleep(Duration::from_secs(2));
    assert!(!f2.exists(), "once-approval leaked into session approval");
    // the second modal is open; one more 'y' finishes the run
    send(&mut p, b"y");
    wait_for("second file", Duration::from_secs(10), || f2.exists());
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// 'n' denies immediately; the run ends with no file written.
#[test]
fn pty_n_denies() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);
    send(&mut p, b"n");
    wait_for("run to settle", Duration::from_secs(10), || {
        count(&p.buf, "run finished") > 0
            || !p.buf.lock().unwrap().is_empty() && count(&p.buf, "denied") > 0
    });
    assert!(!repo.join("out/perm1.txt").exists());
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// Ctrl+S keeps working while the permission modal is parked: the gate
/// unblocks, the tool is denied, the run ends.
#[test]
fn pty_ctrl_s_stops_during_permission() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);
    send(&mut p, b"\x13"); // Ctrl+S
    wait_for("stop to settle the run", Duration::from_secs(10), || {
        count(&p.buf, "run finished") > 0
    });
    if repo.join("out/perm1.txt").exists() {
        // forensic: dump the transcript tail — an approve path would be
        // visible as the decision or the tool result text
        let transcript = {
            let bytes = p.buf.lock().unwrap_or_else(|error| error.into_inner());
            String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(3000)..]).into_owned()
        };
        panic!(
            "perm1.txt written despite stop in fixture {} — transcript tail:\n{}",
            repo.display(),
            transcript
        );
    }
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// One physical keypress, one approval: a Press+Release pair (kitty-style
/// CSI-u events) must not approve two consecutive prompts.
#[test]
fn pty_release_never_approves_next_modal() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    to_modal(&mut p);

    // 'y' Press via CSI-u (kitty protocol) — approves tool 1
    send(&mut p, b"\x1b[121;1:1u");
    let f1 = repo.join("out/perm1.txt");
    let f2 = repo.join("out/perm2.txt");
    wait_for("first file", Duration::from_secs(10), || f1.exists());

    // tool 2's gate parks with its modal open (identical cells render a
    // zero-diff paint, so we can't count the text — give it time), then
    // the Release tail of the same keypress arrives — it must be ignored
    std::thread::sleep(Duration::from_millis(1500));
    send(&mut p, b"\x1b[121;1:3u");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !f2.exists(),
        "Release tail of 'y' approved the second prompt"
    );

    // a fresh Press still decides the open modal
    send(&mut p, b"y");
    wait_for("second file", Duration::from_secs(10), || f2.exists());
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// Mouse wiring end-to-end: SGR wheel-up bytes arrive (MOUSE_ON was
/// emitted at startup), crossterm parses ScrollUp, the transcript
/// scrolls and its footer says so. The fixture must exceed the viewport;
/// an empty conversation correctly cannot scroll.
#[test]
fn pty_mouse_wheel_scrolls() {
    let (repo, home) = fixture();
    let port = common::serve(|_, _| {
        common::sse_text(&format!("{}SCROLL_READY", "conversation row\n".repeat(70)))
    });
    let mut p = spawn(port, &repo, &home);
    wait_for("initial paint", Duration::from_secs(10), || {
        count(&p.buf, "Enter") > 0
    });
    send(&mut p, b"show a long answer\r");
    wait_for("scrollable conversation", Duration::from_secs(10), || {
        count(&p.buf, "SCROLL_READY") > 0
    });
    // wheel up at (30,10) — inside the transcript pane
    send(&mut p, b"\x1b[<64;30;10M");
    wait_for("scroll indicator", Duration::from_secs(10), || {
        count(&p.buf, "rows") > 0
    });
    // wheel back down → live
    send(&mut p, b"\x1b[<65;30;10M");
    send(&mut p, b"\x1b[<65;30;10M");
    let _ = p.child.kill();
    let _ = p.child.wait();
}

/// Drag-select end-to-end: down/drag/release over transcript rows must
/// emit an OSC52 clipboard write (\x1b]52;c;<b64>\x07) into the output
/// stream — that's the "copies like opencode" path over the wire.
#[test]
fn pty_mouse_drag_copies_osc52() {
    let (repo, home) = fixture();
    let port = mock();
    let mut p = spawn(port, &repo, &home);
    wait_for("initial paint", Duration::from_secs(10), || {
        count(&p.buf, "Enter") > 0
    });
    // Submit a real task: the new empty state is not a transcript item.
    let finished = count(&p.buf, "ended");
    send(&mut p, b"Inspect the workspace\r");
    wait_for("permission modal", Duration::from_secs(15), || {
        count(&p.buf, "deny") > 0
    });
    send(&mut p, b"n");
    wait_for("run finished", Duration::from_secs(10), || {
        count(&p.buf, "ended") > finished
    });
    // Wire coordinates are 1-based: header y=1, top padding y=2,
    // user label y=3, task text y=4. Drag a visible task-text range.
    send(&mut p, b"\x1b[<0;4;4M");
    send(&mut p, b"\x1b[<32;22;4M");
    send(&mut p, b"\x1b[<0;22;4m");
    wait_for("osc52 copy sequence", Duration::from_secs(10), || {
        count(&p.buf, "\x1b]52;c;") > 0
    });
    let _ = p.child.kill();
    let _ = p.child.wait();
}

#[test]
fn pty_view_shortcuts_work_from_activity_focus() {
    let (repo, home) = fixture();
    let port = common::serve(|_, _| text_done());
    let mut p = spawn(port, &repo, &home);
    wait_for("initial paint", Duration::from_secs(10), || {
        count(&p.buf, "Enter") > 0
    });
    send(&mut p, b"inspect workspace\r");
    // Fast responses can coalesce into a single frame. Check the footer outcome.
    wait_for("run complete", Duration::from_secs(10), || {
        count(&p.buf, "ended") > 0
    });
    send(&mut p, b"\t");
    wait_for("activity focus", Duration::from_secs(5), || {
        count(&p.buf, "↑↓ select") > 0
    });
    send(&mut p, b"\x02"); // Ctrl+B: one physical chord.
    wait_for("sidebar", Duration::from_secs(5), || {
        count(&p.buf, "MODELS") > 0
    });
    send(&mut p, b"\x12"); // Ctrl+R, still in activity focus.
    wait_for("reasoning saved", Duration::from_secs(5), || {
        std::fs::read_to_string(home.join(".config/sui/config.toml"))
            .unwrap()
            .contains("reasoning = \"hidden\"")
    });
    send(&mut p, b"\x0f"); // Ctrl+O
    wait_for("mode saved", Duration::from_secs(5), || {
        std::fs::read_to_string(home.join(".config/sui/config.toml"))
            .unwrap()
            .contains("mode = \"mission\"")
    });
    send(&mut p, b"\x1bOP"); // F1 in an xterm-compatible terminal.
    wait_for("help", Duration::from_secs(5), || {
        count(&p.buf, " Help ") > 0
    });
    send(&mut p, b"\x11");
    wait_for("terminal restoration", Duration::from_secs(5), || {
        count(&p.buf, "\x1b[?1049l") > 0
    });
    let _ = p.child.wait();
}

/// Commands operate on the real UI without consuming a draft; preference
/// persistence, mouse geometry after resize, and terminal cleanup are end to end.
#[test]
fn pty_palette_theme_paste_resize_and_restore() {
    let (repo, home) = fixture();
    let received = Arc::new(Mutex::new(String::new()));
    let sink = received.clone();
    let port = common::serve(move |_raw, messages| {
        let user = messages.iter().rev().find(|m| m["role"] == "user").unwrap();
        *sink.lock().unwrap() = user["content"].as_str().unwrap().into();
        text_done()
    });
    let mut p = spawn(port, &repo, &home);
    wait_for("initial paint", Duration::from_secs(10), || {
        count(&p.buf, "Enter") > 0
    });
    send(
        &mut p,
        b"\x1b[200~first draft line\nsecond draft line\nlast draft line\x1b[201~",
    );
    wait_for("multiline draft", Duration::from_secs(5), || {
        count(&p.buf, "last draft line") > 0
    });
    send(&mut p, b"\x10"); // Ctrl+P
    wait_for("command palette", Duration::from_secs(5), || {
        count(&p.buf, "Toggle theme") > 0
    });
    send(&mut p, b"theme\r");
    wait_for("theme persistence", Duration::from_secs(5), || {
        std::fs::read_to_string(home.join(".config/sui/config.toml"))
            .unwrap()
            .contains("theme = \"terminal\"")
    });
    let paints = count(&p.buf, "SUI");
    p.master
        .resize(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    wait_for("resized paint", Duration::from_secs(5), || {
        count(&p.buf, "SUI") > paints
    });
    let palettes = count(&p.buf, "Ctrl+R");
    send(&mut p, b"\x1b[<0;75;1M\x1b[<0;75;1m");
    wait_for("mouse palette after resize", Duration::from_secs(5), || {
        count(&p.buf, "Ctrl+R") > palettes
    });
    assert!(
        received.lock().unwrap().is_empty(),
        "paste and palette never submit a task"
    );
    send(&mut p, b"\x1b");
    // Wait for the next draw before sending Enter; Esc can be an escape prefix
    // on legacy terminals, so keep the two inputs separate.
    std::thread::sleep(Duration::from_millis(100));
    send(&mut p, b"\r");
    wait_for("draft submitted intact", Duration::from_secs(5), || {
        !received.lock().unwrap().is_empty()
    });
    assert_eq!(
        received
            .lock()
            .unwrap()
            .split("\n── sui task guidance ")
            .next()
            .unwrap(),
        "first draft line\nsecond draft line\nlast draft line"
    );
    send(&mut p, b"\x11"); // Ctrl+Q
    wait_for("terminal cleanup", Duration::from_secs(5), || {
        count(&p.buf, "\x1b[?1049l") > 0
            && count(&p.buf, "\x1b[?2004l") > 0
            && count(&p.buf, "\x1b[?1006l") > 0
    });
    assert!(p.child.wait().unwrap().success());
    assert!(
        !repo.join("out/perm1.txt").exists(),
        "text-only mock never wrote a file"
    );
}
