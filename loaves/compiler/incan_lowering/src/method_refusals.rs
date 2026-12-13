//! Diagnostics for checked calls whose executable implementation cannot be built or obtained.

use std::collections::BTreeSet;
use std::fmt;

use incan_mir_plan_native::{CalleeKind, FunctionSlot, SourceSpan, TerminatorKind};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SymbolOrigin};

use crate::LoweringError;
use crate::program_context::ProgramContext;

const LOAF_REQUIREMENT_CODE: &str = "INCAN-N0102";
const LOAF_INSTANCE_CODE: &str = "INCAN-N0103";
const REQUIREMENT_HINT: &str = "Rebuild the Loaf with this declaration available or change this call.";
const INSTANCE_HINT: &str =
    "Fix the form in the Loaf and rebuild it, or change the call to use a supported declaration.";

/// One source location that can be rendered even when the file is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoafDiagnosticSite {
    /// File as named by the checked call or selected published fragment.
    pub file: String,
    /// One-based line.
    pub line: i64,
    /// One-based byte column.
    pub column: i64,
    /// Reader-facing purpose of this location.
    pub label: &'static str,
}

impl LoafDiagnosticSite {
    /// Retain the checked call coordinates without retaining its plan.
    fn call(span: &SourceSpan, label: &'static str) -> Self {
        Self {
            file: span.file.to_string(),
            line: span.line,
            column: span.column,
            label,
        }
    }
}

/// A producer position from the selected governed fragment, in its Loaf's source coordinate system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoafProducerSite {
    /// Canonical package and module that own the refusing form.
    pub origin: SymbolOrigin,
    /// Checked byte range in the producer's source.
    pub span: HirSourceSpan,
    /// Coordinates retained even when the file is absent.
    pub site: LoafDiagnosticSite,
}

/// A refused Loaf use with enough provenance for the driver to render its source annotations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoafLoweringRefusal {
    /// Stable code for the refusal's stage.
    pub code: &'static str,
    /// Loaf, version, authored declaration and refusal reason.
    pub message: String,
    /// Exact requesting call when lowering has it.
    pub consumer: Option<LoafDiagnosticSite>,
    /// Refusing published form when its fragment carries source coordinates.
    pub producer: Option<LoafProducerSite>,
    /// Action that can satisfy the requirement or change the use.
    pub hint: &'static str,
}

impl fmt::Display for LoafLoweringRefusal {
    /// Render coordinates for callers that own no source buffers, such as the refusal census.
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "error[{}]: {}", self.code, self.message)?;
        for site in self
            .producer
            .iter()
            .map(|producer| &producer.site)
            .chain(&self.consumer)
        {
            write!(
                out,
                "\n  --> {}:{}:{}: {}",
                site.file, site.line, site.column, site.label
            )?;
        }
        write!(out, "\n  = hint: {}", self.hint)
    }
}

/// A frame refusal retains its precise checked source offset for an imported body's producer coordinates.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct FrameRefusal {
    reason: String,
    authored: Option<HirSourceSpan>,
    site: Option<SourceSpan>,
}

impl FrameRefusal {
    /// Attach the innermost refusing statement's authored and native positions.
    pub fn at(reason: String, authored: HirSourceSpan, site: SourceSpan) -> Self {
        Self {
            reason,
            authored: Some(authored),
            site: Some(site),
        }
    }

    /// Add the body context to a native refusal. A located Loaf requirement already carries the call and its hint.
    pub fn in_frame(&self, name: &str, file: &str) -> LoweringError {
        if let Some(message) = self.loaf_requirement_message() {
            return LoweringError::Loaf(Box::new(LoafLoweringRefusal {
                code: LOAF_REQUIREMENT_CODE,
                message: message.to_owned(),
                consumer: self
                    .site
                    .as_ref()
                    .map(|span| LoafDiagnosticSite::call(span, "needs this declaration")),
                producer: None,
                hint: REQUIREMENT_HINT,
            }));
        }
        LoweringError::Refused(format!("{self} in {name} at {file}"))
    }

    /// Recognize the Loaf diagnostic carried through the lowerer's string-valued statement operations.
    fn loaf_requirement_message(&self) -> Option<&str> {
        self.reason
            .strip_prefix("error[")
            .and_then(|heading| heading.strip_prefix(LOAF_REQUIREMENT_CODE))
            .and_then(|heading| heading.strip_prefix("]: "))
    }
}

