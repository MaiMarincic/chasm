//! What normal mode's keys do beyond the prefix's commands: stepping
//! through worktrees, agents and machines, scrolling half a page, sizing
//! the sidebar, and closing all a worktree has open.

use std::collections::HashSet;

use chasm_client::View;
use chasm_model::{SessionId, TerminalId};
use chasm_protocol::layout::Binding;
use chasm_protocol::{SessionStatus, WorktreeRef};
use gpui::{App, Context, SharedString, Window};

use super::{PendingSheet, Root, Shell, WindowEvent};
use crate::actions::focus::FocusOp;
use crate::hosts::{HostId, HostRegistry, Hosted};
use crate::palette::AgentItem;
use crate::prefix::Cmd;
use crate::sidebar::close::Closing;
use crate::sidebar::model::AgentRow;
use crate::sidebar::traversal::Key;
use crate::sidebar::{self, SidebarEvent};
use crate::workspace::Selection;

/// How much of its height a chat scrolls by half a page.
const HALF: f32 = 0.5;

/// What closing a worktree closes, its folder staying, as the user was
/// asked about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorktreeClosing {
    /// Its agents, each with whether it is stopped at what it does.
    agents: Vec<(SessionId, bool)>,
    /// The shells in its tabs and in none.
    shells: Vec<TerminalId>,
}

/// The place after `at` of `n`, or before it, wrapping. From nowhere, the
/// first one or the last.
pub(super) fn step_to(at: Option<usize>, n: usize, forward: bool) -> Option<usize> {
    Some(match at {
        _ if n == 0 => return None,
        Some(at) if forward => (at + 1) % n,
        Some(at) => (at + n - 1) % n,
        None if forward => 0,
        None => n - 1,
    })
}

/// The agent after the line that shows, or before it, wrapping. `stops`
/// are every line in order, and `at` the one in view, which may be no
/// agent's.
pub(super) fn step_agent<T: Clone>(
    stops: &[T],
    at: Option<usize>,
    forward: bool,
    is_agent: impl Fn(&T) -> bool,
) -> Option<T> {
    let n = stops.len();
    let mut next = step_to(at, n, forward)?;
    for _ in 0..n {
        if is_agent(&stops[next]) {
            return Some(stops[next].clone());
        }
        next = step_to(Some(next), n, forward)?;
    }
    None
}

impl Shell {
    fn many_machines(&self, cx: &App) -> bool {
        HostRegistry::try_global(cx).is_some_and(|r| r.read(cx).is_multi_host())
    }

    /// The worktrees whose branch rows show in the sidebar, in order.
    pub(super) fn worktrees_listed(&self, cx: &App) -> Vec<WorktreeRef> {
        self.focus_model(cx).shown_worktrees().cloned().collect()
    }

    /// Shows the worktree after the one in view, or before it, as a click on
    /// its branch row does.
    pub(super) fn step_worktree(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.many_machines(cx) {
            cx.emit(WindowEvent::StepWorktree { forward });
            return;
        }
        let listed = self.worktrees_listed(cx);
        let here = self.selected_worktree();
        let at = listed.iter().position(|w| Some(w) == here.as_ref());
        if let Some(to) = step_to(at, listed.len(), forward) {
            self.go_to_worktree(listed[to].clone(), cx);
        }
    }

    pub(super) fn go_to_worktree(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.sidebar_event(SidebarEvent::SelectWorktree(worktree.clone()), cx);
        let project = worktree.project.clone();
        let line = sidebar::RevealTarget::Worktree(worktree);
        self.reveal_in_project(sidebar::Reveal::of(line).under(project), cx);
    }

    /// Shows the agent after the line in view, or before it.
    pub(super) fn step_agent(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.many_machines(cx) {
            cx.emit(WindowEvent::StepAgent { forward });
            return;
        }
        let (stops, at) = self.agent_stops(cx);
        let next = step_agent(&stops, at, forward, |s| matches!(s, Selection::Agent(_)));
        if let Some(selection) = next {
            self.sidebar_event(SidebarEvent::Select(selection), cx);
            self.reveal_line(selection, cx);
        }
    }

    /// What every line of the sidebar selects, and which of them is in view.
    pub(super) fn agent_stops(&self, cx: &App) -> (Vec<Selection>, Option<usize>) {
        let focus = self.focus_model(cx);
        let stops: Vec<Selection> = focus.stops().map(|l| l.selection()).collect();
        let at = self.selected().and_then(|s| {
            (focus.stops().position(|l| l.shows(s)))
                .or_else(|| stops.iter().position(|stop| *stop == s))
        });
        (stops, at)
    }

