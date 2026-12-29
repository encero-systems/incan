//! Const-evaluation / const-validation for RFC 008.
//!
//! This module does not compute runtime values; it validates that an initializer is const-evaluable, determines its
//! type, classifies it (Rust-native vs frozen), and detects const dependency cycles.
//!
//! Numeric semantics follow Python-like rules (via `crate::numeric`):
//! - `/` always yields `Float` (even `int / int`)
//! - `%` supports floats with Python remainder semantics
//! - `**` yields `Int` only for non-negative int literal exponents; otherwise `Float`

use crate::ast::{
    BinaryOp, CallArg, ConstDecl, DictEntry, Expr, ListEntry, Literal, SliceExpr, Span, Spanned, Type, UnaryOp,
};
use crate::diagnostics::{CompileError, errors};
use crate::numeric_adapters::{numeric_op_from_ast, numeric_ty_from_resolved, pow_exponent_kind_from_ast};
use crate::partial_projection::{PartialPresetRef, merge_named_partial_args};
use crate::symbols::{ResolvedType, SymbolKind, TypeInfo};
use incan_lang::lang::types::numerics::NumericTypeId;
use incan_lang::numeric_values::{IntegerBounds, integer_bounds};
use incan_lang::strings::{self, StringAccessError};
use incan_lang::{NumericTy, result_numeric_type};
use std::{collections::BTreeMap, sync::Arc};

use super::{PartialProjectionTargetKind, TypeChecker, numeric_type_id_for_compat};
use crate::typechecker::helpers::{
    freeze_const_type, frozen_bytes_ty, frozen_str_ty, is_bytes_like, is_frozen_str, is_intlike_for_index,
    is_mutable_collection_const_annotation, is_str_like,
};

mod baked_operators;
mod const_calls;
mod const_expressions;
mod const_operators;

/// Const category used by RFC 008.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstKind {
    /// Can be emitted as a Rust `const` directly.
    RustNative,
    /// Needs frozen stdlib wrappers (deep immutability / baked static data).
    Frozen,
}

/// The limited values known during const validation; absence leaves evaluation to native compilation.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    /// A known signed integer.
    Int(i64),
    /// A known binary floating-point value.
    Float(f64),
    /// A known Boolean value.
    Bool(bool),
    /// Known immutable UTF-8 text.
    FrozenStr(String),
    /// Known immutable bytes.
    FrozenBytes(Vec<u8>),
}

impl ConstValue {
    /// Share a checked numeric value through the provider's existing structural constant table.
    pub(crate) fn registry_numeric_value(&self) -> Option<incan_semantics_core::SemanticRegistryValue> {
        use incan_semantics_core::SemanticRegistryValue;
        match self {
            Self::Int(value) => Some(SemanticRegistryValue::Int(*value)),
            Self::Float(value) => Some(SemanticRegistryValue::Float(value.to_string())),
            _ => None,
        }
    }
}

/// A constant initializer's type, publication category and optional known value.
#[derive(Debug, Clone, PartialEq)]
pub struct ConstEvalResult {
    /// The initializer's resolved type, including frozen collection carriers.
    pub ty: ResolvedType,
    /// Whether native const evaluation suffices or a frozen carrier is required.
    pub kind: ConstKind,
    /// A value retained only when the limited evaluator knows it.
    pub value: Option<ConstValue>,
    /// Checked structured data retained separately from scalar evaluation and attribute metadata.
    pub(crate) baked: Option<Arc<BakedConst>>,
}

/// A checked initializer fragment, before its enclosing type selects a native storage carrier.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BakedConst {
    /// The scalar evaluator's result, borrowed by the publication step.
    Scalar(ConstValue),
    /// Tuple or frozen collection elements in source order. Dictionary entries alternate key and value.
    Sequence(Vec<Arc<Self>>),
    /// A checked model construction with canonical field names. The declaration supplies storage order.
    Model(incan_semantics_core::CanonicalSymbolId, BTreeMap<String, Arc<Self>>),
    /// A checked numeric newtype with its one positional field.
    Newtype(
        incan_semantics_core::CanonicalSymbolId,
        incan_semantics_core::body_ir::TypedNumericConstant,
    ),
    /// An exact integer literal outside the legacy evaluator's signed 64-bit domain.
    WideInteger(u128, bool),
    /// The checked empty variant of an Option.
    None,
}

impl ConstEvalResult {
    /// Borrow the scalar this initializer will publish, including when another constant evaluated it before its own
    /// declaration check. Nonfinite baked floats keep their existing non-publication boundary.
    pub(crate) fn published_scalar(&self) -> Option<&ConstValue> {
        published_const_scalar(self.value.as_ref(), self.baked.as_deref())
    }

    /// Read a folded scalar for aggregate storage without changing scalar publication.
    fn baked_scalar(&self) -> Option<&ConstValue> {
        self.value.as_ref().or_else(|| match self.baked.as_deref() {
            Some(BakedConst::Scalar(value)) => Some(value),
            _ => None,
        })
    }

    /// Move the checker result into an enclosing aggregate without copying its already evaluated values.
    fn take_baked(&mut self) -> Option<Arc<BakedConst>> {
        self.baked
            .take()
            .or_else(|| self.value.take().map(|value| Arc::new(BakedConst::Scalar(value))))
    }

    /// Keep a child's value when the enclosing sequence can be emitted entirely as static data.
    fn retain_baked(&mut self, values: &mut Option<Vec<Arc<BakedConst>>>) {
        if let Some(retained) = values {
            if let Some(value) = self.take_baked() {
                retained.push(value);
            } else {
                *values = None;
            }
        }
    }
}

/// Select the same published scalar from either a current evaluator result or completed declaration facts. This does
/// not evaluate an initializer or authorize facts from another module.
pub(crate) fn published_const_scalar<'a>(
    scalar: Option<&'a ConstValue>,
    baked: Option<&'a BakedConst>,
) -> Option<&'a ConstValue> {
    scalar.or_else(|| match baked {
        Some(BakedConst::Scalar(ConstValue::Float(value))) if !value.is_finite() => None,
        Some(BakedConst::Scalar(value)) => Some(value),
        _ => None,
    })
}

/// Borrow known frozen text without reconstructing or copying the value.
fn const_str(value: &ConstValue) -> Option<&str> {
    match value {
        ConstValue::FrozenStr(s) => Some(s.as_str()),
        _ => None,
    }
}

/// Borrow known frozen bytes without copying them.
fn const_bytes(value: &ConstValue) -> Option<&[u8]> {
    match value {
        ConstValue::FrozenBytes(bytes) => Some(bytes.as_slice()),
        _ => None,
    }
}

/// Read a known integer for string indexing or slicing.
fn const_int(value: &ConstValue) -> Option<i64> {
    match value {
        ConstValue::Int(i) => Some(*i),
        _ => None,
    }
}

/// Return the binary floating-point value represented by a const-evaluation result.
fn const_float(value: &ConstValue) -> Option<f64> {
    match value {
        ConstValue::Float(value) => Some(*value),
        _ => None,
    }
}

/// Dependency traversal state used to detect const-initializer cycles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstEvalState {
    /// The declaration has not entered evaluation.
    NotStarted,
    /// The declaration is on the active dependency stack.
    InProgress,
    /// The declaration's evaluation attempt has finished.
    Done,
}
