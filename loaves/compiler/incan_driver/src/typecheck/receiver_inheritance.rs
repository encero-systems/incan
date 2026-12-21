//! Check inherited receiver contracts against the selected source or executable frames.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_frontend::ast::{Declaration, Span};
use incan_frontend::checker_records::{NamespaceReceiverCall, NamespaceReceiverDemand, NamespaceReceiverRow};
use incan_frontend::diagnostics::{CompileError, DiagnosticPhase, errors};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;
use incan_semantics_core::body_ir::{Body, BodyIrModule, ClassInheritance, LoafCallable, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure, CliDiagnosticSource};

mod retained_receiver;
use retained_receiver::RetainedReceiverFrames;

/// Source obligations captured before the module checker discards its call-site bindings.
#[derive(Debug, Default)]
pub(crate) struct SourceReceivers {
    extensions: Vec<Arc<Extension>>,
    requirements: BTreeMap<CanonicalSymbolId, (CanonicalSymbolId, Span)>,
}

impl SourceReceivers {
    /// Keep exact checked edges and the receiver argument restrictions of authored methods.
    pub(crate) fn checked(module: &ParsedModule, checker: &TypeChecker) -> Option<Arc<Self>> {
        let declarations = &checker.type_info().declarations;
        let extensions = module
            .ast
            .declarations
            .iter()
            .filter_map(|declaration| {
                let Declaration::Class(class) = &declaration.node else {
                    return None;
                };
                Some(Arc::new(Extension {
                    child: declarations.declaration_identities.get(&declaration.span)?.clone(),
                    span: class
                        .extends
                        .as_ref()
                        .map(|_| class.extends_span.unwrap_or(declaration.span))?,
                    edge: declarations
                        .body_ir_class_inheritance
                        .get(&class.name)?
                        .inheritance
                        .clone(),
                }))
            })
            .collect::<Vec<_>>();
        let requirements = checker.source_receiver_requirements(&module.ast);
        (!extensions.is_empty() || !requirements.is_empty()).then(|| {
            Arc::new(Self {
                extensions,
                requirements,
            })
        })
    }
}

/// A checked class edge anchored at the consumer's inheritance clause.
#[derive(Debug, Clone)]
struct Extension {
    child: CanonicalSymbolId,
    span: Span,
    edge: ClassInheritance,
}

/// One checked declaration view kept alive while a receiver obligation is inspected.
pub(crate) enum ReceiverDeclaration<'a> {
    /// The current checker still owns this namespace.
    Resident(&'a BodyIrModule),
    /// The exact row selected from an admitted namespace.
    Restored(Arc<NamespaceReceiverRow>),
}

impl ReceiverDeclaration<'_> {
    /// Lend complete placement only for a resident module or an admitted predecessor projection.
    fn module(&self) -> Option<&BodyIrModule> {
        match self {
            Self::Resident(module) => Some(module),
            Self::Restored(row) => match row.as_ref() {
                NamespaceReceiverRow::Legacy(module) => Some(module),
                _ => None,
            },
        }
    }

    /// Find a source extension at the authenticated class position.
    fn class(&self, declaration: Span) -> Option<&NominalDeclaration> {
        if let Self::Restored(row) = self
            && let NamespaceReceiverRow::Extension(class) = row.as_ref()
        {
            return (class.canonical.declaration_span == declaration).then_some(class);
        }
        self.module()?
            .nominal_declarations
            .iter()
            .find(|class| class.canonical.declaration_span == declaration)
    }

    /// Lend an authored body or the linked frame supplying an inherited method.
    fn body(&self, target: &CanonicalSymbolId, inherited_method: bool) -> Option<&Body> {
        if let Self::Restored(row) = self
            && let NamespaceReceiverRow::Body(body) = row.as_ref()
        {
            return (body.canonical.as_ref() == Some(target)).then_some(body);
        }
        let module = self.module()?;
        if inherited_method {
            module
                .inherited_receiver_bodies
                .iter()
                .map(Arc::as_ref)
                .chain(&module.bodies)
                .find(|body| body.canonical.as_ref() == Some(target))
        } else {
            module.body_for_canonical_target(target)
        }
    }

    /// Lend a callable whose declaration has no matching frame body.
    fn callable(&self, target: &CanonicalSymbolId) -> Option<&LoafCallable> {
        if let Self::Restored(row) = self
            && let NamespaceReceiverRow::Callable(callable) = row.as_ref()
        {
            return (&callable.canonical == target).then_some(callable);
        }
        self.module()?
            .loaf_callables
            .iter()
            .find(|callable| &callable.canonical == target)
    }
}

