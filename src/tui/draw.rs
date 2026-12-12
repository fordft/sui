//! Rendering. Read-only over App — never mutates, never adds data to any
//! model request. Narrow terminals collapse the sidebar instead of
//! crushing the content.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::app::*;
use super::text::{ellipsize, Buf};
use crate::events::GateChoice;

fn dim(app: &App) -> Style {
    Style::default().fg(app.theme().muted)
}
fn acc(app: &App) -> Style {
    Style::default().fg(app.theme().accent)
}
pub(super) fn panel(app: &App) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(app.theme().border))
        .title_style(Style::default().fg(app.theme().text))
        .style(app.theme().panel())
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    app.viewport.set(area);
    app.hits.borrow_mut().clear();
    app.chat_geom.set(ChatGeom::default());
    let layout = super::layout::regions(area, app);
    let ms = super::slime::clock(app);
    let wall = super::slime::now_ms();
    f.render_widget(Block::default().style(app.theme().base()), area);
    // Configuration is a single page. No hero, transcript or mouse targets
    // from the previous page should be visible through a form.
    if let Some(
        m @ (Modal::Provider(_)
        | Modal::Picker(_)
        | Modal::Login(_)
        | Modal::Text { .. }
        | Modal::ConfirmLocalAccess),
    ) = &app.modal
    {
        draw_modal(f, app, m, area);
        clip_hits(app, area);
        return;
    }
    super::fx::backdrop(f.buffer_mut(), area, app.theme());
    super::chrome::header(f, app, layout.header, ms);
    match app.tab {
        Tab::Chat => {
            if let Some(r) = layout.completion {
                super::chrome::completion(f, app, r);
            }
            draw_chat(f, app, layout.content);
            if let Some(lane) = layout.lane {
                super::runner::draw(f, app, lane);
            }
        }
        Tab::Tasks => draw_tasks(f, app, layout.content),
        Tab::Changes => draw_changes(f, app, layout.content),
        Tab::Usage => draw_usage(f, app, layout.content),
        Tab::Settings => draw_settings(f, app, layout.content),
    }
    if let Some(side) = layout.sidebar {
        super::chrome::sidebar(f, app, side);
    }
    if app.tab == Tab::Chat {
        let r = layout.composer;
        let inner = panel(app).inner(r);
        let height = inner.height as usize;
        let top = layout
            .input
            .cursor_row
            .saturating_sub(height.saturating_sub(1));
        let lines: Vec<Line> = if app.input.is_empty() {
            let hint = if app.running {
                "Write a follow-up while Sui works…"
            } else if inner.width < 54 {
                if app.mode == Mode::Mission {
                    "Discuss a plan or /run a task…"
                } else {
                    "Ask Sui…   / for commands"
                }
            } else if app.mode == Mode::Mission {
                "Discuss a plan, or type /run with your objective…"
            } else {
                "Ask Sui to build, fix, or investigate…   / for commands"
            };
            vec![Line::from(Span::styled(
                ellipsize(hint, inner.width as usize),
                dim(app),
            ))]
        } else {
            layout
                .input
                .lines
                .iter()
                .skip(top)
                .take(height)
                .cloned()
                .map(Line::from)
                .collect()
        };
        let cheer = app
            .anim
            .done
            .filter(|&(t, ok)| ok && wall.saturating_sub(t) < 1400)
            .map(|(t, _)| (wall - t) as f32 / 1400.0);
        let mut composer = panel(app)
            .border_style(Style::default().fg(if app.nav {
                app.theme().border
            } else if app.running {
                super::slime::breathing(app.theme(), ms)
            } else if let Some(k) = cheer.filter(|_| app.anim.motion != super::fx::Motion::Off) {
                super::slime::lerp(app.theme().success, app.theme().accent, k)
            } else {
                app.theme().accent
            }))
            .title(Span::styled(
                if app.running {
                    " Draft · slime is working "
                } else if !app.suggestions().is_empty() {
                    " Find a command "
                } else if app.mode == Mode::Mission {
                    " Coordinator "
                } else {
                    " Message "
                },
                if app.mode == Mode::Mission {
                    Style::default().fg(app.theme().mission)
                } else {
                    acc(app)
                },
            ));
        if !app.running && r.width > 42 {
            composer = composer.title(
                Line::from(Span::styled(
                    if !app.suggestions().is_empty() {
                        " Enter open "
                    } else if app.mode == Mode::Mission {
                        " Enter chat "
                    } else {
                        " Enter send "
                    },
                    dim(app),
                ))
                .right_aligned(),
            );
        }
        if layout.input.lines.len() > height && height > 0 {
            composer = composer.title_bottom(
                Line::from(Span::styled(
                    format!(
                        " ↑ {top} · ↓ {} ",
                        layout.input.lines.len().saturating_sub(top + height)
                    ),
                    dim(app),
                ))
                .right_aligned(),
            );
        }
        f.render_widget(Paragraph::new(lines).block(composer), r);
        let moving = app.anim.motion != super::fx::Motion::Off;
        if app.running && moving && !app.nav {
            super::fx::flow_border(
                f.buffer_mut(),
                r,
                app.theme().border,
                app.theme().accent,
                ms,
            );
        }
        if app.running
            && moving
            && r.width > 4
            && r.height >= 2
            && layout.input.lines.len() <= height
        {
            f.render_widget(
                Paragraph::new(super::slime::ooze_bar(
                    app.theme(),
                    r.width as usize - 4,
                    ms,
                )),
                Rect::new(r.x + 2, r.bottom() - 1, r.width - 4, 1),
            );
        }
        app.hits.borrow_mut().push(HitZone {
            x: r.x,
            y: r.y,
            w: r.width,
            h: r.height,
            hit: Hit::Input,
        });
        super::chrome::metadata(f, app, layout.metadata);
        if app.modal.is_none() && !app.nav && inner.width > 0 && inner.height > 0 {
            f.set_cursor_position((
                inner.x + layout.input.cursor_col.min(inner.width as usize - 1) as u16,
                inner.y + layout.input.cursor_row.saturating_sub(top).min(height - 1) as u16,
            ));
        }
    }
    draw_footer(f, app, layout.footer);
    if app.tab == Tab::Chat
        && app.anim.motion == super::fx::Motion::Full
        && super::slime::pixel_ok(app.theme())
    {
        if let Some((t, true)) = app.anim.done {
            super::fx::burst(
                f.buffer_mut(),
                layout.content,
                wall.saturating_sub(t),
                app.theme(),
            );
        }
    }
    if let Some(m) = &app.modal {
        // Keep context visible, but give the active dialog visual priority.
        let k = app
            .anim
            .modal
            .filter(|_| app.anim.motion != super::fx::Motion::Off)
            .map_or(1.0, |t| {
                (wall.saturating_sub(t) as f32 / super::fx::FADE_MS as f32).min(1.0)
            });
        let (muted, back) = (app.theme().muted, app.theme().background);
        for cell in &mut f.buffer_mut().content {
            if cell.symbol() == "▀" {
                // pixel art: sink both halves into the backdrop instead of flattening
                cell.set_fg(super::fx::fade(cell.fg, back, 0.6 * k));
                cell.set_bg(super::fx::fade(cell.bg, back, 0.6 * k));
                continue;
            }
            let fg = if k >= 1.0 {
                muted
            } else {
                super::fx::fade(cell.fg, muted, k)
            };
            cell.set_fg(fg);
        }
        draw_modal(f, app, m, area);
    }
    clip_hits(app, area);
}

