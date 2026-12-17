//! User-defined function and method decorators and decorator callables.

use super::{
    BodyIrDecoratorApplication, BodyIrDecoratorStaticReceiver, CallArg, DecoratedFunctionBindingInfo,
    DecoratedMethodBindingInfo, DecoratedMethodReceiver, Decorator, DecoratorArg, DecoratorArgValue, Expr,
    FunctionDecl, FunctionInfo, HashMap, ImportPath, MethodDecl, MethodInfo, ResolvedType, SemanticSourceTargetKind,
    Span, Spanned, Symbol, SymbolKind, SymbolTable, TypeChecker, TypeInfo, VariableInfo, errors,
    function_info_callable_type, method_info_callable_type, substitute_resolved_type,
};
use crate::typechecker::type_info::MethodReadDecorator;

impl TypeChecker {
    /// Apply RFC 036 user-defined decorators to a top-level function binding after its body has been checked.
    ///
    /// The undecorated function is already present in the module symbol table from collection. Each user-defined
    /// decorator is checked as `decorator(current_binding)`, bottom-up, and the module-visible binding is then replaced
    /// with the resulting type as an ordinary immutable value.
    pub(super) fn apply_user_defined_function_decorators(&mut self, func: &FunctionDecl, span: Span) {
        if !func
            .decorators
            .iter()
            .any(|decorator| self.is_user_defined_decorator_candidate(&decorator.node))
        {
            return;
        }

        let Some(original_function_info) = self.function_info_for_declaration_span(&func.name, span) else {
            return;
        };
        let original_ty = function_info_callable_type(&original_function_info);

        let mut binding_ty = original_ty.clone();
        for decorator in func.decorators.iter().rev() {
            if self.is_user_defined_decorator_candidate(&decorator.node) {
                let decorator_input_ty = binding_ty.clone();
                binding_ty = self.apply_user_defined_decorator(decorator, binding_ty, &func.name);
                if original_function_info.is_async {
                    self.retain_async_decorator_runtime_bindings(decorator.span, &decorator_input_ty);
                }
            }
        }

        let binding = DecoratedFunctionBindingInfo {
            ty: binding_ty.clone(),
            original_ty,
            type_params: original_function_info.type_params.clone(),
            type_param_bounds: original_function_info.type_param_bounds.clone(),
            type_param_bound_details: original_function_info.type_param_bound_details.clone(),
            is_async: original_function_info.is_async,
        };
        self.type_info
            .declarations
            .decorated_function_bindings_by_span
            .insert(span, binding);

        if let Some(symbol_id) = self.symbols.lookup(&func.name)
            && let Some(symbol) = self.symbols.get_mut(symbol_id)
        {
            match &mut symbol.kind {
                SymbolKind::Function(_) => {
                    symbol.kind = SymbolKind::Variable(VariableInfo {
                        ty: binding_ty,
                        is_mutable: false,
                        is_used: false,
                    });
                    symbol.span = span;
                }
                SymbolKind::FunctionOverloads(overloads) => {
                    if let Some(overload) = overloads.iter_mut().find(|overload| overload.span == span)
                        && let ResolvedType::Function(params, ret) = binding_ty
                    {
                        overload.info.result_dependency = Default::default();
                        overload.info.params = params;
                        overload.info.return_type = *ret;
                    }
                    self.type_info
                        .declarations
                        .function_overloads
                        .insert(func.name.clone(), overloads.clone());
                }
                _ => {}
            }
        }
    }

    /// Rewrite retained generic decorator instantiation facts from an async declaration's logical callable type to
    /// the synchronous runtime constructor type that actually crosses the Body IR decorator boundary.
    ///
    /// Source checking intentionally models `async def f() -> T` as `() -> T` plus an async declaration fact. The
    /// decorator initializer instead passes the concrete callable value, whose invocation constructs
    /// `Awaitable[T]`. Only retained lowering metadata is rewritten here; the visible source binding keeps its
    /// logical signature and async call behavior.
    fn retain_async_decorator_runtime_bindings(&mut self, span: Span, logical_callable: &ResolvedType) {
        let ResolvedType::Function(params, result) = logical_callable else {
            return;
        };
        let runtime_callable = ResolvedType::Function(
            params.clone(),
            Box::new(ResolvedType::Generic("Awaitable".to_string(), vec![(**result).clone()])),
        );
        let Some(application) = self
            .type_info
            .declarations
            .body_ir_decorator_applications
            .get_mut(&span)
        else {
            return;
        };
        for binding in application.type_bindings.values_mut() {
            if binding == logical_callable {
                *binding = runtime_callable.clone();
            }
        }
        for argument in &mut application.factory_type_args {
            if argument == logical_callable {
                *argument = runtime_callable.clone();
            }
        }
    }

