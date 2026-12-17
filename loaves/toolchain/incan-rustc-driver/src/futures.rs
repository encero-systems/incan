//! Native future type aliases and explicit construction-time boxing at the plan boundary.

use crate::declarations;
use crate::plan::{Callee, CalleeKind, Function, PlanType, TerminatorKind};
use incan_lang::lang::stdlib::{ASYNC_ITER_QUEUE_CALLBACK, callback_queue};
use rustc_ast as ast;
use rustc_span::{Ident, Span, Symbol};
use thin_vec::{ThinVec, thin_vec};

/// The scope of the caller's loan to a borrowing async invocation.
const INVOCATION_SCOPE: &str = "'invocation";

/// Visit retained future outputs and nested callable arguments before AST injection.
fn retain_outputs(ty: &PlanType, outputs: &mut Vec<PlanType>) {
    match ty {
        PlanType::Future(arguments) => {
            if let [output] = arguments.as_slice() {
                retain_outputs(output, outputs);
                if !outputs.contains(output) {
                    outputs.push(output.clone());
                }
            }
        }
        PlanType::FunctionPointer(arguments)
        | PlanType::FunctionItem(_, arguments)
        | PlanType::Closure(arguments)
        | PlanType::ClosureRef(arguments)
        | PlanType::BorrowingClosure(arguments)
        | PlanType::BorrowingClosureRef(arguments)
        | PlanType::CallableArguments(arguments) => {
            for argument in arguments {
                retain_outputs(argument, outputs);
            }
        }
        _ => {}
    }
}

/// Collect aliases from every frame and external instantiation, including futures used only by a boxing shim.
pub(crate) fn outputs(plan: &crate::plan::Plan) -> Vec<PlanType> {
    let mut outputs = Vec::new();
    for function in &plan.functions {
        retain_outputs(&function.return_type, &mut outputs);
        for local in &function.locals {
            retain_outputs(&local.ty, &mut outputs);
        }
        if let Some(Callee {
            kind: CalleeKind::Instantiated(_, arguments) | CalleeKind::FutureMethod(_, arguments),
            ..
        }) = &function.future_callee
        {
            for argument in arguments {
                retain_outputs(argument, &mut outputs);
            }
        }
    }
    for external in &plan.externals {
        retain_outputs(&external.return_type, &mut outputs);
        for argument in external.parameters.iter().chain(&external.type_arguments) {
            retain_outputs(argument, &mut outputs);
        }
    }
    for model in &plan.models {
        for argument in &model.library_type_arguments {
            retain_outputs(argument, &mut outputs);
        }
        for field in &model.fields {
            retain_outputs(&field.ty, &mut outputs);
        }
    }
    for value in &plan.enums {
        for variant in &value.variants {
            for field in &variant.fields {
                retain_outputs(field, &mut outputs);
            }
        }
    }
    outputs
}

/// Give each retained output representation one unambiguous crate-local boxed-future alias.
pub(crate) fn alias_name(output: &PlanType) -> String {
    let mut name = String::from("__incan_future_type_");
    for byte in format!("{output:?}").bytes() {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Build a canonical path without parsing generated Rust text.
fn path(segments: &[&str], span: Span) -> ast::Path {
    let mut path = ast::Path {
        span,
        segments: thin_vec![ast::PathSegment::path_root(span)],
        tokens: None,
    };
    for segment in segments {
        path.segments
            .push(ast::PathSegment::from_ident(Ident::new(Symbol::intern(segment), span)));
    }
    path
}

/// Wrap one type in a standard generic constructor, retaining structural type arguments.
fn applied(segments: &[&str], argument: Box<ast::Ty>, span: Span) -> Box<ast::Ty> {
    let mut path = path(segments, span);
    if let Some(segment) = path.segments.last_mut() {
        segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: thin_vec![ast::AngleBracketedArg::Arg(ast::GenericArg::Type(argument))],
        })));
    }
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    })
}

