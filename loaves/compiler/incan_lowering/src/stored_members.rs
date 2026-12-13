//! Demand-filled stored members, selected through the ordinary generated-member and trait call routes.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib;
use incan_mir_plan_native::{
    CalleeKind, Constant, EnumDeclaration, Place, PlanType, RvalueKind, SharedShape, SourceSpan, assign,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, CallableTarget, Callee, Constant as SourceConstant, NamedCallableTarget, Operand,
    Place as SourcePlace,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use sha2::{Digest, Sha256};

use crate::callable_calls::lower_callable_result;
use crate::frame::{Builder, literal, temporary};
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::list_methods::call_destination;
use crate::owner_implementations::owner_implementation;
use crate::plan_indices::{plan_index, table_position};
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
    declared_shape_carrier(builder.nominals())
}

/// Identify the exact primitive metadata declaration shared by checked planning and executable lowering.
fn declared_shape_carrier(nominals: &[incan_semantics_core::body_ir::NominalDeclaration]) -> Result<PlanType, String> {
    let Some((index, info)) = nominals.iter().enumerate().find(|(_, info)| {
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
    let callee = shape_accessor(module, &builder.program, receiver, *index)?;
    lower_callable_result(builder, callee, Vec::new(), destination, output, span)
}

/// Declare the same stored-shape accessor its exact authored call would demand after opening the executable.
pub(crate) fn declare_authored_shape_call(
    frame: &FrameSelection<'_>,
    intrinsics: &[EnumDeclaration],
    callee: &Callee,
    arguments: &[ArgumentElement],
) -> Result<Option<CalleeKind>, String> {
    let Some((target, receiver)) = checked_shape_receiver(callee, arguments) else {
        return Ok(None);
    };
    declare_shape_call(frame, intrinsics, target, receiver)
}

/// Lend the same checked owner from an associated named call or an explicit type-token receiver.
pub(crate) fn checked_shape_receiver<'a>(
    callee: &'a Callee,
    arguments: &'a [ArgumentElement],
) -> Option<(&'a CanonicalSymbolId, &'a IncanType)> {
    let (target, receiver) = match callee {
        Callee::Method(method) => {
            let Operand::Constant(SourceConstant::TypeToken(receiver)) = arguments.first()?.as_one()? else {
                return None;
            };
            (method.canonical.as_ref()?, receiver)
        }
        Callee::Function(CallableTarget::Named(call)) if arguments.is_empty() && call.type_args.is_empty() => {
            (call.canonical.as_ref()?, call.receiver_type.as_ref()?)
        }
        _ => return None,
    };
    (target.kind == SemanticSourceTargetKind::Method
        && target.declaration_name == magic_methods::as_str(MagicMethodId::Shape))
    .then_some((target, receiver))
}

/// Declare the same stored-shape accessor from its compact checked receiver and target.
pub(crate) fn declare_shape_call(
    frame: &FrameSelection<'_>,
    intrinsics: &[EnumDeclaration],
    target: &CanonicalSymbolId,
    receiver: &IncanType,
) -> Result<Option<CalleeKind>, String> {
    let member = magic_methods::as_str(MagicMethodId::Shape);
    if target.kind != SemanticSourceTargetKind::Method || target.declaration_name != member {
        return Ok(None);
    }
    let receiver = crate::frame_call_types::close_arguments(frame, std::slice::from_ref(receiver))?
        .into_iter()
        .next()
        .ok_or("stored shape lost its checked owner")?;
    let owner = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &receiver,
        intrinsics,
        "",
    )?;
    if !selects_generated_member(frame.module, &owner, target, member, None)? {
        return Ok(None);
    }
    declare_shape_accessor(frame, &receiver).map(Some)
}

/// Name the immutable metadata read synthesized by either a checked shape call or a stored walk.
pub(super) fn declare_shape_accessor(frame: &FrameSelection<'_>, receiver: &IncanType) -> Result<CalleeKind, String> {
    let PlanType::Model(index, _) = declared_shape_carrier(&frame.program.nominals)? else {
        return Err("invalid generated stored shape carrier".into());
    };
    shape_accessor(frame.module, frame.program, receiver, index)
}