/// The exact checked inheritance demands for one request. A native request reuses the admitted Loaf frames
/// after validating these edges.
#[derive(Debug, Default)]
pub struct ReceiverSelection {
    extensions: Vec<(usize, Arc<Extension>)>,
    pub(crate) parents: BTreeSet<CanonicalSymbolId>,
}

impl ReceiverSelection {
    /// Collect authored edges or their authenticated namespace projections, opening only restored extenders.
    pub(crate) fn collect<'a>(
        modules: &[ParsedModule],
        source: &[Option<Arc<SourceReceivers>>],
        namespace: impl Fn(
            usize,
            NamespaceReceiverDemand<'_>,
        ) -> Result<Option<ReceiverDeclaration<'a>>, CliDiagnosticFailure>,
        package: &str,
    ) -> Result<Self, CliDiagnosticFailure> {
        let mut selection = Self::default();
        for (index, module) in modules.iter().enumerate() {
            if let Some(checked) = &source[index] {
                selection
                    .extensions
                    .extend(checked.extensions.iter().cloned().map(|edge| (index, edge)));
            } else {
                for (clause, declaration) in extension_spans(module) {
                    if let Some(restored) =
                        namespace(index, NamespaceReceiverDemand::Extension { clause, declaration })?
                        && let Some(edge) = restored_extension(&restored, clause, declaration)
                    {
                        selection.extensions.push((index, edge));
                    }
                }
            }
        }
        selection.parents = selection
            .extensions
            .iter()
            .filter_map(|(_, extension)| {
                let parent = &extension.edge.parent;
                matches!(&parent.origin, SymbolOrigin::Package { library, .. } if library != package)
                    .then(|| parent.clone())
            })
            .collect();
        Ok(selection)
    }

    /// Compiled parent declarations whose authenticated receiver sections this request demands.
    pub fn parents(&self) -> &BTreeSet<CanonicalSymbolId> {
        &self.parents
    }

    /// Refuse each inherited implementation whose supplied receiver would violate a checked call contract.
    pub(crate) fn validate<'a>(
        &self,
        modules: &[ParsedModule],
        source: &[Option<Arc<SourceReceivers>>],
        namespace: impl Fn(
            usize,
            NamespaceReceiverDemand<'_>,
        ) -> Result<Option<ReceiverDeclaration<'a>>, CliDiagnosticFailure>,
        receiver_calls: impl Fn(usize) -> Result<Option<&'a [NamespaceReceiverCall]>, CliDiagnosticFailure>,
        published: &'a [BodyIrModule],
        package: Option<&str>,
    ) -> Result<(), CliDiagnosticFailure> {
        if self.extensions.is_empty() {
            return Ok(());
        }
        let authored = modules
            .iter()
            .enumerate()
            .map(|(index, module)| {
                let identity = match package {
                    Some(package) => incan_semantics_core::package_module_identity(package, &module.path_segments),
                    None => incan_semantics_core::module_identity_for_path(&module.path_segments),
                };
                (identity, index)
            })
            .collect::<BTreeMap<_, _>>();
        let templates = RetainedReceiverFrames::new(published, &authored, namespace, receiver_calls);
        let source_requirements = source
            .iter()
            .flatten()
            .flat_map(|module| &module.requirements)
            .collect::<BTreeMap<_, _>>();
        let mut verified = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for (index, extension) in &self.extensions {
            let mut seen = BTreeSet::new();
            for member in &extension.edge.methods {
                let method = &member.implementation;
                if method.kind != incan_semantics_core::SemanticSourceTargetKind::Method
                    || !seen.insert(method)
                    || owns(&extension.child, method)
                {
                    continue;
                }
                let requirement = match verified.entry(method) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let requirement = match source_requirements.get(method) {
                            Some(requirement) => Some((requirement.0.clone(), requirement.1)),
                            None => templates.requirement(method)?,
                        };
                        entry.insert(requirement)
                    }
                };
                if let Some((parent, call)) = requirement {
                    let module = &modules[*index];
                    let error = errors::inherited_receiver_requires_parent(
                        method,
                        parent,
                        extension.span,
                        *call,
                        extension.child.origin == method.origin,
                    );
                    diagnostics.push(CliDiagnostic {
                        file_path: module.file_path.to_string_lossy().into_owned(),
                        source: module.source.clone(),
                        phase: DiagnosticPhase::Typecheck,
                        error,
                    });
                }
            }
        }
        if diagnostics.is_empty() {
            return Ok(());
        }
        let related_sources = modules
            .iter()
            .map(|module| {
                let origin = match package {
                    Some(library) => SymbolOrigin::Package {
                        library: library.to_owned(),
                        module_path: module.path_segments.clone(),
                    },
                    None => SymbolOrigin::Module(module.path_segments.clone()),
                };
                (
                    origin,
                    CliDiagnosticSource {
                        file_path: module.file_path.to_string_lossy().into_owned(),
                        source: module.source.clone(),
                    },
                )
            })
            .collect();
        Err(CliDiagnosticFailure {
            diagnostics,
            related_sources,
            warnings: Vec::new(),
        })
    }

    /// Attach an unavailable authenticated artifact to the clause that could not check, without caching an I/O failure.
    pub(crate) fn unavailable(&self, modules: &[ParsedModule], message: String) -> CliDiagnosticFailure {
        if let Some((index, extension)) = self.extensions.first() {
            let module = &modules[*index];
            return CliDiagnosticFailure::single(
                module.file_path.to_string_lossy(),
                &module.source,
                CompileError::new(message, extension.span),
                DiagnosticPhase::Tooling,
            );
        }
        CliDiagnosticFailure::single(
            "",
            "",
            CompileError::new(message, Span::default()),
            DiagnosticPhase::Tooling,
        )
    }
}

