//! The checked call inputs that can introduce nominal types or select a concrete member.

use incan_semantics_core::body_ir::{ArgumentElement, CallableTarget, Callee, Rvalue, Statement, StatementKind};
use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_native::namespace_nominal_records::GenericCallFacts;

/// One checked callable selection before applying the caller's generic substitutions.
pub(super) struct GenericCall<'a> {
    /// The exact callee selected by checking, if this call has a source declaration.
    pub(super) target: Option<&'a CanonicalSymbolId>,
    /// A named associated call's applied receiver, whose arguments precede the method arguments.
    pub(super) receiver: Option<&'a IncanType>,
    /// The call's checked method or function arguments.
    pub(super) arguments: &'a [IncanType],
    /// Whether this named import uses an edit-sensitive canonical locator.
    pub(super) rebindable: bool,
}

impl<'a> GenericCall<'a> {
    /// Lend only checked named and method calls capable of selecting a generic frame.
    pub(super) fn from_callee(callee: &'a Callee) -> Option<Self> {
        let call = match callee {
            Callee::Function(CallableTarget::Named(target)) => Self {
                target: target.canonical.as_ref(),
                receiver: target
                    .receiver_type
                    .as_ref()
                    .filter(|ty| matches!(ty, IncanType::Generic { .. })),
                arguments: &target.type_args,
                rebindable: target.direct_call_id.is_none() && target.builtin.is_none(),
            },
            Callee::Method(target) => Self {
                target: target.canonical.as_ref(),
                receiver: None,
                arguments: &target.type_args,
                rebindable: false,
            },
            _ => return None,
        };
        (call.receiver.is_some() || !call.arguments.is_empty()).then_some(call)
    }

    /// Borrow the position-bearing nominal input from the selected namespace record.
    pub(super) fn from_record(call: &'a GenericCallFacts) -> Self {
        Self {
            target: call.target.as_ref(),
            receiver: call.receiver.as_ref(),
            arguments: &call.arguments,
            rebindable: call.rebindable,
        }
    }

    /// Preserve the callee and its open type arguments as producer-owned planning data.
    pub(super) fn record(&self) -> GenericCallFacts {
        GenericCallFacts {
            target: self.target.cloned(),
            receiver: self.receiver.cloned(),
            arguments: self.arguments.to_vec(),
            rebindable: self.rebindable,
        }
    }
}

/// Visit the checked call sites nominal discovery has always consumed, in statement order. Deferred closure and
/// generator blocks contribute their own frames when lowered.
pub(super) fn visit_nominal_calls<E>(
    statements: &[Statement],
    visit: &mut impl FnMut(&Callee, &[ArgumentElement]) -> Result<(), E>,
) -> Result<(), E> {
    for statement in statements {
        match &statement.kind {
            StatementKind::Call { callee, args, .. } => visit(callee, args)?,
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    visit_nominal_calls(&arm.guard_stmts, visit)?;
                    visit_nominal_calls(&arm.body_stmts, visit)?;
                }
            }
            StatementKind::Race { arms, .. } => {
                for arm in arms {
                    visit_nominal_calls(&arm.body.stmts, visit)?;
                }
            }
            StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
                visit_nominal_calls(&body.stmts, visit)?;
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                visit_nominal_calls(&then_block.stmts, visit)?;
                if let Some(nested) = else_block {
                    visit_nominal_calls(&nested.stmts, visit)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_semantics_core::body_ir::BodyIrModule;
    use incan_semantics_core::{
        CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };
    use internal_models_native::namespace_layout_records::PlanFrameWitness;
    use internal_models_native::namespace_nominal_records::{GenericCallFacts, NominalFrameFacts};

    use crate::classes::body_module_identity;
    use crate::native_type_identity::constructor_index_with_packages;
    use crate::nominal_frames::instantiated_nominal_frames;
    use crate::tests::bodies::empty_body;
    use crate::{PlanFrameSource, RecordedLayouts};

    /// The authenticated nominal projection presented by the fixture's selected namespace.
    #[derive(Debug)]
    struct NominalSource(Arc<[NominalFrameFacts]>);

    impl PlanFrameSource for NominalSource {
        /// No native scalar key is required to discover nominal layouts.
        fn read_plan_frames(&self) -> Result<Arc<[PlanFrameWitness]>, String> {
            Ok(Arc::default())
        }

        /// Reuse the same selected projections for every layout lookup.
        fn read_nominal_frames(&self) -> Result<Arc<[NominalFrameFacts]>, String> {
            Ok(Arc::clone(&self.0))
        }
    }

    /// A retained type demand follows a moved declaration using the namespace's exact locator update.
    #[test]
    fn recorded_generic_layout_call_follows_a_selected_rebinding() -> Result<(), String> {
        let caller = identity("main", 0);
        let old = identity("generic", 5);
        let current = identity("generic", 6);
        let integer = IncanType::Primitive(IncanPrimitiveType::Int);
        let mut main = empty_body("main");
        main.canonical = Some(caller.clone());
        main.direct_call_id = CompilerNodeId::declaration_span("app", 0, 1);
        let mut template = empty_body("generic");
        template.canonical = Some(current.clone());
        template.direct_call_id = CompilerNodeId::declaration_span("app", 6, 7);
        template.type_parameters.push("T".to_owned());
        template.return_type = IncanType::TypeVar("T".to_owned());
        let owner = body_module_identity(&main)?;
        let facts = NominalFrameFacts {
            owner: main.direct_call_id.path().to_owned(),
            canonical: caller,
            locals: Vec::new(),
            result: main.return_type.clone(),
            has_receiver: false,
            members: Vec::new(),
            generic_calls: vec![GenericCallFacts {
                target: Some(old.clone()),
                receiver: None,
                arguments: vec![integer.clone()],
                rebindable: true,
            }],
        };
        let mut recorded = RecordedLayouts::default();
        recorded.select_plan_frames(
            &owner,
            Arc::new(NominalSource(vec![facts].into())),
            BTreeMap::from([(old, current)]),
        )?;
        let mut module = BodyIrModule::declarations_only(owner);
        module.bodies = vec![main, template];
        let constructors = constructor_index_with_packages(&[], &BTreeMap::new(), &BTreeMap::new());
        let frames = instantiated_nominal_frames(&constructors, &module, &recorded)?;
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].result(), &integer);
        Ok(())
    }

    /// A source declaration whose physical anchor can move independently of its stable name.
    fn identity(name: &str, start: usize) -> CanonicalSymbolId {
        CanonicalSymbolId::module_declaration(
            vec!["app".to_owned()],
            name,
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(start, start + 1),
        )
    }
}
