//! Normal and insert mode: who gets a key in either, and what leads from one
//! to the other.

use chasm_client::Event;
use chasm_model::SessionId;
use chasm_protocol::{
    Action, AppConfig, Interaction, Row, ServerMsg, SessionStatus, SubId, TopicSnapshot,
};
use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};

use super::super::Shell;
use super::super::approval_tests::{answers, layout, settle, shown};
use super::super::tests::{acted, id, workspace_events};
use super::{chorded, numbered};
use crate::prefix::Cmd;
use crate::sync::SyncHub;
use crate::workspace::Selection;

/// Has chasmd say that the config file is `yaml` now, for the `n`th time,
/// pane `selected` selected.
fn set_keys(n: u32, yaml: &str, selected: u8, cx: &mut VisualTestContext) {
    let parsed = chasm_config::parse(yaml, "", std::path::Path::new("/"));
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let keys = parsed.config.unwrap().keys;
    let fixture =
        include_str!("../../../../chasm-protocol/fixtures/server/snapshot-workspace-config.json");
    let mut fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
    let config = fixture["Snapshot"]["body"]["Workspace"]["config"].take();
    let mut app_config: AppConfig = serde_json::from_value(config).unwrap();
    *app_config.interaction = Interaction {
        keys,
        ..Default::default()
    };
    // A subscription of its own, as only a newer one starts again.
    let sub = SubId(20 + n);
    let mut events = workspace_events(cx, 0, layout(10 * u64::from(n), selected, false));
    for event in &mut events {
        match event {
            Event::Resubscribed { sub: of, .. } => *of = sub,
            Event::Topic { msg, .. } => {
                if let ServerMsg::Snapshot { sub: of, body, .. } = msg
                    && let TopicSnapshot::Workspace { config, .. } = body
                {
                    *of = sub;
                    *config = Some(Box::new(app_config.clone()));
                }
            }
            _ => {}
        }
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    settle(cx);
}

/// Agents 0 and 1 beside a terminal, in panes 1 to 3, `selected` selected
/// and with the keys, and the modes on.
fn modal(cx: &mut TestAppContext, selected: u8) -> (Entity<Shell>, VisualTestContext) {
    modal_waiting(cx, selected, &[])
}

/// As [`modal`], the agents `waiting` each waiting on an approval.
fn modal_waiting(
    cx: &mut TestAppContext,
    selected: u8,
    waiting: &[u8],
) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = shown(cx, selected, waiting);
    let cx = &mut window_cx;
    set_keys(1, "keys:\n  modal: true\n", selected, cx);
    if selected < 3 {
        cx.update(|window, cx| {
            let chat = shell.read(cx).slots[&id(selected)].chat.clone().unwrap();
            let focus = chat.read(cx).composer_focus(cx).unwrap();
            window.focus(&focus, cx);
        });
    }
    settle(cx);
    (shell, window_cx)
}

#[track_caller]
fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked_with_frame();
}

/// What the message box of pane `pane` holds.
fn typed(shell: &Entity<Shell>, pane: u8, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| {
        let chat = shell.slots[&id(pane)].chat.as_ref().unwrap().read(cx);
        chat.composer_editor().read(cx).text().to_string()
    })
}

