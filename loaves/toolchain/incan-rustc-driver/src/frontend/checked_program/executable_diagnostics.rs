//! Present a refused Loaf use at the source that selected it and at the producer's refusing form when known.

use std::path::Path;

use incan_driver::body_ir::BodyIrError;
use incan_driver::session::CompilationAnalysis;
use incan_driver::sources::published_loaf_source;
use incan_driver::unit::UnitLoaf;
use incan_frontend::ast::Span;
use incan_frontend::diagnostics::{CompileError, SourceExcerpt, format_error_with_excerpt};
use incan_frontend::executable_resolution::ExecutableResolutionError;
use incan_frontend::parsed_module::ParsedModule;
use incan_lowering::{LoafDiagnosticSite, LoafProducerSite, LoweringError, RuntimeRequirement};
use incan_semantics_core::body_ir::{BodyIrModule, CallableTarget, Callee, Rvalue, Statement, StatementKind};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SymbolOrigin};

const REQUIREMENT_HINT: &str = "Use a Loaf that publishes this declaration for this compiler, or change this use.";

/// Attach the checked use to a dependency refusal without reading the producer's source or rechecking the program.
pub(super) fn checked_requirement(
    error: BodyIrError,
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    authored: &[BodyIrModule],
    entry: usize,
) -> String {
    let BodyIrError::LoafDeclaration(error) = error else {
        return error.to_string();
    };
    let ExecutableResolutionError::Required { root, .. } = &error else {
        return at_entry(&error, modules.get(entry));
    };
    let mut reference = None;
    for (index, module) in modules.iter().enumerate() {
        let body = match authored.get(index) {
            Some(body) => Some(body),
            None => match analysis.namespace_body_for_path(&module.file_path) {
                Ok(body) => body,
                Err(failure) => return failure.render_human(),
            },
        };
        if let Some(span) = body.and_then(|body| call_in_module(body, root)) {
            return render_requirement(&error, &module.file_path.to_string_lossy(), &module.source, span);
        }
        let Some(info) = analysis.type_info_for_path(&module.file_path) else {
            continue;
        };
        let request = info
            .references
            .resolved_identities
            .iter()
            .filter(|(_, target)| *target == root.as_ref())
            .map(|(span, _)| {
                let call = info
                    .calls
                    .body_ir_call_result_types
                    .keys()
                    .any(|call| call.start <= span.start && call.end >= span.end);
                (call, *span)
            })
            .min_by_key(|(call, span)| (!*call, span.start));
        if let Some((true, span)) = request {
            return render_requirement(&error, &module.file_path.to_string_lossy(), &module.source, span);
        }
        if let Some((false, span)) = request {
            reference.get_or_insert((module, span));
        }
    }
    reference.map_or_else(
        || at_entry(&error, modules.get(entry)),
        |(module, span)| render_requirement(&error, &module.file_path.to_string_lossy(), &module.source, span),
    )
}

/// Attribute a package-level refusal to dependency resolution for the checked entry.
fn at_entry(error: &ExecutableResolutionError, entry: Option<&ParsedModule>) -> String {
    entry.map_or_else(
        || format!("error[INCAN-N0102]: {error}"),
        |module| render_entry_requirement(error, &module.file_path.to_string_lossy(), &module.source),
    )
}

/// Locate selected implementation calls in already-retained Body IR and borrow the current source for rendering.
pub(super) fn retained_requirement(error: BodyIrError, program: &super::CheckedProgram) -> String {
    let BodyIrError::LoafDeclaration(error) = error else {
        return error.to_string();
    };
    retained_executable_requirement(&error, program)
}

/// Render a dependency refusal from the checked modules already owned by the current program.
fn retained_executable_requirement(error: &ExecutableResolutionError, program: &super::CheckedProgram) -> String {
    if let ExecutableResolutionError::Required { root, .. } = error {
        for index in program.own..program.modules.len() {
            if let Some(span) = call_in_module(&program.modules[index], root) {
                return render_requirement(error, &program.files[index], &program.sources[index], span);
            }
        }
    }
    render_entry_requirement(error, &program.files[program.entry], &program.sources[program.entry])
}

