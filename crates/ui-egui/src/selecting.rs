//! Selecting messages of a project's conversation (R2.14): any of them, next to each other or not,
//! to copy together, open in a window of their own or save under a name (`crate::selections`).
//!
//! It starts with a message's Select button (`crate::message_actions`) or with "Select messages",
//! and every saved message then has a checkbox where that button is, so nothing moves. What can be
//! done with the ones ticked is in the bar over the page, in place of the project's own
//! (`crate::project_bar`): it stays in view, and covers neither the conversation nor what is under
//! it. Esc, Cancel, the command again, another project or page, and a conversation read again
//! without the messages ticked stop it.

use crate::i18n::{tr, trf};
use crate::icons::{self, Meaning};
use crate::state::{Feed, Modal, Screen};
use crate::theme::{self, ControlSize, Tokens};
use crate::widgets::{self, ButtonKind};
use crate::{CraftApp, message_actions, selections, stars};
use craft_anything_ai::rebuild::feed::FeedId;
use craft_anything_engine::workspace::Workspace;
use craft_anything_engine::workspace::selections::{MAX_MESSAGES, Selection};
use egui::{Id, RichText, Ui};
use std::collections::HashSet;
use std::path::PathBuf;

/// The messages being selected.
#[derive(Clone, Debug, Default)]
pub struct Selecting {
    /// The project whose conversation they are in.
    pub root: PathBuf,
    /// The numbers of the ones ticked.
    pub ticked: HashSet<u64>,
    /// The last one ticked or not, where Shift+click starts from.
    anchor: Option<u64>,
    /// The saved selection these came from (its id and name), which saving can change.
    pub opened: Option<(u32, String)>,
    /// The save on its way, until the ticks change: what is ticked is what it saves.
    pub(crate) saving: Option<u64>,
    /// The name was asked for: the keyboard goes back to the bar once that dialog is gone.
    asked: bool,
    /// What had the keyboard when it started.
    from: Option<Id>,
}

/// How much of the first message names a new selection.
const NAME_CHARS: usize = 40;

/// Whether messages are being selected.
pub fn on(app: &CraftApp) -> bool {
    app.selecting.is_some()
}

fn count_words(n: usize) -> String {
    trf("{n} selected", &[("n", &n.to_string())])
}

fn begin(app: &mut CraftApp, ctx: &egui::Context, root: PathBuf, ticked: HashSet<u64>, opened: Option<(u32, String)>) {
    let said = trf("Selecting messages: {n} selected", &[("n", &ticked.len().to_string())]);
    let anchor = ticked.iter().copied().next().filter(|_| ticked.len() == 1);
    app.selecting = Some(Selecting { root, ticked, anchor, opened, from: ctx.memory(|m| m.focused()), ..Default::default() });
    crate::keys::say(app, said);
}

/// Stop selecting; what is ticked is forgotten.
fn stop(app: &mut CraftApp) {
    if app.selecting.take().is_some() {
        crate::keys::say(app, tr("Stopped selecting messages."));
    }
}

/// Stop selecting, from Esc or Cancel: the keyboard goes to the message it was last in, or back to
/// what had it.
pub(crate) fn close(app: &mut CraftApp, ctx: &egui::Context) {
    let Some(s) = &app.selecting else { return };
    let on_bar = ctx.memory(|m| m.focused()).map(|_| crate::keys::feed_id());
    let message = app.outline.focused.as_ref().filter(|(root, _)| *root == s.root).map(|(root, id)| message_actions::select_id(root, id));
    if let Some(to) = message.or(s.from).or(on_bar) {
        ctx.memory_mut(|m| m.request_focus(to));
    }
    stop(app);
}

/// Stop selecting once its conversation isn't the page's. Called on every frame.
pub(crate) fn follow_page(app: &mut CraftApp) {
    let shown = app.workspace.as_ref().filter(|_| app.state.screen == Screen::Project).map(|w| &w.root);
    if app.selecting.as_ref().is_some_and(|s| Some(&s.root) != shown) {
        stop(app);
    }
}

/// The conversation was read again: selecting stops when a message ticked isn't in it.
pub(crate) fn conversation_replaced(app: &mut CraftApp) {
    let Some(s) = &app.selecting else { return };
    if numbers(&app.state.feed, &s.ticked).len() != s.ticked.len() {
        stop(app);
    }
}

