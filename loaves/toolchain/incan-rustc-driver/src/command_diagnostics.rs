//! Stable diagnostic CLI surface: `incan check` renders the compiler's diagnostics as human text or as the stable
//! JSON report for tooling consumers. `incan explain` reads the Incan catalog or the pinned Rust compiler's
//! explanation table without checking a source unit.

use incan_driver::error::{CliError, CliResult, ExitCode};
use incan_frontend::diagnostics::{DiagnosticCatalogEntry, catalog_entries};

/// Read the Incan catalog or Rust's explanation table without preparing a source unit. Unknown codes remain a lookup
/// failure and name the nearest Incan codes, ordered by character edit distance and then code for deterministic
/// suggestions.
pub(crate) fn explain(arguments: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    let [code] = arguments else {
        return Err("usage: incan-rustc-driver --explain CODE".into());
    };
    if let Some(entry) = incan_frontend::diagnostics::explain(code) {
        print!("{}", explanation(entry));
        return Ok(0);
    }
    if let Some(text) = rust_explanation(code) {
        print!("{text}");
        return Ok(0);
    }
    let mut matches: Vec<_> = catalog_entries().iter().collect();
    let query = code.to_ascii_uppercase();
    matches.sort_by_key(|entry| (edit_distance(&query, entry.code), entry.code));
    let suggestions = matches
        .iter()
        .take(3)
        .map(|entry| entry.code)
        .collect::<Vec<_>>()
        .join(", ");
    eprintln!("incan explain: unknown diagnostic code `{code}`; close matches: {suggestions}");
    Ok(1)
}

/// Borrow the pinned compiler's description for an ASCII `Edddd` code and render it in the catalog shape consumed by
/// both text output and Oven's JSON explanation reader. Rust owns the title, summary and complete explanation;
/// optional catalog lists remain empty. Four digits bound the value before constructing rustc's checked index.
fn rust_explanation(code: &str) -> Option<String> {
    let digits = code.strip_prefix('E').or_else(|| code.strip_prefix('e'))?;
    if digits.len() != 4 || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let code = rustc_errors::ErrCode::from_u32(digits.parse().ok()?);
    let description = rustc_errors::codes::try_find_description(code).ok()?;
    let summary = description.lines().next()?;
    Some(format!(
        "{code}: {summary}\nSeverity: error\nPhase: rustc\n\n{summary}\n\n{description}\n\nExamples:\n\nCommon causes:\n\nFixes:\n"
    ))
}

/// Render every explanatory catalog field, preserving authored examples and an optional documentation link.
fn explanation(entry: &DiagnosticCatalogEntry) -> String {
    let mut text = format!(
        "{}: {}\nSeverity: {}\nPhase: {}\n\n{}\n\n{}\n",
        entry.code, entry.title, entry.severity, entry.phase, entry.summary, entry.explanation
    );
    for (heading, items) in [
        ("Examples", entry.examples),
        ("Common causes", entry.common_causes),
        ("Fixes", entry.fixes),
    ] {
        text.push_str(&format!("\n{heading}:\n"));
        for item in items {
            text.push_str(item);
            text.push('\n');
        }
    }
    if let Some(url) = entry.docs_url {
        text.push_str(&format!("\nDocumentation: {url}\n"));
    }
    text
}

/// Compare Unicode scalar spellings with linear scratch storage; code suggestions never infer a new catalog entry.
fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<_> = right.chars().collect();
    let mut row: Vec<_> = (0..=right.len()).collect();
    for (i, a) in left.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in right.iter().enumerate() {
            let previous = row[j + 1];
            row[j + 1] = (row[j] + 1).min(previous + 1).min(diagonal + usize::from(a != *b));
            diagonal = previous;
        }
    }
    row[right.len()]
}

/// Output format for stable diagnostics commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiagnosticOutputFormat {
    /// Human-readable diagnostics.
    Text,
    /// The stable JSON check report.
    Json,
}

/// Render one already-evaluated check result (see `incan_driver::check::check_unit`) in either human text or the
/// stable JSON report shape.
pub(crate) fn render_check_report(
    report: incan_driver::check::CheckOutput,
    format: DiagnosticOutputFormat,
) -> CliResult<ExitCode> {
    for warning in report.warnings {
        eprint!("{warning}");
    }
    if format == DiagnosticOutputFormat::Json
        && let Some(json) = report.json
    {
        println!("{json}");
        return if report.exit_code == 0 {
            Ok(ExitCode::SUCCESS)
        } else {
            Err(CliError::new("", ExitCode(report.exit_code)))
        };
    }
    if report.exit_code == 0 {
        println!("✓ Type check passed!");
        Ok(ExitCode::SUCCESS)
    } else {
        Err(CliError::new(
            report
                .human_message
                .unwrap_or_else(|| "type check failed without diagnostics".to_string()),
            ExitCode(report.exit_code),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{explain, rust_explanation};

    /// Resolve Rust's own explanation without changing catalog lookups or accepting unknown and malformed codes.
    #[test]
    fn explanations_keep_incan_and_rust_codes() -> Result<(), Box<dyn std::error::Error>> {
        let text = rust_explanation("E0425").ok_or("E0425 has no explanation")?;
        let description = rustc_errors::codes::try_find_description(rustc_errors::codes::E0425)
            .map_err(|_| "the shipped Rust compiler has no E0425 description")?;
        assert!(text.starts_with(
            "E0425: An unresolved name was used.\nSeverity: error\nPhase: rustc\n\nAn unresolved name was used.\n\n"
        ));
        assert!(text.contains(description));
        assert!(text.ends_with("\nExamples:\n\nCommon causes:\n\nFixes:\n"));
        assert_eq!(rust_explanation("e0425"), Some(text));
        assert_eq!(explain(&["E0425".to_string()])?, 0);
        assert_eq!(explain(&["incan-t0001".to_string()])?, 0);
        for code in ["E9999", "E10000", "E+425", "E425", "0425", "INCAN-UNKNOWN"] {
            assert!(rust_explanation(code).is_none(), "accepted {code}");
            assert_eq!(explain(&[code.to_string()])?, 1, "accepted {code}");
        }
        Ok(())
    }
}
