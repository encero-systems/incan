//! Admission table for Body IR's canonical text operations.

use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::HelperOp;

use crate::frame::{Builder, external_call, temporary};
use crate::lists::is_list;
use crate::text_positions;

/// The ordinary borrowed ABI for one checker-selected text operation.
pub(crate) struct CheckedTextHelper {
    operation: HelperOp,
    path: &'static str,
    result: PlanType,
    parameters: usize,
}

const CHECKED_TEXT_HELPERS: &[CheckedTextHelper] = &[
    CheckedTextHelper {
        operation: HelperOp::StrConcat,
        path: "incan_native_runtime::concat_text",
        result: PlanType::String,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrEq,
        path: "incan_native_runtime::equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrNe,
        path: "incan_native_runtime::unequal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrLt,
        path: "incan_native_runtime::less_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrLe,
        path: "incan_native_runtime::less_equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrGt,
        path: "incan_native_runtime::greater_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrGe,
        path: "incan_native_runtime::greater_equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrLen,
        path: "incan_native_runtime::length_text",
        result: PlanType::Int,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: HelperOp::StrUpper,
        path: "incan_native_runtime::upper_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: HelperOp::StrLower,
        path: "incan_native_runtime::lower_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: HelperOp::StrStrip,
        path: "incan_native_runtime::strip_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: HelperOp::StrReplace,
        path: "incan_native_runtime::replace_text",
        result: PlanType::String,
        parameters: 3,
    },
    CheckedTextHelper {
        operation: HelperOp::StrNotContains,
        path: "incan_native_runtime::not_contains_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::StrContains,
        path: "incan_native_runtime::contains_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: HelperOp::TextCodecEncodingValid,
        path: "incan_native_runtime::text_codec_encoding_valid",
        result: PlanType::Bool,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: HelperOp::TextCodecErrorsValid,
        path: "incan_native_runtime::text_codec_errors_valid",
        result: PlanType::Bool,
        parameters: 1,
    },
];

impl CheckedTextHelper {
    /// Select the compiler-owned operation before its text operands are materialized.
    pub(crate) fn for_operation(operation: HelperOp) -> Option<&'static Self> {
        CHECKED_TEXT_HELPERS.iter().find(|helper| helper.operation == operation)
    }

    /// Restore the same signature from an admitted runtime effect's canonical path.
    pub(crate) fn for_path(path: &str) -> Option<&'static Self> {
        CHECKED_TEXT_HELPERS.iter().find(|helper| helper.path == path)
    }

    /// Lend the exact runtime facade path.
    pub(crate) fn path(&self) -> &'static str {
        self.path
    }

    /// Number of checked text operands borrowed by this operation.
    pub(crate) fn arity(&self) -> usize {
        self.parameters
    }

    /// Declare the borrowed text arguments before their lowering can request the helper.
    pub(crate) fn declare(&self, span: &SourceSpan) -> ExternalFunction {
        ExternalFunction {
            path: self.path.to_owned(),
            parameters: vec![PlanType::StringRef; self.parameters],
            return_type: self.result.clone(),
            type_arguments: Vec::new(),
            span: span.clone(),
        }
    }
}

/// Select text-only helpers whose parameters borrow strings and whose runtime semantics match legacy.
pub fn text_helper(helper: HelperOp) -> Option<(&'static str, PlanType)> {
    let selected = CheckedTextHelper::for_operation(helper)?;
    let name = selected.path.strip_prefix("incan_native_runtime::")?;
    Some((name, selected.result.clone()))
}

/// Retain the positional runtime signatures for text-only helpers.
pub fn text_helper_arity(name: &str) -> i64 {
    const UNARY: [&str; 8] = [
        "length_text",
        "upper_text",
        "lower_text",
        "strip_text",
        "clone_text",
        "split_whitespace_text",
        "text_codec_encoding_valid",
        "text_codec_errors_valid",
    ];
    if UNARY.contains(&name) {
        return 1;
    }
    if name == "replace_text" {
        return 3;
    }
    2
}

/// Select a checker-authenticated string operation and its runtime helper.
pub fn text_method(method: StringMethodId, receiver: &PlanType) -> Option<(&'static str, PlanType)> {
    if !matches!(receiver, PlanType::String | PlanType::StringRef | PlanType::FrozenStr) {
        return None;
    }
    match method {
        StringMethodId::ToString => Some(("clone_text", PlanType::String)),
        StringMethodId::StartsWith => Some(("starts_text", PlanType::Bool)),
        StringMethodId::EndsWith => Some(("ends_text", PlanType::Bool)),
        StringMethodId::SplitWhitespace => Some(("split_whitespace_text", PlanType::List(ListLeaf::Str, 1))),
        _ => None,
    }
}

/// Emit one canonical borrowed-text call and retain its owned result for transfer or discard.
pub fn emit_text_helper(
    builder: &mut Builder,
    name: &str,
    result: PlanType,
    parameters: Vec<PlanType>,
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Place {
    let text = temporary(builder, result.clone(), span);
    let owned = is_list(&result);
    external_call(
        builder,
        &format!("incan_native_runtime::{name}"),
        parameters,
        result,
        operands,
        text.clone(),
        span,
    );
    if owned {
        builder.owned.push(text.local);
    }
    text
}

/// Lower all signed slice bounds through the same text runtime, optionally lending its cached scalar positions.
pub fn emit_text_slice(
    builder: &mut Builder,
    text: Operand,
    bounds: Vec<Operand>,
    cached: Option<Operand>,
    span: &SourceSpan,
) -> Place {
    let mut parameters = vec![
        PlanType::StringRef,
        PlanType::Bool,
        PlanType::Int,
        PlanType::Bool,
        PlanType::Int,
        PlanType::Bool,
        PlanType::Int,
    ];
    let mut operands = vec![text];
    operands.extend(bounds);
    let name = match cached {
        Some(positions) => {
            parameters.push(text_positions::reference_type());
            operands.push(positions);
            "slice_text_cached"
        }
        None => "slice_text",
    };
    emit_text_helper(builder, name, PlanType::String, parameters, operands, span)
}