/// "Select messages": starts with the message the keyboard is in, if it is in one that can be
/// selected, and puts the keyboard on its checkbox; or stops.
pub(crate) fn toggle(app: &mut CraftApp, ctx: &egui::Context) {
    if on(app) {
        return stop(app);
    }
    let Some(root) = app.workspace.as_ref().map(|w| w.root.clone()) else { return };
    let feed = &app.state.feed;
    let first = app
        .outline
        .focused
        .as_ref()
        .filter(|(r, id)| *r == root && message_actions::find(feed, id).is_some_and(|item| message_actions::is_kept(item, id)))
        .map(|(_, id)| id.clone());
    let to = first.as_ref().map_or_else(crate::keys::feed_id, |id| message_actions::select_id(&root, id));
    begin(app, ctx, root, first.and_then(|id| id.number()).into_iter().collect(), None);
    ctx.memory_mut(|m| m.request_focus(to));
}

/// A saved selection's messages ticked where they are in the conversation, the first in view, to
/// change them.
pub(crate) fn show_saved(app: &mut CraftApp, ctx: &egui::Context, ws: &Workspace, selection: &Selection) {
    let wanted: HashSet<u64> = selection.messages.iter().copied().collect();
    let here = numbers(&app.state.feed, &wanted);
    let first = app.state.feed.entries().find(|e| e.id.number() == here.first().copied()).map(|e| e.id);
    let Some(first) = first.filter(|_| !here.is_empty()) else {
        return app.toast(tr("Its messages are no longer in the conversation."), true);
    };
    begin(app, ctx, ws.root.clone(), here.into_iter().collect(), Some((selection.id, selection.name.clone())));
    crate::outline::go_to(app, &ws.root, first);
}

/// A message's Select button or checkbox was pressed, in `items`, the conversation being drawn.
/// With `range`, every message from the last one pressed to this one is ticked.
pub(crate) fn pressed(app: &mut CraftApp, ctx: &egui::Context, ws: &Workspace, items: &Feed, id: &FeedId, range: bool) {
    let Some(n) = id.number() else { return };
    let Some(s) = app.selecting.as_mut().filter(|s| s.root == ws.root) else {
        return begin(app, ctx, ws.root.clone(), HashSet::from([n]), None);
    };
    let mut ticked = s.ticked.clone();
    match s.anchor.filter(|_| range) {
        Some(from) => {
            let order: Vec<u64> = items.entries().filter(|e| message_actions::is_kept(e.item, &e.id)).filter_map(|e| e.id.number()).collect();
            let at = |n: u64| order.iter().position(|x| *x == n);
            let (Some(a), Some(b)) = (at(from), at(n)) else { return };
            ticked.extend(order.get(a.min(b)..=a.max(b)).unwrap_or_default());
        }
        None => {
            if !ticked.remove(&n) {
                ticked.insert(n);
            }
        }
    }
    if ticked.len() > MAX_MESSAGES {
        let most = trf("A selection holds at most {n} messages, so these weren't added.", &[("n", &MAX_MESSAGES.to_string())]);
        return app.toast(most, true);
    }
    s.anchor = Some(n);
    s.saving = None;
    let said = count_words(ticked.len());
    s.ticked = ticked;
    crate::keys::say(app, said);
}

/// The numbers of `wanted` that are messages of `feed`, in its order.
fn numbers(feed: &Feed, wanted: &HashSet<u64>) -> Vec<u64> {
    feed.entries().filter(|e| message_actions::is_kept(e.item, &e.id)).filter_map(|e| e.id.number()).filter(|n| wanted.contains(n)).collect()
}

/// The numbers ticked, in the conversation's order; when there are none, says how to select some.
fn chosen(app: &mut CraftApp) -> Option<Vec<u64>> {
    let ticked = app.selecting.as_ref().map(|s| numbers(&app.state.feed, &s.ticked)).unwrap_or_default();
    if ticked.is_empty() {
        app.toast(tr("Select messages first: point at one and press Select this message, or use the command Select messages."), true);
        return None;
    }
    Some(ticked)
}

