//! Explicit call inputs retain actual storage and never select the ordinary repair-copy route.

use incan_mir_plan_native::{
    CalleeKind, FieldProjection, ListLeaf, Local, Place, PlanType, Projection, RvalueKind, SourceSpan, StatementKind,
    TerminatorKind, TupleElement, place, source_span,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    BodyIrModule, Constant, LocalId, Operand, OwnershipFact, Place as SourcePlace, PlaceElem, Rvalue,
};
use std::sync::Arc;

use crate::assignments::lower_assignment;
use crate::explicit_arguments::{argument_access, explicit_input_operation};
use crate::frame::read_place;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

fn span() -> SourceSpan {
    source_span("explicit_arguments.incn", 1, 1)
}

fn local(ty: PlanType) -> Local {
    Local { ty, span: span() }
}

/// An indexed dictionary loan uses one mutable lookup and a subsequent assignment writes through its saved reference.
#[test]
fn dictionary_alias_write_targets_the_saved_reference() -> Result<(), String> {
    let span = span();
    let module = BodyIrModule::declarations_only("dictionary_alias".into());
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            locals: vec![
                local(PlanType::Unit),
                local(PlanType::Dict(ListLeaf::Str, ListLeaf::Int)),
                local(PlanType::ScalarMutRef(vec![PlanType::Int])),
            ],
            parameter_count: 0,
            file: "explicit_arguments.incn".into(),
            module_identity: "dictionary_alias".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "write_value".into(),
            owned: Vec::new(),
        },
    );
    let _ = builder.new_block(&span);
    let mut entry = SourcePlace::from_local(LocalId(0));
    entry
        .projection
        .push(PlaceElem::Index(Box::new(Operand::Constant(Constant::Str(
            "chosen".into(),
        )))));
    let mut alias = SourcePlace::from_local(LocalId(1));
    let loan = Rvalue::Use(Operand::place(entry, OwnershipFact::MutBorrow, false));
    lower_assignment(&module, &mut builder, &alias, &loan, &span)?;
    alias.projection.push(PlaceElem::Deref);
    let replacement = Rvalue::Use(Operand::Constant(Constant::Int(7)));
    lower_assignment(&module, &mut builder, &alias, &replacement, &span)?;

    let lookups = builder.blocks.iter().filter(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, arguments, ..)
            if arguments.len() == 3 && matches!(&callee.kind, CalleeKind::Instantiated(path, ..)
                if path == "incan_std_primitives::collections::dict_get_mut_with_key_text"))
    });
    assert_eq!(lookups.count(), 1);
    let lookup = builder
        .externals
        .iter()
        .find(|call| call.path == crate::hashed_lookups::DICTIONARY_ENTRY_MUT)
        .ok_or("dictionary loan has no declaration")?;
    assert_eq!(lookup.loan_contract.container_payloads, vec![0, 2]);
    assert_eq!(lookup.loan_contract.result_source, Some(0));
    let length = crate::builtins::list_declaration(
        "length_list",
        PlanType::Int,
        vec![PlanType::ListRef(ListLeaf::Int, 1)],
        PlanType::Int,
        &span,
    );
    assert_eq!(length.loan_contract.container_payloads, vec![0]);
    assert_eq!(length.loan_contract.result_source, None);
    let empty = crate::collections::collection_declaration(
        &PlanType::Dict(ListLeaf::Str, ListLeaf::Int),
        "empty",
        Vec::new(),
        PlanType::Dict(ListLeaf::Str, ListLeaf::Int),
        &span,
    )?;
    assert_eq!(empty.loan_contract.container_payloads, vec![0, 1]);
    assert_eq!(empty.loan_contract.result_source, None);
    assert!(
        builder
            .blocks
            .iter()
            .flat_map(|block| &block.statements)
            .any(|statement| {
                matches!(&statement.kind, StatementKind::Assign(target, _)
            if target.local == 2 && target.projection == Projection::Deref(PlanType::Int))
            })
    );
    Ok(())
}