/// Use the exact runtime request whose authenticated canonical root refused.
pub(super) fn runtime_requirement(
    error: BodyIrError,
    requirements: &[RuntimeRequirement],
    identities: &[Option<CanonicalSymbolId>],
    program: &super::CheckedProgram,
) -> String {
    let BodyIrError::LoafDeclaration(error) = error else {
        return error.to_string();
    };
    if let ExecutableResolutionError::Required { root, .. } = &error
        && let Some((requirement, _)) = requirements
            .iter()
            .zip(identities)
            .find(|(_, id)| id.as_ref() == Some(root))
        && let Some((file, source)) = authored_source(program, requirement.span.file.as_ref())
        && let Some(span) = span_at(source, requirement.span.line, requirement.span.column)
    {
        return render_requirement(&error, file, source, span);
    }
    retained_executable_requirement(&error, program)
}

/// Render one coded, actionable diagnostic at the program's requesting expression.
fn render_requirement(error: &ExecutableResolutionError, file: &str, source: &str, span: Span) -> String {
    render_requirement_at(error, file, source, span, "needs this declaration")
}

/// A package-level refusal still has a source owner when a selected use has no more precise checked span.
fn render_entry_requirement(error: &ExecutableResolutionError, file: &str, source: &str) -> String {
    render_requirement_at(
        error,
        file,
        source,
        Span::default(),
        "resolving the Loaves used by this source",
    )
}

/// Render the selected requirement at one of the checked source locations.
fn render_requirement_at(
    error: &ExecutableResolutionError,
    file: &str,
    source: &str,
    span: Span,
    label: &str,
) -> String {
    render(
        file,
        source,
        &CompileError::new(error.to_string(), span)
            .with_stable_code("INCAN-N0102")
            .with_primary_label(label)
            .with_hint(REQUIREMENT_HINT),
        None,
    )
}

/// Resolve checked use locations and read producer source only when lowering returned a refusal.
pub(in crate::frontend) fn lowering_refusal(
    error: LoweringError,
    program: &super::CheckedProgram,
    loaves: &[UnitLoaf],
) -> String {
    let LoweringError::Loaf(error) = error else {
        return error.to_string();
    };
    let consumer = error.consumer.as_ref().and_then(|site| {
        let (file, source) = authored_source(program, &site.file)?;
        Some((file, source, span_at(source, site.line, site.column)?, site.label))
    });
    let (file, source, span, label) = consumer.unwrap_or((
        &program.files[program.entry],
        &program.sources[program.entry],
        Span::default(),
        "this source needs the declaration",
    ));
    let text = error.producer.as_ref().and_then(|producer| {
        let SymbolOrigin::Package { library, module_path } = &producer.origin else {
            return None;
        };
        let loaf = loaves.iter().find(|loaf| &loaf.name == library)?;
        let version = program.dependencies.package_versions.get(library)?;
        published_loaf_source(loaf, version, module_path, Path::new(&producer.site.file))
    });
    let excerpt = error
        .producer
        .as_ref()
        .map(|producer| producer_excerpt(producer, text.as_deref()));
    render(
        file,
        source,
        &CompileError::new(error.message, span)
            .with_stable_code(error.code)
            .with_primary_label(label)
            .with_hint(error.hint),
        excerpt,
    )
}

/// Use a producer's byte range only when it agrees with the available file's recorded position.
fn producer_excerpt<'a>(producer: &'a LoafProducerSite, source: Option<&'a str>) -> SourceExcerpt<'a> {
    let LoafDiagnosticSite {
        file,
        line,
        column,
        label,
    } = &producer.site;
    if let Some(source) = source
        && span_at(source, *line, *column).is_some_and(|span| span.start == producer.span.start)
        && source.get(producer.span.start..producer.span.end).is_some()
    {
        SourceExcerpt::Text {
            file,
            source,
            span: producer.span,
            label,
        }
    } else {
        SourceExcerpt::Coordinates {
            file,
            line: *line,
            column: *column,
            label,
        }
    }
}

