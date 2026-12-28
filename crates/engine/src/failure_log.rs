//! Logs of failed runs, one file each, to open and inspect when something goes wrong: what ran,
//! what it printed, and what we made of it. They stay on this computer, readable only by its
//! owner. The person's message is never written, and secret-looking flags are masked
//! ([`craft_anything_platform::process::printable_command`]).

use crate::journal::scrubbed_line;
use craft_anything_evidence::{ErrorCode, ToolError};
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Logs kept; the oldest go first.
const KEEP: usize = 50;
/// The most of each output stream kept in a log.
const MAX_STREAM_BYTES: usize = 256 * 1024;
const HIDDEN: &str = "[hidden]";

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The folder for failure logs inside a config folder.
pub fn dir_in(config_dir: &Path) -> PathBuf {
    config_dir.join("logs")
}

/// Everything known about a failed run.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// What failed, in words.
    pub what: String,
    /// What ran, with the person's message left out.
    pub command: String,
    /// A command that tests the program without a message.
    pub check: String,
    /// What we made of it.
    pub diagnosis: Option<String>,
    /// The error, when the program didn't run to an exit code.
    pub error: Option<String>,
    pub cwd: Option<PathBuf>,
    pub exit_code: Option<i32>,
    pub duration: Option<Duration>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Credential values the run was given (a key sent to the agent). They are hidden wherever they
    /// appear in the log, whatever shape they have.
    pub known_secrets: Vec<String>,
}

/// `text` with the known credential values hidden, then what looks like one hidden by its form.
/// Line breaks and spacing stay as they were. Use it for any agent output, error or command text
/// that is written to a log or shown to the person.
pub fn scrubbed(text: &str, known_secrets: &[String]) -> String {
    // Every nonempty value we were given is hidden, whatever its length: we were told it is a
    // credential, and that outranks the chance of hiding ordinary text. A very short one (a single
    // character) can therefore mangle a log; that is the price of never leaking a short key. Empty
    // values are dropped, since an empty pattern would match between every character.
    let mut known: Vec<&str> = known_secrets.iter().map(|k| k.trim()).filter(|k| !k.is_empty()).collect();
    // The longest first, so a secret that contains a shorter one is hidden whole.
    known.sort_by_key(|k| Reverse(k.len()));
    let mut out = text.to_string();
    for secret in known {
        out = out.replace(secret, HIDDEN);
    }
    scrubbed_line(&out)
}