fn insert(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<bool> {
    shell.read_with(cx, |shell, _| shell.insert_mode())
}

fn selected(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<Selection> {
    shell.read_with(cx, |shell, _| shell.selected())
}

fn agent(n: u8) -> Option<Selection> {
    Some(Selection::Agent(id::<SessionId>(n)))
}

/// The text of each message sent so far.
fn sent(cx: &mut VisualTestContext) -> Vec<String> {
    (acted(cx).into_iter())
        .filter_map(|(_, action)| match action {
            Action::Send { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Agent 0's status, as chasmd tells of it.
fn set_status(status: SessionStatus, rev: u64, cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let row: Row = crate::fixtures::session(0, "/repo", Some("p"), status);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&chasm_protocol::Topic::Index {}).unwrap();
        let events = super::super::sidebar_view::tests::index_events(index, false, rev, vec![row]);
        hub.apply_events(events, cx);
    });
    cx.run_until_parked_with_frame();
}

#[gpui::test]
fn without_the_setting_there_are_no_modes(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 1, &[]);
    let cx = &mut cx;
    assert_eq!(insert(&shell, cx), None);
    assert!(cx.debug_bounds("mode-NORMAL").is_none());
    cx.update(|window, cx| {
        let chat = shell.read(cx).slots[&id(1)].chat.clone().unwrap();
        let focus = chat.read(cx).composer_focus(cx).unwrap();
        window.focus(&focus, cx);
    });
    press("j i", cx);
    assert_eq!(typed(&shell, 1, cx), "ji");
}

#[gpui::test]
fn keys_type_in_insert_mode_alone(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    assert_eq!(insert(&shell, cx), Some(false));
    assert!(cx.debug_bounds("mode-NORMAL").is_some());
    // Bound or not, nothing is typed.
    press("x w enter backspace", cx);
    assert_eq!(typed(&shell, 1, cx), "");
    press("i", cx);
    assert_eq!(insert(&shell, cx), Some(true));
    assert!(cx.debug_bounds("mode-INSERT").is_some());
    press("j i x", cx);
    assert_eq!(typed(&shell, 1, cx), "jix");
    press("ctrl-;", cx);
    assert_eq!(insert(&shell, cx), Some(false));
    press("x", cx);
    assert_eq!(typed(&shell, 1, cx), "jix");
    // It stays normal mode, however often it is pressed.
    press("ctrl-; ctrl-; x", cx);
    assert_eq!(insert(&shell, cx), Some(false));
    assert_eq!(typed(&shell, 1, cx), "jix");
}

#[gpui::test]
fn turning_the_setting_off_types_again(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("x", cx);
    set_keys(2, "{}\n", 1, cx);
    press("x", cx);
    assert_eq!(typed(&shell, 1, cx), "x");
    assert!(cx.debug_bounds("mode-NORMAL").is_none());
}

#[gpui::test]
fn a_sequence_waits_for_its_second_key(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    let leader =
        |cx: &mut VisualTestContext| shell.read_with(cx, |shell, _| shell.modal_leader().is_some());
    press("d", cx);
    assert!(leader(cx));
    // An unknown key ends it and does nothing itself, `i` here.
    press("i", cx);
    assert!(!leader(cx));
    assert_eq!(insert(&shell, cx), Some(false));
    for end in ["escape", "ctrl-;"] {
        press("d", cx);
        assert!(leader(cx));
        press(end, cx);
        assert!(!leader(cx), "{end}");
        assert_eq!(insert(&shell, cx), Some(false), "{end}");
    }
    let layouts = (acted(cx).iter()).any(|(_, a)| matches!(a, Action::Layout(_)));
    assert!(!layouts && closed(cx) == (vec![], 0), "{:?}", acted(cx));
}

#[gpui::test]
fn panes_are_resized_for_as_long_as_the_keys_go_on(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    let leader =
        |cx: &mut VisualTestContext| shell.read_with(cx, |shell, _| shell.modal_leader().is_some());
    press("r l", cx);
    assert!(leader(cx));
    press("l h e E", cx);
    assert!(leader(cx));
    press("x", cx);
    assert!(!leader(cx));
    // Moving a pane is done once.
    press("r L", cx);
    assert!(!leader(cx));
}

#[gpui::test]
fn control_and_a_direction_select_a_pane_in_either_mode(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    assert_eq!(selected(&shell, cx), agent(0));
    press("ctrl-l", cx);
    assert_eq!(selected(&shell, cx), agent(1));
    press("ctrl-h", cx);
    assert_eq!(selected(&shell, cx), agent(0), "{:?}", acted(cx));
    press("i ctrl-l", cx);
    assert_eq!(selected(&shell, cx), agent(1), "{:?}", acted(cx));
    assert_eq!(insert(&shell, cx), Some(true));
}

#[gpui::test]
fn control_and_option_run_one_command_from_insert_mode(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("i", cx);
    let hidden = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.sidebar_hidden);
    press("ctrl-alt-e", cx);
    assert!(hidden(cx));
    assert_eq!(insert(&shell, cx), Some(true));
    // After a first key the second needs no chord.
    press("ctrl-alt-r", cx);
    assert!(shell.read_with(cx, |s, _| s.modal_leader().is_some()));
    press("L", cx);
    assert!(shell.read_with(cx, |s, _| s.modal_leader().is_none()));
    assert_eq!(insert(&shell, cx), Some(true));
    press("a", cx);
    assert_eq!(typed(&shell, 1, cx), "a");
}

#[gpui::test]
fn escape_stops_an_agent_in_insert_mode_alone(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    set_status(SessionStatus::Working {}, 1, cx);
    let stopped = |cx: &mut VisualTestContext| {
        (acted(cx).iter()).any(|(_, action)| matches!(action, Action::Interrupt { .. }))
    };
    press("escape", cx);
    settle(cx);
    press("escape escape", cx);
    assert!(!stopped(cx));
    assert_eq!(insert(&shell, cx), Some(false));
}

/// As its chat says "Working" from when the message goes out, which comes
/// well before the `Index` says so where the agent is started again for it.
#[gpui::test]
fn a_message_sent_brings_normal_mode_back(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("i h i", cx);
    // Work the user didn't just ask for leaves the mode.
    set_status(SessionStatus::Working {}, 1, cx);
    assert_eq!(insert(&shell, cx), Some(true));
    set_status(SessionStatus::Idle {}, 2, cx);
    assert_eq!(insert(&shell, cx), Some(true));
    press("enter", cx);
    assert_eq!(sent(cx), ["hi"]);
    assert_eq!(insert(&shell, cx), Some(false));
}

#[gpui::test]
fn a_command_that_starts_no_work_keeps_insert_mode(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("i", cx);
    cx.simulate_input("/clear ");
    press("enter", cx);
    assert!(sent(cx).iter().any(|text| text.trim() == "/clear"));
    assert_eq!(insert(&shell, cx), Some(true));
}

/// Enter may have the agent work on with no message, as an answer does.
#[gpui::test]
fn an_agent_that_works_on_after_enter_brings_normal_mode_back(cx: &mut TestAppContext) {
    for (keys, stays) in [("i enter", false), ("i enter a", true)] {
        let (shell, mut cx) = modal(cx, 1);
        let cx = &mut cx;
        press(keys, cx);
        assert!(sent(cx).is_empty());
        assert_eq!(insert(&shell, cx), Some(true), "{keys}");
        set_status(SessionStatus::Working {}, 1, cx);
        assert_eq!(insert(&shell, cx), Some(stays), "{keys}");
    }
}

#[gpui::test]
fn a_request_is_answered_in_normal_mode_with_two_keys(cx: &mut TestAppContext) {
    for (key, allowed) in [("y", true), ("u", false)] {
        let (_shell, mut cx) = modal_waiting(cx, 1, &[0]);
        let cx = &mut cx;
        press("y enter u", cx);
        assert_eq!(answers(cx), []);
        press(&format!("a {key}"), cx);
        assert_eq!(answers(cx), [("of-0".to_owned(), allowed)]);
    }
}

#[gpui::test]
fn what_opens_over_the_window_has_the_keys(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("space", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
    // They are typed into its field, whatever they do in normal mode.
    press("e z", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
    assert!(!shell.read_with(cx, |s, _| s.sidebar_hidden));
    press("escape", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_none()));
    assert_eq!(insert(&shell, cx), Some(false));
}

#[gpui::test]
fn any_key_closes_the_list_of_keys(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    let card = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.prefix.is_armed());
    press("?", cx);
    assert!(card(cx));
    press("e", cx);
    assert!(!card(cx));
    assert!(!shell.read_with(cx, |s, _| s.sidebar_hidden));
    assert_eq!(insert(&shell, cx), Some(false));
}

/// The agents and shells that closing worktrees has closed, each agent with
/// whether it was stopped at what it did.
fn closed(cx: &mut VisualTestContext) -> (Vec<(SessionId, bool)>, usize) {
    let acted = acted(cx);
    let agents = (acted.iter()).filter_map(|(_, action)| match action {
        Action::Archive { session, force } => Some((*session, *force)),
        _ => None,
    });
    let shells = (acted.iter()).filter(|(_, a)| matches!(a, Action::CloseTerminal { .. }));
    let mut agents: Vec<_> = agents.collect();
    agents.sort();
    (agents, shells.count())
}

/// The agent at work is stopped, as the sheet said, and the idle one is
/// archived only if it is still idle.
#[gpui::test]
fn closing_a_worktree_asks_and_closes_what_it_named(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    cx.update(|_, cx| crate::close_project::init(cx));
    set_status(SessionStatus::Working {}, 1, cx);
    press("d w", cx);
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_some()));
    assert_eq!(closed(cx), (vec![], 0));
    press("escape", cx);
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_none()));
    assert_eq!(closed(cx), (vec![], 0));
    press("d w", cx);
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_some()));
    press("enter", cx);
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_none()));
    let (agents, _) = closed(cx);
    assert_eq!(agents, [(id(0), true), (id(1), false)]);
}

