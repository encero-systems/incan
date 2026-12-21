//! Declare direct source methods called through checked static storage.

use incan_mir_plan_native::{CalleeKind, EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee, Operand, OwnershipFact};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{ClosureBranch, StaticMethodFacts, StaticReceiverProjection};

use crate::classes::{frame_type, function_name};
use crate::closures::return_representation;
use crate::computed_statics::{declared_static_guard, is_computed_static};
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::owner_implementations::owner_implementation;
use crate::static_projection_forwarder::StaticProjectionForwarder;
use crate::static_sdk_forwarder::{SdkTables, StaticSdkCall, StaticSdkForwarder, static_sdk_delegation};

/// The selected guard and its callee: a source method, with a forwarder when the guard lends a field, or a standard
/// library method behind its own forwarder.
pub(crate) struct StaticMethodDeclaration {
    pub(crate) guard: CalleeKind,
    pub(crate) callee: StaticMethodCallee,
}

/// What the guard calls.
pub(crate) enum StaticMethodCallee {
    Source {
        position: usize,
        helper: Option<StaticProjectionForwarder>,
    },
    Sdk(StaticSdkForwarder),
}

/// Retain a resolved non-virtual method and the exact cell that supplies its checked receiver.
pub(crate) fn checked_static_method(
    callee: &Callee,
    arguments: &[ArgumentElement],
    start: usize,
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticMethodFacts> {
    let Callee::Method(target) = callee else {
        return None;
    };
    let identity = target.canonical.as_ref()?;
    if identity.kind != SemanticSourceTargetKind::Method
        || !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        || target.operation.is_some()
        || target.intrinsic_carrier.is_some()
        || target.loaf_trait.is_some()
        || target.native_trait_delegation.is_some()
        || target.trait_arguments.is_some()
        || !target.type_args.is_empty()
    {
        return None;
    }
    let Operand::Place(read) = arguments.first()?.as_one()? else {
        return None;
    };
    if !matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow) {
        return None;
    }
    let storage = read.place.global()?;
    if storage.identity.kind != SemanticSourceTargetKind::Static {
        return None;
    }
    let projection = if read.place.projection.is_empty() {
        None
    } else {
        if read.fact != OwnershipFact::Borrow {
            return None;
        }
        Some(StaticReceiverProjection {
            fields: crate::frame_collection_uses::checked_collection_fields(&read.place)?,
            statement,
            branches: branches.to_vec(),
        })
    };
    Some(StaticMethodFacts {
        target: identity.clone(),
        member: target.name.clone(),
        storage: storage.identity.clone(),
        storage_type: storage.ty.clone(),
        mutable: read.fact == OwnershipFact::MutBorrow,
        projection,
        start,
    })
}

/// Resolve the same checked receiver, source implementation and guard as the executable uses.
pub(crate) fn declare_static_method(
    frame: &FrameSelection<'_>,
    call: &StaticMethodFacts,
    intrinsics: &[EnumDeclaration],
    native_owner: &str,
    span: &SourceSpan,
) -> Result<Option<StaticMethodDeclaration>, String> {
    let slot = crate::decls::static_slot_for(&frame.program.statics, &call.storage, &call.storage_type)?;
    let storage = &frame.program.statics[slot];
    if !is_computed_static(storage) {
        return Ok(None);
    }
    let owner = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &call.storage_type,
        intrinsics,
        frame.file,
    )?;
    let PlanType::Model(owner_index, _) = owner else {
        return Ok(None);
    };
    if let Some(projection) = &call.projection {
        return crate::frame_static_projection::declare(
            frame,
            call,
            projection,
            storage,
            slot,
            owner,
            native_owner,
            intrinsics,
            span,
        );
    }
    if let Some(delegation) = static_sdk_delegation(frame.module, &owner, &call.target)? {
        let tables = SdkTables {
            program: frame.program,
            unions: frame.unions,
            intrinsics,
            file: frame.file,
        };
        let sdk = StaticSdkCall {
            frame: native_owner,
            storage,
            decorated: &frame.program.decorated_bindings,
            owner: &owner,
            member: &call.member,
        };
        let forwarder = StaticSdkForwarder::declare(tables, delegation, &sdk, span)?;
        let guard = declared_static_guard(storage, slot, forwarder.name().to_owned(), call.mutable)?;
        return Ok(Some(StaticMethodDeclaration {
            guard,
            callee: StaticMethodCallee::Sdk(forwarder),
        }));
    }
    let selected = owner_implementation(frame.module, Some(&call.target), Some(&call.member), None, &owner)?;
    if selected.adoption.is_some() {
        return Ok(None);
    }
    let mut matching = None;
    for &index in frame.program.body_indices.positions(&selected.identity) {
        let method = &frame.module.bodies[index];
        if matches_guard_receiver(frame, method, owner_index, call.mutable, intrinsics)? {
            if matching.replace((index, method)).is_some() {
                return Err("checked static guard selected several matching method frames".into());
            }
        }
    }
    let Some((index, method)) = matching else {
        return Ok(None);
    };
    let result = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &method.return_type,
        intrinsics,
        frame.file,
    )?;
    if !crate::types::static_method_result_type(&return_representation(method, result)?) {
        return Ok(None);
    }
    let name = function_name(frame.module, method);
    let guard = declared_static_guard(storage, slot, name, call.mutable)?;
    Ok(Some(StaticMethodDeclaration {
        guard,
        callee: StaticMethodCallee::Source {
            position: index,
            helper: None,
        },
    }))
}

/// Check the exact closed receiver before making a lazy method available to the static guard.
fn matches_guard_receiver(
    frame: &FrameSelection<'_>,
    method: &Body,
    owner: i64,
    mutable: bool,
    intrinsics: &[EnumDeclaration],
) -> Result<bool, String> {
    let Some(receiver) = method.locals.first() else {
        return Ok(false);
    };
    if method.params.is_empty() || !method.type_parameters.is_empty() || method.is_async {
        return Ok(false);
    }
    let ty = frame_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        receiver,
        intrinsics,
        frame.file,
    )?;
    Ok(matches!((ty, mutable),
        (PlanType::ModelRef(actual, _), false) | (PlanType::ModelMutRef(actual, _), true) if actual == owner
    ))
}