/// "Copy the selected messages": each under who said it, in the conversation's order.
pub(crate) fn copy(app: &mut CraftApp, ctx: &egui::Context) {
    let (Some(ticked), Some(ws)) = (chosen(app), app.workspace.clone()) else { return };
    ctx.copy_text(selections::as_text(&app.state.feed, &ticked.iter().copied().collect(), &selections::builder_name(app, &ws)));
    app.toast(trf("{what} copied.", &[("what", &selections::messages_words(ticked.len()))]), false);
}

/// "Open the selection in its own window".
pub(crate) fn open_window(app: &mut CraftApp, ctx: &egui::Context) {
    if let Some(ticked) = chosen(app) {
        crate::message_window::open_messages(app, ctx, ticked);
    }
}

/// "Save the selected messages…": asks for a name, offering the first message's first words, or
/// the name of the saved selection these came from.
pub(crate) fn ask_name(app: &mut CraftApp) {
    let Some(ticked) = chosen(app) else { return };
    let words = app.state.feed.entries().find(|e| e.id.number() == ticked.first().copied()).and_then(|e| message_actions::words(e.item));
    let first = words.map(|w| first_words(&w)).filter(|w| !w.is_empty()).unwrap_or_else(|| tr("Selection"));
    let Some(s) = app.selecting.as_mut() else { return };
    app.state.rename_input = s.opened.as_ref().map_or(first, |(_, name)| name.clone());
    s.asked = true;
    app.state.modal = Some(Modal::SelectionSave);
}

/// The first words of a message, whole ones, on one line.
fn first_words(text: &str) -> String {
    let line: String = stars::plain(text, NAME_CHARS + 1).split(|c: char| c.is_whitespace() || c.is_control()).collect::<Vec<_>>().join(" ");
    let line = line.trim();
    if line.chars().count() <= NAME_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(NAME_CHARS).collect();
    // A script without spaces is cut where the room ends.
    cut.rsplit_once(' ').map_or(cut.clone(), |(words, _)| words.to_string())
}

/// Asks for the selection's name and saves it: a new one, or, for messages that came from a saved
/// one, that one changed (or a new one beside it).
pub fn save_modal(app: &mut CraftApp, ui: &mut Ui, close: &mut bool) {
    let Some(s) = &app.selecting else {
        *close = true;
        return;
    };
    let (root, opened) = (s.root.clone(), s.opened.as_ref().map(|(id, _)| *id));
    let messages = numbers(&app.state.feed, &s.ticked);
    ui.label(theme::heading(tr("Save selection"), theme::SECTION));
    ui.label(RichText::new(selections::messages_words(messages.len())).color(Tokens::get(ui.ctx()).text_dim));
    ui.add_space(theme::space::SM);
    let (name, enter) = selections::name_field(app, ui);
    let ok = name.is_some();
    ui.add_space(theme::space::MD);
    let (mut save, mut add) = (enter, false);
    ui.horizontal_wrapped(|ui| {
        save |= widgets::primary_icon(ui, None, if opened.is_some() { "Update" } else { "Save" }, ok).clicked();
        if opened.is_some() {
            add = ui.add(widgets::Button::new(ButtonKind::Secondary, "Save as new").enabled(ok)).clicked();
        }
        *close |= widgets::secondary(ui, None, "Cancel").clicked();
    });
    if let Some(name) = name.filter(|_| save || add) {
        let job = app.save_selection(root, opened.filter(|_| !add), name, messages);
        if let Some(s) = app.selecting.as_mut() {
            s.saving = Some(job);
        }
        *close = true;
    }
}

/// One of the bar's buttons.
struct Tool {
    kind: ButtonKind,
    icon: Meaning,
    label: &'static str,
    /// Its whole name, when only its icon is shown.
    tip: &'static str,
    run: fn(&mut CraftApp, &egui::Context),
    /// It works with nothing ticked too.
    always: bool,
}

const TOOLS: [Tool; 4] = [
    Tool { kind: ButtonKind::Primary, icon: Meaning::Saved, label: "Save selection…", tip: "Save selection…", run: |app, _| ask_name(app), always: false },
    Tool { kind: ButtonKind::Secondary, icon: Meaning::Copy, label: "Copy", tip: "Copy the selected messages", run: copy, always: false },
    Tool {
        kind: ButtonKind::Secondary,
        icon: Meaning::OwnWindow,
        label: "Open in its own window",
        tip: "Open in its own window",
        run: open_window,
        always: false,
    },
    Tool { kind: ButtonKind::Ghost, icon: Meaning::Close, label: "Cancel", tip: "Cancel", run: close, always: true },
];

