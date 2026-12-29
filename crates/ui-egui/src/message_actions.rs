//! What can be done with one message of a project's conversation (R2.14): copy it, open it in a
//! window of its own (`crate::message_window`), start selecting messages with it
//! (`crate::selecting`) and star it (`crate::stars`), as one row of icon buttons for each of the
//! person's and the builder's messages, in both modes. While messages are being selected, the row's
//! room holds the message's checkbox instead, where its Select button was.
//!
//! The row shows while the pointer is over the message or one of its buttons has the keyboard; a
//! starred message always shows its star, as its mark. Its room is kept whether it shows or not,
//! so nothing moves when it appears and it never covers a word: beside the message, or, in a
//! column too narrow for that, on the line over it. Each action is also a command that acts on the
//! message the keyboard is in ([`focused`]).

use crate::i18n::{tr, trf};
use crate::icons::{self, Meaning};
use crate::state::{Feed, FeedItem};
use crate::theme::{self, ControlSize};
use crate::{CraftApp, stars, widgets};
use craft_anything_ai::rebuild::feed::FeedId;
use egui::{Id, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// One of the row's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Copy,
    /// Open the message in a window of its own.
    Window,
    /// Start selecting messages with this one, or, while selecting, tick it or not.
    Select,
    /// Star the message, or take its star off.
    Star,
}

/// The row, left to right. The star is last: it is the mark a starred message keeps, against the
/// person's bubble or at the builder's right edge. Each action keeps its place when another can't
/// be used, and one more goes in as one more entry here (before the star).
const ROW: [Action; 4] = [Action::Copy, Action::Window, Action::Select, Action::Star];

/// The checkbox's own size, inside its button's room.
const BOX: f32 = theme::icon::MD;
/// How many of a message's characters name its checkbox.
const NAME_CHARS: usize = 60;

const SIDE: f32 = ControlSize::Small.height();
const GAP: f32 = theme::space::XXS;

/// The narrowest column that keeps the row beside its messages; a narrower one needs its width for
/// words, and has the row on the line over each message.
const BESIDE_FROM: f32 = 420.0;

/// How wide the row is.
pub fn width() -> f32 {
    SIDE * ROW.len() as f32 + GAP * (ROW.len() - 1) as f32
}

/// Whether a column `column` wide has the row beside its messages, not over them.
pub fn beside(column: f32) -> bool {
    column >= BESIDE_FROM
}

/// The id of the actions of the message `id` in `root`'s conversation; each action's is under it.
pub(crate) fn row_id(root: &Path, id: &FeedId) -> Id {
    Id::unique(("feed-prose", root, id)).with("actions")
}

/// The id of a message's Select button, and of its checkbox in its place.
pub(crate) fn select_id(root: &Path, id: &FeedId) -> Id {
    row_id(root, id).with(Action::Select)
}

/// A message's actions with their top left at `at`, for the message drawn at `over`. `starred`:
/// whether it is starred; `None` for a message that isn't saved or is still arriving, which can
/// only be copied. `ticked`: while messages are being selected, whether this one is, and only its
/// checkbox (named after `words`) and its star, as a mark, are there. Every button is always laid
/// out, so Tab reaches it. Returns the one pressed.
pub fn row(ui: &mut Ui, id: Id, over: Rect, at: Pos2, starred: Option<bool>, ticked: Option<bool>, words: &str) -> Option<Action> {
    let slot = |action: Action| {
        let i = ROW.iter().position(|a| *a == action).unwrap_or_default();
        Rect::from_min_size(pos2(at.x + i as f32 * (SIDE + GAP), at.y), Vec2::splat(SIDE))
    };
    if let Some(ticked) = ticked {
        let starred = starred?;
        if starred {
            let (rect, t) = (slot(Action::Star), theme::Tokens::get(ui.ctx()));
            icons::paint(ui, rect, Meaning::Star.icon(), theme::icon::SM, t.accent_ink);
            let mark = ui.interact(rect, id.with("starred"), Sense::hover());
            mark.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, tr("Starred")));
        }
        return checkbox(ui, slot(Action::Select), id.with(Action::Select), ticked, words).clicked().then_some(Action::Select);
    }
    let area = Rect::from_min_size(at, Vec2::new(width(), SIDE));
    let focused = ui.memory(|m| m.focused());
    let shown = ui.rect_contains_pointer(over.union(area)) || ROW.iter().any(|a| focused == Some(id.with(a)));
    let mut pressed = None;
    for action in ROW {
        if starred.is_none() && action != Action::Copy {
            continue;
        }
        let rect = slot(action);
        // A child that takes no room and only draws what is shown.
        let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        if !(shown || (action == Action::Star && starred == Some(true))) {
            slot.set_opacity(0.0);
        }
        let id = id.with(action);
        let resp = match action {
            Action::Copy => icons::button_at(&mut slot, rect, id, Meaning::Copy.icon(), "Copy the message"),
            Action::Window => icons::button_at(&mut slot, rect, id, Meaning::OwnWindow.icon(), "Open in its own window"),
            Action::Select => icons::button_at(&mut slot, rect, id, Meaning::Select.icon(), "Select this message"),
            Action::Star => stars::toggle(&mut slot, rect, id, starred == Some(true)),
        };
        if resp.clicked() {
            pressed = Some(action);
        }
    }
    pressed
}