fn clip_hits(app: &App, area: Rect) {
    // No clipped or invisible control may remain clickable after a resize.
    for hit in app.hits.borrow_mut().iter_mut() {
        let r = Rect::new(hit.x, hit.y, hit.w, hit.h).intersection(area);
        hit.x = r.x;
        hit.y = r.y;
        hit.w = r.width;
        hit.h = r.height;
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let compact = area.width < 100;
    let hint = if !app.suggestions().is_empty() {
        " ↑↓ select · Tab fill · Enter open · Esc close"
    } else if app.nav && app.tab == Tab::Chat {
        if compact {
            " ↑↓ select · Enter expand · v details · Esc input"
        } else {
            " ↑↓ select · Enter expand · v details · Esc input · End live"
        }
    } else if app.tab == Tab::Settings {
        if app.running {
            " ↑↓ select · Enter edit · Ctrl+S stop · Esc chat"
        } else if area.width < 65 {
            " ←→ section · ↑↓ row · Enter · Esc"
        } else {
            " ←→ or Tab section   ↑↓ select   Enter change   Esc back to chat"
        }
    } else if app.running {
        " Ctrl+S stop · Ctrl+P commands"
    } else if app.tab == Tab::Chat {
        if app.mode == super::app::Mode::Mission {
            " /run <objective> · ^N newline · ^P commands"
        } else if compact {
            " ^N newline · ^P commands · F1 help"
        } else {
            " Ctrl+N newline · Ctrl+P commands · Ctrl+T views · F1 help"
        }
    } else {
        " Ctrl+T views · Ctrl+P commands · Esc chat"
    };
    let status = if app.scroll > 0 && app.tab == Tab::Chat {
        format!("↑ {} rows · End live", app.scroll)
    } else if !app.status.is_empty() {
        super::transcript::clean(&app.status).replace('\n', " ")
    } else if !app.outcome.is_empty() && !app.running {
        format!(
            "Run ended · {}",
            super::transcript::clean(&app.outcome).replace('\n', " ")
        )
    } else {
        String::new()
    };
    let width = area.width as usize;
    let status_width = if status.is_empty() {
        0
    } else {
        unicode_width::UnicodeWidthStr::width(status.as_str()).min(width / 2)
    };
    let hint_width = width.saturating_sub(status_width + usize::from(status_width > 0));
    f.render_widget(
        Paragraph::new(ellipsize(hint, hint_width)).style(dim(app)),
        Rect::new(area.x, area.y, hint_width as u16, area.height),
    );
    f.render_widget(
        Paragraph::new(ellipsize(&status, status_width))
            .style(if app.status.is_empty() {
                dim(app)
            } else {
                Style::default().fg(app.theme().warning)
            })
            .alignment(ratatui::layout::Alignment::Right),
        Rect::new(
            area.right().saturating_sub(status_width as u16),
            area.y,
            status_width as u16,
            area.height,
        ),
    );
}

/// Home hero tiers, largest first: (hero rows, wordmark rows, title line in
/// the text block, compact text). Heights already include the text block.
const HOME_TIERS: [(usize, usize, bool, bool); 7] = [
    (16, 7, false, false),
    (12, 6, false, false),
    (16, 0, true, false),
    (12, 0, true, false),
    (12, 0, false, true),
    (9, 0, false, true),
    (6, 0, false, true),
];

fn home_text(
    app: &App,
    mood: super::slime::Mood,
    title: bool,
    compact: bool,
    ms: u64,
) -> Vec<Line<'static>> {
    use super::slime::Mood;
    let th = app.theme();
    let tagline = match mood {
        Mood::Oops => "Oops, that one got squished.",
        Mood::Happy => "Blob-tastic! Anything else?",
        Mood::Sleep => "zzz… poke me to wake up",
        _ if app.mode == Mode::Mission => "Plan together · verify in worktrees",
        _ => "your squishy coding buddy",
    };
    // The last line is filled with clickable actions after layout.
    let chips = Line::default();
    let question = Line::from(Span::styled(
        if app.mode == Mode::Mission {
            "What should the team deliver?"
        } else {
            "What are we building?"
        },
        Style::default().fg(th.text).add_modifier(Modifier::BOLD),
    ));
    let brand = Style::default().add_modifier(Modifier::BOLD);
    if compact {
        return vec![
            Line::from(vec![
                Span::styled("S U I", brand.fg(th.accent)),
                Span::styled(format!(" · {tagline}"), Style::default().fg(th.muted)),
            ]),
            question,
            chips,
        ];
    }
    let mut out = Vec::new();
    if title {
        out.push(Line::from(super::fx::gradient(
            "S U I", th.accent, th.glow, ms,
        )));
    }
    out.push(Line::from(Span::styled(
        tagline,
        Style::default().fg(th.muted),
    )));
    out.extend([Line::from(""), question, Line::from(""), chips]);
    out
}

fn scene_for(app: &App, mood: super::slime::Mood, boot: Option<u64>) -> super::hero::Scene {
    let (wall, ms) = (super::slime::now_ms(), super::slime::clock(app));
    let live = app.anim.motion != super::fx::Motion::Off;
    super::hero::Scene {
        mood,
        ms,
        boot,
        tap: app
            .anim
            .since(app.anim.tap, wall)
            .filter(|&t| live && t < 600),
        poke: app
            .anim
            .since(app.anim.poke, wall)
            .filter(|&t| live && t < 1500),
        gaze: gaze(app, ms),
    }
}

/// A small slime bottom-right of `at` (pokeable). No-op without pixel support.
fn draw_pet(f: &mut Frame, app: &App, at: Rect, mood: super::slime::Mood) -> Option<Rect> {
    let th = app.theme();
    let bg = super::gfx::rgb(th.background).filter(|_| super::slime::pixel_ok(th))?;
    let cols = super::hero::cols_for(at.height as usize) as u16;
    if at.width < cols || at.height < 4 {
        return None;
    }
    let rect = Rect::new(at.right() - cols, at.y, cols, at.height);
    super::hero::render(at.height as usize, &scene_for(app, mood, None), bg).blit(
        f.buffer_mut(),
        rect,
        bg,
        false,
    );
    app.hits.borrow_mut().push(HitZone {
        x: rect.x,
        y: rect.y,
        w: rect.width,
        h: rect.height,
        hit: Hit::Mascot,
    });
    Some(rect)
}

/// Empty panels get a napping slime instead of a bare line of text.
fn nap(f: &mut Frame, app: &App, panel_area: Rect) {
    if panel_area.width >= 40 && panel_area.height >= 12 {
        let at = Rect::new(
            panel_area.x + 1,
            panel_area.bottom().saturating_sub(8),
            panel_area.width.saturating_sub(2),
            6,
        );
        draw_pet(f, app, at, super::slime::Mood::Sleep);
    }
}

fn gaze(app: &App, ms: u64) -> (f32, f32) {
    let t = ms as f32 / 1000.0;
    let typed = app.input.text().chars().count();
    // quarter steps: pupils hop between positions instead of crawling, so
    // idle eyes repaint a few times a second, not every frame
    let q = |v: f32| (v * 4.0).round() / 4.0;
    if typed > 0 {
        // read along the draft: pupils drift right as the line grows
        (q(((typed % 40) as f32 / 40.0) * 1.6 - 0.8), 0.75)
    } else {
        (
            q((t * 0.8).sin() * 0.55),
            q(0.25 + 0.35 * (t * 0.37 + 2.0).sin()),
        )
    }
}

