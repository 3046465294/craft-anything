//! `rebuild`: the whole study → build → check workflow, headless. Questions and approvals are
//! answered on the terminal, or automatically with `--unattended` (first choice; approvals are
//! refused, so nothing outside the project happens without a person).

use crate::{Cli, Io, make_engine_in};
use clap::Args;
use craft_anything_ai::rebuild::{self, RebuildRun, RunEvent, RunOptions};
use craft_anything_ai::{AgentEvent, AiHub, BackendKind};
use craft_anything_engine::inbox::{Answer, Request, RequestKind};
use craft_anything_engine::workspace::{Workspace, rounds};
use craft_anything_evidence::ToolError;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Args)]
pub struct RebuildArgs {
    /// A web address, an absolute path to an app, game or file, or `-` for none. A folder that
    /// already holds a project keeps its saved target.
    pub target: String,
    /// What to make, in your words; a folder that already holds a project gets it as a follow-up.
    pub request: String,
    /// Where the new project folder goes (default: the projects folder from settings).
    #[arg(long, conflicts_with = "project_folder")]
    pub projects_dir: Option<PathBuf>,
    /// Start the new project in this folder itself (it's added to the project list). If it
    /// already has files, --existing says what they are; if it already holds a project, its saved
    /// target, settings and stack are kept and the request becomes a follow-up.
    #[arg(long, conflicts_with = "continue_in")]
    pub project_folder: Option<PathBuf>,
    /// With --project-folder that has files and isn't a project yet: `edit` (they're the app,
    /// edited in place) or `start-from` (material to start from; the app is built in app/ beside
    /// them).
    #[arg(long, requires = "project_folder", value_parser = ["edit", "start-from"])]
    pub existing: Option<String>,
    /// Continue an existing project folder; the request becomes a follow-up message.
    #[arg(long)]
    pub continue_in: Option<PathBuf>,
    /// With --continue-in: carry on where the project's last run stopped (paused, or the app or
    /// the computer stopped); the request is ignored.
    #[arg(long, requires = "continue_in")]
    pub resume: bool,
    /// The coding agent to use (an enabled backend name from `ai list`, or an installed agent
    /// such as `Claude Code`).
    #[arg(long)]
    pub backend: Option<String>,
    /// Refinement rounds after the first build.
    #[arg(long, default_value_t = 2)]
    pub rounds: u32,
    /// Answer questions with the first choice and refuse approvals, without asking.
    #[arg(long)]
    pub unattended: bool,
    /// What to build with: an engine (unity, unreal, godot, rust) or a stack's full name.
    /// New projects only; otherwise it's chosen from the request and target.
    #[arg(long)]
    pub build_with: Option<String>,
    /// Let the builder generate pictures and 3D models for a new game (needs a fal.ai key; paid
    /// within the project's asset budget). Change it later with `project-assets-allow`.
    #[arg(long)]
    pub generate_assets: bool,
}

pub fn rebuild(io: &mut Io<'_>, cli: &Cli, a: &RebuildArgs) -> i32 {
    match run(io, cli, a) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            errln!(io, "rebuild: {}", e.message);
            if let Some(r) = e.remediation {
                errln!(io, "  {r}");
            }
            1
        }
    }
}

/// Add the agent app this run asks for, or the first one found when no enabled AI can build.
fn ensure_agent(io: &mut Io<'_>, context: &crate::Context, hub: &AiHub, requested: Option<&str>) -> Result<(), ToolError> {
    let configured = hub.backends();
    // An enabled backend can build, so a run that names none needs no agent app.
    if requested.is_none() && configured.iter().any(|b| b.enabled) {
        return Ok(());
    }
    // A name that is configured is left alone (including a backend that is off): don't add a
    // second one under the same name; the run itself refuses a backend that is off.
    if requested.is_some_and(|name| configured.iter().any(|b| b.name == name)) {
        return Ok(());
    }
    // An explicit name may be an installed agent that isn't added yet: add only that one. With no
    // name, add the first agent found.
    let report = context.detect_report(hub);
    if let Some(d) = report.found.into_iter().find(|d| d.suggestion.kind == BackendKind::AgentCli && requested.is_none_or(|name| d.suggestion.name == name)) {
        errln!(io, "Using {} ({}).", d.suggestion.name, d.reason);
        hub.add_backend(d.suggestion, None)?;
    } else {
        // The agent may be there: say that a search for it gave no answer.
        for left_out in report.left_out.iter().filter(|l| l.part.finds_agents()) {
            errln!(io, "note: {}", left_out.message());
        }
    }
    Ok(())
}