/// Scalar, collection and text loans name the caller's storage, including a writable existing loan.
#[test]
fn explicit_inputs_borrow_existing_storage_and_reborrow_exclusively() -> Result<(), String> {
    let span = span();
    let owner = place(0, &span);
    let types = [PlanType::Int, PlanType::List(ListLeaf::Int, 1), PlanType::String];
    let shared = [
        PlanType::ScalarRef(vec![PlanType::Int]),
        PlanType::ListRef(ListLeaf::Int, 1),
        PlanType::StringRef,
    ];
    let exclusive = [
        PlanType::ScalarMutRef(vec![PlanType::Int]),
        PlanType::ListMutRef(ListLeaf::Int, 1),
        PlanType::StringMutRef,
    ];
    for index in 0..types.len() {
        let locals = vec![local(types[index].clone())];
        let borrowed = explicit_input_operation(
            &locals,
            owner.clone(),
            OwnershipFact::Borrow,
            &shared[index],
            IncanInputAccess::Shared,
            false,
            &span,
        )?;
        assert!(borrowed == RvalueKind::Borrow(owner.clone()));
        let written = explicit_input_operation(
            &locals,
            owner.clone(),
            OwnershipFact::MutBorrow,
            &exclusive[index],
            IncanInputAccess::Exclusive,
            false,
            &span,
        )?;
        assert!(written == RvalueKind::MutBorrow(owner.clone()));
        let reread = explicit_input_operation(
            &[local(shared[index].clone())],
            owner.clone(),
            OwnershipFact::Borrow,
            &shared[index],
            IncanInputAccess::Shared,
            false,
            &span,
        )?;
        let dereferenced = Place {
            local: 0,
            projection: Projection::Deref(types[index].clone()),
            span: span.clone(),
        };
        assert!(reread == RvalueKind::Borrow(dereferenced));
        let reborrow = explicit_input_operation(
            &[local(exclusive[index].clone())],
            owner.clone(),
            OwnershipFact::MutBorrow,
            &exclusive[index],
            IncanInputAccess::Exclusive,
            false,
            &span,
        )?;
        let RvalueKind::MutBorrow(storage) = reborrow else {
            return Err("an exclusive loan of existing exclusive storage is a reborrow".into());
        };
        assert_eq!(storage.local, owner.local);
        assert!(storage.projection == Projection::Deref(types[index].clone()));
    }
    // Rust generic references must borrow indexed nominal and tuple storage through the same checked accessors.
    for (leaf, element) in [
        (ListLeaf::Int, PlanType::Int),
        (ListLeaf::Model(0, "Row".into()), PlanType::Model(0, "Row".into())),
        (
            ListLeaf::Tuple(vec![TupleElement::Int]),
            PlanType::Tuple(vec![TupleElement::Int]),
        ),
    ] {
        for root in [PlanType::List(leaf.clone(), 1), PlanType::ListMutRef(leaf.clone(), 1)] {
            let module = BodyIrModule::declarations_only("indexed_loans".into());
            let mut builder = synthetic_builder(
                synthetic_program_context(&module, Arc::default()),
                SyntheticFrame {
                    locals: vec![local(PlanType::Unit), local(root)],
                    parameter_count: 0,
                    file: "explicit_arguments.incn".into(),
                    module_identity: "indexed_loans".into(),
                    unions: Vec::new(),
                    intrinsics: Vec::new(),
                    name: "take_element".into(),
                    owned: Vec::new(),
                },
            );
            let _ = builder.new_block(&span);
            let mut source = SourcePlace::from_local(LocalId(0));
            source
                .projection
                .push(PlaceElem::Index(Box::new(Operand::Constant(Constant::Int(0)))));
            let reference = crate::layout_types::mutable_receiver_type(element.clone())?;
            crate::call_arguments::call_argument_operand(
                &mut builder,
                &Operand::place(source, OwnershipFact::MutBorrow, false),
                &reference,
                &span,
                false,
                IncanInputAccess::Inferred,
            )?;
            assert_eq!(
                builder
                    .externals
                    .iter()
                    .filter(|call| call.path.ends_with("borrow_list_mut"))
                    .count(),
                1
            );
        }
    }
    source_default_take_uses_replacement()?;
    Ok(())
}

