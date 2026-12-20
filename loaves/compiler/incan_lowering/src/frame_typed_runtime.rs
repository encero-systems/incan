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

/// Native identities of the typed C span effects, as `c_bridges` declares them.
const SPAN_LENGTH: &str = "incan_native_runtime::length_list";
const SPAN_VIEW: &str = "core::convert::AsRef::as_ref";
const SPAN_MUT_VIEW: &str = "core::convert::AsMut::as_mut";
const SPAN_PREFIX: &str = "incan_native_runtime::slice_list_view";

/// One runtime call whose exact parameters depend on a checked input or result slot.
#[derive(Clone, Copy)]
pub(crate) enum TypedRuntimeCall {
    Extract(NewtypeExtract),
    AddNewtypeSum,
    MakeCString,
    /// The element count of a checked C span's owned vector.
    SpanLength,
    /// The shared or exclusive element view a checked C pointer addresses.
    SpanView {
        mutable: bool,
    },
    /// The owned copy of a finished span's written prefix.
    SpanPrefix,
}

impl TypedRuntimeCall {
    /// Resolve the retained runtime identity independently of statement values.
    fn for_path(path: &str) -> Option<Self> {
        match path {
            ADD_NEWTYPE_SUM => Some(Self::AddNewtypeSum),
            NUL_TERMINATED_UTF8 => Some(Self::MakeCString),
            SPAN_LENGTH => Some(Self::SpanLength),
            SPAN_VIEW => Some(Self::SpanView { mutable: false }),
            SPAN_MUT_VIEW => Some(Self::SpanView { mutable: true }),
            SPAN_PREFIX => Some(Self::SpanPrefix),
            path => NewtypeExtract::for_path(path).map(Self::Extract),
        }
    }

    /// Native runtime identity shared by declaration projection and emission.
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Extract(kind) => kind.path(),
            Self::AddNewtypeSum => ADD_NEWTYPE_SUM,
            Self::MakeCString => NUL_TERMINATED_UTF8,
            Self::SpanLength => SPAN_LENGTH,
            Self::SpanView { mutable: false } => SPAN_VIEW,
            Self::SpanView { mutable: true } => SPAN_MUT_VIEW,
            Self::SpanPrefix => SPAN_PREFIX,
        }
    }

    /// The typed runtime effects of one checked C bridge operation on its span or C string operand, in the order
    /// lowering emits them (`c_bridges`): a count reads the vector's length, a pointer lends its element view, and
    /// finishing reads the length and copies the written prefix through a shared view.
    pub(crate) fn checked_bridge(callee: &Callee, arguments: &[ArgumentElement]) -> Vec<(Self, usize)> {
        let Callee::CheckedBridge(call) = callee else {
            return Vec::new();
        };
        let kinds: &[Self] = match call.operation {
            CheckedBridgeOperation::SpanCount => &[Self::SpanLength],
            CheckedBridgeOperation::SpanConstPointer | CheckedBridgeOperation::CStringPointer => {
                &[Self::SpanView { mutable: false }]
            }
            CheckedBridgeOperation::SpanMutPointer => &[Self::SpanView { mutable: true }],
            CheckedBridgeOperation::FinishSpan => {
                &[Self::SpanLength, Self::SpanView { mutable: false }, Self::SpanPrefix]
            }
            _ => return Vec::new(),
        };
        let Some(Operand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
            return Vec::new();
        };
        let Some(local) = whole_slot(&read.place) else {
            return Vec::new();
        };
        kinds.iter().map(|kind| (*kind, local)).collect()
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
    if path == crate::json_builtins::JSON_TEXT {
        let (nominals, enums) = (&frame.program.nominals, &frame.program.enums);
        return Ok(crate::json_builtins::stored_json_declaration(
            storage, nominals, enums, span,
        ));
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
        TypedRuntimeCall::SpanLength => crate::c_bridges::span_length_declaration(&storage, span).map(Some),
        // A C string whose storage is not a byte vector lends no vector view.
        TypedRuntimeCall::SpanView { mutable } => crate::lists::list_shape(&storage)
            .map(|_| crate::c_bridges::span_view_declaration(&storage, mutable, span))
            .transpose(),
        TypedRuntimeCall::SpanPrefix => crate::c_bridges::span_prefix_declaration(&storage, span).map(Some),
        TypedRuntimeCall::Extract(extract) => {
            let (_, result) = retained_carrier_layout(frame.program.enums.len(), intrinsics, &storage)
                .filter(|(_, declaration)| declaration.carrier == Carrier::Result)
                .ok_or("checked runtime extraction has no retained Result carrier")?;
            extract.declare(storage, result, span).map(Some)
        }
    }
}
