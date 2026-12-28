//! Check calls, constructors, and builtins.
//!
//! This module keeps the call-expression coordinator (`foo(...)`) thin and delegates argument binding, constructor
//! handling, generic inference, builtin dispatch, and Rust boundary validation to focused child modules.

use crate::ast::{CallArg, Expr, ParamKind, Span, Spanned, Type};
use crate::diagnostics::errors::TypeArgumentOrigin;
use crate::diagnostics::{CompileError, errors};
use crate::resolved_type_subst::substitute_resolved_type;
use crate::symbols::{
    CallableParam, FunctionInfo, FunctionOverloadInfo, ResolvedType, RustItemInfo, SymbolKind, TypeInfo,
};
use crate::typechecker::type_info::{
    CAbiBridgeCall, CAbiOutputSlot, CAbiSpanKind, CBindingRawCall, CBindingSymbol, CBindingType, COutputMode,
    CResourceAccess,
};
use crate::typechecker::{CAbiRawCallResult, IdentKind, PendingCAbiOutputSlot, canonical_public_library_type_name};
use incan_lang::interop::{
    RustFieldInfo, RustFunctionSig, RustItemKind, RustTypeInfo, compiler_owned_function_signature,
};
use incan_lang::lang::c_abi;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::keywords::{self, KeywordId};
use incan_lang::lang::stdlib;
use incan_lang::lang::surface::types::{self as surface_types, SurfaceTypeId};
use incan_lang::lang::traits::{self, TraitId};
use incan_semantics_core::body_ir::CheckedBridgeOperation;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};
use std::collections::{HashMap, HashSet};

use super::TypeChecker;

mod args;
pub(in crate::typechecker) use args::CallParameterSlots;
mod body_ir_factories;
mod body_ir_generics;
mod builtin_numeric;
mod builtins;
mod c_abi_constructors;
mod c_raw_calls;
mod constructors;
mod declared_direct_calls;
mod direct_calls;
mod function_overloads;
mod generic_bounds;
mod module_calls;
mod open_values;
mod restriction;
mod rust_boundary;
mod rust_callable_bounds;
mod rust_layouts;
mod rust_predicate_inference;
mod task_arguments;
mod type_constructors;

pub(in crate::typechecker) use generic_bounds::binding_requires_context;
pub(in crate::typechecker::check_expr) use generic_bounds::first_open_type_param;

/// Source-facing and canonical identity for one constructor reached through a public package namespace.
pub(super) struct PublicModuleConstructorContext<'a> {
    pub display_name: &'a str,
    pub canonical_name: &'a str,
    pub type_info: &'a TypeInfo,
}

/// Reuse a selected call's written arguments and metadata-owned specialization at the native boundary.
/// A native variant supplies owner bindings and its already checked payloads; ordinary functions leave those empty.
/// Written arguments remain separate because their arity and source diagnostics are checked against the function.
pub(in crate::typechecker) struct RustFunctionCallInputs<'a> {
    /// Type arguments authored at the function call site.
    pub(in crate::typechecker) written_type_arguments: &'a [Spanned<Type>],
    /// Arguments proved by the enclosing native owner's metadata, keyed by its declared binder names.
    pub(in crate::typechecker) owner_type_arguments: HashMap<String, ResolvedType>,
    /// Payload expression types checked against that selected owner, or None for ordinary argument intake.
    pub(in crate::typechecker) argument_types: Option<&'a [ResolvedType]>,
}

/// Borrow the written call and its destination while the checker selects a declaration and checks arguments.
struct DirectCallSite<'a> {
    callee: &'a Spanned<Expr>,
    type_args: &'a [Spanned<Type>],
    args: &'a [CallArg],
    span: Span,
    expected_return_ty: Option<&'a ResolvedType>,
}

/// A selected call has one argument list and result destination, whether or not its syntax has a callee node.
#[derive(Clone, Copy)]
pub(super) struct ResolvedCallSite<'a> {
    pub(super) callee_span: Option<Span>,
    pub(super) type_args: &'a [Spanned<Type>],
    pub(super) args: &'a [CallArg],
    pub(super) span: Span,
    pub(super) expected_return_ty: Option<&'a ResolvedType>,
}

impl<'a> DirectCallSite<'a> {
    /// Borrow the argument contract after lookup has established the selected callee.
    fn selected(&self) -> ResolvedCallSite<'a> {
        ResolvedCallSite {
            callee_span: Some(self.callee.span),
            type_args: self.type_args,
            args: self.args,
            span: self.span,
            expected_return_ty: self.expected_return_ty,
        }
    }
}
