//! Graph export entry for an Oven-described Incan unit. Extraction remains in the shared compiler exporter.

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;

use incan_codegraph::CodegraphRecord;
use incan_codegraph::artifact::{GraphArtifactError, reencode_graph};
use incan_driver::inspect::codegraph::collect_codegraph_with_interface;
use incan_driver::unit::UnitDescription;

/// Write a unit's portable binary graph and, when it checks, its checking-only library interface. Oven reads these
/// compiler-owned facts without reinterpreting source semantics.
///
/// The export is tolerant (RFC 106, "Checked and tolerant export"): a unit with checker diagnostics still writes its
/// parseable facts, marked degraded and without checked identities, together with an `OUTPUT.unchecked` note that
/// names each diagnostic, and publishes no interface. A unit the compiler cannot export at all writes the note alone.
/// Whether either refuses the graph is the caller's decision, so one cache entry serves strict and tolerant callers
/// alike; only an abnormal exit is a failure of this command.
pub fn incan(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    crate::native_timing::observe_frontend(false);
    if arguments.len() < 3 || arguments.len() > 4 {
        return Err("usage: --codegraph UNIT SYSROOT OUTPUT [INTERFACE]".into());
    }
    let [unit_path, _sysroot, output] = &arguments[..3] else {
        return Err("missing codegraph arguments".into());
    };
    if let Err(error) = export(unit_path, output, arguments.get(3)) {
        let reason = error.to_string().replace('\n', " ");
        std::fs::write(format!("{output}.unchecked"), format!("1 compiler refusal\n- {reason}"))?;
    }
    Ok(())
}

