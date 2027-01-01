//! Finding the last shell command the agent wrote in a reply, or its last
//! reply, to copy it.
//!
//! A command is in a block of [`markup::commands`], maybe far above the
//! newest reply. The earlier pages of the transcript load one after another
//! until one has it.

use chasm_model::{ItemBody, ItemStatus, ScopeId};
use chasm_protocol::TimelinePos;
use gpui::{ClipboardItem, Context, EventEmitter};

use super::ChatView;

/// What is searched for, to copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    Command,
    Reply,
}

impl Wanted {
    /// What `text`, a reply, has of it. Of one still being written, the
    /// reply isn't whole.
    fn in_reply(self, text: &str, streaming: bool) -> Option<String> {
        match self {
            Self::Command => markup::commands::last_command(text, streaming),
            Self::Reply => (!streaming && !text.trim().is_empty()).then(|| text.trim().to_owned()),
        }
    }
}

/// A search for the last command or reply, going on.
pub(super) struct Seek {
    wanted: Wanted,
    /// The replies from here on have none.
    before: Option<TimelinePos>,
}

/// What [`ChatView::copy_last`] came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandSought {
    /// The command or reply, now on the clipboard.
    Copied(String),
    /// The agent gave none in this chat.
    Missing(Wanted),
    /// Earlier replies can't be read without chasmd.
    Unread,
}

impl EventEmitter<CommandSought> for ChatView {}

impl ChatView {
    /// Copies the last command the agent gave, or its last reply, as soon as
    /// it is found, and emits what came of it.
    pub fn copy_last(&mut self, wanted: Wanted, cx: &mut Context<Self>) {
        self.seek = Some(Seek {
            wanted,
            before: None,
        });
        self.seek_command(cx);
    }

    /// Goes on with [`Self::copy_last`], if it still searches, once
    /// the transcript or the connection changed.
    pub(super) fn seek_command(&mut self, cx: &mut Context<Self>) {
        let Some(seek) = &self.seek else {
            return;
        };
        let wanted = seek.wanted;
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {});
        let found = view.and_then(|view| {
            let unread = view
                .rows
                .iter()
                .rev()
                .skip_while(|(pos, _)| seek.before.is_some_and(|before| **pos >= before));
            unread
                .filter_map(|(_, row)| match &row.item.body {
                    ItemBody::AssistantText { text, .. } => {
                        let streaming = row.item.status == ItemStatus::Streaming;
                        wanted.in_reply(text, streaming)
                    }
                    _ => None,
                })
                .next()
        });
        let sought = match (found, view) {
            (Some(command), _) => {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(command.clone()),
                );
                CommandSought::Copied(command)
            }
            (None, Some(view)) if view.older.is_none() => CommandSought::Missing(wanted),
            _ if !hub.state().can_act() => CommandSought::Unread,
            (None, view) => {
                let before = view.map(|view| view.low());
                self.seek = Some(Seek { wanted, before });
                return self.load_older(&ScopeId::Main {}, cx);
            }
        };
        self.seek = None;
        cx.emit(sought);
    }
}