    /// Every connected machine's agents, those that need the user first, as
    /// the next-attention key visits them, then those at work.
    pub(super) fn agent_items(&self, cx: &App) -> Vec<AgentItem> {
        let mut items: Vec<((u8, Option<Key>), AgentItem)> = Vec::new();
        for machine in self.machines(cx) {
            for row in machine.model.agents().filter(|a| !a.archived()) {
                let key = Key::of(row);
                let rank = match key {
                    Some(_) => 0,
                    None if row.status == (SessionStatus::Working {}) => 1,
                    None => 2,
                };
                let place = machine.model.place(row).map_or_else(
                    || crate::paths::tilde(&row.cwd),
                    |(project, _, at)| match at == project {
                        true => at,
                        false => format!("{project} › {at}"),
                    },
                );
                let place = match &machine.name {
                    Some(name) => format!("{place} · {name}"),
                    None => place,
                };
                items.push((
                    (rank, key),
                    AgentItem {
                        host: machine.host.clone(),
                        opens: Selection::Agent(row.id),
                        name: sidebar::model::agent_name(Some(row)),
                        status: sidebar::status_label(Some(row), true, None).text,
                        waits: matches!(key, Some(Key::NeedsYou(..))),
                        place,
                    },
                ));
            }
        }
        // Those without a key stay in the sidebar's order.
        items.sort_by_key(|(rank, _)| *rank);
        items.into_iter().map(|(_, item)| item).collect()
    }

    /// Scrolls the terminal that has the keys half a page, else the chat in
    /// view.
    pub(super) fn half_page(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        use chasm_terminal_view::Scroll;
        let scroll = match down {
            true => Scroll::HalfDown,
            false => Scroll::HalfUp,
        };
        if window.is_action_available(&scroll, cx) {
            return window.dispatch_action(Box::new(scroll), cx);
        }
        let chat = (self.popup.is_none())
            .then(|| self.command_chat(cx).ok().cloned())
            .flatten();
        if let Some(chat) = chat {
            chat.update(cx, |chat, cx| chat.scroll_transcript(HALF, down, cx));
        }
    }

    /// Widens the sidebar a step, or narrows it, to be stored.
    pub(super) fn size_sidebar(
        &mut self,
        wider: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_sidebar(window, cx);
        let size = self.sidebar_size.step(wider);
        if size != self.sidebar_size {
            self.sidebar_size = size;
            self.display_dirty = true;
            self.save_display_state(cx);
            cx.notify();
        }
    }