fn draw_home(f: &mut Frame, app: &App, a: Rect) {
    use super::gfx::{rgb, smooth};
    let th = app.theme();
    let (wall, ms) = (super::slime::now_ms(), super::slime::clock(app));
    let mood = super::slime::mood(app);
    let live = app.anim.motion != super::fx::Motion::Off;
    let boot = app.anim.boot(wall);
    let fade = boot.map_or(1.0, |b| smooth(0.9, 1.6, b as f32 / 1000.0));
    let bg = rgb(th.background);
    let pixel = bg.filter(|_| super::slime::pixel_ok(th));

    let Some(bgc) = pixel else {
        // Terminal theme / NO_COLOR: the text mascot, no pixel art.
        let big = a.height >= 15 && a.width >= 30;
        let mut lines: Vec<Line> = Vec::new();
        if big {
            lines.push(super::slime::sparkles(th, 30, ms));
            lines.extend(super::slime::mascot(th, mood, ms));
            lines.push(Line::from(""));
        }
        lines.extend(home_text(app, mood, true, a.height < 10, ms));
        let r = centered(60, lines.len() as u16, a);
        if r.height as usize == lines.len() && app.suggestions().is_empty() {
            *lines.last_mut().unwrap() =
                super::chrome::home_actions(app, Rect::new(r.x, r.bottom() - 1, r.width, 1));
        }
        f.render_widget(
            Paragraph::new(lines).alignment(ratatui::layout::Alignment::Center),
            r,
        );
        return;
    };

    let plan = HOME_TIERS.iter().find(|&&(hero, word, title, compact)| {
        let text = if compact {
            3
        } else if title {
            6
        } else {
            5
        };
        let total = hero + if word > 0 { word + 1 } else { 0 } + 1 + text - 1;
        total <= a.height as usize
            && super::hero::cols_for(hero) <= a.width as usize
            && (word == 0 || super::hero::word_cols(word) <= a.width as usize)
    });
    let (hero_rows, word_rows, title, compact) = plan.copied().unwrap_or((0, 0, true, true));
    let mut text = home_text(app, mood, title, compact, ms);
    let total = hero_rows + if word_rows > 0 { word_rows + 1 } else { 0 } + text.len();
    let mut y = a.y + a.height.saturating_sub(total as u16) / 2;
    let centered_x = |cols: u16| a.x + (a.width - cols) / 2;
    let hero_rect = (hero_rows > 0).then(|| {
        let cols = super::hero::cols_for(hero_rows) as u16;
        let r = Rect::new(centered_x(cols), y, cols, hero_rows as u16);
        y += hero_rows as u16;
        r
    });
    let word_rect = (word_rows > 0).then(|| {
        let cols = super::hero::word_cols(word_rows) as u16;
        let r = Rect::new(centered_x(cols), y, cols, word_rows as u16);
        y += word_rows as u16 + 1;
        r
    });
    let h = (text.len() as u16).min(a.bottom().saturating_sub(y));
    let text_rect = Rect::new(a.x, y, a.width, h);

    if h as usize == text.len() && app.suggestions().is_empty() {
        *text.last_mut().unwrap() =
            super::chrome::home_actions(app, Rect::new(a.x, text_rect.bottom() - 1, a.width, 1));
    }
    if live && app.anim.motion == super::fx::Motion::Full {
        // ambient bubbles rise behind the slime but never behind words
        let mut bubbles = super::hero::bubbles(
            a.width as usize,
            a.height as usize,
            ms,
            [70.0, 140.0, 255.0],
        );
        let words = Rect::new(centered_x(a.width.min(64)), text_rect.y, a.width.min(64), h);
        let word_clear = word_rect.map(|r| Rect::new(r.x, r.y, r.width, r.height + 1));
        for r in [Some(words), word_clear].into_iter().flatten() {
            bubbles.clear(Rect::new(
                r.x.saturating_sub(a.x),
                r.y.saturating_sub(a.y),
                r.width,
                r.height,
            ));
        }
        bubbles.blit(f.buffer_mut(), a, bgc, false);
    }
    if let Some(rect) = hero_rect {
        let scene = scene_for(app, mood, boot);
        super::hero::render(hero_rows, &scene, bgc).blit(f.buffer_mut(), rect, bgc, false);
        app.hits.borrow_mut().push(HitZone {
            x: rect.x,
            y: rect.y,
            w: rect.width,
            h: rect.height,
            hit: Hit::Mascot,
        });
    }
    if let Some(rect) = word_rect {
        let reveal = boot.map_or(1.0, |b| smooth(0.75, 1.45, b as f32 / 1000.0));
        super::hero::wordmark(word_rows, reveal, ms, mood, bgc).blit(
            f.buffer_mut(),
            rect,
            bgc,
            false,
        );
    }
    f.render_widget(
        Paragraph::new(text).alignment(ratatui::layout::Alignment::Center),
        text_rect,
    );
    if fade < 1.0 && text_rect.height > 1 {
        let screen = f.area();
        // Keep shortcuts readable during the opening animation.
        super::fx::fade_in(
            f.buffer_mut(),
            Rect {
                height: 1,
                ..text_rect
            },
            screen,
            th,
            fade,
        );
    }
}

fn draw_chat(f: &mut Frame, app: &App, a: Rect) {
    let (inner_w, inner_h) = (a.width as usize, a.height as usize);
    app.view_w.set(inner_w);
    app.view_h.set(inner_h);
    if super::slime::empty_chat(app) {
        draw_home(f, app, a);
        return;
    }
    let rows = super::transcript::rows(app, inner_w);
    let total = rows.len();
    let top = rows
        .len()
        .saturating_sub(inner_h)
        .saturating_sub(app.scroll);
    app.chat_geom.set(ChatGeom {
        x: a.x,
        y: a.y,
        w: a.width,
        h: a.height,
        top,
    });
    for (vi, r) in rows.iter().skip(top).take(inner_h).enumerate() {
        app.hits.borrow_mut().push(HitZone {
            x: a.x,
            y: a.y + vi as u16,
            w: a.width,
            h: 1,
            hit: Hit::Activity(r.owner.0, r.owner.1),
        });
    }
    let mut view: Vec<Line> = rows
        .into_iter()
        .skip(top)
        .take(inner_h)
        .map(|r| r.line)
        .collect();
    if let Some((r0, c0, r1, c1)) = app.sel {
        for (vi, line) in view.iter_mut().enumerate() {
            let ri = top + vi;
            if ri >= r0 && ri <= r1 {
                *line = super::transcript::paint_sel(
                    std::mem::take(line),
                    if ri == r0 { c0 } else { 0 },
                    if ri == r1 { c1 } else { usize::MAX },
                    app.theme().selected(),
                );
            }
        }
    }
    // Line styles otherwise color only occupied glyphs. Paint the row surface
    // separately so fenced code forms a rectangle without padding copied text.
    for (row, line) in view.iter().enumerate() {
        if line.style.bg.is_some() {
            f.render_widget(
                Block::default().style(line.style),
                Rect::new(a.x, a.y + row as u16, a.width, 1),
            );
        }
    }
    f.render_widget(Paragraph::new(view), a);
    companion(f, app, a, total);
}

/// While the transcript is still short, a small slime keeps you company in the
/// empty space below it: thinking, asking, cheering or fretting. It only ever
/// uses rows the transcript does not occupy, and never hides text.
fn companion(f: &mut Frame, app: &App, a: Rect, used: usize) {
    use super::slime::Mood;
    let mood = super::slime::mood(app);
    let show = app.running || matches!(mood, Mood::Happy | Mood::Oops);
    if !show || app.scroll > 0 || a.width < 44 || (a.height as usize) < used + 7 {
        return;
    }
    let rows = if a.height as usize >= used + 10 { 8 } else { 6 };
    let at = Rect::new(a.x, a.bottom() - rows, a.width, rows);
    let Some(pet) = draw_pet(f, app, at, mood) else {
        return;
    };
    let (label, alive) = match mood {
        Mood::Ask => ("waiting for your OK", true),
        Mood::Happy => ("all done!", false),
        Mood::Oops => ("something went wrong", false),
        _ => (super::slime::working_phrase(super::slime::clock(app)), true),
    };
    let width = pet.x.saturating_sub(a.x + 2);
    if width < 8 {
        return;
    }
    let ms = super::slime::clock(app);
    let spans = if alive && app.anim.motion != super::fx::Motion::Off {
        super::fx::shimmer(label, app.theme().muted, app.theme().glow, ms)
    } else {
        vec![Span::styled(label, dim(app))]
    };
    f.render_widget(
        Paragraph::new(Line::from(spans)).alignment(ratatui::layout::Alignment::Right),
        Rect::new(a.x, pet.y + pet.height / 2 - 1, width, 1),
    );
}

// Secondary views keep a bounded projection, with explicit truncation and
// their own scroll state. Wrap before measuring so narrow screens can reach
// every visible column as well as every row.
const PANEL_ROW_CAP: usize = 2000;

fn panel_text(rows: &mut Vec<Line<'static>>, text: &str, width: usize, style: Style) {
    if rows.len() > PANEL_ROW_CAP {
        return;
    }
    let cleaned = super::transcript::clean(text);
    for source in cleaned.split('\n') {
        for line in super::transcript::wrap(source, width.max(1)) {
            if rows.len() == PANEL_ROW_CAP {
                rows.push(Line::from(ellipsize(
                    "… panel preview limited to 2000 rows",
                    width,
                )));
                return;
            }
            rows.push(Line::from(line).style(style));
        }
    }
}

fn draw_scrolled_panel(f: &mut Frame, app: &App, a: Rect, title: &str, rows: Vec<Line<'static>>) {
    let inner = panel(app).inner(a);
    let index = app.panel_scroll_index().expect("secondary panel");
    let max = rows.len().saturating_sub(inner.height as usize);
    let offset = app.panel_scroll[index].get().min(max);
    app.panel_scroll[index].set(offset);
    app.panel_max_scroll[index].set(max);
    let mut block = panel(app).title(format!(" {title} "));
    if max > 0 {
        block = block.title_bottom(
            Line::from(Span::styled(
                format!(
                    " ↑↓ PgUp/PgDn · {}–{}/{} ",
                    offset + 1,
                    (offset + inner.height as usize).min(rows.len()),
                    rows.len()
                ),
                dim(app),
            ))
            .right_aligned(),
        );
    }
    f.render_widget(
        Paragraph::new(rows.into_iter().skip(offset).collect::<Vec<_>>()).block(block),
        a,
    );
}

