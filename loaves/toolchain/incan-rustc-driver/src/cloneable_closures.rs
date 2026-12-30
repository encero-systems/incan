//! Structural aliases for the standard library's erased callable ABI.

use crate::ast_build::{global_path, ident};
use crate::error::PlanError;
use crate::native_declarations::DeclarationInputs;
use crate::native_requirements::ClosureCloneUse;
use crate::plan::{Plan, PlanType};
use crate::{callees, declarations, types};
use incan_lang::lang::stdlib::facets::PRIMITIVES;
use rustc_ast as ast;
use rustc_hir::def_id::DefId;
use rustc_middle::ty::TyCtxt;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

#[cfg(test)]
mod tests;

const NATIVE_MODULE: &str = "callable";

/// Name one definition in the native facet of the standard callable Loaf.
pub(crate) fn sdk_name(name: &str) -> String {
    format!("{PRIMITIVES}::{NATIVE_MODULE}::{name}")
}

/// Encode the entire typed signature injectively as an identifier, never as native type-selection authority.
pub fn alias_name(signature: &[PlanType]) -> String {
    let mut name = String::from("__incan_cloned_callable_");
    for byte in format!("{signature:?}").bytes() {
        use std::fmt::Write;
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Recurse through the plan's typed composite layouts rather than inspecting serialized names or payloads.
pub(crate) fn collect(ty: &PlanType, signatures: &mut Vec<Vec<PlanType>>) {
    match ty {
        PlanType::Closure(signature) | PlanType::ClosureRef(signature) => {
            if !signature.iter().any(PlanType::uses_open_parameter) && !signatures.contains(signature) {
                signatures.push(signature.clone());
            }
            for ty in signature {
                collect(ty, signatures);
            }
        }
        PlanType::FunctionPointer(signature)
        | PlanType::FunctionItem(_, signature)
        | PlanType::CallableArguments(signature)
        | PlanType::NativeClosure(signature, ..)
        | PlanType::NativeClosureOnce(signature, ..)
        | PlanType::SharedCallable(signature)
        | PlanType::ClosureOnce(signature)
        | PlanType::BorrowingClosureOnce(signature)
        | PlanType::BorrowingClosure(signature)
        | PlanType::BorrowingClosureRef(signature)
        | PlanType::ExclusiveClosure(signature)
        | PlanType::ExclusiveClosureRef(signature)
        | PlanType::LendingClosure(signature)
        | PlanType::LendingClosureRef(signature)
        | PlanType::ScalarRef(signature)
        | PlanType::ScalarMutRef(signature)
        | PlanType::FrozenCollection(_, signature)
        | PlanType::FrozenCollectionRef(_, signature)
        | PlanType::TypeToken(signature)
        | PlanType::Future(signature)
        | PlanType::NativeSlice(signature)
        | PlanType::SliceRef(signature)
        | PlanType::SliceMutRef(signature)
        | PlanType::NativeArray(signature, _)
        | PlanType::NativeArrayRef(signature, _)
        | PlanType::NativeArrayMutRef(signature, _)
        | PlanType::RawPointer(_, signature)
        | PlanType::Boxed(signature)
        | PlanType::HashedIterator(signature) => {
            for ty in signature {
                collect(ty, signatures);
            }
        }
        PlanType::Tuple(elements) | PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => {
            for element in elements {
                collect(&crate::plan::tuple_element_type(element), signatures);
            }
        }
        PlanType::ZipIterator(left, right)
        | PlanType::ZipIteratorRef(left, right)
        | PlanType::ZipIteratorMutRef(left, right) => {
            collect(&crate::plan::tuple_element_type(&left), signatures);
            collect(&crate::plan::tuple_element_type(&right), signatures);
        }
        PlanType::List(leaf, _)
        | PlanType::ListRef(leaf, _)
        | PlanType::ListMutRef(leaf, _)
        | PlanType::ListIntoIter(leaf, _)
        | PlanType::ListIntoIterMutRef(leaf, _)
        | PlanType::Set(leaf)
        | PlanType::SetRef(leaf)
        | PlanType::SetMutRef(leaf)
        | PlanType::Generator(leaf, _)
        | PlanType::GeneratorMutRef(leaf, _)
        | PlanType::GeneratorYield(leaf, _)
        | PlanType::GeneratorYieldRef(leaf, _) => {
            collect(&crate::plan::list_leaf_type(&leaf), signatures);
        }
        PlanType::Dict(key, value) | PlanType::DictRef(key, value) | PlanType::DictMutRef(key, value) => {
            collect(&crate::plan::list_leaf_type(&key), signatures);
            collect(&crate::plan::list_leaf_type(&value), signatures);
        }
        _ => {}
    }
}

/// Reject source collisions before adding the private ABI declarations to rustc's type namespace.
pub fn items(
    plan: &Plan,
    declarations: &DeclarationInputs<'_>,
    signatures: &[Vec<PlanType>],
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = Vec::new();
    for signature in signatures {
        let alias = alias_name(signature);
        let occupied = |candidate: &str| {
            plan.models.iter().any(|value| value.name == candidate)
                || plan.enums.iter().any(|value| value.name == candidate)
                || declarations.function(candidate).is_some()
                || plan
                    .externals
                    .iter()
                    .any(|value| value.path.split("::").next() == Some(candidate))
        };
        if occupied(&alias) {
            return Err(PlanError::Unsupported {
                function: alias,
                reason: "private callable ABI alias collides with a source declaration".into(),
            });
        }
        items.push(object_alias(&alias, object_ty(signature, false, span), span));
    }
    for declaration in &plan.enums {
        if !declaration.library_item.is_empty()
            || declaration.name.starts_with(incan_mir_plan_native::OPEN_CARRIER_PREFIX)
        {
            continue;
        }
        let mut aliases = declaration.closure_items.iter();
        for variant in &declaration.variants {
            for field in &variant.fields {
                if let PlanType::Closure(signature) = field {
                    let name = aliases.next().ok_or_else(|| PlanError::Unsupported {
                        function: declaration.name.clone(),
                        reason: "union callable payload has no published object alias".into(),
                    })?;
                    items.push(object_alias(name, object_ty(signature, false, span), span));
                }
            }
        }
    }
    Ok(items)
}

/// Keep the ABI alias transparent, so equal signatures from different Loaves have the same object type.
fn object_alias(name: &str, ty: Box<ast::Ty>, span: Span) -> Box<ast::Item> {
    declarations::item(
        ast::ItemKind::TyAlias(Box::new(ast::TyAlias {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics::default(),
            after_where_clause: ast::WhereClause::default(),
            bounds: Vec::new(),
            ty: Some(ty),
        })),
        span,
    )
}

/// Resolve callable ABI paths from the standard primitives facet, never the consuming crate.
pub(crate) fn sdk_path(name: &str, span: Span) -> ast::Path {
    global_path(&[PRIMITIVES, NATIVE_MODULE, name], span)
}

/// Retain the checked signature and receiver in the standard trait. Ordinary inputs keep Rust's lifetime elision;
/// generator steps retain the runtime's erased item regions.
pub(crate) fn object_ty(signature: &[PlanType], exclusive: bool, span: Span) -> Box<ast::Ty> {
    let arguments = signature.split_last().map(|(result, inputs)| {
        let mut inputs: ThinVec<_> = inputs.iter().map(|ty| declarations::ty(ty, span)).collect();
        let mut output = declarations::ty(result, span);
        crate::signature_lifetimes::prepare_generator_callable(signature, &mut inputs, &mut output, span);
        (inputs, output)
    });
    object_ty_from_arguments(arguments, exclusive, span)
}

/// Build the same standard callable object for concrete signatures and signatures with open ADT field binders.
pub(crate) fn object_ty_from_arguments(
    arguments: Option<(ThinVec<Box<ast::Ty>>, Box<ast::Ty>)>,
    exclusive: bool,
    span: Span,
) -> Box<ast::Ty> {
    let mut path = sdk_path(if exclusive { "Mutable" } else { "Shared" }, span);
    if let (Some(segment), Some((inputs, result))) = (path.segments.last_mut(), arguments) {
        segment.args = Some(Box::new(ast::GenericArgs::Parenthesized(ast::ParenthesizedArgs {
            span,
            inputs,
            inputs_span: span,
            output: ast::FnRetTy::Ty(result),
        })));
    }
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::TraitObject(
            vec![crate::ast_build::trait_bound(path, span)],
            ast::TraitObjectSyntax::Dyn,
        ),
        span,
        tokens: None,
    })
}

