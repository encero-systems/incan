//! Checked native autodereference: retain every adjustment as an ordinary external trait call.

use super::{RustPathMethodCall, RustTraitQualifiedCall, TypeChecker};
use crate::ast::{Expr, Span, Spanned};
use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::IdentKind;
use crate::typechecker::helpers::render_resolved_type_as_rust_arg;
use crate::typechecker::type_info::RustCheckedCall;
use incan_lang::interop::{RustFunctionSig, RustImplementedTrait, RustItemKind, RustTypeInfo};
use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_lang::lang::types::numerics::NumericTypeId;

const DEREF_TRAIT: &str = "std::ops::Deref";
const DEREF_MUT_TRAIT: &str = "std::ops::DerefMut";
const INDEX_TRAIT: &str = "std::ops::Index";
/// The native helper that reads one element of a container through its `Index` impl as an owned copy (#2977).
const INDEX_VALUE_PATH: &str = "incan_std_primitives::collections::index_value";

/// What a Rust value's facts say about an index or a slice for which they select no `Output` (#3905).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RustIndexing {
    /// Rust declares no `Index` implementation that takes this index: the program's index is refused.
    Undeclared,
    /// The facts give no `Output` for the form: the check refuses it and says what the facts lack (#3918).
    Unanswered,
}

impl TypeChecker {
    /// Select byte slicing from the inspected native carrier and its instantiated Deref targets. The checked call
    /// borrows the final slice directly, so only the selected bytes are copied. Body IR receives ordinary native
    /// calls, including every dereference, and never infers a target from a wrapper's name. Direct returns retain
    /// their native view before an owned source projection can replace it.
    pub(super) fn retain_rust_byte_slice(
        &mut self,
        base: &Spanned<Expr>,
        source: &ResolvedType,
        span: Span,
    ) -> Option<()> {
        if let Expr::Paren(inner) = &base.node {
            return self.retain_rust_byte_slice(inner, source, span);
        }
        let mut owner = self
            .type_info
            .rust
            .checked_calls
            .get(&base.span)
            .map(|call| call.return_type.clone())
            .or_else(|| self.rust_native_value_type(base))
            .unwrap_or_else(|| source.clone());
        let mut steps = Vec::new();
        let byte = ResolvedType::Numeric(NumericTypeId::U8);
        for _ in 0..12 {
            while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = owner {
                owner = *inner;
            }
            if let ResolvedType::Generic(name, arguments) = &owner
                && name == "[]"
                && arguments.as_slice() == std::slice::from_ref(&byte)
            {
                self.type_info.rust.native_return_consumers.insert(base.span);
                self.type_info.rust.return_coercions.remove(&base.span);
                let bound = ResolvedType::Generic("Option".into(), vec![ResolvedType::Int]);
                self.type_info.rust.checked_calls.insert(
                    span,
                    RustCheckedCall {
                        storage: None,
                        source_type_parameters: self.native_call_type_parameters(),
                        signature_loans: Vec::new(),
                        receiver_adjustments: steps,
                        path: "incan_std_primitives::collections::list_slice".into(),
                        type_arguments: vec![byte],
                        parameters: vec![
                            CallableParam::positional(ResolvedType::Ref(Box::new(owner))),
                            CallableParam::positional(bound.clone()),
                            CallableParam::positional(bound.clone()),
                            CallableParam::positional(bound),
                        ],
                        return_type: ResolvedType::Bytes,
                        result_item_path: Some("std::vec::Vec".into()),
                        has_receiver: false,
                    },
                );
                return Some(());
            }
            let target = self.rust_associated_type(&owner, DEREF_TRAIT, "Target")?;
            if target == owner {
                return None;
            }
            steps.push(self.rust_deref_adjustment(&owner, &target, false)?);
            owner = target;
        }
        None
    }