/// Declare Pin<Box<dyn Future<Output = T> + Send>>, leaving Future and Send obligations to native checking.
pub(crate) fn alias(output: &PlanType, span: Span) -> Box<ast::Item> {
    alias_with_lifetime(output, false, span)
}

/// Preserve a receiver loan in the boxing shim while native coroutine MIR retains its erased ABI.
pub(crate) fn borrowed_alias(output: &PlanType, span: Span) -> Box<ast::Item> {
    alias_with_lifetime(output, true, span)
}

/// Construct the same pinned representation with either an owned or explicitly borrowed object lifetime.
fn alias_with_lifetime(output: &PlanType, borrowed: bool, span: Span) -> Box<ast::Item> {
    let mut output_type = declarations::ty(output, span);
    bind_output_references(&mut output_type, if borrowed { "'future" } else { "'static" }, span);
    let mut future = path(&["std", "future", "Future"], span);
    if let Some(segment) = future.segments.last_mut() {
        segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: thin_vec![ast::AngleBracketedArg::Constraint(ast::AssocItemConstraint {
                id: ast::DUMMY_NODE_ID,
                ident: Ident::new(Symbol::intern("Output"), span),
                gen_args: None,
                kind: ast::AssocItemConstraintKind::Equality {
                    term: ast::Term::Ty(output_type)
                },
                span,
            })],
        })));
    }
    let mut bounds: Vec<_> = [future, path(&["std", "marker", "Send"], span)]
        .into_iter()
        .map(|path| {
            ast::GenericBound::Trait(ast::PolyTraitRef::new(
                ThinVec::new(),
                path,
                ast::TraitBoundModifiers::NONE,
                span,
                ast::Parens::No,
            ))
        })
        .collect();
    let mut generics = ast::Generics::default();
    let mut name = alias_name(output);
    if borrowed {
        name.push_str("_borrowed");
        bounds.push(ast::GenericBound::Outlives(lifetime("'future", span)));
        generics.params.push(lifetime_parameter("'future", Vec::new(), span));
    }
    let object = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::TraitObject(bounds, ast::TraitObjectSyntax::Dyn),
        span,
        tokens: None,
    });
    let boxed = applied(&["std", "boxed", "Box"], object, span);
    let pinned = applied(&["std", "pin", "Pin"], boxed, span);
    declarations::item(
        ast::ItemKind::TyAlias(Box::new(ast::TyAlias {
            defaultness: ast::Defaultness::Implicit,
            ident: Ident::new(Symbol::intern(&name), span),
            generics,
            after_where_clause: ast::WhereClause::default(),
            bounds: Vec::new(),
            ty: Some(pinned),
        })),
        span,
    )
}