#[gpui::test]
fn nothing_held_with_command_changes_a_draft_in_normal_mode(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    press("i h i ctrl-;", cx);
    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            gpui::ClipboardItem::new_string("pasted".into()),
        )
    });
    press("cmd-v cmd-x cmd-backspace cmd-enter cmd-s ctrl-v", cx);
    assert_eq!(typed(&shell, 1, cx), "hi");
}

#[gpui::test]
fn the_changes_panel_keeps_its_keys(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    shell.update_in(cx, |s, window, cx| s.toggle_changes(window, cx));
    cx.run_until_parked_with_frame();
    let focus = shell.read_with(cx, |s, cx| s.shown_changes().unwrap().focus_handle(cx));
    let in_panel =
        |cx: &mut VisualTestContext| cx.update(|window, cx| focus.contains_focused(window, cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked_with_frame();
    // `e` is the panel's to expand lines there.
    press("e", cx);
    assert!(!shell.read_with(cx, |s, _| s.sidebar_hidden));
    assert!(in_panel(cx));
    press("ctrl-h", cx);
    assert!(!in_panel(cx));
    press("e", cx);
    assert!(shell.read_with(cx, |s, _| s.sidebar_hidden));
}

#[gpui::test]
fn the_files_keys_win_over_the_built_in_ones(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 1);
    let cx = &mut cx;
    let yaml = "keys:\n  modal: true\n  prefix:\n    x: toggle-sidebar\n    e: none\n  direct:\n    ctrl-alt-z: toggle-sidebar\n";
    set_keys(2, yaml, 1, cx);
    let hidden = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.sidebar_hidden);
    press("e", cx);
    assert!(!hidden(cx));
    press("x", cx);
    assert!(hidden(cx));
    press("i ctrl-alt-z", cx);
    assert!(!hidden(cx));
}

