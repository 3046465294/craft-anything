//! Saved selections (R2.14): messages picked from a project's conversation, any of them and not only
//! ones next to each other, kept under a name to open again later. They are kept in the project as
//! [`SELECTIONS_FILE`], so they outlive the app, and the app, the CLI and an MCP agent work on the
//! same ones (`tools::selection_tools`).
//!
//! A selection names saved conversation items by their numbers (`feed::FeedId::number`), as a star
//! does (`super::stars`), and keeps no copy of their words. `feed.json` is never touched. A message
//! no longer in the conversation is dropped when the selections are read, without an error, and left
//! out of the next save. A selection that has lost every message that way stays, with none: its name
//! is the person's, so only a remove takes it away.
//!
//! Each says who saved it ([`AddedBy`]), as a queued request does. An AI may save its own and change
//! or remove those, never the person's; one the person changes becomes theirs.

use crate::feed::{self, Feed, FeedEntry};
use crate::versioned::{Step, upgrade};
use crate::workspace::Workspace;
use crate::workspace::follow_ups::AddedBy;
use crate::workspace::stars::{conversation, starrable};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::fs::read_file_capped;
use craft_anything_platform::sync::Mutex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::PoisonError;

/// Where a project's selections are kept: in the inbox, which is Craft Anything's own in every
/// project (as [`super::stars::STARS_FILE`]).
pub const SELECTIONS_FILE: &str = "inbox/selections.json";
/// The lock every change to [`SELECTIONS_FILE`] holds from its read to its write.
const SELECTIONS_LOCK: &str = "inbox/selections.lock";
/// The current format version. Bumping it means appending a step to [`STEPS`].
pub const SELECTIONS_VERSION: u32 = 1;
/// The oldest version this build reads; the file was new at it.
const FIRST_VERSION: u32 = 1;
const STEPS: &[Step<Value>] = &[];
const _: () = assert!(FIRST_VERSION + STEPS.len() as u32 == SELECTIONS_VERSION, "one step per selections.json version");
/// The most selections of the person's a project keeps.
pub const MAX_SELECTIONS: usize = 100;
/// The most an AI adds to those, so its own never use up the person's.
pub const MAX_AI_SELECTIONS: usize = 10;
/// The most messages in one selection.
pub const MAX_MESSAGES: usize = 200;
/// The longest name, in characters.
pub const MAX_NAME_CHARS: usize = 80;
/// A full file is well under this; anything bigger isn't one.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// One saved selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// Its number in this project, never given twice.
    pub id: u32,
    /// The name it was given.
    pub name: String,
    /// Its messages: the conversation items' numbers (their `id` in `project_show`), in the
    /// conversation's order, each once.
    pub messages: Vec<u64>,
    /// When it was saved or its messages last changed, in milliseconds since the Unix epoch.
    pub saved_ms: u64,
    /// Who saved it. Left out for the person's own.
    #[serde(default, skip_serializing_if = "AddedBy::is_person")]
    pub added_by: AddedBy,
}

/// The saved file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    /// The number the next selection gets.
    next_id: u32,
    items: Vec<Selection>,
}

/// One process's changes go one at a time; [`SELECTIONS_LOCK`] keeps other processes out.
static CHANGING: Mutex<()> = Mutex::new(());

/// The selections as saved, the oldest first. No file means none.
pub fn read(root: &Path) -> Result<Vec<Selection>, ToolError> {
    Ok(load(root)?.map(|s| s.items).unwrap_or_default())
}

/// `selections` without the messages that aren't in `feed`, the rest in the conversation's order.
/// One left with no message stays, empty.
pub fn kept(selections: Vec<Selection>, feed: &Feed) -> Vec<Selection> {
    let order: Vec<u64> = feed.entries().filter(|e| starrable(e.item)).filter_map(|e| e.id.number()).collect();
    selections
        .into_iter()
        .map(|mut s| {
            let wanted: HashSet<u64> = s.messages.iter().copied().collect();
            s.messages = order.iter().copied().filter(|n| wanted.contains(n)).collect();
            s
        })
        .collect()
}