    /// Return the function candidate declared at `span`, preserving same-name overload identity.
    pub(super) fn function_info_for_declaration_span(&self, name: &str, span: Span) -> Option<FunctionInfo> {
        let symbol = self.lookup_symbol(name)?;
        match &symbol.kind {
            SymbolKind::Function(info) => Some(info.clone()),
            SymbolKind::FunctionOverloads(overloads) => overloads
                .iter()
                .find(|overload| overload.span == span)
                .map(|overload| overload.info.clone()),
            _ => None,
        }
    }

    /// Apply RFC 036 user-defined decorators to a method table entry when the current method representation can store
    /// the resulting callable signature.
    pub(super) fn apply_user_defined_method_decorators(&mut self, method: &MethodDecl, owner: &str) {
        if !method
            .decorators
            .iter()
            .any(|decorator| self.is_user_defined_decorator_candidate(&decorator.node))
        {
            return;
        }

        let Some(mut method_info) = self.lookup_method_info_for_update(owner, &method.name) else {
            return;
        };
        let receiver = method
            .receiver
            .map(|receiver| DecoratedMethodReceiver::new(owner, Some(receiver)));
        let original_binding_ty = method_info_callable_type(
            &method_info,
            receiver.as_ref().map(DecoratedMethodReceiver::surface_param),
        );
        let mut binding_ty = original_binding_ty.clone();
        let mut applied = Vec::<MethodReadDecorator>::new();
        let mut legacy = false;
        for decorator in method.decorators.iter().rev() {
            if !self.is_user_defined_decorator_candidate(&decorator.node) {
                continue;
            }
            let display = Self::decorator_display(&decorator.node);
            let callable = self.decorator_callable_type(decorator, &display);
            if method.receiver == Some(crate::ast::Receiver::Immutable)
                && !decorator.node.is_call
                && Self::whole_callable_wrapper(&callable)
                && !legacy
            {
                let input = applied.last().map_or_else(
                    || ResolvedType::Function(method_info.params.clone(), Box::new(method_info.return_type.clone())),
                    |last| last.result.clone(),
                );
                let result = self.apply_decorator_callable(&display, callable, input, &method.name, decorator.span);
                let Some(application) = self
                    .type_info
                    .declarations
                    .body_ir_decorator_applications
                    .remove(&decorator.span)
                else {
                    return;
                };
                let Some(target) = self
                    .type_info
                    .resolved_identity(decorator.span)
                    .filter(|target| target.kind == SemanticSourceTargetKind::Function)
                    .cloned()
                else {
                    self.errors.push(crate::diagnostics::CompileError::type_error(
                        format!("Method decorator '@{display}' must resolve to a declared generic function"),
                        decorator.span,
                    ));
                    return;
                };
                applied.push(MethodReadDecorator {
                    target,
                    result_dependency: self.decorator_callable_result_dependency,
                    type_arguments: application
                        .factory_type_args
                        .iter()
                        .map(|argument| substitute_resolved_type(argument, &application.type_bindings))
                        .collect(),
                    result,
                });
            } else if applied.is_empty() {
                binding_ty = match &receiver {
                    Some(receiver) => self.apply_user_defined_method_decorator(
                        decorator,
                        callable,
                        binding_ty,
                        &method.name,
                        receiver,
                    ),
                    None => self.apply_decorator_callable(&display, callable, binding_ty, &method.name, decorator.span),
                };
                legacy = true;
            } else {
                self.errors.push(crate::diagnostics::CompileError::type_error(
                    "A method read decorator needs another whole-callable decorator at this position".into(),
                    decorator.span,
                ));
                return;
            }
        }
        if !applied.is_empty()
            && let Some(identity) = method_info.identity
        {
            self.type_info
                .declarations
                .method_read_decorators
                .insert(identity, applied);
            return;
        }

        let ResolvedType::Function(params, ret) = &binding_ty else {
            return;
        };
        let Some(surface_params) = params.get(usize::from(receiver.is_some())..) else {
            return;
        };
        method_info.params = surface_params.to_vec();
        method_info.return_type = ret.as_ref().clone();
        let (original_unbound_ty, unbound_ty) = match receiver {
            Some(receiver) => (
                receiver.with_passing_receiver(original_binding_ty),
                receiver.with_passing_receiver(binding_ty),
            ),
            None => (original_binding_ty, binding_ty),
        };
        self.type_info.declarations.decorated_method_bindings.insert(
            (owner.to_string(), method.name.clone()),
            DecoratedMethodBindingInfo {
                unbound_ty,
                original_unbound_ty,
            },
        );
        self.replace_method_info(owner, &method.name, method_info);
    }

