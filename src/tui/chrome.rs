//! Adaptive navigation, command completion and live run summary. Rendering only.
//! All clicks use the same rectangles as the text. Narrow layouts keep the
//! approval state and runtime limits visible before secondary shortcuts.
use super::app::{App, Hit, HitZone, Modal, Mode, Role, Tab};
use super::commands::{Command, SLASH};
use super::text::ellipsize;
use super::{slime, transcript};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

fn clean(text: &str) -> String {
    transcript::clean(text).replace('\n', " ")
}

fn hit(app: &App, r: Rect, hit: Hit) {
    if !r.is_empty() {
        app.hits.borrow_mut().push(HitZone {
            x: r.x,
            y: r.y,
            w: r.width,
            h: r.height,
            hit,
        });
    }
}

pub(super) fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        _ if seconds.is_multiple_of(3600) => format!("{}h", seconds / 3600),
        _ if seconds < 3600 && seconds.is_multiple_of(60) => format!("{}m", seconds / 60),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

pub(super) fn header(f: &mut Frame, app: &App, a: Rect, ms: u64) {
    let th = app.theme();
    let w = a.width as usize;
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let auto = app.auto.load(std::sync::atomic::Ordering::Relaxed);
    let approve =
        matches!(app.modal, Some(Modal::Permission { .. })) || !app.pending_perms.is_empty();
    let mission = app.mode == Mode::Mission;
    let mode = if mission { "Mission" } else { "Solo" };
    let active = if mission { th.mission } else { th.accent };
    let (state, color) = if approve {
        ("APPROVAL".to_string(), th.warning)
    } else if app.running {
        let elapsed = app
            .started
            .map(|t| duration(t.elapsed().as_secs()))
            .unwrap_or_default();
        (format!("{} {elapsed}", slime::spinner(ms)), th.glow)
    } else if app.resume_pending {
        ("Loading".to_string(), th.muted)
    } else if app.outcome == "accepted" {
        ("Accepted".into(), th.success)
    } else {
        (String::new(), th.muted)
    };
    let mut head = vec![];
    if w >= 54 {
        head.push(Span::styled(
            format!(" {} ", slime::face(slime::mood(app), ms)),
            Style::default().fg(th.accent),
        ));
    }
    if w >= 24 || (!auto && !approve) {
        head.push(Span::styled(
            "SUI ",
            bold.fg(slime::lerp(th.accent, th.glow, slime::pulse(ms, 2400))),
        ));
    }
    if auto {
        head.push(Span::styled(" AUTO ", bold.fg(th.warning)));
    }
    if w >= 34 || (!auto && !approve) {
        head.push(Span::styled(format!(" {mode} "), bold.fg(active)));
    }
    if !state.is_empty() {
        head.push(Span::styled(format!(" {state} "), bold.fg(color)));
    }
    let used = head.iter().map(Span::width).sum::<usize>();
    let free = w.saturating_sub(used);
    let commands = if free >= 28 {
        " Commands ^P "
    } else if free >= 5 {
        " ^P "
    } else {
        ""
    };
    let nav = if free >= 77 {
        Tab::ALL.to_vec()
    } else if free >= 24 {
        vec![app.tab]
    } else {
        vec![]
    };
    let nav_width = nav.iter().map(|t| t.name().len() + 2).sum::<usize>() + commands.len();
    let mut x = a.right().saturating_sub(nav_width as u16);
    let room = free.saturating_sub(nav_width);
    if room > 5 {
        let ws = app
            .workspace
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace");
        head.push(Span::styled(
            ellipsize(&format!("  /  {}", clean(ws)), room - 1),
            Style::default().fg(th.muted),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(head)), a);
    for t in nav {
        let r = Rect::new(x, a.y, (t.name().len() + 2) as u16, a.height);
        let style = if app.tab == t {
            bold.fg(th.text)
                .bg(th.selection)
                .add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(th.muted)
        };
        f.render_widget(Paragraph::new(format!(" {} ", t.name())).style(style), r);
        hit(app, r, Hit::Tab(t));
        x = r.right();
    }
    let r = Rect::new(x, a.y, commands.len() as u16, a.height);
    f.render_widget(Paragraph::new(commands).style(bold.fg(th.accent)), r);
    hit(app, r, Hit::Commands);
}

pub(super) fn metadata(f: &mut Frame, app: &App, a: Rect) {
    let th = app.theme();
    let is_mission = app.mode == Mode::Mission;
    let role = if is_mission {
        Role::Orchestrator
    } else {
        Role::Solo
    };
    let name = app.role_profile(role).unwrap_or_default();
    let model = app.model_for_role(role).filter(|s| !s.is_empty());
    let label = if name.is_empty() {
        "Select a model in Settings".into()
    } else if let Some(model) = model {
        format!("{}  ·  {}", clean(&name), clean(model))
    } else {
        clean(&name)
    };
    let right = if let Some(p) = &app.mission_progress {
        let left = p.limit.saturating_sub(p.used);
        if app.running && a.width < 68 {
            format!("{}/{} tasks · {left} left", p.completed, p.total)
        } else if app.running {
            let time = p
                .seconds
                .saturating_sub(app.started.map_or(0, |t| t.elapsed().as_secs()));
            format!(
                "{}/{} tasks · {left} requests · {} left",
                p.completed,
                p.total,
                duration(time)
            )
        } else {
            format!(
                "{}/{} tasks · {}/{} requests",
                p.completed, p.total, p.used, p.limit
            )
        }
    } else if app.running {
        "Follow-up draft".into()
    } else if is_mission {
        app.ui.persistent_minutes.map_or_else(
            || "Standard · ^O switch".into(),
            |m| format!("Persistent · {} · ^O Solo", duration(m.saturating_mul(60))),
        )
    } else if a.width > 86 {
        format!("^O Mission   ^B sidebar   v{}", env!("CARGO_PKG_VERSION"))
    } else {
        "^O Mission".into()
    };
    let right_len = right.width() as u16;
    let right_len = if app.mission_progress.is_some() || a.width >= right_len + 23 {
        right_len.min(a.width.saturating_sub(2))
    } else {
        0
    };
    let left = Rect::new(
        a.x.saturating_add(2),
        a.y,
        a.width.saturating_sub(right_len + 5),
        a.height,
    );
    f.render_widget(
        Paragraph::new(ellipsize(&label, left.width as usize)).style(Style::default().fg(th.muted)),
        left,
    );
    hit(
        app,
        Rect::new(
            left.x,
            left.y,
            left.width.min(label.width() as u16),
            left.height,
        ),
        Hit::Tab(Tab::Settings),
    );
    let r = Rect::new(
        a.right().saturating_sub(right_len + 2),
        a.y,
        right_len,
        a.height,
    );
    f.render_widget(
        Paragraph::new(ellipsize(&right, right_len as usize))
            .style(Style::default().fg(if is_mission { th.mission } else { th.muted })),
        r,
    );
}

pub(super) fn home_actions(app: &App, area: Rect) -> Line<'static> {
    let th = app.theme();
    let mission = app.mode == Mode::Mission;
    let available = area.width as usize;
    let mut actions = if mission {
        vec![
            ("/run", Command::RunMission),
            ("/missions", Command::Missions),
        ]
    } else {
        vec![
            ("/resume", Command::Sessions),
            ("/mission", Command::Mode(Mode::Mission)),
        ]
    };
    actions.push(("/mcp", Command::Mcp));
    actions.push(("/settings", Command::View(Tab::Settings)));
    let mut width = 0;
    let mut spans = vec![];
    let mut targets = vec![];
    for (name, command) in actions {
        let len = name.width() + 2;
        let gap = if spans.is_empty() { 0 } else { 2 };
        if width + gap + len > available {
            break;
        }
        if gap != 0 {
            spans.push(Span::raw("  "));
        }
        width += gap;
        let color = match command {
            Command::Mode(Mode::Mission) | Command::RunMission => th.mission,
            Command::Mcp => th.success,
            _ => th.glow,
        };
        let text = format!(" {name} ");
        spans.push(Span::styled(
            text,
            th.panel().fg(color).add_modifier(Modifier::BOLD),
        ));
        targets.push((width, len, command));
        width += len;
    }
    let start = area.x + ((available - width) / 2) as u16;
    for (offset, len, cmd) in targets {
        hit(
            app,
            Rect::new(start + offset as u16, area.y, len as u16, area.height),
            Hit::Home(cmd),
        );
    }
    Line::from(spans)
}

