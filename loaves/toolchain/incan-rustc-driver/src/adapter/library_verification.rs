//! Source-backed declarations, native bridges and statics, and library layout, enum and argument verification.

use super::{
    Carrier, Plan, PlanError, PlanType, Sources, TyCtxt, ast, callees, declarations, types, union_debug, validation,
    value_enum_serde,
};
use crate::native_declarations::DeclarationInputs;
use crate::native_requirements::{NativeRequirements, StaticGuard};
use crate::plan::Callee;
use incan_lang::lang::derives::{self, DeriveId};
use rustc_middle::ty::{self, Ty, TypeFoldable, TypeFolder, TypeSuperFoldable, TypeVisitableExt};
use std::collections::{BTreeMap, BTreeSet};

/// Append source-backed carrier and nominal declarations in their established order. The shared source cache maps
/// each declaration span before construction; typed failures return to the callback's existing fatal boundary.
pub(super) fn add_source_backed_declarations(
    plan: &super::PlanReader,
    requirements: &NativeRequirements,
    sources: &Sources<'_>,
    generator: &ast::attr::AttrIdGenerator,
    krate: &mut ast::Crate,
) -> Result<(), PlanError> {
    let span = sources.span(&plan.span)?;
    krate.items.extend(crate::cloneable_closures::items(
        plan,
        &plan.declarations_for(plan),
        &requirements.cloned_signatures,
        span,
    )?);
    krate
        .items
        .extend(crate::formatting::items(&requirements.formats, span));
    krate
        .items
        .extend(crate::zip_carriers::items(plan, &requirements.zip_shapes, span)?);
    for output in &requirements.future_outputs {
        krate.items.push(crate::futures::alias(output, krate.spans.inner_span));
        krate
            .items
            .push(crate::futures::borrowed_alias(output, krate.spans.inner_span));
    }
    for value in &plan.enums {
        let span = sources.span(&value.span)?;
        krate.items.extend(enum_items(plan, value, generator, span)?);
    }
    for value in &plan.generic_enums {
        let span = sources.span(&value.span)?;
        krate.items.extend(crate::generic_enums::items(value, generator, span));
    }
    for model in &plan.generic_models {
        let span = sources.span(&model.span)?;
        krate
            .items
            .extend(crate::generic_layouts::items(model, generator, span));
    }
    for model in &plan.models {
        let span = sources.span(&model.span)?;
        krate
            .items
            .extend(declarations::model_items(plan, model, generator, span)?);
        if !model.checked_deserialize.is_empty() {
            krate.items.push(crate::checked_json::forwarding_impl(model, span));
        }
    }
    krate.items.extend(crate::foreign::items(
        &requirements.foreign,
        generator,
        krate.spans.inner_span,
    )?);
    Ok(())
}

/// Keep the declaration order of compiler-owned adapters while propagating their typed preflight refusals.
pub(super) fn native_bridge_items(
    plan: &Plan,
    declarations: &DeclarationInputs<'_>,
    requirements: &NativeRequirements,
    span: rustc_span::Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = crate::shared_callables::items(&requirements.shared_signatures, span);
    items.extend(crate::panic_hooks::items(
        declarations,
        &requirements.panic_signatures,
        span,
    )?);
    items.extend(crate::field_metadata::items(
        plan,
        declarations,
        &requirements.field_metadata,
        &requirements.shape_metadata,
        span,
    )?);
    items.extend(crate::comparison_bridges::items(declarations, span)?);
    items.extend(crate::fallible_bridges::items(declarations, span)?);
    items.extend(crate::fallible_bridges::ordinary_items(declarations, span)?);
    items.extend(crate::callable_bridges::items(declarations, span)?);
    items.extend(crate::native_trait_bridges::items(declarations, span)?);
    items.extend(crate::open_traits::items(&plan.open_traits, declarations, span)?);
    Ok(items)
}