    /// Select a generic decorator of the whole callable whose result has a distinct declared type.
    /// The generic identity spelling remains part of the declaration decorator path.
    fn whole_callable_wrapper(ty: &ResolvedType) -> bool {
        let ResolvedType::Function(parameters, result) = ty else {
            return false;
        };
        matches!(parameters.as_slice(), [parameter] if matches!(parameter.ty, ResolvedType::TypeVar(_))
            && parameter.ty != **result)
    }

    /// Return the method metadata currently visible for an owner and method name.
    pub(super) fn lookup_method_info_for_update(&self, owner: &str, method_name: &str) -> Option<MethodInfo> {
        let symbol_id = self.symbols.lookup(owner)?;
        let symbol = self.symbols.get(symbol_id)?;
        match &symbol.kind {
            SymbolKind::Type(TypeInfo::Model(info)) => info.methods.get(method_name).cloned(),
            SymbolKind::Type(TypeInfo::Class(info)) => info.methods.get(method_name).cloned(),
            SymbolKind::Type(TypeInfo::Newtype(info)) => info.methods.get(method_name).cloned(),
            SymbolKind::Type(TypeInfo::Enum(info)) => info.methods.get(method_name).cloned(),
            SymbolKind::Trait(info) => info.methods.get(method_name).cloned(),
            _ => None,
        }
    }

    /// Replace an owner method entry after decorator application has produced a representable callable type.
    pub(super) fn replace_method_info(&mut self, owner: &str, method_name: &str, method_info: MethodInfo) {
        let Some(symbol_id) = self.symbols.lookup(owner) else {
            return;
        };
        let Some(symbol) = self.symbols.get_mut(symbol_id) else {
            return;
        };
        match &mut symbol.kind {
            SymbolKind::Type(TypeInfo::Model(info)) => {
                info.methods.insert(method_name.to_string(), method_info.clone());
                if let Some(overloads) = info.method_overloads.get_mut(method_name) {
                    *overloads = vec![method_info];
                }
            }
            SymbolKind::Type(TypeInfo::Class(info)) => {
                info.methods.insert(method_name.to_string(), method_info.clone());
                if let Some(overloads) = info.method_overloads.get_mut(method_name) {
                    *overloads = vec![method_info];
                }
            }
            SymbolKind::Type(TypeInfo::Newtype(info)) => {
                info.methods.insert(method_name.to_string(), method_info);
            }
            SymbolKind::Type(TypeInfo::Enum(info)) => {
                info.methods.insert(method_name.to_string(), method_info.clone());
                if let Some(overloads) = info.method_overloads.get_mut(method_name) {
                    *overloads = vec![method_info];
                }
            }
            SymbolKind::Trait(info) => {
                info.methods.insert(method_name.to_string(), method_info);
            }
            _ => {}
        }
    }

    /// Type-check one decorator application against the current decorated binding type.
    pub(super) fn apply_user_defined_decorator(
        &mut self,
        decorator: &Spanned<Decorator>,
        binding_ty: ResolvedType,
        binding_name: &str,
    ) -> ResolvedType {
        let display = Self::decorator_display(&decorator.node);
        let callable_ty = self.decorator_callable_type(decorator, &display);

        self.apply_decorator_callable(&display, callable_ty, binding_ty, binding_name, decorator.span)
    }