    /// Select indexing of a native container through the `Index` impl its metadata names for the index's type
    /// (#2977). The element is that impl's `Output`, read by `incan_std_primitives::collections::index_value` as a
    /// copy the container keeps, so Body IR receives an ordinary native call. A container with no such impl is not
    /// admitted here.
    pub(super) fn retain_rust_index(
        &mut self,
        base: &Spanned<Expr>,
        source: &ResolvedType,
        index_ty: &ResolvedType,
        span: Span,
    ) -> Option<ResolvedType> {
        if let Expr::Paren(inner) = &base.node {
            return self.retain_rust_index(inner, source, index_ty, span);
        }
        let mut owner = self.rust_native_value_type(base).unwrap_or_else(|| source.clone());
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = owner {
            owner = *inner;
        }
        let (index_ty, output) = self.rust_index_output(&owner, index_ty)?;
        let index_ty = &index_ty;
        self.type_info.rust.checked_calls.insert(
            span,
            RustCheckedCall {
                storage: None,
                source_type_parameters: self.native_call_type_parameters(),
                signature_loans: Vec::new(),
                receiver_adjustments: Vec::new(),
                path: INDEX_VALUE_PATH.into(),
                type_arguments: vec![owner.clone(), index_ty.clone()],
                parameters: vec![
                    CallableParam::positional(ResolvedType::Ref(Box::new(owner))),
                    CallableParam::positional(index_ty.clone()),
                ],
                return_type: output.clone(),
                result_item_path: None,
                has_receiver: false,
            },
        );
        Some(output)
    }

    /// Select the `Index` implementation Rust would select for `index_ty` on `owner` and return the index type it takes
    /// with its `Output`. An Incan `int` that no implementation takes meets one that takes Rust's integer position
    /// `usize`, such as `VecDeque[T]`'s, as an `int` argument meets a Rust method's integer parameter (#3918). A value
    /// recorded as its source carrier (a `Vec[int]` local as `list[int]`) is answered by the native owner it is stored
    /// as, so `Vec[T]`'s implementation is selected and its `Output` is that of the index's own `SliceIndex<[T]>`.
    fn rust_index_output(&self, owner: &ResolvedType, index_ty: &ResolvedType) -> Option<(ResolvedType, ResolvedType)> {
        if let Some(output) =
            self.rust_binding_associated_type_for(owner, INDEX_TRAIT, std::slice::from_ref(index_ty), "Output")
        {
            return Some((index_ty.clone(), output));
        }
        if *index_ty != ResolvedType::Int {
            return None;
        }
        let position = ResolvedType::Numeric(NumericTypeId::USize);
        let output =
            self.rust_binding_associated_type_for(owner, INDEX_TRAIT, std::slice::from_ref(&position), "Output")?;
        Some((position, output))
    }

    /// Classify an index (`index` is `Some`) or a slice (`None`) of a Rust value whose `Index` implementation
    /// `retain_rust_index` could not select (#3905). The caller asks only for a value that can only be native.
    ///
    /// The facts answer `Undeclared` when the complete facts of the type, and of every type it dereferences to,
    /// declare no `Index` implementation, or when every implementation names a closed index type that is not the
    /// program's. They cannot answer when the type has no retained or no complete facts, when an implementation is
    /// generic over its index and the index's own implementation gives no `Output` for it, when the program's integer
    /// index meets a declared integer index of another width, or for a slice, whose range index the program does not
    /// spell as a Rust type.
    pub(super) fn rust_indexing_without_output(
        &self,
        base: &Spanned<Expr>,
        source: &ResolvedType,
        index: Option<&ResolvedType>,
    ) -> RustIndexing {
        // A native value recorded as its source carrier (a `Vec[int]` local as `list[int]`) has no facts of its own;
        // the checked Rust type answers for it.
        let mut owner = self
            .rust_native_value_type(base)
            .filter(|native| self.rust_canonical_path_for_receiver_type(native).is_some())
            .unwrap_or_else(|| source.clone());
        for _ in 0..12 {
            while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = owner {
                owner = *inner;
            }
            let Some(path) = self.rust_canonical_path_for_receiver_type(&owner) else {
                return RustIndexing::Unanswered;
            };
            let Some(metadata) = self.rust_item_metadata_for_path(&path) else {
                return RustIndexing::Unanswered;
            };
            let RustItemKind::Type(info) = &metadata.kind else {
                return RustIndexing::Unanswered;
            };
            if !info.metadata_completeness.has_trait_impls() {
                return RustIndexing::Unanswered;
            }
            // The facts list every implementation whose Self template may cover the type, blanket ones included;
            // only those whose template takes this type say anything about it.
            let closed = self.rust_closed_owner(&owner, info, &path);
            let applying = |trait_path: &str| {
                let identity = self.rust_trait_identity(trait_path);
                info.implemented_traits
                    .iter()
                    .filter(|implementation| self.rust_trait_identity(&implementation.path) == identity)
                    .filter(|implementation| self.rust_impl_self_bindings(implementation, &closed).is_some())
                    .collect::<Vec<_>>()
            };
            let implementations = applying(INDEX_TRAIT);
            if !implementations.is_empty() {
                let answered = index.is_some_and(|index| {
                    implementations
                        .iter()
                        .all(|implementation| self.rust_index_declaration_excludes(implementation, index))
                });
                return if answered {
                    RustIndexing::Undeclared
                } else {
                    RustIndexing::Unanswered
                };
            }
            if applying(DEREF_TRAIT).is_empty() {
                return RustIndexing::Undeclared;
            }
            match self.rust_associated_type(&closed, DEREF_TRAIT, "Target") {
                Some(target) if target != closed => owner = target,
                _ => return RustIndexing::Unanswered,
            }
        }
        RustIndexing::Unanswered
    }

