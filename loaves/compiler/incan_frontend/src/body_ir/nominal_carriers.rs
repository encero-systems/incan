//! Project use-site carrier identities, retained after checked Body IR construction and before publication.
//!
//! Source names remain diagnostics. Carrier keys encode a checked nominal identity and are accompanied by that
//! identity in each frame's existing type map. Legacy checker tables and generated source are never changed.

use crate::body_ir::ContextModules;
use constructor_arguments::ConstructorCarriers;
use incan_semantics_core::body_ir::NominalLookup;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use super::{CanonicalSymbolId, IncanType, TypeCheckInfo, ast, bir, semantic_type_from_resolved};
use incan_lang::lang::surface::constructors::ConstructorId;
use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_lang::lang::types::ownership::{OwnershipMode, from_str as ownership_mode};
use incan_semantics_core::body_ir::{NOMINAL_CARRIER_KEY_PREFIX, nominal_carrier_key};

type Identities = BTreeMap<String, CanonicalSymbolId>;

mod constructor_arguments;

/// Retain the exact checked pattern target before projection erases its source alias or package-qualified spelling.
/// A wildcard has no payload local from which a later pass could recover this declaration-owned identity.
pub(super) fn retain_checked_site_type(ty: &mut IncanType, span: ast::Span, facts: &TypeCheckInfo) {
    let Some(checked) = facts.expr_type(span) else {
        return;
    };
    retain_checked_type(ty, checked, facts);
}

/// Preserve a checked type's exact owner before an alias or package-qualified leaf is normalized for Body IR.
/// Project-aware builders use this for inferred call arguments and other typed operations that have no result local
/// from which the final carrier pass could recover the original binding.
pub(super) fn retain_checked_type(ty: &mut IncanType, checked: &crate::symbols::ResolvedType, facts: &TypeCheckInfo) {
    let checked = semantic_type_from_resolved(checked);
    let mut leaves = Vec::new();
    super::named_leaf_paths(&checked, &mut Vec::new(), &mut leaves);
    let identities: Identities = leaves
        .into_iter()
        .filter_map(|(_, leaf)| {
            let super::RetainedTypeLeaf::Named(name) = leaf else {
                return None;
            };
            facts
                .declarations
                .named_type_identities
                .get(&name)
                .or_else(|| facts.declarations.body_ir_native_type_identities.get(&name))
                .map(|identity| (name, identity.clone()))
        })
        .collect();
    qualify_type(ty, Some(&checked), &identities);
}

/// Project a selected declaration's own checked field binding, without consulting a consumer's spelling table.
pub(super) fn retain_declared_type(ty: &mut IncanType, identities: &dyn NominalLookup) {
    qualify_type(ty, None, identities);
}

/// Retain source nominal identity on every admitted project's type-bearing declaration and deferred frame.
pub(super) fn retain(
    module: &mut bir::BodyIrModule,
    facts: &TypeCheckInfo,
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
) {
    retain_return_owners(module, context, selected);
    let constructors = constructor_arguments::collect(module, context);
    for declaration in &mut module.nominal_declarations {
        retain_declaration_carrier(declaration);
        for ty in &mut declaration.field_types {
            qualify_type(ty, None, &declaration.named_type_identities);
        }
        for adoption in &mut declaration.trait_adoptions {
            for argument in &mut adoption.arguments {
                qualify_type(argument, None, &declaration.named_type_identities);
            }
        }
        if let Some(body) = &mut declaration.field_default_body {
            retain_body(body, facts, &constructors);
        }
        for partial in &mut declaration.method_partial_defaults {
            retain_body(&mut partial.frame, facts, &constructors);
        }
    }
    for alias in &mut module.type_alias_declarations {
        qualify_type(&mut alias.ty, None, &alias.named_type_identities);
    }
    for declaration in &mut module.enum_declarations {
        for variant in &mut declaration.variants {
            for ty in &mut variant.fields {
                qualify_type(ty, None, &declaration.named_type_identities);
            }
        }
    }
    let mut trait_arguments = module
        .trait_implementations
        .iter_mut()
        .flat_map(|implementation| {
            implementation.slot_arguments.iter_mut().chain(
                implementation
                    .type_arguments
                    .iter_mut()
                    .map(|binding| &mut binding.argument),
            )
        })
        .peekable();
    if trait_arguments.peek().is_some() {
        let module_identities = super::parameter_types::shared_retained_type_identities(facts);
        for argument in trait_arguments {
            qualify_type(argument, None, module_identities);
        }
    }
    for body in &mut module.bodies {
        if super::body_is_selected(body, selected) {
            continue;
        }
        retain_body(body, facts, &constructors);
    }
    for binding in &mut module.decorated_bindings {
        retain_body(&mut binding.original_body, facts, &constructors);
    }
    for storage in &mut module.static_declarations {
        if let bir::StaticInitializer::Computed(body) = &mut storage.initial {
            retain_body(body, facts, &constructors);
            storage.ty = body.return_type.clone();
        }
    }
}

/// Use the original checked leaf where projection erased its qualified name; otherwise keep the retained type.
/// Generic owners use the same retained identity as plain nominal leaves; their arguments retain separate owners.
fn qualify_type(ty: &mut IncanType, checked: Option<&IncanType>, identities: &dyn NominalLookup) {
    qualify_type_storage(ty, checked, identities, false);
}

