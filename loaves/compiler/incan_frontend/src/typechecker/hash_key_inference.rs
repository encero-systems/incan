//! Which type parameters a generic function or method hashes, read from its declaration when it is collected (#1758).
//!
//! The generated program bounds a type parameter by `Eq` and `Hash` when the callable hashes its values: a `dict` or
//! `set` type whose key or element mentions it (in a parameter, the return type, or a local's annotation or inferred
//! type), a set literal element or dict literal key of that type, a dict comprehension key of that type, a `set(...)`
//! call over a collection of it, an index write `d[x] = v` into a dict, a method call such as `s.add(x)` or
//! `d.insert(x, v)` whose first argument is the key or element of a set or dict, or a call that passes it on to a
//! callable that hashes it. A call that binds such a parameter to a type without `Eq` and `Hash` then fails the build.
//! The requirement is part of the callable's signature, so it is inferred at collection: for this module's
//! declarations before any body is checked, and for a source module's public declarations when they are imported, so
//! calls through an import see it too. A compiled library carries it in its exported bounds
//! ([`TypeChecker::export_inferred_hash_key_bounds`]).
//!
//! The inference types the body only as far as its declaration says: parameters, `for` targets, annotated locals and
//! plain assignments over them, and comprehension targets. A use it cannot type is not a requirement, so it never
//! refuses a call the build would accept.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::TypeChecker;
use crate::ast::{
    CallArg, Declaration, DictEntry, Expr, IndexAssignmentStmt, ListEntry, MethodDecl, ParamKind, Pattern, Spanned,
    Statement, TypeParam,
};
use crate::ast_walk::any_expr_in_body;
use crate::symbols::{ResolvedType, SymbolKind, TypeBoundInfo, TypeInfo, resolve_type};
use crate::typechecker::helpers::collection_type_id;
use incan_lang::lang::builtins::{self, BuiltinFnId};
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::surface::types::{self as surface_types, SurfaceTypeId};
use incan_lang::lang::types::collections::CollectionTypeId;

mod body_bounds;
mod operators;
pub(in crate::typechecker) use operators::{comparison_requirement, inferred_operator, operator_requirement_refusal};

/// A generic callable of one module, named the way the module's own calls reach it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(in crate::typechecker) enum HashKeyCallable {
    /// A module-level function.
    Function(String),
    /// A method, by its owner type and name.
    Method {
        /// The declaring type.
        owner: String,
        /// The method name.
        method: String,
    },
}

/// One generic callable's declaration, prepared for the inference.
struct ScanTarget<'a> {
    callable: HashKeyCallable,
    generic_params: &'a [TypeParam],
    trait_params: &'a [TypeParam],
    type_params: Vec<String>,
    params: Vec<(String, ParamKind, ResolvedType)>,
    writable_params: Vec<&'a str>,
    return_type: ResolvedType,
    body: &'a [Spanned<Statement>],
}

impl ScanTarget<'_> {
    /// Visit callable binders first so an explicitly declared method binder shadows its enclosing trait binder.
    fn body_binders(&self) -> impl Iterator<Item = &TypeParam> {
        self.generic_params.iter().chain(
            self.trait_params
                .iter()
                .filter(|owner| !self.generic_params.iter().any(|parameter| parameter.name == owner.name)),
        )
    }
}

/// One source body's restricted inference result. These are transfer facts, not a checked body or durable record key.
struct HashKeyInfluence {
    callable: HashKeyCallable,
    direct: BTreeSet<String>,
    forwards: Vec<HashKeyForward>,
}

/// A source type parameter depends on a particular local callee's type parameter being hashed.
struct HashKeyForward {
    callee: HashKeyCallable,
    callee_parameter: String,
    parameters: Vec<String>,
}

/// Source contributions owned by one collection activation, with the actual number of scanner calls.
#[derive(Default)]
struct HashKeyInfluences {
    rows: Vec<HashKeyInfluence>,
    body_scans: usize,
}

/// Work at the syntax/transfer boundary, counted separately from ordinary local typechecking.
#[derive(Debug, Default)]
struct HashKeyInfluenceCounters {
    body_scans: usize,
    member_visits: usize,
    requirement_visits: usize,
    forwarding_visits: usize,
}