/// A checked native memory take lends stored source values but constructs their replacement through Incan Default.
fn source_default_take_uses_replacement() -> Result<(), String> {
    use incan_semantics_core::body_ir::{
        ArgumentBinding, ArgumentElement, LoafCallable, NamedCallableTarget, rust_item_identity,
    };
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };

    let span = span();
    let identity = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "Row",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 10),
    );
    let mut row = super::model_types::nominal(identity, "Row", &[]);
    row.fields.push("value".into());
    row.field_identities.push(CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "value",
        SemanticSourceTargetKind::Field,
        HirSourceSpan::new(1, 2),
    ));
    row.field_aliases.push(None);
    row.field_types.push(IncanType::Primitive(IncanPrimitiveType::Int));
    row.field_public.push(true);
    row.derives.push("Default".into());
    let mut module = BodyIrModule::declarations_only("app".into());
    module.nominal_declarations.push(row);
    let canonical = rust_item_identity("std::mem::take").ok_or("test memory take lacks its native identity")?;
    let row_type = IncanType::Named("Row".into());
    module.loaf_callables.push(LoafCallable {
        canonical: canonical.clone(),
        item: "std::mem::take".into(),
        parameters: vec![IncanType::RefMut(Box::new(row_type.clone()))],
        return_type: row_type.clone(),
        type_parameters: Vec::new(),
        native_type_arguments: vec![row_type],
        native_callable_parameters: Vec::new(),
        parameter_defaults: Vec::new(),
        declaration_frame: None,
    });
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::new(constructors)).lowering_frame(),
        SyntheticFrame {
            locals: vec![
                local(PlanType::Unit),
                local(PlanType::Model(0, "Row".into())),
                local(PlanType::Model(0, "Row".into())),
            ],
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: "app".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "take_source".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(&span);
    let target = NamedCallableTarget {
        name: "take".into(),
        canonical: Some(canonical),
        direct_call_id: None,
        builtin: None,
        type_args: vec![IncanType::Named("Row".into())],
        binding: ArgumentBinding::UnresolvedPositional,
        receiver_type: None,
        trait_arguments: None,
    };
    crate::calls::lower_loaf_call(
        &module,
        &mut builder,
        &target,
        &[ArgumentElement::One(Operand::place(
            SourcePlace::from_local(LocalId(0)),
            OwnershipFact::MutBorrow,
            false,
        ))],
        &Some(SourcePlace::from_local(LocalId(1))),
        &span,
    )?;
    assert!(
        builder
            .externals
            .iter()
            .any(|call| call.path == "core::mem::replace" && call.parameters.len() == 2)
    );
    assert!(!builder.externals.iter().any(|call| call.path == "std::mem::take"));
    static_source_take_keeps_element_loan(&module, &target)?;
    Ok(())
}

/// A source model element is lent under its root guard without snapshotting the list.
fn static_source_take_keeps_element_loan(
    module: &BodyIrModule,
    target: &incan_semantics_core::body_ir::NamedCallableTarget,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::{
        ArgumentElement, GlobalPlace, GlobalWritePolicy, StaticDeclaration, StaticInitializer,
    };
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind};

    // This test owns its checked declaration metadata; cloning it does not duplicate a runtime collection.
    let mut module = module.clone();
    let canonical = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "ROWS",
        SemanticSourceTargetKind::Static,
        HirSourceSpan::new(20, 30),
    );
    let ty = IncanType::Generic {
        base: "List".into(),
        args: vec![IncanType::Named("Row".into())],
    };
    module.static_declarations.push(StaticDeclaration {
        canonical: canonical.clone(),
        ty: ty.clone(),
        initial: StaticInitializer::Computed(Box::new(super::bodies::empty_body("ROWS"))),
    });
    let mut root = SourcePlace::from_global(GlobalPlace {
        identity: canonical,
        ty,
        write_policy: GlobalWritePolicy::ProjectionOnly,
    });
    root.projection
        .push(PlaceElem::Index(Box::new(Operand::Constant(Constant::Int(0)))));
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::new(constructors)).lowering_frame(),
        SyntheticFrame {
            locals: vec![local(PlanType::Unit), local(PlanType::Model(0, "Row".into()))],
            parameter_count: 0,
            file: span().file.to_string(),
            module_identity: "app".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "static_take_source".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(&span());
    crate::calls::lower_loaf_call(
        &module,
        &mut builder,
        target,
        &[ArgumentElement::One(Operand::place(
            root,
            OwnershipFact::MutBorrow,
            false,
        ))],
        &Some(SourcePlace::from_local(LocalId(0))),
        &span(),
    )?;
    assert!(builder.externals.iter().any(|call| call.path == "core::mem::replace"));
    assert!(
        builder
            .externals
            .iter()
            .any(|call| call.path.ends_with("borrow_list_mut"))
    );
    assert!(!builder.externals.iter().any(|call| call.path.ends_with("clone_list")));
    Ok(())
}

/// Owned lists move only from their real owner; Clone, Borrow and a moved ListRef cannot create a snapshot.
#[test]
fn explicit_owned_inputs_never_clone_borrowed_storage() -> Result<(), String> {
    let span = span();
    let owner = place(0, &span);
    let ty = PlanType::List(ListLeaf::Int, 1);
    let locals = vec![local(ty.clone())];
    let moved = explicit_input_operation(
        &locals,
        owner.clone(),
        OwnershipFact::Move,
        &ty,
        IncanInputAccess::Owned,
        false,
        &span,
    )?;
    assert!(moved == RvalueKind::Use(read_place(owner.clone(), true, &span)));
    for fact in [
        OwnershipFact::Clone,
        OwnershipFact::Borrow,
        OwnershipFact::Copy,
        OwnershipFact::MutBorrow,
    ] {
        assert!(
            explicit_input_operation(&locals, owner.clone(), fact, &ty, IncanInputAccess::Owned, false, &span).is_err()
        );
    }
    let borrowed = vec![local(PlanType::ListRef(ListLeaf::Int, 1))];
    assert!(
        explicit_input_operation(
            &borrowed,
            owner,
            OwnershipFact::Move,
            &ty,
            IncanInputAccess::Owned,
            false,
            &span
        )
        .is_err()
    );
    Ok(())
}