    /// Type-check a decorator's path or factory call and return the callable it applies to the declaration.
    pub(in crate::typechecker) fn decorator_callable_type(
        &mut self,
        decorator: &Spanned<Decorator>,
        display: &str,
    ) -> ResolvedType {
        self.decorator_callable_type_params.clear();
        self.decorator_callable_result_dependency = Default::default();
        self.type_info
            .declarations
            .body_ir_decorator_static_receivers
            .remove(&decorator.span);
        if let Some(receiver) = self.body_ir_decorator_receiver(decorator) {
            self.type_info
                .declarations
                .body_ir_decorator_static_receivers
                .insert(decorator.span, receiver);
        }
        if decorator.node.is_call {
            self.check_decorator_factory_expr(decorator, display)
        } else {
            let previous = self.decorator_callable_span.replace(decorator.span);
            let result = self.check_expr(&Self::decorator_path_expr(&decorator.node, decorator.span));
            self.decorator_callable_span = previous;
            result
        }
    }

    /// Type-check a decorator factory expression such as `@logged(label="x")` or `@app.get("/")`.
    pub(super) fn check_decorator_factory_expr(
        &mut self,
        decorator: &Spanned<Decorator>,
        display: &str,
    ) -> ResolvedType {
        let key = decorator.span;
        let selected_receiver = self
            .type_info
            .declarations
            .body_ir_decorator_static_receivers
            .get(&key)
            .cloned();
        self.type_info
            .declarations
            .body_ir_decorator_applications
            .remove(&decorator.span);
        let Some(args) = self.decorator_call_args(decorator, display) else {
            return ResolvedType::Unknown;
        };
        let path = &decorator.node.path.segments;
        let factory_expr = if path.len() >= 2 {
            let base_path = ImportPath {
                parent_levels: decorator.node.path.parent_levels,
                is_absolute: decorator.node.path.is_absolute,
                segments: path[..path.len() - 1].to_vec(),
            };
            let base = Self::decorator_path_expr_from_import_path(&base_path, decorator.span);
            let method = path.last().cloned().unwrap_or_default();
            Spanned::new(
                Expr::MethodCall(Box::new(base), method, decorator.node.type_args.clone(), args),
                decorator.span,
            )
        } else {
            let callee = Self::decorator_path_expr(&decorator.node, decorator.span);
            Spanned::new(
                Expr::Call(Box::new(callee), decorator.node.type_args.clone(), args),
                decorator.span,
            )
        };
        let previous = self.body_ir_decorator_factory_span.replace(decorator.span);
        let result = self.check_expr(&factory_expr);
        self.body_ir_decorator_factory_span = previous;
        let receiver_is_module = selected_receiver
            .as_ref()
            .is_some_and(|receiver| receiver.identity.kind == SemanticSourceTargetKind::Module);
        let receiver_is_selected_static = self
            .type_info
            .resolved_identity(decorator.span)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Method);
        let signature = result.stored_callable_signature().unwrap_or(&result);
        if !matches!(signature, ResolvedType::Function(_, _)) || (!receiver_is_module && !receiver_is_selected_static) {
            self.type_info
                .declarations
                .body_ir_decorator_static_receivers
                .remove(&key);
        }
        self.retain_body_ir_decorator_factory(decorator, &result);
        result
    }

    /// Snapshot a checked module namespace or static receiver used by a qualified decorator expression.
    ///
    /// Decorator paths are represented by one source span, so the selected member identity occupies the ordinary
    /// reference table at that span. This separate fact preserves the receiver category without reconstructing it
    /// from source spelling. Local callable values do not acquire a receiver identity here.
    pub(super) fn body_ir_decorator_receiver(
        &self,
        decorator: &Spanned<Decorator>,
    ) -> Option<BodyIrDecoratorStaticReceiver> {
        let [name, ..] = decorator.node.path.segments.as_slice() else {
            return None;
        };
        if decorator.node.path.segments.len() < 2 {
            return None;
        }
        if let Some(path) = self.module_namespace_path(name) {
            return Some(BodyIrDecoratorStaticReceiver {
                binding_name: name.clone(),
                identity: SymbolTable::module_path_identity(&path)?,
                ty: ResolvedType::Unknown,
            });
        }
        let symbol = self.symbols.lookup(name)?;
        let Symbol {
            kind: SymbolKind::Static(storage),
            ..
        } = self.symbols.get(symbol)?
        else {
            return None;
        };
        Some(BodyIrDecoratorStaticReceiver {
            binding_name: name.clone(),
            identity: self.symbols.identity_of(symbol)?.clone(),
            ty: storage.ty.clone(),
        })
    }

    /// Retain ordered arguments from the factory declaration actually resolved by checking, without changing its
    /// legacy call-site facts. A checked canonical identity admits local factories; an exact source target admits a
    /// qualified module factory whose declaration is outside the caller's lexical symbols. Static receivers retain
    /// their separately authenticated storage fact. Source spelling never manufactures an executable target, and
    /// unbound declaration parameters remain placeholders until decorator validation.
    pub(super) fn retain_body_ir_decorator_factory(&mut self, decorator: &Spanned<Decorator>, result: &ResolvedType) {
        let key = decorator.span;
        let partial_arguments = self
            .type_info
            .declarations
            .body_ir_decorator_applications
            .remove(&key)
            .map(|application| application.factory_type_args);
        if self
            .type_info
            .declarations
            .body_ir_decorator_static_receivers
            .contains_key(&key)
        {
            self.type_info.declarations.body_ir_decorator_applications.insert(
                key,
                BodyIrDecoratorApplication {
                    callable_type: result.clone(),
                    type_bindings: HashMap::new(),
                    factory_type_args: partial_arguments.unwrap_or_default(),
                },
            );
            return;
        }
        let selected_callable = self.type_info.resolved_identity(key).is_some()
            || self
                .type_info
                .source_target(key)
                .is_some_and(|target| target.kind == "function");
        let signature = result.stored_callable_signature().unwrap_or(result);
        if !matches!(signature, ResolvedType::Function(_, _)) || !selected_callable {
            return;
        }
        let arguments = partial_arguments
            .or_else(|| self.type_info.calls.call_site_monomorph_type_args.get(&key).cloned())
            .unwrap_or_default();
        self.type_info.declarations.body_ir_decorator_applications.insert(
            key,
            BodyIrDecoratorApplication {
                callable_type: result.clone(),
                type_bindings: HashMap::new(),
                factory_type_args: arguments,
            },
        );
    }

    /// Apply a callable decorator value to the decorated binding type and return the post-decoration callable type.
    /// Retain the direct decorator's argument order as binders. Body IR closes them with the same bindings it uses
    /// for the callable signature, including any receiver passing mode selected for a method application.
    pub(in crate::typechecker) fn apply_decorator_callable(
        &mut self,
        display: &str,
        callable_ty: ResolvedType,
        binding_ty: ResolvedType,
        binding_name: &str,
        span: Span,
    ) -> ResolvedType {
        let key = span;
        let mut factory_type_args = self
            .type_info
            .declarations
            .body_ir_decorator_applications
            .remove(&key)
            .map(|application| application.factory_type_args)
            .unwrap_or_default();
        self.type_info
            .declarations
            .generic_identity_decorator_applications
            .remove(&span);
        let signature = callable_ty.stored_callable_signature().unwrap_or(&callable_ty);
        let ResolvedType::Function(params, ret) = signature else {
            if !matches!(callable_ty, ResolvedType::Unknown) {
                self.errors.push(if display.contains('(') {
                    errors::decorator_factory_not_callable(display, span)
                } else {
                    errors::decorator_not_callable(display, span)
                });
            }
            return ResolvedType::Unknown;
        };

        let arg_expr = Spanned::new(Expr::Ident(binding_name.to_string()), span);
        let args = vec![CallArg::Positional(arg_expr)];
        let arg_types = vec![binding_ty];
        let mut type_bindings = HashMap::new();
        let error_count = self.errors.len();
        self.validate_callable_arg_bindings(display, params, &args, &arg_types, &mut type_bindings, span);
        if self.errors.len() != error_count {
            return ResolvedType::Unknown;
        }
        let decorator_parameters = std::mem::take(&mut self.decorator_callable_type_params);
        if factory_type_args.is_empty()
            && decorator_parameters
                .iter()
                .all(|parameter| type_bindings.contains_key(parameter))
        {
            factory_type_args = decorator_parameters.into_iter().map(ResolvedType::TypeVar).collect();
        }
        if let [param] = params.as_slice()
            && matches!(param.ty, ResolvedType::TypeVar(_))
            && param.ty == **ret
        {
            self.type_info
                .declarations
                .generic_identity_decorator_applications
                .insert(span);
        }
        let mut retained_callable = None;
        let result_ty = if let [parameter] = params.as_slice()
            && let ResolvedType::Named(binder) | ResolvedType::TypeVar(binder) = &parameter.ty
            && crate::typechecker::signature_projections::demands_argument_projection(ret, binder)
            && let Some(supply) = type_bindings.get(binder)
        {
            let original = self
                .symbols
                .lookup(binding_name)
                .and_then(|id| self.symbols.identity_of(id))
                .cloned();
            self.retain_argument_model_signature(binder, supply, original.as_ref(), &[], span);
            let result = self.close_argument_model_result(ret, &type_bindings, span);
            retained_callable = Some(ResolvedType::Function(
                Self::substitute_callable_params(params, &type_bindings),
                Box::new(result.clone()),
            ));
            result
        } else {
            substitute_resolved_type(ret, &type_bindings)
        };
        let result_signature = result_ty.stored_callable_signature().unwrap_or(&result_ty);
        if !matches!(result_signature, ResolvedType::Function(_, _) | ResolvedType::Unknown) {
            self.errors.push(errors::decorator_result_not_callable(display, span));
            return ResolvedType::Unknown;
        }
        self.type_info.declarations.body_ir_decorator_applications.insert(
            key,
            BodyIrDecoratorApplication {
                callable_type: retained_callable.unwrap_or(callable_ty),
                type_bindings,
                factory_type_args,
            },
        );
        result_signature.clone()
    }

    /// Convert decorator arguments into ordinary call arguments for user-defined decorator factory checking.
    pub(super) fn decorator_call_args(
        &mut self,
        decorator: &Spanned<Decorator>,
        display: &str,
    ) -> Option<Vec<CallArg>> {
        let mut args = Vec::new();
        let mut valid = true;
        for arg in &decorator.node.args {
            match arg {
                DecoratorArg::Positional(expr) => args.push(CallArg::Positional(expr.clone())),
                DecoratorArg::Named(name, DecoratorArgValue::Expr(expr)) => {
                    args.push(CallArg::Named(
                        Spanned::new(name.clone(), Span::default()),
                        expr.clone(),
                    ));
                }
                DecoratorArg::Named(_, DecoratorArgValue::Type(ty)) => {
                    self.errors
                        .push(errors::decorator_type_argument_not_supported(display, ty.span));
                    valid = false;
                }
            }
        }
        valid.then_some(args)
    }

    /// Render a decorator path with a coarse call marker for diagnostics.
    pub(in crate::typechecker) fn decorator_display(decorator: &Decorator) -> String {
        let path = decorator.path.segments.join(".");
        if decorator.is_call {
            if decorator.type_args.is_empty() {
                format!("{path}(...)")
            } else {
                format!("{path}[...](...)")
            }
        } else {
            path
        }
    }

    /// Build an expression from a decorator's path.
    pub(super) fn decorator_path_expr(decorator: &Decorator, span: Span) -> Spanned<Expr> {
        Self::decorator_path_expr_from_import_path(&decorator.path, span)
    }

    /// Build an identifier/field expression from an import-style decorator path.
    pub(super) fn decorator_path_expr_from_import_path(path: &ImportPath, span: Span) -> Spanned<Expr> {
        let mut segments = path.segments.iter();
        let Some(first) = segments.next() else {
            return Spanned::new(Expr::Ident(String::new()), span);
        };
        let mut expr = Spanned::new(Expr::Ident(first.clone()), span);
        for segment in segments {
            expr = Spanned::new(Expr::Field(Box::new(expr), segment.clone()), span);
        }
        expr
    }
}
