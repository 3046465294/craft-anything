//! A project's saved selections as tools (R2.14): messages picked from its conversation and kept
//! under a name, so the app, the CLI and an MCP agent work on the same ones
//! (`workspace::selections`).

use super::follow_up_tools::by;
use super::star_tools::open;
use crate::feed::{self, Feed, FeedItem};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use crate::workspace::Workspace;
use crate::workspace::selections::{self, MAX_AI_SELECTIONS, MAX_MESSAGES, MAX_NAME_CHARS, MAX_SELECTIONS, Selection};
use craft_anything_evidence::ToolError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

pub const LIST_TOOL: &str = "project_selections_list";
pub const SHOW_TOOL: &str = "project_selection_show";
pub const SAVE_TOOL: &str = "project_selection_save";
pub const EDIT_TOOL: &str = "project_selection_edit";
pub const REMOVE_TOOL: &str = "project_selection_remove";

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: LIST_TOOL,
            title: "List a project's saved selections",
            summary: "The selections saved in the project, the oldest first: messages picked from its conversation and kept together under a name. Each has its `id`, `name`, `messages` (the conversation items' ids, as project_show gives them, in order), when it was saved (`saved_ms`) and, for one an AI saved, `added_by: agent` (absent for the person's own). `gone` counts its messages that are no longer in the conversation, which aren't listed; `empty` is true when none is left. `max` (the person's), `max_ai` (an AI's), `max_messages` and `max_name_chars` are the limits. project_selection_show gives the words.",
            beginner: "Shows the groups of messages saved in this project.",
            toolset: Toolset::Projects,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<ListParams>,
            run: project_selections_list,
        },
        ToolSpec {
            id: SHOW_TOOL,
            title: "Show a saved selection",
            summary: "One saved selection by its `id` (from project_selections_list) with its messages in the conversation's order: each one's `id`, who said it (`from`: `person` or `builder`), when (`at_ms`, null when unknown), its words as the conversation shows them (`text`) and how many messages of the conversation were left out between it and the one before it (`skipped`). Messages no longer in the conversation are counted in `gone`.",
            beginner: "Shows the messages in one saved group.",
            toolset: Toolset::Projects,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<SelectionParams>,
            run: project_selection_show,
        },
        ToolSpec {
            id: SAVE_TOOL,
            title: "Save a selection of messages",
            summary: "Keep messages of the project's conversation together under a name, to open again later: any of what the person or the builder said, by id (saved items' numbers from project_show), next to each other or not. They are kept in the conversation's order, each once, at most 200; the name is one line of at most 80 characters. A project keeps at most 100 of the person's, and 10 saved by an MCP client or a coding agent, which the app marks as saved by an AI. Only the ids are kept, not the words.",
            beginner: "Saves the messages you pick under a name.",
            toolset: Toolset::Projects,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<SaveParams>,
            run: project_selection_save,
        },
        ToolSpec {
            id: EDIT_TOOL,
            title: "Change a saved selection",
            summary: "Give a saved selection another `name`, other `messages` (they take the place of all it has), or both. An MCP client or a coding agent can change only one an AI saved (`added_by: agent`), never the person's own.",
            beginner: "Renames a saved group of messages, or changes what is in it.",
            toolset: Toolset::Projects,
            effects: Effects::WRITES_FILESYSTEM.union(Effects::MAY_DISCARD_DATA),
            requires: Requires::Nothing,
            input_schema: schema_of::<EditParams>,
            run: project_selection_edit,
        },
        ToolSpec {
            id: REMOVE_TOOL,
            title: "Remove a saved selection",
            summary: "Remove a saved selection by its `id` and return it; the messages themselves stay in the conversation. An MCP client or a coding agent can remove only one an AI saved (`added_by: agent`), never the person's own.",
            beginner: "Removes a saved group; its messages stay in the conversation.",
            toolset: Toolset::Projects,
            effects: Effects::WRITES_FILESYSTEM.union(Effects::MAY_DISCARD_DATA),
            requires: Requires::Nothing,
            input_schema: schema_of::<SelectionParams>,
            run: project_selection_remove,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// The project's folder.
    pub project: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectionParams {
    /// The project's folder.
    pub project: PathBuf,
    /// The selection's id (from project_selections_list).
    pub id: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveParams {
    /// The project's folder.
    pub project: PathBuf,
    /// The name to find it by, one line.
    pub name: String,
    /// The messages' ids: saved conversation items' numbers (from project_show), in any order.
    pub messages: Vec<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditParams {
    /// The project's folder.
    pub project: PathBuf,
    /// The selection's id (from project_selections_list).
    pub id: u32,
    /// Its new name; left out, it keeps the one it has.
    pub name: Option<String>,
    /// The ids of the messages it is to have instead; left out, it keeps the ones it has.
    pub messages: Option<Vec<u64>>,
}

/// `selection` as the tools give it, with only the messages still in `feed`.
fn row(selection: Selection, feed: &Feed) -> Value {
    let before = selection.messages.len();
    let Some(now) = selections::kept(vec![selection], feed).pop() else { return Value::Null };
    let (left, mut row) = (now.messages.len(), json!(now));
    row["gone"] = json!(before - left);
    row["empty"] = json!(left == 0);
    row
}

fn project_selections_list(_ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ListParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let saved = selections::read(&ws.root)?;
    let feed = feed::load(&ws);
    let rows: Vec<Value> = saved.into_iter().map(|s| row(s, &feed)).collect();
    Ok(ToolOutput::Value(json!({
        "project": ws.root,
        "count": rows.len(),
        "max": MAX_SELECTIONS,
        "max_ai": MAX_AI_SELECTIONS,
        "max_messages": MAX_MESSAGES,
        "max_name_chars": MAX_NAME_CHARS,
        "selections": rows,
    })))
}

fn project_selection_show(_ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: SelectionParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let selection = selections::read(&ws.root)?.into_iter().find(|s| s.id == p.id).ok_or_else(|| selections::missing(p.id))?;
    let feed = feed::load(&ws);
    let wanted = selection.messages.iter().copied().collect();
    let messages: Vec<Value> = selections::parts(&feed, &wanted)
        .into_iter()
        .filter_map(|part| {
            let (from, text) = match part.entry.item {
                FeedItem::User(u) => ("person", u.text().to_string()),
                FeedItem::Agent { text, .. } => ("builder", crate::workspace::rounds::shown_reply(text).trim().to_string()),
                _ => return None,
            };
            Some(json!({"id": part.entry.id, "from": from, "at_ms": part.entry.at_ms, "text": text, "skipped": part.skipped}))
        })
        .collect();
    let mut shown = row(selection, &feed);
    shown["messages"] = json!(messages);
    Ok(ToolOutput::Value(json!({"project": ws.root, "selection": shown})))
}

/// What a change returns: the selection as it now is, or as it was when removed, and how many the
/// project has.
fn changed(ws: &Workspace, key: &str, selection: Selection) -> ToolOutput {
    let count = selections::read(&ws.root).map(|l| l.len()).ok();
    ToolOutput::Value(json!({"project": ws.root, key: selection, "count": count}))
}

fn project_selection_save(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: SaveParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let selection = selections::save(&ws, &p.name, &p.messages, by(ctx))?;
    Ok(changed(&ws, "selection", selection))
}

fn project_selection_edit(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: EditParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let selection = selections::edit(&ws, p.id, p.name.as_deref(), p.messages.as_deref(), by(ctx))?;
    Ok(changed(&ws, "selection", selection))
}

fn project_selection_remove(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: SelectionParams = parse_params(params)?;
    let ws = open(&p.project)?;
    let selection = selections::remove(&ws, p.id, by(ctx))?;
    Ok(changed(&ws, "removed", selection))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::UserItem;
    use crate::workspace::TargetRef;
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_evidence::ErrorCode;

    /// The tools change the selections the app reads and give the words the conversation shows, in
    /// Clean room as the other project tools do; an AI can't change or remove the person's.
    #[test]
    fn the_tools_save_show_change_and_remove_selections_in_clean_room() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let mut feed = feed::load_for_write(&ws);
        feed.clear();
        feed.extend([
            FeedItem::User(UserItem::Text("Make a notes app\nwith tags".into())),
            FeedItem::User(UserItem::Text("And a dark theme".into())),
            FeedItem::Agent {
                text: "Done: notes save as you type.\n\n[changes]\n- Notes save by themselves. | files: a.js\n[/changes]\n".into(),
                streaming: false,
            },
        ]);
        feed::save(&ws.root, &mut feed).unwrap();
        let n: Vec<u64> = feed::load(&ws).entries().filter_map(|e| e.id.number()).collect();
        let mut session = crate::testing::session();
        session.settings.deep_mode = false;
        assert!(session.clean_room());
        let e = Engine::new(session);
        let ask = |caller, tool: &str, mut params: Value| {
            params["project"] = json!(ws.root);
            e.call(tool, params, CallOptions::new(caller)).map(|o| o.to_json()["result"].clone())
        };
        let call = |tool: &str, params: Value| ask(Caller::Cli, tool, params);
        let id = call(SAVE_TOOL, json!({"name": "Tags", "messages": [n[2], n[0]]})).unwrap()["selection"]["id"].clone();
        assert_eq!(selections::list(&ws).unwrap()[0].messages, [n[0], n[2]], "the tool wrote the engine's selections");
        let shown = call(SHOW_TOOL, json!({"id": id})).unwrap()["selection"].clone();
        let of = |key: &str| shown["messages"].as_array().unwrap().iter().map(|m| m[key].clone()).collect::<Vec<_>>();
        assert_eq!(of("from"), ["person", "builder"]);
        assert_eq!(of("text"), ["Make a notes app\nwith tags", "Done: notes save as you type."], "without the builder's change list");
        assert_eq!(of("skipped"), [0, 1]);
        for ai in [Caller::Mcp, Caller::Agent] {
            assert_eq!(ask(ai, EDIT_TOOL, json!({"id": id, "name": "Taken"})).unwrap_err().code, ErrorCode::NoPermission, "{ai:?}");
            assert_eq!(ask(ai, REMOVE_TOOL, json!({"id": id})).unwrap_err().code, ErrorCode::NoPermission, "{ai:?}");
            let own = ask(ai, SAVE_TOOL, json!({"name": "Its own", "messages": [n[1]]})).unwrap()["selection"].clone();
            assert_eq!(own["added_by"], "agent", "{ai:?}");
            ask(ai, REMOVE_TOOL, json!({"id": own["id"]})).unwrap();
        }
        call(EDIT_TOOL, json!({"id": id, "name": "Theme", "messages": [n[1]]})).unwrap();
        let mut feed = feed::load_for_write(&ws);
        feed.remove(1);
        feed::save(&ws.root, &mut feed).unwrap();
        let listed = call(LIST_TOOL, json!({})).unwrap();
        let row = &listed["selections"][0];
        assert_eq!((&row["name"], &row["gone"], &row["empty"]), (&json!("Theme"), &json!(1), &json!(true)), "said to be empty, not gone");
        call(REMOVE_TOOL, json!({"id": id})).unwrap();
        assert_eq!(call(SHOW_TOOL, json!({"id": id})).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(call(LIST_TOOL, json!({})).unwrap()["count"], 0);
    }
}