/// Give every unbound reference in a future output the alias's object lifetime. A future that captures loans uses
/// `'future`; an owned future can expose a reference only when it is static.
fn bind_output_references(ty: &mut ast::Ty, name: &str, span: Span) {
    match &mut ty.kind {
        ast::TyKind::Ref(region, referent) => {
            if region.is_none() {
                *region = Some(lifetime(name, span));
            }
            bind_output_references(&mut referent.ty, name, span);
        }
        ast::TyKind::Tup(elements) => {
            for element in elements {
                bind_output_references(element, name, span);
            }
        }
        ast::TyKind::Slice(element) | ast::TyKind::Paren(element) => {
            bind_output_references(element, name, span);
        }
        ast::TyKind::Path(_, path) => {
            for segment in &mut path.segments {
                let Some(arguments) = &mut segment.args else {
                    continue;
                };
                let ast::GenericArgs::AngleBracketed(arguments) = arguments.as_mut() else {
                    continue;
                };
                for argument in &mut arguments.args {
                    if let ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty)) = argument {
                        bind_output_references(ty, name, span);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Identify an explicit input loan from its exact AST carrier, including text, slices and nominal references.
pub(crate) fn borrowed_parameter(ty: &PlanType) -> bool {
    matches!(declarations::ty(ty, rustc_span::DUMMY_SP).kind, ast::TyKind::Ref(..))
}

/// Count every reference input in the constructor's exact native declaration, including borrowed text and slices.
pub(crate) fn borrowed_captures(function: &Function) -> usize {
    function
        .parameters
        .iter()
        .filter(|parameter| borrowed_parameter(&parameter.ty))
        .count()
}

/// Whether a synchronous constructor or forwarding function returns a future carrying an input loan.
fn borrows_future_input(function: &Function) -> bool {
    !function.is_async && matches!(function.return_type, PlanType::Future(_)) && borrowed_captures(function) != 0
}

/// Recognize a callback reference whose future carries its environment's lifetime.
fn scoped_callback(ty: &PlanType) -> Option<&[PlanType]> {
    match ty {
        PlanType::BorrowingClosureRef(signature) if matches!(signature.last(), Some(PlanType::Future(_))) => {
            Some(signature)
        }
        _ => None,
    }
}

/// A pointer to a borrowing constructor needs a late-bound lifetime shared by its inputs and result.
fn uses_one_input_scope(function: &Function) -> bool {
    borrows_future_input(function)
        && function
            .parameters
            .iter()
            .all(|parameter| scoped_callback(&parameter.ty).is_none())
}

/// Identify the standard Loaf's checked forwarding shim. The native enqueue signature proves the storage's
/// outlives requirement before accepting the boxed invocation.
pub(crate) fn scoped_queue_output(function: &Function) -> Option<&PlanType> {
    if function.is_async || function.return_type != PlanType::Bool || !function.name.contains(ASYNC_ITER_QUEUE_CALLBACK)
    {
        return None;
    }
    let [queue, invocation] = function.parameters.as_slice() else {
        return None;
    };
    let PlanType::Future(outputs) = &invocation.ty else {
        return None;
    };
    let [output] = outputs.as_slice() else { return None };
    if !matches!(queue.ty, PlanType::ModelMutRef(..)) {
        return None;
    }
    let mut calls = function.blocks.iter().filter_map(|block| match &block.terminator.kind {
        TerminatorKind::Call(callee, ..) => Some(&callee.kind),
        _ => None,
    });
    match (calls.next(), calls.next()) {
        (Some(CalleeKind::Instantiated(path, types)), None)
            if path == callback_queue::ENQUEUE
                && matches!(types.as_slice(), [result, future] if result == output && future == &invocation.ty) =>
        {
            Some(output)
        }
        _ => None,
    }
}

/// Spell the exclusive queue loan with the same scope as the invocation it stores.
fn queue_parameter(output: &PlanType, span: Span) -> Box<ast::Ty> {
    let mut queue = path(&callback_queue::TYPE.split("::").collect::<Vec<_>>(), span);
    if let Some(segment) = queue.segments.last_mut() {
        segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: thin_vec![
                ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(lifetime("'future", span))),
                ast::AngleBracketedArg::Arg(ast::GenericArg::Type(declarations::ty(output, span))),
            ],
        })));
    }
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Ref(
            None,
            ast::MutTy {
                ty: crate::ast_build::path_ty(queue, span),
                mutbl: ast::Mutability::Mut,
            },
        ),
        span,
        tokens: None,
    })
}

/// Give borrowed inputs independent lifetimes. A deferred constructor or forwarder requires each retained loan to
/// outlive the returned future. A callback's environment outlives the reference to the callable object.
pub(crate) fn constructor_generics(function: &Function, span: Span) -> ast::Generics {
    let mut generics = ast::Generics::default();
    let borrows = borrows_future_input(function);
    if borrows || scoped_queue_output(function).is_some() {
        generics.params.push(lifetime_parameter("'future", Vec::new(), span));
    }
    if uses_one_input_scope(function) {
        return generics;
    }
    for (index, parameter) in function.parameters.iter().enumerate() {
        let mut bounds = Vec::new();
        if borrows && borrowed_parameter(&parameter.ty) {
            bounds.push(ast::GenericBound::Outlives(lifetime("'future", span)));
        }
        let scoped = scoped_callback(&parameter.ty).is_some();
        if !bounds.is_empty() || scoped {
            let capture = format!("'capture_{index}");
            generics.params.push(lifetime_parameter(&capture, bounds, span));
            if scoped {
                let outlives = ast::GenericBound::Outlives(lifetime(&capture, span));
                generics.params.push(lifetime_parameter(
                    &format!("'environment_{index}"),
                    vec![outlives],
                    span,
                ));
            }
        }
    }
    generics
}

