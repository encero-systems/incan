//! Source formatting with the compiler's shared authored-file discovery and unit vocabulary.

use std::path::{Path, PathBuf};

use incan_driver::error::{CliError, CliResult, ExitCode};
use incan_driver::session::CompilationSession;
use incan_driver::sources::collect_incan_source_files;
use incan_driver::unit::UnitDescription;
use incan_format::{FormatConfig, format_parsed_source_with_config};
use incan_frontend::diagnostics;

mod replacement;

use replacement::AuthoredSource;

/// Format the authored files at `path`, or report required changes without writing in check mode.
pub(crate) fn format_files(path: &str, unit: &UnitDescription, check_mode: bool) -> CliResult<ExitCode> {
    let session = CompilationSession::for_formatting(unit)?;
    let files = source_files(Path::new(path))?;
    if files.is_empty() {
        return Err(CliError::failure("No .incn files found"));
    }
    let mut would_format = 0;
    let mut formatted_count = 0;
    let mut error_count = 0;
    for file in &files {
        let result = AuthoredSource::read(file)
            .map_err(|error| CliError::failure(format!("Error reading {}: {error}", file.display())))
            .and_then(|source| format_source(file, &source.text, &session).map(|formatted| (source, formatted)));
        let (source, formatted) = match result {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Error formatting {}: {}", file.display(), error.message);
                error_count += 1;
                continue;
            }
        };
        if source.text == formatted {
            continue;
        }
        if check_mode {
            println!("Would reformat: {}", file.display());
            would_format += 1;
            continue;
        }
        match source.replace(&formatted) {
            Ok(()) => {
                println!("Formatted: {}", file.display());
                formatted_count += 1;
            }
            Err(error) => {
                eprintln!("Error writing {}: {error}", file.display());
                error_count += 1;
            }
        }
    }
    if check_mode {
        if would_format > 0 || error_count > 0 {
            return Err(CliError::failure(format!(
                "\n{would_format} file(s) would be reformatted, {error_count} error(s)"
            )));
        }
        println!("✓ {} file(s) already formatted", files.len());
    } else {
        println!("\n✓ {formatted_count} file(s) formatted, {error_count} error(s)");
    }
    if error_count > 0 {
        return Err(CliError::new("", ExitCode::FAILURE));
    }
    Ok(ExitCode::SUCCESS)
}

/// Preserve explicit single-file formatting while directory discovery follows the compiler's common policy.
pub(crate) fn source_files(path: &Path) -> CliResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    if path.is_file() {
        if path.extension().is_some_and(|extension| extension == "incn") {
            files.push(path.to_path_buf());
        }
    } else {
        collect_incan_source_files(path, &mut files)
            .map_err(|error| CliError::failure(format!("cannot discover {}: {error}", path.display())))?;
        files.sort();
    }
    Ok(files)
}

/// Parse a file's syntax with its owning unit's admitted vocabulary before formatting its authored source; source
/// placement is checked only during compilation.
fn format_source(file: &Path, source: &str, session: &CompilationSession) -> CliResult<String> {
    let ast = session.parse_source_for_formatting(source).map_err(|errors| {
        CliError::failure(
            errors
                .iter()
                .map(|error| diagnostics::format_error(file.to_string_lossy().as_ref(), source, error))
                .collect::<String>(),
        )
    })?;
    format_parsed_source_with_config(source, &ast, FormatConfig::default())
        .map_err(|error| CliError::failure(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use incan_driver::unit::{UNIT_DESCRIPTION_SCHEMA, UnitDescription};

    use super::format_files;

    /// Count changed and unparseable files independently and leave every file intact in check mode.
    #[test]
    fn check_counts_only_changed_files() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let path = root.path().to_str().ok_or("temporary directory is not UTF-8")?;
        let changed = root.path().join("changed.incn");
        let unformatted = "def answer() -> int:\n return 42\n";
        fs::write(&changed, unformatted)?;
        fs::write(root.path().join("clean.incn"), "def other() -> int:\n    return 7\n")?;
        fs::write(root.path().join("invalid.incn"), "def broken(")?;
        let unit: UnitDescription = serde_json::from_value(serde_json::json!({
            "schema": UNIT_DESCRIPTION_SCHEMA,
            "source": changed,
            "project_root": root.path(),
            "source_root": root.path(),
            "package": "format_probe",
            "version": "0.1.0",
            "profile": "debug",
            "declared_features": [],
            "active_features": [],
            "loaves": [],
            "rust_crates": [],
            "contract_models": [],
            "c_headers": [],
            "externs": [],
            "search": [],
            "rust_abi": [],
        }))?;
        let refusal = format_files(path, &unit, true).err().ok_or("check accepted changes")?;
        assert_eq!(refusal.message, "\n1 file(s) would be reformatted, 1 error(s)");
        assert_eq!(fs::read_to_string(changed)?, unformatted);
        Ok(())
    }
}