/// Qualify types in place and give authored shared borrows inside nominal storage the same representation as
/// shared references already projected by returned-view and call lowering. Declaration ownership modes remain
/// in checked callable metadata; this pass selects the concrete storage seen by all users of a nominal instance.
fn qualify_type_storage(
    ty: &mut IncanType,
    checked: Option<&IncanType>,
    identities: &dyn NominalLookup,
    nominal_storage: bool,
) {
    if let IncanType::Generic { base, .. } = ty {
        let original = match checked {
            Some(IncanType::Generic { base, .. }) => Some(IncanType::Named(base.clone())),
            _ => None,
        };
        let mut owner = IncanType::Named(base.clone());
        qualify_type(&mut owner, original.as_ref(), identities);
        if let IncanType::Named(name) = owner {
            *base = name;
        }
    }
    match ty {
        IncanType::Named(name) => {
            let selected = match checked {
                Some(IncanType::Named(original)) => identities
                    .binding(original)
                    .filter(|identity| identity.declaration_name == *name || original == name),
                _ => None,
            }
            .or_else(|| identities.binding(name));
            if let Some(key) = selected.and_then(nominal_carrier_key) {
                *name = key;
            }
        }
        IncanType::Generic { base, args } => {
            let original = match checked {
                Some(IncanType::Generic { args, .. }) => Some(args.as_slice()),
                _ => None,
            };
            let storage = nominal_storage || base.starts_with(NOMINAL_CARRIER_KEY_PREFIX);
            for (index, element) in args.iter_mut().enumerate() {
                qualify_type_storage(
                    element,
                    original.and_then(|types| types.get(index)),
                    identities,
                    storage,
                );
            }
            if nominal_storage
                && ownership_mode(base) == Some(OwnershipMode::Borrowed)
                && let [value] = args.as_mut_slice()
            {
                *ty = IncanType::Ref(Box::new(std::mem::replace(value, IncanType::Unknown)));
            }
        }
        IncanType::Tuple(args) => {
            let original = match checked {
                Some(IncanType::Tuple(args)) => Some(args.as_slice()),
                _ => None,
            };
            for (index, element) in args.iter_mut().enumerate() {
                qualify_type_storage(
                    element,
                    original.and_then(|types| types.get(index)),
                    identities,
                    nominal_storage,
                );
            }
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => {
            let original = match checked {
                Some(IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner)) => {
                    Some(inner.as_ref())
                }
                _ => None,
            };
            qualify_type_storage(inner, original, identities, nominal_storage);
        }
        IncanType::NativeArray { element, .. } => {
            let original = match checked {
                Some(IncanType::NativeArray { element, .. }) => Some(element.as_ref()),
                _ => None,
            };
            qualify_type_storage(element, original, identities, nominal_storage);
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                qualify_type_storage(&mut parameter.ty, None, identities, nominal_storage);
            }
            qualify_type_storage(return_type, None, identities, nominal_storage);
        }
        _ => {}
    }
}

/// Retain a frame's carrier independently from the caller; defaults and closures continue to use that same frame.
fn retain_body(body: &mut bir::Body, facts: &TypeCheckInfo, constructors: &ConstructorCarriers) {
    retain_constructor_results(
        &body.block.stmts,
        &mut body.locals,
        &mut body.named_type_identities,
        constructors,
    );
    for parameter in &body.params {
        if let bir::CallableParamDefault::Source(default) = &parameter.default {
            retain_constructor_results(
                &default.stmts,
                &mut body.locals,
                &mut body.named_type_identities,
                constructors,
            );
        }
    }
    retain_body_types(body, Some(facts));
}

/// Project authenticated published types through their retained bindings, including pre-carrier-key enum bodies.
/// This consumes declaration-owned identities only; no consumer spelling, source lookup or inference participates.
pub(crate) fn retain_published_frame(body: &mut bir::Body) {
    let identities = &mut body.named_type_identities;
    let additions: Vec<_> = identities
        .entries()
        .map(|(_, binding)| binding)
        .filter_map(|identity| {
            let key = nominal_carrier_key(identity)?;
            (identities.binding(&key).is_none()).then(|| (key, identity.clone()))
        })
        .collect();
    if !additions.is_empty() {
        let owned = std::sync::Arc::make_mut(identities).make_mut();
        for (key, identity) in additions {
            owned.entry(key).or_insert(identity);
        }
    }
    retain_body_types(body, None);
}

/// Retain canonical carriers on decoded declarations without rechecking or changing their persisted ownership.
pub(crate) fn retain_published_module(module: &mut bir::BodyIrModule) {
    for declaration in &mut module.nominal_declarations {
        if declaration.linked_layout_witness.is_none() {
            retain_published_model_layout(declaration);
        }
    }
    for declaration in &mut module.enum_declarations {
        if declaration.linked_layout_witness.is_none() {
            retain_published_enum_layout(declaration);
        }
    }
    for alias in &mut module.type_alias_declarations {
        qualify_type(&mut alias.ty, None, &alias.named_type_identities);
    }
    for body in &mut module.bodies {
        retain_published_frame(body);
    }
    for binding in &mut module.decorated_bindings {
        retain_published_frame(&mut binding.original_body);
    }
    for storage in &mut module.static_declarations {
        if let bir::StaticInitializer::Computed(body) = &mut storage.initial {
            retain_published_frame(body);
            storage.ty = body.return_type.clone();
        }
    }
}

/// Normalize the checked field and default frame carriers as they are consumed through a published Loaf.
fn retain_published_model_layout(declaration: &mut bir::NominalDeclaration) {
    // Preserve the authenticated owner even when an older source-owned layout used only its short name.
    retain_declaration_carrier(declaration);
    for ty in &mut declaration.field_types {
        qualify_type(ty, None, &declaration.named_type_identities);
    }
    if let Some(body) = &mut declaration.field_default_body {
        retain_published_frame(body);
    }
    for partial in &mut declaration.method_partial_defaults {
        retain_published_frame(&mut partial.frame);
    }
}