    /// Whether one `Index` implementation's declared index type excludes the program's index: a closed type that is
    /// not the index's, where an integer index meeting a declared integer of another width stays open.
    fn rust_index_declaration_excludes(&self, implementation: &RustImplementedTrait, index: &ResolvedType) -> bool {
        let [declared] = implementation.type_arguments.as_slice() else {
            return false;
        };
        let template = self.native_rust_signature_type(declared, "");
        let template = self.rust_inference_type(&template, &implementation.type_params);
        let open = std::cell::Cell::new(false);
        let _ = crate::resolved_type_subst::map_resolved_type_leaves(&template, &|leaf| {
            if matches!(leaf, ResolvedType::TypeVar(_) | ResolvedType::Unknown) {
                open.set(true);
            }
            None
        });
        let integer = |ty: &ResolvedType| match ty {
            ResolvedType::Int => true,
            ResolvedType::Numeric(id) => incan_lang::lang::types::numerics::is_integer(*id),
            _ => false,
        };
        !open.get() && !(integer(&template) && integer(index)) && !self.rust_trait_carriers_match(&template, index)
    }

    /// Resolve a public field through metadata-selected shared Deref targets. Retain the same field identity and
    /// native payload as a direct read, plus every executable adjustment; no target is inferred from a field name.
    pub(super) fn resolve_rust_deref_field(
        &mut self,
        base: &Spanned<Expr>,
        source: &ResolvedType,
        field: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        let mut owner = self.rust_native_value_type(base).unwrap_or_else(|| source.clone());
        let mut steps = Vec::new();
        for _ in 0..12 {
            let path = self.rust_canonical_path_for_receiver_type(&owner)?;
            let metadata = self.rust_item_metadata_for_path(&path)?;
            let RustItemKind::Type(info) = &metadata.kind else {
                return None;
            };
            if Self::rust_field_for_source_name(info, field).is_some() {
                if steps.is_empty() {
                    return None;
                }
                let result = self.rust_path_field_type(&render_resolved_type_as_rust_arg(&owner), field, span)?;
                self.type_info.rust.field_adjustments.insert(span, steps);
                return Some(result);
            }
            owner = self.rust_closed_owner(&owner, info, &path);
            let target = self.rust_associated_type(&owner, DEREF_TRAIT, "Target")?;
            if target == owner {
                return None;
            }
            steps.push(self.rust_deref_adjustment(&owner, &target, false)?);
            owner = target;
        }
        None
    }

