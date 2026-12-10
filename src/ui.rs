//! All rendering. `draw` is called every frame with the current `App`. The root
//! holds the palette the app draws with, the frame of the screen, and the
//! dispatch that puts an overlay over it; each view is in the submodule named
//! after it.

mod chrome;
mod detail;
mod logs;
mod overlays;
mod prs;
mod repos;
mod runners;
mod runs;
#[cfg(test)]
mod screenshot;
mod support;
#[cfg(test)]
mod tests;
mod timing;

pub use support::fmt_age;

// The submodules that say `use super::*` borrow the drawing types below, so
// pruning one here fails in a file that never mentions it.

use crate::app::{App, Divider, Focus, Mode, Placement};
use chrono::{DateTime, Utc};
use chrome::{draw_footer, draw_header, draw_tabs};
use detail::{draw_detail, draw_steps_pane};
use logs::draw_logs_pane;
use overlays::*;
use prs::{draw_open_pr, draw_prs_pane};
use repos::draw_repos;
use runs::draw_table;
use runners::draw_runners_pane;
use support::*;
use timing::draw_timing_pane;
use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, Paragraph, Wrap};
use ratatui::Frame;
use std::sync::{OnceLock, RwLock};

/// Palette tints that must differ between light and dark backgrounds. Status
/// colors (red/green/yellow/cyan) are left to the terminal's own palette so
/// they already adapt; only these custom tints need a per-mode value. The
/// exception is `soft_red`, which says something the terminal's one red
/// can't: this is a guess at an error, not a run that really failed.
#[derive(Clone, Copy)]
pub struct Theme {
    accent: Color,
    dim: Color,
    fg_sel: Color,           // selected text, including metadata and status glyphs
    bg_sel: Color,           // selection background (focused pane)
    bg_sel_dim: Color,       // selection background (unfocused pane)
    reverse_selection: bool, // use terminal defaults in reverse when RGB is unknown
    pale: Color,             // unfocused selected text
    popup_bg: Color,         // popup window fill
    soft_red: Color,         // a guessed error, quieter than a real failure's red
    text: Color,             // the strongest foreground: what stands out from the accent
    faded: Color,            // a row whose data is being read
    on_accent: Color,        // text drawn on the accent color
    red: Color,              // failures
    magenta: Color,          // tags and commands in logs
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            accent: Color::Rgb(137, 180, 250),
            dim: Color::Rgb(127, 132, 156),
            fg_sel: Color::Rgb(205, 214, 244),
            bg_sel: Color::Rgb(49, 50, 68),
            bg_sel_dim: Color::Rgb(40, 41, 56),
            reverse_selection: false,
            pale: Color::Rgb(166, 173, 200),
            popup_bg: Color::Rgb(30, 31, 48),
            soft_red: Color::Rgb(235, 160, 172),
            text: Color::Rgb(205, 214, 244),
            faded: Color::Rgb(88, 91, 112),
            on_accent: Color::Black,
            red: Color::LightRed,
            magenta: Color::LightMagenta,
        }
    }
    pub fn light() -> Self {
        Self {
            accent: Color::Rgb(30, 102, 245),
            dim: Color::Rgb(108, 111, 133),
            fg_sel: Color::Rgb(76, 79, 105),
            bg_sel: Color::Rgb(188, 200, 240),
            bg_sel_dim: Color::Rgb(220, 224, 232),
            reverse_selection: false,
            pale: Color::Rgb(76, 79, 105),
            popup_bg: Color::Rgb(230, 233, 239),
            soft_red: Color::Rgb(179, 80, 92),
            text: Color::Rgb(76, 79, 105),
            faded: Color::Rgb(172, 176, 190),
            on_accent: Color::Black,
            red: Color::Red,
            magenta: Color::Magenta,
        }
    }

    /// Colors that match the terminal's scheme, from the foreground and
    /// background it reports. Accent and text are named ANSI colors, which the
    /// terminal draws in its own scheme; the shades ANSI has no color for are
    /// blends of its background and foreground.
    pub fn from_terminal(fg: (u8, u8, u8), bg: (u8, u8, u8)) -> Self {
        let blend = |t: f32| blend_rgb(bg, fg, t);
        let rgb = |(r, g, b): (u8, u8, u8)| Color::Rgb(r, g, b);
        // At least blend `t`, and further toward the foreground until it reads
        // at `target` against `on`; the foreground itself if nothing does.
        let shade = |t: f32, target: f32, on: (u8, u8, u8)| {
            let mut t = t;
            while t < 1.0 && contrast(blend(t), on) < target {
                t = (t + 0.01).min(1.0);
            }
            rgb(blend(t))
        };
        let (r, g, b) = (bg.0 as u32, bg.1 as u32, bg.2 as u32);
        let dark = (r * 299 + g * 587 + b * 114) / 1000 < 128;
        Self {
            // Many dark schemes make the normal blue, red and magenta too dark
            // to read on their background; the bright ones are made for it.
            accent: if dark { Color::LightBlue } else { Color::Blue },
            dim: shade(0.5, 4.5, bg),
            // Selection replaces every foreground: ANSI status colors and dim
            // metadata aren't necessarily readable on a different background.
            fg_sel: readable_on(fg, blend(0.14)),
            bg_sel: rgb(blend(0.14)),
            bg_sel_dim: rgb(blend(0.07)),
            reverse_selection: false,
            pale: readable_on(blend(0.75), blend(0.07)),
            popup_bg: rgb(blend(0.05)),
            soft_red: if dark { Color::LightRed } else { Color::Red },
            text: Color::Reset,
            faded: shade(0.3, 3.0, bg),
            on_accent: rgb(bg),
            red: if dark { Color::LightRed } else { Color::Red },
            magenta: if dark { Color::LightMagenta } else { Color::Magenta },
        }
    }

    /// Named ANSI colors only, for a terminal that won't report its colors. It
    /// draws them in its own scheme, so they match it without being asked.
    pub fn ansi() -> Self {
        Self {
            accent: Color::Blue,
            dim: Color::DarkGray,
            // Without RGB values, no named ANSI background is safe. Reversing
            // the default pair follows the terminal's theme without guessing.
            fg_sel: Color::Reset,
            bg_sel: Color::Reset,
            bg_sel_dim: Color::Reset,
            reverse_selection: true,
            pale: Color::Reset,
            popup_bg: Color::Reset,
            soft_red: Color::Red,
            text: Color::Reset,
            faded: Color::DarkGray,
            on_accent: Color::Black,
            red: Color::Red,
            magenta: Color::Magenta,
        }
    }

    fn selection_style(self, focused: bool) -> Style {
        let mut style = Style::default()
            .fg(if focused { self.fg_sel } else { self.pale })
            .bg(if focused { self.bg_sel } else { self.bg_sel_dim })
            .remove_modifier(Modifier::DIM | Modifier::REVERSED);
        if self.reverse_selection {
            style = style.add_modifier(Modifier::REVERSED);
        }
        if focused {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    }
}