fn draw_tasks(f: &mut Frame, app: &App, a: Rect) {
    let width = a.width.saturating_sub(2) as usize;
    let mut rows = Vec::new();
    if let Some(m) = app.mission_progress {
        panel_text(
            &mut rows,
            &format!(
                "{} of {} tasks complete · {} of {} requests · {} repairs",
                m.completed, m.total, m.used, m.limit, m.repairs
            ),
            width,
            acc(app),
        );
    }
    if app.tasks.is_empty() {
        panel_text(
            &mut rows,
            "no plan yet — mission plans appear here",
            width,
            dim(app),
        );
    }
    for task in &app.tasks {
        panel_text(
            &mut rows,
            &format!("{} · {}", task.id, task.status),
            width,
            acc(app),
        );
        if !task.objective.is_empty() {
            panel_text(
                &mut rows,
                &format!("  {}", task.objective),
                width,
                Style::default(),
            );
        }
        let detail = if task.sha.is_empty() {
            format!("  {}", task.owned)
        } else {
            format!("  {} · {}", task.owned, task.sha)
        };
        panel_text(&mut rows, &detail, width, dim(app));
    }
    if !app.mission_checks.is_empty() {
        panel_text(&mut rows, "\nChecks", width, acc(app));
        if app.checks_omitted > 0 {
            panel_text(
                &mut rows,
                &format!("{} earlier checks in journal", app.checks_omitted),
                width,
                dim(app),
            );
        }
        for (pass, text) in &app.mission_checks {
            panel_text(
                &mut rows,
                text,
                width,
                Style::default().fg(if *pass {
                    app.theme().success
                } else {
                    app.theme().error
                }),
            );
        }
    }
    draw_scrolled_panel(f, app, a, "tasks", rows);
    if app.tasks.is_empty() && app.mission_checks.is_empty() && app.mission_progress.is_none() {
        nap(f, app, a);
    }
}

fn draw_changes(f: &mut Frame, app: &App, a: Rect) {
    let width = a.width.saturating_sub(2) as usize;
    let mut rows = Vec::new();
    if app.changes.is_empty() && app.diff_text.is_empty() {
        panel_text(&mut rows, "No changes recorded", width, dim(app));
    }
    if app.diff_text.is_empty() || app.candidate_base.is_none() || app.accepted_sha.is_none() {
        for change in &app.changes {
            panel_text(&mut rows, change, width, Style::default());
        }
    }
    if let Some(sha) = &app.accepted_sha {
        panel_text(
            &mut rows,
            &format!("Accepted commit · {sha}"),
            width,
            Style::default().fg(app.theme().success),
        );
    }
    if let Some(audit) = &app.audit {
        panel_text(&mut rows, audit, width, acc(app));
    }
    if !app.diff_text.is_empty() {
        panel_text(
            &mut rows,
            if app.candidate_base.is_some() && app.accepted_sha.is_some() {
                "\nAccepted Mission · base to verified commit"
            } else {
                "\nWorkspace · current changes"
            },
            width,
            acc(app),
        );
        for line in app.diff_text.lines() {
            let style = if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("@@")
                || line.starts_with("diff --git ")
            {
                acc(app).add_modifier(Modifier::BOLD)
            } else if line.starts_with('+') {
                Style::default().fg(app.theme().success)
            } else if line.starts_with('-') {
                Style::default().fg(app.theme().error)
            } else {
                Style::default()
            };
            panel_text(&mut rows, line, width, style);
        }
    }
    draw_scrolled_panel(f, app, a, "changes", rows);
    if app.changes.is_empty() && app.audit.is_none() && app.diff_text.is_empty() {
        nap(f, app, a);
    }
}

fn draw_usage(f: &mut Frame, app: &App, a: Rect) {
    let width = a.width.saturating_sub(2) as usize;
    let mut rows = Vec::new();
    if app.usage.is_empty() {
        panel_text(&mut rows, "no usage yet", width, dim(app));
    }
    for ((agent, model), usage) in &app.usage {
        panel_text(&mut rows, &format!("{agent} · {model}"), width, acc(app));
        let measures = [
            format!("requests {}", usage.requests),
            format!("in {}", usage.input.display(usage.requests)),
            format!("cached {}", usage.cache_read.display(usage.requests)),
            format!("wr {}", usage.cache_write.display(usage.requests)),
            format!("out {}", usage.output.display(usage.requests)),
        ];
        let mut line = String::new();
        for measure in measures {
            let next = if line.is_empty() {
                measure.clone()
            } else {
                format!("{line} · {measure}")
            };
            if !line.is_empty() && unicode_width::UnicodeWidthStr::width(next.as_str()) > width {
                panel_text(&mut rows, &line, width, Style::default());
                line = measure;
            } else {
                line = next;
            }
        }
        panel_text(&mut rows, &line, width, Style::default());
        panel_text(
            &mut rows,
            &format!("cache {}", usage.cache.display()),
            width,
            Style::default(),
        );
        if let Some(request) = &usage.last_request {
            panel_text(
                &mut rows,
                &format!("first in epoch {}", usage.first.display()),
                width,
                dim(app),
            );
            panel_text(
                &mut rows,
                &format!("subsequent {}", usage.subsequent.display()),
                width,
                dim(app),
            );
            let ttft = request
                .first_delta_ms
                .map(|ms| format!(" · first delta {ms}ms"))
                .unwrap_or_default();
            panel_text(
                &mut rows,
                &format!("{} · {}{ttft}", request.epoch_id, request.purpose),
                width,
                dim(app),
            );
            if !usage.changes.is_empty() {
                panel_text(
                    &mut rows,
                    &format!("changed: {}", usage.changes.join(", ")),
                    width,
                    acc(app),
                );
            }
        }
        panel_text(&mut rows, "", width, Style::default());
    }
    panel_text(
        &mut rows,
        "Cache is token-weighted. Local changes do not prove a provider miss cause; TTL/routing stay unknown. Costs: — when pricing unknown.",
        width,
        dim(app),
    );
    draw_scrolled_panel(f, app, a, "usage", rows);
    if app.usage.is_empty() {
        nap(f, app, a);
    }
}

