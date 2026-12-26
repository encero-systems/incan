//! Editor-mediated compile-time trust actions backed by Oven's user-configuration command.

use super::{
    ADD_TRUST_COMMAND, CodeAction, CodeActionKind, CodeActionOrCommand, Command, Diagnostic, HashMap,
    IncanLanguageServer, MessageActionItem, MessageType, NumberOrString, Result, json,
};
use incan_platform_clock::without_window;

use std::path::Path;
use std::process::Command as Process;

/// The entry kinds that take one operand: a publisher scope, a Loaf identity, a project root or a repository URL.
const ONE_OPERAND_KINDS: [&str; 4] = ["publisher", "loaf", "project", "repository"];
/// The entry kind that takes a repository URL and one of its commits.
const COMMIT_KIND: &str = "commit";

/// One exact trust entry offered by Oven after unattended preparation stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TrustEntry {
    /// Oven's entry kind: publisher, Loaf, project, repository or commit.
    kind: String,
    /// The entry's operands: one for every kind but `commit`, which names a repository URL and one of its commits.
    operands: Vec<String>,
}

/// Read the machine-invocable command from each stable missing-trust stop without re-deciding policy in the editor.
///
/// A commit entry's operands are its repository URL and its commit, split at the last space: a canonical repository
/// URL holds no space and a commit is hexadecimal. Every other kind keeps the rest of the line as its one operand, so
/// a project path may hold spaces.
pub(super) fn trust_entries_from_stop(stop: &str) -> Vec<TrustEntry> {
    let mut entries = Vec::new();
    for line in stop.lines() {
        let Some(command) = line
            .trim()
            .strip_prefix("trust with `oven trust add ")
            .and_then(|value| value.strip_suffix('`'))
        else {
            continue;
        };
        let Some((kind, rest)) = command.split_once(' ') else {
            continue;
        };
        let operands = if kind == COMMIT_KIND {
            match rest.rsplit_once(' ') {
                Some((url, commit)) => vec![url.to_string(), commit.to_string()],
                None => continue,
            }
        } else if ONE_OPERAND_KINDS.contains(&kind) {
            vec![rest.to_string()]
        } else {
            continue;
        };
        if operands.iter().any(String::is_empty) {
            continue;
        }
        let entry = TrustEntry {
            kind: kind.to_string(),
            operands,
        };
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries
}

/// Whether a diagnostic is the unattended compile-time trust refusal that can offer a trust action.
pub(super) fn diagnostic_is_not_trusted(diagnostic: &Diagnostic) -> bool {
    matches!(
        diagnostic.code.as_ref(),
        Some(NumberOrString::String(code)) if code == "INCAN-T0134"
    )
}

/// Build the standard LSP quick fix whose command carries only the entry Oven already chose.
pub(super) fn trust_code_action(entry: &TrustEntry) -> CodeActionOrCommand {
    let mut arguments = vec![json!(entry.kind)];
    arguments.extend(entry.operands.iter().map(|operand| json!(operand)));
    CodeActionOrCommand::CodeAction(CodeAction {
        title: format!("Trust {} {}", entry.kind, entry.operands.join(" ")),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: None,
        edit: None,
        command: Some(Command {
            title: "Add compile-time trust entry".to_string(),
            command: ADD_TRUST_COMMAND.to_string(),
            arguments: Some(arguments),
        }),
        is_preferred: Some(false),
        disabled: None,
        data: None,
    })
}

impl IncanLanguageServer {
    /// Confirm and apply one exact Oven trust entry. No project file is edited: `oven trust add` owns the user policy.
    pub(super) async fn execute_add_trust(
        &self,
        arguments: Vec<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>> {
        let entry = match trust_entry_from_arguments(&arguments) {
            Ok(entry) => entry,
            Err(error) => return Ok(Some(json!({ "error": error }))),
        };
        let confirmation = "Add trust entry".to_string();
        let selected = self
            .client
            .show_message_request(
                MessageType::WARNING,
                format!(
                    "Trust {} {} to run its compile-time code during unattended editor analysis?",
                    entry.kind,
                    entry.operands.join(" ")
                ),
                Some(vec![MessageActionItem {
                    title: confirmation.clone(),
                    properties: HashMap::new(),
                }]),
            )
            .await?;
        if !selected.is_some_and(|action| action.title == confirmation) {
            return Ok(Some(json!({ "applied": false })));
        }
        let applied = tokio::task::spawn_blocking(move || run_trust_add(&entry)).await;
        match applied {
            Ok(Ok(message)) => Ok(Some(json!({ "applied": true, "message": message }))),
            Ok(Err(error)) => Ok(Some(json!({ "error": error }))),
            Err(error) => Ok(Some(json!({ "error": format!("trust update failed: {error}") }))),
        }
    }
}

/// Decode the fixed command arguments and reject callers that try to smuggle Oven options through an operand.
///
/// The arguments are `[kind, value]` for a publisher, Loaf, project or repository entry, and `[kind, url, commit]`
/// for a commit entry.
fn trust_entry_from_arguments(arguments: &[serde_json::Value]) -> std::result::Result<TrustEntry, String> {
    let Some((kind, operands)) = arguments.split_first() else {
        return Err(format!(
            "{ADD_TRUST_COMMAND} expects [kind, value] or [commit, url, commit]"
        ));
    };
    let kind = kind
        .as_str()
        .filter(|kind| *kind == COMMIT_KIND || ONE_OPERAND_KINDS.contains(kind))
        .ok_or_else(|| "trust kind must be publisher, loaf, project, repository or commit".to_string())?;
    let expected = if kind == COMMIT_KIND { 2 } else { 1 };
    if operands.len() != expected {
        return Err(format!("trust kind {kind} takes {expected} operand(s)"));
    }
    let operands = operands
        .iter()
        .map(|operand| {
            operand
                .as_str()
                .filter(|value| !value.is_empty() && !value.starts_with('-'))
                .map(str::to_string)
                .ok_or_else(|| "a trust operand must be a non-option string".to_string())
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(TrustEntry {
        kind: kind.to_string(),
        operands,
    })
}

/// Run the sibling compiler under Oven's executable name so the command edits the ordinary user policy.
fn run_trust_add(entry: &TrustEntry) -> std::result::Result<String, String> {
    let server = std::env::current_exe().map_err(|error| format!("cannot locate the language server: {error}"))?;
    let mut command = trust_add(&server, entry);
    let output = without_window(&mut command)
        .output()
        .map_err(|error| format!("cannot run {}: {error}", Path::new(command.get_program()).display()))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The `oven trust add` command for `entry`, started from the programs installed beside the language server.
fn trust_add(server: &Path, entry: &TrustEntry) -> Process {
    let mut command = sibling_oven(server);
    command.arg("trust").arg("add").arg(&entry.kind).args(&entry.operands);
    command
}

/// The compiler beside `server`, started under the name `oven`: the name a program is started by selects Oven.
#[cfg(unix)]
fn sibling_oven(server: &Path) -> Process {
    use std::os::unix::process::CommandExt;
    let mut command = Process::new(server.with_file_name("incan"));
    command.arg0("oven");
    command
}

/// Windows starts a program under its own file name only, so this is the `oven.exe` an installation keeps beside
/// `incan.exe`: the same program under Oven's name.
#[cfg(not(unix))]
fn sibling_oven(server: &Path) -> Process {
    Process::new(server.with_file_name(format!("oven{}", std::env::consts::EXE_SUFFIX)))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{TrustEntry, json, trust_add, trust_entries_from_stop, trust_entry_from_arguments};

    /// One expected entry.
    fn entry(kind: &str, operands: &[&str]) -> TrustEntry {
        TrustEntry {
            kind: kind.to_string(),
            operands: operands.iter().map(|operand| operand.to_string()).collect(),
        }
    }

    /// Stable stops yield deduplicated exact entries, a Git Loaf's repository and commit entries among them, and
    /// ignore unrelated prose and a commit line without its commit.
    #[test]
    fn parses_offered_trust_entries() {
        let stop = concat!(
            "error[INCAN-T0134]: stopped\n",
            "  trust with `oven trust add publisher acme`\nnoise\n",
            "  trust with `oven trust add project /work/demo app`\n",
            "  trust with `oven trust add publisher acme`\n",
            "  trust with `oven trust add project C:\\work\\demo app`\n",
            "  trust with `oven trust add repository https://example.com/acme/words`\n",
            "  trust with `oven trust add commit https://example.com/acme/words 3f2a9c41d0c8`\n",
            "  trust with `oven trust add commit https://example.com/acme/words`",
        );
        assert_eq!(
            trust_entries_from_stop(stop),
            vec![
                entry("publisher", &["acme"]),
                entry("project", &["/work/demo app"]),
                entry("project", &[r"C:\work\demo app"]),
                entry("repository", &["https://example.com/acme/words"]),
                entry("commit", &["https://example.com/acme/words", "3f2a9c41d0c8"]),
            ]
        );
    }

    /// Command arguments admit the five policy entry kinds with their operand counts and reject option-shaped
    /// operands.
    #[test]
    fn validates_trust_command_arguments() {
        assert!(trust_entry_from_arguments(&[json!("loaf"), json!("acme/tools")]).is_ok());
        assert!(trust_entry_from_arguments(&[json!("repository"), json!("https://example.com/acme/words")]).is_ok());
        assert_eq!(
            trust_entry_from_arguments(&[json!("commit"), json!("https://example.com/w"), json!("3f2a")]),
            Ok(entry("commit", &["https://example.com/w", "3f2a"]))
        );
        assert!(trust_entry_from_arguments(&[json!("commit"), json!("https://example.com/w")]).is_err());
        assert!(
            trust_entry_from_arguments(&[json!("commit"), json!("https://example.com/w"), json!("--all")]).is_err()
        );
        assert!(trust_entry_from_arguments(&[json!("loaf"), json!("acme/tools"), json!("extra")]).is_err());
        assert!(trust_entry_from_arguments(&[json!("publisher"), json!("--help")]).is_err());
        assert!(trust_entry_from_arguments(&[json!("mode"), json!("observe")]).is_err());
    }

    /// The entry is added by the compiler beside the language server under Oven's name, with every operand as one
    /// argument.
    #[test]
    fn the_sibling_program_adds_the_entry_under_ovens_name() {
        let folder = Path::new("an installation").join("bin");
        let command = trust_add(&folder.join("incan-lsp"), &entry("project", &["/work/demo app"]));
        let program = if cfg!(windows) { "oven.exe" } else { "incan" };
        assert_eq!(command.get_program(), folder.join(program));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["trust", "add", "project", "/work/demo app"]
        );
        #[cfg(unix)]
        assert!(format!("{command:?}").contains("\"oven\" \"trust\""));
    }

    /// Started on Windows, the program finds itself under Oven's name.
    #[cfg(windows)]
    #[test]
    fn a_started_sibling_is_named_oven() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let system = std::env::var_os("SystemRoot").ok_or("Windows has no SystemRoot")?;
        std::fs::copy(
            Path::new(&system).join(r"System32\cmd.exe"),
            folder.path().join("oven.exe"),
        )?;
        let output = super::sibling_oven(&folder.path().join("incan-lsp.exe"))
            .args(["/d", "/c", "echo %CMDCMDLINE%"])
            .output()?;
        let started = String::from_utf8_lossy(&output.stdout).to_lowercase();
        assert!(started.contains("oven.exe"), "{started}");
        Ok(())
    }
}