/// A message of a selection as it is shown: its item, and how many messages of the conversation
/// were left out between it and the one shown before it (0 for the first).
pub struct Part<'a> {
    pub entry: FeedEntry<'a>,
    pub skipped: usize,
}

/// The messages of `feed` whose numbers are in `wanted`, in the conversation's order, with how many
/// were left out between two of them.
pub fn parts<'a>(feed: &'a Feed, wanted: &HashSet<u64>) -> Vec<Part<'a>> {
    let mut out: Vec<Part<'a>> = Vec::new();
    let mut skipped = 0;
    for entry in feed.entries().filter(|e| starrable(e.item)) {
        if entry.id.number().is_some_and(|n| wanted.contains(&n)) {
            out.push(Part { entry, skipped: std::mem::take(&mut skipped) });
        } else if !out.is_empty() {
            skipped += 1;
        }
    }
    out
}

/// Save a selection of `messages` as `name`. Refused, saving nothing, when the name is empty, too
/// long or more than one line, when a number isn't a saved message of this conversation, and past
/// the limits.
pub fn save(ws: &Workspace, name: &str, messages: &[u64], by: AddedBy) -> Result<Selection, ToolError> {
    let name = checked_name(name)?;
    change(ws, |saved, feed| {
        let messages = checked_messages(feed, messages)?;
        let theirs = saved.items.iter().filter(|s| s.added_by.is_person()).count();
        let ais = saved.items.len() - theirs;
        if by.is_person() && theirs >= MAX_SELECTIONS {
            return Err(over(format!("{MAX_SELECTIONS} selections are already saved, the most a project keeps.")).with_remediation("Remove one first."));
        }
        // The whole too, since one of an AI's that the person changed is theirs.
        if !by.is_person() && (ais >= MAX_AI_SELECTIONS || saved.items.len() >= MAX_SELECTIONS + MAX_AI_SELECTIONS) {
            return Err(over(format!("{MAX_AI_SELECTIONS} selections an AI saved are already kept, the most a project keeps."))
                .with_remediation("Remove one an AI saved first (added_by: agent)."));
        }
        // Only a file that claims numbers near the limit runs out: one given twice would make the
        // file unreadable.
        let last = saved.items.iter().map(|s| s.id).max().unwrap_or(0);
        let next = last.checked_add(1).map(|after| saved.next_id.max(after)).and_then(|id| Some((id, id.checked_add(1)?)));
        let Some((id, after)) = next else {
            return Err(over(format!("{SELECTIONS_FILE} has no number left for another selection."))
                .with_remediation(format!("Keep a copy of {SELECTIONS_FILE} and move it out of the project folder; the selections start again empty.")));
        };
        saved.next_id = after;
        let selection = Selection { id, name, messages, saved_ms: crate::inbox::now_ms(), added_by: by };
        saved.items.push(selection.clone());
        Ok(selection)
    })
}

/// Give selection `id` another `name`, other `messages` (in place of the ones it has), or both.
/// Refused as [`save`] is, and to an AI for one of the person's.
pub fn edit(ws: &Workspace, id: u32, name: Option<&str>, messages: Option<&[u64]>, by: AddedBy) -> Result<Selection, ToolError> {
    if name.is_none() && messages.is_none() {
        return Err(ToolError::invalid("Nothing to change: no new name and no messages were given.").with_remediation("Pass a name, messages, or both."));
    }
    let name = name.map(checked_name).transpose()?;
    change(ws, |saved, feed| {
        let messages = messages.map(|m| checked_messages(feed, m)).transpose()?;
        let at = find(saved, id, by)?;
        let Some(selection) = saved.items.get_mut(at) else { return Err(missing(id)) };
        if let Some(name) = name {
            selection.name = name;
        }
        if let Some(messages) = messages {
            selection.messages = messages;
            selection.saved_ms = crate::inbox::now_ms();
        }
        if by.is_person() {
            selection.added_by = AddedBy::Person;
        }
        Ok(selection.clone())
    })
}

/// Remove selection `id` and return it. Its messages stay in the conversation. Refused to an AI for
/// one of the person's.
pub fn remove(ws: &Workspace, id: u32, by: AddedBy) -> Result<Selection, ToolError> {
    change(ws, |saved, _| {
        let at = find(saved, id, by)?;
        Ok(saved.items.remove(at))
    })
}