/// Declare the standard view as an owning wrapper around its exact erased object.
pub(crate) fn view_ast(object: Box<ast::Ty>, span: Span) -> ast::TyKind {
    let mut path = sdk_path("View", span);
    crate::shared_callables::type_arguments(&mut path, thin_vec![object], span);
    ast::TyKind::Path(None, path)
}

/// Resolve the shared callable principal from its owning standard facet.
pub(crate) fn shared_trait(tcx: TyCtxt<'_>) -> Result<DefId, PlanError> {
    callees::library_item(tcx, &sdk_name("Shared"), rustc_hir::def::DefKind::Trait)
}

/// Resolve the tuple constructor of the selected standard callable view.
pub(crate) fn view_constructor(tcx: TyCtxt<'_>) -> Result<DefId, PlanError> {
    let definition = callees::library_item(tcx, &sdk_name("View"), rustc_hir::def::DefKind::Struct)?;
    tcx.adt_def(definition)
        .non_enum_variant()
        .ctor_def_id()
        .ok_or_else(|| PlanError::UnknownCallee(sdk_name("View")))
}

/// Recover the canonical trait supplying exclusive invocation from the installed primitive facet.
pub(crate) fn mutable_trait(tcx: TyCtxt<'_>) -> Result<DefId, PlanError> {
    callees::native_type_item(tcx, &sdk_name("Mutable"))
}

