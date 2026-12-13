//! Demand-filled stored members, selected through the ordinary generated-member and trait call routes.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib;
use incan_mir_plan_native::{CalleeKind, Constant, Place, PlanType, RvalueKind, SharedShape, SourceSpan, assign};
use incan_semantics_core::body_ir::{ArgumentElement, BodyIrModule, NamedCallableTarget, Place as SourcePlace};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use sha2::{Digest, Sha256};

use crate::callable_calls::lower_callable_result;
use crate::frame::{Builder, literal, temporary};
use crate::layout_types::native_source_type;
use crate::list_methods::call_destination;
use crate::owner_implementations::owner_implementation;
use crate::plan_indices::plan_index;
use crate::stored_shapes::{composite, stored_shape};
use crate::stored_types::stored_type;
use crate::traits::instantiate_type;
use crate::type_parameters::substitute;

/// Lower an associated stored shape only after identifying the generated member or primitive Walk slot.
/// A concrete trait implementation keeps its normal executable path.
pub(super) fn lower_stored_shape(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let member = magic_methods::as_str(MagicMethodId::Shape);
    let Some(identity) = target
        .canonical
        .as_ref()
        .filter(|identity| identity.kind == SemanticSourceTargetKind::Method && identity.declaration_name == member)
    else {
        return Ok(false);
    };
    let Some(receiver) = &target.receiver_type else {
        return Ok(false);
    };
    let receiver = closed_receiver(builder, receiver)?;
    if !selects_stored_shape(
        module,
        builder,
        &receiver,
        identity,
        member,
        target.trait_arguments.as_deref(),
    )? {
        return Ok(false);
    }
    if !arguments.is_empty() || !target.type_args.is_empty() {
        return Err("invalid generated stored shape arguments".into());
    }
    let output = shape_carrier(builder)?;
    let destination = call_destination(builder, destination, output.clone(), span)?;
    emit_shape(module, builder, &receiver, destination, output, span)?;
    Ok(true)
}

/// Structural containers select the standard Walk slot even when no value layout has been requested.
/// A nominal receiver still needs dispatch to distinguish generated metadata from an authored body.
fn selects_stored_shape(
    module: &BodyIrModule,
    builder: &Builder,
    receiver: &IncanType,
    identity: &CanonicalSymbolId,
    member: &str,
    slot_arguments: Option<&[IncanType]>,
) -> Result<bool, String> {
    if composite(receiver).is_some() {
        return Ok(primitive_reflection_identity(identity));
    }
    let owner = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        receiver,
        &builder.intrinsics,
        "",
    )?;
    selects_generated_member(module, &owner, identity, member, slot_arguments)
}

/// Find the exact primitive carrier, which checking retains even if the caller uses a facade or an alias.
pub(super) fn shape_carrier(builder: &Builder) -> Result<PlanType, String> {
    let Some((index, info)) = builder.nominals().iter().enumerate().find(|(_, info)| {
        let identity = &info.canonical;
        identity.kind == SemanticSourceTargetKind::Model
            && identity.declaration_name == stdlib::SHAPE_INFO
            && primitive_reflection_identity(identity)
    }) else {
        return Err("generated stored shape lacks its checked primitive carrier".into());
    };
    Ok(PlanType::Model(plan_index(index), info.name.clone()))
}

/// Call the demand-selected shape constant through its immutable accessor.
pub(super) fn emit_shape(
    module: &BodyIrModule,
    builder: &mut Builder,
    receiver: &IncanType,
    destination: incan_mir_plan_native::Place,
    output: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let PlanType::Model(index, _) = &output else {
        return Err("invalid generated stored shape carrier".into());
    };
    let data = selected_shape(module, builder, receiver)?;
    let key = hex::encode(Sha256::digest(format!("{receiver:?}").as_bytes()));
    let name = format!("{}{key}", stdlib::STORED_SHAPE_ACCESSOR_PREFIX);
    let callee = CalleeKind::ShapeMetadata(name, *index, data);
    lower_callable_result(builder, callee, Vec::new(), destination, output, span)
}