/// Keep computed storage and its accessors in declaration order; rustc retains their ordinary MIR providers.
pub(super) fn native_static_items(
    plan: &super::PlanReader,
    declarations: &DeclarationInputs<'_>,
    requirements: &NativeRequirements,
    sources: &Sources<'_>,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = Vec::new();
    let static_exports = plan
        .exports
        .iter()
        .filter_map(|export| {
            export
                .name
                .starts_with(incan_semantics_core::body_ir::LINKED_STATIC_ACCESSOR_PREFIX)
                .then(|| export.path.strip_prefix("crate::"))
                .flatten()
        })
        .collect();
    let mut local: BTreeMap<i64, BTreeSet<&str>> = BTreeMap::new();
    let mut linked = BTreeSet::new();
    for guard in &requirements.static_guards {
        match guard {
            StaticGuard::Local(slot, method) => {
                local.entry(*slot).or_default().insert(method.as_str());
            }
            StaticGuard::Linked(path, method) => {
                linked.insert((path.as_str(), method.as_str()));
            }
        }
    }
    for cell in &plan.statics {
        let span = sources.span(&cell.span)?;
        items.extend(crate::statics::cell_items(
            declarations,
            cell,
            plan.static_names.cell(cell.slot)?,
            &static_exports,
            requirements.static_loads.contains(&cell.slot),
            local.get(&cell.slot),
            span,
        )?);
    }
    items.extend(crate::statics::linked_method_items(
        declarations,
        linked,
        sources.span(&plan.span)?,
    )?);
    Ok(items)
}

/// Reject synthesized nominal clones without a native Clone implementation before rustc constructs their MIR.
pub(super) fn verify_planned_clone_bounds(
    tcx: TyCtxt<'_>,
    clone_bounds: &[Callee],
    verification: &mut super::VerifiedExternals,
) -> Result<(), PlanError> {
    for callee in clone_bounds {
        let (definition, arguments) = crate::terminators::call_instance(tcx, callee)?;
        verification.verify_bounds(tcx, definition, arguments)?;
    }
    Ok(())
}

/// Identify opaque return ABIs before normalization can reveal their implementation layout. Ordinary associated
/// projections remain eligible for concrete normalization; an implicit return-position `impl Trait` associated type
/// keeps the opaque boundary its caller must satisfy before constructing MIR.
pub(super) fn has_opaque_return_abi(tcx: TyCtxt<'_>, output: rustc_middle::ty::Ty<'_>) -> bool {
    match output.kind() {
        rustc_middle::ty::Alias(_, alias) => match alias.kind {
            rustc_middle::ty::Opaque { .. } => true,
            rustc_middle::ty::Projection { def_id } => tcx.is_impl_trait_in_trait(def_id),
            _ => false,
        },
        _ => false,
    }
}

/// Check every retained native layout against metadata. A field whose planned type is not its native type becomes
/// opaque in a refined plan, which is validated again: any read, write or construction relying on that field is then
/// refused, while the layout's other fields stay usable. No refinement is needed when every planned type matches.
pub(super) fn verify_library_layouts(
    tcx: TyCtxt<'_>,
    plan: &super::PlanReader,
    verification: &mut super::VerifiedExternals,
) -> Result<Option<Plan>, PlanError> {
    let opaque = opaque_fields(tcx, &plan.models, verification)?;
    if opaque.is_empty() {
        return Ok(None);
    }
    let mut refined = (**plan).clone();
    for (owner, slot) in opaque {
        let model = &mut refined.models[owner];
        let index = i64::try_from(slot).map_err(|_| PlanError::Unsupported {
            function: model.library_item.clone(),
            reason: "native field slot overflow".into(),
        })?;
        model.fields[slot].ty = PlanType::Unit;
        model.unavailable_native_fields.push(index);
    }
    let declarations = plan.declarations_for(&refined);
    let validation = validation::BodyValidation::prepare(&declarations, true)?;
    for body in plan.preflight_products() {
        validation.verify(&declarations, body)?;
    }
    Ok(Some(refined))
}

/// Compute declaration refinements without reading or retaining any executable product.
fn opaque_fields(
    tcx: TyCtxt<'_>,
    models: &[crate::plan::ModelDeclaration],
    verification: &mut super::VerifiedExternals,
) -> Result<Vec<(usize, usize)>, PlanError> {
    let mut opaque = Vec::new();
    for (owner, model) in models.iter().enumerate() {
        if !model.library_item.is_empty() {
            opaque.extend(
                verify_library_layout(tcx, model, verification)?
                    .into_iter()
                    .map(|slot| (owner, slot)),
            );
        }
    }
    Ok(opaque)
}

