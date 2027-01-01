//! Normal and insert mode, while `keys.modal` is on.
//!
//! In insert mode keys type into the chat or terminal, but for the few that
//! leave it. In normal mode they are commands, those of
//! [`crate::keymap::Keymap::step`] without the prefix key, and nothing is
//! typed. Focus stays where it is in either: the mode only says who gets a
//! key, before any binding or text field hears of it. What has the keys for
//! itself keeps them in both: a sheet, a menu, a page, the changes panel, a
//! field that isn't the message box.
//!
//! The window has one mode, whichever machine it shows.

use std::time::{Duration, Instant};

use chasm_model::SessionId;
use chasm_protocol::SessionStatus;
use chasm_protocol::layout::Node;
use gpui::{Context, InputPreference, KeyContext, Keystroke, KeystrokeEvent, Modifiers, Window};

use super::Shell;
use crate::keymap::{Leader, Step, is_key};
use crate::prefix::{self, Cmd, Held};
use crate::workspace::Selection;

/// How long after a message was sent its agent may take to start on it and
/// still bring normal mode back. A stopped agent is started again first, and
/// a new one may wait for its worktree.
const SENT: Duration = Duration::from_secs(60);

/// Programs that have keys of their own to move between panes, in which
/// `ctrl-h` and its like are typed in insert mode.
const EDITORS: [&str; 5] = ["nvim", "vim", "vi", "view", "vimdiff"];

/// The mode of a window's keys.
#[derive(Default)]
pub(super) struct Modes {
    /// It is insert mode.
    insert: bool,
    /// A sequence's first key was pressed, in normal mode or from insert
    /// mode with Control and Option.
    leader: Option<Leader>,
    /// The mode the popup opened in, which hiding it brings back.
    before_popup: Option<bool>,
    sent: Option<Sent>,
}

/// A message may have been sent: its key was pressed in this agent's chat.
struct Sent {
    /// The chat in view, if it was known.
    session: Option<SessionId>,
    at: Instant,
}

/// Whether `stack` has the context `name`.
fn within(stack: &[KeyContext], name: &str) -> bool {
    stack.iter().any(|c| c.contains(name))
}

/// Whether the keys are where normal mode takes them: in a chat's message
/// box or transcript, a terminal or nowhere in particular. Anything else
/// that has them, as a field or a menu, has a context of its own.
fn takes_from(stack: &[KeyContext]) -> bool {
    const OPEN: [&str; 9] = [
        "Shell",
        "StartPage",
        "Chat",
        "Composer",
        "Completion",
        "NoCompletion",
        "ChipPicked",
        "SelectableText",
        "Terminal",
    ];
    // The message box's field, and what its context says it may do now.
    const IN_COMPOSER: [&str; 3] = ["Editor", "LaunchLocation", "LaunchBase"];
    let open = |name: &str| {
        OPEN.contains(&name) || IN_COMPOSER.contains(&name) && within(stack, "Composer")
    };
    within(stack, "Shell")
        && (stack.iter())
            .flat_map(|c| c.primary().into_iter().chain(c.secondary()))
            .filter(|entry| entry.value.is_none())
            .all(|entry| open(&entry.key))
}

/// Whether it is a modifier by itself, which gpui reports as a key too.
fn is_modifier(key: &str) -> bool {
    matches!(
        key,
        "" | "shift" | "control" | "alt" | "platform" | "function" | "capslock"
    )
}

/// `keystroke` held with Control and Option, without them: the normal mode
/// key it runs from insert mode.
fn chorded(keystroke: &Keystroke) -> Option<Keystroke> {
    let m = keystroke.modifiers;
    (m.control && m.alt && !m.platform && !m.function).then(|| Keystroke {
        key: keystroke.key.clone(),
        modifiers: Modifiers {
            shift: m.shift,
            ..Modifiers::default()
        },
        key_char: None,
    })
}

/// The window `keystroke` picks by its number in either mode: a digit held
/// with Option, also with Control. Some layouts type brackets with Option
/// and a digit, which stay what they are.
fn numbered(keystroke: &Keystroke) -> Option<Cmd> {
    let m = keystroke.modifiers;
    let typed = (keystroke.key_char.as_deref()).filter(|t| *t != keystroke.key);
    let bracket = typed.is_some_and(|t| t.chars().all(|c| c.is_ascii_punctuation()));
    if !m.alt || m.shift || m.platform || m.function || bracket && !m.control {
        return None;
    }
    let n = keystroke.key.parse().ok().filter(|n| (1..=9).contains(n))?;
    Some(Cmd::Tab(n))
}