    /// Retain native dereferences when their metadata-selected target satisfies a source parameter. Shared parameters
    /// keep the loan; owned parameters require the target's own Clone implementation so the caller retains its owner.
    /// Builtin reference views do not add a trait call: native Deref selection starts at their referent. These
    /// adjustments apply only at a call boundary, never to assignment compatibility.
    pub(in crate::typechecker) fn retain_argument_dereferences(
        &mut self,
        actual: &ResolvedType,
        expected: &ResolvedType,
        span: Span,
    ) -> Option<()> {
        // ---- Parameter boundary ----
        let (expected, owned) = match expected {
            ResolvedType::Ref(inner) => (inner.as_ref(), false),
            ResolvedType::RefMut(_) => return None,
            expected => (expected, true),
        };
        if owned && self.types_compatible(actual, expected) {
            return None;
        }
        let mut owner = self.rust_inference_type(actual, &[]);
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = owner {
            owner = *inner;
        }
        if owned {
            self.rust_canonical_path_for_receiver_type(&owner)?;
        }

        // ---- Metadata-selected adjustments ----
        let mut steps = Vec::new();
        for _ in 0..12 {
            let target = self.rust_associated_type(&owner, DEREF_TRAIT, "Target")?;
            if target == owner {
                return None;
            }
            steps.push(self.rust_deref_adjustment(&owner, &target, false)?);
            if self.rust_trait_carriers_match(&target, expected) {
                if owned {
                    steps.push(self.rust_clone_adjustment(&target)?);
                }
                self.type_info.rust.argument_adjustments.insert(span, steps);
                return Some(());
            }
            owner = target;
        }
        None
    }

    /// Select only an inspected slice inherent method after the native array-to-slice receiver adjustment. Array
    /// trait methods do not enter this fallback: borrowing a slice must never replace an array's consuming impl.
    pub(super) fn resolve_rust_array_slice_method(&mut self, call: RustPathMethodCall<'_>) -> Option<ResolvedType> {
        if !call.type_args.is_empty() {
            return None;
        }
        let source = self
            .rust_native_value_type(call.receiver_expr)
            .or_else(|| self.type_info.expr_type(call.receiver_span).cloned())?;
        let referent = match &source {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => inner.as_ref(),
            other => other,
        };
        let ResolvedType::RustPath(path) = referent else {
            return None;
        };
        let (element, _) = self.rust_array_parts(path)?;
        let metadata = self.rust_item_metadata_for_path("[]")?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        let method = info
            .methods
            .iter()
            .find(|method| method.name == call.method && Self::rust_signature_has_receiver(&method.signature))?;
        let owner = ResolvedType::Generic("[]".into(), vec![element.clone()]);
        let signature = self.specialize_rust_owner_signature(&method.signature, "[]", &info.type_params, &[element]);
        let mutable = signature.params.first().is_some_and(|parameter| {
            Self::rust_display_borrow_kind(&parameter.type_display).is_some_and(|(mutable, _)| mutable)
        });
        if mutable && matches!(source, ResolvedType::Ref(_)) {
            self.errors.push(crate::diagnostics::errors::type_mismatch(
                &format!("&mut {}", self.diagnostic_rust_syntax(path)),
                &self.diagnostic_type(&source),
                call.receiver_span,
            ));
            return Some(ResolvedType::Unknown);
        }
        if mutable {
            self.validate_exclusive_rust_receiver(call.receiver_expr, call.span);
        }
        let errors_before = self.errors.len();
        let result = self.validate_rust_method_call(
            &format!("[].{}", call.method),
            &signature,
            call.args,
            call.arg_types,
            false,
            call.span,
        );
        if self.errors.len() == errors_before
            && let Err(refusal) = self.retain_checked_rust_method(
                method,
                &method.signature.type_params,
                info,
                "[]",
                call.args,
                call.arg_types,
                Some(&owner),
                &result,
                call.span,
            )
        {
            self.errors.push(refusal);
        }
        Some(result)
    }