/// Where selection `id` is, if `by` may change it.
fn find(saved: &Saved, id: u32, by: AddedBy) -> Result<usize, ToolError> {
    let (at, selection) = saved.items.iter().enumerate().find(|(_, s)| s.id == id).ok_or_else(|| missing(id))?;
    if !by.is_person() && selection.added_by.is_person() {
        return Err(ToolError::new(ErrorCode::NoPermission, format!("Selection {id} is the person's: an agent can't change or remove it.")).with_remediation(
            "Save another selection, or ask the person to change it in the app or with the CLI. An agent may change or remove one an agent saved.",
        ));
    }
    Ok(at)
}

pub(crate) fn missing(id: u32) -> ToolError {
    ToolError::new(ErrorCode::NotFound, format!("This project has no saved selection {id}.")).with_remediation("List them with project_selections_list.")
}

fn over(message: String) -> ToolError {
    ToolError::new(ErrorCode::OverLimit, message)
}

/// `name` as it is kept, without the spaces around it.
fn checked_name(name: &str) -> Result<String, ToolError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ToolError::invalid("The selection needs a name.").with_remediation("Pass a few words to find it by."));
    }
    if name.chars().any(char::is_control) {
        return Err(ToolError::invalid("A selection's name is one line, without control characters."));
    }
    let long = name.chars().count();
    if long > MAX_NAME_CHARS {
        return Err(over(format!("The name is {long} characters; a selection's name has at most {MAX_NAME_CHARS}.")).with_remediation("Pass a shorter name."));
    }
    Ok(name.to_string())
}

/// `asked` in the conversation's order, each once; refused as a whole when one isn't a saved message
/// of `feed`, when there are none and when there are too many.
fn checked_messages(feed: &Feed, asked: &[u64]) -> Result<Vec<u64>, ToolError> {
    let wanted: HashSet<u64> = asked.iter().copied().collect();
    if wanted.is_empty() {
        return Err(ToolError::invalid("A selection needs at least one message.").with_remediation("Pass message ids from project_show's conversation."));
    }
    if wanted.len() > MAX_MESSAGES {
        return Err(
            over(format!("{} messages were given; a selection holds at most {MAX_MESSAGES}.", wanted.len())).with_remediation("Save them as two selections.")
        );
    }
    let mut messages = Vec::with_capacity(wanted.len());
    for entry in feed.entries() {
        let Some(n) = entry.id.number().filter(|n| wanted.contains(n)) else { continue };
        if !starrable(entry.item) {
            return Err(ToolError::invalid(format!("Item {n} isn't a message: only what you or the builder said can be in a selection."))
                .with_remediation("Leave out checks, problems, questions and work."));
        }
        messages.push(n);
    }
    if let Some(n) = asked.iter().find(|n| !messages.contains(n)) {
        return Err(ToolError::new(ErrorCode::NotFound, format!("This project's conversation has no saved item {n}."))
            .with_remediation("Take ids from project_show's conversation; a row not saved yet has a text id and can't be in a selection."));
    }
    Ok(messages)
}

/// Read, change and write the selections under the lock, first dropping the messages no longer in
/// the conversation (when it was read whole). The conversation is read under the lock too: an older
/// copy would lack a message another process has just added and saved in a selection, and it would
/// go from there. A file that can't be read, or one from a newer Craft Anything, is left as it is
/// and nothing is changed.
fn change<T>(ws: &Workspace, f: impl FnOnce(&mut Saved, &Feed) -> Result<T, ToolError>) -> Result<T, ToolError> {
    let root = &ws.root;
    if !root.is_dir() {
        return Err(ToolError::new(ErrorCode::FileError, "The project's folder isn't available, so its selections weren't changed."));
    }
    #[cfg(test)]
    super::stars::before_lock::run();
    let _one_at_a_time = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let _held = super::hold_lock(root, SELECTIONS_LOCK, || {
        ToolError::new(ErrorCode::TimedOut, "Another window is changing this project's selections.")
            .with_remediation("Try again in a moment. Nothing was changed.")
    })?;
    let mut saved = load(root)?.unwrap_or(Saved { version: SELECTIONS_VERSION, next_id: 1, items: Vec::new() });
    let (feed, whole) = conversation(ws);
    if whole {
        saved.items = kept(std::mem::take(&mut saved.items), &feed);
    }
    let out = f(&mut saved, &feed)?;
    saved.version = SELECTIONS_VERSION;
    let json = serde_json::to_vec_pretty(&saved).map_err(|e| ToolError::internal(e.to_string()))?;
    crate::project::write_atomic(&root.join(SELECTIONS_FILE), &json)?;
    Ok(out)
}