/// Borrow the exact checked text named by a lowering coordinate.
fn authored_source<'a>(program: &'a super::CheckedProgram, file: &str) -> Option<(&'a str, &'a str)> {
    program.files[program.own..]
        .iter()
        .zip(&program.sources[program.own..])
        .find(|(path, _)| path.as_str() == file)
        .map(|(path, source)| (path.as_str(), source.as_str()))
}

/// Recover a checked byte offset from native, one-based line and byte column coordinates.
fn span_at(source: &str, line: i64, column: i64) -> Option<Span> {
    let line = usize::try_from(line).ok()?.checked_sub(1)?;
    let column = usize::try_from(column).ok()?.checked_sub(1)?;
    let mut start = 0;
    for (index, text) in source.split('\n').enumerate() {
        if index == line {
            let rest = text.get(column..)?;
            let position = start + column;
            let width = rest.chars().next().map_or(0, char::len_utf8);
            return Some(Span::new(position, position + width));
        }
        start += text.len() + 1;
    }
    None
}

/// Finish source diagnostics without trailing whitespace in the driver error.
fn render(file: &str, source: &str, diagnostic: &CompileError, excerpt: Option<SourceExcerpt<'_>>) -> String {
    format_error_with_excerpt(file, source, diagnostic, excerpt)
        .trim_end()
        .to_owned()
}

/// Search the checked frames a restored module already owns, including nested deferred computations.
fn call_in_module(module: &BodyIrModule, target: &CanonicalSymbolId) -> Option<Span> {
    module.bodies.iter().find_map(|body| {
        find_checked_call(&body.block.stmts, &mut |callee, span| {
            let identity = match callee {
                Callee::Function(CallableTarget::Named(call)) => call.canonical.as_ref(),
                Callee::Method(call) => call.canonical.as_ref(),
                _ => None,
            };
            (identity == Some(target)).then_some(span)
        })
    })
}

