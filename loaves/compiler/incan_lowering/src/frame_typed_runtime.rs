//! Close runtime facade signatures whose checked operations select a retained local carrier.

use incan_mir_plan_native::{Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    ArgumentElement, Callee, CheckedBridgeOperation, Constant, HelperOp, Operand, Place,
};

use crate::arithmetic_abi::ArithmeticCall;
use crate::frame_collection_uses::selected_field_type;
use crate::function_frames::FrameSelection;
use crate::newtype_hooks::NewtypeExtract;
use crate::newtype_sums::{ADD_NEWTYPE_SUM, int_sum_declaration};
use crate::nominal_frames::whole_slot;
use crate::options::retained_carrier_layout;
use crate::text_primitives::{NUL_TERMINATED_UTF8, nul_terminated_declaration};

/// One runtime call whose exact parameters depend on a checked input or result slot.
#[derive(Clone, Copy)]
pub(crate) enum TypedRuntimeCall {
    Extract(NewtypeExtract),
    AddNewtypeSum,
    MakeCString,
}

impl TypedRuntimeCall {
    /// Resolve the retained runtime identity independently of statement values.
    fn for_path(path: &str) -> Option<Self> {
        match path {
            ADD_NEWTYPE_SUM => Some(Self::AddNewtypeSum),
            NUL_TERMINATED_UTF8 => Some(Self::MakeCString),
            path => NewtypeExtract::for_path(path).map(Self::Extract),
        }
    }

    /// Native runtime identity shared by declaration projection and emission.
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Extract(kind) => kind.path(),
            Self::AddNewtypeSum => ADD_NEWTYPE_SUM,
            Self::MakeCString => NUL_TERMINATED_UTF8,
        }
    }

    /// Select the checked storage authority and count the static labels evaluated before the call.
    pub(crate) fn checked(
        callee: &Callee,
        arguments: &[ArgumentElement],
        destination: Option<&Place>,
    ) -> Option<(Self, usize, usize)> {
        if let Callee::Helper(helper) = callee {
            if *helper == HelperOp::NewtypeSumAdd && arguments.len() == 2 {
                return Some((Self::AddNewtypeSum, whole_slot(destination?)?, 0));
            }
            let kind = NewtypeExtract::for_helper(*helper)?;
            if arguments.len() != kind.arity() || destination.is_none() {
                return None;
            }
            let Operand::Place(read) = arguments.first()?.as_one()? else {
                return None;
            };
            let literals = arguments[1..]
                .iter()
                .filter(|value| matches!(value.as_one(), Some(Operand::Constant(Constant::Str(_)))))
                .count();
            return Some((Self::Extract(kind), whole_slot(&read.place)?, literals));
        }
        if matches!(callee, Callee::CheckedBridge(call) if call.operation == CheckedBridgeOperation::MakeCString)
            && arguments.len() == 1
        {
            let literal = matches!(
                arguments[0].as_one(),
                Some(Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_)))
            );
            return Some((Self::MakeCString, whole_slot(destination?)?, usize::from(literal)));
        }
        None
    }
}

/// Whether lowering keeps this statement's stored value finite: every store to a whole `f32` local and every return
/// from an `f32` frame passes through `validate_exact_float`.
pub(crate) fn stores_exact_float(
    body: &incan_semantics_core::body_ir::Body,
    statement: &incan_semantics_core::body_ir::Statement,
) -> bool {
    use incan_semantics_core::body_ir::StatementKind;

    let exact = |ty: &IncanType| {
        matches!(ty, IncanType::Primitive(primitive)
            if crate::types::primitive_type(primitive).is_ok_and(|carrier| carrier == PlanType::F32))
    };
    match &statement.kind {
        StatementKind::Assign { place, .. } => whole_slot(place)
            .and_then(|slot| body.locals.get(slot))
            .is_some_and(|local| exact(&local.ty)),
        StatementKind::Return { value: Some(_) } => exact(&body.return_type),
        _ => false,
    }
}

/// Retain the checked scalar destination and linkage for an arithmetic operation with a native helper.
pub(crate) fn checked_arithmetic(
    body: &incan_semantics_core::body_ir::Body,
    statement: &incan_semantics_core::body_ir::Statement,
) -> Option<(&'static str, usize, bool)> {
    use incan_semantics_core::body_ir::{Rvalue, StatementKind};

    let StatementKind::Assign {
        place,
        rvalue: Rvalue::BinaryOp(operator, ..),
    } = &statement.kind
    else {
        return None;
    };
    let local = whole_slot(place)?;
    let IncanType::Primitive(carrier) = &body.locals.get(local)?.ty else {
        return None;
    };
    let carrier = crate::types::primitive_type(carrier).ok()?;
    let path = ArithmeticCall::for_operator(*operator)?.path(&carrier)?;
    Some((path, local, carrier == PlanType::F32))
}

/// Establish an instantiated runtime ABI from its selected checked storage and the unit's retained carrier layout.
pub(crate) fn declare(
    frame: &FrameSelection<'_>,
    path: &str,
    local: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let storage = selected_field_type(frame, local, &[], intrinsics)?;
    if path == crate::text_positions::CHECKPOINT_STORAGE_PATH {
        return Ok(crate::text_positions::checkpoint_owner(&storage)
            .then(|| crate::text_positions::checkpoint_declaration(span)));
    }
    if let Some(read) = crate::frame_text_reads::TextRead::cached_for_path(path) {
        return Ok(crate::text_positions::checkpoint_owner(&storage).then(|| read.declare(true, span)));
    }
    if let Some(operation) = ArithmeticCall::for_path(path) {
        let declaration = operation
            .declare(storage, span)
            .ok_or("checked arithmetic has no native carrier")?;
        if declaration.path != path {
            return Err("checked arithmetic selected a different native linkage identity".into());
        }
        return Ok(Some(declaration));
    }
    let kind = TypedRuntimeCall::for_path(path).ok_or("unknown typed checked runtime effect")?;
    match kind {
        TypedRuntimeCall::AddNewtypeSum => Ok((storage == PlanType::Int).then(|| int_sum_declaration(span))),
        TypedRuntimeCall::MakeCString => Ok(Some(nul_terminated_declaration(storage, span))),
        TypedRuntimeCall::Extract(extract) => {
            let (_, result) = retained_carrier_layout(frame.program.enums.len(), intrinsics, &storage)
                .filter(|(_, declaration)| declaration.carrier == Carrier::Result)
                .ok_or("checked runtime extraction has no retained Result carrier")?;
            extract.declare(storage, result, span).map(Some)
        }
    }
}