    /// Materialize an owned dereference target through its admitted Clone implementation. The exact trait call is
    /// retained for Body IR and rustc's predicate validation; the wrapper's Clone implementation is never selected.
    fn rust_clone_adjustment(&self, target: &ResolvedType) -> Option<RustCheckedCall> {
        let path = self.rust_canonical_path_for_receiver_type(target)?;
        let metadata = self.rust_item_metadata_for_complete_type(&path)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        let owner = self.rust_closed_owner(target, info, &path);
        let implementation = self.rust_adjustment_implementation(info, &owner, "std::clone::Clone")?;
        let owner = self.rust_storage_owner(&owner, info, &path);
        Some(RustCheckedCall {
            storage: None,
            source_type_parameters: self.native_call_type_parameters(),
            signature_loans: Vec::new(),
            receiver_adjustments: Vec::new(),
            path: format!("{}::clone", implementation.path),
            type_arguments: vec![owner.clone()],
            parameters: vec![CallableParam::positional(ResolvedType::Ref(Box::new(owner.clone())))],
            return_type: owner,
            result_item_path: Some(path),
            has_receiver: true,
        })
    }

    /// Select an adjustment trait by its admitted defining identity, including standard-library reexports. The
    /// closed owner must satisfy the impl's Self template before a call can be retained.
    fn rust_adjustment_implementation<'a>(
        &self,
        info: &'a RustTypeInfo,
        owner: &ResolvedType,
        trait_path: &str,
    ) -> Option<&'a RustImplementedTrait> {
        let requested = self.rust_trait_identity(trait_path);
        info.implemented_traits.iter().find(|implementation| {
            self.rust_trait_identity(&implementation.path) == requested
                && self.rust_impl_self_bindings(implementation, owner).is_some()
        })
    }

    /// Search instantiated Deref targets for an inherent or imported trait instance method. Associated functions do not
    /// participate in value lookup, and an adjustment chain remains explicit through Body IR rather than changing
    /// receiver types.
    pub(super) fn resolve_rust_autoderef_call(
        &mut self,
        call: RustPathMethodCall<'_>,
        info: &RustTypeInfo,
    ) -> Option<ResolvedType> {
        if matches!(
            self.type_info.ident_kind(call.receiver_span),
            Some(IdentKind::TypeName | IdentKind::RustImport)
        ) {
            return None;
        }
        let source = self.type_info.expr_type(call.receiver_span)?.clone();
        // A rusttype receiver dereferences through the native type it names.
        let source = self.rusttype_native_target(&source).unwrap_or(source);
        // A source str a native call returned owns the String storage the call names; it dereferences through that
        // String, as a local annotated with the String type does.
        let source = match source {
            ResolvedType::Str => ResolvedType::RustPath(call.rust_path.to_owned()),
            other => other,
        };
        let mut owner = self.rust_closed_owner(&source, info, call.rust_path);
        let mut steps = Vec::new();
        for _ in 0..12 {
            let target = self.rust_associated_type(&owner, DEREF_TRAIT, "Target")?;
            if target == owner {
                return None;
            }
            steps.push((owner, target.clone()));
            let path = self.rust_adjusted_owner_path(&target)?;
            let metadata = self.rust_item_metadata_for_path(&path)?;
            let RustItemKind::Type(info) = &metadata.kind else {
                return None;
            };
            owner = self.rust_closed_owner(&target, info, &path);
            let Some(method) = info
                .methods
                .iter()
                .find(|method| method.name == call.method && Self::rust_signature_has_receiver(&method.signature))
            else {
                let result = self.resolve_retained_rust_trait_call_on_owner(
                    RustPathMethodCall {
                        rust_path: &path,
                        receiver_metadata: Some(&metadata),
                        ..call
                    },
                    info,
                    &owner,
                    true,
                    None,
                );
                if let Some(result) = result {
                    self.retain_rust_deref_steps(call.span, &steps)?;
                    return Some(result);
                }
                continue;
            };
            let mutable = method.signature.params.first().is_some_and(|parameter| {
                Self::rust_display_borrow_kind(&parameter.type_display).is_some_and(|(mutable, _)| mutable)
            });
            let adjustments = steps
                .iter()
                .map(|(owner, target)| self.rust_deref_adjustment(owner, target, mutable))
                .collect::<Option<Vec<_>>>()?;
            // A generic owner whose arguments do not resolve selects nothing here, so the caller tries its next
            // resolution step instead of specializing the method with no arguments.
            let arguments = match self.rust_owner_type_args(&owner, &path) {
                Some(arguments) => arguments,
                None if info.type_params.is_empty() => Vec::new(),
                None => return None,
            };
            let signature =
                self.specialize_rust_owner_signature(&method.signature, &path, &info.type_params, &arguments);
            let Some(signature) = self.specialize_written_method_arguments(&call, &path, signature) else {
                return Some(ResolvedType::Unknown);
            };
            if mutable {
                self.validate_exclusive_rust_receiver(call.receiver_expr, call.span);
            }
            let errors_before = self.errors.len();
            let result = self.validate_rust_method_call_with_expected(
                &format!("{path}.{}", call.method),
                &signature,
                call.args,
                call.arg_types,
                false,
                call.span,
                call.expected_return_ty,
            );
            if self.errors.len() != errors_before {
                return Some(result);
            }
            if let Err(refusal) = self.retain_checked_rust_method(
                method,
                &method.signature.type_params,
                info,
                &path,
                call.args,
                call.arg_types,
                Some(&owner),
                &result,
                call.span,
            ) {
                self.errors.push(refusal);
            }
            if let Some(retained) = self.type_info.rust.checked_calls.get_mut(&call.span) {
                retained.receiver_adjustments = adjustments;
            }
            return Some(result);
        }
        None
    }

    /// Close a dereference target's method binders with the type arguments the call writes (`parse[i64]()`), and
    /// retain them as the call site's instantiation. A call that writes none keeps its signature; wrong arity is
    /// refused here.
    fn specialize_written_method_arguments(
        &mut self,
        call: &RustPathMethodCall<'_>,
        path: &str,
        signature: RustFunctionSig,
    ) -> Option<RustFunctionSig> {
        if call.type_args.is_empty() {
            return Some(signature);
        }
        if !self.validate_rust_method_type_arg_arity(call.method, &signature.type_params, call.type_args, call.span) {
            return None;
        }
        let arguments = call
            .type_args
            .iter()
            .map(|ty| self.resolve_type_checked(ty))
            .collect::<Vec<_>>();
        let specialized = self.specialize_rust_method_signature(&signature, path, &arguments);
        self.type_info
            .calls
            .call_site_monomorph_type_args
            .insert(call.span, arguments);
        Some(specialized)
    }

    /// Resolve an explicit trait receiver through the same native owner selection and checked dereference calls as
    /// value syntax. The trait's name constrains lookup; source argument zero remains the evaluated receiver, whose
    /// retained native carrier takes priority over source result expectations. The destination constrains trait
    /// binders.
    pub(super) fn retain_rust_trait_qualified_call(
        &mut self,
        call: &RustTraitQualifiedCall<'_>,
        receiver: &Spanned<Expr>,
        source: &ResolvedType,
    ) -> Option<ResolvedType> {
        // A bound that fixes the trait arguments keeps its retained substitution; a bound whose method has its own
        // type parameters falls through to the declared-trait selection.
        if let Some(result) = self.retain_bound_rust_trait_call(call, receiver, source) {
            return Some(result);
        }
        if let Some(result) = self.retain_rust_source_trait_call(call, receiver, source) {
            self.retain_explicit_rust_receiver(call.span)?;
            return Some(result);
        }
        let mut owner = self
            .type_info
            .rust
            .checked_calls
            .get(&receiver.span)
            .map(|checked| checked.return_type.clone())
            .or_else(|| self.rust_native_value_type(receiver))
            .unwrap_or_else(|| source.clone());
        let mut steps = Vec::new();
        for _ in 0..12 {
            let path = self.rust_adjusted_owner_path(&owner)?;
            let metadata = self.rust_item_metadata_for_path(&path)?;
            let RustItemKind::Type(info) = &metadata.kind else {
                return None;
            };
            owner = self.rust_trait_owner(&owner, info, &path);
            let selected = self.resolve_retained_rust_trait_call_on_owner(
                RustPathMethodCall {
                    rust_path: &path,
                    method: call.method,
                    receiver_metadata: Some(&metadata),
                    receiver_binding: None,
                    receiver_expr: receiver,
                    type_args: call.type_args,
                    args: &call.args[1..],
                    arg_types: &call.arg_types[1..],
                    receiver_span: receiver.span,
                    expected_return_ty: call.expected_return_ty,
                    span: call.span,
                },
                info,
                &owner,
                true,
                Some(call.rust_path),
            );
            if let Some(result) = selected {
                self.retain_rust_deref_steps(call.span, &steps)?;
                self.retain_explicit_rust_receiver(call.span)?;
                return Some(result);
            }
            let target = self.rust_associated_type(&owner, DEREF_TRAIT, "Target")?;
            if target == owner {
                return None;
            }
            steps.push((owner, target.clone()));
            owner = target;
        }
        None
    }

    /// Keep the source receiver in declared argument slot zero for explicit `Trait.method(receiver, ...)` syntax.
    /// Native method selection already supplies that parameter's checked borrow and exact carrier.
    fn retain_explicit_rust_receiver(&mut self, span: Span) -> Option<()> {
        let retained = self.type_info.rust.checked_calls.get_mut(&span)?;
        retained.has_receiver = false;
        let parameters = retained.parameters.clone();
        self.type_info.record_call_site_callable_params_exact(span, &parameters);
        Some(())
    }

    /// Recover an already selected native dereference or trait owner, including source collection and Option
    /// carriers. Source list storage is admitted only at this native boundary, never as ordinary method priority.
    pub(super) fn rust_adjusted_owner_path(&self, owner: &ResolvedType) -> Option<String> {
        if let Some(path) = self.rust_canonical_path_for_receiver_type(owner) {
            return Some(path);
        }
        match owner {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.rust_adjusted_owner_path(inner),
            ResolvedType::Generic(base, _) if collection_type(base) == Some(CollectionTypeId::List) => {
                Some("std::vec::Vec".into())
            }
            ResolvedType::Bytes => Some("std::vec::Vec".into()),
            _ => self.rust_result_item_path(&render_resolved_type_as_rust_arg(owner), ""),
        }
    }

    /// Attach each selected dereference with the final callee's borrow mode; never repeat method lookup in Body IR.
    fn retain_rust_deref_steps(&mut self, span: Span, steps: &[(ResolvedType, ResolvedType)]) -> Option<()> {
        let retained = self.type_info.rust.checked_calls.get(&span)?;
        let mutable = matches!(retained.parameters.first()?.ty, ResolvedType::RefMut(_));
        let adjustments = steps
            .iter()
            .map(|(owner, target)| self.rust_deref_adjustment(owner, target, mutable))
            .collect::<Option<Vec<_>>>()?;
        self.type_info.rust.checked_calls.get_mut(&span)?.receiver_adjustments = adjustments;
        Some(())
    }

    /// Require the exact adjustment trait on the closed owner and preserve its shared or exclusive signature. A
    /// reference implementing Deref is itself Self; each step keeps its selected referent rather than borrowing its
    /// wrapper again.
    fn rust_deref_adjustment(
        &self,
        owner: &ResolvedType,
        target: &ResolvedType,
        mutable: bool,
    ) -> Option<RustCheckedCall> {
        let path = self.rust_canonical_path_for_receiver_type(owner)?;
        let metadata = self.rust_item_metadata_for_path(&path)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        let owner = self.rust_trait_owner(owner, info, &path);
        let trait_path = if mutable { DEREF_MUT_TRAIT } else { DEREF_TRAIT };
        let implementation = self.rust_adjustment_implementation(info, &owner, trait_path)?;
        let method = if mutable { "deref_mut" } else { "deref" };
        let owner = self.rust_storage_owner(&owner, info, &path);
        let reference = |ty: ResolvedType| {
            if mutable {
                ResolvedType::RefMut(Box::new(ty))
            } else {
                ResolvedType::Ref(Box::new(ty))
            }
        };
        Some(RustCheckedCall {
            storage: None,
            source_type_parameters: self.native_call_type_parameters(),
            signature_loans: Vec::new(),
            receiver_adjustments: Vec::new(),
            path: format!("{}::{method}", implementation.path),
            type_arguments: vec![owner.clone()],
            parameters: vec![CallableParam::positional(reference(owner))],
            return_type: reference(target.clone()),
            result_item_path: self.rust_canonical_path_for_receiver_type(target),
            has_receiver: true,
        })
    }
}
