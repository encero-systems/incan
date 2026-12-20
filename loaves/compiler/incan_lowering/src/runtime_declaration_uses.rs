//! Select runtime dependencies from exact ordinary and module storage declarations.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{Body, BodyIrModule, EntrypointEffect, StaticInitializer};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};

use super::DeclaredRuntimeUse;
use crate::checked_values::location;
use crate::classes::is_program_entry;
use crate::computed_statics::{linked_static, static_owner};
use crate::frame_runtime::FrameRuntimeCall;
use crate::nominal_frames::visit_runtime_calls;
use crate::nominal_records::RecordedLayouts;
use crate::program_context::ProgramContext;
use crate::program_entries::{EmittedFrames, ordinary_body};

/// Original executable positions by the checked storage declaration they can initialize.
pub(crate) fn module_original_positions(module: &BodyIrModule) -> BTreeMap<&CanonicalSymbolId, Vec<usize>> {
    let mut positions = BTreeMap::<_, Vec<usize>>::new();
    for (position, binding) in module.decorated_bindings.iter().enumerate() {
        if let Some(owner) = &binding.original_body.canonical {
            positions.entry(owner).or_default().push(position);
        }
    }
    positions
}

/// Select each ordinary runtime use once, borrowing only the selected declaration role of a recorded body.
pub(crate) fn ordinary_runtime_uses(
    module: &BodyIrModule,
    program: &ProgramContext,
    owners: &[String],
    sources: &[String],
    files: &[String],
    emitted: &EmittedFrames,
    kind: &str,
) -> Result<Vec<DeclaredRuntimeUse>, String> {
    if module.runtime_binding_scopes.is_empty() && program.runtime.facades.is_empty() {
        return Ok(Vec::new());
    }
    let mut uses = RuntimeUses {
        ordered: Vec::new(),
        paths: BTreeSet::new(),
        module,
        declarations: &program.body_indices,
        sources,
        files,
    };
    let module_bodies = program.body_indices.modules()?;
    for (index, owner) in owners.iter().enumerate() {
        let Some(positions) = module_bodies.get(owner) else {
            continue;
        };
        for &position in positions {
            let frame = &module.bodies[position];
            if !ordinary_body(module, frame, emitted, kind) {
                continue;
            }
            if is_program_entry(module, frame) {
                uses.retain(index, FrameRuntimeCall::InitializePanicHook.path(), frame.span.start);
                if !frame.is_async && !program.recorded.is_generator(frame)? {
                    for effect in &module.entrypoint_effects {
                        let EntrypointEffect::PrintText { span, .. } = effect;
                        uses.retain(index, FrameRuntimeCall::PrintLine.path(), span.start);
                    }
                }
            }
            uses.read_frame(&program.recorded, frame, CheckedBodyRole::Callable, index)?;
        }
    }
    uses.read_module_storage(module, &program.recorded, owners)?;
    Ok(uses.ordered)
}

/// Ordered first-use declarations under the invocation's captured source positions.
struct RuntimeUses<'a> {
    ordered: Vec<DeclaredRuntimeUse>,
    paths: BTreeSet<String>,
    module: &'a BodyIrModule,
    declarations: &'a crate::body_index::BodyIndex,
    sources: &'a [String],
    files: &'a [String],
}