/// Check a retained native layout against its crate's metadata at the plan's explicit type arguments, including their
/// bounds. Fields keep their names in order, and a field marked public must be public in metadata. Return the slots
/// whose planned type is not the field's instantiated native type, for the caller to make opaque. An opaque carrier
/// grants no projection; a field-bearing layout requires a native struct after alias instantiation. An imported
/// trait alias is validated with its default static object bound.
fn verify_library_layout(
    tcx: TyCtxt<'_>,
    model: &crate::plan::ModelDeclaration,
    verification: &mut super::VerifiedExternals,
) -> Result<Vec<usize>, PlanError> {
    let invalid = |reason: &str| PlanError::Unsupported {
        function: model.library_item.clone(),
        reason: reason.into(),
    };
    let def = callees::native_type_item(tcx, &model.library_item)?;
    if tcx.def_kind(def) == rustc_hir::def::DefKind::Trait {
        types::native_trait_object(tcx, def, &model.library_type_arguments, tcx.lifetimes.re_static)?;
        return if model.fields.is_empty() {
            Ok(Vec::new())
        } else {
            Err(invalid("native trait object grants no field layout"))
        };
    }
    if !callees::arity_admits(tcx, def, model.library_type_arguments.len()) {
        return Err(invalid(
            "unsupported stdlib layout type argument count differs from metadata",
        ));
    }
    let arguments = callees::arguments(tcx, def, &model.library_type_arguments)?;
    verification.verify_bounds(tcx, def, arguments)?;
    let copy = derives::as_str(DeriveId::Copy);
    if model.derives.iter().any(|derive| derive == copy) {
        let native = tcx.type_of(def).instantiate(tcx, arguments).skip_normalization();
        if !tcx.type_is_copy_modulo_regions(rustc_middle::ty::TypingEnv::fully_monomorphized(), native) {
            return Err(invalid("native Copy capability differs from metadata"));
        }
    }
    if model.fields.is_empty() {
        return Ok(Vec::new());
    }
    let native = tcx.type_of(def).instantiate(tcx, arguments).skip_normalization();
    let rustc_middle::ty::Adt(adt, arguments) = native.kind() else {
        return Err(invalid("native field layout requires a struct"));
    };
    if !adt.is_struct() {
        return Err(invalid("native field layout requires a struct"));
    }
    let declared = &adt.non_enum_variant().fields;
    if declared.len() != model.fields.len()
        && crate::generic_layouts::marker_type(tcx, *adt, arguments, model.fields.len()).is_none()
    {
        return Err(invalid("stdlib layout field count differs from metadata"));
    }
    let mut mismatched = Vec::new();
    for (slot, (field, planned)) in declared.iter().zip(&model.fields).enumerate() {
        if model.field_public.get(slot) == Some(&true) && !field.vis.is_public() {
            return Err(invalid("public native field is private in metadata"));
        }
        if field.name.as_str() != planned.name {
            return Err(invalid(&format!(
                "stdlib layout field `{}` at slot {slot} differs from metadata: native {}",
                planned.name, field.name,
            )));
        }
        let opaque = i64::try_from(slot).is_ok_and(|slot| model.unavailable_native_fields.contains(&slot));
        if opaque {
            continue;
        }
        let native = field.ty(tcx, arguments).skip_normalization();
        let expected = crate::types::native_type(tcx, &planned.ty)?;
        if !same_field_layout(tcx, native, expected, &planned.ty) {
            mismatched.push(slot);
        }
    }
    Ok(mismatched)
}