/// Normalize the checked variant field carriers as they are consumed through a published Loaf.
fn retain_published_enum_layout(declaration: &mut bir::EnumDeclaration) {
    for variant in &mut declaration.variants {
        for ty in &mut variant.fields {
            qualify_type(ty, None, &declaration.named_type_identities);
        }
    }
}

/// Select a native item only for models whose checked layout did not already name a native carrier.
pub fn linked_model_item(declaration: &bir::NominalDeclaration) -> Option<String> {
    declaration
        .native_item
        .is_empty()
        .then(|| linked_type_item(&declaration.canonical, &declaration.type_parameters))
        .flatten()
}

/// Select the exact provider-owned item for a linked enum layout.
pub fn linked_enum_item(declaration: &bir::EnumDeclaration) -> Option<String> {
    linked_type_item(&declaration.canonical, &declaration.type_parameters)
}

/// Select a native carrier or the provider's compiled template; generic newtypes keep their governed storage.
fn linked_type_item(identity: &CanonicalSymbolId, parameters: &[String]) -> Option<String> {
    use incan_semantics_core::SemanticSourceTargetKind;
    bir::native_nominal_item(identity).or_else(|| {
        (parameters.is_empty()
            || matches!(
                identity.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Enum
            ))
        .then(|| bir::loaf_item_path(identity))
        .flatten()
    })
}

/// Publish the witness of the normalized, linked declaration, excluding closed specializations. The native item is
/// temporary because the compiled and direct consumers share this frame but select linkage at different boundaries.
pub fn publish_linked_layout(
    fragment: &mut incan_semantics_core::executable_representation::ExecutableDeclaration,
) -> Option<(String, String)> {
    use incan_semantics_core::semantic_digest::{enum_layout_witness, model_layout_witness};
    if let Some(model) = fragment.nominal_mut() {
        if !model.native_type_arguments.is_empty() {
            return None;
        }
        retain_published_model_layout(model);
        let original = linked_model_item(model).map(|item| std::mem::replace(&mut model.native_item, item));
        let witness = model_layout_witness(model);
        if let Some(item) = original {
            model.native_item = item;
        }
        return trace_published_layout(&model.canonical, witness);
    }
    let enumeration = fragment.enum_layout_mut()?;
    if !enumeration.native_type_arguments.is_empty() {
        return None;
    }
    retain_published_enum_layout(enumeration);
    let original = linked_enum_item(enumeration).map(|item| std::mem::replace(&mut enumeration.native_item, item));
    let witness = enum_layout_witness(enumeration);
    if let Some(item) = original {
        enumeration.native_item = item;
    }
    trace_published_layout(&enumeration.canonical, witness)
}

/// Record one producer computation. An unwitnessable declaration retains the ordinary uncached route.
fn trace_published_layout(
    identity: &CanonicalSymbolId,
    witness: Result<(String, String), incan_semantics_core::semantic_digest::DigestError>,
) -> Option<(String, String)> {
    tracing::trace!(
        target: "incan::invocation", phase = "linked_layout_computed", declaration = %identity.render_compact(),
        recorded = witness.is_ok(),
    );
    witness.ok()
}

/// Bind one declaration's encoded carrier to its exact checked owner without replacing a conflicting retained fact.
fn retain_declaration_carrier(declaration: &mut bir::NominalDeclaration) {
    if let Some(key) = nominal_carrier_key(&declaration.canonical)
        && !declaration.named_type_identities.contains_key(&key)
    {
        retain_binding(&mut declaration.named_type_identities, &key, &declaration.canonical);
    }
}

/// Apply one identity map to every frame type; checked source spans refine erased aliases only during creation.
fn retain_body_types(body: &mut bir::Body, facts: Option<&TypeCheckInfo>) {
    let identities = &body.named_type_identities;
    let binding = body.canonical.as_ref().and_then(|canonical| {
        facts?
            .declarations
            .function_bindings_by_span
            .values()
            .chain(facts?.declarations.method_bindings_by_span.values())
            .find(|binding| binding.identity.as_ref() == Some(canonical))
    });
    let checked_return = binding.map(|binding| semantic_type_from_resolved(&binding.return_type));
    qualify_type(&mut body.return_type, checked_return.as_ref(), identities);
    for local in &mut body.locals {
        let span = local.span;
        let checked = facts
            .and_then(|facts| {
                facts.expr_type(span).or_else(|| {
                    local
                        .name
                        .as_deref()
                        .and_then(|name| facts.resolved_write_type(span, name))
                })
            })
            .map(semantic_type_from_resolved);
        qualify_type(&mut local.ty, checked.as_ref(), identities);
    }
    for parameter in &mut body.params {
        if parameter.ty.contains_self_type() {
            qualify_type(&mut parameter.ty, None, identities);
        } else {
            parameter.ty = body.locals[parameter.local.index()].ty.clone();
        }
        retain_default(&mut parameter.default, identities);
    }
    retain_statements(&mut Arc::make_mut(&mut body.block).stmts, identities);
}