/// The `rebuild` command: open or make the project, start the run, and print its events until it ends.
fn run(io: &mut Io<'_>, cli: &Cli, a: &RebuildArgs) -> Result<bool, ToolError> {
    let engine = make_engine_in(&cli.context, None, cli.deep_for_run())?;
    let hub = cli.context.hub(engine.clone());
    // Before the build starts, while no session lock is held (#1225).
    if let Err(e) = hub.ensure_session_id() {
        log::warn!("couldn't save the OpenCode Go session id: {e}");
    }
    if a.build_with.is_some() && a.continue_in.is_some() {
        return Err(ToolError::invalid("--build-with is for new projects; a project keeps the stack it was built with.")
            .with_remediation("Leave out --build-with, or start a new project."));
    }
    if a.generate_assets && a.continue_in.is_some() {
        return Err(ToolError::invalid("--generate-assets is for new projects.").with_remediation("Use project-assets-allow for an existing project."));
    }
    ensure_agent(io, &cli.context, &hub, a.backend.as_deref())?;
    // Refuse an unknown or switched-off name before opening or making a project: a command that
    // can't build must not leave a new folder behind.
    if let Some(name) = a.backend.as_deref() {
        rebuild::builder_backend(&hub.config(), Some(name))?;
    }
    let (ws, message) = match &a.continue_in {
        Some(dir) => (Workspace::open(&std::path::absolute(dir).map_err(|e| ToolError::io(dir.display(), e))?)?, (!a.resume).then(|| a.request.clone())),
        None => {
            use craft_anything_ai::rebuild::project::Place;
            use craft_anything_engine::workspace::ExistingFiles;
            let settings = engine.session().settings.clone();
            let existing = a.existing.as_deref().map(|e| if e == "edit" { ExistingFiles::Edit } else { ExistingFiles::StartFrom });
            let folder = a.project_folder.as_deref().map(std::path::absolute).transpose().map_err(|e| ToolError::io("--project-folder", e))?;
            let attached = folder.as_ref().is_some_and(|f| rebuild::project::has_project(f));
            if attached {
                if a.existing.is_some() {
                    return Err(ToolError::invalid("This folder already holds a project; use --continue-in to continue it."));
                }
                if a.build_with.is_some() {
                    return Err(ToolError::invalid("--build-with is for new projects; a project keeps the stack it was built with.")
                        .with_remediation("Leave out --build-with, or start a new project."));
                }
                if a.generate_assets {
                    return Err(
                        ToolError::invalid("--generate-assets is for new projects.").with_remediation("Use project-assets-allow for an existing project.")
                    );
                }
            }
            let place = match (&folder, &a.projects_dir) {
                (Some(f), _) => Place::At(f, existing),
                (None, Some(d)) => Place::In(d),
                (None, None) => Place::Projects,
            };
            // Generated assets are paid from the person's keys: only the person turns them on, not
            // a coding agent the app started (it runs this CLI with `AGENT_ENV` set).
            let agent = std::env::var_os(craft_anything_engine::AGENT_ENV).is_some();
            if agent && a.generate_assets {
                errln!(
                    io,
                    "craft-anything-cli: --generate-assets is ignored: a coding agent started by Craft Anything is running this command, and only the person can turn on generated assets. The project starts with them off."
                );
            }
            let generate_assets = a.generate_assets && !agent;
            let ws = rebuild::project::new_project(&settings, &a.target, &a.request, place, a.build_with.as_deref(), generate_assets, a.backend.as_deref())?;
            if folder.is_some() {
                engine.session().remember_project(&ws.root)?;
            }
            (ws, rebuild::project::attached_request(attached, &a.request))
        }
    };
    outln!(io, "Project: {}", ws.root.display());
    // The saved builder may be off or gone; say who builds once the run has started, so a failed
    // start doesn't claim an AI that never ran.
    let replacement = rebuild::builder_replacement(&hub.config(), &ws, a.backend.as_deref());
    // A follow-up shows in the project's feed as the person typed it.
    let shown = message.clone();
    let good_enough = engine.session().settings.build.good_enough;
    let opts = RunOptions {
        backend: a.backend.clone(),
        message,
        shown,
        continuing: a.resume,
        max_rounds: a.rounds,
        good_enough,
        beginner: !cli.json,
        clean_room: Some(engine.session().clean_room()),
        ..RunOptions::default()
    };
    let mut run = RebuildRun::start(&hub, ws, opts)?;
    if let Some(replacement) = replacement {
        errln!(io, "{}", rebuild::replaced_builder_notice(&replacement.saved, &replacement.used));
    }
    let mut ok = false;
    let mut words = Shown::default();
    loop {
        if cli.context.interrupt.is_set() {
            run.stop();
        }
        for e in run.poll() {
            match e {
                RunEvent::Step { step, text } => {
                    words.end(io);
                    outln!(io, "[{}] {text}", step.label());
                }
                RunEvent::Agent(e) => show_agent(io, &e, &mut words),
                RunEvent::Note { shown, .. } => {
                    words.end(io);
                    outln!(io, "  + {shown}");
                }
                RunEvent::Ask(r) => {
                    words.end_line(io);
                    let answer = if a.unattended { auto_answer(io, &r) } else { prompt_answer(io, &cli.context, &r) };
                    run.answer(&r.id, &answer)?;
                }
                RunEvent::Checked(c) => {
                    words.end(io);
                    match c.similarity {
                        Some(s) => outln!(io, "[Check {}] {s:.0}% alike — {}", c.shown_number(), c.note),
                        None => outln!(io, "[Check {}] {}", c.shown_number(), c.note),
                    }
                }
                RunEvent::Preview(url) => outln!(io, "Preview: {url}"),
                // Usage ordering is the app's business; the console has nothing to show for it.
                RunEvent::UsageSaved { .. } => {}
                RunEvent::TurnUsage { .. } => {}
                RunEvent::Finished { ok: o, message, paused } => {
                    words.end(io);
                    outln!(
                        io,
                        "{}",
                        if o {
                            format!("Done. {message}")
                        } else if paused {
                            message
                        } else {
                            format!("Stopped: {message}")
                        }
                    );
                    ok = o;
                }
            }
        }
        if !run.is_running() && run.poll().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(ok)
}

/// Print one of the builder's events: what it says as it comes, each tool it starts, its errors,
/// and the lines the project's activity log records for the rest (statuses and the end of each
/// turn on stdout, the agent's own stderr on stderr), in the log's words. A tool's result and a
/// permission the run answers itself are left to the log.
fn show_agent(io: &mut Io<'_>, e: &AgentEvent, words: &mut Shown) {
    match e {
        AgentEvent::TextDelta { text } => words.add(io, text),
        AgentEvent::ToolStarted { tool, input, .. } => {
            words.end(io);
            outln!(io, "  · {}", rebuild::activity::describe(tool, input, &[]).words());
        }
        AgentEvent::Error { message, remediation, log } => {
            words.end(io);
            outln!(io, "  ! {message}");
            if let Some(r) = remediation {
                outln!(io, "{r}");
            }
            if let Some(l) = log {
                outln!(io, "  log: {}", l.display());
            }
        }
        _ => {
            let Some((kind, said)) = rebuild::activity::agent_line(e) else { return };
            let line = rebuild::activity::logged(&said);
            if line.is_empty() {
                return;
            }
            // A line of the program's own may come in the middle of what the builder says; the
            // turn's end is the end of it.
            if matches!(e, AgentEvent::TurnDone { .. }) {
                words.end(io)
            } else {
                words.end_line(io)
            }
            match kind {
                // A program's own stderr goes on stderr, on a line of its own where both reach one terminal.
                rebuild::activity::LineKind::Output => errln!(io, "{line}"),
                _ => outln!(io, "  - {line}"),
            }
        }
    }
}

/// The builder's words as they are printed: like the app, without the change list and the proposed
/// next requests its replies end with, which the project's round keeps. What was printed can't be
/// taken back, so words that may be the start of one of those blocks wait until it is clear.
#[derive(Default)]
struct Shown {
    /// What it has said since the last event that ended its words.
    said: String,
    /// How much of `said` is printed, in bytes.
    printed: usize,
    /// The last line printed has no end yet.
    line_open: bool,
}

impl Shown {
    fn add(&mut self, io: &mut Io<'_>, text: &str) {
        self.said.push_str(text);
        let shown = rounds::shown_streaming(&self.said).len();
        self.print_to(io, shown);
    }

    /// Print what isn't printed yet of the first `to` bytes said.
    fn print_to(&mut self, io: &mut Io<'_>, to: usize) {
        let Some(new) = self.said.get(self.printed..to).filter(|new| !new.is_empty()) else { return };
        outp!(io, "{new}");
        self.line_open = !new.ends_with('\n');
        self.printed = to;
    }

    /// It stopped speaking: what was held back and turned out to be its own words is printed, and
    /// its change list as a plain list.
    fn end(&mut self, io: &mut Io<'_>) {
        let shown = rounds::shown_reply(&self.said).len();
        self.print_to(io, shown);
        self.end_line(io);
        if shown < self.said.len()
            && let Some(list) = rounds::parse_change_list(&self.said).filter(|l| !l.items.is_empty())
        {
            outln!(io, "What changed, in the builder's words:");
            for item in &list.items {
                outln!(io, "  - {}", item.text);
            }
        }
        self.said.clear();
        self.printed = 0;
    }

    fn end_line(&mut self, io: &mut Io<'_>) {
        if std::mem::take(&mut self.line_open) {
            outln!(io);
        }
    }
}

pub(crate) fn auto_answer(io: &mut Io<'_>, r: &Request) -> Answer {
    match r.kind {
        RequestKind::Question => {
            outln!(io, "? {} → {} (unattended)", r.title, r.choices.first().map(String::as_str).unwrap_or("no preference"));
            Answer {
                choice: r.choices.first().cloned(),
                text: r.choices.is_empty().then(|| "No preference; use your best judgement.".to_string()),
                ..Default::default()
            }
        }
        RequestKind::Approval => {
            outln!(io, "? {} → refused (unattended)", r.title);
            Answer { allow: Some(false), text: Some("Unattended run: actions outside the project aren't allowed.".into()), ..Default::default() }
        }
    }
}

fn read_line(context: &crate::Context) -> String {
    context.read_line().trim().to_string()
}

pub(crate) fn prompt_answer(io: &mut Io<'_>, context: &crate::Context, r: &Request) -> Answer {
    outln!(io, "\n? {}", r.title);
    if !r.detail.is_empty() {
        outln!(io, "  {}", r.detail.lines().take(12).collect::<Vec<_>>().join("\n  "));
    }
    match r.kind {
        RequestKind::Question => {
            for (i, c) in r.choices.iter().enumerate() {
                outln!(io, "  {}) {c}", i + 1);
            }
            outp!(io, "Your answer (number or text): ");
            let line = read_line(context);
            match line.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| r.choices.get(i)) {
                Some(c) => Answer { choice: Some(c.clone()), ..Default::default() },
                None => Answer { text: Some(line), ..Default::default() },
            }
        }
        // An approval with no kind of action (going past a spending limit) is only allowed once.
        RequestKind::Approval if r.action.is_none() => {
            outp!(io, "Allow? [y]es / [n]o: ");
            let line = read_line(context).to_lowercase();
            Answer { allow: Some(line.starts_with('y')), ..Default::default() }
        }
        RequestKind::Approval => {
            outp!(io, "Allow? [y]es / [a]lways for this project / [n]o: ");
            let line = read_line(context).to_lowercase();
            Answer { allow: Some(line.starts_with('y') || line.starts_with('a')), always: line.starts_with('a'), ..Default::default() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(events: &[AgentEvent]) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        {
            let mut io = Io::new(&mut out, &mut err);
            let mut words = Shown::default();
            for e in events {
                show_agent(&mut io, e, &mut words);
            }
        }
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn turn_done() -> AgentEvent {
        AgentEvent::TurnDone { backend: "B".into(), input_tokens: 5, output_tokens: 7, tokens_unknown: false, cost_usd: None, cost_is_estimate: false }
    }

    /// However the reply arrives, its block lines never print; the list prints as a plain one.
    #[test]
    fn the_builders_blocks_never_print_and_its_change_list_does_as_plain_lines() {
        let reply = "Made the page.\n\n[changes]\n- There's a page for notes. | files: index.html\n[/changes]\n\n[next]\n- Add a search box\n[/next]\n";
        for size in [1, 7, reply.len()] {
            let bytes: Vec<char> = reply.chars().collect();
            let mut events: Vec<AgentEvent> = bytes.chunks(size).map(|c| AgentEvent::TextDelta { text: c.iter().collect() }).collect();
            // A line of the agent's own in the middle of the block doesn't make it print.
            events.insert(events.len() / 2, AgentEvent::Output { text: "warning: slow disk".into() });
            events.push(turn_done());
            let (out, _) = shown(&events);
            assert!(out.starts_with("Made the page.\n"), "{size}: {out:?}");
            assert!(!out.contains('[') && !out.contains("files:"), "{size}: {out:?}");
            assert!(out.lines().any(|l| l.trim() == "- There's a page for notes."), "{size}: {out:?}");
        }
    }

    /// Words held back because they looked like a block's start print once it's clear they aren't.
    #[test]
    fn words_that_only_look_like_a_block_print_in_full() {
        let said = ["I set the ", "[next]", " table:\n", "[chan", "ged] it", " and\n[next]\n- half"];
        let mut events: Vec<AgentEvent> = said.iter().map(|t| AgentEvent::TextDelta { text: t.to_string() }).collect();
        events.push(turn_done());
        let (out, _) = shown(&events);
        assert!(out.starts_with(&said.concat()), "{out:?}");
    }

    #[test]
    fn a_status_is_printed_on_its_own_line_in_the_logs_words() {
        let status = AgentEvent::Status { text: "Task T2's check already passes before it's built,\nso a self-test step takes its place.".into() };
        let events = [AgentEvent::TextDelta { text: "Looking at it".into() }, status.clone()];
        let (out, err) = shown(&events);
        let Some((_, words)) = rebuild::activity::agent_line(&status) else { panic!("the log records a status") };
        let line = rebuild::activity::logged(&words);
        assert!(out.lines().any(|l| l.ends_with(&line)), "{out:?}");
        assert!(out.starts_with("Looking at it\n"), "the builder's open line ends first: {out:?}");
        assert!(err.is_empty());
    }

    #[test]
    fn the_builders_words_alone_print_as_they_came() {
        let events = [AgentEvent::TextDelta { text: "Built ".into() }, AgentEvent::TextDelta { text: "it.\nDone".into() }];
        assert_eq!(shown(&events), ("Built it.\nDone".to_string(), String::new()));
    }

    #[test]
    fn only_what_the_log_records_is_added_and_a_programs_stderr_stays_on_stderr() {
        let quiet = [
            AgentEvent::ToolFinished { call_id: "1".into(), tool: "Read".into(), ok: false, summary: "no such file".into(), evidence_id: None },
            AgentEvent::ConsentNeeded { call_id: "2".into(), tool: "Bash".into(), title: "Run it".into(), explanation: String::new() },
            AgentEvent::Raw { kind: craft_anything_ai::raw::RawKind::ToolResult, call_id: None, text: "everything".into() },
            AgentEvent::Status { text: "  ".into() },
        ];
        assert_eq!(shown(&quiet), (String::new(), String::new()), "the CLI prints nothing the log leaves out, and no empty lines");

        let turn =
            AgentEvent::TurnDone { backend: "B".into(), input_tokens: 5, output_tokens: 7, tokens_unknown: false, cost_usd: None, cost_is_estimate: false };
        let (out, err) = shown(&[AgentEvent::TextDelta { text: "Half".into() }, AgentEvent::Output { text: "warning: slow disk".into() }, turn.clone()]);
        assert!(err.contains("warning: slow disk") && !out.contains("warning"), "{out:?} / {err:?}");
        assert!(out.starts_with("Half\n"), "the builder's open line ends before its stderr: {out:?}");
        let Some((_, words)) = rebuild::activity::agent_line(&turn) else { panic!("the log records a turn's end") };
        assert!(out.contains(&rebuild::activity::logged(&words)), "{out:?}");
        assert!(!out.contains("\n\n"), "no blank line after the stderr line: {out:?}");
    }
}