/// Propagate each newly required binder to its readers. Cycles settle because each binder enters the queue once.
/// Scratch borrows the extracted facts and only the closed requirement sets leave this pass.
fn resolve_influences(
    influences: &HashKeyInfluences,
) -> (HashMap<HashKeyCallable, BTreeSet<String>>, HashKeyInfluenceCounters) {
    type Binder<'a> = (&'a HashKeyCallable, &'a str);
    let mut readers: HashMap<Binder<'_>, Vec<Binder<'_>>> = HashMap::new();
    let mut seen: HashSet<Binder<'_>> = HashSet::new();
    let mut pending = VecDeque::new();
    let mut counters = HashKeyInfluenceCounters {
        body_scans: influences.body_scans,
        ..HashKeyInfluenceCounters::default()
    };
    for influence in &influences.rows {
        counters.member_visits += 1;
        for parameter in &influence.direct {
            let binder = (&influence.callable, parameter.as_str());
            if seen.insert(binder) {
                pending.push_back(binder);
            }
        }
        for forward in &influence.forwards {
            readers
                .entry((&forward.callee, forward.callee_parameter.as_str()))
                .or_default()
                .extend(
                    forward
                        .parameters
                        .iter()
                        .map(|parameter| (&influence.callable, parameter.as_str())),
                );
        }
    }
    let mut requirements: HashMap<&HashKeyCallable, BTreeSet<String>> = HashMap::new();
    while let Some(binder @ (callable, parameter)) = pending.pop_front() {
        counters.requirement_visits += 1;
        requirements.entry(callable).or_default().insert(parameter.to_owned());
        if let Some(dependents) = readers.get(&binder) {
            for &dependent in dependents {
                counters.forwarding_visits += 1;
                if seen.insert(dependent) {
                    pending.push_back(dependent);
                }
            }
        }
    }
    (
        requirements
            .into_iter()
            .map(|(callable, parameters)| (callable.clone(), parameters))
            .collect(),
        counters,
    )
}

impl TypeChecker {
    /// Infer the hashed type parameters of every generic function and method in `declarations` and record them by
    /// declaration identity in the checker's hash-key inference state.
    ///
    /// `local` marks the module being checked: its requirements are also kept by name so they can be written into the
    /// exported signatures once checking is done. Runs to a fixed point, because a callable that passes its parameter
    /// to another one hashes it too.
    pub(in crate::typechecker) fn infer_hash_key_type_params(
        &mut self,
        declarations: &[Spanned<Declaration>],
        local: bool,
    ) {
        let targets = self.hash_key_scan_targets(declarations);
        if targets.is_empty() {
            return;
        }
        let (influences, body_bounds) = self.collect_callable_influences(&targets);
        let supplied = body_bounds.into_signature_bounds(self, &targets);
        let (requirements, _) = resolve_influences(&influences);
        let mut ordered = requirements.into_iter().collect::<Vec<_>>();
        ordered.sort();
        for (callable, type_params) in ordered {
            if let Some(identity) = self.hash_key_callable_identity(&callable) {
                self.hash_key_inference
                    .type_params
                    .entry(identity)
                    .or_default()
                    .extend(type_params.iter().cloned());
            }
            if local {
                self.hash_key_inference.local_requirements.push((callable, type_params));
            }
        }
        self.install_callable_signature_bounds(declarations, supplied);
    }

    /// Scan each source body exactly once into local requirements and symbolic transfers. Resolution consumes these
    /// facts without retaining the source body or invoking expression checking.
    fn collect_callable_influences(&self, targets: &[ScanTarget<'_>]) -> (HashKeyInfluences, body_bounds::BodyBounds) {
        let mut influences = HashKeyInfluences::default();
        let mut body_bounds = body_bounds::BodyBounds::new(self, targets);
        for (index, target) in targets.iter().enumerate() {
            influences.rows.push(self.hash_key_influence(
                target,
                targets,
                &mut body_bounds.for_target(self, targets, index),
            ));
            influences.body_scans += 1;
        }
        (influences, body_bounds)
    }

    /// Project the unchanged hash-key inference facts for comparison with the legacy checker.
    #[cfg(test)]
    fn hash_key_influences(&self, targets: &[ScanTarget<'_>]) -> HashKeyInfluences {
        self.collect_callable_influences(targets).0
    }

    /// Collect the generic functions and methods of `declarations` that have a body.
    fn hash_key_scan_targets<'a>(&self, declarations: &'a [Spanned<Declaration>]) -> Vec<ScanTarget<'a>> {
        let mut targets = Vec::new();
        for declaration in declarations {
            match &declaration.node {
                Declaration::Function(function) if !function.type_params.is_empty() => {
                    targets.push(ScanTarget {
                        callable: HashKeyCallable::Function(function.name.clone()),
                        generic_params: &function.type_params,
                        trait_params: &[],
                        type_params: self.hash_key_candidate_type_params(&function.type_params),
                        params: self.hash_key_scan_params(&function.params),
                        writable_params: function
                            .params
                            .iter()
                            .filter(|param| param.node.is_mut)
                            .map(|param| param.node.name.as_str())
                            .collect(),
                        return_type: resolve_type(&function.return_type.node, &self.symbols),
                        body: &function.body,
                    });
                }
                Declaration::Model(model) => self.push_method_targets(&model.name, &model.methods, &[], &mut targets),
                Declaration::Class(class) => self.push_method_targets(&class.name, &class.methods, &[], &mut targets),
                Declaration::Enum(en) => self.push_method_targets(&en.name, &en.methods, &[], &mut targets),
                Declaration::Newtype(newtype) => {
                    self.push_method_targets(&newtype.name, &newtype.methods, &[], &mut targets);
                }
                Declaration::Trait(trait_) => {
                    self.push_method_targets(&trait_.name, &trait_.methods, &trait_.type_params, &mut targets);
                }
                _ => {}
            }
        }
        targets
    }