#[gpui::test]
fn a_terminal_gets_no_key_in_normal_mode(cx: &mut TestAppContext) {
    let (shell, mut cx) = modal(cx, 3);
    let cx = &mut cx;
    assert!(matches!(selected(&shell, cx), Some(Selection::Terminal(_))));
    press("e", cx);
    assert!(shell.read_with(cx, |s, _| s.sidebar_hidden));
    press("ctrl-h", cx);
    assert_eq!(selected(&shell, cx), agent(1));
}

#[test]
fn a_chord_stands_for_its_key() {
    let key = |source: &'static str| gpui::Keystroke::parse(source).unwrap();
    let plain = chorded(&key("ctrl-alt-shift-h")).unwrap();
    assert!(plain.modifiers.shift && !plain.modifiers.control && !plain.modifiers.alt);
    assert_eq!(plain.key, "h");
    for other in ["h", "ctrl-h", "alt-h", "ctrl-alt-cmd-h"] {
        assert!(chorded(&key(other)).is_none(), "{other}");
    }
    assert_eq!(numbered(&key("alt-3")), Some(Cmd::Tab(3)));
    assert_eq!(numbered(&key("ctrl-alt-3")), Some(Cmd::Tab(3)));
    for other in ["3", "ctrl-3", "alt-0", "alt-x"] {
        assert_eq!(numbered(&key(other)), None, "{other}");
    }
    // As a German layout types it.
    let mut bracket = key("alt-5");
    bracket.key_char = Some("[".into());
    assert_eq!(numbered(&bracket), None);
    bracket.key_char = Some("∞".into());
    assert_eq!(numbered(&bracket), Some(Cmd::Tab(5)));
}