/// Close a checked associated receiver with its enclosing trait and callable arguments.
pub(super) fn closed_receiver(builder: &Builder, receiver: &IncanType) -> Result<IncanType, String> {
    let retained = match &builder.trait_environment {
        Some(frame) => instantiate_type(receiver, &frame.receiver_type, &frame.arguments),
        None => receiver.clone(),
    };
    substitute(&retained, &builder.type_parameters, &builder.type_arguments)
}

/// A source method has its own declaration coordinates. A trait slot may select an authored body on its adopter.
pub(super) fn selects_generated_member(
    module: &BodyIrModule,
    owner: &PlanType,
    identity: &CanonicalSymbolId,
    member: &str,
    slot_arguments: Option<&[IncanType]>,
) -> Result<bool, String> {
    let nominal = match owner {
        PlanType::Model(index, _) => module
            .nominal_declarations
            .get(crate::plan_indices::table_position(*index))
            .map(|declaration| &declaration.canonical),
        PlanType::Enum(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|index| module.enum_declarations.get(index))
            .map(|declaration| &declaration.canonical),
        _ => None,
    };
    if let Some(nominal) = nominal {
        if *identity == nominal.generated_member(member, SemanticSourceTargetKind::Method) {
            return Ok(true);
        }
        if primitive_reflection_identity(identity) {
            let selected = owner_implementation(module, Some(identity), Some(member), slot_arguments, owner)?;
            return Ok(selected.identity == *identity
                && matches!(
                    nominal.kind,
                    SemanticSourceTargetKind::Model
                        | SemanticSourceTargetKind::Enum
                        | SemanticSourceTargetKind::Newtype
                ));
        }
    }
    Ok(primitive_reflection_identity(identity) && nominal.is_none())
}

/// Only the primitive Loaf's checked declarations can select this structural protocol.
pub(super) fn primitive_reflection_identity(identity: &CanonicalSymbolId) -> bool {
    matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
        if library == stdlib::STDLIB_PRIMITIVES_LOAF && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE)
}

/// A checked union selects its native slot and persistent member spelling from the same declared member.
pub(super) struct StoredUnionMember<'a> {
    pub(super) declared: &'a IncanType,
    pub(super) native: PlanType,
    pub(super) slot: i64,
    pub(super) spelling: String,
}

/// Recover a union's exact native variant coordinates, even when a Loaf owns a different physical order.
pub(super) fn union_members<'a>(
    module: &BodyIrModule,
    builder: &Builder,
    ty: &'a IncanType,
    owner: i64,
) -> Result<Vec<StoredUnionMember<'a>>, String> {
    let IncanType::Generic { args, .. } = ty else {
        return Err("stored union lost its checked member types".into());
    };
    let mut members = Vec::with_capacity(args.len());
    for declared in args {
        let native = crate::stored_dispatch::native_type(builder, declared)?;
        let slot = crate::unions::union_slot(&builder.unions, owner, &native, &builder.intrinsics)?;
        let spelling = stored_type(module, builder.constructors(), declared)
            .map_err(|_| format!("stored union member {declared} has no closed stored spelling"))?;
        members.push(StoredUnionMember {
            declared,
            native,
            slot,
            spelling,
        });
    }
    Ok(members)
}

/// Materialize a checked spelling as immutable text for the codec at its selected source location.
pub(super) fn frozen_spelling(builder: &mut Builder, spelling: String, span: &SourceSpan) -> Place {
    let text = temporary(builder, PlanType::FrozenStr, span);
    builder.emit(assign(
        text.clone(),
        RvalueKind::FrozenText(literal(Constant::Text(spelling), span)),
        span,
    ));
    text
}

/// Keep one immutable shape per checked concrete type in this lowering request.
pub(super) fn selected_shape(module: &BodyIrModule, builder: &Builder, ty: &IncanType) -> Result<SharedShape, String> {
    let mut shapes = builder
        .program
        .stored_shapes
        .lock()
        .map_err(|_| "stored shape cache was interrupted")?;
    if let Some(shape) = shapes.get(ty) {
        return Ok(shape.clone());
    }
    let shape = SharedShape::from(stored_shape(module, builder.constructors(), ty)?);
    shapes.insert(ty.clone(), shape.clone());
    Ok(shape)
}