/// Whether `keystroke` changes or sends what is typed with ⌘, as macOS has
/// it in every field and the composer has it by default.
fn edits(keystroke: &Keystroke) -> bool {
    matches!(
        keystroke.key.as_str(),
        "v" | "x" | "z" | "backspace" | "delete" | "enter"
    )
}

impl Shell {
    /// Whether it is insert mode; `None` while the window has no modes.
    pub(super) fn insert_mode(&self) -> Option<bool> {
        self.keymap.modal.then(|| self.peers.modes.borrow().insert)
    }

    /// The first key of a sequence that waits for the next.
    pub(super) fn modal_leader(&self) -> Option<Leader> {
        (self.keymap.modal && self.active_host)
            .then(|| self.peers.modes.borrow().leader.clone())
            .flatten()
    }

    fn set_mode(&mut self, insert: bool, cx: &mut Context<Self>) {
        let mut modes = self.peers.modes.borrow_mut();
        modes.insert = insert;
        modes.leader = None;
        modes.sent = None;
        drop(modes);
        cx.notify();
    }

    /// Types again: in the pane in view, if the window itself had the keys,
    /// as after a click in the sidebar.
    pub(super) fn enter_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_none() && self.focus.is_focused(window) {
            self.focus_selected = true;
        }
        self.set_mode(true, cx);
    }

    /// What was just opened is there to be typed into.
    pub(super) fn insert_into_new(&mut self, cx: &mut Context<Self>) {
        if self.keymap.modal && self.active_host {
            self.set_mode(true, cx);
        }
    }

    /// The prefix key, pressed where normal mode doesn't take keys from: the
    /// pane in view gets them back.
    pub(super) fn leave_insert(&mut self, cx: &mut Context<Self>) {
        self.set_mode(false, cx);
        if !self.page_open() && self.popup.is_none() {
            self.focus_selected = true;
        }
    }

    /// Nothing is left to type into.
    pub(super) fn nothing_to_type_into(&mut self, cx: &mut Context<Self>) {
        if self.active_host && self.insert_mode() == Some(true) {
            self.set_mode(false, cx);
        }
    }

    /// A popup opened, whose program takes what is typed.
    pub(super) fn popup_opened(&mut self, cx: &mut Context<Self>) {
        if self.keymap.modal && self.active_host {
            let before = self.peers.modes.borrow().insert;
            self.set_mode(true, cx);
            self.peers.modes.borrow_mut().before_popup = Some(before);
        }
    }

    /// It was hidden: the mode is the one it opened in again. One of a
    /// machine that isn't in view says nothing of the mode here.
    pub(super) fn popup_hidden(&mut self, cx: &mut Context<Self>) {
        if !self.active_host {
            return;
        }
        let before = self.peers.modes.borrow_mut().before_popup.take();
        if let Some(insert) = before {
            self.set_mode(insert, cx);
        }
    }

    /// Notes that the agent in view started to work: normal mode is back if
    /// that is on a message just sent, from when its chat says so, which is
    /// before the `Index` does. `was_working` says of a session whether the
    /// `Index` said so before.
    pub(super) fn note_started(
        &mut self,
        was_working: impl Fn(SessionId) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.insert_mode() != Some(true) || !self.active_host {
            return;
        }
        let Some((session, at)) =
            (self.peers.modes.borrow().sent.as_ref()).map(|s| (s.session, s.at))
        else {
            return;
        };
        if cx.background_executor().now().saturating_duration_since(at) > SENT {
            self.peers.modes.borrow_mut().sent = None;
            return;
        }
        let Some(shown) = self.chat_in_view() else {
            return;
        };
        let Some(agent) = self.model.agent(shown) else {
            return;
        };
        // A command such as `/clear` gives the agent nothing to work on.
        let on_prompt = agent.works_on_prompt()
            && (self.actions.read(cx).prompts.all(shown))
                .any(|p| agent.harness.context_command(&p.text).is_none());
        // Sent from a blank chat, its agent may be another session, as one
        // in a new worktree.
        let new = session != Some(shown) && session.is_none_or(|s| !self.has_turns(s));
        let started = agent.status == SessionStatus::Working {}
            && !was_working(shown)
            && (session == Some(shown) || new);
        if on_prompt || started {
            self.set_mode(false, cx);
        }
    }

    fn has_turns(&self, session: SessionId) -> bool {
        (self.model.agent(session)).is_some_and(|a| a.status != SessionStatus::New {})
    }

    /// Takes a key for the mode, before anything else hears of it. Returns
    /// whether it did.
    pub(super) fn modal_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.keymap.modal || !self.active_host || is_modifier(&event.keystroke.key) {
            return false;
        }
        let stack = &event.context_stack;
        let covered = self.prefix_blocked()
            || self.switcher.is_some()
            || self.restart_covered
            || self.page_open()
            || self.viewer_covers(cx)
            || self.run_list_open()
            || self.popup_failed();
        if covered || !takes_from(stack) {
            self.drop_leader(cx);
            // The changes panel has keys of its own. Those that select a
            // pane leave it.
            let leaves = !covered
                && within(stack, "Changes")
                && !within(stack, "Editor")
                && self.selects_pane(&event.keystroke).is_some();
            if leaves {
                self.hold(&event.keystroke, window);
                self.focus_selected = true;
                cx.notify();
            }
            return leaves;
        }
        let leader = self.peers.modes.borrow_mut().leader.take();
        if let Some(leader) = leader {
            cx.notify();
            return self.key_after(leader, event, window, cx);
        }
        let insert = self.peers.modes.borrow().insert;
        match insert {
            true => self.insert_key(event, window, cx),
            false => self.normal_key(event, window, cx),
        }
    }

    /// The command of `key` if it is one of those that select a pane, held
    /// with Control as they are by default: they work in either mode.
    fn selects_pane(&self, key: &Keystroke) -> Option<Cmd> {
        match self.keymap.step(None, key) {
            Step::Run(cmd @ Cmd::Focus(_)) if key.modifiers.control => Some(cmd),
            _ => None,
        }
    }

    fn drop_leader(&mut self, cx: &mut Context<Self>) {
        if self.peers.modes.borrow_mut().leader.take().is_some() {
            cx.notify();
        }
    }

    /// The key after a sequence's first, which ends the sequence but where
    /// it sizes something. Any other than those that may follow does nothing.
    fn key_after(
        &mut self,
        leader: Leader,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if key.modifiers.platform {
            return self.with_command(event, window, cx);
        }
        if self.keymap.is_prefix(key) {
            self.set_mode(false, cx);
            return true;
        }
        let chorded = chorded(key);
        let key = chorded.as_ref().unwrap_or(key);
        match self.keymap.step(Some(&leader), key) {
            Step::Run(cmd) => {
                if cmd.sizes() {
                    self.peers.modes.borrow_mut().leader = Some(leader);
                }
                self.run_modal(cmd, key, window, cx);
            }
            _ => match self.selects_pane(key) {
                Some(cmd) => self.run_modal(cmd, key, window, cx),
                None => self.hold(key, window),
            },
        }
        true
    }

    /// Takes a key that runs a command without the prefix, wherever it is
    /// pressed, with `from_file` only one the config file binds. `None` if it
    /// isn't one here, else whether it was taken: most are left to their
    /// bindings, but those a terminal has no binding for, or may pass on to
    /// its program, run at once.
    fn direct_key(
        &mut self,
        event: &KeystrokeEvent,
        from_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let key = &event.keystroke;
        let in_terminal = within(&event.context_stack, "Terminal");
        let direct = (self.keymap.direct_key(key)).filter(|d| d.from_file || !from_file)?;
        let cmd = direct.cmd;
        let bound = match in_terminal {
            true => !cmd.terminal_only() && chasm_config::terminal_direct(direct.key),
            false if cmd.terminal_only() => return None,
            false => true,
        };
        if !bound {
            self.run_modal(cmd, key, window, cx);
        }
        Some(!bound)
    }

    /// A key held with ⌘ in normal mode: the app's commands and the system's
    /// keys go on, but not one that changes or sends what is typed.
    fn with_command(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(taken) = self.direct_key(event, false, window, cx) {
            return taken;
        }
        let key = &event.keystroke;
        let drafts = matches!(
            self.keymap.composer_command(key),
            Some("send" | "steer" | "stash-draft" | "edit-queued" | "stop")
        );
        drafts || edits(key)
    }

    fn normal_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if key.modifiers.platform {
            return self.with_command(event, window, cx);
        }
        if self.keymap.is_prefix(key) {
            return true;
        }
        // The config file's own keys win, and every key that runs something
        // wherever it is pressed still does.
        if let Some(taken) = self.direct_key(event, true, window, cx) {
            return taken;
        }
        let chorded = chorded(key);
        let plain = chorded.as_ref().unwrap_or(key);
        if self.normal_command(plain, window, cx) {
            return true;
        }
        if let Some(tab) = numbered(key) {
            self.run_modal(tab, key, window, cx);
            return true;
        }
        if let Some(taken) = self.direct_key(event, false, window, cx) {
            return taken;
        }
        let copies = within(&event.context_stack, "SelectableText")
            && ["ctrl-c", "ctrl-a"].iter().any(|k| is_key(key, k));
        if copies || is_app_key(key) {
            return false;
        }
        if key.key == "escape" {
            self.escape_in_normal(cx);
            return true;
        }
        // The page shown without any chat is moved through with its keys.
        !self.start_page_shown(cx)
    }

    fn insert_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        self.peers.modes.borrow_mut().sent = None;
        if self.keymap.is_prefix(key) {
            self.hold(key, window);
            self.set_mode(false, cx);
            return true;
        }
        if self.keymap.direct_key(key).is_some_and(|d| d.from_file) {
            // One like normal mode's from here works in a terminal too.
            return chorded(key).is_some()
                && self.direct_key(event, true, window, cx) == Some(true);
        }
        if let Some(cmd) = self.selects_pane(key)
            && self.leaves_pane()
        {
            self.run_modal(cmd, key, window, cx);
            return true;
        }
        // AltGr comes as Control and Alt where it types a character.
        let types = matches!(event.input_preference, InputPreference::CharacterInput);
        if !types && let Some(tab) = numbered(key) {
            self.run_modal(tab, key, window, cx);
            return true;
        }
        if let Some(plain) = chorded(key).filter(|_| !types) {
            // An unknown one is swallowed, unless it is a key of the app.
            let known = self.normal_command(&plain, window, cx);
            return known || self.keymap.direct_command(key).is_none();
        }
        let sends = self.keymap.composer_command(key);
        if matches!(sends, Some("send" | "steer")) {
            self.note_sent(cx);
        }
        false
    }

    /// Runs the normal mode command of `key`, or waits for the key after it.
    /// Returns whether it is one.
    fn normal_command(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.keymap.step(None, key) {
            Step::Run(cmd) => self.run_modal(cmd, key, window, cx),
            Step::Leader(leader) => {
                self.hold(key, window);
                self.peers.modes.borrow_mut().leader = Some(leader);
                cx.notify();
            }
            Step::None if prefix::asks_for_card(&self.keymap, key) => {
                self.hold(key, window);
                self.toggle_keys(window, cx);
            }
            Step::None => return false,
        }
        true
    }

    fn run_modal(
        &mut self,
        cmd: Cmd,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cmd.repeats_held() {
            self.hold(key, window);
        }
        self.run(cmd, window, cx);
    }

    /// Nothing hears of `key` again until it is let go of.
    fn hold(&mut self, key: &Keystroke, window: &Window) {
        self.prefix.held = Some(Held::new(&key.key, window.modifiers()));
    }

    /// Esc closes what it closes anywhere in the window, but never reaches
    /// the chat, where it stops the agent, or a terminal's program.
    fn escape_in_normal(&mut self, cx: &mut Context<Self>) {
        let _ = self.status_bar.update(cx, |bar, cx| bar.escape(cx))
            || self.close_setup_here(cx)
            || self.unchoose(cx);
    }

    /// Whether `ctrl-h` and its like move to another pane from insert mode:
    /// where there is one, and the program in this one doesn't use them to
    /// move between panes of its own.
    fn leaves_pane(&self) -> bool {
        let Some(tab) = (self.tab.as_ref()).filter(|_| self.loose.is_none()) else {
            return false;
        };
        if self.popup.is_some()
            || tab.window.zoomed
            || !matches!(tab.window.root, Node::Split { .. })
        {
            return false;
        }
        let program = match self.selected() {
            Some(Selection::Terminal(id)) => {
                self.model.shell(id).and_then(|s| s.foreground.as_deref())
            }
            _ => None,
        };
        let program = program.and_then(|p| p.split_whitespace().next()?.rsplit('/').next());
        !program.is_some_and(|p| EDITORS.contains(&p))
    }

    /// Whether the popup in view shows that its command failed, until any
    /// key closes it.
    fn popup_failed(&self) -> bool {
        let command = self.popup.as_ref().and_then(|p| p.command.as_ref());
        command.is_some_and(|c| c.failed.is_some())
    }

    /// A key that sends what is typed was pressed, to an agent that isn't at
    /// work.
    fn note_sent(&mut self, cx: &Context<Self>) {
        let session = self.chat_in_view();
        let works = session
            .and_then(|id| self.model.agent(id))
            .is_some_and(|a| a.status == SessionStatus::Working {});
        let chat = matches!(self.selected(), Some(Selection::Agent(_)) | None);
        self.peers.modes.borrow_mut().sent =
            (chat && !works && self.popup.is_none()).then(|| Sent {
                session,
                at: cx.background_executor().now(),
            });
    }
}

/// A key of the app that isn't a command of the keymap, which macOS has on
/// ⌘: quitting, restarting to update, and copying in a terminal.
fn is_app_key(key: &Keystroke) -> bool {
    !cfg!(target_os = "macos")
        && [
            chasm_config::QUIT_KEY,
            crate::keymap::RESTART_KEY,
            "ctrl-shift-c",
        ]
        .iter()
        .any(|k| is_key(key, k))
}

#[cfg(test)]
mod tests;
