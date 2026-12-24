//! Apply the generic loan relationships retained by specialization to declaration AST signatures.

use std::collections::BTreeSet;

use crate::plan::{EnumDeclaration, ModelDeclaration, PlanType};
use crate::{error::PlanError, native_declarations::CallableDeclaration};
use rustc_ast as ast;
use rustc_span::{Ident, Span, Symbol};

/// Insert one elided AST lifetime argument for every retained loan in a source-owned nominal path. The flat signature
/// contract can then name those slots exactly as it names explicit reference nodes.
pub(crate) fn prepare_model_lifetimes(
    models: &[ModelDeclaration],
    enums: &[EnumDeclaration],
    declaration: &mut ast::FnDecl,
    span: Span,
) -> Result<(), PlanError> {
    let invalid = |reason: &'static str| PlanError::Invalid {
        function: "model lifetime signature".into(),
        reason: reason.into(),
    };
    for parameter in &mut declaration.inputs {
        insert_model_lifetimes(models, enums, &mut parameter.ty, span).map_err(invalid)?;
    }
    if let ast::FnRetTy::Ty(output) = &mut declaration.output {
        insert_model_lifetimes(models, enums, output, span).map_err(invalid)?;
    }
    Ok(())
}

/// Add hidden lifetime arguments recursively without entering independently bound function-pointer signatures.
fn insert_model_lifetimes(
    models: &[ModelDeclaration],
    enums: &[EnumDeclaration],
    ty: &mut ast::Ty,
    span: Span,
) -> Result<(), &'static str> {
    match &mut ty.kind {
        ast::TyKind::Ref(_, referent) => insert_model_lifetimes(models, enums, &mut referent.ty, span)?,
        ast::TyKind::Tup(elements) => {
            for element in elements {
                insert_model_lifetimes(models, enums, element, span)?;
            }
        }
        ast::TyKind::Slice(element) | ast::TyKind::Paren(element) => {
            insert_model_lifetimes(models, enums, element, span)?
        }
        ast::TyKind::Path(_, path) => {
            for segment in &mut path.segments {
                if let Some(arguments) = &mut segment.args
                    && let ast::GenericArgs::AngleBracketed(arguments) = arguments.as_mut()
                {
                    for argument in &mut arguments.args {
                        if let ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty)) = argument {
                            insert_model_lifetimes(models, enums, ty, span)?;
                        }
                    }
                }
            }
            let Some(segment) = path.segments.last_mut() else {
                return Ok(());
            };
            let model_count = models
                .iter()
                .find(|model| model.name == segment.ident.name.as_str())
                .map_or(0, |model| model.view_lifetime_count);
            let count = enums
                .iter()
                .find(|declaration| declaration.name == segment.ident.name.as_str())
                .map_or(model_count, |declaration| declaration.view_lifetime_count);
            if count < 0 {
                return Err("model lifetime count is negative");
            }
            if count == 0 {
                return Ok(());
            }
            let arguments = segment.args.get_or_insert_with(|| {
                Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
                    span,
                    args: thin_vec::ThinVec::new(),
                }))
            });
            let ast::GenericArgs::AngleBracketed(arguments) = arguments.as_mut() else {
                return Err("model lifetime path has parenthesized arguments");
            };
            if arguments
                .args
                .iter()
                .any(|argument| matches!(argument, ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(_))))
            {
                return Err("model lifetime path already has lifetime arguments");
            }
            for _ in 0..count {
                arguments
                    .args
                    .push(ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(ast::Lifetime {
                        id: ast::DUMMY_NODE_ID,
                        ident: Ident::new(Symbol::intern("'_"), span),
                    })));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Name every explicit reference and nested borrowed-nominal lifetime in a source-owned declaration's field order,
/// returning the matching declaration generics. The plan count and structural field layout must agree exactly.
pub(crate) fn apply_model_field_lifetimes(
    plan: &crate::plan::Plan,
    fields: &mut [Box<ast::Ty>],
    count: i64,
    span: Span,
) -> Result<ast::Generics, &'static str> {
    if count < 0 {
        return Err("model lifetime count is negative");
    }
    for field in fields.iter_mut() {
        insert_model_lifetimes(&plan.models, &plan.enums, field, span)?;
    }
    let mut index = 0usize;
    for field in fields {
        visit_references(field, true, &mut |lifetime| {
            if lifetime
                .as_ref()
                .is_some_and(|lifetime| lifetime.ident.name.as_str() == "'static")
            {
                return;
            }
            let name = format!("'incan_field_{index}");
            *lifetime = Some(ast::Lifetime {
                id: ast::DUMMY_NODE_ID,
                ident: Ident::new(Symbol::intern(&name), span),
            });
            index += 1;
        });
    }
    if index != usize::try_from(count).map_err(|_| "model lifetime count exceeds the native index range")? {
        return Err("model lifetime count differs from its field layout");
    }
    Ok(model_lifetime_generics(index, span))
}