/// A checked construction selects its destination carrier directly, even when another import has the same name.
fn retain_constructor_results(
    statements: &[bir::Statement],
    locals: &mut [bir::LocalDecl],
    identities: &mut bir::SharedIdentities,
    constructors: &ConstructorCarriers,
) {
    for statement in statements {
        match &statement.kind {
            bir::StatementKind::Assign { place, rvalue } => {
                if let bir::Rvalue::Aggregate(bir::AggregateKind::Constructor(target), arguments) = rvalue {
                    retain_constructed_local(place, target, locals, identities);
                    constructor_arguments::retain(target, arguments, locals, identities, constructors);
                }
                if let bir::Rvalue::Use(bir::Operand::Place(source)) = rvalue {
                    retain_copied_local(place, &source.place, locals, identities);
                }
                match rvalue {
                    bir::Rvalue::BinaryOp(bir::BinOp::Eq | bir::BinOp::Ne, left, right) => {
                        constructor_arguments::retain_comparison(left, right, locals, identities, constructors);
                    }
                    bir::Rvalue::Closure { body, .. } => {
                        retain_constructor_results(&body.stmts, locals, identities, constructors)
                    }
                    bir::Rvalue::Generator { body, .. } => {
                        retain_constructor_results(&body.stmts, locals, identities, constructors)
                    }
                    bir::Rvalue::Match { arms, .. } => {
                        for arm in arms {
                            retain_constructor_results(&arm.guard_stmts, locals, identities, constructors);
                            retain_constructor_results(&arm.body_stmts, locals, identities, constructors);
                        }
                    }
                    _ => {}
                }
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                retain_constructor_results(&then_block.stmts, locals, identities, constructors);
                if let Some(block) = else_block {
                    retain_constructor_results(&block.stmts, locals, identities, constructors);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                retain_constructor_results(&body.stmts, locals, identities, constructors);
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    retain_constructor_results(&arm.body.stmts, locals, identities, constructors);
                }
            }
            _ => {}
        }
    }
}

/// An unprojected assignment keeps its value's already proved nominal ABI without retagging a different checked owner.
/// Only an exact canonical carrier in this frame authorizes the copy; bare source names supply no new authority.
fn retain_copied_local(
    destination: &bir::Place,
    source: &bir::Place,
    locals: &mut [bir::LocalDecl],
    identities: &dyn NominalLookup,
) {
    if !destination.projection.is_empty() || !source.projection.is_empty() {
        return;
    }
    let Some(IncanType::Named(key)) = source
        .local_id()
        .and_then(|id| locals.get(id.index()))
        .map(|local| &local.ty)
    else {
        return;
    };
    let Some(owner) = identities
        .binding(key)
        .filter(|owner| nominal_carrier_key(owner).as_ref() == Some(key))
    else {
        return;
    };
    let retained = IncanType::Named(key.clone());
    let Some(local) = destination.local_id().and_then(|id| locals.get_mut(id.index())) else {
        return;
    };
    if matches!(&local.ty, IncanType::Named(name)
        if (name == &owner.declaration_name || identities.binding(name) == Some(owner))
            && identities.binding(name).is_none_or(|checked| checked == owner))
    {
        local.ty = retained;
    }
}

/// Require the checker-selected source constructor and destination type to agree before retaining its identity.
fn retain_constructed_local(
    place: &bir::Place,
    target: &bir::ConstructorTarget,
    locals: &mut [bir::LocalDecl],
    identities: &mut bir::SharedIdentities,
) {
    if !place.projection.is_empty() || target.direct_declaration_id.is_none() {
        return;
    }
    let Some(identity) = &target.canonical else { return };
    let Some(key) = nominal_carrier_key(identity) else {
        return;
    };
    let Some(local) = place.local_id().and_then(|id| locals.get_mut(id.index())) else {
        return;
    };
    let IncanType::Named(name) = &mut local.ty else { return };
    if *name != identity.declaration_name && *name != target.name && identities.binding(name) != Some(identity) {
        return;
    }
    retain_binding(identities, &key, identity);
    *name = key;
}

/// Keep the original shared table when the carrier is already present. Only a changed checked fact owns a copy.
pub(super) fn retain_binding(bindings: &mut bir::SharedIdentities, name: &str, identity: &CanonicalSymbolId) {
    if bindings.get(name) != Some(identity) {
        std::sync::Arc::make_mut(bindings)
            .make_mut()
            .insert(name.to_owned(), identity.clone());
    }
}

/// Deferred computations carry the declaring frame's canonical type map and never read a caller's namespace.
fn retain_default(default: &mut bir::CallableParamDefault, identities: &dyn NominalLookup) {
    if let bir::CallableParamDefault::Source(computation) = default {
        retain_statements(&mut computation.stmts, identities);
        retain_operand(&mut computation.result, identities);
    }
}

/// Qualify nested type-bearing operations without changing execution order, ownership or target selection.
fn retain_statements(statements: &mut [bir::Statement], identities: &dyn NominalLookup) {
    for statement in statements {
        retain_statement_operands(&mut statement.kind, identities);
        match &mut statement.kind {
            bir::StatementKind::Assign { rvalue, .. } => retain_rvalue(rvalue, identities),
            bir::StatementKind::Call { callee, .. } => retain_callee(callee, identities),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                retain_statements(&mut then_block.stmts, identities);
                if let Some(block) = else_block {
                    retain_statements(&mut block.stmts, identities);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                retain_statements(&mut body.stmts, identities);
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    retain_statements(&mut arm.body.stmts, identities);
                }
            }
            bir::StatementKind::TryPropagate { error_routing, .. } => match error_routing {
                bir::TryErrorRouting::SameType { error_type } => qualify_type(error_type, None, identities),
                bir::TryErrorRouting::ConversionRequired {
                    source_error_type,
                    destination_error_type,
                } => {
                    qualify_type(source_error_type, None, identities);
                    qualify_type(destination_error_type, None, identities);
                }
                bir::TryErrorRouting::Unresolved => {}
            },
            _ => {}
        }
    }
}