fn load(root: &Path) -> Result<Option<Saved>, ToolError> {
    let path = root.join(SELECTIONS_FILE);
    let bytes = match read_file_capped(&path, MAX_FILE_BYTES) {
        Ok(bytes) => bytes,
        // Only an absent path is no selections: a dangling link isn't replaced by a new file.
        Err(e) if e.code == ErrorCode::NotFound && std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
            return Ok(None);
        }
        Err(e) => return Err(unreadable(&e.message)),
    };
    let mut doc: Value = serde_json::from_slice(&bytes).map_err(|e| unreadable(&e.to_string()))?;
    let found = doc.get("version").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| unreadable("it has no version"))?;
    if found > SELECTIONS_VERSION {
        return Err(ToolError::unsupported(format!("{SELECTIONS_FILE} was saved by a newer Craft Anything, so its selections aren't read or changed here."))
            .with_remediation("Update Craft Anything to see and change them."));
    }
    let version = upgrade(&mut doc, found, FIRST_VERSION, STEPS).map_err(|e| unreadable(&e))?;
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("version".into(), Value::from(version));
    }
    let saved: Saved = serde_json::from_value(doc).map_err(|e| unreadable(&e.to_string()))?;
    if saved.items.len() > MAX_SELECTIONS + MAX_AI_SELECTIONS {
        return Err(unreadable("it holds more selections than a project keeps"));
    }
    let mut seen = HashSet::new();
    for s in &saved.items {
        if !seen.insert(s.id) {
            return Err(unreadable(&format!("two selections have the number {}", s.id)));
        }
        if s.messages.len() > MAX_MESSAGES {
            return Err(unreadable(&format!("selection {} holds more than {MAX_MESSAGES} messages", s.id)));
        }
        checked_name(&s.name).map_err(|e| unreadable(&e.message))?;
    }
    Ok(Some(saved))
}

fn unreadable(why: &str) -> ToolError {
    ToolError::invalid(format!("{SELECTIONS_FILE} couldn't be read ({why}), so this project's selections aren't known and nothing is saved over them."))
        .with_remediation(format!("Keep a copy of {SELECTIONS_FILE} and move it out of the project folder; the selections start again empty."))
}

