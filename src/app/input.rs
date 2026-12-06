//! The input layer: translates keystrokes into state mutations and queued
//! `Command`s. A second `impl App` block, kept apart from the data reducer in
//! `app.rs` so each file owns one concern. Methods reach `App`'s private
//! reducer helpers and fields directly, since this is a child module of `app`.

use super::*;
use crate::github::RunState;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use std::collections::{HashMap, HashSet};

/// Rows moved per mouse-wheel notch.
const WHEEL_STEP: i32 = 3;

impl App {
    pub fn handle_key(&mut self, key: KeyEvent) {
        // Ctrl-C always quits, after one question when review text would be lost.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit();
            return;
        }
        match self.mode {
            Mode::Normal => self.key_normal(key),
            Mode::Search => self.key_search(key),
            // Tab turns the page; any other key closes the help.
            Mode::Help if key.code == KeyCode::Tab => {
                self.help_page = self.help_page.other();
                self.help_scroll = 0;
            }
            // On a phone the reference is one long column, so the keys that move a
            // list walk it instead of closing it.
            Mode::Help
                if self.compact
                    && matches!(
                        key.code,
                        KeyCode::Enter
                            | KeyCode::Char(' ')
                            | KeyCode::Char('j')
                            | KeyCode::Down
                            | KeyCode::PageDown
                    ) =>
            {
                // The window wraps once the end of the list is in view, so the
                // short last page gets read rather than skipped.
                if self.help_scroll + self.help_view >= self.help_rows {
                    self.help_scroll = 0;
                } else {
                    self.help_scroll =
                        (self.help_scroll + self.help_view).min(self.help_rows.saturating_sub(1));
                }
            }
            Mode::Help
                if self.compact
                    && matches!(key.code, KeyCode::Char('k') | KeyCode::Up | KeyCode::PageUp) =>
            {
                self.help_scroll = self.help_scroll.saturating_sub(self.help_view);
            }
            Mode::Help => self.mode = self.help_from,
            Mode::Logs => self.key_logs(key),
            Mode::Dispatch => self.key_dispatch(key),
            Mode::Confirm => self.key_confirm(key),
            Mode::Errors => self.mode = Mode::Normal, // any key closes
            Mode::Artifacts => self.key_artifacts(key),
            Mode::Approval => self.key_approval(key),
            Mode::Annotations => self.key_annotations(key),
            Mode::RefPicker => self.key_ref_picker(key),
            Mode::Runners => self.key_runners(key),
            Mode::Timing => self.key_timing(key),
            Mode::Prs => self.key_prs(key),
        }
    }

    /// Route a mouse event. Returns true when it changed visible state, so the
    /// main loop can skip redraws for events we ignore (e.g. pointer motion).
    pub fn handle_mouse(&mut self, m: MouseEvent) -> bool {
        match m.kind {
            MouseEventKind::ScrollDown => self.mouse_scroll(WHEEL_STEP, m.column, m.row),
            MouseEventKind::ScrollUp => self.mouse_scroll(-WHEEL_STEP, m.column, m.row),
            MouseEventKind::Down(MouseButton::Left) => self.mouse_down(m.column, m.row),
            MouseEventKind::Drag(MouseButton::Left) => self.mouse_drag(m.column, m.row),
            // Letting go ends the drag; that's not a click on whatever is under
            // the pointer.
            MouseEventKind::Up(MouseButton::Left) => {
                let dragged = self.panes.dragging.take().is_some();
                if dragged {
                    self.remember_layout();
                }
                self.panes.scrolling.take().is_some() | dragged
            }
            // A move with no button held means we missed the release.
            MouseEventKind::Moved => {
                if self.panes.dragging.take().is_some() {
                    self.remember_layout();
                }
                self.panes.scrolling = None;
                false
            }
            _ => false,
        }
    }

    /// A press on a scrollbar or a divider grabs it; anywhere else is an
    /// ordinary click. The live-steps view has panes to drag too, so it counts
    /// as well.
    fn mouse_down(&mut self, x: u16, y: u16) -> bool {
        if let Some(bar) = self.panes.scrollbar_at(x, y) {
            match bar.press_at(y) {
                // The arrows step a row, the track pages, and the thumb is
                // held for as long as the button is.
                Press::Step(rows) => self.scroll_by(bar, rows),
                Press::Page(pages) => self.scroll_by(bar, pages * bar.viewport as i32),
                Press::Grab(grab) => self.panes.scrolling = Some((bar, grab)),
            }
            return true;
        }
        if matches!(self.mode, Mode::Normal | Mode::Search) || self.steps_pane_open() {
            let grabbed = self.panes.divider_at(x, y, self.hit.body);
            if grabbed.is_some() {
                self.panes.dragging = grabbed;
                return true;
            }
        }
        self.mouse_click(x, y)
    }

    /// Move whatever was grabbed to the pointer.
    fn mouse_drag(&mut self, x: u16, y: u16) -> bool {
        if let Some((bar, grab)) = self.panes.scrolling {
            let to = bar.offset_at(y, grab);
            self.scroll_to(bar.target, to, bar.viewport);
            return true;
        }
        if self.panes.dragging.is_none() {
            return false;
        }
        let (sidebar, steps) = (self.repos.placement.is_sidebar(), self.steps_pane_open());
        self.panes.drag_to(x, self.hit.body, sidebar, steps);
        true
    }

    /// Scroll a list by rows from where its scrollbar was drawn.
    fn scroll_by(&mut self, bar: Bar, rows: i32) {
        let to = (bar.position as i32 + rows).clamp(0, bar.max_offset() as i32) as usize;
        self.scroll_to(bar.target, to, bar.viewport);
    }

    /// Put a list's viewport at `offset`. The selection comes along only when
    /// it would otherwise scroll out of sight — the widgets would drag the
    /// viewport back to it if we let them.
    fn scroll_to(&mut self, target: Scrollable, offset: usize, viewport: usize) {
        let last = offset + viewport.saturating_sub(1);
        match target {
            Scrollable::Runs => {
                *self.table_state.offset_mut() = offset;
                let at = self.table_state.selected().unwrap_or(0).clamp(offset, last);
                self.select_idx(at);
                *self.table_state.offset_mut() = offset;
            }
            Scrollable::Repos => {
                *self.repos.state.offset_mut() = offset;
                let at = self.repos.state.selected().unwrap_or(0).clamp(offset, last);
                self.repos.select(at);
                *self.repos.state.offset_mut() = offset;
                self.recompute_view();
            }
            Scrollable::Runners => {
                if let Some(rv) = &mut self.runners {
                    *rv.state.offset_mut() = offset;
                    let at = rv.state.selected().unwrap_or(0).clamp(offset, last);
                    rv.select_index(at);
                    *rv.state.offset_mut() = offset;
                }
            }
            Scrollable::Logs => {
                // The log view centres its cursor, so that's what decides the
                // scroll: aim the cursor at the middle of where we're going.
                if let Some(lv) = &mut self.logs {
                    lv.cursor_to_index(offset + viewport / 2);
                }
            }
        }
    }

    fn mouse_scroll(&mut self, delta: i32, x: u16, y: u16) -> bool {
        // The wheel over a scrollbar scrolls what that bar belongs to.
        if let Some(bar) = self.panes.scrollbar_at(x, y) {
            self.scroll_by(bar, delta);
            return true;
        }
        match self.mode {
            Mode::Logs => {
                if let Some(lv) = &mut self.logs {
                    lv.move_cursor(delta);
                } else {
                    let n = self.steps_view_steps().len();
                    if let Some(sv) = &mut self.steps_view {
                        if n > 0 {
                            sv.cursor = (sv.cursor as i32 + delta).clamp(0, n as i32 - 1) as usize;
                        }
                    }
                }
                true
            }
            Mode::Normal | Mode::Search => {
                // Scroll the pane under the pointer; elsewhere, the focused one.
                let pos = Position::new(x, y);
                if self.hit.repos.contains(pos) {
                    self.move_repo_sel(delta);
                } else if self.hit.jobs.contains(pos) {
                    self.cycle_job(delta);
                } else if self.hit.runs.contains(pos) {
                    self.move_sel(delta);
                } else {
                    self.move_focused(delta);
                }
                true
            }
            Mode::Artifacts => {
                if let Some(av) = &mut self.artifacts {
                    list_move(&mut av.state, av.items.len(), delta);
                }
                true
            }
            Mode::Annotations => {
                if let Some(av) = &mut self.annotations {
                    list_move(&mut av.state, av.items.len(), delta);
                }
                true
            }
            Mode::Approval => {
                if let Some(av) = &mut self.approval {
                    list_move(&mut av.state, av.items.len(), delta);
                }
                true
            }
            Mode::RefPicker => {
                if let Some(rp) = &mut self.ref_picker {
                    list_move(&mut rp.state, rp.view.len(), delta);
                }
                true
            }
            Mode::Runners => {
                if let Some(rv) = &mut self.runners {
                    rv.move_sel(delta);
                }
                true
            }
            Mode::Timing => {
                if let Some(tv) = &mut self.timing {
                    tv.move_cursor(delta);
                }
                true
            }
            Mode::Prs => {
                self.move_prs(delta);
                true
            }
            Mode::Dispatch => {
                if let Some(d) = &mut self.dispatch {
                    if matches!(d.stage, DispatchStage::SelectWorkflow) {
                        list_move(&mut d.wf_state, d.workflows.len(), delta);
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn mouse_click(&mut self, x: u16, y: u16) -> bool {
        match self.mode {
            // Any-key overlays dismiss on click too.
            Mode::Help => {
                self.mode = self.help_from;
                true
            }
            Mode::Errors => {
                self.mode = Mode::Normal;
                true
            }
            Mode::Runners => {
                let pos = Position::new(x, y);
                if self.hit.runners_tab.contains(pos) {
                    self.close_runners();
                } else if self.hit.prs_tab.contains(pos) {
                    self.close_runners();
                    self.open_prs();
                } else if let Some(filt) = self.filter_tab_at(pos) {
                    self.close_runners();
                    self.set_filter(filt);
                } else if self.hit.repos.contains(pos) {
                    // The sidebar is still up beside the runners list, so a
                    // click there takes you back to the runs.
                    self.click_repo_row(y);
                    self.close_runners();
                } else if self.hit.runners_pane.contains(pos) {
                    let row = (y - self.hit.runners_pane.y) as usize;
                    if let Some(rv) = &mut self.runners {
                        rv.click_row(row);
                    }
                }
                true
            }
            Mode::Timing => {
                let pos = Position::new(x, y);
                if self.hit.timing_tab.contains(pos) {
                    self.close_timing();
                } else if self.hit.runners_tab.contains(pos) {
                    self.close_timing();
                    self.open_runners();
                } else if self.hit.prs_tab.contains(pos) {
                    self.close_timing();
                    self.open_prs();
                } else if let Some(filt) = self.filter_tab_at(pos) {
                    self.close_timing();
                    self.set_filter(filt);
                } else if self.hit.repos.contains(pos) {
                    // The sidebar is still up beside the chart, so a click
                    // there takes you back to the runs.
                    self.click_repo_row(y);
                    self.close_timing();
                } else if self.hit.timing_plot.contains(pos) {
                    let col = (x - self.hit.timing_plot.x) as usize;
                    if let Some(tv) = &mut self.timing {
                        tv.click_col(col);
                    }
                }
                true
            }
            Mode::Prs => {
                self.click_prs(x, y);
                true
            }
            Mode::Normal | Mode::Search => {
                let pos = Position::new(x, y);
                if self.hit.runners_tab.contains(pos) {
                    self.open_runners();
                    true
                } else if self.hit.prs_tab.contains(pos) {
                    self.open_prs();
                    true
                } else if self.hit.timing_tab.contains(pos) {
                    self.open_timing();
                    true
                } else if let Some(filt) = self.filter_tab_at(pos) {
                    self.set_filter(filt);
                    true
                } else if self.hit.repos.contains(pos) {
                    self.click_repo_row(y);
                    true
                } else if self.hit.runs.contains(pos) {
                    let was = self.focus;
                    let sel = self.table_state.selected();
                    self.focus = Focus::Runs;
                    let row = (y - self.hit.runs.y) as usize;
                    // Row 0 is the table's column header.
                    if row >= 1 {
                        let idx = self.table_state.offset() + row - 1;
                        if idx < self.view.len() {
                            // Tapping the run already under the cursor opens it: one
                            // finger has to do both jobs where there's no second pane.
                            if self.compact && was == Focus::Runs && sel == Some(idx) {
                                self.focus_jobs();
                            } else {
                                self.select_idx(idx);
                            }
                        }
                    }
                    true
                } else if self.hit.jobs.contains(pos) {
                    let was = self.focus;
                    let sel = self.jobs_state.selected();
                    let idx = self.jobs_state.offset() + (y - self.hit.jobs.y) as usize;
                    if idx < self.jobs.len() {
                        self.focus = Focus::Jobs;
                        self.jobs_state.select(Some(idx));
                        if self.compact && was == Focus::Jobs && sel == Some(idx) {
                            self.open_logs();
                        }
                    }
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// The filter tab under the pointer, if any.
    pub(super) fn filter_tab_at(&self, pos: Position) -> Option<Filter> {
        if !self.hit.tabs.contains(pos) {
            return None;
        }
        let mut right = self.hit.tabs.x;
        Filter::ALL.into_iter().find(|filt| {
            right += if self.compact { filt.compact_width() } else { filt.tab_width() };
            pos.x < right
        })
    }

    /// Select the repos row under the pointer. A second tap on the row that's
    /// already picked leaves the list for the runs it scopes.
    pub(super) fn click_repo_row(&mut self, y: u16) {
        let row = self.repos.state.offset() + (y - self.hit.repos.y) as usize;
        let again = self.focus == Focus::Repos && self.repos.state.selected() == Some(row);
        self.focus = Focus::Repos;
        if row < self.repos.len() {
            self.repos.select(row);
            self.recompute_view();
        }
        if again && self.repos.placement == Placement::Screen {
            self.focus = Focus::Runs;
        }
    }

    /// One page of the focused pane, from the rect recorded at draw time.
    fn page_focused(&self) -> i32 {
        let h = match self.focus {
            Focus::Repos => self.hit.repos.height,
            Focus::Runs => self.hit.runs.height.saturating_sub(1), // header row
            Focus::Jobs => self.hit.jobs.height,
        };
        (h as i32).max(1)
    }

    fn key_normal(&mut self, key: KeyEvent) {
        self.status_msg = None;
        match key.code {
            KeyCode::Char('q') => self.quit(),
            // Movement applies to whichever pane is focused.
            KeyCode::Char('j') | KeyCode::Down => self.move_focused(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_focused(-1),
            KeyCode::PageDown => self.move_focused(self.page_focused()),
            KeyCode::PageUp => self.move_focused(-self.page_focused()),
            KeyCode::Char('g') | KeyCode::Home => self.jump_focused(true),
            KeyCode::Char('G') | KeyCode::End => self.jump_focused(false),
            // Pane focus.
            KeyCode::Tab => self.cycle_focus(1),
            KeyCode::BackTab => self.cycle_focus(-1),
            KeyCode::Right => self.focus_right(),
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace => self.focus_left(),
            // Esc dismisses progressively: a kept search filter, then the repo
            // scope, then focus.
            KeyCode::Esc => {
                if self.prs.jump.is_some() && self.focus == Focus::Runs {
                    self.end_run_jump();
                    self.mode = Mode::Prs;
                } else if !self.search.is_empty() {
                    self.search.clear();
                    self.recompute_view();
                } else if self.repos.scope().is_some() {
                    self.repos.clear_scope();
                    self.recompute_view();
                } else {
                    self.focus = Focus::Runs;
                }
            }
            // Filters.
            KeyCode::Char(c @ '1'..='5') => self.set_filter(Filter::ALL[c as usize - '1' as usize]),
            KeyCode::Char('[') => self.cycle_filter(-1),
            KeyCode::Char(']') => self.cycle_filter(1),
            KeyCode::Char('/') => self.mode = Mode::Search,
            KeyCode::Char('r') | KeyCode::F(5) => self.force_refresh = true,
            KeyCode::Char('E') => {
                if self.errors.is_empty() {
                    self.set_status("No load errors", false);
                } else {
                    self.mode = Mode::Errors;
                }
            }
            KeyCode::Char('?') => self.show_help(HelpPage::default()),
            // Enter / l: drill from runs into jobs, or open the focused job's logs.
            KeyCode::Enter | KeyCode::Char('l') => match self.focus {
                Focus::Repos => self.focus = Focus::Runs,
                Focus::Runs => self.focus_jobs(),
                Focus::Jobs => self.open_logs(),
            },
            KeyCode::Char('o') => self.open_in_browser(),
            KeyCode::Char('t') => self.open_tag(),
            // Always-available: open the selected job's logs regardless of focus.
            KeyCode::Char('L') => self.open_logs(),
            KeyCode::Char('c') => self.confirm_cancel(),
            KeyCode::Char('x') => self.confirm_rerun(false),
            KeyCode::Char('X') => self.confirm_rerun(true),
            KeyCode::Char('R') => self.confirm_rerun_job(),
            KeyCode::Char('a') => self.confirm_approve(),
            KeyCode::Char('A') => self.open_artifacts(),
            KeyCode::Char('v') => self.open_annotations(),
            KeyCode::Char('d') => self.open_dispatch(),
            KeyCode::Char('s') => self.open_runners(),
            KeyCode::Char('P') => self.open_prs(),
            KeyCode::Char('w') => self.open_timing(),
            KeyCode::Char('p') => self.toggle_repos_pane(),
            KeyCode::Char('>') => self.resize_repos_pane(2),
            KeyCode::Char('<') => self.resize_repos_pane(-2),
            KeyCode::Char('=') => self.reset_layout(),
            _ => {}
        }
    }

    fn move_focused(&mut self, delta: i32) {
        match self.focus {
            Focus::Repos => self.move_repo_sel(delta),
            Focus::Runs => self.move_sel(delta),
            Focus::Jobs => self.cycle_job(delta),
        }
    }

    fn jump_focused(&mut self, top: bool) {
        match self.focus {
            Focus::Repos => {
                self.repos.jump(top);
                self.recompute_view();
            }
            Focus::Runs => {
                if !self.view.is_empty() {
                    self.select_idx(if top { 0 } else { self.view.len() - 1 });
                }
            }
            Focus::Jobs => {
                if !self.jobs.is_empty() {
                    self.jobs_state
                        .select(Some(if top { 0 } else { self.jobs.len() - 1 }));
                }
            }
        }
    }

    /// Moving the repo cursor re-scopes the runs list under it.
    fn move_repo_sel(&mut self, delta: i32) {
        self.repos.move_sel(delta);
        self.recompute_view();
    }

    /// Show or hide the repos list: as the sidebar where there's room for one,
    /// as a screen of its own where there isn't. Hiding it drops the repo scope,
    /// so the runs list is never filtered by a list you can't see.
    ///
    /// Where the list is a screen, `p` means "go there" and again means "come
    /// back": it starts off screen there, so toggling its visibility would read
    /// as a key that does nothing.
    fn toggle_repos_pane(&mut self) {
        if self.compact {
            if self.focus == Focus::Repos {
                self.focus = Focus::Runs;
            } else {
                self.repos.visible = true;
                self.sync_layout(self.term_width, self.term_height);
                self.focus = Focus::Repos;
            }
            self.recompute_view();
            return;
        }
        self.repos.visible = !self.repos.visible;
        self.sync_layout(self.term_width, self.term_height);
        if self.repos.placement == Placement::Screen && self.mode == Mode::Normal {
            self.focus = Focus::Repos;
        }
        self.recompute_view();
    }

    /// Widen or narrow the sidebar. A no-op while it's not a sidebar — a screen
    /// of its own is as wide as the terminal.
    fn resize_repos_pane(&mut self, delta: i32) {
        if !self.repos.placement.is_sidebar() {
            return;
        }
        self.panes.sidebar = (self.panes.sidebar as i32 + delta).max(0) as u16;
        self.panes.clamp(self.term_width, true, self.steps_pane_open());
        self.remember_layout();
    }

    /// Put the panes and the table's columns back to the widths actui ships
    /// with, for when a drag has left the layout somewhere unhelpful.
    fn reset_layout(&mut self) {
        self.panes.reset();
        self.panes.clamp(self.term_width, self.repos.placement.is_sidebar(), self.steps_pane_open());
        self.remember_layout();
        self.set_status("Layout reset", false);
    }

    /// Move focus one pane along, skipping the repos list while it's off screen.
    fn cycle_focus(&mut self, delta: i32) {
        let order: &[Focus] = if self.repos.placement.on_screen() {
            &[Focus::Repos, Focus::Runs, Focus::Jobs]
        } else {
            &[Focus::Runs, Focus::Jobs]
        };
        let n = order.len() as i32;
        let cur = order.iter().position(|f| *f == self.focus).unwrap_or(0) as i32;
        self.focus = order[(((cur + delta) % n + n) % n) as usize];
        if self.focus == Focus::Jobs {
            self.flush_jobs_fetch();
            self.ensure_job_selected();
        }
    }

    /// Drill one pane inwards: Repos to Runs to Jobs.
    fn focus_right(&mut self) {
        if self.focus == Focus::Repos {
            self.focus = Focus::Runs;
        } else {
            self.focus_jobs();
        }
    }

    /// Back out one pane: Jobs to Runs to Repos. Where the repos list is a screen
    /// rather than a pane beside the runs, backing out of it lands on the runs.
    fn focus_left(&mut self) {
        self.focus = match self.focus {
            Focus::Jobs => Focus::Runs,
            Focus::Repos if self.repos.placement == Placement::Screen => Focus::Runs,
            Focus::Runs if self.repos.placement.on_screen() => Focus::Repos,
            f => f,
        };
    }

    fn focus_jobs(&mut self) {
        // The user wants the jobs now — don't sit out the debounce window.
        self.flush_jobs_fetch();
        // Going there with nothing loaded yet is the normal case, not a refusal:
        // the screen says `Loading jobs…` and the fetch answers it. On a phone
        // this is the one gesture that moves between screens.
        self.focus = Focus::Jobs;
        self.ensure_job_selected();
    }

    fn ensure_job_selected(&mut self) {
        if self.jobs_state.selected().is_none() && !self.jobs.is_empty() {
            self.jobs_state.select(Some(default_job_idx(&self.jobs)));
        }
    }

    fn key_search(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.search.clear();
                self.mode = Mode::Normal;
                self.recompute_view();
            }
            KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::Backspace => {
                self.search.pop();
                self.recompute_view();
            }
            KeyCode::Char(c) => {
                self.search.push(c);
                self.recompute_view();
            }
            _ => {}
        }
    }

    fn key_logs(&mut self, key: KeyEvent) {
        // Live step view (job still running): no text logs yet.
        if self.steps_view.is_some() {
            let n = self.steps_view_steps().len();
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Left => {
                    self.steps_view = None;
                    self.mode = Mode::Normal;
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    let sv = self.steps_view.as_mut().unwrap();
                    if n > 0 {
                        sv.cursor = (sv.cursor + 1).min(n - 1);
                    }
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    let sv = self.steps_view.as_mut().unwrap();
                    sv.cursor = sv.cursor.saturating_sub(1);
                }
                KeyCode::Char('g') | KeyCode::Home => self.steps_view.as_mut().unwrap().cursor = 0,
                KeyCode::Char('G') | KeyCode::End => {
                    self.steps_view.as_mut().unwrap().cursor = n.saturating_sub(1)
                }
                // Cancel the run this job belongs to (GitHub has no per-job
                // cancel); confirmation returns here, keeping the step view open.
                KeyCode::Char('c') => self.confirm_cancel(),
                // Force a text-log fetch (works once the blob exists).
                KeyCode::Enter | KeyCode::Char('l') => {
                    let sv = self.steps_view.as_ref().unwrap();
                    let (repo, job_id, title) =
                        (sv.repo.clone(), sv.job_id, format!("{} — {}", sv.repo, sv.job_name));
                    self.set_status("Fetching logs…", false);
                    self.pending.push(Command::FetchLogs { repo, job_id, title });
                }
                _ => {}
            }
            return;
        }

        let page = self.hit.logs_h.max(1) as i32;
        let Some(lv) = &mut self.logs else {
            self.mode = Mode::Normal;
            return;
        };

        // Search-input sub-mode: keystrokes edit the query.
        if lv.searching {
            match key.code {
                KeyCode::Esc => lv.clear_search(),
                KeyCode::Enter => {
                    lv.searching = false; // keep query/highlights, stop typing
                    if lv.matches.is_empty() && !lv.search.is_empty() {
                        self.set_status("No matches", true);
                    }
                }
                KeyCode::Backspace => {
                    lv.search.pop();
                    lv.update_search();
                }
                KeyCode::Char(c) => {
                    lv.search.push(c);
                    lv.update_search();
                }
                _ => {}
            }
            return;
        }

        match key.code {
            // Backspace closes too; Left stays bound to horizontal scroll.
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => {
                self.logs = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Char('j') | KeyCode::Down => lv.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => lv.move_cursor(-1),
            KeyCode::PageDown => lv.move_cursor(page),
            KeyCode::PageUp => lv.move_cursor(-page),
            KeyCode::Char('g') | KeyCode::Home => lv.cursor_to(true),
            KeyCode::Char('G') | KeyCode::End => lv.cursor_to(false),
            // Horizontal scroll for lines wider than the pane. `h` / `l` as well,
            // because a phone keyboard has no arrows to ask of.
            KeyCode::Left | KeyCode::Char('h') => lv.hscroll = lv.hscroll.saturating_sub(8),
            KeyCode::Right | KeyCode::Char('l') => lv.hscroll = (lv.hscroll + 8).min(2000),
            // Folding.
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Tab => lv.toggle_fold(),
            KeyCode::Char('e') => lv.set_all_collapsed(false), // expand all
            KeyCode::Char('f') => lv.set_all_collapsed(true),  // fold all
            KeyCode::Char('p') => {
                lv.preview_only = !lv.preview_only;
                lv.recompute_visible();
            }
            // Search.
            KeyCode::Char('/') => {
                lv.search.clear();
                lv.matches.clear();
                lv.match_idx = None;
                lv.searching = true;
            }
            KeyCode::Char('n') => lv.next_match(1),
            KeyCode::Char('N') => lv.next_match(-1),
            // Save the raw log to a file in the working directory.
            KeyCode::Char('s') => self.save_current_logs(),
            _ => {}
        }
    }

    /// Queue a save of the open log to a file named after its title.
    fn save_current_logs(&mut self) {
        let Some(lv) = &self.logs else { return };
        let content = lv.lines.join("\n");
        let safe: String = lv
            .title
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let name = format!("{}.log", safe.trim_matches('_'));
        self.pending.push(Command::SaveLogs { name, content });
    }

    fn key_artifacts(&mut self, key: KeyEvent) {
        let Some(av) = &mut self.artifacts else {
            self.mode = Mode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Left => {
                self.artifacts = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Char('j') | KeyCode::Down => list_move(&mut av.state, av.items.len(), 1),
            KeyCode::Char('k') | KeyCode::Up => list_move(&mut av.state, av.items.len(), -1),
            KeyCode::Char('g') | KeyCode::Home => list_jump(&mut av.state, av.items.len(), true),
            KeyCode::Char('G') | KeyCode::End => list_jump(&mut av.state, av.items.len(), false),
            KeyCode::Enter => {
                if let Some(a) = av.state.selected().and_then(|i| av.items.get(i)) {
                    if a.expired {
                        self.set_status("Artifact has expired", true);
                    } else {
                        let (repo, artifact_id, name) = (av.repo.clone(), a.id, a.name.clone());
                        self.set_status(format!("Downloading {name}…"), false);
                        self.pending
                            .push(Command::DownloadArtifact { repo, artifact_id, name });
                    }
                }
            }
            _ => {}
        }
    }

    fn key_dispatch(&mut self, key: KeyEvent) {
        let Some(d) = &mut self.dispatch else {
            self.mode = Mode::Normal;
            return;
        };
        match d.stage {
            DispatchStage::SelectWorkflow => match key.code {
                KeyCode::Esc | KeyCode::Backspace | KeyCode::Left => {
                    self.dispatch = None;
                    self.mode = Mode::Normal;
                }
                KeyCode::Char('j') | KeyCode::Down => list_move(&mut d.wf_state, d.workflows.len(), 1),
                KeyCode::Char('k') | KeyCode::Up => list_move(&mut d.wf_state, d.workflows.len(), -1),
                KeyCode::Enter => {
                    if let Some(wf) = d.wf_state.selected().and_then(|i| d.workflows.get(i)) {
                        let repo = d.repo.clone();
                        let git_ref = d.git_ref.clone();
                        d.workflow_id = wf.id;
                        d.workflow_path = wf.path.clone();
                        d.stage = DispatchStage::EditParams;
                        d.loaded = false;
                        d.dispatchable = true;
                        d.fields.clear();
                        d.field_idx = 0;
                        d.fetched_ref = git_ref.clone();
                        self.pending.push(Command::FetchWorkflowInputs {
                            repo,
                            path: wf.path.clone(),
                            git_ref,
                        });
                    }
                }
                _ => {}
            },
            DispatchStage::EditParams => self.key_dispatch_form(key),
        }
    }

    fn key_dispatch_form(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Enter {
            self.submit_dispatch();
            return;
        }
        // On the ref field, Space or → opens the branch/tag picker.
        if let Some(d) = &self.dispatch {
            if d.field_idx == 0 && matches!(key.code, KeyCode::Char(' ') | KeyCode::Right) {
                self.open_ref_picker();
                return;
            }
        }
        let left_ref;
        {
            let Some(d) = &mut self.dispatch else { return };
            let count = d.field_count();
            let old = d.field_idx;
            Self::dispatch_form_edit(key, d, count);
            // Moved off the ref field after changing it → reload inputs for that ref.
            left_ref = old == 0 && d.field_idx != 0 && d.git_ref != d.fetched_ref;
        }
        if left_ref {
            self.refetch_dispatch_inputs();
        }
    }

    fn refetch_dispatch_inputs(&mut self) {
        let Some(d) = &mut self.dispatch else { return };
        d.loaded = false;
        d.fields.clear();
        d.field_idx = 0;
        d.fetched_ref = d.git_ref.clone();
        let (repo, path, git_ref) = (d.repo.clone(), d.workflow_path.clone(), d.git_ref.clone());
        self.pending.push(Command::FetchWorkflowInputs { repo, path, git_ref });
    }

    fn dispatch_form_edit(key: KeyEvent, d: &mut DispatchState, count: usize) {
        match key.code {
            KeyCode::Esc => d.stage = DispatchStage::SelectWorkflow,
            KeyCode::Tab | KeyCode::Down => d.field_idx = (d.field_idx + 1) % count,
            KeyCode::BackTab | KeyCode::Up => d.field_idx = (d.field_idx + count - 1) % count,
            // Field-specific editing.
            KeyCode::Char(c) => {
                if d.field_idx == 0 {
                    d.git_ref.push(c);
                } else if let Some(f) = d.fields.get_mut(d.field_idx - 1) {
                    match &mut f.kind {
                        FieldKind::Text { value, numeric } => {
                            if !*numeric || c.is_ascii_digit() || c == '.' || c == '-' {
                                value.push(c);
                            }
                        }
                        FieldKind::Bool(b) if c == ' ' => *b = !*b,
                        FieldKind::Choice { options, idx } if c == ' ' && !options.is_empty() => {
                            *idx = (*idx + 1) % options.len();
                        }
                        _ => {}
                    }
                }
            }
            KeyCode::Backspace => {
                if d.field_idx == 0 {
                    d.git_ref.pop();
                } else if let Some(FieldKind::Text { value, .. }) =
                    d.fields.get_mut(d.field_idx - 1).map(|f| &mut f.kind)
                {
                    value.pop();
                }
            }
            KeyCode::Left | KeyCode::Right => {
                let fwd = key.code == KeyCode::Right;
                if d.field_idx > 0 {
                    if let Some(f) = d.fields.get_mut(d.field_idx - 1) {
                        match &mut f.kind {
                            FieldKind::Bool(b) => *b = !*b,
                            FieldKind::Choice { options, idx } if !options.is_empty() => {
                                let n = options.len();
                                *idx = if fwd { (*idx + 1) % n } else { (*idx + n - 1) % n };
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn key_confirm(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                if let Some(a) = self.pending_action.take() {
                    // Acknowledge immediately; the API result replaces this.
                    match a {
                        PendingAction::Cancel { repo, run_id, label } => {
                            self.pending.push(Command::Cancel { repo, run_id });
                            self.set_status(format!("Cancelling {label}…"), false);
                        }
                        PendingAction::Rerun { repo, run_id, label } => {
                            self.pending.push(Command::Rerun { repo, run_id });
                            self.set_status(format!("Re-running {label}…"), false);
                        }
                        PendingAction::RerunFailed { repo, run_id, label } => {
                            self.pending.push(Command::RerunFailed { repo, run_id });
                            self.set_status(format!("Re-running failed jobs of {label}…"), false);
                        }
                        PendingAction::RerunJob { repo, job_id, label } => {
                            self.pending.push(Command::RerunJob { repo, job_id });
                            self.set_status(format!("Re-running job {label}…"), false);
                        }
                        PendingAction::Approve { repo, run_id, label } => {
                            self.pending.push(Command::Approve { repo, run_id });
                            self.set_status(format!("Approving {label}…"), false);
                        }
                        PendingAction::Pr { pr, action, .. } => {
                            self.pending.push(Command::Pr(PrCommand::Act { pr, action }));
                            self.set_status("Working…", false);
                        }
                        PendingAction::DiscardCompose => self.discard_compose(),
                        PendingAction::DropDraft => self.drop_selected_draft(),
                        PendingAction::Quit { .. } => self.should_quit = true,
                    }
                }
                self.mode = self.confirm_from;
            }
            KeyCode::Char('n') | KeyCode::Esc | KeyCode::Backspace => {
                self.pending_action = None;
                self.mode = self.confirm_from;
            }
            _ => {}
        }
    }

    /// Quits, or asks first when a review is unsent. Asked again while the
    /// question is up, it quits.
    fn quit(&mut self) {
        let asked = self.mode == Mode::Confirm && matches!(self.pending_action, Some(PendingAction::Quit { .. }));
        if !self.prs.has_unsent() || asked {
            self.should_quit = true;
            return;
        }
        let unsent = self.prs.unsent_count();
        if self.mode == Mode::Confirm {
            // Swap the question; answering no still returns to where it came from.
            self.pending_action = Some(PendingAction::Quit { unsent });
        } else {
            self.ask(PendingAction::Quit { unsent });
        }
    }

    /// Opens the help on `page` over the current screen; closing it returns there.
    pub(super) fn show_help(&mut self, page: HelpPage) {
        self.help_page = page;
        self.help_scroll = 0;
        self.help_from = self.mode;
        self.mode = Mode::Help;
    }

    /// Asks a yes/no question over the current screen; the answer returns there.
    pub(super) fn ask(&mut self, action: PendingAction) {
        self.pending_action = Some(action);
        self.confirm_from = self.mode;
        self.mode = Mode::Confirm;
    }

    /// Mode to restore after a confirm/overlay closes: back to the logs/steps
    /// view if one is open (e.g. cancel invoked while watching live steps),
    /// otherwise the normal two-pane view.
    pub(super) fn overlay_return_mode(&self) -> Mode {
        if self.steps_view.is_some() || self.logs.is_some() {
            Mode::Logs
        } else {
            Mode::Normal
        }
    }

    fn move_sel(&mut self, delta: i32) {
        if self.view.is_empty() {
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as i32;
        let next = (cur + delta).clamp(0, self.view.len() as i32 - 1) as usize;
        self.select_idx(next);
    }

    pub(super) fn select_idx(&mut self, i: usize) {
        if self.view.is_empty() {
            return;
        }
        self.cursor_hold = CursorHold::PickedRun;
        self.table_state.select(Some(i.min(self.view.len() - 1)));
        self.sync_jobs_for_selection();
    }

    pub(crate) fn cycle_filter(&mut self, delta: i32) {
        let cur = Filter::ALL.iter().position(|f| *f == self.filter).unwrap_or(0) as i32;
        let n = Filter::ALL.len() as i32;
        let next = ((cur + delta) % n + n) % n;
        self.set_filter(Filter::ALL[next as usize]);
    }

    pub(super) fn set_filter(&mut self, f: Filter) {
        self.filter = f;
        self.recompute_view();
    }

    /// Open github.com for the current selection: the focused job's page when the
    /// Jobs pane holds focus and a job is selected, otherwise the run's page.
    /// Open what the selected run tagged — its release, or the bare tag.
    fn open_tag(&mut self) {
        match self.selected_tag().map(|t| t.url.clone()) {
            Some(url) => self.pending.push(Command::OpenUrl(url)),
            None => self.set_status("This run hasn't tagged anything", true),
        }
    }

    fn open_in_browser(&mut self) {
        let url = if self.focus == Focus::Jobs {
            match (self.selected_run(), self.selected_job()) {
                (Some(run), Some(job)) => Some(if job.html_url.is_empty() {
                    format!("{}/job/{}", run.html_url, job.id)
                } else {
                    job.html_url.clone()
                }),
                _ => None,
            }
        } else {
            None
        };
        // Fall back to the run page (also when no job is selected).
        let url = url.or_else(|| self.selected_run().map(|r| r.html_url.clone()));
        match url {
            // A dispatch GitHub hasn't registered has no page yet, and an empty
            // URL would open nothing at all.
            Some(url) if url.is_empty() => {
                self.set_status("That run hasn't appeared on GitHub yet", true);
            }
            Some(url) => self.pending.push(Command::OpenUrl(url)),
            None => {}
        }
    }

    fn open_logs(&mut self) {
        self.flush_jobs_fetch();
        let Some((job_id, job_name, running)) = self
            .selected_job()
            .map(|j| (j.id, j.name.clone(), j.is_running()))
        else {
            self.set_status("No job selected (jobs still loading?)", true);
            return;
        };
        let repo = match self.selected_run() {
            Some(r) => r.repository.full_name.clone(),
            None => return,
        };
        self.state.record(&repo);
        if running {
            // Text logs 404 until the job completes; show the live step view
            // instead (auto-switches to full logs on completion).
            self.logs = None;
            self.steps_view = Some(StepsView { job_id, job_name, repo, cursor: 0 });
            self.mode = Mode::Logs;
            self.status_msg = None;
        } else {
            let title = format!("{repo} — {job_name}");
            // Serve cached logs instantly; completed-job logs never change.
            if let Some(text) = self.logs_cache.get(&job_id) {
                let mut lv = LogsView::new(title, text);
                let failed = self.selected_job().is_some_and(|j| matches!(j.conclusion.as_deref(), Some("failure") | Some("timed_out")));
                if failed {
                    lv.preview_only = true;
                    lv.recompute_visible();
                }
                self.logs = Some(lv);
                self.steps_view = None;
                self.mode = Mode::Logs;
                self.status_msg = None;
            } else {
                self.pending_open_log_id = Some(job_id);
                self.set_status("Fetching logs…", false);
                self.pending.push(Command::FetchLogs { repo, job_id, title });
            }
        }
    }

    pub fn cycle_job(&mut self, delta: i32) {
        list_move(&mut self.jobs_state, self.jobs.len(), delta);
    }

    fn confirm_cancel(&mut self) {
        let Some(run) = self.selected_run() else { return };
        if !matches!(run.state(), RunState::Running | RunState::Queued) {
            self.set_status("Run is not active — nothing to cancel", true);
            return;
        }
        let action = PendingAction::Cancel {
            repo: run.repository.full_name.clone(),
            run_id: run.id,
            label: format!("{} #{}", run.workflow_name(), run.run_number),
        };
        self.ask(action);
    }

    fn confirm_rerun(&mut self, failed_only: bool) {
        let Some(run) = self.selected_run() else { return };
        let label = format!("{} #{}", run.workflow_name(), run.run_number);
        let repo = run.repository.full_name.clone();
        let run_id = run.id;
        self.ask(if failed_only {
            PendingAction::RerunFailed { repo, run_id, label }
        } else {
            PendingAction::Rerun { repo, run_id, label }
        });
    }

    /// Re-run just the selected job (requires a job to be selected).
    fn confirm_rerun_job(&mut self) {
        let Some(repo) = self.selected_run().map(|r| r.repository.full_name.clone()) else {
            return;
        };
        let Some((job_id, label)) = self.selected_job().map(|j| (j.id, j.name.clone())) else {
            self.set_status("Select a job first (Tab to focus Jobs)", true);
            return;
        };
        self.ask(PendingAction::RerunJob { repo, job_id, label });
    }

    /// Approve a run that's held for approval. Only runs actually awaiting
    /// approval offer this. We fetch the run's pending deployments: if any
    /// environment gates it, open the review picker; if not, it's a fork-PR
    /// approval and we fall back to a simple confirm (handled when the empty
    /// list arrives).
    fn confirm_approve(&mut self) {
        let Some(run) = self.selected_run() else { return };
        if !run.needs_approval() {
            self.set_status("Run is not awaiting approval", true);
            return;
        }
        let (repo, run_id) = (run.repository.full_name.clone(), run.id);
        self.approval = Some(ApprovalView {
            repo: repo.clone(),
            run_id,
            items: Vec::new(),
            selected: HashSet::new(),
            state: ListState::default(),
            loaded: false,
            comment: String::new(),
            editing_comment: false,
        });
        self.mode = Mode::Approval;
        self.pending.push(Command::FetchPendingDeployments { repo, run_id });
    }

    fn key_approval(&mut self, key: KeyEvent) {
        // Comment edit sub-mode: keystrokes edit the review comment.
        if self.approval.as_ref().is_some_and(|a| a.editing_comment) {
            let av = self.approval.as_mut().unwrap();
            match key.code {
                KeyCode::Esc | KeyCode::Enter => av.editing_comment = false,
                KeyCode::Backspace => {
                    av.comment.pop();
                }
                KeyCode::Char(c) => av.comment.push(c),
                _ => {}
            }
            return;
        }
        let loaded = self.approval.as_ref().is_some_and(|a| a.loaded);
        match key.code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('q') => {
                self.approval = None;
                self.mode = Mode::Normal;
            }
            _ if !loaded => {}
            KeyCode::Char('j') | KeyCode::Down => {
                if let Some(av) = &mut self.approval {
                    list_move(&mut av.state, av.items.len(), 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if let Some(av) = &mut self.approval {
                    list_move(&mut av.state, av.items.len(), -1);
                }
            }
            KeyCode::Char('g') | KeyCode::Home => {
                if let Some(av) = &mut self.approval {
                    list_jump(&mut av.state, av.items.len(), true);
                }
            }
            KeyCode::Char('G') | KeyCode::End => {
                if let Some(av) = &mut self.approval {
                    list_jump(&mut av.state, av.items.len(), false);
                }
            }
            // Toggle the highlighted environment (only if the user can approve it).
            KeyCode::Char(' ') => {
                let mut denied = false;
                if let Some(av) = &mut self.approval {
                    if let Some(i) = av.state.selected() {
                        if av.can_approve(i) {
                            if !av.selected.remove(&i) {
                                av.selected.insert(i);
                            }
                        } else {
                            denied = true;
                        }
                    }
                }
                if denied {
                    self.set_status("You can't review that environment", true);
                }
            }
            KeyCode::Char('c') => {
                if let Some(av) = &mut self.approval {
                    av.editing_comment = true;
                }
            }
            // Approve / reject the selected environments.
            KeyCode::Enter | KeyCode::Char('y') => self.submit_review(true),
            KeyCode::Char('x') | KeyCode::Char('r') | KeyCode::Char('R') => self.submit_review(false),
            _ => {}
        }
    }

    /// Submit the chosen environments for approval (or rejection).
    fn submit_review(&mut self, approve: bool) {
        let Some(av) = &self.approval else { return };
        let env_ids = av.chosen_ids();
        if env_ids.is_empty() {
            self.set_status("Select at least one environment you can review", true);
            return;
        }
        let (repo, run_id, comment) = (av.repo.clone(), av.run_id, av.comment.clone());
        self.pending.push(Command::ReviewDeployments { repo, run_id, env_ids, approve, comment });
        self.approval = None;
        self.mode = Mode::Normal;
        self.set_status(
            if approve { "Approving deployment…" } else { "Rejecting deployment…" },
            false,
        );
    }

    /// Open the branch/tag picker for the dispatch ref field.
    fn open_ref_picker(&mut self) {
        let Some(d) = &self.dispatch else { return };
        let repo = d.repo.clone();
        self.ref_picker = Some(RefPicker {
            repo: repo.clone(),
            items: Vec::new(),
            view: Vec::new(),
            state: ListState::default(),
            filter: String::new(),
            loaded: false,
        });
        self.mode = Mode::RefPicker;
        self.pending.push(Command::FetchRefs { repo });
    }

    fn key_ref_picker(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.ref_picker = None;
                self.mode = Mode::Dispatch;
            }
            KeyCode::Down => {
                if let Some(rp) = &mut self.ref_picker {
                    list_move(&mut rp.state, rp.view.len(), 1);
                }
            }
            KeyCode::Up => {
                if let Some(rp) = &mut self.ref_picker {
                    list_move(&mut rp.state, rp.view.len(), -1);
                }
            }
            KeyCode::Enter => {
                let picked = self
                    .ref_picker
                    .as_ref()
                    .and_then(|rp| rp.selected_ref().map(|r| r.name.clone()));
                self.ref_picker = None;
                self.mode = Mode::Dispatch;
                if let Some(name) = picked {
                    // Setting a new ref means the workflow's inputs may differ.
                    let changed = match &mut self.dispatch {
                        Some(d) => {
                            d.git_ref = name;
                            d.git_ref != d.fetched_ref
                        }
                        None => false,
                    };
                    if changed {
                        self.refetch_dispatch_inputs();
                    }
                }
            }
            KeyCode::Backspace => {
                let empty = self.ref_picker.as_ref().map(|rp| rp.filter.is_empty()).unwrap_or(true);
                if empty {
                    self.ref_picker = None;
                    self.mode = Mode::Dispatch;
                } else if let Some(rp) = &mut self.ref_picker {
                    rp.filter.pop();
                    rp.recompute();
                }
            }
            KeyCode::Char(c) => {
                if let Some(rp) = &mut self.ref_picker {
                    rp.filter.push(c);
                    rp.recompute();
                }
            }
            _ => {}
        }
    }

    /// Open the failure-annotations view for the selected run (or, when a single
    /// completed job is focused, just that job). Fetches the check-run
    /// annotations for the chosen jobs and shows them as file:line problems.
    fn open_annotations(&mut self) {
        let Some(run) = self.selected_run() else {
            self.set_status("Select a run first", true);
            return;
        };
        let (repo, run_id) = (run.repository.full_name.clone(), run.id);
        let targets = self.annotation_targets();
        if targets.is_empty() {
            self.set_status("No completed jobs to inspect for annotations", true);
            return;
        }
        self.annotations = Some(AnnotationsView {
            repo,
            run_id,
            items: Vec::new(),
            state: ListState::default(),
            loaded: false,
        });
        self.mode = Mode::Annotations;
        self.pending.push(Command::FetchAnnotations { run_id, jobs: targets });
    }

    /// Which jobs to fetch annotations for. A single completed job in focus is
    /// inspected on its own; otherwise we take the run's failed/timed-out jobs
    /// (the "why did it fail" case), falling back to every completed job so a
    /// warning-only run still surfaces something. Running jobs have no check-run
    /// yet and are always skipped.
    pub(crate) fn annotation_targets(&self) -> Vec<AnnJob> {
        let mk = |j: &Job| AnnJob {
            job_id: j.id,
            job_name: j.name.clone(),
            check_run_url: j.check_run_url.clone(),
        };
        let inspectable = |j: &&Job| !j.is_running() && !j.check_run_url.is_empty();

        if self.focus == Focus::Jobs {
            if let Some(j) = self.selected_job().filter(|j| inspectable(j)) {
                return vec![mk(j)];
            }
        }
        let completed: Vec<&Job> = self.jobs.iter().filter(inspectable).collect();
        let failed: Vec<&Job> = completed
            .iter()
            .copied()
            .filter(|j| matches!(j.conclusion.as_deref(), Some("failure") | Some("timed_out")))
            .collect();
        let chosen = if failed.is_empty() { completed } else { failed };
        chosen.into_iter().map(mk).collect()
    }

    fn key_annotations(&mut self, key: KeyEvent) {
        let loaded = self.annotations.as_ref().is_some_and(|a| a.loaded);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Left => {
                self.annotations = None;
                self.mode = Mode::Normal;
            }
            _ if !loaded => {}
            KeyCode::Char('j') | KeyCode::Down => {
                if let Some(a) = &mut self.annotations {
                    list_move(&mut a.state, a.items.len(), 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if let Some(a) = &mut self.annotations {
                    list_move(&mut a.state, a.items.len(), -1);
                }
            }
            KeyCode::Char('g') | KeyCode::Home => {
                if let Some(a) = &mut self.annotations {
                    list_jump(&mut a.state, a.items.len(), true);
                }
            }
            KeyCode::Char('G') | KeyCode::End => {
                if let Some(a) = &mut self.annotations {
                    list_jump(&mut a.state, a.items.len(), false);
                }
            }
            // Jump into that job's logs, pre-searched for the annotation.
            KeyCode::Enter | KeyCode::Char('l') => self.jump_to_annotation_log(),
            KeyCode::Char('o') => self.open_annotation_in_browser(),
            _ => {}
        }
    }

    /// Open the selected annotation's job logs, pre-searched for its message so
    /// the cursor lands on (or near) the offending line.
    fn jump_to_annotation_log(&mut self) {
        let Some(av) = &self.annotations else { return };
        let Some(item) = av.selected() else { return };
        let (job_id, job_name, search) =
            (item.job_id, item.job_name.clone(), item.summary().to_string());
        let repo = av.repo.clone();
        self.annotations = None;
        self.open_logs_with_search(repo, job_id, job_name, search);
    }

    /// Show a completed job's logs with an initial in-log search applied. Serves
    /// the cache instantly when present, else fetches (the pending search is
    /// applied when the text arrives).
    fn open_logs_with_search(
        &mut self,
        repo: String,
        job_id: u64,
        job_name: String,
        search: String,
    ) {
        let title = format!("{repo} — {job_name}");
        if let Some(text) = self.logs_cache.get(&job_id) {
            let mut lv = LogsView::new(title, text);
            lv.search = search;
            lv.update_search();
            self.logs = Some(lv);
            self.steps_view = None;
            self.mode = Mode::Logs;
            self.status_msg = None;
        } else {
            self.pending_open_log_id = Some(job_id);
            self.pending_log_search = Some(search);
            self.set_status("Fetching logs…", false);
            self.pending.push(Command::FetchLogs { repo, job_id, title });
        }
    }

    /// Open the github.com page for the selected annotation's job (else the run).
    fn open_annotation_in_browser(&mut self) {
        let Some(job_id) = self.annotations.as_ref().and_then(|a| a.selected()).map(|i| i.job_id)
        else {
            return;
        };
        let run_url = self.selected_run().map(|r| r.html_url.clone());
        let url = self
            .jobs
            .iter()
            .find(|j| j.id == job_id)
            .map(|j| {
                if j.html_url.is_empty() {
                    run_url.as_ref().map(|u| format!("{u}/job/{job_id}")).unwrap_or_default()
                } else {
                    j.html_url.clone()
                }
            })
            .filter(|u| !u.is_empty())
            .or(run_url);
        if let Some(url) = url {
            self.pending.push(Command::OpenUrl(url));
        }
    }

    fn open_artifacts(&mut self) {
        let Some(run) = self.selected_run() else {
            self.set_status("Select a run first", true);
            return;
        };
        let (repo, run_id) = (run.repository.full_name.clone(), run.id);
        self.artifacts = Some(ArtifactsView {
            repo: repo.clone(),
            run_id,
            items: Vec::new(),
            state: ListState::default(),
            loaded: false,
        });
        self.mode = Mode::Artifacts;
        self.pending.push(Command::FetchArtifacts { repo, run_id });
    }

    /// The repo a dispatch targets, and the ref to pre-fill: the sidebar's repo
    /// when it holds focus or scopes the list, else the selected run's. Going
    /// through the sidebar is what lets you dispatch in a repo with no runs
    /// loaded at all.
    fn dispatch_target(&self) -> Option<(String, String)> {
        let from_pane = match (self.focus, self.selected_run()) {
            (Focus::Repos, _) => self.repos.selected_repo(),
            // Nothing selected — a scope on a repo with no runs still targets it.
            (_, None) => self.repos.scope(),
            _ => None,
        };
        if let Some(repo) = from_pane {
            let git_ref = self.latest_branch(repo).unwrap_or_else(|| "main".into());
            return Some((repo.to_string(), git_ref));
        }
        let run = self.selected_run()?;
        Some((
            run.repository.full_name.clone(),
            run.head_branch.clone().unwrap_or_else(|| "main".into()),
        ))
    }

    /// The branch of a repo's most recent run, if we have seen one.
    fn latest_branch(&self, repo: &str) -> Option<String> {
        self.runs
            .iter()
            .filter(|r| r.repository.full_name == repo)
            .max_by_key(|r| r.last_activity())
            .and_then(|r| r.head_branch.clone())
    }

    fn open_dispatch(&mut self) {
        let Some((repo, default_branch)) = self.dispatch_target() else {
            self.set_status("Select a run or a repo first", true);
            return;
        };
        self.state.record(&repo);
        self.dispatch = Some(DispatchState {
            repo: repo.clone(),
            workflows: Vec::new(),
            wf_state: ListState::default(),
            stage: DispatchStage::SelectWorkflow,
            git_ref: default_branch,
            fetched_ref: String::new(),
            workflow_id: 0,
            workflow_path: String::new(),
            fields: Vec::new(),
            loaded: false,
            dispatchable: true,
            field_idx: 0,
        });
        self.mode = Mode::Dispatch;
        self.pending.push(Command::FetchWorkflows { repo });
    }

    /// Open the self-hosted runners view. Fetches runners for the orgs seen
    /// across loaded runs (merged with the user's org memberships by the
    /// worker) and for every watched repo.
    pub(super) fn open_runners(&mut self) {
        self.runners = Some(RunnersView::loading());
        self.mode = Mode::Runners;
        self.fetch_runners();
    }

    fn fetch_runners(&mut self) {
        let repos = self.repos.known().to_vec();
        self.pending.push(Command::FetchRunners { orgs: self.candidate_orgs(), repos });
    }

    fn close_runners(&mut self) {
        self.runners = None;
        self.mode = Mode::Normal;
    }

    fn key_runners(&mut self, key: KeyEvent) {
        // Move several runners at a time for paging keys.
        const PAGE: i32 = 10;
        match key.code {
            // Esc/← back out of the detail pane first, then close the view; `q`
            // always closes the whole view.
            KeyCode::Char('q') => self.close_runners(),
            // A filter tab takes you back to the runs it filters.
            KeyCode::Char(c @ '1'..='5') => {
                self.close_runners();
                self.set_filter(Filter::ALL[c as usize - '1' as usize]);
            }
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left => {
                if self.runners.as_ref().is_some_and(|rv| rv.detail_open) {
                    if let Some(rv) = &mut self.runners {
                        rv.detail_open = false;
                    }
                } else {
                    self.close_runners();
                }
            }
            // Open the detail pane for the selected runner (in-app).
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                if let Some(rv) = &mut self.runners {
                    if rv.selected_runner().is_some() {
                        rv.detail_open = true;
                    }
                }
            }
            // Re-fetch (a runner may have come online / gone busy).
            KeyCode::Char('r') => {
                if let Some(rv) = &mut self.runners {
                    rv.loaded = false;
                }
                self.fetch_runners();
            }
            // Open the runner settings page of the org or repo the selected
            // runner is registered to.
            KeyCode::Char('o') => {
                let url = match self.runners.as_ref().and_then(|rv| rv.selected_runner()) {
                    Some(RunnerRow::Runner { home, .. }) => Some(home.settings_url()),
                    _ => None,
                };
                if let Some(url) = url {
                    self.pending.push(Command::OpenUrl(url));
                }
            }
            KeyCode::Char('j') | KeyCode::Down => self.runners_move(1),
            KeyCode::Char('k') | KeyCode::Up => self.runners_move(-1),
            KeyCode::PageDown => self.runners_move(PAGE),
            KeyCode::PageUp => self.runners_move(-PAGE),
            KeyCode::Char('g') | KeyCode::Home => {
                if let Some(rv) = &mut self.runners {
                    rv.jump(true);
                }
            }
            KeyCode::Char('G') | KeyCode::End => {
                if let Some(rv) = &mut self.runners {
                    rv.jump(false);
                }
            }
            _ => {}
        }
    }

    fn runners_move(&mut self, delta: i32) {
        if let Some(rv) = &mut self.runners {
            rv.move_sel(delta);
        }
    }

    /// Open the duration chart for the selected run's workflow. Durations only
    /// compare within one workflow, so the run under the cursor aims it.
    pub(super) fn open_timing(&mut self) {
        let Some(run) = self.selected_run() else {
            self.set_status("Select a run - the chart follows its workflow", true);
            return;
        };
        if run.workflow_id == 0 {
            self.set_status("GitHub hasn't registered that run's workflow yet", true);
            return;
        }
        let repo = run.repository.full_name.clone();
        let (workflow_id, name) = (run.workflow_id, run.workflow_name().to_string());
        self.timing = Some(TimingView::new(repo.clone(), workflow_id, name));
        self.mode = Mode::Timing;
        // Show what we already read while the conditional refetch goes out: it
        // comes back 304 for a workflow we have seen, with no runs attached.
        self.fill_timing(workflow_id);
        self.state.record(&repo);
        self.pending.push(Command::FetchWorkflowRuns { repo, workflow_id });
    }

    fn close_timing(&mut self) {
        self.timing = None;
        self.mode = Mode::Normal;
    }

    fn key_timing(&mut self, key: KeyEvent) {
        // A paging key crosses the chart in chunks.
        const PAGE: i32 = 10;
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('w') | KeyCode::Esc | KeyCode::Backspace => {
                self.close_timing()
            }
            // A filter tab takes you back to the runs it filters.
            KeyCode::Char(c @ '1'..='5') => {
                self.close_timing();
                self.set_filter(Filter::ALL[c as usize - '1' as usize]);
            }
            // The chart runs left to right, so the horizontal keys walk it - and
            // so do the list keys this app trains your hands on.
            KeyCode::Char('l') | KeyCode::Char('j') | KeyCode::Right | KeyCode::Down => {
                self.timing_move(1)
            }
            KeyCode::Char('h') | KeyCode::Char('k') | KeyCode::Left | KeyCode::Up => {
                self.timing_move(-1)
            }
            KeyCode::PageDown => self.timing_move(PAGE),
            KeyCode::PageUp => self.timing_move(-PAGE),
            KeyCode::Char('g') | KeyCode::Home => self.timing_jump(true),
            KeyCode::Char('G') | KeyCode::End => self.timing_jump(false),
            // Back to that run in the list, where everything else about it is.
            KeyCode::Enter => self.timing_jump_to_run(),
            KeyCode::Char('o') => {
                let url = self
                    .timing
                    .as_ref()
                    .and_then(|tv| tv.selected())
                    .map(|p| p.url.clone())
                    .filter(|u| !u.is_empty());
                if let Some(url) = url {
                    self.pending.push(Command::OpenUrl(url));
                }
            }
            KeyCode::Char('[') => self.step_timing_workflow(-1),
            KeyCode::Char(']') => self.step_timing_workflow(1),
            // Re-read the history (a run may have finished since).
            KeyCode::Char('r') => {
                if let Some(tv) = &mut self.timing {
                    let (repo, workflow_id) = (tv.repo.clone(), tv.workflow_id);
                    self.pending.push(Command::FetchWorkflowRuns { repo, workflow_id });
                }
            }
            _ => {}
        }
    }

    fn timing_move(&mut self, delta: i32) {
        if let Some(tv) = &mut self.timing {
            tv.move_cursor(delta);
        }
    }

    fn timing_jump(&mut self, oldest: bool) {
        if let Some(tv) = &mut self.timing {
            tv.jump(oldest);
        }
    }

    /// Leave the chart with the runs cursor on the run under it. A run older
    /// than the list holds has nowhere to land, so say so rather than putting
    /// the cursor somewhere arbitrary.
    fn timing_jump_to_run(&mut self) {
        let Some(p) = self.timing.as_ref().and_then(|tv| tv.selected()) else {
            return;
        };
        let (id, number) = (p.run_id, p.number);
        if !self.runs.iter().any(|r| r.id == id) {
            self.set_status(
                format!("Run #{number} isn't in the loaded list - o opens it on GitHub"),
                true,
            );
            return;
        }
        self.close_timing();
        // A filter it doesn't match would leave the cursor nowhere to land.
        if !self.view.iter().any(|&i| self.runs[i].id == id) {
            self.filter = Filter::All;
        }
        self.cursor_hold = CursorHold::PickedRun;
        self.recompute_view_keeping(Some(id));
        self.focus = Focus::Runs;
    }

    /// Move to the repo's previous/next workflow. The listing is fetched only
    /// when this is first asked for - most visits never leave the workflow they
    /// opened on, and unlike the runs it is not a conditional request.
    pub(crate) fn step_timing_workflow(&mut self, delta: i32) {
        let Some(tv) = &mut self.timing else { return };
        if tv.workflows.is_empty() {
            tv.pending_step = Some(delta);
            let repo = tv.repo.clone();
            self.pending.push(Command::FetchWorkflows { repo });
            self.set_status("Loading workflows...", false);
            return;
        }
        let at = tv.workflows.iter().position(|w| w.id == tv.workflow_id).unwrap_or(0);
        let n = tv.workflows.len() as i32;
        let to = (at as i32 + delta).rem_euclid(n) as usize;
        let (id, name) = (tv.workflows[to].id, tv.workflows[to].name.clone());
        if id == tv.workflow_id {
            return; // the only workflow there is
        }
        let repo = tv.repo.clone();
        tv.retarget(id, name);
        self.fill_timing(id);
        self.pending.push(Command::FetchWorkflowRuns { repo, workflow_id: id });
    }

    pub(crate) fn submit_dispatch(&mut self) {
        let Some(d) = &self.dispatch else { return };
        if !d.loaded {
            return; // still fetching the form
        }
        if !d.dispatchable {
            self.set_status("This workflow has no workflow_dispatch trigger", true);
            return;
        }
        if d.git_ref.trim().is_empty() {
            self.set_status("A ref (branch/tag/sha) is required", true);
            return;
        }
        // Required text fields must be filled.
        if let Some(missing) = d.fields.iter().find(|f| {
            f.required
                && matches!(&f.kind, FieldKind::Text { value, .. } if value.trim().is_empty())
        }) {
            self.set_status(format!("Input '{}' is required", missing.name), true);
            return;
        }
        let inputs: HashMap<String, String> = d
            .fields
            .iter()
            .filter_map(|f| {
                let v = f.value();
                // Omit empty optional text so the workflow default applies.
                if v.is_empty() && !f.required {
                    None
                } else {
                    Some((f.name.clone(), v))
                }
            })
            .collect();
        let repo = d.repo.clone();
        let workflow_id = d.workflow_id;
        let git_ref = d.git_ref.clone();
        let workflow_name = d
            .workflows
            .iter()
            .find(|w| w.id == workflow_id)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| "workflow".to_string());
        // Show the run immediately as active, before GitHub registers it.
        let placeholder_id = self.push_dispatch_placeholder(&repo, workflow_id, &workflow_name, &git_ref);
        self.pending.push(Command::Dispatch {
            repo,
            workflow_id,
            git_ref,
            inputs,
            placeholder_id,
        });
        self.dispatch = None;
        self.mode = Mode::Normal;
        self.set_status("Dispatching workflow…", false);
    }
}
