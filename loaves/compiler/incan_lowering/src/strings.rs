//! Admission table for Body IR's canonical text operations.

use incan_lang::lang::builtins::BuiltinFnId;
use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentElement, BinOp, BuiltinMethodId, CallableTarget, Callee, Constant as SourceConstant, HelperOp,
    Operand as SourceOperand,
};

use crate::frame::{Builder, external_call, temporary};
use crate::lists::is_list;

/// The checked operation that selects a borrowed text ABI.
#[derive(PartialEq)]
enum CheckedTextOperation {
    /// An intrinsic text operation selected by the checker.
    Helper(HelperOp),
    /// A prefix or suffix predicate on checked text.
    Predicate(StringMethodId),
    /// String splitting, with a second borrowed parameter only for an explicit separator.
    Split { separator: bool },
}

/// The ordinary borrowed ABI for one checker-selected text operation.
pub(crate) struct CheckedTextHelper {
    operation: CheckedTextOperation,
    path: &'static str,
    result: PlanType,
    parameters: usize,
}

const CHECKED_TEXT_HELPERS: &[CheckedTextHelper] = &[
    CheckedTextHelper {
        operation: CheckedTextOperation::Predicate(StringMethodId::SplitWhitespace),
        path: "incan_native_runtime::split_whitespace_text",
        result: PlanType::List(ListLeaf::Str, 1),
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Predicate(StringMethodId::ToString),
        path: "incan_native_runtime::clone_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrConcat),
        path: "incan_native_runtime::concat_text",
        result: PlanType::String,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrEq),
        path: "incan_native_runtime::equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrNe),
        path: "incan_native_runtime::unequal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrLt),
        path: "incan_native_runtime::less_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrLe),
        path: "incan_native_runtime::less_equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrGt),
        path: "incan_native_runtime::greater_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrGe),
        path: "incan_native_runtime::greater_equal_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrLen),
        path: "incan_native_runtime::length_text",
        result: PlanType::Int,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrUpper),
        path: "incan_native_runtime::upper_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrLower),
        path: "incan_native_runtime::lower_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrStrip),
        path: "incan_native_runtime::strip_text",
        result: PlanType::String,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrReplace),
        path: "incan_native_runtime::replace_text",
        result: PlanType::String,
        parameters: 3,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrNotContains),
        path: "incan_native_runtime::not_contains_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::StrContains),
        path: "incan_native_runtime::contains_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::TextCodecEncodingValid),
        path: "incan_native_runtime::text_codec_encoding_valid",
        result: PlanType::Bool,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Helper(HelperOp::TextCodecErrorsValid),
        path: "incan_native_runtime::text_codec_errors_valid",
        result: PlanType::Bool,
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Predicate(StringMethodId::StartsWith),
        path: "incan_native_runtime::starts_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Predicate(StringMethodId::EndsWith),
        path: "incan_native_runtime::ends_text",
        result: PlanType::Bool,
        parameters: 2,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Split { separator: false },
        path: "incan_native_runtime::split_default_text",
        result: PlanType::List(ListLeaf::Str, 1),
        parameters: 1,
    },
    CheckedTextHelper {
        operation: CheckedTextOperation::Split { separator: true },
        path: "incan_native_runtime::split_text",
        result: PlanType::List(ListLeaf::Str, 1),
        parameters: 2,
    },
];

impl CheckedTextHelper {
    /// Select the compiler-owned operation before its text operands are materialized.
    pub(crate) fn for_operation(operation: HelperOp) -> Option<&'static Self> {
        Self::select(CheckedTextOperation::Helper(operation))
    }

    /// Close a checked comparison onto the same borrowed text ABI as the concrete string helpers.
    pub(crate) fn for_comparison(operator: BinOp) -> Option<&'static Self> {
        let operation = match operator {
            BinOp::Eq => HelperOp::StrEq,
            BinOp::Ne => HelperOp::StrNe,
            BinOp::Lt => HelperOp::StrLt,
            BinOp::Le => HelperOp::StrLe,
            BinOp::Gt => HelperOp::StrGt,
            BinOp::Ge => HelperOp::StrGe,
            _ => return None,
        };
        Self::for_operation(operation)
    }

    /// Resolve text methods and intrinsic operations only from the checked callee.
    pub(crate) fn for_call(callee: &Callee, arguments: &[ArgumentElement]) -> Option<&'static Self> {
        let selected = match callee {
            Callee::Helper(HelperOp::StrSplit) => return Self::for_split(arguments),
            Callee::Helper(operation) => Self::for_operation(*operation),
            Callee::Function(CallableTarget::Named(target))
                if target.builtin == Some(BuiltinFnId::Len)
                    && matches!(
                        arguments.first().and_then(ArgumentElement::as_one),
                        Some(SourceOperand::Constant(
                            SourceConstant::Str(_) | SourceConstant::FrozenStr(_)
                        ))
                    ) =>
            {
                Self::for_operation(HelperOp::StrLen)
            }
            Callee::Method(target) => match target.builtin_operation()? {
                BuiltinMethodId::Str(method) | BuiltinMethodId::FrozenStr(method) => {
                    Self::select(CheckedTextOperation::Predicate(method))
                }
                _ => None,
            },
            _ => None,
        }?;
        (arguments.len() == selected.arity() && arguments.iter().all(|argument| argument.as_one().is_some()))
            .then_some(selected)
    }

    /// Resolve the separator from its checked operand and retain the same borrowed signature for both stages.
    pub(crate) fn for_split(arguments: &[ArgumentElement]) -> Option<&'static Self> {
        let separator = match arguments {
            [receiver] if receiver.as_one().is_some() => false,
            [receiver, separator] if receiver.as_one().is_some() => {
                !matches!(separator.as_one()?, SourceOperand::Constant(SourceConstant::None))
            }
            _ => return None,
        };
        Self::select(CheckedTextOperation::Split { separator })
    }

    /// Borrow the declaration of this checked operation from the shared text ABI table.
    fn select(operation: CheckedTextOperation) -> Option<&'static Self> {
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

    /// Lend the owned or scalar result of the selected runtime call.
    pub(crate) fn result(&self) -> &PlanType {
        &self.result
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
    let selected = CheckedTextHelper::select(CheckedTextOperation::Predicate(method))?;
    let name = selected.path.strip_prefix("incan_native_runtime::")?;
    Some((name, selected.result.clone()))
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
    let declaration = crate::frame_text_reads::TextRead::Slice.declare(cached.is_some(), span);
    let mut operands = vec![text];
    operands.extend(bounds);
    operands.extend(cached);
    crate::frame_text_reads::emit_text_read(builder, declaration, operands, span)
}