fn stream(name: &str, bytes: &[u8], known_secrets: &[String]) -> String {
    if bytes.is_empty() {
        return format!("--- {name}: empty ---\n");
    }
    // Hidden before the cut, so a secret that straddles it can't be left half-shown.
    let text = scrubbed(&String::from_utf8_lossy(bytes), known_secrets);
    let mut start = text.len().saturating_sub(MAX_STREAM_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let kept = text.get(start..).unwrap_or_default();
    let note = if start > 0 { format!(" (the last {} of {} bytes kept)", text.len() - start, text.len()) } else { String::new() };
    format!("--- {name}{note} ---\n{kept}\n")
}

fn render(r: &Report, date: &str, time: &str) -> String {
    let known = &r.known_secrets;
    let mut s = format!("Craft Anything {} failure log\nWhen: {date} {time} UTC\nWhat: {}\n", env!("CARGO_PKG_VERSION"), scrubbed(&r.what, known));
    if let Some(d) = &r.diagnosis {
        s.push_str(&format!("Diagnosis: {}\n", scrubbed(d, known)));
    }
    if let Some(e) = &r.error {
        s.push_str(&format!("Error: {}\n", scrubbed(e, known)));
    }
    if let Some(c) = r.exit_code {
        s.push_str(&format!("Exit code: {c}\n"));
    }
    if let Some(d) = r.duration {
        s.push_str(&format!("Ran for: {:.1} s\n", d.as_secs_f64()));
    }
    if let Some(c) = &r.cwd {
        s.push_str(&format!("Working folder: {}\n", c.display()));
    }
    s.push_str(&format!("\nTo test the program:\n{}\n\nWhat ran (the message is left out):\n{}\n\n", scrubbed(&r.check, known), scrubbed(&r.command, known)));
    s.push_str(&stream("stderr", &r.stderr, known));
    s.push('\n');
    s.push_str(&stream("stdout", &r.stdout, known));
    s
}

/// Write a log into `dir`, creating it, and return its path. Removes the oldest beyond [`KEEP`].
pub fn write(dir: &Path, report: &Report) -> Result<PathBuf, ToolError> {
    std::fs::create_dir_all(dir).map_err(|e| ToolError::new(ErrorCode::FileError, format!("Couldn't create the log folder {}: {e}", dir.display())))?;
    let (_, date, time) = crate::journal::now_utc();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!("agent-{date}-{}-{}-{n}.log", time.replace(':', ""), std::process::id());
    let path = dir.join(name);
    craft_anything_platform::write_atomic_private(&path, render(report, &date, &time).as_bytes())?;
    prune(dir, KEEP);
    Ok(path)
}

/// Failing to tidy up never fails the run; the next write tries again.
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "log") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("agent-")))
        .collect();
    // Names start with the date and time, so they sort oldest first.
    logs.sort();
    for old in logs.iter().take(logs.len().saturating_sub(keep)) {
        if let Err(e) = std::fs::remove_file(old) {
            log::warn!("couldn't remove the old log {}: {e}", old.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_holds_what_is_known_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let report = Report {
            what: "X".into(),
            command: "x --go".into(),
            check: "x --version".into(),
            exit_code: Some(2),
            stderr: b"boom".to_vec(),
            ..Default::default()
        };
        let path = write(&dir.path().join("logs"), &report).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for part in ["What: X", "Exit code: 2", "x --go", "x --version", "boom", "--- stdout: empty ---"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn long_output_keeps_its_end_and_says_so() {
        let mut out = vec![b'a'; MAX_STREAM_BYTES + 10];
        out.extend_from_slice(b"the end");
        let s = stream("stderr", &out, &[]);
        assert!(s.ends_with("the end\n") && s.contains("the last") && s.len() < MAX_STREAM_BYTES + 100);
    }

    /// Synthetic markers in a run's output, error and command never reach the log; ordinary
    /// diagnostic text does. The markers are not real credentials.
    #[test]
    fn a_log_hides_credentials_and_keeps_the_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let known = vec!["SYNTH-KNOWN-VALUE-7".to_string()];
        let report = Report {
            what: "Agent (Synth)".into(),
            command: "agent --token SYNTH-FLAG-VALUE-8 run".into(),
            check: "agent --version".into(),
            error: Some("request refused: Authorization: Bearer SYNTH-BEARER-9".into()),
            exit_code: Some(1),
            stderr: b"auth failed for SYNTH-KNOWN-VALUE-7\nAPI_KEY=SYNTH-ASSIGN-10\nwarning: tokens: 12 used\nmissing file src/main.rs:4".to_vec(),
            stdout: b"clone https://user:ghp_SYNTHURL11abcdef@git.example.test/x.git\nbuild finished".to_vec(),
            known_secrets: known,
            ..Default::default()
        };
        let path = write(&dir.path().join("logs"), &report).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for marker in ["SYNTH-KNOWN-VALUE-7", "SYNTH-FLAG-VALUE-8", "SYNTH-BEARER-9", "SYNTH-ASSIGN-10", "ghp_SYNTHURL11abcdef"] {
            assert!(!text.contains(marker), "{marker} reached the log: {text}");
        }
        for kept in ["warning: tokens: 12 used", "missing file src/main.rs:4", "build finished", "Exit code: 1", "agent --version"] {
            assert!(text.contains(kept), "{kept} was lost: {text}");
        }
    }

    #[test]
    fn known_values_are_hidden_longest_first_whatever_their_length() {
        let known = vec!["abc".to_string(), "SYNTH-LONG-KEY-12".to_string(), "SYNTH-LONG".to_string()];
        let out = scrubbed("a SYNTH-LONG-KEY-12 b abc c", &known);
        assert_eq!(out, "a [hidden] b [hidden] c", "the long value is hidden whole, and so is the short one");
        assert_eq!(scrubbed("a\n  b", &[]), "a\n  b", "line breaks and spacing are kept");
        let empty = vec![String::new(), "  ".to_string()];
        assert_eq!(scrubbed("a b", &empty), "a b", "an empty value is not a pattern that matches everywhere");
    }

    #[test]
    fn old_logs_are_removed_and_other_files_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("agent-2026-01-0{i}.log")), "").unwrap();
        }
        std::fs::write(dir.path().join("notes.log"), "").unwrap();
        prune(dir.path(), 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["agent-2026-01-03.log", "agent-2026-01-04.log", "notes.log"]);
    }
}