fn draw_settings(f: &mut Frame, app: &App, area: Rect) {
    if area.width < 3 || area.height < 3 {
        return;
    }
    let rows = app.settings_rows();
    let sel = app.settings_selection(&rows);
    let page = rows[sel].page();
    let th = app.theme();
    let strong = acc(app).add_modifier(Modifier::BOLD);
    let ok = Style::default().fg(th.success);
    let warn = Style::default().fg(th.warning);
    let on = Style::default().fg(th.mission);
    let wide = area.width >= 74 && area.height >= 9;
    let nav = if wide { 26 } else { 0 };
    if wide {
        let left = Rect::new(area.x, area.y, nav - 1, area.height);
        let stride = if left.height >= 18 {
            3
        } else if left.height >= 13 {
            2
        } else {
            1
        };
        f.render_widget(panel(app).title(" Settings "), left);
        for (index, item) in SettingsPage::ALL.iter().enumerate() {
            let current = *item == page;
            let pos = Rect::new(
                left.x + 1,
                left.y + 2 + index as u16 * stride,
                left.width - 2,
                1,
            );
            let marker = if current { "›" } else { " " };
            let style = if current {
                th.selected()
            } else {
                th.panel().add_modifier(Modifier::BOLD)
            };
            f.render_widget(
                Paragraph::new(format!(" {marker} {}", item.title())).style(style),
                pos,
            );
            if stride == 3 {
                f.render_widget(
                    Paragraph::new(format!("   {}", item.summary())).style(dim(app)),
                    Rect {
                        y: pos.y + 1,
                        ..pos
                    },
                );
            }
            app.hits.borrow_mut().push(HitZone {
                x: pos.x,
                y: pos.y,
                w: pos.width,
                h: if stride == 3 { 2 } else { 1 },
                hit: Hit::Section(*item),
            });
        }
    }
    let a = Rect::new(area.x + nav, area.y, area.width - nav, area.height);
    let title = if wide {
        format!(" {} ", page.title())
    } else {
        format!(
            " ‹ {} ›  {}/{} ",
            page.title(),
            page as usize + 1,
            SettingsPage::ALL.len()
        )
    };
    let block = panel(app).title(Span::styled(title, strong));
    let inner = block.inner(a);
    let start = rows.iter().position(|r| r.page() == page).unwrap_or(sel);
    let end = start
        + rows[start..]
            .iter()
            .take_while(|r| r.page() == page)
            .count();
    let hint_height = if inner.height >= 11 {
        4
    } else if inner.height >= 6 {
        2
    } else {
        0
    };
    let top = u16::from(inner.height >= 11);
    let available = inner.height.saturating_sub(hint_height + top);
    let roomy = (end - start) * 2 <= available as usize + 1;
    let stride = if roomy { 2 } else { 1 };
    let visible = (available as usize).div_ceil(stride).max(1);
    let offset = start.max((sel + 1).saturating_sub(visible));
    let block = if start < offset || end > offset + visible {
        block.title_bottom(
            Line::from(format!(
                " {}–{} / {} ",
                offset - start + 1,
                (offset + visible).min(end) - start,
                end - start
            ))
            .right_aligned(),
        )
    } else {
        block
    };
    f.render_widget(block, a);
    let label_width = (inner.width as usize / 3).clamp(7, 18);
    for (i, row) in rows[..end].iter().enumerate().skip(offset).take(visible) {
        let pos = Rect::new(
            inner.x,
            inner.y + top + ((i - offset) * stride) as u16,
            inner.width,
            1,
        );
        if let SettingsRow::Header(_, name) = row {
            let rule = (inner.width as usize).saturating_sub(name.len() + 6);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("  {name}  "), strong),
                    Span::styled("─".repeat(rule), Style::default().fg(th.border)),
                ])),
                pos,
            );
            continue;
        }

        // (label, [value spans]) — label column is fixed so values align
        let label: String;
        let mut spans: Vec<Span> = vec![];
        match row {
            SettingsRow::AddProfile => {
                label = "+ add provider".into();
                spans.push(Span::styled(
                    "account sign-in, API key, or local models".to_string(),
                    dim(app),
                ));
            }
            SettingsRow::EditProfile(n) => {
                let p = &app.profiles[n];
                label = n.clone();
                if crate::config::Transport::from_kind(p.kind.as_deref())
                    .is_ok_and(|t| t.is_account())
                {
                    // OAuth session IS the credential — never render as a
                    // keyless API-key profile.
                    spans.push(Span::styled(
                        format!(
                            "{} · {}",
                            match p.kind.as_deref() {
                                Some("codex-oauth") => "ChatGPT OAuth",
                                Some("chatgpt") => "ChatGPT",
                                _ => "Copilot sign-in",
                            },
                            p.model.as_deref().unwrap_or("—")
                        ),
                        Style::default(),
                    ));
                    let provider = match p.kind.as_deref() {
                        Some("codex-oauth") => "codex",
                        Some("chatgpt") => "chatgpt",
                        _ => "copilot",
                    };
                    let session = app.signed_in.contains(provider);
                    spans.push(Span::styled(
                        if session {
                            "   session ✓".to_string()
                        } else {
                            "   choose Sign in".to_string()
                        },
                        if session { ok } else { warn },
                    ));
                } else {
                    let has_key = app.session_keys.contains_key(n)
                        || p.key_env
                            .as_deref()
                            .map(|e| std::env::var(e).is_ok())
                            .unwrap_or(false)
                        || p.api_key.is_some();
                    spans.push(Span::styled(
                        format!(
                            "{} · {}",
                            p.kind.as_deref().unwrap_or("OpenAI compatible"),
                            p.model.as_deref().unwrap_or("—")
                        ),
                        Style::default(),
                    ));
                    spans.push(Span::styled(
                        if p.kind.as_deref() == Some("ollama") {
                            "   local"
                        } else if has_key {
                            "   key ✓"
                        } else if p.key_env.is_some() {
                            "   key MISSING"
                        } else {
                            "   no API key"
                        },
                        if has_key || p.kind.as_deref() == Some("ollama") {
                            ok
                        } else if p.key_env.is_some() {
                            warn
                        } else {
                            dim(app)
                        },
                    ));
                }
            }
            SettingsRow::Role(r) => {
                label = r.name().to_lowercase();
                let resolved = app.role_profile(*r);
                let explicit = match r {
                    Role::Solo => &app.ui.solo_profile,
                    Role::Orchestrator => &app.ui.orchestrator_profile,
                    Role::Worker => &app.ui.worker_profile,
                    Role::Auditor => &app.ui.auditor_profile,
                };
                match resolved {
                    Some(p) => {
                        let missing = !app.profiles.contains_key(&p);
                        spans.push(Span::styled(p, Style::default()));
                        if let Some(model) = app.model_for_role(*r).filter(|_| !missing) {
                            spans.push(Span::styled(
                                format!(" · {}", super::transcript::clean(model)),
                                Style::default(),
                            ));
                        }
                        if missing {
                            spans.push(Span::styled("  (missing · choose a provider)", warn));
                        } else if explicit.is_none() {
                            spans.push(Span::styled(
                                if *r == Role::Auditor {
                                    "  (via orchestrator)"
                                } else {
                                    "  (auto)"
                                },
                                dim(app),
                            ));
                        }
                    }
                    None => spans.push(Span::styled("—".to_string(), dim(app))),
                }
            }
            SettingsRow::Mode => {
                label = "run mode".into();
                let mission = app.mode == crate::tui::app::Mode::Mission;
                spans.push(Span::styled(
                    if mission { "Mission" } else { "Solo" },
                    if mission { on } else { Style::default() },
                ));
            }
            SettingsRow::Persistence => {
                label = "mission budget".into();
                spans.push(Span::raw(
                    app.ui
                        .persistent_minutes
                        .map(|m| {
                            format!(
                                "Persistent · {}",
                                super::chrome::duration(m.saturating_mul(60))
                            )
                        })
                        .unwrap_or_else(|| "Standard".into()),
                ));
            }
            SettingsRow::Workers => {
                label = "parallel workers".into();
                spans.push(Span::raw(
                    app.ui
                        .worker_count
                        .unwrap_or(1)
                        .clamp(1, crate::mission::MAX_WORKERS)
                        .to_string(),
                ));
            }
            SettingsRow::Auto => {
                label = "Solo commands".into();
                let yolo = app.auto.load(std::sync::atomic::Ordering::Relaxed);
                spans.push(Span::styled(
                    if yolo {
                        "Allow all"
                    } else {
                        "Ask before changes"
                    },
                    if yolo { warn } else { Style::default() },
                ));
            }
            SettingsRow::RequestLimit => {
                label = "request limit".into();
                spans.push(Span::raw(
                    app.ui
                        .mission_requests
                        .unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS)
                        .to_string(),
                ));
            }
            SettingsRow::EditCheck(index) => {
                label = format!("check {}", index + 1);
                spans.push(Span::raw(
                    super::transcript::clean(&app.ui.acceptance[*index]).replace('\n', "↵"),
                ));
            }
            SettingsRow::Acceptance => {
                label = "add a check".into();
                spans.push(Span::styled("Required for all Missions", dim(app)));
            }
            SettingsRow::Export => {
                label = "export run".into();
                spans.push(Span::styled(
                    "→ exports/<run>/report.md".to_string(),
                    dim(app),
                ));
            }
            SettingsRow::Theme => {
                label = "theme".into();
                spans.push(Span::raw(super::theme::Theme::name(
                    app.ui.theme.as_deref(),
                )));
            }
            SettingsRow::Motion => {
                label = "motion".into();
                spans.push(Span::raw(app.anim.motion.name()));
            }
            SettingsRow::Reasoning => {
                label = "show reasoning".into();
                spans.push(Span::raw(app.reasoning.name()));
            }
            SettingsRow::Mouse => {
                label = "mouse".into();
                spans.push(Span::styled(
                    if app.mouse { "on" } else { "off" },
                    if app.mouse {
                        Style::default()
                    } else {
                        dim(app)
                    },
                ));
            }
            SettingsRow::Mcp => {
                label = "MCP servers".into();
                spans.push(Span::styled("View tools and permissions", dim(app)));
            }
            SettingsRow::WebAccess => {
                label = "web access".into();
                spans.push(Span::styled(
                    app.web_access.name(),
                    match app.web_access {
                        crate::web::WebAccess::Off => dim(app),
                        crate::web::WebAccess::Auto => on,
                        _ => Style::default(),
                    },
                ));
            }
            SettingsRow::WebKey => {
                label = "Exa API key".into();
                if app.web_key.is_some() {
                    spans.push(Span::styled("set".to_string(), ok));
                } else if let Some(e) = &app.web_key_env {
                    spans.push(Span::styled(format!("env {e}"), ok));
                } else {
                    spans.push(Span::styled("none".to_string(), dim(app)));
                }
            }
            SettingsRow::WebTest => {
                label = "test search".into();
                spans.push(Span::styled("run one query".to_string(), dim(app)));
            }
            SettingsRow::Workspace => {
                label = "directory".into();
                let folder = app
                    .ui
                    .workspace
                    .clone()
                    .unwrap_or_else(|| app.workspace.display().to_string());
                spans.push(Span::raw(ellipsize(
                    &folder,
                    (inner.width as usize).saturating_sub(label_width + 4),
                )));
            }
            SettingsRow::Header(..) => unreachable!(),
        }

        let label = ellipsize(
            &super::transcript::clean(&label).replace('\n', " "),
            label_width,
        );
        let pad = label_width.saturating_sub(unicode_width::UnicodeWidthStr::width(label.as_str()));
        let marker = if i == sel { "›" } else { " " };
        let mut line = vec![Span::styled(
            format!(" {marker} {label}{} ", " ".repeat(pad)),
            if i == sel { Style::default() } else { dim(app) },
        )];
        line.extend(spans);
        let style = if i == sel { th.selected() } else { th.panel() };
        f.render_widget(Paragraph::new(Line::from(line)).style(style), pos);
        app.hits.borrow_mut().push(HitZone {
            x: pos.x,
            y: pos.y,
            w: pos.width,
            h: 1,
            hit: Hit::Setting(i),
        });
    }
    if hint_height > 0 {
        let width = inner.width.saturating_sub(4);
        let y = inner.bottom() - hint_height;
        let hint = Rect::new(inner.x + 2, y, width, hint_height);
        let mut lines = vec![];
        if hint_height >= 4 {
            lines.push(Line::from(Span::styled(
                "─".repeat(width as usize),
                Style::default().fg(th.border),
            )));
            lines.push(Line::from(Span::styled(
                if matches!(rows[sel], SettingsRow::Auto) {
                    "This session"
                } else {
                    page.summary()
                },
                strong,
            )));
        }
        lines.push(Line::from(Span::styled(rows[sel].hint(), th.panel())));
        f.render_widget(
            Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: true }),
            hint,
        );
    }
}