/// Export one unit's records, then write its interface, note and graph, the graph last so an existing graph is whole.
fn export(unit_path: &str, output: &str, interface_path: Option<&String>) -> Result<(), Box<dyn std::error::Error>> {
    let unit = UnitDescription::read(Path::new(unit_path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    let rust = crate::frontend::dependencies(&unit, &[])?.rust_facts();
    let (records, interface) =
        collect_codegraph_with_interface(&unit.source, std::slice::from_ref(&unit), true, Some(&rust))?;
    let note = unchecked_note(&records, &unit.project_root);
    if let Some(path) = interface_path {
        match (interface, &note) {
            (Some(manifest), _) => manifest.write_checked_interface(Path::new(path))?,
            (None, Some(_)) => {}
            (None, None) => return Err("a checked interface requires a library unit".into()),
        }
    }
    if let Some(note) = note {
        std::fs::write(format!("{output}.unchecked"), note)?;
    }
    std::fs::write(
        output,
        incan_codegraph::artifact::encode_graph(&records, &unit.project_root)?,
    )?;
    Ok(())
}

/// Name a tolerant export's diagnostics for Oven: the count, then one line per diagnostic with its code, message and
/// project-relative location. `None` when the unit checked and every fact is checked.
fn unchecked_note(records: &[CodegraphRecord], project_root: &Path) -> Option<String> {
    let diagnostics = records
        .iter()
        .filter_map(|record| match record {
            CodegraphRecord::Diagnostic(diagnostic) => Some(diagnostic),
            _ => None,
        })
        .collect::<Vec<_>>();
    if diagnostics.is_empty() {
        return None;
    }
    let plural = if diagnostics.len() == 1 { "" } else { "s" };
    let mut note = format!("{} checker diagnostic{plural}", diagnostics.len());
    for diagnostic in diagnostics {
        let span = &diagnostic.primary_span;
        let file = Path::new(&span.file);
        let file = file.strip_prefix(project_root).unwrap_or(file);
        note.push_str(&format!(
            "\n- {}: {} ({}:{})",
            diagnostic.code,
            diagnostic.message.replace('\n', " "),
            file.display(),
            span.start_line
        ));
    }
    Some(note)
}

/// Read the origins section of each graph given, in one process: one JSON line per graph, naming it and listing its
/// origin records, so a request that follows many graphs' origins starts one reader instead of one per graph.
pub fn read_origins(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let report_incompatible = arguments
        .first()
        .is_some_and(|argument| argument == "--report-incompatible");
    let paths = if report_incompatible {
        &arguments[1..]
    } else {
        arguments
    };
    if paths.is_empty() {
        return Err("usage: --read-codegraph-origins GRAPH...".into());
    }
    let mut output = BufWriter::new(std::io::stdout().lock());
    for path in paths {
        let answer = match incan_codegraph::artifact::read_origins(Path::new(path)) {
            Ok(origins) => serde_json::json!({ "graph": path, "origins": origins }),
            Err(GraphArtifactError::Version(version)) if report_incompatible => {
                serde_json::json!({ "graph": path, "incompatible_version": version })
            }
            Err(error) => return Err(format!("cannot read codegraph origins of {path}: {error}").into()),
        };
        serde_json::to_writer(&mut output, &answer)?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}

/// Write a new-format graph from an authenticated seed reader's portable records.
/// The caller owns the temporary file and publishes it only after this command succeeds.
pub fn reencode(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [input, output] = arguments else {
        return Err("usage: --reencode-codegraph RECORDS OUTPUT".into());
    };
    let records = BufReader::new(std::fs::File::open(input)?);
    let mut graph = BufWriter::new(std::fs::File::create_new(output)?);
    reencode_graph(records, &mut graph)?;
    graph.flush()?;
    Ok(())
}

/// Transfer one checked publication to Oven as a binary sequence of typed origins, addresses and data records.
pub fn store_rows(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: --codegraph-store-rows GRAPH".into());
    };
    let graph = incan_codegraph::artifact::GraphArtifact::open(std::fs::read(path)?)?;
    let mut output = BufWriter::new(std::io::stdout().lock());
    graph.write_store_rows(&mut output)?;
    output.flush()?;
    Ok(())
}

/// Render selected committed typed records, refusing any arguments beyond the input, source root and field map.
pub fn read_store_rows(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [input, root, fields] = arguments else {
        return Err("usage: --read-codegraph-store-rows INPUT ROOT FIELDS_JSON".into());
    };
    let file = BufReader::new(std::fs::File::open(input)?);
    let mut output = BufWriter::new(std::io::stdout().lock());
    incan_codegraph::artifact::project_store_rows(file, Path::new(root), &serde_json::from_str(fields)?, &mut output)?;
    output.flush()?;
    Ok(())
}

/// Decode a portable Loaf graph for a requested JSON projection. An optional per-kind field map trims transport after
/// wire validation; query semantics and the field selection remain in Oven.
pub fn read(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, root, group, ..] = arguments else {
        return Err("usage: --read-codegraph GRAPH ROOT GROUP [FIELDS_JSON]".into());
    };
    if arguments.len() > 4 {
        return Err("usage: --read-codegraph GRAPH ROOT GROUP [FIELDS_JSON]".into());
    }
    let fields = match arguments.get(3) {
        Some(document) => serde_json::from_str::<BTreeMap<String, Vec<String>>>(document)?,
        None => BTreeMap::new(),
    };
    // The origins come from the row ahead of the record columns; every other group reads the columns it selects.
    let records = if group == "origins" {
        incan_codegraph::artifact::read_origins(Path::new(path))
    } else {
        let bytes = std::fs::read(path).map_err(|error| format!("cannot read codegraph {path}: {error}"))?;
        incan_codegraph::artifact::GraphArtifact::open(bytes)
            .and_then(|graph| graph.projected_records(Path::new(root), group, &fields))
    }
    .map_err(|error| format!("cannot read codegraph {path}: {error}"))?;
    let mut output = BufWriter::new(std::io::stdout().lock());
    for record in records {
        serde_json::to_writer(&mut output, &record)?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Reject removed modes and every wrong arity before opening the input or decoding the field map.
    #[test]
    fn store_row_projection_requires_exactly_three_arguments() {
        let arguments = ["missing-input", ".", "{}", "legacy", "extra"].map(str::to_owned);
        for count in [0, 1, 2, 4, 5] {
            let error = super::read_store_rows(&arguments[..count])
                .err()
                .map(|error| error.to_string());
            assert_eq!(
                error.as_deref(),
                Some("usage: --read-codegraph-store-rows INPUT ROOT FIELDS_JSON")
            );
        }
        let unknown = ["missing-input", ".", "{}", "unknown"].map(str::to_owned);
        let error = super::read_store_rows(&unknown).err().map(|error| error.to_string());
        assert_eq!(
            error.as_deref(),
            Some("usage: --read-codegraph-store-rows INPUT ROOT FIELDS_JSON")
        );
    }
}