fn blend_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let channel = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

/// Keep the terminal's foreground where possible; strengthen it only as far
/// as needed to read on the selection. Even a low-contrast terminal scheme
/// gets at least 4.5:1 here, since black or white can always meet that target.
fn readable_on(fg: (u8, u8, u8), bg: (u8, u8, u8)) -> Color {
    let black = (0, 0, 0);
    let white = (255, 255, 255);
    let toward = if contrast(black, bg) >= contrast(white, bg) { black } else { white };
    for step in 0..=100 {
        let (r, g, b) = blend_rgb(fg, toward, step as f32 / 100.0);
        if contrast((r, g, b), bg) >= 4.5 {
            return Color::Rgb(r, g, b);
        }
    }
    Color::Rgb(toward.0, toward.1, toward.2)
}

/// How much two colors stand apart, as the WCAG contrast ratio: 1 for the
/// same color up to 21 for black on white.
fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
    let luminance = |(r, g, b): (u8, u8, u8)| {
        let channel = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    };
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn theme_store() -> &'static RwLock<Theme> {
    static CURRENT: OnceLock<RwLock<Theme>> = OnceLock::new();
    CURRENT.get_or_init(|| RwLock::new(Theme::dark()))
}

/// Set the active palette (called from the main loop when the configured
/// palette or the terminal's colors are known, and when the terminal's change).
pub fn set_theme(t: Theme) {
    *theme_store().write().unwrap() = t;
}

fn theme() -> Theme {
    *theme_store().read().unwrap()
}

fn accent() -> Color {
    theme().accent
}
fn dim() -> Color {
    theme().dim
}
fn bg_sel() -> Color {
    theme().bg_sel
}
fn pale() -> Color {
    theme().pale
}
fn popup_bg() -> Color {
    theme().popup_bg
}
fn soft_red() -> Color {
    theme().soft_red
}
fn text() -> Color {
    theme().text
}
fn faded() -> Color {
    theme().faded
}
fn on_accent() -> Color {
    theme().on_accent
}
fn red() -> Color {
    theme().red
}
fn magenta() -> Color {
    theme().magenta
}

pub fn draw(f: &mut Frame, app: &mut App) {
    // A phone's rows are worth more than a border: the slim header is one line,
    // and the pane's own border separates it from the tabs.
    let header = if app.slim() { 1 } else { 4 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header), // header: brand, counts, status
            Constraint::Length(1),      // tabs
            Constraint::Min(3),         // body
            Constraint::Length(1),      // footer
        ])
        .split(f.area());

    app.hit.tabs = chunks[1];
    app.hit.runners_tab = Rect::default();
    app.hit.timing_tab = Rect::default();
    app.hit.prs_tab = Rect::default();
    // Cleared here so stale rects can't take clicks in the views that drop the
    // panes; draw_repos and draw_body set them again when they draw.
    app.hit.repos = Rect::default();
    app.hit.body = Rect::default();
    app.panes.record_dividers(&[]);
    app.panes.clear_scrollbars();

    draw_header(f, app, chunks[0]);
    draw_tabs(f, app, chunks[1]);
    draw_body(f, app, chunks[2]);
    draw_footer(f, app, chunks[3]);
    prs::draw_review_popup(f, app);
    prs::draw_compose(f, app);
    prs::draw_merge_dialog(f, app);

    match app.mode {
        Mode::Help => draw_help(f, app),
        Mode::Dispatch => draw_dispatch(f, app),
        Mode::Confirm => draw_confirm(f, app),
        Mode::Errors => draw_errors(f, app),
        Mode::Artifacts => draw_artifacts(f, app),
        Mode::Approval => draw_approval(f, app),
        Mode::Annotations => draw_annotations(f, app),
        Mode::RefPicker => draw_ref_picker(f, app),
        _ => {}
    }
}