/// The order the buttons give up their words in when the bar is too narrow.
const SHORTEN: [usize; 4] = [2, 1, 3, 0];

/// The bar while messages are being selected: how many, the saved selection they came from, and
/// what to do with them. In a narrow window its buttons keep only their icons, one after another.
pub(crate) fn bar(app: &mut CraftApp, ui: &mut Ui, size: ControlSize) {
    let Some(s) = app.selecting.as_mut() else { return };
    let n = s.ticked.len();
    let can_save = s.saving.is_none();
    let opened = s.opened.clone();
    let back = s.asked && app.state.modal.is_none();
    s.asked &= !back;
    let t = Tokens::get(ui.ctx());
    ui.spacing_mut().item_spacing.x = theme::space::SM;
    let gap = theme::space::SM;
    let count = widgets::label_galley(ui, &count_words(n), size.text(), t.text).size().x;
    let button = |tool: &Tool| widgets::Button::new(tool.kind, tool.label).icon(Some(tool.icon.icon())).size(size);
    let words: Vec<f32> = TOOLS.iter().map(|tool| button(tool).width(ui)).collect();
    let short = |given_up: usize, i: usize| SHORTEN.iter().take(given_up).any(|x| *x == i);
    let width = |given_up: usize| words.iter().enumerate().map(|(i, w)| if short(given_up, i) { size.height() } else { *w } + gap).sum::<f32>();
    let head = theme::icon::MD + gap + count + gap;
    let given_up = (0..=TOOLS.len()).find(|g| head + width(*g) <= ui.available_width()).unwrap_or(TOOLS.len());
    let mut run = None;
    ui.horizontal(|ui| {
        ui.set_min_height(size.height());
        icons::show(ui, Meaning::Select.icon(), theme::icon::MD, t.accent_ink);
        ui.add(egui::Label::new(RichText::new(count_words(n)).font(theme::medium(size.text())).color(t.text)).extend().selectable(false));
        let room = (ui.available_width() - width(given_up) + gap).max(0.0);
        // The name only where a few letters of it fit.
        if let Some((_, name)) = opened.filter(|_| room > ControlSize::Hero.height()) {
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(egui::vec2(room - gap, size.height()), layout, |ui| {
                ui.set_min_width(room - gap);
                let words = trf("from {name}", &[("name", &name)]);
                ui.add(egui::Label::new(RichText::new(words).size(theme::SMALL).color(t.text_dim)).truncate().selectable(false));
            });
        } else {
            // No gap follows a bare space, as one does the name.
            ui.add_space(room);
        }
        for (i, tool) in TOOLS.iter().enumerate() {
            let enabled = tool.always || (n > 0 && (i > 0 || can_save));
            let resp = if short(given_up, i) {
                ui.add_enabled_ui(enabled, |ui| icons::button_box(ui, tool.icon.icon(), size.height(), false, tool.tip)).inner
            } else {
                ui.add(button(tool).enabled(enabled))
            };
            if i == 0 && back && enabled {
                resp.request_focus();
            }
            if resp.clicked() {
                run = Some(tool.run);
            }
        }
    });
    if let Some(run) = run {
        run(app, ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new selection's name is whole words of its first message, on one line, short enough to
    /// save, also where words aren't parted by spaces.
    #[test]
    fn a_name_is_the_first_whole_words_and_can_be_saved() {
        let long = "Make the search box remember what was typed when the window closes";
        let name = first_words(long);
        assert!(long.starts_with(&name) && long[name.len()..].starts_with(' '), "whole words: {name}");
        assert_eq!(first_words("Add **tags**\n\n- and\ta search"), "Add tags and a search");
        for text in ["", "   \n", "\u{1F600}", &"検索".repeat(200), &format!("a\u{7}b {}", "x".repeat(500))] {
            let name = first_words(text);
            assert!(name.chars().count() <= NAME_CHARS && !name.chars().any(char::is_control), "{name:?}");
        }
    }
}