/// Carry canonical nominal leaves through explicit function and method instantiations already selected by checking.
fn retain_callee(callee: &mut bir::Callee, identities: &dyn NominalLookup) {
    let (arguments, trait_arguments) = match callee {
        bir::Callee::Function(bir::CallableTarget::Named(target)) => {
            if let Some(receiver) = &mut target.receiver_type {
                qualify_type(receiver, None, identities);
            }
            (&mut target.type_args, target.trait_arguments.as_deref_mut())
        }
        bir::Callee::Method(target) => {
            if let Some(selection) = &mut target.native_trait_delegation {
                for ty in selection
                    .parameters
                    .iter_mut()
                    .chain(std::iter::once(&mut selection.return_type))
                    .chain(&mut selection.native_type_arguments)
                {
                    qualify_type(ty, None, identities);
                }
            }
            (&mut target.type_args, target.trait_arguments.as_deref_mut())
        }
        _ => return,
    };
    for argument in arguments.iter_mut().chain(trait_arguments.into_iter().flatten()) {
        qualify_type(argument, None, identities);
    }
}

/// Keep represented closure/default/match computations on the same checked carrier as their enclosing frame.
fn retain_rvalue(value: &mut bir::Rvalue, identities: &dyn NominalLookup) {
    retain_rvalue_operands(value, identities);
    match value {
        bir::Rvalue::ResultVariant(variant) => {
            qualify_type(&mut variant.ok_type, None, identities);
            qualify_type(&mut variant.error_type, None, identities);
        }
        bir::Rvalue::IsInstance(payload) => {
            qualify_type(&mut payload.value_ty, None, identities);
            qualify_type(&mut payload.target.ty, None, identities);
        }
        bir::Rvalue::Closure { params, body, .. } => {
            for parameter in params {
                qualify_type(&mut parameter.ty, None, identities);
                retain_default(&mut parameter.default, identities);
            }
            retain_statements(&mut body.stmts, identities);
        }
        bir::Rvalue::Generator { body, .. } => retain_statements(&mut body.stmts, identities),
        bir::Rvalue::Match { arms, .. } => {
            for arm in arms {
                retain_pattern(&mut arm.pattern, identities);
                retain_statements(&mut arm.guard_stmts, identities);
                retain_statements(&mut arm.body_stmts, identities);
            }
        }
        _ => {}
    }
}

/// Keep nominal global storage and union/Option payload projections on their already checked carrier.
fn retain_place(place: &mut bir::Place, identities: &dyn NominalLookup) {
    if let bir::PlaceRoot::Global(global) = &mut place.root {
        qualify_type(&mut global.ty, None, identities);
    }
    for projection in &mut place.projection {
        match projection {
            bir::PlaceElem::UnionMember { ty } => qualify_type(ty, None, identities),
            bir::PlaceElem::OptionPayload {
                option_type,
                payload_type,
            } => {
                qualify_type(option_type, None, identities);
                qualify_type(payload_type, None, identities);
            }
            bir::PlaceElem::Index(index) => retain_operand(index, identities),
            bir::PlaceElem::Slice { start, end, step } => {
                for operand in start.iter_mut().chain(end).chain(step) {
                    retain_operand(operand, identities);
                }
            }
            bir::PlaceElem::Field { .. } => {}
            bir::PlaceElem::Deref => {}
        }
    }
}

/// Preserve a read's ownership and source position while qualifying only its type-bearing storage projections.
fn retain_operand(operand: &mut bir::Operand, identities: &dyn NominalLookup) {
    match operand {
        bir::Operand::Place(read) => retain_place(&mut read.place, identities),
        bir::Operand::Constant(bir::Constant::FrozenAggregate(ty, _)) => qualify_type(ty, None, identities),
        bir::Operand::Constant(_) => {}
    }
}

/// Carry the same qualified storage through fixed, named and spread argument operands.
fn retain_elements(elements: &mut [bir::ArgumentElement], identities: &dyn NominalLookup) {
    for element in elements {
        match element {
            bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => {
                retain_operand(operand, identities)
            }
            bir::ArgumentElement::Spread(spread) => retain_operand(&mut spread.source, identities),
        }
    }
}

/// Qualify immediate storage reads and writes separately from nested statement computations.
fn retain_statement_operands(statement: &mut bir::StatementKind, identities: &dyn NominalLookup) {
    match statement {
        bir::StatementKind::Assign { place, .. } => retain_place(place, identities),
        bir::StatementKind::Call {
            destination,
            callee,
            args,
            ..
        } => {
            if let Some(place) = destination {
                retain_place(place, identities);
            }
            retain_elements(args, identities);
            if let bir::Callee::Function(bir::CallableTarget::Local(target)) = callee {
                retain_place(&mut target.operand.place, identities);
            }
        }
        bir::StatementKind::If { cond, .. } => retain_operand(cond, identities),
        bir::StatementKind::Break { value } | bir::StatementKind::Return { value } => {
            if let Some(value) = value {
                retain_operand(value, identities);
            }
        }
        bir::StatementKind::Yield { value } | bir::StatementKind::Expr { value } => retain_operand(value, identities),
        bir::StatementKind::Await { destination, awaited } => {
            if let Some(place) = destination {
                retain_place(place, identities);
            }
            retain_operand(awaited, identities);
        }
        bir::StatementKind::TryPropagate {
            destination, operand, ..
        } => {
            retain_place(destination, identities);
            retain_operand(operand, identities);
        }
        bir::StatementKind::IterNext {
            destination, iterator, ..
        } => {
            retain_place(destination, identities);
            retain_operand(iterator, identities);
        }
        bir::StatementKind::Race { destination, arms } => {
            if let Some(place) = destination {
                retain_place(place, identities);
            }
            for arm in arms {
                retain_operand(&mut arm.awaitable, identities);
                retain_operand(&mut arm.result, identities);
            }
        }
        bir::StatementKind::Assert { kind, message, .. } => {
            if let Some(message) = message {
                retain_operand(message, identities);
            }
            match kind {
                bir::AssertionKind::Condition { cond } => retain_operand(cond, identities),
                bir::AssertionKind::Raises { call, .. } => retain_operand(call, identities),
                bir::AssertionKind::Pattern { scrutinee, pattern } => {
                    retain_operand(scrutinee, identities);
                    retain_pattern(pattern, identities);
                }
            }
        }
        _ => {}
    }
}