/// Match a published callable's binders wherever they occur in a field. Direct callable carriers already compare
/// erased free regions. A containing layout keeps its free region arguments and only anonymizes nested binders.
fn same_field_layout<'tcx>(tcx: TyCtxt<'tcx>, native: Ty<'tcx>, expected: Ty<'tcx>, planned: &PlanType) -> bool {
    if native == expected {
        return true;
    }
    if matches!(
        planned,
        PlanType::FunctionPointer(_) | PlanType::Closure(_) | PlanType::ExclusiveClosure(_)
    ) {
        return tcx.erase_and_anonymize_regions(native) == tcx.erase_and_anonymize_regions(expected);
    }
    native.has_bound_regions()
        && expected.has_bound_regions()
        && native.fold_with(&mut LayoutBinders(tcx)) == expected.fold_with(&mut LayoutBinders(tcx))
}

/// Rename bound variables uniformly through the field's whole type while retaining free region arguments.
struct LayoutBinders<'tcx>(TyCtxt<'tcx>);

impl<'tcx> TypeFolder<TyCtxt<'tcx>> for LayoutBinders<'tcx> {
    /// Use the field verifier's interner for rewritten nested types.
    fn cx(&self) -> TyCtxt<'tcx> {
        self.0
    }

    /// Anonymize this binder without changing its region relationships, then visit the binders it contains.
    fn fold_binder<T: TypeFoldable<TyCtxt<'tcx>>>(&mut self, binder: ty::Binder<'tcx, T>) -> ty::Binder<'tcx, T> {
        self.0.anonymize_bound_vars(binder).super_fold_with(self)
    }
}

/// Check the concrete SDK enum's argument count, bounds, ordered variants and instantiated payload types against
/// native metadata. Variant indices select rustc's own constructors and discriminants, including explicit tags.
/// Generic templates never authorize storage; retained Copy and Clone capabilities must hold for the concrete type.
pub(super) fn verify_library_enum(
    tcx: TyCtxt<'_>,
    value: &crate::plan::EnumDeclaration,
    verification: &mut super::VerifiedExternals,
) -> Result<(), PlanError> {
    let invalid = |reason: &str| PlanError::Invalid {
        function: value.library_item.clone(),
        reason: reason.into(),
    };
    let def = callees::library_item(tcx, &value.library_item, rustc_hir::def::DefKind::Enum)?;
    if !callees::arity_admits(tcx, def, value.library_type_arguments.len()) {
        return Err(invalid(
            "unsupported stdlib enum type argument count differs from metadata",
        ));
    }
    let owner = tcx.adt_def(def);
    let declared = owner.variants();
    if declared.len() != value.variants.len() {
        return Err(invalid("unsupported stdlib enum variant count differs from metadata"));
    }
    let arguments = callees::arguments(tcx, def, &value.library_type_arguments)?;
    verification.verify_bounds(tcx, def, arguments)?;
    if value
        .derives
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Copy))
    {
        let native = rustc_middle::ty::Ty::new_adt(tcx, owner, arguments);
        if !tcx.type_is_copy_modulo_regions(rustc_middle::ty::TypingEnv::fully_monomorphized(), native) {
            return Err(invalid("native enum Copy capability differs from metadata"));
        }
    }
    if value
        .derives
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Clone))
    {
        let owner = rustc_middle::ty::Ty::new_adt(tcx, tcx.adt_def(def), arguments);
        verification.verify_bounds(tcx, callees::clone_method(tcx)?, tcx.mk_args(&[owner.into()]))?;
    }
    for (variant, planned) in declared.iter().zip(&value.variants) {
        if variant.name.as_str() != planned.name || variant.fields.len() != planned.fields.len() {
            return Err(invalid("unsupported stdlib enum variant differs from metadata"));
        }
        for (slot, (field, ty)) in variant.fields.iter().zip(&planned.fields).enumerate() {
            let native = field.ty(tcx, arguments).skip_normalization();
            let retained = crate::types::native_type(tcx, ty)?;
            if native != retained {
                return Err(invalid(&format!(
                    "unsupported stdlib enum payload differs from metadata at {} slot {slot}: native {native}, retained {retained}",
                    variant.name
                )));
            }
        }
    }
    Ok(())
}