fn draw_body(f: &mut Frame, app: &mut App, area: Rect) {
    // The repos list gets a screen of its own wherever it isn't a column.
    let repos_screen = app.repos.placement == Placement::Screen
        && app.focus == Focus::Repos
        && matches!(app.mode, Mode::Normal | Mode::Search);
    if app.compact {
        // One pane at a time: the body is whatever the cursor is on, and ⏎ / ⌫
        // walk the depth the breadcrumb used to spell out. The screens that
        // replace the panes outright — runners, duration, PRs, logs — own the
        // whole body either way.
        app.hit.body = area;
        if repos_screen {
            draw_repos(f, app, area);
        } else if app.steps_pane_open() {
            draw_steps_pane(f, app, area);
        } else if matches!(app.mode, Mode::Normal | Mode::Search) {
            match app.focus {
                Focus::Jobs => draw_detail(f, app, area),
                Focus::Runs | Focus::Repos => draw_table(f, app, area),
            }
        } else {
            draw_body_panes(f, app, area);
        }
        return;
    }
    if repos_screen {
        app.hit.body = area;
        draw_repos(f, app, area);
        return;
    }
    draw_body_panes(f, app, area);
}

/// The body as columns: the panes beside the runs list, or whichever full-screen
/// view the current mode puts up instead of them.
fn draw_body_panes(f: &mut Frame, app: &mut App, area: Rect) {
    // The org-runners view keeps the sidebar it's reached from beside it.
    if app.mode == Mode::Runners {
        app.hit.body = area;
        let (rest, dividers) = draw_sidebar(f, app, area);
        draw_runners_pane(f, app, rest);
        app.panes.record_dividers(&dividers);
        return;
    }
    if app.shows_prs() && app.prs.open.is_some() {
        draw_open_pr(f, app, area);
        return;
    }
    if app.shows_prs() {
        app.hit.body = area;
        let (rest, dividers) = draw_sidebar(f, app, area);
        draw_prs_pane(f, app, rest);
        app.panes.record_dividers(&dividers);
        return;
    }
    // So does the duration chart.
    if app.mode == Mode::Timing {
        app.hit.body = area;
        let (rest, dividers) = draw_sidebar(f, app, area);
        draw_timing_pane(f, app, rest);
        app.panes.record_dividers(&dividers);
        return;
    }
    // Live steps open as a third pane so the run detail + jobs list stay
    // visible — you keep your place in the jobs list while watching steps.
    if app.steps_pane_open() {
        app.hit.body = area;
        let (rest, mut dividers) = draw_sidebar(f, app, area);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(20),
                Constraint::Length(app.panes.detail),
                Constraint::Length(app.panes.steps),
            ])
            .split(rest);
        draw_table(f, app, cols[0]);
        draw_detail(f, app, cols[1]);
        draw_steps_pane(f, app, cols[2]);
        dividers.push((Divider::Detail, cols[1].x, cols[1].right()));
        dividers.push((Divider::Steps, cols[2].x, cols[2].right()));
        app.panes.record_dividers(&dividers);
        return;
    }
    // Text logs take the full width: CI log lines are long, and the runs list
    // adds nothing while reading one job's output. Esc returns to the panes.
    if app.mode == Mode::Logs && app.logs.is_some() {
        draw_logs_pane(f, app, area);
        return;
    }
    // Recorded before the split: a divider drag measures against the whole body.
    app.hit.body = area;
    let (body, mut dividers) = draw_sidebar(f, app, area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(app.panes.detail)])
        .split(body);
    draw_table(f, app, cols[0]);
    draw_detail(f, app, cols[1]);
    dividers.push((Divider::Detail, cols[1].x, cols[1].right()));
    app.panes.record_dividers(&dividers);
}

/// Draw the repos sidebar, when it's on screen, and hand back what's left of
/// the body for the other panes — plus the divider it put there.
fn draw_sidebar(f: &mut Frame, app: &mut App, area: Rect) -> (Rect, Vec<(Divider, u16, u16)>) {
    if !app.repos.placement.is_sidebar() {
        return (area, Vec::new());
    }
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(app.panes.sidebar), Constraint::Min(20)])
        .split(area);
    draw_repos(f, app, cols[0]);
    (cols[1], vec![(Divider::Sidebar, cols[1].x, area.x)])
}