// ── modals ────────────────────────────────────────────────────────────

fn centered(w: u16, h: u16, a: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(h.min(a.height)),
            Constraint::Fill(1),
        ])
        .split(a);
    let h2 = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(w.min(a.width)),
            Constraint::Fill(1),
        ])
        .split(v[1]);
    h2[1]
}

/// A single-line field keeps its caret visible without exposing secret text.
/// Character offsets remain aligned with Buf, while clipping uses graphemes.
fn field_window(buf: &Buf, width: usize, masked: bool) -> (String, u16) {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let width = width.max(1);
    let text: String = buf
        .text()
        .chars()
        .map(|c| {
            if masked {
                '•'
            } else if c == '\n' {
                '↵'
            } else if c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut char_offset = 0;
    let mut column = 0;
    let mut caret = 0;
    let graphemes: Vec<_> = text
        .graphemes(true)
        .map(|g| {
            if char_offset <= buf.cursor {
                caret = column;
            }
            let start = column;
            char_offset += g.chars().count();
            column += UnicodeWidthStr::width(g);
            (g, start, column)
        })
        .collect();
    if buf.cursor >= char_offset {
        caret = column;
    }
    let start = graphemes
        .iter()
        .map(|(_, start, _)| *start)
        .find(|start| caret.saturating_sub(*start) < width)
        .unwrap_or(caret);
    let shown = graphemes
        .iter()
        .filter(|(_, from, to)| *from >= start && *to <= start + width)
        .map(|(g, _, _)| *g)
        .collect();
    (shown, caret.saturating_sub(start).min(width - 1) as u16)
}

fn draw_provider(f: &mut Frame, app: &App, pf: &ProvForm, area: Rect) {
    let fields = pf.fields();
    // All three actions share a row. Record actual positions, including
    // spacing and scroll, so mouse and keyboard navigate the same fields.
    let values = fields.len() - 3;
    let spacious = usize::from(area.height) >= values * 2 + 10;
    let height = if spacious {
        values * 2 + 10
    } else {
        values + 7
    };
    let r = centered(78, height as u16, area);
    let title = if pf.transport() == crate::config::Transport::OpenaiResponses {
        "OpenAI Responses"
    } else {
        pf.ptype.name()
    };
    let block = panel(app)
        .title(Span::styled(
            format!(" {title} "),
            acc(app).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(if r.width >= 52 {
            " ↑↓ / Tab move · Enter select · Esc back "
        } else {
            " ↑↓ move · Enter · Esc "
        });
    let inner = block.inner(r);
    f.render_widget(Clear, r);
    let mut hits = app.hits.borrow_mut();
    hits.push(HitZone {
        x: r.x,
        y: r.y,
        w: r.width,
        h: r.height,
        hit: Hit::ModalBody,
    });
    let width = inner.width as usize;
    let label = 21.min(width.saturating_div(2));
    let value_width = width.saturating_sub(label + 1);
    let mut lines = Vec::new();
    let mut zones = Vec::new();
    let mut caret = None;
    if spacious {
        lines.push(Line::raw(""));
    }
    for (i, field) in fields.iter().copied().take(values).enumerate() {
        let active = pf.focus == i;
        let editable = match field {
            Field::Name => Some(&pf.name),
            Field::BaseUrl => Some(&pf.base_url),
            Field::Model => Some(&pf.model),
            Field::KeyEnv => Some(&pf.key_env),
            Field::ApiKey => Some(&pf.key),
            _ => None,
        };
        let text = if let Some(buf) = editable {
            if active {
                let (value, col) = field_window(buf, value_width, field == Field::ApiKey);
                caret = Some((col, lines.len()));
                value
            } else if field == Field::ApiKey && !buf.text().is_empty() {
                "•".repeat(buf.text().chars().count().min(value_width))
            } else if buf.text().is_empty() {
                match field {
                    Field::BaseUrl => "https://…/v1",
                    Field::ApiKey if pf.editing.is_some() => "Leave blank to keep your key",
                    Field::ApiKey => "Paste key here",
                    Field::Model => "Choose or type a model",
                    Field::KeyEnv => "MY_API_KEY",
                    _ => "Required",
                }
                .into()
            } else {
                super::transcript::clean(&buf.text()).replace('\n', "↵")
            }
        } else {
            match field {
                Field::Auth => format!("‹ {} ›", pf.auth.name()),
                Field::CredSrc => "Environment variable".into(),
                Field::Store => format!("‹ {} ›", pf.store.name()),
                Field::SignIn => "Sign in with browser  ↗".into(),
                _ => String::new(),
            }
        };
        let heading = ellipsize(
            &format!(" {} {}", if active { "›" } else { " " }, field.label()),
            label.saturating_sub(1),
        );
        let mut line = Line::from(vec![
            Span::styled(
                format!("{heading:<label$}"),
                if active { acc(app) } else { dim(app) },
            ),
            Span::styled(
                ellipsize(&text, value_width),
                if active {
                    Style::default().add_modifier(Modifier::BOLD)
                } else if editable.is_some_and(|b| b.text().is_empty()) {
                    dim(app)
                } else {
                    Style::default()
                },
            ),
        ]);
        if active {
            line = line.style(app.theme().panel().bg(app.theme().selection));
        }
        zones.push((field, 0, lines.len(), width));
        lines.push(line);
        if spacious {
            lines.push(Line::raw(""));
        }
    }
    let endpoint = super::transcript::clean(&pf.endpoint).replace('\n', " ");
    lines.push(Line::styled(
        ellipsize(&format!("   → {endpoint}"), width),
        dim(app),
    ));
    if spacious {
        lines.push(Line::raw(""));
    }
    let mut buttons = Vec::new();
    let mut start = 0;
    for (index, field) in fields.iter().copied().enumerate().skip(values) {
        let text = match field {
            Field::Test if width >= 54 => "  [ Test connection ]  ",
            Field::Test => " [ Test conn. ] ",
            Field::Save => " [ Save ] ",
            _ => " [ Cancel ] ",
        };
        buttons.push(Span::styled(
            text,
            if pf.focus == index {
                app.theme().selected()
            } else if field == Field::Save {
                acc(app).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            },
        ));
        zones.push((field, start, lines.len(), text.len()));
        start += text.len();
    }
    lines.push(Line::from(buttons));
    if spacious {
        lines.push(Line::raw(""));
    }
    if !pf.status.is_empty() {
        let msg = super::transcript::clean(&pf.status).replace('\n', " ");
        lines.push(Line::styled(
            ellipsize(&format!("  {msg}"), width),
            Style::default().fg(app.theme().warning),
        ));
    }
    let hint = if pf.cur_field() == Field::ApiKey && pf.editing.is_some() {
        "Leave blank to keep the saved key for this connection."
    } else {
        pf.cur_field().hint()
    };
    lines.push(Line::styled(
        ellipsize(&format!("  {hint}"), width),
        dim(app),
    ));
    let focus = zones.get(pf.focus).map_or(0, |z| z.2);
    let offset = lines.len().saturating_sub(inner.height as usize).min(focus);
    for (field, start, y, len) in zones {
        if (offset..offset + inner.height as usize).contains(&y) && start < width {
            hits.push(HitZone {
                x: inner.x + start as u16,
                y: inner.y + (y - offset) as u16,
                w: len.min(width - start) as u16,
                h: 1,
                hit: Hit::ProviderField(field),
            });
        }
    }
    f.render_widget(
        Paragraph::new(lines)
            .scroll((offset as u16, 0))
            .block(block),
        r,
    );
    if let Some((col, row)) = caret {
        if value_width > 0 && (offset..offset + inner.height as usize).contains(&row) {
            f.set_cursor_position((
                inner.x + label as u16 + col,
                inner.y + (row - offset) as u16,
            ));
        }
    }
}

fn draw_modal(f: &mut Frame, app: &App, m: &Modal, area: Rect) {
    match m {
        Modal::Commands { filter, sel } => {
            let matches = super::commands::Command::matching(&filter.text());
            let r = centered(68, (matches.len().max(1) as u16 + 4).min(19), area);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            let inner = panel(app).inner(r);
            let visible = inner.height.saturating_sub(2) as usize;
            let offset = sel.saturating_sub(visible.saturating_sub(1));
            let query = filter.view(inner.width.saturating_sub(2).max(1) as usize);
            let mut lines = vec![
                Line::from(Span::styled(
                    if filter.is_empty() {
                        "⌕ Search commands…".into()
                    } else {
                        format!(
                            "> {}",
                            query
                                .lines
                                .get(query.cursor_row)
                                .cloned()
                                .unwrap_or_default()
                        )
                    },
                    dim(app),
                )),
                Line::from(""),
            ];
            if matches.is_empty() {
                lines.push(Line::from(Span::styled("No matching commands", dim(app))));
            }
            for (i, command) in matches.iter().enumerate().skip(offset).take(visible) {
                let reason = command.unavailable(app);
                let row_width = inner.width as usize;
                let suffix = reason.unwrap_or(command.shortcut());
                let suffix_width = unicode_width::UnicodeWidthStr::width(suffix).min(row_width / 2);
                let label_width = row_width.saturating_sub(suffix_width + 2);
                let label = ellipsize(
                    &format!("{} {}", if i == *sel { "›" } else { " " }, command.label()),
                    label_width,
                );
                let padding = row_width.saturating_sub(
                    unicode_width::UnicodeWidthStr::width(label.as_str()) + suffix_width,
                );
                let selected = i == *sel;
                let row_style = if selected {
                    app.theme().selected()
                } else if reason.is_some() {
                    dim(app)
                } else {
                    Style::default()
                };
                lines.push(
                    Line::from(vec![
                        Span::raw(label),
                        Span::raw(" ".repeat(padding)),
                        Span::styled(
                            ellipsize(suffix, suffix_width),
                            if selected { row_style } else { dim(app) },
                        ),
                    ])
                    .style(row_style),
                );
                app.hits.borrow_mut().push(HitZone {
                    x: inner.x,
                    y: inner.y + 2 + (i - offset) as u16,
                    w: inner.width,
                    h: 1,
                    hit: Hit::Command(*command),
                });
            }
            f.render_widget(
                Paragraph::new(lines).block(
                    panel(app)
                        .title(if app.pending_perms.is_empty() {
                            " Commands "
                        } else {
                            " Commands · permission waiting · Esc to review "
                        })
                        .title_bottom(" ↑↓ choose · Enter open · Esc back "),
                ),
                r,
            );
            if inner.width > 2 && inner.height > 0 {
                f.set_cursor_position((
                    inner.x + 2 + query.cursor_col.min(inner.width as usize - 3) as u16,
                    inner.y,
                ));
            }
        }
        Modal::Permission {
            id, agent, summary, ..
        } => {
            let preview_width = area.width.min(76).saturating_sub(2).max(1) as usize;
            let cleaned = super::transcript::clean(summary);
            let preview_rows = cleaned
                .lines()
                .flat_map(|line| super::transcript::wrap(line, preview_width))
                .take(8)
                .count()
                .max(1) as u16;
            let button_rows = if preview_width < 44 { 3 } else { 1 };
            let r = centered(76, preview_rows + button_rows + 3, area);
            let more = app.pending_perms.len();
            let title = format!(
                " Permission · {agent}{} ",
                if more > 0 {
                    format!(" · +{more} pending")
                } else {
                    String::new()
                }
            );
            let inner = panel(app).inner(r);
            let stacked = inner.width < 44;
            let buttons_h = if stacked { 3 } else { 1 };
            let body_h = inner.height.saturating_sub(buttons_h + 1);
            let body = Rect::new(inner.x, inner.y, inner.width, body_h);
            let mut lines: Vec<Line> = cleaned
                .lines()
                .flat_map(|l| super::transcript::wrap(l, inner.width.max(1) as usize))
                .take(201)
                .map(Line::from)
                .collect();
            if lines.len() > 200 {
                lines.truncate(200);
                lines.push(Line::from("… preview limited; full command in run export"));
            }
            let max = lines.len().saturating_sub(body_h as usize);
            let scroll = app.dialog_scroll.get().min(max);
            app.dialog_scroll.set(scroll);
            app.dialog_max_scroll.set(max);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            f.render_widget(
                panel(app)
                    .title(title)
                    .title_bottom(" ↑↓ scroll · Ctrl+S stop · Ctrl+Q quit "),
                r,
            );
            f.render_widget(
                Paragraph::new(lines.into_iter().skip(scroll).collect::<Vec<_>>()),
                body,
            );
            if max > 0 && inner.height > buttons_h {
                f.render_widget(
                    Paragraph::new(format!("↑↓ review · {}/{}", scroll + 1, max + 1))
                        .style(dim(app)),
                    Rect::new(inner.x, inner.y + body_h, inner.width, 1),
                );
            }
            let mut bx = inner.x;
            for (i, (label, choice)) in [
                ("[y/Y] once", GateChoice::Once),
                ("[a/A] session", GateChoice::Session),
                ("[n/N/Esc] deny", GateChoice::Deny),
            ]
            .into_iter()
            .enumerate()
            {
                let by = inner.y + body_h + 1 + if stacked { i as u16 } else { 0 };
                let button = Rect::new(bx, by, label.len() as u16, 1).intersection(inner);
                if button.width == label.len() as u16 && button.height == 1 {
                    f.render_widget(Paragraph::new(label).style(acc(app)), button);
                    app.hits.borrow_mut().push(HitZone {
                        x: button.x,
                        y: button.y,
                        w: button.width,
                        h: 1,
                        hit: Hit::Perm(choice, *id),
                    });
                }
                if !stacked {
                    bx += label.len() as u16 + 3;
                }
            }
        }
        Modal::Help => {
            let r = centered(74, 16, area);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            let text = "Ctrl+P  Commands and views
Ctrl+T  Cycle views · Esc returns to Chat
Ctrl+O  Solo / Mission · Ctrl+B sidebar
Ctrl+R  Reasoning display
Enter   Chat · /run <objective> executes a Mission · Ctrl+N newline
Ctrl+S  Stop task · Ctrl+Q quit
PgUp/PgDn scroll · End returns to live
↑ recalls a task when the composer is empty

Activity
Tab focuses transcript · ↑↓ selects
Enter/Space expands · v opens details
Esc/Tab returns to the composer

Mouse
Wheel scrolls · click expands · drag copies
Shift+drag uses native terminal selection
Settings → mouse turns capture on/off

Commands
Type / to search · Tab fills · Esc hides
/mission /run <objective> /missions /solo
/resume /mcp /export /settings /help
/tasks /changes /usage
Settings → theme: slime, dark or terminal
Click the slime · Settings → motion

Approvals remain per action. Auto-approve
never enables web access.";
            let inner = panel(app).inner(r);
            let lines = super::transcript::wrap(text, inner.width.max(1) as usize);
            let max = lines.len().saturating_sub(inner.height as usize);
            let scroll = app.dialog_scroll.get().min(max);
            app.dialog_scroll.set(scroll);
            app.dialog_max_scroll.set(max);
            f.render_widget(
                Paragraph::new(
                    lines
                        .into_iter()
                        .skip(scroll)
                        .map(Line::from)
                        .collect::<Vec<_>>(),
                )
                .block(
                    panel(app)
                        .title(" Help ")
                        .title_bottom(" ↑↓ scroll · Esc close "),
                ),
                r,
            );
        }
        Modal::Provider(pf) => draw_provider(f, app, pf, area),
        Modal::Login(dialog) => {
            let r = centered(92, 18, area);
            f.render_widget(Clear, r);
            let mut lines = vec![
                Line::from(format!("Sign in to {}", dialog.provider.id())),
                Line::from(dialog.status.clone()),
                Line::from(""),
            ];
            if let Some(prompt) = &dialog.prompt {
                if let Some(code) = &prompt.user_code {
                    lines.push(Line::from(format!("Enter code in browser: {code}")));
                }
                lines.push(Line::from("Ctrl+U copies the browser URL · Esc cancels"));
                if prompt.input_required {
                    lines.push(Line::from(format!(
                        "Authorization input: {}",
                        "•".repeat(dialog.input.text().chars().count().min(60))
                    )));
                }
                lines.push(Line::from(""));
                lines.push(Line::from(prompt.url.clone()));
            }
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .block(panel(app)),
                r,
            );
        }
        Modal::Picker(p) => {
            let setup = p.target == PickTarget::NewProvider;
            let roomy = setup && area.height >= 17 && area.width >= 55;
            let r = centered(
                if setup { 66 } else { 86 },
                if roomy {
                    14
                } else if setup {
                    10
                } else {
                    16
                },
                area,
            );
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            let inner = panel(app).inner(r);
            let width = inner.width as usize;
            let prompt = if setup { " Search  " } else { " Filter  " };
            let (value, caret) = field_window(&p.filter, width.saturating_sub(prompt.len()), false);
            let mut lines = vec![];
            if roomy {
                lines.push(Line::from(Span::styled(
                    " Choose a provider to start coding",
                    app.theme().panel().add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::default());
            }
            let search_y = inner.y + lines.len() as u16;
            lines.push(Line::from(vec![
                Span::styled(prompt, acc(app)),
                Span::raw(value),
            ]));
            if roomy {
                lines.push(Line::default());
            }
            if p.loading {
                lines.push(Line::from(Span::styled(" Loading…", dim(app))));
            }
            let list = p.filtered();
            let visible = (inner.height as usize).saturating_sub(lines.len());
            let offset = p.sel.saturating_sub(visible.saturating_sub(1));
            if list.is_empty() && !p.loading {
                lines.push(Line::from(Span::styled(
                    if matches!(
                        p.target,
                        PickTarget::ModelForRole(..) | PickTarget::ProvModel
                    ) {
                        " Enter a model ID manually"
                    } else {
                        " No matching entries"
                    },
                    dim(app),
                )));
            }
            for (i, it) in list.iter().enumerate().skip(offset).take(visible) {
                let selected = i == p.sel;
                let mut line = if setup && width >= 53 {
                    let hint = match ProvType::ALL.iter().find(|t| t.name() == it.value) {
                        Some(ProvType::Codex | ProvType::Copilot) => "Sign in with your account",
                        Some(ProvType::Ollama) => "Use an installed model",
                        Some(ProvType::Custom) => "Enter your endpoint",
                        _ => "Use an API key",
                    };
                    Line::from(vec![
                        Span::raw(format!(
                            " {} {:<26}",
                            if selected { "›" } else { " " },
                            it.label
                        )),
                        Span::styled(
                            ellipsize(hint, width.saturating_sub(29)),
                            if selected {
                                Style::default().fg(app.theme().glow)
                            } else {
                                dim(app)
                            },
                        ),
                    ])
                } else {
                    Line::from(format!(
                        " {} {}",
                        if selected { "›" } else { " " },
                        ellipsize(
                            &super::transcript::clean(&it.label).replace('\n', " "),
                            width.saturating_sub(3)
                        )
                    ))
                };
                let hit = match p.target {
                    PickTarget::NewProvider => ProvType::ALL
                        .iter()
                        .find(|t| t.name() == it.value)
                        .copied()
                        .map(Hit::Provider),
                    PickTarget::Role(_) | PickTarget::ModelForRole(..) | PickTarget::ProvModel => {
                        Some(Hit::PickerItem(i))
                    }
                    _ => None,
                };
                if let Some(hit) = hit {
                    app.hits.borrow_mut().push(HitZone {
                        x: inner.x,
                        y: inner.y + lines.len() as u16,
                        w: inner.width,
                        h: 1,
                        hit,
                    });
                }
                if selected {
                    line = line.style(
                        app.theme()
                            .panel()
                            .bg(app.theme().selection)
                            .add_modifier(Modifier::BOLD),
                    );
                }
                lines.push(line);
            }
            let title = if setup {
                if app.profiles.is_empty() {
                    " Welcome to Sui ".to_string()
                } else {
                    " Add a provider ".to_string()
                }
            } else {
                format!(" {} ", ellipsize(&p.title, width.saturating_sub(2)))
            };
            let block = panel(app)
                .title(Span::styled(title, acc(app).add_modifier(Modifier::BOLD)))
                .title_bottom(if r.width >= 42 {
                    " ↑↓ select · Enter open · Esc back "
                } else {
                    " Enter · Esc "
                });
            f.render_widget(Paragraph::new(lines).block(block), r);
            let x = inner
                .x
                .saturating_add(prompt.len() as u16)
                .saturating_add(caret);
            if x < inner.right() && search_y < inner.bottom() {
                f.set_cursor_position((x, search_y));
            }
        }
        Modal::ConfirmMission { id } => {
            let r = centered(74, 11, area);
            f.render_widget(Clear, r);
            let minutes = app.ui.persistent_minutes.unwrap_or(60);
            let cap = app
                .ui
                .mission_requests
                .unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(Span::styled("[y] resume · [n/Esc] cancel", acc(app))),
                    Line::from(format!("New budget · {minutes} minutes · {cap} attempts")),
                    Line::from("Current roles will recheck committed work and run the saved"),
                    Line::from("commands. The original objective and checks stay fixed."),
                    Line::from("Your draft stays here. Change limits in Settings."),
                    Line::from(id.clone()),
                ])
                .wrap(ratatui::widgets::Wrap { trim: false })
                .block(panel(app).title("Resume Mission?")),
                r,
            );
        }
        Modal::ConfirmLocalAccess => {
            let area = centered(63, 9, area);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(""),
                    Line::from(" Solo can run any command or script, including ones that"),
                    Line::from(" delete files. This lasts until you turn it off or quit."),
                    Line::from(" Web, browser and MCP access stay separate."),
                    Line::from(""),
                    Line::from(Span::styled(
                        " [y] Allow local commands    [n/Esc] Keep asking",
                        acc(app),
                    )),
                ])
                .wrap(ratatui::widgets::Wrap { trim: true })
                .block(panel(app).title(" Allow all local commands? ")),
                area,
            );
        }
        Modal::ConfirmTest { name } => {
            let r = centered(56, 6, area);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(format!("probe '{name}' sends one small live request.")),
                    Line::from(Span::styled("[y] proceed   [n] cancel", acc(app))),
                ])
                .block(panel(app).title("test connection")),
                r,
            );
        }
        Modal::View {
            title,
            text,
            scroll,
        } => {
            // full-details viewer: captured text, sanitized + wrapped.
            let r = centered(90, area.height.saturating_sub(4).min(34), area);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ViewScroll,
            });
            let inner_w = r.width.saturating_sub(2).max(1) as usize;
            let lines: Vec<Line> = text
                .split('\n')
                .flat_map(|l| super::transcript::wrap(&super::transcript::clean(l), inner_w))
                .map(|s| Line::from(s.to_string()))
                .collect();
            let inner_h = r.height.saturating_sub(2) as usize;
            let max_scroll = lines.len().saturating_sub(inner_h);
            let s = (*scroll).min(max_scroll);
            let more = if lines.len() > inner_h + s {
                format!(" ▼ +{}", lines.len() - inner_h - s)
            } else {
                String::new()
            };
            f.render_widget(
                Paragraph::new(lines.into_iter().skip(s).take(inner_h).collect::<Vec<_>>()).block(
                    panel(app).title(format!("{title} — ↑↓ PgUp/PgDn scroll{more} · Esc close")),
                ),
                r,
            );
        }
        Modal::Text {
            title, buf, target, ..
        } => {
            let r = centered(60, 5, area);
            f.render_widget(Clear, r);
            app.hits.borrow_mut().push(HitZone {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
                hit: Hit::ModalBody,
            });
            let inner = panel(app).inner(r);
            let (shown, cursor) =
                field_window(buf, inner.width as usize, *target == TextTarget::WebKey);
            f.render_widget(
                Paragraph::new(shown).block(
                    panel(app)
                        .title(title.clone())
                        .title_bottom(" Enter save · Esc cancel "),
                ),
                r,
            );
            if inner.width > 0 && inner.height > 0 {
                f.set_cursor_position((inner.x + cursor, inner.y));
            }
        }
    }
    let _ = app;
}