/// Preserve a borrowed input's storage and distinguish a callable view from the environment its future retains.
pub(crate) fn constructor_parameter_type(function: &Function, index: usize, span: Span) -> Box<ast::Ty> {
    let parameter = &function.parameters[index].ty;
    if let Some(output) = scoped_queue_output(function) {
        if index == 0 {
            return queue_parameter(output, span);
        }
        if let Some(invocation) = scoped_result_ast(parameter, "'future", span) {
            return invocation;
        }
    }
    let name = format!("'capture_{index}");
    if let Some(signature) = scoped_callback(parameter) {
        return declarations::scoped_callback_input_ast(signature, &name, &format!("'environment_{index}"), span);
    }
    let mut ty = declarations::ty(parameter, span);
    if borrows_future_input(function)
        && let ast::TyKind::Ref(region, _) = &mut ty.kind
    {
        let scope = if uses_one_input_scope(function) {
            "'future"
        } else {
            &name
        };
        *region = Some(lifetime(scope, span));
    }
    ty
}

/// Build one named lifetime without introducing an inferred or erased region into a source declaration.
fn lifetime(name: &str, span: Span) -> ast::Lifetime {
    ast::Lifetime {
        id: ast::DUMMY_NODE_ID,
        ident: Ident::new(Symbol::intern(name), span),
    }
}

/// Declare one lifetime with the exact outlives relationships needed by the future's captured references.
fn lifetime_parameter(name: &str, bounds: Vec<ast::GenericBound>, span: Span) -> ast::GenericParam {
    ast::GenericParam {
        id: ast::DUMMY_NODE_ID,
        ident: Ident::new(Symbol::intern(name), span),
        attrs: ThinVec::new(),
        bounds,
        is_placeholder: false,
        kind: ast::GenericParamKind::Lifetime,
        colon_span: None,
    }
}

/// Bind the future and every direct input loan to the same invocation scope in a callable signature.
pub(crate) fn scope_invocation_ast(
    inputs: &mut [Box<ast::Ty>],
    result: &PlanType,
    span: Span,
) -> Option<(ast::GenericParam, Box<ast::Ty>)> {
    if !inputs.iter().any(|ty| matches!(ty.kind, ast::TyKind::Ref(..))) {
        return None;
    }
    let output = scoped_result_ast(result, INVOCATION_SCOPE, span)?;
    for input in inputs {
        if let ast::TyKind::Ref(region, _) = &mut input.kind {
            *region = Some(lifetime(INVOCATION_SCOPE, span));
        }
    }
    Some((lifetime_parameter(INVOCATION_SCOPE, Vec::new(), span), output))
}

/// Bound a returned future by the inputs it retains, including the receiver of a forwarded async method.
pub(crate) fn constructor_return_type(function: &Function, span: Span) -> Option<Box<ast::Ty>> {
    if !borrows_future_input(function) {
        return None;
    }
    scoped_result_ast(&function.return_type, "'future", span)
}

/// Spell the borrowed future alias with the exact selected lifetime for a deferred callable result.
pub(crate) fn scoped_result_ast(result: &PlanType, scope: &str, span: Span) -> Option<Box<ast::Ty>> {
    let PlanType::Future(outputs) = result else {
        return None;
    };
    let [output] = outputs.as_slice() else {
        return None;
    };
    let name = format!("{}_borrowed", alias_name(output));
    let mut path = ast::Path::from_ident(Ident::new(Symbol::intern(&name), span));
    path.segments[0].args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
        span,
        args: thin_vec![ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(ast::Lifetime {
            id: ast::DUMMY_NODE_ID,
            ident: Ident::new(Symbol::intern(scope), span),
        }))],
    })));
    Some(Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    }))
}