/// The project's selections with the messages still in its saved conversation, the oldest first.
pub fn list(ws: &Workspace) -> Result<Vec<Selection>, ToolError> {
    Ok(kept(read(&ws.root)?, &feed::load(ws)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{FeedItem, UserItem};
    use crate::workspace::TargetRef;

    const ME: AddedBy = AddedBy::Person;
    const AI: AddedBy = AddedBy::Agent;

    fn said(text: &str) -> FeedItem {
        FeedItem::User(UserItem::Text(text.into()))
    }

    fn store(ws: &Workspace, items: Vec<FeedItem>) -> Vec<u64> {
        let mut feed = feed::load_for_write(ws);
        feed.clear();
        feed.extend(items);
        feed::save(&ws.root, &mut feed).unwrap();
        feed::load(ws).entries().filter_map(|e| e.id.number()).collect()
    }

    /// A project whose saved conversation is a message, a step and three more messages, with their
    /// numbers.
    fn project() -> (tempfile::TempDir, Workspace, Vec<u64>) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Selections", "A notes app", TargetRef::None).unwrap();
        let step = FeedItem::Step { step: crate::workspace::Step::Build, text: "Building".into() };
        let n = store(&ws, vec![said("Make a notes app"), step, said("Add tags"), said("Then a search box"), said("Try again")]);
        (dir, ws, n)
    }

    #[test]
    fn any_messages_are_kept_once_each_in_the_conversations_order() {
        let (_d, ws, n) = project();
        assert!(list(&ws).unwrap().is_empty(), "no file is no selections");
        let first = save(&ws, "  The tags  ", &[n[4], n[0], n[4]], ME).unwrap();
        assert_eq!((first.name.as_str(), first.messages.as_slice()), ("The tags", [n[0], n[4]].as_slice()));
        let second = save(&ws, "The tags", &[n[2]], ME).unwrap();
        assert_ne!(first.id, second.id, "two may share a name");
        assert_eq!(list(&ws).unwrap(), [first.clone(), second.clone()]);
        // What is left out between two is counted, messages only.
        let feed = feed::load(&ws);
        let shown: Vec<(u64, usize)> = parts(&feed, &[n[0], n[3], n[4]].into()).iter().map(|p| (p.entry.id.number().unwrap(), p.skipped)).collect();
        assert_eq!(shown, [(n[0], 0), (n[3], 1), (n[4], 0)]);
        let renamed = edit(&ws, first.id, Some("Search"), None, ME).unwrap();
        assert_eq!((renamed.name.as_str(), &renamed.messages), ("Search", &first.messages), "a new name leaves the messages");
        let changed = edit(&ws, first.id, None, Some(&[n[3], n[2]]), ME).unwrap();
        assert_eq!((changed.name.as_str(), changed.messages.as_slice()), ("Search", [n[2], n[3]].as_slice()));
        assert_eq!(remove(&ws, first.id, ME).unwrap(), changed);
        assert_eq!(remove(&ws, first.id, ME).unwrap_err().code, ErrorCode::NotFound, "gone is gone");
        remove(&ws, second.id, ME).unwrap();
        let third = save(&ws, "Later", &[n[0]], ME).unwrap();
        assert!(third.id > second.id, "a number is never given twice");
    }

    #[test]
    fn what_cannot_be_saved_is_refused_whole() {
        let (_d, ws, n) = project();
        let refused = |name: &str, messages: &[u64]| save(&ws, name, messages, ME).unwrap_err().code;
        assert_eq!(refused("Tags", &[n[0], n[1]]), ErrorCode::BadInput, "a step isn't a message");
        assert_eq!(refused("Tags", &[n[0], n[4] + 100]), ErrorCode::NotFound, "no such item");
        assert_eq!(refused("Tags", &[]), ErrorCode::BadInput);
        assert_eq!(refused("  ", &[n[0]]), ErrorCode::BadInput);
        assert_eq!(refused("two\nlines", &[n[0]]), ErrorCode::BadInput);
        assert_eq!(refused(&"n".repeat(MAX_NAME_CHARS + 1), &[n[0]]), ErrorCode::OverLimit);
        assert!(!ws.root.join(SELECTIONS_FILE).exists(), "nothing was written");
        let kept = save(&ws, &"é".repeat(MAX_NAME_CHARS), &[n[0]], ME).unwrap();
        assert_eq!(edit(&ws, kept.id, None, None, ME).unwrap_err().code, ErrorCode::BadInput);
        assert!(edit(&ws, kept.id, Some("New"), Some(&[n[1]]), ME).is_err());
        assert_eq!(list(&ws).unwrap(), [kept], "a refused change changes neither part");
    }

    #[test]
    fn a_message_that_is_gone_is_dropped_and_a_selection_left_empty_stays() {
        let (_d, ws, n) = project();
        let both = save(&ws, "Both", &[n[0], n[2]], ME).unwrap();
        let one = save(&ws, "One", &[n[2]], ME).unwrap();
        let mut feed = feed::load_for_write(&ws);
        feed.remove(2);
        feed::save(&ws.root, &mut feed).unwrap();
        let now: Vec<(u32, Vec<u64>)> = list(&ws).unwrap().into_iter().map(|s| (s.id, s.messages)).collect();
        assert_eq!(now, [(both.id, vec![n[0]]), (one.id, vec![])]);
        assert_eq!(read(&ws.root).unwrap(), [both.clone(), one.clone()], "reading changes nothing on disk");
        edit(&ws, both.id, Some("Renamed"), None, ME).unwrap();
        let saved: Vec<Vec<u64>> = read(&ws.root).unwrap().into_iter().map(|s| s.messages).collect();
        assert_eq!(saved, [vec![n[0]], vec![]], "the next save leaves the message out and keeps the empty one");
        // A damaged conversation is no reason to drop any.
        std::fs::write(ws.root.join(feed::FEED_FILE), "{damaged").unwrap();
        edit(&ws, one.id, Some("Still here"), None, ME).unwrap();
        assert_eq!(read(&ws.root).unwrap()[0].messages, [n[0]]);
    }

    /// A message added and saved in a selection by another process while a change waits for the lock
    /// stays in that selection.
    #[test]
    fn a_message_saved_just_before_the_lock_stays_in_its_selection() {
        use crate::workspace::stars::before_lock;
        type Change = fn(&Workspace, u32, u64);
        let changes: [Change; 3] = [
            |ws, _, n| drop(save(ws, "Another", &[n], ME).unwrap()),
            |ws, id, _| drop(edit(ws, id, Some("Renamed"), None, ME).unwrap()),
            |ws, id, _| drop(remove(ws, id, ME).unwrap()),
        ];
        for change in changes {
            let (_d, ws, n) = project();
            let mine = save(&ws, "Mine", &[n[0]], ME).unwrap();
            let other = ws.clone();
            before_lock::set(move || {
                feed::append(&other, said("And a dark theme")).unwrap();
                let new = feed::load(&other).entries().last().and_then(|e| e.id.number()).unwrap();
                save(&other, "Just added", &[new], AI).unwrap();
            });
            change(&ws, mine.id, n[0]);
            let kept = read(&ws.root).unwrap().into_iter().find(|s| s.name == "Just added").unwrap();
            assert!(kept.messages.len() == 1 && !n.contains(&kept.messages[0]), "{kept:?}");
        }
    }

    #[test]
    fn an_ai_changes_only_its_own_and_the_persons_change_makes_it_theirs() {
        let (_d, ws, n) = project();
        let mine = save(&ws, "Mine", &[n[0]], ME).unwrap();
        let its = save(&ws, "Its own", &[n[2]], AI).unwrap();
        assert_eq!(edit(&ws, mine.id, Some("Taken"), None, AI).unwrap_err().code, ErrorCode::NoPermission);
        assert_eq!(edit(&ws, mine.id, None, Some(&[n[2]]), AI).unwrap_err().code, ErrorCode::NoPermission);
        assert_eq!(remove(&ws, mine.id, AI).unwrap_err().code, ErrorCode::NoPermission);
        assert_eq!(edit(&ws, its.id, Some("Its other"), None, AI).unwrap().added_by, AI);
        assert_eq!(edit(&ws, its.id, None, Some(&[n[0], n[2]]), ME).unwrap().added_by, ME);
        assert_eq!(remove(&ws, its.id, AI).unwrap_err().code, ErrorCode::NoPermission, "it is the person's now");
        assert_eq!(list(&ws).unwrap().len(), 2);
    }

    #[test]
    fn selections_and_their_messages_are_limited_and_a_full_file_reads_back() {
        let (_d, ws, _) = project();
        let n = store(&ws, (0..=MAX_MESSAGES).map(|i| said(&format!("Message {i}"))).collect());
        assert_eq!(save(&ws, "All", &n, ME).unwrap_err().code, ErrorCode::OverLimit);
        let name = "\u{1F600}".repeat(MAX_NAME_CHARS);
        let whole = Selection { id: 1, name: name.clone(), messages: vec![(1 << 53) - 1; MAX_MESSAGES], saved_ms: u64::MAX, added_by: ME };
        let full = |theirs: usize, ais: usize| {
            let items = (0..theirs + ais).map(|i| Selection { id: i as u32 + 1, added_by: if i < theirs { ME } else { AI }, ..whole.clone() }).collect();
            let json = serde_json::to_vec_pretty(&Saved { version: SELECTIONS_VERSION, next_id: 1, items }).unwrap();
            std::fs::write(ws.root.join(SELECTIONS_FILE), json).unwrap();
        };
        full(MAX_SELECTIONS - 1, MAX_AI_SELECTIONS);
        assert_eq!(save(&ws, "One more", &n[..1], AI).unwrap_err().code, ErrorCode::OverLimit);
        save(&ws, "The person's last", &n[..1], ME).unwrap();
        assert_eq!(save(&ws, "One more", &n[..1], ME).unwrap_err().code, ErrorCode::OverLimit);
        // The person takes over one of the AI's: an AI can't fill its place past what a file holds.
        edit(&ws, MAX_SELECTIONS as u32, Some("Taken over"), None, ME).unwrap();
        assert_eq!(save(&ws, "One more", &n[..1], AI).unwrap_err().code, ErrorCode::OverLimit);
        assert_eq!(read(&ws.root).unwrap().len(), MAX_SELECTIONS + MAX_AI_SELECTIONS);
    }

    #[test]
    fn damaged_or_newer_files_are_refused_and_left_as_they_are() {
        let (_d, ws, n) = project();
        let path = ws.root.join(SELECTIONS_FILE);
        let item = |id: u64, name: &str, messages: &str| format!(r#"{{"id":{id},"name":"{name}","messages":[{messages}],"saved_ms":0}}"#);
        let file = |items: &[String]| format!(r#"{{"version":1,"next_id":1,"items":[{}]}}"#, items.join(","));
        let many: Vec<String> = (1..=(MAX_SELECTIONS + MAX_AI_SELECTIONS + 1) as u64).map(|i| item(i, "x", "1")).collect();
        for bytes in [
            "{unfinished".to_string(),
            r#"{"next_id":1,"items":[]}"#.into(),
            r#"{"version":0,"next_id":1,"items":[]}"#.into(),
            r#"{"version":2,"next_id":1,"items":[],"future":true}"#.into(),
            r#"{"version":1,"next_id":1,"items":[],"unexpected":true}"#.into(),
            file(&[item(1, "x", "\"one\"")]),
            file(&[item(1, "x", "1"), item(1, "y", "1")]),
            file(&[item(1, "", "1")]),
            file(&[item(1, &"n".repeat(MAX_NAME_CHARS + 1), "1")]),
            file(&[item(1, "x", &vec!["1"; MAX_MESSAGES + 1].join(","))]),
            file(&many),
            format!("{}{}", file(&[]), " ".repeat(MAX_FILE_BYTES as usize)),
        ] {
            let what: String = bytes.chars().take(90).collect();
            std::fs::write(&path, &bytes).unwrap();
            assert!(list(&ws).is_err(), "{what}");
            assert!(save(&ws, "New", &n[..1], ME).is_err(), "{what}");
            assert!(edit(&ws, 1, Some("New"), None, ME).is_err(), "{what}");
            assert!(remove(&ws, 1, ME).is_err(), "{what}");
            assert!(std::fs::read_to_string(&path).unwrap() == bytes, "the file is kept as it was: {what}");
        }
        std::fs::write(&path, r#"{"version":2,"items":[]}"#).unwrap();
        assert_eq!(list(&ws).unwrap_err().code, ErrorCode::NotSupported, "a newer file says to update");
    }

    /// A file that claims the last number there is refuses another selection rather than give that
    /// number twice, which would make it unreadable; what it holds can still be changed.
    #[test]
    fn a_file_with_no_number_left_takes_no_other_selection_and_stays_readable() {
        let (_d, ws, n) = project();
        let path = ws.root.join(SELECTIONS_FILE);
        let item = |id: u32| format!(r#"{{"id":{id},"name":"x","messages":[{}],"saved_ms":0}}"#, n[0]);
        for (next_id, id) in [(1, u32::MAX), (u32::MAX, u32::MAX), (u32::MAX, 1)] {
            let what = format!("next {next_id}, last {id}");
            std::fs::write(&path, format!(r#"{{"version":1,"next_id":{next_id},"items":[{}]}}"#, item(id))).unwrap();
            for _ in 0..2 {
                assert_eq!(save(&ws, "New", &n[..1], ME).unwrap_err().code, ErrorCode::OverLimit, "{what}");
            }
            assert_eq!(read(&ws.root).unwrap().len(), 1, "{what}");
            assert_eq!(edit(&ws, id, Some("Renamed"), None, ME).unwrap().name, "Renamed", "{what}");
            remove(&ws, id, ME).unwrap();
        }
    }
}