/// One planned enum as it is injected: its declaration with derive attributes, then the impls legacy writes by hand.
///
/// A union prints the member it holds through its own `Debug`; a value enum's serde form is its raw values, so its
/// serde derives become impls beside it instead of attributes, while any other enum derives serde as legacy does.
pub(super) fn enum_items(
    plan: &Plan,
    value: &crate::plan::EnumDeclaration,
    generator: &ast::attr::AttrIdGenerator,
    span: rustc_span::Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    if value.carrier != Carrier::Declared && value.name.starts_with(incan_mir_plan_native::OPEN_CARRIER_PREFIX) {
        return Ok(Vec::new());
    }
    let value_enum = !value.raw_kind.is_empty();
    let mut item = declarations::enum_declaration(plan, value, span)?;
    if value.carrier == Carrier::Declared && value.library_item.is_empty() {
        for derive in value
            .derives
            .iter()
            .filter(|derive| !(value_enum && derive.starts_with("serde::")))
        {
            item.attrs.push(declarations::derive_attribute(generator, derive, span));
        }
    }
    let mut items = vec![item];
    if value.member_debug {
        items.push(union_debug::member_debug_impl(value, span));
    }
    if value_enum && value.derives.iter().any(|derive| derive == "serde::Serialize") {
        items.push(value_enum_serde::serialize_impl(value, span));
    }
    if value_enum && value.derives.iter().any(|derive| derive == "serde::Deserialize") {
        items.push(value_enum_serde::deserialize_impl(value, span));
    }
    Ok(items)
}

/// Give each generic external declared without type arguments its own inferred ones. Its call keeps the admitted
/// lookup key and resolves this same refined record for both verification and MIR construction. Return the positions
/// in declaration order so the reader can preserve the original keys without retaining the old plan.
pub(super) fn instantiate_generic_externals(
    tcx: TyCtxt<'_>,
    plan: &Plan,
) -> Result<Option<(Plan, Vec<usize>)>, PlanError> {
    let mut inferred = Vec::new();
    for (index, external) in plan.externals.iter().enumerate() {
        if !external.type_arguments.is_empty() {
            continue;
        }
        let def = callees::external(tcx, &external.path)?;
        if callees::has_const_parameters(tcx, def) {
            continue;
        }
        if callees::arity_admits(tcx, def, 0) {
            continue;
        }
        inferred.push((index, callees::inferred_arguments(tcx, def, external)?));
    }
    if inferred.is_empty() {
        return Ok(None);
    }
    let mut instantiated = plan.clone();
    let positions = inferred
        .into_iter()
        .map(|(index, types)| {
            instantiated.externals[index].type_arguments = types;
            index
        })
        .collect();
    Ok(Some((instantiated, positions)))
}

/// Check every foreign alias's arity and parameter kinds before any native type query can expand an alias.
/// Bounds follow argument dependency order, so an invalid child cannot surface as a Rust alias diagnostic first.
/// Imported trait aliases use their default static object bound.
pub(super) fn verify_library_argument_profiles(
    tcx: TyCtxt<'_>,
    plan: &Plan,
    verification: &mut super::VerifiedExternals,
) -> Result<(), PlanError> {
    for model in plan.models.iter().filter(|model| !model.library_item.is_empty()) {
        let def = callees::native_type_item(tcx, &model.library_item)?;
        if tcx.def_kind(def) == rustc_hir::def::DefKind::Trait {
            types::native_trait_object(tcx, def, &model.library_type_arguments, tcx.lifetimes.re_static)?;
            continue;
        }
        let generics = tcx.generics_of(def);
        let reason = if !callees::arity_admits(tcx, def, model.library_type_arguments.len()) {
            Some("stdlib layout type argument count differs from metadata")
        } else if generics.parent_count != 0 {
            Some("native layout retains generics from an enclosing declaration")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(PlanError::Unsupported {
                function: model.library_item.clone(),
                reason: reason.into(),
            });
        }
    }
    for index in validation::library_model_order(&plan.models, &plan.enums)? {
        let model = &plan.models[index];
        if model.library_item.is_empty() {
            continue;
        }
        let def = callees::native_type_item(tcx, &model.library_item)?;
        if tcx.def_kind(def) == rustc_hir::def::DefKind::Trait {
            continue;
        }
        let arguments = callees::arguments(tcx, def, &model.library_type_arguments)?;
        verification.verify_bounds(tcx, def, arguments)?;
    }
    Ok(())
}