/// Resolve the exact SDK view for an already checked dynamic callable type.
pub(crate) fn native_view<'tcx>(
    tcx: TyCtxt<'tcx>,
    object: rustc_middle::ty::Ty<'tcx>,
) -> Result<rustc_middle::ty::Ty<'tcx>, PlanError> {
    let definition = callees::library_item(tcx, &sdk_name("View"), rustc_hir::def::DefKind::Struct)?;
    Ok(rustc_middle::ty::Ty::new_adt(
        tcx,
        tcx.adt_def(definition),
        tcx.mk_args(&[object.into()]),
    ))
}

/// Resolve the SDK operation which preserves the erased environment's canonical object type.
pub(crate) fn clone_method(tcx: TyCtxt<'_>) -> Result<DefId, PlanError> {
    callees::external(tcx, &sdk_name("clone_view"))
}

/// Check Clone for erased environments and for reusable callbacks that clone an owned capture on each call.
pub(crate) fn verify_captures(
    tcx: TyCtxt<'_>,
    required: &[ClosureCloneUse],
    verification: &mut crate::adapter::VerifiedExternals,
) -> Result<(), PlanError> {
    let clone = callees::clone_method(tcx)?;
    for row in required {
        for capture in &row.captures {
            let ty = types::native_type(tcx, capture)?;
            verification
                .verify_bounds(tcx, clone, tcx.mk_args(&[ty.into()]))
                .map_err(|_| PlanError::Unsupported {
                    function: row.owner.clone(),
                    reason: "captured environment has a value without a native Clone implementation".into(),
                })?;
        }
    }
    Ok(())
}