    /// The folder the selected pane is in: the one its shell reports, or the
    /// agent's.
    pub(super) fn folder_in_view(&self) -> Result<String, &'static str> {
        let folder = match self.leaf_in_view() {
            Some(Selection::Terminal(id)) => (self.model.shell(id))
                .map(|s| s.cwd.clone().unwrap_or_else(|| s.worktree.path.clone())),
            Some(Selection::Agent(id)) => self.model.agent(id).map(|a| a.cwd.clone()),
            _ => None,
        };
        folder
            .or_else(|| self.selected_worktree().map(|w| w.path))
            .ok_or("No chat or terminal is shown.")
    }

    /// What closing `worktree` closes now, and the lines that say so: what it
    /// is, then what of it is still going on. `None` if it has nothing open.
    fn worktree_closing(
        &self,
        worktree: &WorktreeRef,
        cx: &App,
    ) -> Option<(WorktreeClosing, Vec<String>)> {
        let (_, group) = self.model.worktree(worktree)?;
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        // Its tabs can show an agent that works elsewhere.
        let in_tabs = (view.and_then(|v| v.layouts.get(worktree)).into_iter())
            .flat_map(|layout| &layout.windows)
            .flat_map(|window| window.root.leaves())
            .filter_map(|(_, binding)| match binding {
                Binding::Agent { session } => self.model.agent(*session),
                Binding::Terminal { .. } => None,
            });
        let mut seen = HashSet::new();
        let rows: Vec<&AgentRow> = (group.agents.iter().chain(in_tabs))
            .filter(|a| !a.archived() && seen.insert(a.id))
            .collect();
        let closing = Closing::of(&self.model, view, &rows, |w| w == worktree);
        let closes = format!("Closes {}.", closing.summary()?);
        let blocker =
            |row: &AgentRow| sidebar::menu::archive_blocker(row, self.menu_ctx(row.id, cx).sending);
        let starting = (rows.iter())
            .filter(|row| blocker(row).is_some())
            .filter(|row| row.status != (SessionStatus::Working {}) && Key::of(row).is_none())
            .count();
        let agents = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("1 agent {one}.")),
            n => Some(format!("{n} agents {many}.")),
        };
        let ends = [
            Some(closes),
            closing.interrupts().map(|what| format!("{what}.")),
            agents(
                starting,
                "has a prompt on its way",
                "have a prompt on its way",
            ),
            agents(
                closing.queued,
                "has a prompt queued, which stays as a draft",
                "have prompts queued, which stay as drafts",
            ),
            match closing.running.as_slice() {
                [] => None,
                [one] => Some(format!("{one} is still running.")),
                many => Some(format!("{} are still running.", many.join(", "))),
            },
        ];
        let plan = closing.plan;
        let shells = plan.tab_terminals.into_iter().chain(plan.shells);
        let what = WorktreeClosing {
            agents: (rows.iter())
                .map(|row| (row.id, blocker(row).is_some()))
                .collect(),
            shells: shells.map(|(id, _)| id).collect(),
        };
        let open = !what.agents.is_empty() || !what.shells.is_empty();
        open.then(|| (what, ends.into_iter().flatten().collect()))
    }

    /// The worktree that closing acts on: the one in view. An automation is
    /// in none, though its project's main worktree is selected for it.
    fn worktree_to_close(&self) -> Option<WorktreeRef> {
        let automation = matches!(self.loose, Some(Selection::Automation { .. }));
        self.selected_worktree().filter(|_| !automation)
    }

    /// Why the selected worktree can't be closed.
    pub(super) fn close_worktree_blocked(&self, cx: &App) -> Option<SharedString> {
        let Some(worktree) = self.worktree_to_close() else {
            return Some("No worktree is selected to close.".into());
        };
        (self.worktree_closing(&worktree, cx).is_none())
            .then(|| "The worktree has nothing open to close.".into())
    }

    /// Asks to close what the selected worktree has open: it always asks, as
    /// it may be many agents and shells at once.
    pub(super) fn ask_to_close_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree_to_close() else {
            return;
        };
        let Some((closing, ends)) = self.worktree_closing(&worktree, cx) else {
            return;
        };
        // Worktrees of several projects can be on a branch of one name.
        let name = (self.model.worktree(&worktree)).map_or_else(
            || crate::paths::tilde(&worktree.path),
            |(project, group)| match group.label == project.name {
                true => group.label.clone(),
                false => format!("{} in {}", group.label, project.name),
            },
        );
        self.pending_sheet = Some(PendingSheet::CloseWorktree {
            closing,
            name,
            ends,
        });
        cx.notify();
    }

    /// Archives the agents and ends the shells the user was asked about.
    /// That takes their panes out of their tabs, and the tabs with the last
    /// of them. An agent that began to work since is left to its work.
    pub(super) fn close_worktree(&mut self, closing: WorktreeClosing, cx: &mut Context<Self>) {
        if !self.lists_current(cx) {
            return self.hint(super::commands::CHASMD_AWAY, cx);
        }
        self.notice = None;
        let agents: Vec<_> = (closing.agents.into_iter())
            .map(|(id, stops)| {
                let op = match stops {
                    true => FocusOp::ArchiveNow,
                    false => FocusOp::Archive,
                };
                (id, sidebar::model::agent_name(self.model.agent(id)), op)
            })
            .collect();
        if !agents.is_empty() {
            (self.actions).update(cx, |actions, cx| actions.focus_each(agents, cx));
        }
        for shell in closing.shells {
            self.close_shell(shell, cx);
        }
    }

    /// Runs one of this module's commands, if `cmd` is one, once
    /// [`Self::blocked`] let it.
    pub(super) fn run_normal_cmd(&mut self, cmd: Cmd, cx: &mut Context<Self>) -> bool {
        match cmd {
            Cmd::StepWorktree { forward } => self.step_worktree(forward, cx),
            Cmd::StepAgent { forward } => self.step_agent(forward, cx),
            Cmd::StepMachine { forward } => cx.emit(WindowEvent::StepMachine { forward }),
            Cmd::ShowAllProjects => self.set_focused(false, cx),
            Cmd::CloseWorktree => self.ask_to_close_worktree(cx),
            Cmd::CopyFolder => {
                if let Ok(folder) = self.folder_in_view() {
                    self.copy(folder, cx);
                }
            }
            _ => return false,
        }
        true
    }
}