/// A message's checkbox while messages are being selected: a box with a tick in it when it is
/// selected, never told by colour alone.
fn checkbox(ui: &mut Ui, rect: Rect, id: Id, ticked: bool, words: &str) -> egui::Response {
    let t = theme::Tokens::get(ui.ctx());
    let resp = ui.interact(rect, id, Sense::click());
    let h = widgets::hover_t(ui, &resp);
    let square = Rect::from_center_size(rect.center(), Vec2::splat(BOX));
    let (fill, edge) = if ticked { (t.accent, t.accent) } else { (theme::mix(t.field, t.hover, h), theme::mix(t.field_border, t.text, h)) };
    ui.painter().rect(square, t.r_sm(), fill, Stroke::new(1.5, edge), egui::StrokeKind::Inside);
    if ticked {
        icons::paint(ui, square, Meaning::Chosen.icon(), theme::icon::XS, t.on_accent);
    }
    widgets::focus_ring(ui, &resp, square.expand(theme::space::XXS));
    resp.widget_info(|| {
        let name = trf("Select: {what}", &[("what", &stars::plain(words, NAME_CHARS))]);
        egui::WidgetInfo::selected(egui::Role::CheckBox, true, ticked, name)
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Shift+click selects every message up to this one"))
}

/// Whether `item` is something the person or the builder said, and is all there.
fn is_message(item: &FeedItem) -> bool {
    matches!(item, FeedItem::User(_) | FeedItem::Agent { streaming: false, .. })
}

/// Whether the item `id` can be starred and opened in its own window: a finished message that is
/// saved with the project.
pub fn is_kept(item: &FeedItem, id: &FeedId) -> bool {
    is_message(item) && id.number().is_some()
}

/// A message's words as the conversation shows them: the builder's without the lists it ends its
/// turn with, which the app reads. `None` for an item nobody said.
pub fn words(item: &FeedItem) -> Option<Cow<'_, str>> {
    match item {
        FeedItem::User(u) => Some(Cow::Borrowed(u.text())),
        FeedItem::Agent { text, .. } => Some(match craft_anything_engine::workspace::rounds::shown_reply(text) {
            Cow::Borrowed(s) => Cow::Borrowed(s.trim()),
            Cow::Owned(s) => Cow::Owned(s.trim().to_string()),
        }),
        _ => None,
    }
}

/// The message `id` in `feed`, if it is there.
pub fn find<'a>(feed: &'a Feed, id: &FeedId) -> Option<&'a FeedItem> {
    feed.get(feed.position(id)?).filter(|item| is_message(item))
}

/// The message the keyboard is in, with its project, for the commands that act on one; when it is
/// in none, says so.
pub fn focused(app: &mut CraftApp) -> Option<(PathBuf, FeedId)> {
    let root = app.workspace.as_ref()?.root.clone();
    let Some(id) = app.outline.focused.as_ref().filter(|(r, _)| *r == root).map(|(_, id)| id.clone()) else {
        app.toast(tr("Move the keyboard to a message first (Tab goes through its buttons)."), true);
        return None;
    };
    if find(&app.state.feed, &id).is_none() {
        app.toast(tr("That works on a finished message only: move the keyboard to one of yours or the builder's."), true);
        return None;
    }
    Some((root, id))
}

/// "Copy this message": the one the keyboard is in.
pub fn copy_focused(app: &mut CraftApp, ctx: &egui::Context) {
    let Some((_, id)) = focused(app) else { return };
    let Some(text) = find(&app.state.feed, &id).and_then(words).map(Cow::into_owned) else { return };
    ctx.copy_text(text);
    // Nothing on the page shows it, unlike a press of the button.
    app.toast(tr("Message copied."), false);
}

/// "Open this message in its own window": the one the keyboard is in.
pub fn open_focused(app: &mut CraftApp, ctx: &egui::Context) {
    if let Some((_, id)) = focused(app) {
        crate::message_window::open(app, ctx, &id);
    }
}
