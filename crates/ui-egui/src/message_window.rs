//! A message of a project's conversation in a window of its own (R2.14), so it stays in view while
//! the conversation goes on: the whole message as the feed shows it, with Copy and Star. Several
//! can be open; opening a message again brings its window to the front.
//!
//! The window keeps no copy of the words: it shows the message from the open project's
//! conversation each time it is drawn, and says so when that project isn't open or the message is
//! gone. It is closed with its own close button or Esc. Where the system has no windows for it, it
//! is drawn inside the app's, as a build's activity is (`crate::activity_box`).

use crate::i18n::{tr, trf};
use crate::state::FeedItem;
use crate::theme::{self, ControlSize, Tokens};
use crate::widgets::NamedScroll as _;
use crate::{CraftApp, chat, feed_view, icons, message_actions, stars};
use craft_anything_ai::rebuild::feed::FeedId;
use craft_anything_engine::workspace::Workspace;
use egui::{Id, Key, Modifiers, RichText, Sense, Ui, Vec2, ViewportCommand, vec2};
use std::borrow::Cow;
use std::path::PathBuf;

const SIZE: Vec2 = vec2(560.0, 420.0);
const SMALLEST: Vec2 = vec2(280.0, 160.0);
/// What stays in view of the app's window around one drawn inside it, its title included.
const AROUND: Vec2 = vec2(48.0, 96.0);

/// A message with a window of its own.
#[derive(Clone, Debug)]
pub struct MessageWindow {
    /// Its project's folder and its id in the conversation.
    pub root: PathBuf,
    pub id: FeedId,
    /// Its project's name, and the window's title (who said it and that name), as last known:
    /// they are needed also while the project isn't open.
    project: String,
    title: String,
    /// To be brought to the front, and given the keyboard, when it is next drawn.
    front: bool,
    /// It is drawn inside the app's window.
    embedded: bool,
    /// What had the keyboard when it was opened, which gets it back from one inside the app's.
    from: Option<Id>,
}

impl MessageWindow {
    fn part(&self, part: &str) -> Id {
        Id::unique(("message-window", &self.root, &self.id, part))
    }

    /// The keyboard goes back to what had it, from a window inside the app's. The system moves it
    /// from a real one.
    fn give_back(&self, ctx: &egui::Context) {
        if let Some(from) = self.from.filter(|_| self.embedded) {
            ctx.memory_mut(|m| m.request_focus(from));
        }
    }
}

/// Open the open project's message `id` in its own window, or bring its window to the front.
pub fn open(app: &mut CraftApp, ctx: &egui::Context, id: &FeedId) {
    let Some(ws) = app.workspace.clone() else { return };
    if !message_actions::find(&app.state.feed, id).is_some_and(|item| message_actions::is_kept(item, id)) {
        return app.toast(tr("This message isn't saved yet, so it can't have its own window. Try again once the build has saved it."), true);
    }
    open_from(app, ctx, &ws, id);
}

/// [`open`] for a saved message of `ws`'s conversation, while the feed that draws it has the
/// conversation.
pub(crate) fn open_from(app: &mut CraftApp, ctx: &egui::Context, ws: &Workspace, id: &FeedId) {
    let (root, project) = (ws.root.clone(), ws.manifest.name.clone());
    // Last is on top, and the first that Esc closes.
    let window = match app.message_windows.iter().position(|w| w.root == root && w.id == *id) {
        Some(i) => MessageWindow { front: true, ..app.message_windows.remove(i) },
        None => MessageWindow {
            root,
            id: id.clone(),
            project,
            title: String::new(),
            front: true,
            embedded: ctx.embed_viewports(),
            from: ctx.memory(|m| m.focused()),
        },
    };
    app.message_windows.push(window);
}

/// Close the top message window drawn inside the app's own, for Esc there. False when there is
/// none; a real window has its own Esc.
pub(crate) fn close_top(app: &mut CraftApp, ctx: &egui::Context) -> bool {
    let Some(i) = app.message_windows.iter().rposition(|w| w.embedded) else { return false };
    app.message_windows.remove(i).give_back(ctx);
    true
}

/// The message a window shows this frame.
struct Shown<'a> {
    item: &'a FeedItem,
    words: Cow<'a, str>,
    who: feed_view::Mark,
    at_ms: Option<u64>,
    starred: bool,
}

/// What was pressed in a window this frame.
#[derive(Default)]
struct Pressed {
    close: bool,
    star: Option<bool>,
}

/// Draw every message's window that is open.
pub fn windows(app: &mut CraftApp, ctx: &egui::Context) {
    if app.message_windows.is_empty() {
        return;
    }
    let mut open = std::mem::take(&mut app.message_windows);
    let project = app.workspace.as_ref().map(|w| (w.root.clone(), w.manifest.name.clone(), w.manifest.builder.clone()));
    let builder = project.as_ref().and_then(|(_, _, b)| app.resolve_builder(b.as_deref())).unwrap_or_else(|| tr("The builder"));
    let starred = match &project {
        Some((root, ..)) if open.iter().any(|w| w.root == *root) => stars::of(app, root),
        _ => Default::default(),
    };
    let t = Tokens::get(ctx);
    let mut changes = Vec::new();
    open.retain_mut(|w| {
        let feed = &app.state.feed;
        let index = project.as_ref().filter(|(root, ..)| *root == w.root).and_then(|_| feed.position(&w.id));
        let message = index.and_then(|i| {
            let item = feed.get(i)?;
            Some(Shown {
                item,
                words: message_actions::words(item)?,
                who: feed_view::mark(feed_view::speaker_of(item, &builder)?, &t),
                at_ms: feed.at_ms(i),
                starred: w.id.number().is_some_and(|n| starred.contains(&n)),
            })
        });
        if let (Some(m), Some((_, name, _))) = (&message, &project) {
            w.project.clone_from(name);
            w.title = format!("{} · {name}", m.who.name);
        }
        let pressed = window(app, ctx, w, message.as_ref());
        changes.extend(pressed.star.map(|star| (w.id.clone(), star)));
        if pressed.close {
            w.give_back(ctx);
        }
        !pressed.close
    });
    app.message_windows = open;
    for (id, star) in changes {
        app.set_star(&id, star);
    }
}