    /// Add the generic methods with a body of one type to the inference targets.
    fn push_method_targets<'a>(
        &self,
        owner: &str,
        methods: &'a [Spanned<MethodDecl>],
        trait_params: &'a [TypeParam],
        targets: &mut Vec<ScanTarget<'a>>,
    ) {
        for method in methods {
            let Some(body) = method.node.body.as_ref() else {
                continue;
            };
            if method.node.type_params.is_empty() && trait_params.is_empty() {
                continue;
            }
            targets.push(ScanTarget {
                callable: HashKeyCallable::Method {
                    owner: owner.to_string(),
                    method: method.node.name.clone(),
                },
                generic_params: &method.node.type_params,
                trait_params,
                type_params: if self.lookup_semantic_trait_info(owner).is_some() {
                    Vec::new()
                } else {
                    self.hash_key_candidate_type_params(&method.node.type_params)
                },
                params: self.hash_key_scan_params(&method.node.params),
                writable_params: method
                    .node
                    .params
                    .iter()
                    .filter(|param| param.node.is_mut)
                    .map(|param| param.node.name.as_str())
                    .collect(),
                return_type: resolve_type(&method.node.return_type.node, &self.symbols),
                body,
            });
        }
    }

    /// Return the type parameters whose hashing is inferred: those not already bounded by `Eq` and `Hash`.
    ///
    /// A declared bound is checked at every call by the ordinary bound check, so inferring it again would refuse the
    /// same call twice.
    fn hash_key_candidate_type_params(&self, type_params: &[TypeParam]) -> Vec<String> {
        type_params
            .iter()
            .filter(|param| {
                let declared = param
                    .bounds
                    .iter()
                    .filter_map(|bound| self.builtin_derive_bound(&bound.name))
                    .flat_map(|derive| std::iter::once(derive).chain(derives::implied_derives(derive).iter().copied()))
                    .collect::<Vec<_>>();
                !(declared.contains(&DeriveId::Eq) && declared.contains(&DeriveId::Hash))
            })
            .map(|param| param.name.clone())
            .collect()
    }

    /// Resolve declared parameter types without reporting anything: the declaration is checked on its own later.
    fn hash_key_scan_params(&self, params: &[Spanned<crate::ast::Param>]) -> Vec<(String, ParamKind, ResolvedType)> {
        params
            .iter()
            .map(|param| {
                (
                    param.node.name.clone(),
                    param.node.kind,
                    resolve_type(&param.node.ty.node, &self.symbols),
                )
            })
            .collect()
    }

    /// Return the declaration identity a module's own calls resolve a scanned callable to.
    fn hash_key_callable_identity(
        &self,
        callable: &HashKeyCallable,
    ) -> Option<incan_semantics_core::CanonicalSymbolId> {
        match callable {
            HashKeyCallable::Function(name) => {
                let symbol_id = self.symbols.lookup(name)?;
                match &self.symbols.get(symbol_id)?.kind {
                    SymbolKind::Function(_) => self.symbols.identity_of(symbol_id).cloned(),
                    _ => None,
                }
            }
            HashKeyCallable::Method { owner, method } => {
                if let Some(trait_) = self.lookup_semantic_trait_info(owner) {
                    return trait_.methods.get(method)?.identity.clone();
                }
                let methods = match self.lookup_type_info(owner)? {
                    TypeInfo::Model(info) => &info.methods,
                    TypeInfo::Class(info) => &info.methods,
                    TypeInfo::Enum(info) => &info.methods,
                    TypeInfo::Newtype(info) => &info.methods,
                    TypeInfo::Builtin | TypeInfo::TypeAlias => return None,
                };
                methods.get(method)?.identity.clone()
            }
        }
    }

    /// Return the type parameters of `target` its body hashes, and its local forwarding constraints, without revisiting
    /// syntax during propagation.
    fn hash_key_influence(
        &self,
        target: &ScanTarget<'_>,
        targets: &[ScanTarget<'_>],
        body_bounds: &mut body_bounds::BodyScan<'_, '_>,
    ) -> HashKeyInfluence {
        let mut env = target
            .params
            .iter()
            .map(|(name, _, ty)| (name.clone(), ty.clone()))
            .collect::<HashMap<_, _>>();
        self.bind_statement_locals(target.body, &mut env);
        body_bounds.observe_append_copies();
        let mut hashed = Vec::new();
        let mut forwards = Vec::new();

        // ---- A dict or set type whose key or element mentions the type parameter ----
        for ty in env.values().chain(std::iter::once(&target.return_type)) {
            Self::collect_hashed_key_type_params(ty, &target.type_params, &mut hashed);
        }

        // ---- An index write into a dict ----
        let mut index_writes = Vec::new();
        Self::collect_index_writes(target.body, &mut index_writes);
        for write in index_writes {
            if Self::scan_type(&write.object, &env).is_some_and(|ty| Self::is_hashed_collection(&ty)) {
                Self::collect_direct_type_param(Self::scan_type(&write.index, &env), &target.type_params, &mut hashed);
            }
        }

        self.scan_hash_key_expressions(target, targets, &env, &mut hashed, &mut forwards, body_bounds);
        HashKeyInfluence {
            callable: target.callable.clone(),
            direct: hashed.into_iter().collect(),
            forwards,
        }
    }

    /// Retain the expression-level direct uses and forwarding constraints after the restricted local environment is
    /// complete. This walk preserves the original scanner's traversal and its conservative treatment of unknowns.
    #[allow(clippy::too_many_arguments)]
    fn scan_hash_key_expressions(
        &self,
        target: &ScanTarget<'_>,
        targets: &[ScanTarget<'_>],
        env: &HashMap<String, ResolvedType>,
        hashed: &mut Vec<String>,
        forwards: &mut Vec<HashKeyForward>,
        body_bounds: &mut body_bounds::BodyScan<'_, '_>,
    ) {
        let owner = match &target.callable {
            HashKeyCallable::Method { owner, .. } => Some(owner.as_str()),
            HashKeyCallable::Function(_) => None,
        };
        any_expr_in_body(target.body, |expr| {
            body_bounds.observe(expr, env, owner);
            match expr {
                Expr::Call(callee, _, args) => {
                    if let (Expr::Ident(name), [CallArg::Positional(source)]) = (&callee.node, args.as_slice())
                        && collection_type_id(name) == Some(CollectionTypeId::Set)
                        && let Some(item) = Self::scan_type(source, env).as_ref().and_then(Self::scan_item_type)
                    {
                        Self::collect_named_type_params(&item, &target.type_params, hashed);
                    }
                    if let Expr::Ident(name) = &callee.node {
                        self.record_hash_key_forward(
                            &HashKeyCallable::Function(name.clone()),
                            args,
                            env,
                            target,
                            targets,
                            hashed,
                            forwards,
                        );
                    }
                }
                Expr::MethodCall(receiver, method, _, args) => {
                    // `s.add(x)`, `d.insert(x, v)`, `d.get(x)` and the other keyed methods of a set or dict hash
                    // their first argument.
                    if Self::scan_type(receiver, env).is_some_and(|ty| Self::is_hashed_collection(&ty))
                        && let Some(CallArg::Positional(key)) = args.first()
                    {
                        Self::collect_direct_type_param(Self::scan_type(key, env), &target.type_params, hashed);
                    }
                    if let (Expr::SelfExpr, Some(owner)) = (&receiver.node, owner) {
                        let callable = HashKeyCallable::Method {
                            owner: owner.to_string(),
                            method: method.clone(),
                        };
                        self.record_hash_key_forward(&callable, args, env, target, targets, hashed, forwards);
                    }
                }
                Expr::Set(elements) => {
                    for element in elements {
                        Self::collect_direct_type_param(Self::scan_type(element, env), &target.type_params, hashed);
                    }
                }
                Expr::Dict(entries) => {
                    for entry in entries {
                        if let DictEntry::Pair(key, _) = entry {
                            Self::collect_direct_type_param(Self::scan_type(key, env), &target.type_params, hashed);
                        }
                    }
                }
                Expr::DictComp(comp) => {
                    let mut comp_env = env.clone();
                    if let (Pattern::Binding(name) | Pattern::MutBinding(name), Some(item)) = (
                        &comp.pattern.node,
                        Self::scan_type(&comp.iter, env).as_ref().and_then(Self::scan_item_type),
                    ) {
                        comp_env.insert(name.clone(), item);
                    }
                    Self::collect_direct_type_param(Self::scan_type(&comp.key, &comp_env), &target.type_params, hashed);
                }
                _ => {}
            }
            false
        });
    }

    /// Retain how a local call transfers each possible hash requirement. Imported requirements are already final
    /// and contribute directly; unknown arguments and unpacking retain the original restricted-scan behavior.
    #[allow(clippy::too_many_arguments)]
    fn record_hash_key_forward(
        &self,
        callee: &HashKeyCallable,
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
        target: &ScanTarget<'_>,
        targets: &[ScanTarget<'_>],
        hashed: &mut Vec<String>,
        forwards: &mut Vec<HashKeyForward>,
    ) {
        let local = targets.iter().find(|candidate| &candidate.callable == callee);
        let (required, params) = if let Some(scanned) = local {
            let params = scanned.params.clone();
            // Legacy groups requirements by lookup name, even when overload candidates have different explicit
            // bounds. Keep the first candidate's parameter matching, but retain every candidate's possible effects.
            let required = targets
                .iter()
                .filter(|candidate| &candidate.callable == callee)
                .flat_map(|candidate| candidate.type_params.iter().cloned())
                .collect::<BTreeSet<_>>();
            (required, params)
        } else {
            let HashKeyCallable::Function(name) = callee else {
                return;
            };
            let Some(symbol_id) = self.symbols.lookup(name) else {
                return;
            };
            let Some(identity) = self.symbols.identity_of(symbol_id) else {
                return;
            };
            let (Some(required), Some(SymbolKind::Function(info))) = (
                self.hash_key_inference.type_params.get(identity),
                self.symbols.get(symbol_id).map(|symbol| &symbol.kind),
            ) else {
                return;
            };
            let params = info
                .params
                .iter()
                .map(|param| (param.name.clone().unwrap_or_default(), param.kind, param.ty.clone()))
                .collect::<Vec<_>>();
            (required.clone(), params)
        };
        let mut positional = params.iter().filter(|(_, kind, _)| *kind == ParamKind::Normal);
        for arg in args {
            let (param, expr) = match arg {
                CallArg::Positional(expr) => (positional.next(), expr),
                CallArg::Named(name, expr) => (params.iter().find(|(param, _, _)| *param == name.node), expr),
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => return,
            };
            let (Some((_, _, param_ty)), Some(arg_ty)) = (param, Self::scan_type(expr, env)) else {
                continue;
            };
            for required_param in &required {
                let Some(bound) = Self::scan_binding(param_ty, &arg_ty, required_param) else {
                    continue;
                };
                let mut propagated = Vec::new();
                Self::collect_named_type_params(&bound, &target.type_params, &mut propagated);
                if local.is_some() {
                    forwards.push(HashKeyForward {
                        callee: callee.clone(),
                        callee_parameter: required_param.clone(),
                        parameters: propagated,
                    });
                } else {
                    hashed.extend(propagated);
                }
            }
        }
    }

    /// Bind `for` targets, annotated locals and plain assignments whose value the scan can type, in source order, into
    /// `env`.
    ///
    /// An annotated local takes its annotation's type, resolved without reporting anything: the body is checked on its
    /// own later.
    fn bind_statement_locals(&self, body: &[Spanned<Statement>], env: &mut HashMap<String, ResolvedType>) {
        for statement in body {
            match &statement.node {
                Statement::Assignment(assignment) => {
                    let declared = match &assignment.ty {
                        Some(annotation) => Some(resolve_type(&annotation.node, &self.symbols)),
                        None => Self::scan_type(&assignment.value, env),
                    };
                    if let Some(ty) = declared {
                        env.entry(assignment.name.clone()).or_insert(ty);
                    }
                }
                Statement::For(for_stmt) => {
                    if let (Pattern::Binding(name) | Pattern::MutBinding(name), Some(item)) = (
                        &for_stmt.pattern.node,
                        Self::scan_type(&for_stmt.iter, env)
                            .as_ref()
                            .and_then(Self::scan_item_type),
                    ) {
                        env.entry(name.clone()).or_insert(item);
                    }
                    self.bind_statement_locals(&for_stmt.body, env);
                }
                Statement::If(if_stmt) => {
                    self.bind_statement_locals(&if_stmt.then_body, env);
                    for (_, branch) in &if_stmt.elif_branches {
                        self.bind_statement_locals(branch, env);
                    }
                    if let Some(else_body) = &if_stmt.else_body {
                        self.bind_statement_locals(else_body, env);
                    }
                }
                Statement::While(while_stmt) => self.bind_statement_locals(&while_stmt.body, env),
                Statement::Loop(loop_stmt) => self.bind_statement_locals(&loop_stmt.body, env),
                Statement::Unsafe(unsafe_stmt) => self.bind_statement_locals(&unsafe_stmt.body, env),
                _ => {}
            }
        }
    }

    /// Collect the index writes `object[index] = value` of `body`, in its nested statement blocks too.
    fn collect_index_writes<'a>(body: &'a [Spanned<Statement>], out: &mut Vec<&'a IndexAssignmentStmt>) {
        for statement in body {
            match &statement.node {
                Statement::IndexAssignment(write) => out.push(write),
                Statement::For(for_stmt) => Self::collect_index_writes(&for_stmt.body, out),
                Statement::If(if_stmt) => {
                    Self::collect_index_writes(&if_stmt.then_body, out);
                    for (_, branch) in &if_stmt.elif_branches {
                        Self::collect_index_writes(branch, out);
                    }
                    if let Some(else_body) = &if_stmt.else_body {
                        Self::collect_index_writes(else_body, out);
                    }
                }
                Statement::While(while_stmt) => Self::collect_index_writes(&while_stmt.body, out),
                Statement::Loop(loop_stmt) => Self::collect_index_writes(&loop_stmt.body, out),
                Statement::Unsafe(unsafe_stmt) => Self::collect_index_writes(&unsafe_stmt.body, out),
                _ => {}
            }
        }
    }

    /// Whether a scanned type is a hashed collection, a `set` or a `dict`, whatever its key or element type.
    fn is_hashed_collection(ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Generic(name, _) => {
                matches!(
                    collection_type_id(name),
                    Some(CollectionTypeId::Set | CollectionTypeId::Dict)
                ) || surface_types::from_str(name) == Some(SurfaceTypeId::HashMap)
            }
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => Self::is_hashed_collection(inner),
            _ => false,
        }
    }

    /// Add the type parameters a type hashes: every one mentioned by the key of a `dict` (or `HashMap`) or the element
    /// of a `set` anywhere inside it. A frozen collection is a static slice that hashes nothing, but it may hold a
    /// type that does.
    fn collect_hashed_key_type_params(ty: &ResolvedType, type_params: &[String], hashed: &mut Vec<String>) {
        match ty {
            ResolvedType::Generic(name, args) => {
                let hashes_first = matches!(
                    collection_type_id(name),
                    Some(CollectionTypeId::Set | CollectionTypeId::Dict)
                ) || surface_types::from_str(name) == Some(SurfaceTypeId::HashMap);
                if hashes_first && let Some(key) = args.first() {
                    Self::collect_named_type_params(key, type_params, hashed);
                }
                for arg in args {
                    Self::collect_hashed_key_type_params(arg, type_params, hashed);
                }
            }
            ResolvedType::FrozenDict(key, value) => {
                Self::collect_hashed_key_type_params(key, type_params, hashed);
                Self::collect_hashed_key_type_params(value, type_params, hashed);
            }
            ResolvedType::Tuple(items) => {
                for item in items {
                    Self::collect_hashed_key_type_params(item, type_params, hashed);
                }
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => {
                Self::collect_hashed_key_type_params(inner, type_params, hashed);
            }
            ResolvedType::Function(params, ret) => {
                for param in params {
                    Self::collect_hashed_key_type_params(&param.ty, type_params, hashed);
                }
                Self::collect_hashed_key_type_params(ret, type_params, hashed);
            }
            _ => {}
        }
    }

    /// Type an expression as far as the declaration says: a known name, an element of one, a list or set built from
    /// one, or an empty `dict`/`set` whose key or element is not known yet.
    fn scan_type(expr: &Spanned<Expr>, env: &HashMap<String, ResolvedType>) -> Option<ResolvedType> {
        match &expr.node {
            Expr::Ident(name) => env.get(name).cloned(),
            Expr::Paren(inner) => Self::scan_type(inner, env),
            Expr::Binary(
                left,
                crate::ast::BinaryOp::Add | crate::ast::BinaryOp::Sub | crate::ast::BinaryOp::Mul,
                right,
            ) => {
                let left = Self::scan_type(left, env)?;
                (Some(&left) == Self::scan_type(right, env).as_ref()).then_some(left)
            }
            Expr::Index(base, _) => {
                let base_ty = Self::scan_type(base, env)?;
                match &base_ty {
                    ResolvedType::Generic(name, args) if collection_type_id(name) == Some(CollectionTypeId::Dict) => {
                        args.get(1).cloned()
                    }
                    _ => Self::scan_item_type(&base_ty),
                }
            }
            Expr::List(entries) => match entries.first() {
                Some(ListEntry::Element(first)) => Some(ResolvedType::Generic(
                    "List".to_string(),
                    vec![Self::scan_type(first, env)?],
                )),
                _ => None,
            },
            Expr::Dict(entries) if entries.is_empty() => Some(ResolvedType::Generic(
                "Dict".to_string(),
                vec![ResolvedType::Unknown, ResolvedType::Unknown],
            )),
            Expr::Set(elements) => Some(ResolvedType::Generic(
                "Set".to_string(),
                vec![
                    elements
                        .first()
                        .and_then(|first| Self::scan_type(first, env))
                        .unwrap_or(ResolvedType::Unknown),
                ],
            )),
            Expr::Call(callee, _, args) if args.is_empty() => {
                let Expr::Ident(name) = &callee.node else {
                    return None;
                };
                match collection_type_id(name) {
                    Some(CollectionTypeId::Set) => {
                        Some(ResolvedType::Generic("Set".to_string(), vec![ResolvedType::Unknown]))
                    }
                    Some(CollectionTypeId::Dict) => Some(ResolvedType::Generic(
                        "Dict".to_string(),
                        vec![ResolvedType::Unknown, ResolvedType::Unknown],
                    )),
                    _ => None,
                }
            }
            Expr::Call(callee, _, args) => {
                let (Expr::Ident(name), [CallArg::Positional(source)]) = (&callee.node, args.as_slice()) else {
                    return None;
                };
                let item = Self::scan_type(source, env).as_ref().and_then(Self::scan_item_type)?;
                match collection_type_id(name) {
                    Some(CollectionTypeId::List) => Some(ResolvedType::Generic("List".to_string(), vec![item])),
                    Some(CollectionTypeId::Set) => Some(ResolvedType::Generic("Set".to_string(), vec![item])),
                    _ if builtins::from_str(name) == Some(BuiltinFnId::Sorted) => {
                        Some(ResolvedType::Generic("List".to_string(), vec![item]))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Return the element type iterating a collection type yields: an element, or a dict's key.
    fn scan_item_type(ty: &ResolvedType) -> Option<ResolvedType> {
        match ty {
            ResolvedType::Generic(name, args) => {
                let iterable = matches!(
                    collection_type_id(name),
                    Some(
                        CollectionTypeId::List
                            | CollectionTypeId::Set
                            | CollectionTypeId::Dict
                            | CollectionTypeId::FrozenList
                            | CollectionTypeId::FrozenSet
                            | CollectionTypeId::FrozenDict
                    )
                ) || surface_types::from_str(name) == Some(SurfaceTypeId::Vec);
                iterable.then(|| args.first().cloned()).flatten()
            }
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => Some(inner.as_ref().clone()),
            ResolvedType::FrozenDict(key, _) => Some(key.as_ref().clone()),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => Self::scan_item_type(inner),
            _ => None,
        }
    }

    /// Find what `arg_ty` binds type parameter `name` to, by matching it against `param_ty`.
    fn scan_binding(param_ty: &ResolvedType, arg_ty: &ResolvedType, name: &str) -> Option<ResolvedType> {
        match (param_ty, arg_ty) {
            (ResolvedType::TypeVar(param) | ResolvedType::Named(param), _) if param == name => Some(arg_ty.clone()),
            (ResolvedType::Generic(param_name, params), ResolvedType::Generic(arg_name, args))
                if (param_name == arg_name
                    || collection_type_id(param_name).is_some_and(|id| collection_type_id(arg_name) == Some(id)))
                    && params.len() == args.len() =>
            {
                params
                    .iter()
                    .zip(args)
                    .find_map(|(param, arg)| Self::scan_binding(param, arg, name))
            }
            (ResolvedType::Tuple(params), ResolvedType::Tuple(args)) if params.len() == args.len() => params
                .iter()
                .zip(args)
                .find_map(|(param, arg)| Self::scan_binding(param, arg, name)),
            (ResolvedType::FrozenList(param), ResolvedType::FrozenList(arg))
            | (ResolvedType::FrozenSet(param), ResolvedType::FrozenSet(arg)) => Self::scan_binding(param, arg, name),
            _ => None,
        }
    }

    /// Add a type parameter the expression's type is directly, as a literal element or key hashes it.
    fn collect_direct_type_param(ty: Option<ResolvedType>, type_params: &[String], hashed: &mut Vec<String>) {
        if let Some(ResolvedType::TypeVar(name) | ResolvedType::Named(name)) = ty
            && type_params.contains(&name)
            && !hashed.contains(&name)
        {
            hashed.push(name);
        }
    }

    /// Write this module's inferred requirements into its callables' signatures as `Eq` and `Hash` bounds.
    ///
    /// Runs once the module is checked, so the bounds do not change how the module itself is checked; they reach the
    /// exported signature a compiled library publishes, where a consumer's ordinary bound check applies them. A bound
    /// is written only while its bare name reaches the builtin trait: a module that imports another `Eq` or `Hash`
    /// would otherwise publish a requirement on that unrelated trait.
    pub(in crate::typechecker) fn export_inferred_hash_key_bounds(&mut self) {
        let requirements = std::mem::take(&mut self.hash_key_inference.local_requirements);
        if requirements.is_empty() {
            return;
        }
        let mut bounds = Vec::new();
        for derive in [DeriveId::Eq, DeriveId::Hash] {
            let name = derives::as_str(derive);
            if self.builtin_derive_bound(name) != Some(derive) {
                continue;
            }
            bounds.push(TypeBoundInfo {
                name: self.resolve_generic_bound_name(name, crate::ast::Span::default()),
                source_name: self.trait_bound_source_name(name),
                type_args: Vec::new(),
                module_path: self.trait_bound_module_path(name),
                implementation_type_params: Vec::new(),
                inferred: true,
            });
        }
        if bounds.is_empty() {
            return;
        }
        for (callable, type_params) in requirements {
            match &callable {
                HashKeyCallable::Function(name) => {
                    let Some(symbol_id) = self.symbols.lookup(name) else {
                        continue;
                    };
                    if let Some(symbol) = self.symbols.get_mut(symbol_id)
                        && let SymbolKind::Function(info) = &mut symbol.kind
                    {
                        let added = Self::add_inferred_bounds(
                            &mut info.type_param_bounds,
                            &mut info.type_param_bound_details,
                            &type_params,
                            &bounds,
                        );
                        self.hash_key_inference.function_bounds.insert(name.clone(), added);
                    }
                }
                HashKeyCallable::Method { owner, method } => {
                    let Some(symbol_id) = self.symbols.lookup(owner) else {
                        continue;
                    };
                    let Some(symbol) = self.symbols.get_mut(symbol_id) else {
                        continue;
                    };
                    let (methods, method_overloads) = match &mut symbol.kind {
                        SymbolKind::Type(TypeInfo::Model(info)) => (&mut info.methods, &mut info.method_overloads),
                        SymbolKind::Type(TypeInfo::Class(info)) => (&mut info.methods, &mut info.method_overloads),
                        SymbolKind::Type(TypeInfo::Enum(info)) => (&mut info.methods, &mut info.method_overloads),
                        SymbolKind::Type(TypeInfo::Newtype(info)) => (&mut info.methods, &mut info.method_overloads),
                        _ => continue,
                    };
                    // A method's export reads its checked signature, which is its entry in the overload record; a
                    // name with several overloads is left alone, since the inference cannot tell them apart.
                    let checked = method_overloads
                        .get_mut(method)
                        .filter(|overloads| overloads.len() == 1)
                        .into_iter()
                        .flatten()
                        .chain(methods.get_mut(method));
                    for info in checked {
                        let _ = Self::add_inferred_bounds(
                            &mut info.type_param_bounds,
                            &mut info.type_param_bound_details,
                            &type_params,
                            &bounds,
                        );
                    }
                }
            }
        }
    }

    /// Add each bound a type parameter does not already carry, in both bound records, and return the added bounds by
    /// type parameter.
    fn add_inferred_bounds(
        names: &mut HashMap<String, Vec<String>>,
        details: &mut HashMap<String, Vec<TypeBoundInfo>>,
        type_params: &BTreeSet<String>,
        bounds: &[TypeBoundInfo],
    ) -> HashMap<String, Vec<TypeBoundInfo>> {
        let mut added = HashMap::new();
        for type_param in type_params {
            let param_details = details.entry(type_param.clone()).or_default();
            let param_names = names.entry(type_param.clone()).or_default();
            for bound in bounds {
                if !param_details.iter().any(|existing| existing.name == bound.name) {
                    param_details.push(bound.clone());
                    added
                        .entry(type_param.clone())
                        .or_insert_with(Vec::new)
                        .push(bound.clone());
                }
                if !param_names.contains(&bound.name) {
                    param_names.push(bound.name.clone());
                }
            }
        }
        added
    }

    /// Return the `Eq` and `Hash` bounds inferred for a type parameter of a module-level function of the checked
    /// module, which its declaration does not spell (#1758).
    ///
    /// A function's library export reads its declared bounds from source, so it adds these to publish the whole
    /// requirement; a method's export already reads them from its checked signature.
    pub(crate) fn inferred_type_param_bounds(&self, function: &str, type_param: &str) -> &[TypeBoundInfo] {
        self.hash_key_inference
            .function_bounds
            .get(function)
            .and_then(|by_param| by_param.get(type_param))
            .map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod legacy_baseline;