/// Whether this authored module can demand any checked receiver body.
pub(crate) fn has_extension(module: &ParsedModule) -> bool {
    module
        .ast
        .declarations
        .iter()
        .any(|declaration| matches!(&declaration.node, Declaration::Class(class) if class.extends.is_some()))
}

/// Resolve the child declaration and its authored clause using a selected checked namespace frame.
fn extension_spans(module: &ParsedModule) -> impl Iterator<Item = (Span, Span)> + '_ {
    module.ast.declarations.iter().filter_map(|declaration| {
        let Declaration::Class(class) = &declaration.node else {
            return None;
        };
        class.extends.as_ref()?;
        Some((class.extends_span.unwrap_or(declaration.span), declaration.span))
    })
}

/// Recover the checked edge under the same authored span that selected its declaration.
fn restored_extension(module: &ReceiverDeclaration<'_>, clause: Span, declaration: Span) -> Option<Arc<Extension>> {
    let nominal = module.class(declaration)?;
    Some(Arc::new(Extension {
        child: nominal.canonical.clone(),
        span: clause,
        edge: nominal.class_inheritance.as_ref()?.clone(),
    }))
}

/// Test whether the method's exact declaration belongs to this class rather than an ancestor.
fn owns(class: &CanonicalSymbolId, member: &CanonicalSymbolId) -> bool {
    class.origin == member.origin
        && class.declaration_span.start <= member.declaration_span.start
        && member.declaration_span.end <= class.declaration_span.end
}