/// Qualify rvalue storage reads without changing the order in which an expression evaluates them.
fn retain_rvalue_operands(value: &mut bir::Rvalue, identities: &dyn NominalLookup) {
    match value {
        bir::Rvalue::Use(operand) | bir::Rvalue::UnaryOp(_, operand) => retain_operand(operand, identities),
        bir::Rvalue::BinaryOp(_, left, right) => {
            retain_operand(left, identities);
            retain_operand(right, identities);
        }
        bir::Rvalue::IsInstance(payload) => retain_operand(&mut payload.value, identities),
        bir::Rvalue::Aggregate(_, elements) => retain_elements(elements, identities),
        bir::Rvalue::Dict(entries) => {
            for entry in entries {
                match entry {
                    bir::DictEntry::Pair(key, value) => {
                        retain_operand(key, identities);
                        retain_operand(value, identities);
                    }
                    bir::DictEntry::Spread(spread) => retain_operand(&mut spread.source, identities),
                }
            }
        }
        bir::Rvalue::ResultVariant(variant) => retain_operand(&mut variant.payload, identities),
        bir::Rvalue::Format(parts) => {
            for part in parts {
                if let bir::FormatPart::Expr { operand, .. } = part {
                    retain_operand(operand, identities);
                }
            }
        }
        bir::Rvalue::Closure {
            captured_operands,
            body,
            ..
        } => {
            for operand in captured_operands {
                retain_operand(operand, identities);
            }
            retain_operand(&mut body.result, identities);
        }
        bir::Rvalue::Generator {
            source,
            captured_operands,
            ..
        } => {
            retain_operand(source, identities);
            for operand in captured_operands {
                retain_operand(operand, identities);
            }
        }
        bir::Rvalue::Match { scrutinee, arms } => {
            retain_operand(scrutinee, identities);
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    retain_operand(guard, identities);
                }
                retain_operand(&mut arm.result, identities);
            }
        }
        _ => {}
    }
}

/// A union pattern's checked member carrier follows its original module; field bindings keep their existing locals.
fn retain_pattern(pattern: &mut bir::Pattern, identities: &dyn NominalLookup) {
    match pattern {
        bir::Pattern::UnionMember { ty, fields } => {
            qualify_type(ty, None, identities);
            for field in fields {
                retain_pattern(field, identities);
            }
        }
        bir::Pattern::Tuple(fields)
        | bir::Pattern::Or(fields)
        | bir::Pattern::Result { fields, .. }
        | bir::Pattern::Enum { fields, .. } => {
            for field in fields {
                retain_pattern(field, identities);
            }
        }
        bir::Pattern::Nominal { fields, .. } => {
            for (_, field) in fields {
                retain_pattern(field, identities);
            }
        }
        _ => {}
    }
}
/// One declaring frame's checked result and only the canonical bindings needed to interpret that result.
struct ReturnCarrier {
    ty: IncanType,
    identities: Identities,
}

type ReturnCarriers = BTreeMap<CanonicalSymbolId, ReturnCarrier>;

/// Bind call-result owners before opaque return refinement needs their nominal adoptions. This phase transfers only
/// declaration-owned identities; final carrier qualification still runs after return witnesses have settled.
pub(super) fn retain_return_owners(
    module: &mut bir::BodyIrModule,
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
) {
    let returns = return_carriers(module, context);
    for declaration in &mut module.nominal_declarations {
        if let Some(body) = &mut declaration.field_default_body {
            retain_body_return_owners(body, &returns);
        }
        for partial in &mut declaration.method_partial_defaults {
            retain_body_return_owners(&mut partial.frame, &returns);
        }
    }
    for body in &mut module.bodies {
        if super::body_is_selected(body, selected) {
            continue;
        }
        retain_body_return_owners(body, &returns);
    }
    for binding in &mut module.decorated_bindings {
        retain_body_return_owners(&mut binding.original_body, &returns);
    }
    for storage in &mut module.static_declarations {
        if let bir::StaticInitializer::Computed(body) = &mut storage.initial {
            retain_body_return_owners(body, &returns);
        }
    }
}

/// Apply the same declaration-owned result identity boundary to the body and its deferred parameter defaults.
fn retain_body_return_owners(body: &mut bir::Body, returns: &ReturnCarriers) {
    retain_selected_returns(
        &body.block.stmts,
        &mut body.locals,
        &mut body.named_type_identities,
        returns,
    );
    for parameter in &body.params {
        if let bir::CallableParamDefault::Source(default) = &parameter.default {
            retain_selected_returns(
                &default.stmts,
                &mut body.locals,
                &mut body.named_type_identities,
                returns,
            );
        }
    }
}