/// A writable field remains the same place, and a shared reference midway through a path removes write authority.
#[test]
fn explicit_nested_loans_keep_paths_and_refuse_shared_ancestors() -> Result<(), String> {
    let span = span();
    let locals = vec![local(PlanType::Model(0, "Customer".into()))];
    let at = |fields: Vec<FieldProjection>| Place {
        local: 0,
        projection: Projection::Fields(fields),
        span: span.clone(),
    };
    let nested = at(vec![
        FieldProjection::new(1, PlanType::Model(1, "Address".into())),
        FieldProjection::new(2, PlanType::String),
    ]);
    let written = explicit_input_operation(
        &locals,
        nested.clone(),
        OwnershipFact::MutBorrow,
        &PlanType::StringMutRef,
        IncanInputAccess::Exclusive,
        false,
        &span,
    )?;
    assert!(written == RvalueKind::MutBorrow(nested.clone()));
    assert!(
        explicit_input_operation(
            &locals,
            nested,
            OwnershipFact::Move,
            &PlanType::String,
            IncanInputAccess::Owned,
            false,
            &span
        )
        .is_err()
    );
    let stored_reference = at(vec![FieldProjection::new(2, PlanType::StringRef)]);
    let mut dereference = FieldProjection::new(-1, PlanType::String);
    dereference.dereferences = 1;
    let expected_reference = at(vec![FieldProjection::new(2, PlanType::StringRef), dereference]);
    let shared = explicit_input_operation(
        &locals,
        stored_reference.clone(),
        OwnershipFact::Borrow,
        &PlanType::StringRef,
        IncanInputAccess::Shared,
        false,
        &span,
    )?;
    assert!(shared == RvalueKind::Borrow(expected_reference));
    let mismatched = explicit_input_operation(
        &locals,
        stored_reference,
        OwnershipFact::Borrow,
        &PlanType::ScalarRef(vec![PlanType::Int]),
        IncanInputAccess::Shared,
        false,
        &span,
    );
    assert!(
        mismatched.is_err(),
        "a stored text reference cannot supply an integer referent"
    );
    let mut through = FieldProjection::new(2, PlanType::String);
    through.dereferences = 1;
    let through_shared = at(vec![
        FieldProjection::new(1, PlanType::ModelRef(1, "Address".into())),
        through,
    ]);
    assert!(
        explicit_input_operation(
            &locals,
            through_shared.clone(),
            OwnershipFact::MutBorrow,
            &PlanType::StringMutRef,
            IncanInputAccess::Exclusive,
            false,
            &span,
        )
        .is_err()
    );
    let reread = explicit_input_operation(
        &locals,
        through_shared.clone(),
        OwnershipFact::Borrow,
        &PlanType::StringRef,
        IncanInputAccess::Shared,
        false,
        &span,
    )?;
    assert!(reread == RvalueKind::Borrow(through_shared));
    Ok(())
}

/// A mismatched slot vector or checked fact is refused instead of defaulting to ordinary call semantics.
#[test]
fn explicit_input_slots_and_facts_cannot_fall_back() -> Result<(), String> {
    let accesses = [
        IncanInputAccess::Shared,
        IncanInputAccess::Owned,
        IncanInputAccess::Exclusive,
    ];
    assert!(argument_access(&accesses, 3, 2)? == IncanInputAccess::Exclusive);
    assert!(argument_access(&accesses, 3, 0)? == IncanInputAccess::Shared);
    assert!(argument_access(&accesses, 2, 0).is_err());
    assert!(argument_access(&accesses, 3, 3).is_err());
    assert!(argument_access(&[], 1, 0)? == IncanInputAccess::Inferred);
    let span = span();
    let owner = place(0, &span);
    let locals = vec![local(PlanType::Int)];
    let exclusive = PlanType::ScalarMutRef(vec![PlanType::Int]);
    for fact in [
        OwnershipFact::Move,
        OwnershipFact::Clone,
        OwnershipFact::Copy,
        OwnershipFact::Unknown,
    ] {
        let operation = explicit_input_operation(
            &locals,
            owner.clone(),
            fact,
            &exclusive,
            IncanInputAccess::Exclusive,
            false,
            &span,
        );
        assert!(operation.is_err());
    }
    let shared_fact = explicit_input_operation(
        &locals,
        owner,
        OwnershipFact::Borrow,
        &exclusive,
        IncanInputAccess::Shared,
        false,
        &span,
    );
    assert!(shared_fact.is_err());
    Ok(())
}
