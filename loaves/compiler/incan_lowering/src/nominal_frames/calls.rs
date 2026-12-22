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

/// Visit the checked call sites that can introduce a layout, in statement order. A closure's calls close with its
/// frame's type arguments, so its frame lists them. A generator block contributes its own frame when it lowers.
pub(super) fn visit_nominal_calls<E>(
    statements: &[Statement],
    visit: &mut impl FnMut(&Callee, &[ArgumentElement]) -> Result<(), E>,
) -> Result<(), E> {
    crate::frame_storage_inputs::visit_frame_statements(statements, &mut |statement| match &statement.kind {
        StatementKind::Call { callee, args, .. } => visit(callee, args),
        StatementKind::Assign {
            rvalue: Rvalue::Closure { body, .. },
            ..
        } => visit_nominal_calls(&body.stmts, visit),
        _ => Ok(()),
    })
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
            local_count: main.locals.len(),
            generic_calls: vec![GenericCallFacts {
                target: Some(old.clone()),
                receiver: None,
                arguments: vec![integer.clone()],
                rebindable: true,
            }],
            demands: Default::default(),
        };
        let mut recorded = RecordedLayouts::default();
        recorded.select_plan_frames(
            &owner,
            Arc::new(NominalSource(vec![facts].into())),
            Arc::new(BTreeMap::from([(old, current)])),
        )?;
        let mut module = BodyIrModule::declarations_only(owner);
        module.bodies = vec![main, template];
        let constructors = constructor_index_with_packages(&[], &BTreeMap::new(), &BTreeMap::new());
        let frames = instantiated_nominal_frames(&constructors, &module, &recorded)?;
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].result(), &integer);
        Ok(())
    }

    /// Discover a closed result from a computed initializer's own retained call declaration.
    #[test]
    fn projected_static_initializer_owns_its_generic_layout_demands() -> Result<(), String> {
        use incan_semantics_core::body_ir::{
            ArgumentBinding, CallableTarget, Callee, NamedCallableTarget, Statement, StatementKind, StaticDeclaration,
            StaticInitializer,
        };
        use incan_semantics_core::executable_representation::CheckedBodyRole;

        let mut storage = identity("cell", 0);
        storage.kind = SemanticSourceTargetKind::Static;
        let generic = identity("retained", 10);
        let integer = IncanType::Primitive(IncanPrimitiveType::Int);
        let mut initializer = empty_body("cell");
        initializer.canonical = Some(storage.clone());
        initializer.direct_call_id = CompilerNodeId::declaration_span("app", 0, 1);
        initializer.return_type = integer.clone();
        std::sync::Arc::make_mut(&mut initializer.block).stmts.push(Statement {
            span: initializer.span,
            kind: StatementKind::Call {
                destination: None,
                callee: Callee::Function(CallableTarget::Named(NamedCallableTarget {
                    name: "retained".into(),
                    direct_call_id: None,
                    builtin: None,
                    type_args: vec![integer.clone()],
                    binding: ArgumentBinding::Resolved {
                        arguments: Vec::new(),
                        defaulted_slots: Vec::new(),
                    },
                    canonical: Some(generic.clone()),
                    receiver_type: None,
                    trait_arguments: None,
                })),
                args: Vec::new(),
                may_panic: false,
            },
        });
        let mut template = empty_body("retained");
        template.canonical = Some(generic);
        template.direct_call_id = CompilerNodeId::declaration_span("app", 10, 11);
        template.type_parameters.push("T".into());
        template.return_type = IncanType::TypeVar("T".into());
        let mut module = BodyIrModule::declarations_only("app".into());
        module.bodies.push(template);
        module.static_declarations.push(StaticDeclaration {
            canonical: storage,
            ty: integer.clone(),
            initial: StaticInitializer::Computed(Box::new(initializer)),
        });
        let constructors = constructor_index_with_packages(&[], &BTreeMap::new(), &BTreeMap::new());
        let defaults = RecordedLayouts::default();
        let authored = instantiated_nominal_frames(&constructors, &module, &defaults)?;
        assert_eq!(authored.len(), 1);
        assert_eq!(authored[0].result(), &integer);
        let facts = super::super::namespace_nominal_frames(&module);
        drop(authored);
        let StaticInitializer::Computed(initializer) = &mut module.static_declarations[0].initial else {
            return Err("fixture has no checked initializer".into());
        };
        std::sync::Arc::make_mut(&mut initializer.block).stmts.clear();
        let mut recorded = RecordedLayouts::default();
        recorded.record_plan_frames("app", Vec::new(), facts, "test".into())?;
        assert!(recorded.namespace_frame(initializer)?.is_none());
        assert!(
            recorded
                .namespace_role(initializer, CheckedBodyRole::StaticInitializer)?
                .is_some()
        );
        let projected = instantiated_nominal_frames(&constructors, &module, &recorded)?;
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].result(), &integer);
        Ok(())
    }

    /// A closed wrapper schedules the retained original and initializer through their distinct checked addresses.
    #[test]
    fn closed_decorations_select_each_roles_generic_layout_demands() -> Result<(), String> {
        use incan_semantics_core::body_ir::{DecoratedBinding, DecoratedInitialization};
        use incan_semantics_core::executable_representation::CheckedBodyRole;

        let frame = |name, start, generic, result| {
            let mut body = empty_body(name);
            body.canonical = Some(identity(name, start));
            body.direct_call_id = CompilerNodeId::declaration_span("app", start, start + 1);
            body.return_type = result;
            if generic {
                body.type_parameters.push("T".into());
            }
            body
        };
        let integer = IncanType::Primitive(IncanPrimitiveType::Int);
        let boolean = IncanType::Primitive(IncanPrimitiveType::Bool);
        let float = IncanType::Primitive(IncanPrimitiveType::Float);
        let entry = frame("entry", 0, false, integer.clone());
        let wrapper = frame("wrapper", 8, true, integer.clone());
        let original = wrapper.declaration_view();
        let initializer = wrapper.declaration_view();
        let first = frame("first", 16, true, boolean.clone());
        let second = frame("second", 24, true, float.clone());
        let demands = |body: &incan_semantics_core::body_ir::Body,
                       role: CheckedBodyRole,
                       target: &incan_semantics_core::body_ir::Body|
         -> Result<NominalFrameFacts, String> {
            Ok(NominalFrameFacts {
                owner: role.record_owner(&body.direct_call_id).into_owned(),
                canonical: body.canonical.clone().ok_or("missing fixture owner")?,
                local_count: body.locals.len(),
                generic_calls: vec![GenericCallFacts {
                    target: target.canonical.clone(),
                    receiver: None,
                    arguments: vec![integer.clone()],
                    rebindable: true,
                }],
                demands: Default::default(),
            })
        };
        let mut facts = vec![
            demands(&entry, CheckedBodyRole::Callable, &wrapper)?,
            demands(&original, CheckedBodyRole::OriginalCallable, &first)?,
            demands(&initializer, CheckedBodyRole::DecoratorInitializer, &second)?,
        ];
        facts.sort_by(|left, right| left.owner.cmp(&right.owner));
        let mut module = BodyIrModule::declarations_only("app".into());
        module.decorated_bindings.push(DecoratedBinding {
            original_body: original,
            initializer: Some(Box::new(initializer)),
            initialization: DecoratedInitialization::PerInstantiation,
        });
        module.bodies = vec![entry, wrapper, first, second];
        let mut recorded = RecordedLayouts::default();
        recorded.record_plan_frames("app", Vec::new(), facts, "test".into())?;
        let constructors = constructor_index_with_packages(&[], &BTreeMap::new(), &BTreeMap::new());
        let frames = instantiated_nominal_frames(&constructors, &module, &recorded)?;
        assert_eq!(
            frames.iter().map(|frame| frame.result()).collect::<Vec<_>>(),
            [&integer, &integer, &integer, &boolean, &float],
        );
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