/// Reserve rows above the composer. A menu never covers transcript text or a
/// permission prompt, and no hit zones are attached to hidden rows.
pub(super) fn completion(f: &mut Frame, app: &App, r: Rect) {
    let matches = app.suggestions();
    let n = matches.len();
    let th = app.theme();
    let len = r.height as usize - 2;
    let selected = app.suggestion.min(n - 1);
    let start = selected.saturating_sub(len / 2).min(n - len);
    let title = format!(" Commands  {}/{} ", selected + 1, n);
    let block = super::draw::panel(app).title(title);
    f.render_widget(Clear, r);
    f.render_widget(block, r);
    for (row, &idx) in matches.iter().skip(start).take(len).enumerate() {
        let (name, cmd, description) = SLASH[idx];
        let is_selected = row + start == selected;
        let r = Rect::new(r.x + 1, r.y + 1 + row as u16, r.width - 2, 1);
        let style = if is_selected {
            th.panel().bg(th.selection)
        } else {
            th.panel()
        };
        let description = if cmd == Command::RunMission && app.mode == Mode::Solo {
            "Switch to /mission first"
        } else {
            description
        };
        let line = Line::from(vec![
            Span::styled(
                format!("{} {name:<11}", if is_selected { "›" } else { " " }),
                style.fg(th.glow).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                ellipsize(description, r.width.saturating_sub(13) as usize),
                style.fg(if is_selected { th.text } else { th.muted }),
            ),
        ]);
        f.render_widget(Paragraph::new(line).style(style), r);
        hit(app, r, Hit::Suggest(idx));
    }
}

