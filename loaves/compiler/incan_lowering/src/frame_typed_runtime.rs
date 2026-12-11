//! Close runtime facade signatures whose checked operations select a retained local carrier.

use incan_mir_plan_native::{Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentElement, Callee, CheckedBridgeOperation, Constant, HelperOp, Operand, Place,
};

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

/// Establish an instantiated runtime ABI from its selected checked storage and the unit's retained carrier layout.
pub(crate) fn declare(
    frame: &FrameSelection<'_>,
    path: &str,
    local: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let kind = TypedRuntimeCall::for_path(path).ok_or("unknown typed checked runtime effect")?;
    let storage = selected_field_type(frame, local, &[], intrinsics)?;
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