impl From<String> for FrameRefusal {
    /// Declaration-wide failures have no individual refusing statement.
    fn from(reason: String) -> Self {
        Self {
            reason,
            authored: None,
            site: None,
        }
    }
}

impl From<&str> for FrameRefusal {
    /// Declaration-wide literal refusals have the same provenance as owned messages.
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

impl From<FrameRefusal> for String {
    /// Render ordinary authored-frame refusals at their existing native source coordinates.
    fn from(refusal: FrameRefusal) -> Self {
        refusal.to_string()
    }
}

impl fmt::Display for FrameRefusal {
    /// Render a declaration-wide failure or one precisely located statement failure.
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.reason)?;
        if let Some(site) = &self.site {
            if self.loaf_requirement_message().is_some() {
                write!(
                    out,
                    "\n  --> {}:{}:{}: needs this declaration",
                    site.file, site.line, site.column
                )?;
                write!(out, "\n  = hint: {REQUIREMENT_HINT}")?;
            } else {
                write!(out, " at {}:{}:{}", site.file, site.line, site.column)?;
            }
        }
        Ok(())
    }
}

/// Name an absent package call only after the checked canonical selection exhausted its executable declarations.
pub fn missing_loaf_callable(program: &ProgramContext, identity: &CanonicalSymbolId) -> Option<String> {
    let SymbolOrigin::Package { library, .. } = &identity.origin else {
        return None;
    };
    let version = program.constructors.package_versions.get(library)?;
    let reason = program.dependency_diagnostics.uncovered.get(identity).map_or_else(
        || "the Loaf did not publish the required executable implementation".to_owned(),
        ToString::to_string,
    );
    Some(format!(
        "error[{LOAF_REQUIREMENT_CODE}]: Loaf `{library}` version {version} cannot execute `{}`: {reason}",
        identity.declaration_name,
    ))
}

/// Preserve the authenticated producer location and the native plan's exact requesting call.
pub fn instance_refusal(
    program: &ProgramContext,
    identity: &CanonicalSymbolId,
    instance_name: &str,
    functions: &[FunctionSlot],
    refusal: &FrameRefusal,
) -> Option<LoafLoweringRefusal> {
    let SymbolOrigin::Package { library, .. } = &identity.origin else {
        return None;
    };
    let version = program.constructors.package_versions.get(library)?;
    let reason = refusal
        .loaf_requirement_message()
        .or_else(|| refusal.reason.strip_prefix("unsupported Body IR "))
        .unwrap_or(&refusal.reason);
    let message = format!(
        "Loaf `{library}` version {version} could not compile `{}` for this call: {reason}",
        identity.declaration_name,
    );
    let span = refusal.authored.unwrap_or(identity.declaration_span);
    let producer = program.dependency_diagnostics.sources.get(identity).and_then(|source| {
        let (line, column) = source.location(span.start)?;
        Some(LoafProducerSite {
            origin: identity.origin.clone(),
            span,
            site: LoafDiagnosticSite {
                file: source.file.clone(),
                line: i64::try_from(line).ok()?,
                column: i64::try_from(column).ok()?,
                label: "form refused in the Loaf",
            },
        })
    });
    Some(LoafLoweringRefusal {
        code: LOAF_INSTANCE_CODE,
        message,
        consumer: instance_request_site(functions, instance_name)
            .map(|site| LoafDiagnosticSite::call(site, "this call needs the declaration")),
        producer,
        hint: INSTANCE_HINT,
    })
}

/// Follow existing calls on the refusal path. Retained native functions already carry the same relocated call spans.
fn instance_request_site<'a>(functions: &'a [FunctionSlot], name: &str) -> Option<&'a SourceSpan> {
    let mut pending = vec![name];
    let mut seen = BTreeSet::new();
    let mut immediate = None;
    while let Some(callee_name) = pending.pop() {
        if !seen.insert(callee_name) {
            continue;
        }
        for function in functions {
            for block in &function.blocks {
                let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                    continue;
                };
                if !matches!(&callee.kind, CalleeKind::Planned(target) if target == callee_name) {
                    continue;
                }
                let span = &callee.span;
                if !span.file.starts_with("pub::") {
                    return Some(span);
                }
                immediate.get_or_insert(span);
                pending.push(&function.name);
            }
        }
    }
    immediate
}