/// A single reading order, compact enough to expose the live stage, task
/// counts and last check even in a 24-line terminal.
pub(super) fn sidebar(f: &mut Frame, app: &App, a: Rect) {
    let th = app.theme();
    let mission = app.mode == Mode::Mission;
    let ink = if mission { th.mission } else { th.accent };
    let body = Rect::new(a.x + 2, a.y, a.width.saturating_sub(3), a.height);
    let width = body.width as usize;
    let muted = th.panel().fg(th.muted);
    let label = th.panel().fg(ink).add_modifier(Modifier::BOLD);
    let mut rows: Vec<(Line<'static>, Tab)> = vec![];
    let title = |text: &str| Line::from(Span::styled(text.to_string(), label));
    let field = |name: &str, text: String, color: Color| {
        let key = match name {
            "Stage" | "Budget" | "Limit" | "Tasks" | "Requests" | "Time left" | "Repairs"
            | "Finished" | "Commit" | "Input" | "Output" => format!("{name:<10}"),
            "Coordinator" | "Auditor" | "Solo" => format!("{name:<12}"),
            _ if name.starts_with("Workers") => format!("{name:<12}"),
            _ => name.into(),
        };
        let value = ellipsize(&clean(&text), width.saturating_sub(key.width() + 1));
        Line::from(vec![
            Span::styled(format!("{key} "), muted),
            Span::styled(value, th.panel().fg(color)),
        ])
    };
    let meter = |done: usize, total: usize, color: Color| {
        let n = if total == 0 {
            0
        } else {
            done.saturating_mul(width)
                .checked_div(total)
                .unwrap_or(0)
                .min(width)
        };
        Line::from(vec![
            Span::styled("━".repeat(n), th.panel().fg(color)),
            Span::styled("─".repeat(width - n), th.panel().fg(th.border)),
        ])
    };
    let spacer = || (Line::default(), Tab::Chat);
    let stage = if app.running {
        if app.stage.is_empty() {
            "Working"
        } else {
            &app.stage
        }
    } else if app.outcome.is_empty() {
        "Ready"
    } else {
        &app.outcome
    };
    let state = match stage {
        "accepted" | "done" => th.success,
        "failed" | "rejected" => th.error,
        _ => th.text,
    };
    let task = Tab::Tasks;
    let settings = Tab::Settings;
    rows.push((title(if mission { "MISSION" } else { "SESSION" }), task));
    rows.push((field("Stage", stage.into(), state), task));
    if let Some(p) = app.mission_progress {
        if p.total != 0 {
            rows.push((
                field(
                    "Tasks",
                    format!("{} of {} complete", p.completed, p.total),
                    th.text,
                ),
                task,
            ));
            rows.push((meter(p.completed, p.total, th.success), task));
        }
        rows.push((
            field(
                "Requests",
                format!("{} / {}", p.used, p.limit),
                if p.used >= p.limit {
                    th.warning
                } else {
                    th.text
                },
            ),
            task,
        ));
        if app.running {
            let left = p
                .seconds
                .saturating_sub(app.started.map_or(0, |t| t.elapsed().as_secs()));
            rows.push((field("Time left", duration(left), th.text), task));
        }
        if p.repairs > 0 {
            rows.push((field("Repairs", p.repairs.to_string(), th.warning), task));
        }
    } else if mission && !app.running {
        if let Some(m) = app.ui.persistent_minutes {
            let cap = app
                .ui
                .mission_requests
                .unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS);
            rows.push((
                field("Budget", duration(m.saturating_mul(60)), th.text),
                settings,
            ));
            rows.push((field("Limit", format!("{cap} requests"), th.text), settings));
        } else {
            rows.push((field("Budget", "Standard".into(), th.text), settings));
        }
    }
    if let Some(sha) = &app.accepted_sha {
        rows.push((
            field("Commit", sha.chars().take(12).collect(), th.success),
            Tab::Changes,
        ));
    }
    if mission {
        rows.push(spacer());
        if app.mission_checks.is_empty() {
            rows.push((title("REQUIRED CHECKS"), settings));
            if app.ui.acceptance.is_empty() {
                rows.push((field("+", "Add in Settings".into(), th.muted), settings));
            }
            for check in app.ui.acceptance.iter().take(2) {
                rows.push((field("·", check.clone(), th.text), settings));
            }
            if app.ui.acceptance.len() > 2 {
                rows.push((
                    field(
                        "+",
                        format!("{} more", app.ui.acceptance.len() - 2),
                        th.muted,
                    ),
                    settings,
                ));
            }
        } else {
            rows.push((title("LATEST CHECKS"), task));
            for (pass, text) in app.mission_checks.iter().rev().take(2) {
                let cmd = text.split_once(" · ").map_or(text.as_str(), |(_, c)| c);
                rows.push((
                    field(
                        if *pass { "PASS" } else { "FAIL" },
                        cmd.into(),
                        if *pass { th.success } else { th.error },
                    ),
                    task,
                ));
            }
        }
    }
    if !app.tasks.is_empty() && mission {
        rows.push(spacer());
        rows.push((title("WORKERS"), task));
        for t in app.tasks.iter().take(4) {
            let (mark, color) = match t.status.as_str() {
                "ok" | "ok_after_escalation" | "restored" => ("✓", th.success),
                "queued" | "planned" => ("·", th.muted),
                "failed" => ("×", th.error),
                _ => ("›", ink),
            };
            rows.push((field(mark, format!("{} · {}", t.id, t.status), color), task));
        }
    }
    rows.push(spacer());
    rows.push((title("MODELS"), settings));
    let mut profile = |role: Role, name: &str| {
        let p = app
            .model_for_role(role)
            .map(str::to_owned)
            .or_else(|| app.role_profile(role))
            .unwrap_or_else(|| "Choose…".into());
        rows.push((field(name, p, th.text), settings));
    };
    if mission {
        profile(Role::Orchestrator, "Coordinator");
        profile(
            Role::Worker,
            &format!(
                "Workers ×{}",
                app.ui
                    .worker_count
                    .unwrap_or(1)
                    .clamp(1, crate::mission::MAX_WORKERS)
            ),
        );
        profile(Role::Auditor, "Auditor");
    } else {
        profile(Role::Solo, "Solo");
    }
    if !app.usage.is_empty() {
        rows.push(spacer());
        rows.push((title("USAGE"), Tab::Usage));
        let count = app.usage.values().map(|u| u.requests).sum::<u64>();
        // The Mission budget includes in-flight attempts. Usage counts
        // requests for which we have received a completion event.
        let requests = if app.mission_progress.is_some() {
            "Finished"
        } else {
            "Requests"
        };
        rows.push((field(requests, count.to_string(), th.text), Tab::Usage));
        if app.usage.len() == 1 {
            let totals = app.usage.values().next().unwrap();
            rows.push((
                field("Input", totals.input.display(count), th.text),
                Tab::Usage,
            ));
            rows.push((
                field("Output", totals.output.display(count), th.text),
                Tab::Usage,
            ));
        }
    }
    if !app.running && mission && app.tasks.is_empty() {
        rows.push(spacer());
        rows.push((title("START A MISSION"), Tab::Chat));
        rows.push((field("1", "Discuss with Enter".into(), th.text), Tab::Chat));
        rows.push((
            field("2", "Set limits in Settings".into(), th.text),
            settings,
        ));
        rows.push((field("3", "/run <objective>".into(), th.text), Tab::Chat));
    }
    let h = body.height as usize;
    if rows.len() > h && h > 0 {
        rows.truncate(h - 1);
        rows.push((field("…", "Ctrl+T for full views".into(), th.muted), task));
    }
    f.render_widget(
        Block::default()
            .borders(Borders::LEFT)
            .border_style(Style::default().fg(th.border))
            .style(th.panel()),
        a,
    );
    for (i, (line, tab)) in rows.into_iter().enumerate().take(h) {
        let r = Rect::new(body.x, body.y + i as u16, body.width, 1);
        if line.width() > 0 {
            hit(app, r, Hit::Tab(tab));
        }
        f.render_widget(Paragraph::new(line), r);
    }
}