impl Root {
    /// Every machine the sidebar lists, in order.
    fn hosts_listed(&self, cx: &App) -> Vec<HostId> {
        let hosts = HostRegistry::try_global(cx)
            .map_or_else(|| vec![HostId::Local], |r| r.read(cx).host_ids());
        (hosts.into_iter())
            .filter(|host| self.shell_for(host).is_some())
            .collect()
    }

    /// Those whose lines it shows.
    fn open_hosts(&self, cx: &App) -> Vec<HostId> {
        let mut hosts = self.hosts_listed(cx);
        hosts.retain(|host| !self.collapsed_hosts.contains(host));
        hosts
    }

    /// [`Shell::step_worktree`] over every machine the sidebar lists.
    pub(super) fn step_worktree_across_hosts(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed: Vec<_> = (self.open_hosts(cx).into_iter())
            .filter_map(|host| Some((self.shell_for(&host)?.read(cx).worktrees_listed(cx), host)))
            .flat_map(|(worktrees, host)| worktrees.into_iter().map(move |w| (host.clone(), w)))
            .collect();
        let here = (self.active_shell().read(cx).selected_worktree())
            .map(|w| (self.active_host().clone(), w));
        let at = listed.iter().position(|w| Some(w) == here.as_ref());
        if let Some(to) = step_to(at, listed.len(), forward) {
            let (host, worktree) = listed[to].clone();
            self.traversal = None;
            self.activate_host(host, window, cx);
            let shell = self.active_shell().clone();
            shell.update(cx, |s, cx| s.go_to_worktree(worktree, cx));
        }
    }

    /// [`Shell::step_agent`] over every machine the sidebar lists.
    pub(super) fn step_agent_across_hosts(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut flat, mut at) = (Vec::new(), None);
        for host in self.open_hosts(cx) {
            let Some(shell) = self.shell_for(&host) else {
                continue;
            };
            let (stops, here) = shell.read(cx).agent_stops(cx);
            if host == *self.active_host() {
                at = here.map(|here| flat.len() + here);
            }
            let hosted = |stop| Hosted::new(host.clone(), stop);
            flat.extend(stops.into_iter().map(hosted));
        }
        let next = step_agent(&flat, at, forward, |s| {
            matches!(s.value, Selection::Agent(_))
        });
        if let Some(next) = next {
            self.traversal = None;
            self.open_selection(next, window, cx);
        }
    }

    /// Shows the machine after the one in view, or before it, as it was left.
    pub(super) fn step_machine(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hosts = self.hosts_listed(cx);
        let at = hosts.iter().position(|h| h == self.active_host());
        let to = step_to(at, hosts.len(), forward).map(|to| hosts[to].clone());
        match to {
            Some(host) if host != *self.active_host() => {
                self.collapsed_hosts.remove(&host);
                self.activate_host(host.clone(), window, cx);
                self.request_scroll_to_host(host, cx);
                self.traversal = None;
            }
            _ => {
                let shell = self.active_shell().clone();
                shell.update(cx, |s, cx| s.hint("There is no other machine.", cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_wraps_and_starts_at_an_end() {
        assert_eq!(step_to(None, 0, true), None);
        assert_eq!(step_to(None, 3, true), Some(0));
        assert_eq!(step_to(None, 3, false), Some(2));
        assert_eq!(step_to(Some(2), 3, true), Some(0));
        assert_eq!(step_to(Some(0), 3, false), Some(2));
    }

    /// From a terminal's line, the agents around it are next; without any
    /// agent there is nowhere to go.
    #[test]
    fn stepping_through_agents_passes_other_lines() {
        let lines = ["a1", "t1", "a2", "t2"];
        let agent = |l: &&str| l.starts_with('a');
        let step = |at, forward| step_agent(&lines, Some(at), forward, agent);
        assert_eq!(step(1, true), Some("a2"));
        assert_eq!(step(1, false), Some("a1"));
        assert_eq!(step(2, true), Some("a1"));
        assert_eq!(step(0, false), Some("a2"));
        assert_eq!(step_agent(&["t1", "t2"], Some(0), true, agent), None);
        assert_eq!(step_agent(&["a1"], Some(0), true, agent), Some("a1"));
    }
}