fn window(app: &CraftApp, ctx: &egui::Context, w: &mut MessageWindow, message: Option<&Shown<'_>>) -> Pressed {
    let mut size = SIZE;
    if w.embedded {
        size = size.min((ctx.content_rect().size() - AROUND).max(SMALLEST));
    }
    let view = egui::ViewportBuilder::default().with_title(&w.title).with_inner_size(size).with_min_inner_size(SMALLEST);
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(w.part("window")), view, |ui, class| {
        w.embedded = class == egui::ViewportClass::EmbeddedWindow;
        let mut pressed = Pressed::default();
        let front = std::mem::take(&mut w.front);
        if !w.embedded {
            pressed.close = ui.input(|i| i.viewport().close_requested()) || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            if front {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(false));
                ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
            }
        } else if front {
            ui.ctx().move_to_top(ui.layer_id());
            // The first of its buttons there will be.
            let first = w.part(if message.is_some() { "copy the words" } else { "close" });
            ui.memory_mut(|m| m.request_focus(first));
        }
        let t = Tokens::get(ui.ctx());
        // Inside the app's window the frame and the title are egui's.
        let frame = if w.embedded { egui::Frame::new() } else { egui::Frame::new().fill(t.canvas).inner_margin(theme::pad::PANEL) };
        frame.show(ui, |ui| {
            head(ui, w, message, &mut pressed);
            ui.add_space(theme::space::SM);
            egui::ScrollArea::vertical().named(tr("Message")).id_salt("message").auto_shrink([false, false]).show(ui, |ui| match message {
                Some(m) if matches!(m.item, FeedItem::User(_)) => {
                    ui.add(egui::Label::new(RichText::new(&*m.words).color(t.text)).wrap());
                }
                Some(m) => chat::rich_text(ui, &m.words, app.beginner()),
                None => {
                    let why = if app.workspace.as_ref().is_none_or(|ws| ws.root != w.root) {
                        trf("{project} isn't open. Open it to see this message here again.", &[("project", &w.project)])
                    } else if crate::project::reading_conversation(app, &w.root) {
                        tr("Reading the conversation")
                    } else {
                        tr("This message is no longer in the conversation.")
                    };
                    ui.add(egui::Label::new(RichText::new(why).color(t.text_dim)).wrap());
                }
            });
        });
        pressed
    })
}

/// Who said it and when, and at the other end Copy, Star and, inside the app's window, Close.
fn head(ui: &mut Ui, w: &MessageWindow, message: Option<&Shown<'_>>, pressed: &mut Pressed) {
    let t = Tokens::get(ui.ctx());
    let side = ControlSize::Small.height();
    ui.horizontal(|ui| {
        ui.set_min_height(side);
        ui.spacing_mut().item_spacing.x = theme::space::XS;
        let buttons = usize::from(w.embedded) + if message.is_some() { 2 } else { 0 };
        let most = (ui.available_width() - buttons as f32 * (side + theme::space::XS)).max(1.0);
        if let Some(m) = message {
            icons::show(ui, m.who.icon, theme::icon::MD, m.who.tint);
            let mut job = egui::text::LayoutJob::default();
            job.append(&m.who.name, 0.0, egui::TextFormat { font_id: theme::medium(theme::LABEL), color: t.text, ..Default::default() });
            if let Some(at) = m.at_ms {
                let font_id = egui::FontId::proportional(theme::CAPTION);
                job.append(&crate::make::ago(at), theme::space::SM, egui::TextFormat { font_id, color: t.text_dim, ..Default::default() });
            }
            job.wrap = egui::text::TextWrapping::truncate_at_width((most - theme::icon::MD - 2.0 * theme::space::XS).max(1.0));
            let name = ui.fonts_mut(|f| f.layout_job(job));
            ui.add(egui::Label::new(name).selectable(false));
        }
        ui.add_space((ui.available_width() - buttons as f32 * (side + theme::space::XS)).max(0.0));
        let mut place = || ui.allocate_exact_size(Vec2::splat(side), Sense::hover()).0;
        let copy_and_star = message.map(|m| (m, place(), place()));
        let close = w.embedded.then(&mut place);
        if let Some((m, copy, star)) = copy_and_star {
            if icons::button_at(ui, copy, w.part("copy the words"), icons::Meaning::Copy.icon(), "Copy the message").clicked() {
                ui.ctx().copy_text(m.words.to_string());
            }
            if stars::toggle(ui, star, w.part("star"), m.starred).clicked() {
                pressed.star = Some(!m.starred);
            }
        }
        if let Some(at) = close {
            pressed.close |= icons::button_at(ui, at, w.part("close"), icons::Meaning::Close.icon(), "Close this window").clicked();
        }
    });
}