/// Snapshot only declaration-owned return facts before mutating this module's execution frames.
///
/// A callable's complete canonical map can contain thousands of unrelated bindings. Keeping its `Arc` here makes the
/// later per-body `Arc::make_mut` copy that whole map. The return type needs only its own nominal leaves, so the index
/// owns that bounded projection and leaves the frame's canonical map uniquely owned.
fn return_carriers(module: &bir::BodyIrModule, context: ContextModules<'_>) -> ReturnCarriers {
    context
        .iter()
        .flat_map(|module| module.callable_declaration_frames())
        .chain(module.callable_declaration_frames())
        .filter_map(|body| {
            body.canonical.as_ref().map(|identity| {
                (
                    identity.clone(),
                    ReturnCarrier {
                        ty: body.return_type.clone(),
                        identities: return_type_identities(&body.return_type, &body.named_type_identities),
                    },
                )
            })
        })
        .collect()
}

/// Project only the canonical bindings reachable from one declared return type.
fn return_type_identities(ty: &IncanType, source: &dyn NominalLookup) -> Identities {
    let mut selected = Identities::new();
    retain_return_type_identities(ty, source, &mut selected);
    selected
}

/// Retain exactly the spellings read by contextual type qualification, without inventing carrier bindings.
fn retain_return_type_identities(ty: &IncanType, source: &dyn NominalLookup, selected: &mut Identities) {
    let mut select = |name: &str| {
        if !selected.contains_key(name)
            && let Some(identity) = source.binding(name)
        {
            selected.insert(name.to_owned(), identity.clone());
        }
    };
    match ty {
        IncanType::Named(name) => select(name),
        IncanType::Generic { base, args } => {
            select(base);
            for argument in args {
                retain_return_type_identities(argument, source, selected);
            }
        }
        IncanType::Tuple(items) => {
            for item in items {
                retain_return_type_identities(item, source, selected);
            }
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => {
            retain_return_type_identities(inner, source, selected);
        }
        IncanType::NativeArray { element, .. } => retain_return_type_identities(element, source, selected),
        IncanType::Function { params, return_type } => {
            for parameter in params {
                retain_return_type_identities(&parameter.ty, source, selected);
            }
            retain_return_type_identities(return_type, source, selected);
        }
        _ => {}
    }
}

/// Report whether the return index leaves every local frame's canonical map with its original owners.
#[cfg(test)]
pub(super) fn return_index_keeps_identity_maps_borrowed(module: &bir::BodyIrModule) -> bool {
    let original = module
        .bodies
        .iter()
        .map(|body| std::sync::Arc::strong_count(&body.named_type_identities))
        .collect::<Vec<_>>();
    let returns = return_carriers(module, crate::body_ir::ContextModules::default());
    let borrowed = module
        .bodies
        .iter()
        .zip(original)
        .all(|(body, count)| std::sync::Arc::strong_count(&body.named_type_identities) == count);
    std::hint::black_box(&returns);
    borrowed
}

/// A call's selected canonical declaration supplies a nominal result's declaring context, not the caller's namespace.
fn retain_selected_returns(
    statements: &[bir::Statement],
    locals: &mut [bir::LocalDecl],
    identities: &mut bir::SharedIdentities,
    returns: &ReturnCarriers,
) {
    for statement in statements {
        match &statement.kind {
            bir::StatementKind::Call {
                destination: Some(place),
                callee,
                ..
            } if place.projection.is_empty() => {
                let selected = match callee {
                    bir::Callee::Function(bir::CallableTarget::Named(target)) => target.canonical.as_ref(),
                    bir::Callee::Method(target) => target.canonical.as_ref(),
                    _ => None,
                };
                let Some(carrier) = selected.and_then(|identity| returns.get(identity)) else {
                    continue;
                };
                let Some(local) = place.local_id().and_then(|id| locals.get_mut(id.index())) else {
                    continue;
                };
                retain_declared_return_type(&mut local.ty, &carrier.ty, &carrier.identities, identities);
            }
            bir::StatementKind::Assign { place, rvalue } => match rvalue {
                bir::Rvalue::Use(bir::Operand::Place(read)) => {
                    retain_local_value_carrier(place, &read.place, LocalValue::Whole, locals, identities);
                }
                bir::Rvalue::Closure { body, .. } => retain_selected_returns(&body.stmts, locals, identities, returns),
                bir::Rvalue::Generator { body, .. } => {
                    retain_selected_returns(&body.stmts, locals, identities, returns)
                }
                bir::Rvalue::Match { scrutinee, arms } => {
                    let matched = match scrutinee {
                        bir::Operand::Place(read) if read.place.projection.is_empty() => read
                            .place
                            .local_id()
                            .and_then(|id| locals.get(id.index()))
                            .map(|local| local.ty.clone()),
                        _ => None,
                    };
                    for arm in arms {
                        if let Some(matched) = &matched {
                            retain_pattern_binding_carriers(&arm.pattern, matched, locals, identities);
                        }
                        retain_selected_returns(&arm.guard_stmts, locals, identities, returns);
                        retain_selected_returns(&arm.body_stmts, locals, identities, returns);
                    }
                }
                _ => {}
            },
            bir::StatementKind::IterNext {
                destination,
                iterator: bir::Operand::Place(read),
                protocol: bir::IterProtocol::Builtin,
            } => {
                retain_local_value_carrier(destination, &read.place, LocalValue::ListElement, locals, identities);
            }
            bir::StatementKind::TryPropagate {
                destination,
                operand: bir::Operand::Place(read),
                ..
            } => {
                retain_local_value_carrier(destination, &read.place, LocalValue::ResultSuccess, locals, identities);
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                retain_selected_returns(&then_block.stmts, locals, identities, returns);
                if let Some(block) = else_block {
                    retain_selected_returns(&block.stmts, locals, identities, returns);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                retain_selected_returns(&body.stmts, locals, identities, returns)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    retain_selected_returns(&arm.body.stmts, locals, identities, returns);
                }
            }
            _ => {}
        }
    }
}

/// The part of an already qualified local whose owner a checked destination preserves.
enum LocalValue {
    /// An assignment reads the whole value.
    Whole,
    /// A builtin list poll reads its element.
    ListElement,
    /// Propagation continues with the checked Result's success payload.
    ResultSuccess,
}

/// Transfer the declared owner through a checked value projection in the existing statement walk.
fn retain_local_value_carrier(
    destination: &bir::Place,
    source: &bir::Place,
    value: LocalValue,
    locals: &mut [bir::LocalDecl],
    identities: &dyn NominalLookup,
) {
    if !destination.projection.is_empty() || !source.projection.is_empty() {
        return;
    }
    let (Some(source), Some(destination)) = (source.local_id(), destination.local_id()) else {
        return;
    };
    let Ok([source, destination]) = locals.get_disjoint_mut([source.index(), destination.index()]) else {
        return;
    };
    let mut retained = &source.ty;
    while let IncanType::Ref(inner) | IncanType::RefMut(inner) = retained {
        retained = inner;
    }
    let selected = match value {
        LocalValue::Whole => retained,
        LocalValue::ListElement => {
            let Some([item]) = retained.collection_arguments(CollectionTypeId::List) else {
                return;
            };
            item
        }
        LocalValue::ResultSuccess => {
            let Some((success, _)) = super::primitives::result_type_parts(retained) else {
                return;
            };
            success
        }
    };
    qualify_type(&mut destination.ty, Some(selected), identities);
}

/// Preserve the retained scrutinee's nominal identity in checked intrinsic and tuple payload bindings. Each pattern
/// already fixes its payload slot; this pass qualifies names without changing binding ownership or inventing layouts.
fn retain_pattern_binding_carriers(
    pattern: &bir::Pattern,
    matched: &IncanType,
    locals: &mut [bir::LocalDecl],
    identities: &dyn NominalLookup,
) {
    let mut matched = matched;
    while let IncanType::Ref(inner) | IncanType::RefMut(inner) = matched {
        matched = inner;
    }
    match pattern {
        bir::Pattern::Var(binding) => {
            if let Some(local) = locals.get_mut(binding.local.index()) {
                qualify_type(&mut local.ty, Some(matched), identities);
            }
        }
        bir::Pattern::Tuple(patterns) => {
            if let IncanType::Tuple(elements) = matched
                && patterns.len() == elements.len()
            {
                for (pattern, element) in patterns.iter().zip(elements) {
                    retain_pattern_binding_carriers(pattern, element, locals, identities);
                }
            }
        }
        bir::Pattern::Enum { canonical, fields, .. }
            if canonical.as_ref()
                == Some(&crate::symbols::canonical_builtin_constructor_identity(
                    ConstructorId::Some,
                )) =>
        {
            if let IncanType::Generic { base, args } = matched
                && collection_type(base) == Some(CollectionTypeId::Option)
                && let ([field], [element]) = (fields.as_slice(), args.as_slice())
            {
                retain_pattern_binding_carriers(field, element, locals, identities);
            }
        }
        bir::Pattern::Result { variant, fields } => {
            if let IncanType::Generic { base, args } = matched
                && collection_type(base) == Some(CollectionTypeId::Result)
                && let ([field], [ok, error]) = (fields.as_slice(), args.as_slice())
            {
                let element = match variant {
                    bir::ResultVariantKind::Ok => ok,
                    bir::ResultVariantKind::Err => error,
                };
                retain_pattern_binding_carriers(field, element, locals, identities);
            }
        }
        bir::Pattern::Or(alternatives) => {
            for alternative in alternatives {
                retain_pattern_binding_carriers(alternative, matched, locals, identities);
            }
        }
        _ => {}
    }
}

/// Qualify only concrete leaves that agree with the selected declaration's result; type parameters grant no carrier.
///
/// Nominal leaves carry the exact selected canonical identity: a name already bound to another owner is never
/// replaced, and an identity without a carrier key keeps its written name.
pub(super) fn retain_declared_return_type(
    ty: &mut IncanType,
    declared: &IncanType,
    source: &dyn NominalLookup,
    destination: &mut bir::SharedIdentities,
) {
    match (ty, declared) {
        (IncanType::Named(name), IncanType::Named(declared)) => {
            let Some(identity) = source.binding(declared) else {
                return;
            };
            if destination.get(name).is_some_and(|existing| existing != identity) {
                return;
            }
            let key = nominal_carrier_key(identity).unwrap_or_else(|| name.clone());
            if *name == *declared || *name == identity.declaration_name || destination.get(name) == Some(identity) {
                retain_binding(destination, &key, identity);
                *name = key;
            }
        }
        (
            IncanType::Generic { base, args },
            IncanType::Generic {
                base: declared_base,
                args: declared_args,
            },
        ) if args.len() == declared_args.len() => {
            let mut owner = IncanType::Named(base.clone());
            retain_declared_return_type(
                &mut owner,
                &IncanType::Named(declared_base.clone()),
                source,
                destination,
            );
            let IncanType::Named(retained) = owner else { return };
            if base != declared_base
                && *base == retained
                && !destination
                    .get(base)
                    .is_some_and(|identity| source.binding(declared_base) == Some(identity))
            {
                return;
            }
            *base = retained;
            for (argument, declared) in args.iter_mut().zip(declared_args) {
                retain_declared_return_type(argument, declared, source, destination);
            }
        }
        (IncanType::Tuple(args), IncanType::Tuple(declared_args)) if args.len() == declared_args.len() => {
            for (argument, declared) in args.iter_mut().zip(declared_args) {
                retain_declared_return_type(argument, declared, source, destination);
            }
        }
        _ => {}
    }
}