/// Allocate a source-free expression whose node identity rustc assigns after injection.
fn expression(kind: ast::ExprKind, span: Span) -> Box<ast::Expr> {
    Box::new(ast::Expr {
        id: ast::DUMMY_NODE_ID,
        kind,
        span,
        attrs: ThinVec::new(),
        tokens: None,
    })
}

/// Name the exact source or SDK future-producing callee; retained inherent owner arguments belong to its type path.
fn callee_path(callee: &Callee, span: Span) -> Option<ast::Path> {
    let (name, types) = match &callee.kind {
        CalleeKind::Planned(name) => {
            return Some(ast::Path {
                span,
                segments: thin_vec![
                    ast::PathSegment::from_ident(Ident::new(Symbol::intern("crate"), span)),
                    ast::PathSegment::from_ident(Ident::new(Symbol::intern(name), span))
                ],
                tokens: None,
            });
        }
        CalleeKind::External(name) => (name, &[][..]),
        CalleeKind::Instantiated(name, types) => (name, types.as_slice()),
        CalleeKind::FutureMethod(name, types) => (name, types.as_slice()),
        _ => return None,
    };
    let names: Vec<_> = name.split("::").collect();
    let mut path = path(&names, span);
    if !types.is_empty() {
        let position = if matches!(callee.kind, CalleeKind::FutureMethod(..)) {
            path.segments.len().checked_sub(2)?
        } else {
            path.segments.len().checked_sub(1)?
        };
        let segment = path.segments.get_mut(position)?;
        segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: types
                .iter()
                .map(|ty| ast::AngleBracketedArg::Arg(ast::GenericArg::Type(declarations::ty(ty, span))))
                .collect(),
        })));
    }
    Some(path)
}

/// Emit a boxing shim or a checked queue transfer, leaving the native lifetime proof to rustc.
pub(crate) fn declaration_body(function: &Function, span: Span) -> Option<Box<ast::Block>> {
    let scope = scoped_queue_output(function).is_some();
    let callee = if scope {
        path(&callback_queue::ENQUEUE.split("::").collect::<Vec<_>>(), span)
    } else {
        callee_path(function.future_callee.as_ref()?, span)?
    };
    let target = expression(ast::ExprKind::Path(None, callee), span);
    let arguments = function
        .parameters
        .iter()
        .map(|parameter| {
            expression(
                ast::ExprKind::Path(
                    None,
                    ast::Path::from_ident(Ident::new(Symbol::intern(&parameter.name), span)),
                ),
                span,
            )
        })
        .collect();
    let mut future = expression(ast::ExprKind::Call(target, arguments), span);
    if matches!(function.future_callee.as_ref().map(|callee| &callee.kind), Some(CalleeKind::Planned(name))
        if name.starts_with(incan_lang::lang::stdlib::RESTRICTED_COROUTINE_PREFIX))
    {
        let scope = expression(
            ast::ExprKind::Path(
                None,
                path(&["incan_native_runtime", "poll_with_capability_scope"], span),
            ),
            span,
        );
        future = expression(ast::ExprKind::Call(scope, thin_vec![future]), span);
    }
    let output = if scope {
        future
    } else {
        let pin = expression(
            ast::ExprKind::Path(None, path(&["std", "boxed", "Box", "pin"], span)),
            span,
        );
        expression(ast::ExprKind::Call(pin, thin_vec![future]), span)
    };
    Some(Box::new(ast::Block {
        stmts: thin_vec![ast::Stmt {
            id: ast::DUMMY_NODE_ID,
            kind: ast::StmtKind::Expr(output),
            span
        }],
        id: ast::DUMMY_NODE_ID,
        rules: ast::BlockCheckMode::Default,
        span,
        tokens: None,
    }))
}