impl RuntimeUses<'_> {
    /// Keep the first exact occurrence of a runtime dependency.
    fn retain(&mut self, source: usize, path: &str, start: usize) {
        if self.paths.contains(path) {
            return;
        }
        let span = location(
            &HirSourceSpan::new(start, start),
            &self.sources[source],
            &self.files[source],
        );
        self.paths.insert(path.to_owned());
        self.ordered.push(DeclaredRuntimeUse {
            path: path.into(),
            span,
        });
    }

    /// Borrow the recorded declaration facts or visit a still-authored checked prefix.
    fn read_frame(
        &mut self,
        recorded: &RecordedLayouts,
        frame: &Body,
        role: CheckedBodyRole,
        source: usize,
    ) -> Result<(), String> {
        let selected = if role == CheckedBodyRole::Callable {
            recorded.namespace_frame(frame)?
        } else {
            recorded.namespace_role(frame, role)?
        };
        if let Some(record) = selected {
            for call in &record.facts.demands.runtime_calls {
                self.retain(source, &call.path, call.start);
            }
        } else {
            let module = self.module;
            let declarations = self.declarations;
            visit_runtime_calls(
                |identity| declarations.unique(identity).and_then(|index| module.bodies.get(index)),
                frame,
                |path, start| self.retain(source, path, start),
            );
        }
        Ok(())
    }

    /// Visit selected module-owned original callables immediately before their computed storage initializer.
    fn read_module_storage(
        &mut self,
        module: &BodyIrModule,
        recorded: &RecordedLayouts,
        owners: &[String],
    ) -> Result<(), String> {
        if module.static_declarations.is_empty() {
            return Ok(());
        }
        // The same last owner supplies a storage frame's text in ordinary lowering.
        let sources: BTreeMap<&str, usize> = owners.iter().map(String::as_str).zip(0..).collect();
        let originals = module_original_positions(module);
        for storage in &module.static_declarations {
            if linked_static(storage).is_some() {
                continue;
            }
            let Some(&source) = sources.get(static_owner(storage).as_str()) else {
                continue;
            };
            for &position in originals.get(&storage.canonical).into_iter().flatten() {
                self.read_frame(
                    recorded,
                    &module.decorated_bindings[position].original_body,
                    CheckedBodyRole::OriginalCallable,
                    source,
                )?;
            }
            if let StaticInitializer::Computed(initializer) = &storage.initial {
                self.read_frame(recorded, initializer, CheckedBodyRole::StaticInitializer, source)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use incan_semantics_core::body_ir::{
        ArgumentElement, Body, BodyIrModule, Callee, Constant, DecoratedBinding, DecoratedInitialization, HelperOp,
        Operand, Statement, StatementKind, StaticDeclaration, StaticInitializer,
    };
    use incan_semantics_core::{
        CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };

    use super::ordinary_runtime_uses;
    use crate::RecordedLayouts;
    use crate::frame_runtime::{MAKE_VALIDATION_ERROR, VALIDATE_RANGE};
    use crate::nominal_frames::namespace_nominal_frames;
    use crate::program_context::synthetic_program_context;
    use crate::program_entries::no_emitted_frames;
    use crate::runtime_calls::ordinary_runtime_requirements;
    use crate::tests::bodies::empty_body;

    /// A role-specific helper contributes its checked source position without opening executable storage.
    fn checked_helper(identity: &CanonicalSymbolId, name: &str, helper: HelperOp, arity: i64, start: usize) -> Body {
        let mut frame = empty_body(name);
        frame.canonical = Some(identity.clone());
        frame.direct_call_id = CompilerNodeId::declaration_span("module", 0, 40);
        std::sync::Arc::make_mut(&mut frame.block).stmts.push(Statement {
            kind: StatementKind::Call {
                callee: Callee::Helper(helper),
                args: (0..arity)
                    .map(|argument| ArgumentElement::One(Operand::Constant(Constant::Int(argument))))
                    .collect(),
                destination: None,
                may_panic: false,
            },
            span: HirSourceSpan::new(start, start + 1),
        });
        frame
    }

    /// Keep a module-owned original and initializer's runtime effects in their established order.
    #[test]
    fn projected_module_storage_selects_its_runtime_roles_without_statements() -> Result<(), String> {
        let identity = CanonicalSymbolId::module_declaration(
            vec!["module".into()],
            "decorated",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 40),
        );
        let mut module = BodyIrModule::declarations_only("module".into());
        module
            .runtime_binding_scopes
            .push(("incan_native_runtime".into(), Vec::new()));
        module.decorated_bindings.push(DecoratedBinding {
            original_body: checked_helper(&identity, "original", HelperOp::RangeValidate, 3, 10),
            initializer: None,
            initialization: DecoratedInitialization::ModuleStorage,
        });
        module.static_declarations.push(StaticDeclaration {
            canonical: identity.clone(),
            ty: IncanType::Primitive(IncanPrimitiveType::Int),
            initial: StaticInitializer::Computed(Box::new(checked_helper(
                &identity,
                "initializer",
                HelperOp::ValidationErrorNew,
                1,
                25,
            ))),
        });
        let mut recorded = RecordedLayouts::default();
        recorded.record_plan_frames(
            "module",
            Vec::new(),
            namespace_nominal_frames(&module, &module.loaf_callables),
            "test".into(),
        )?;
        for (frame, _) in module.executable_roles_mut() {
            std::sync::Arc::make_mut(&mut frame.block).stmts.clear();
        }
        let mut program = synthetic_program_context(&module, Arc::default());
        program.recorded = Arc::new(recorded);
        let uses = ordinary_runtime_uses(
            &module,
            &program,
            &["module".into()],
            &["discarded source text with both locations".into()],
            &["module.incn".into()],
            &no_emitted_frames(),
            "library",
        )?;
        let requirements = ordinary_runtime_requirements(&module, &program, &uses)?;
        assert_eq!(
            requirements.iter().map(|use_| use_.path.as_str()).collect::<Vec<_>>(),
            [VALIDATE_RANGE, MAKE_VALIDATION_ERROR]
        );
        assert_eq!(requirements[0].span.column, 11);
        assert_eq!(requirements[1].span.column, 26);
        Ok(())
    }
}