/// Use the same immutable ShapeInfo table and symbol for the native declaration and its call sites.
fn shape_accessor(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    receiver: &IncanType,
    index: i64,
) -> Result<CalleeKind, String> {
    let data = selected_program_shape(module, program, receiver)?;
    let key = hex::encode(Sha256::digest(format!("{receiver:?}").as_bytes()));
    let name = format!("{}{key}", stdlib::STORED_SHAPE_ACCESSOR_PREFIX);
    Ok(CalleeKind::ShapeMetadata(name, index, data))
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

/// Identify an authored call to the primitive Walk slot before selecting its concrete receiver.
pub(super) fn is_stored_walk(identity: &CanonicalSymbolId) -> bool {
    identity.kind == SemanticSourceTargetKind::Method
        && identity.declaration_name == magic_methods::as_str(MagicMethodId::Walk)
        && primitive_reflection_identity(identity)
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
    program: &crate::program_context::ProgramContext,
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
    ty: &'a IncanType,
    owner: i64,
) -> Result<Vec<StoredUnionMember<'a>>, String> {
    let IncanType::Generic { args, .. } = ty else {
        return Err("stored union lost its checked member types".into());
    };
    let mut members = Vec::with_capacity(args.len());
    for declared in args {
        let native = native_source_type(
            &program.constructors,
            &program.nominals,
            &program.enums,
            unions,
            declared,
            intrinsics,
            "",
        )?;
        let slot = crate::unions::union_slot(unions, owner, &native, intrinsics)?;
        let spelling = stored_type(module, &program.constructors, declared)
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

/// Select the checked declared type of a model or enum receiver, independently of its storage loan.
pub(super) fn nominal_stored_type(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    owner: &PlanType,
) -> Result<Option<IncanType>, String> {
    let Some(owner) = crate::method_calls::nominal_owner(module, owner) else {
        return Ok(None);
    };
    let identity = crate::method_calls::owner_identity(module, &owner)?;
    let base = incan_semantics_core::body_ir::nominal_carrier_key(&identity)
        .ok_or("stored value has no checked nominal key")?;
    let arguments = match owner {
        PlanType::Model(index, _) => &program.nominals[table_position(index)].native_type_arguments,
        PlanType::Enum(index, _) => &program.enums[table_position(index)].native_type_arguments,
        _ => return Err("invalid stored nominal carrier".into()),
    };
    Ok(Some(if arguments.is_empty() {
        IncanType::Named(base)
    } else {
        incan_semantics_core::generic(base, arguments.to_vec())
    }))
}

/// Lend the checked field slot and type used to project an immutable metadata table.
pub(super) fn metadata_slot<'a>(
    nominals: &'a [incan_semantics_core::body_ir::NominalDeclaration],
    native: &PlanType,
    name: &str,
) -> Result<(usize, &'a IncanType), String> {
    let (PlanType::Model(owner, _) | PlanType::ModelRef(owner, _)) = native else {
        return Err("stored metadata projection needs a model layout".into());
    };
    let declaration = nominals
        .get(table_position(*owner))
        .ok_or("stored metadata has no checked model")?;
    let slot = declaration
        .fields
        .iter()
        .position(|field| field == name)
        .ok_or_else(|| format!("stored metadata lacks the {name} field"))?;
    Ok((slot, &declaration.field_types[slot]))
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
    selected_program_shape(module, &builder.program, ty)
}

/// Read or compute one shape from the context shared by the declared recipe and its executable.
pub(super) fn selected_program_shape(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    ty: &IncanType,
) -> Result<SharedShape, String> {
    let mut shapes = program
        .stored_shapes
        .lock()
        .map_err(|_| "stored shape cache was interrupted")?;
    if let Some(shape) = shapes.get(ty) {
        return Ok(shape.clone());
    }
    let shape = SharedShape::from(stored_shape(module, &program.constructors, ty)?);
    shapes.insert(ty.clone(), shape.clone());
    Ok(shape)
}