/// Visit checked call edges in source order. A match ends the walk without materializing the other edges.
pub(super) fn find_checked_call<T>(
    statements: &[Statement],
    visit: &mut impl FnMut(&Callee, HirSourceSpan) -> Option<T>,
) -> Option<T> {
    statements.iter().find_map(|statement| match &statement.kind {
        StatementKind::Call { callee, .. } => visit(callee, statement.span),
        StatementKind::If {
            then_block, else_block, ..
        } => find_checked_call(&then_block.stmts, visit)
            .or_else(|| find_checked_call(&else_block.as_ref()?.stmts, visit)),
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            find_checked_call(&body.stmts, visit)
        }
        StatementKind::Race { arms, .. } => arms.iter().find_map(|arm| find_checked_call(&arm.body.stmts, visit)),
        StatementKind::Assign {
            rvalue: Rvalue::Match { arms, .. },
            ..
        } => arms.iter().find_map(|arm| {
            find_checked_call(&arm.guard_stmts, visit).or_else(|| find_checked_call(&arm.body_stmts, visit))
        }),
        StatementKind::Assign {
            rvalue: Rvalue::Closure { body, .. },
            ..
        } => find_checked_call(&body.stmts, visit),
        StatementKind::Assign {
            rvalue: Rvalue::Generator { body, .. },
            ..
        } => find_checked_call(&body.stmts, visit),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use incan_semantics_core::executable_representation::EXECUTABLE_REPRESENTATION_VERSION;
    use incan_semantics_core::executable_representation::ExecutableRepresentationError;
    use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

    use super::{
        CompileError, ExecutableResolutionError, LoafDiagnosticSite, LoafProducerSite, Span, producer_excerpt, render,
        render_requirement,
    };

    /// An absent, incompatible, or malformed representation names the same checked use and declaration.
    #[test]
    fn refused_package_artifacts_keep_the_selected_use() -> Result<(), Box<dyn std::error::Error>> {
        let mut declaration = CanonicalSymbolId::module_declaration(
            vec!["lib".into()],
            "first_or",
            SemanticSourceTargetKind::Function,
            Span::new(0, 60),
        );
        declaration.origin = SymbolOrigin::Package {
            library: "provider".into(),
            module_path: vec!["lib".into()],
        };
        let sketch = "def main() -> None:\n    first_or([1], 0)\n";
        let start = sketch.find("first_or").ok_or("missing checked use")?;
        let missing = ExecutableResolutionError::NoPublishedRepresentation {
            library: "provider".into(),
            version: "1.2.3".into(),
            declaration: "first_or".into(),
        };
        let bad = |source| ExecutableResolutionError::UnusableRepresentation {
            library: "provider".into(),
            version: "1.2.3".into(),
            source,
        };
        for (error, reason) in [
            (missing, "publishes no executable representation"),
            (
                bad(ExecutableRepresentationError::UnsupportedVersion {
                    found: 126,
                    supported: EXECUTABLE_REPRESENTATION_VERSION,
                }),
                "representation is version 126",
            ),
            (
                bad(ExecutableRepresentationError::Malformed {
                    reason: "invalid fragment".into(),
                }),
                "invalid fragment",
            ),
        ] {
            let refusal = ExecutableResolutionError::Required {
                declaration: Box::new(declaration.clone()),
                root: Box::new(declaration.clone()),
                source: Box::new(error),
            };
            let output = render_requirement(
                &refusal,
                "src/main.incn",
                sketch,
                Span::new(start, start + "first_or".len()),
            );
            for expected in [
                "error[INCAN-N0102]",
                "`provider` version 1.2.3",
                "`first_or`",
                "src/main.incn:2:5",
                reason,
                "first_or([1], 0)",
                "needs this declaration",
            ] {
                assert!(output.contains(expected), "{expected} is missing from {output}");
            }
        }
        Ok(())
    }

    /// Both instance sites use the check gutter, and the producer coordinates survive without the file.
    #[test]
    fn refused_instance_labels_both_sources_and_preserves_unavailable_coordinates() -> Result<(), &'static str> {
        let producer = "def first_or():\n    bad_form()\n";
        let consumer = "def main():\n    first_or()\n";
        let offset = producer.find("bad_form").ok_or("missing producer form")?;
        let call = consumer.find("first_or").ok_or("missing consumer call")?;
        let producer_site = LoafProducerSite {
            origin: SymbolOrigin::Package {
                library: "provider".into(),
                module_path: vec!["main".into()],
            },
            span: Span::new(offset, offset + "bad_form".len()),
            site: LoafDiagnosticSite {
                file: "src/lib.incn".into(),
                line: 2,
                column: 5,
                label: "form refused in the Loaf",
            },
        };
        let diagnostic = CompileError::new("instance refused".into(), Span::new(call, call + "first_or".len()))
            .with_stable_code("INCAN-N0103")
            .with_primary_label("this call needs the declaration");
        let show = |source| {
            render(
                "src/main.incn",
                consumer,
                &diagnostic,
                Some(producer_excerpt(&producer_site, source)),
            )
        };
        let available = show(Some(producer));
        for expected in [
            "error[INCAN-N0103]",
            "src/lib.incn:2:5",
            "bad_form()",
            "form refused in the Loaf",
            "src/main.incn:2:5",
            "first_or()",
            "this call needs the declaration",
        ] {
            assert!(available.contains(expected), "{expected} is missing from {available}");
        }
        let unavailable = show(None);
        assert!(unavailable.contains("src/lib.incn:2:5: form refused in the Loaf"));
        assert!(unavailable.contains("first_or()"));
        assert!(!unavailable.contains("bad_form()"));
        Ok(())
    }
}