/// Declare the stable lifetime names used by a source-owned model and its specialized alias.
pub(crate) fn model_lifetime_generics(count: usize, span: Span) -> ast::Generics {
    ast::Generics {
        params: (0..count)
            .map(|index| ast::GenericParam {
                id: ast::DUMMY_NODE_ID,
                ident: Ident::new(Symbol::intern(&format!("'incan_field_{index}")), span),
                attrs: Default::default(),
                bounds: Vec::new(),
                is_placeholder: false,
                kind: ast::GenericParamKind::Lifetime,
                colon_span: None,
            })
            .collect(),
        ..ast::Generics::default()
    }
}

/// Bind source-proven generic loans and the runtime's local erased-generator loans. Synthesized outer parameter
/// borrows keep independent elision unless the generator ABI explicitly retains the whole slot.
pub(crate) fn apply(
    function: &CallableDeclaration<'_>,
    declaration: &mut ast::FnDecl,
    span: Span,
) -> Result<ast::Generics, PlanError> {
    let invalid = |reason: &str| PlanError::Invalid {
        function: function.name.to_owned(),
        reason: reason.into(),
    };
    let signature = function.signature_lifetimes;
    if signature.is_empty() {
        return Ok(ast::Generics::default());
    }
    if signature.len() != declaration.inputs.len() + 1 {
        return Err(invalid("generic loan signature arity differs from its declaration"));
    }
    let mut names = BTreeSet::new();
    for ((parameter, logical), loans) in declaration.inputs.iter_mut().zip(function.parameters).zip(signature) {
        let owned_object = matches!(logical.ty, PlanType::BorrowingClosure(_));
        apply_type(&mut parameter.ty, loans, true, owned_object, span, &mut names).map_err(invalid)?;
    }
    if let ast::FnRetTy::Ty(output) = &mut declaration.output {
        if let Some(loans) = signature.last()
            && !(function.retained_result_source >= 0 && !loans.is_empty() && reference_count(output) == 0)
        {
            let owned_object = matches!(function.return_type, PlanType::BorrowingClosure(_));
            apply_type(output, loans, false, owned_object, span, &mut names).map_err(invalid)?;
        }
    }
    Ok(ast::Generics {
        params: names
            .into_iter()
            .map(|name| ast::GenericParam {
                id: ast::DUMMY_NODE_ID,
                ident: Ident::new(Symbol::intern(&format!("'incan_{name}")), span),
                attrs: Default::default(),
                bounds: Vec::new(),
                is_placeholder: false,
                kind: ast::GenericParamKind::Lifetime,
                colon_span: None,
            })
            .collect(),
        ..ast::Generics::default()
    })
}

/// Count explicit or hidden source-owned lifetime slots visible in one injected AST type.
fn reference_count(ty: &mut ast::Ty) -> usize {
    let mut count = 0;
    visit_references(ty, false, &mut |_| count += 1);
    count
}

/// Match structural reference order exactly, allowing only the parameter ABI's additional outer borrow.
fn apply_type(
    ty: &mut ast::Ty,
    loans: &[String],
    parameter: bool,
    owned_object: bool,
    span: Span,
    names: &mut BTreeSet<String>,
) -> Result<(), &'static str> {
    if loans == [incan_mir_plan_native::plan::STATIC_SIGNATURE_LIFETIME] {
        erase_generator_lifetimes(ty, span);
        return Ok(());
    }
    if !loans.iter().any(|name| !name.is_empty()) {
        return Ok(());
    }
    let mut count = 0;
    visit_references(ty, owned_object, &mut |_| count += 1);
    let mut target = ty;
    if parameter && count == loans.len() + 1 {
        let ast::TyKind::Ref(None, referent) = &mut target.kind else {
            return Err("generic loan signature has an unexpected additional reference");
        };
        target = &mut referent.ty;
        count -= 1;
    }
    if count != loans.len() {
        return Err("generic loan signature reference shape differs from its declaration");
    }
    let mut labels = loans.iter();
    visit_references(target, owned_object, &mut |lifetime| {
        if let Some(name) = labels.next().filter(|name| !name.is_empty()) {
            names.insert(name.clone());
            *lifetime = Some(ast::Lifetime {
                id: ast::DUMMY_NODE_ID,
                ident: Ident::new(Symbol::intern(&format!("'incan_{name}")), span),
            });
        }
    });
    Ok(())
}

/// Match the runtime's `S: 'static`, `T: 'static` erased step ABI for both pointers and boxed Callables. Source
/// ownership remains responsible for keeping each lent item inside its retained reader's complete local lifetime.
pub(crate) fn prepare_generator_callable(
    signature: &[PlanType],
    inputs: &mut [Box<ast::Ty>],
    output: &mut ast::Ty,
    span: Span,
) {
    if !matches!(signature.last(), Some(PlanType::Generator(..))) {
        return;
    }
    for input in inputs {
        erase_generator_lifetimes(input, span);
    }
    erase_generator_lifetimes(output, span);
}

/// Spell the existing erased runtime loan explicitly, rather than letting Rust's return elision tie a generator's
/// stored item to a new call-local borrow. Independently bound function inputs keep their own lifetimes.
pub(crate) fn erase_generator_lifetimes(ty: &mut ast::Ty, span: Span) {
    visit_references(ty, true, &mut |lifetime| {
        *lifetime = Some(ast::Lifetime {
            id: ast::DUMMY_NODE_ID,
            ident: Ident::new(
                Symbol::intern(incan_mir_plan_native::plan::STATIC_SIGNATURE_LIFETIME),
                span,
            ),
        });
    });
}

/// Traverse reference-bearing type arguments without entering independently bound function-pointer signatures.
fn visit_references(ty: &mut ast::Ty, model_field: bool, visit: &mut impl FnMut(&mut Option<ast::Lifetime>)) {
    match &mut ty.kind {
        ast::TyKind::Ref(lifetime, referent) => {
            visit(lifetime);
            visit_references(&mut referent.ty, model_field, visit);
        }
        ast::TyKind::TraitObject(bounds, _) if model_field => {
            // The object's own loan belongs to the field. Its Fn argument lifetimes are independently bound.
            for bound in bounds {
                if let ast::GenericBound::Outlives(lifetime) = bound {
                    let mut selected = Some(lifetime.clone());
                    visit(&mut selected);
                    if let Some(selected) = selected {
                        *lifetime = selected;
                    }
                }
            }
        }
        ast::TyKind::Tup(elements) => {
            for element in elements {
                visit_references(element, model_field, visit);
            }
        }
        ast::TyKind::Slice(element) | ast::TyKind::Paren(element) => visit_references(element, model_field, visit),
        ast::TyKind::Path(_, path) => {
            for segment in &mut path.segments {
                let Some(arguments) = &mut segment.args else {
                    continue;
                };
                if let ast::GenericArgs::AngleBracketed(arguments) = arguments.as_mut() {
                    for argument in &mut arguments.args {
                        match argument {
                            ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty)) => {
                                visit_references(ty, model_field, visit);
                            }
                            ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(lifetime)) => {
                                let mut selected = Some(lifetime.clone());
                                visit(&mut selected);
                                if let Some(selected) = selected {
                                    *lifetime = selected;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_type, prepare_generator_callable, visit_references};
    use crate::plan::{ListLeaf, PlanType};
    use std::collections::BTreeSet;

    /// Generator callbacks share the runtime's erased item regions; ordinary borrowed callbacks keep elision.
    #[test]
    fn generator_callbacks_keep_erased_item_regions() -> Result<(), String> {
        rustc_span::create_default_session_globals_then(|| {
            let span = rustc_span::DUMMY_SP;
            let result = PlanType::Generator(ListLeaf::Reference(vec![PlanType::StringRef]), 0);
            let signature = [PlanType::StringRef, result.clone()];
            let mut inputs = [crate::declarations::ty(&PlanType::StringRef, span)];
            let mut output = crate::declarations::ty(&result, span);
            prepare_generator_callable(&signature, &mut inputs, &mut output, span);
            let mut labels = Vec::new();
            for ty in [&mut inputs[0], &mut output] {
                visit_references(ty, false, &mut |lifetime| {
                    labels.push(lifetime.as_ref().map(|value| value.ident.name.to_string()));
                });
            }
            assert_eq!(labels, vec![Some("'static".into()), Some("'static".into())]);
            let mut names = BTreeSet::new();
            apply_type(
                &mut inputs[0],
                &[incan_mir_plan_native::plan::STATIC_SIGNATURE_LIFETIME.into()],
                true,
                false,
                span,
                &mut names,
            )?;
            assert!(names.is_empty(), "the erased region is not a new lifetime parameter");
            let mut ordinary = [crate::declarations::ty(&PlanType::StringRef, span)];
            let mut owned = crate::declarations::ty(&PlanType::Int, span);
            prepare_generator_callable(&[PlanType::StringRef, PlanType::Int], &mut ordinary, &mut owned, span);
            assert!(matches!(ordinary[0].kind, rustc_ast::TyKind::Ref(None, _)));
            Ok(())
        })
    }
}
