//! Callable requirements supplied by generic body operations and by forwarding to project source.

use std::collections::{BTreeSet, HashMap, VecDeque};

use incan_lang::interop::capabilities::{CallableReceiver, callable_receiver};
use incan_lang::lang::operators::OperatorId;
use incan_lang::lang::surface::clone_methods;
use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::CanonicalSymbolId;

use super::operators::{inferred_operator, operator_requirement_bound, scanned_operator};
use super::{HashKeyCallable, ScanTarget, TypeChecker, collection_type_id};
use crate::ast::{BinaryOp, CallArg, Expr, FStringFormat, FStringPart, ImportPath, ParamKind, Spanned, Type};
use crate::symbols::{FunctionInfo, ResolvedType, SymbolKind, TypeBoundInfo, resolve_type};
use crate::typechecker::nominal_type_param_bounds::builtin_bound;
use crate::typechecker::signature_bounds::SignatureBounds;

mod append_copies;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Capability {
    Clone,
    Debug,
    PartialEq,
    PartialOrd,
    Eq,
    Hash,
    Arithmetic(usize),
    SameTypeOperator(&'static str),
    Invoke(CallableReceiver),
}

impl Capability {
    /// Convert a checked builtin trait identity into a capability without changing the order of existing requirements.
    fn from_builtin(id: TraitId) -> Option<Self> {
        match id {
            TraitId::Clone => Some(Self::Clone),
            TraitId::Debug => Some(Self::Debug),
            TraitId::PartialEq => Some(Self::PartialEq),
            TraitId::PartialOrd => Some(Self::PartialOrd),
            TraitId::Eq => Some(Self::Eq),
            TraitId::Hash => Some(Self::Hash),
            _ => None,
        }
    }

    /// Instantiate the retained trait for this caller's binder, independent of its imports.
    fn bound(self, binder: &str, arithmetic: &[TypeBoundInfo]) -> TypeBoundInfo {
        let trait_id = match self {
            Self::Clone => TraitId::Clone,
            Self::Debug => TraitId::Debug,
            Self::PartialEq => TraitId::PartialEq,
            Self::PartialOrd => TraitId::PartialOrd,
            Self::Eq => TraitId::Eq,
            Self::Hash => TraitId::Hash,
            Self::SameTypeOperator(name) => return operator_requirement_bound(name),
            Self::Invoke(access) => {
                let mut bound = builtin_bound(access.requirement());
                bound.inferred = true;
                return bound;
            }
            Self::Arithmetic(index) => {
                let mut bound = arithmetic[index].clone();
                bound.type_args = vec![
                    ResolvedType::TypeVar(binder.to_owned()),
                    ResolvedType::TypeVar(binder.to_owned()),
                ];
                bound.inferred = true;
                return bound;
            }
        };
        let mut bound = builtin_bound(traits::as_str(trait_id));
        bound.module_path = traits::source_module(trait_id).map(|path| path.split('.').map(str::to_owned).collect());
        bound.inferred = true;
        bound
    }
}

/// A binder on a specific source callable in the collection activation.
type Binder = (usize, usize);

/// Source callables and the requirements and transfers collected during the body influence walk.
pub(super) struct BodyBounds {
    local: HashMap<HashKeyCallable, Option<usize>>,
    written: BTreeSet<(Binder, Capability)>,
    direct: BTreeSet<(Binder, Capability)>,
    readers: HashMap<Binder, Vec<Binder>>,
    // Keep an owned prototype for each arithmetic declaration, and propagate only its index across the binder graph.
    arithmetic: Vec<TypeBoundInfo>,
}

impl BodyBounds {
    /// Index source declarations once. A name with several candidates does not select an overload during this scan.
    pub(super) fn new(checker: &TypeChecker, targets: &[ScanTarget<'_>]) -> Self {
        let mut bounds = Self {
            local: HashMap::new(),
            written: BTreeSet::new(),
            direct: BTreeSet::new(),
            readers: HashMap::new(),
            arithmetic: Vec::new(),
        };
        for (index, target) in targets.iter().enumerate() {
            bounds
                .local
                .entry(target.callable.clone())
                .and_modify(|candidate| *candidate = None)
                .or_insert(Some(index));
            for (position, parameter) in target.body_binders().enumerate() {
                for bound in &parameter.bounds {
                    let is_binder = |argument: &Spanned<Type>| matches!(&argument.node, Type::Simple(name) if name == &parameter.name);
                    let homogeneous = match bound.type_args.as_slice() {
                        [] => false,
                        [rhs, output] if is_binder(rhs) && is_binder(output) => true,
                        _ => continue,
                    };
                    let mut identity = builtin_bound(&bound.name);
                    identity.source_name = checker.trait_bound_source_name(&bound.name);
                    identity.module_path = checker.trait_bound_module_path(&bound.name);
                    if homogeneous {
                        identity.type_args = vec![ResolvedType::TypeVar(parameter.name.clone()); 2];
                    }
                    if let Some(capability) = bounds.capability_for_bound(checker, &parameter.name, &identity) {
                        bounds.written.insert(((index, position), capability));
                    } else if identity.type_args.is_empty()
                        && checker.builtin_derive_bound(&bound.name) == Some(incan_lang::lang::derives::DeriveId::Copy)
                    {
                        bounds.written.insert(((index, position), Capability::Clone));
                    }
                }
            }
        }
        bounds
    }

    /// Retain the checked arithmetic declaration once for the graph. The implicit operation takes and returns the
    /// same binder, so heterogeneous bounds remain written obligations.
    fn capability_for_bound(
        &mut self,
        checker: &TypeChecker,
        parameter: &str,
        bound: &TypeBoundInfo,
    ) -> Option<Capability> {
        if let Some(access) = CallableReceiver::from_requirement(&bound.name) {
            return Some(Capability::Invoke(access));
        }
        if bound.type_args.is_empty() {
            if let Some(operator) = inferred_operator(bound) {
                return Some(Self::operator_capability(operator));
            }
            return checker
                .callable_body_bound_trait(bound)
                .and_then(Capability::from_builtin);
        }
        let is_binder = |argument: &ResolvedType| matches!(argument, ResolvedType::Named(name) | ResolvedType::TypeVar(name) if name == parameter);
        let [rhs, output] = bound.type_args.as_slice() else {
            return None;
        };
        if !is_binder(rhs) || !is_binder(output) {
            return None;
        }
        if let Some(index) = self
            .arithmetic
            .iter()
            .position(|existing| checker.type_bound_names_match(existing, bound))
        {
            return Some(Capability::Arithmetic(index));
        }
        checker.callable_arithmetic_bound_operator(bound)?;
        let index = self.arithmetic.len();
        let mut declaration = builtin_bound(TypeChecker::type_bound_source_name(bound));
        declaration.module_path.clone_from(&bound.module_path);
        self.arithmetic.push(declaration);
        Some(Capability::Arithmetic(index))
    }

    /// Keep a deterministic graph key using the same registry spelling as the checked signature.
    fn operator_capability(operator: incan_lang::lang::operators::OperatorId) -> Capability {
        Capability::SameTypeOperator(incan_lang::lang::operators::info_for(operator).spellings[0])
    }

    /// Bind one scan to the callable whose body the influence walker is visiting.
    pub(super) fn for_target<'a, 'source>(
        &'a mut self,
        checker: &'a TypeChecker,
        targets: &'a [ScanTarget<'source>],
        index: usize,
    ) -> BodyScan<'a, 'source> {
        BodyScan {
            bounds: self,
            checker,
            targets,
            index,
        }
    }

    /// Settle each newly discovered binder requirement once, then add only requirements the declaration lacks.
    pub(super) fn into_signature_bounds(
        self,
        checker: &TypeChecker,
        targets: &[ScanTarget<'_>],
    ) -> HashMap<CanonicalSymbolId, SignatureBounds> {
        let mut required = self.direct;
        required.extend(self.written.iter().copied());
        let mut pending = required.iter().copied().collect::<VecDeque<_>>();
        while let Some((binder, capability)) = pending.pop_front() {
            for &reader in self.readers.get(&binder).into_iter().flatten() {
                if required.insert((reader, capability)) {
                    pending.push_back((reader, capability));
                }
            }
        }
        let mut supplied = HashMap::<_, SignatureBounds>::new();
        for ((target, position), capability) in required.difference(&self.written).copied() {
            let target = &targets[target];
            let Some(identity) = checker.hash_key_callable_identity(&target.callable) else {
                continue;
            };
            let Some(parameter) = target.body_binders().nth(position).map(|param| &param.name) else {
                continue;
            };
            if position >= target.generic_params.len() && capability != Capability::Clone {
                continue;
            }
            let bound = capability.bound(parameter, &self.arithmetic);
            if checker
                .callable_signature_bounds
                .get(&identity.declaration_span)
                .is_some_and(|requirements| {
                    requirements.iter().any(|(name, existing)| {
                        name == parameter
                            && checker.type_bound_implies_bound_info(existing, &bound, &HashMap::new(), &HashMap::new())
                    })
                })
            {
                continue;
            }
            supplied.entry(identity).or_default().push((parameter.clone(), bound));
        }
        supplied
    }
}

/// The body influence walk supplies the restricted source types and the current callable's binders.
pub(super) struct BodyScan<'a, 'source> {
    bounds: &'a mut BodyBounds,
    checker: &'a TypeChecker,
    targets: &'a [ScanTarget<'source>],
    index: usize,
}

impl BodyScan<'_, '_> {
    /// Observe operations and calls whose receiver and argument types are available to the influence walk.
    pub(super) fn observe(&mut self, expr: &Expr, env: &HashMap<String, ResolvedType>, owner: Option<&str>) {
        match expr {
            Expr::Binary(_, BinaryOp::In | BinaryOp::NotIn, right) => self.observe_membership(right, env),
            Expr::Binary(left, op, right) => self.observe_operator(left, *op, right, env),
            Expr::Call(callee, explicit, args) => {
                let head = match callee.bracket_callee() {
                    Some(_) if explicit.is_empty() => return,
                    Some((_, head)) => head,
                    None => callee,
                };
                match &head.node {
                    Expr::Ident(name) => self.observe_named_call(name, explicit, args, env),
                    Expr::Field(receiver, method) if !explicit.is_empty() => {
                        self.observe_method(receiver, method, explicit, args, env, owner);
                    }
                    _ => {}
                }
            }
            Expr::MethodCall(receiver, method, explicit, args) => {
                self.observe_method(receiver, method, explicit, args, env, owner);
            }
            Expr::FString(parts) => {
                for part in parts {
                    if let FStringPart::Expr {
                        expr,
                        format: FStringFormat::Debug,
                    } = part
                    {
                        self.require(TypeChecker::scan_type(expr, env).as_ref(), Capability::Debug);
                    }
                }
            }
            Expr::Index(base, _) | Expr::Slice(base, _) => {
                let item = match TypeChecker::scan_type(base, env) {
                    Some(ResolvedType::Generic(name, args)) => match collection_type_id(&name) {
                        Some(incan_lang::lang::types::collections::CollectionTypeId::List) => args.into_iter().next(),
                        Some(incan_lang::lang::types::collections::CollectionTypeId::Dict)
                            if matches!(expr, Expr::Index(..)) =>
                        {
                            args.into_iter().nth(1)
                        }
                        _ => None,
                    },
                    _ => None,
                };
                self.require(item.as_ref(), Capability::Clone);
            }
            _ => {}
        }
    }

    /// Record one implicit operation when both operands are supplied by the same binder.
    fn observe_operator(
        &mut self,
        left: &Spanned<Expr>,
        op: BinaryOp,
        right: &Spanned<Expr>,
        env: &HashMap<String, ResolvedType>,
    ) {
        let Some(operator) = scanned_operator(op) else {
            return;
        };
        let operand_binder = |expr| {
            let ty = TypeChecker::scan_type(expr, env)?;
            let ty = crate::typechecker::helpers::borrowed_value_type(ty);
            self.binder(&ty)
        };
        if let Some(binder) = operand_binder(left)
            && Some(binder) == operand_binder(right)
        {
            let Some(parameter) = self.targets[self.index].generic_params.get(binder.1) else {
                return;
            };
            if !self.checker.operator_has_declared_bound(parameter, op, operator) {
                self.bounds
                    .direct
                    .insert((binder, BodyBounds::operator_capability(operator)));
            }
        }
    }

    /// A list probe compares elements with boolean equality, which the eventual element type supplies.
    fn observe_membership(&mut self, right: &Spanned<Expr>, env: &HashMap<String, ResolvedType>) {
        let Some(ResolvedType::Generic(name, args)) = TypeChecker::scan_type(right, env) else {
            return;
        };
        if collection_type_id(&name) != Some(CollectionTypeId::List) {
            return;
        }
        let Some(binder) = args.first().and_then(|element| self.binder(element)) else {
            return;
        };
        self.bounds
            .direct
            .insert((binder, BodyBounds::operator_capability(OperatorId::In)));
    }

    /// Resolve the declaration behind a named head. A local value keeps call brackets on the value path.
    fn observe_named_call(
        &mut self,
        name: &str,
        explicit: &[Spanned<Type>],
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
    ) {
        if let Some(value) = env.get(name) {
            self.observe_callable_value(name, value);
            return;
        }
        if self.forward_local(&HashKeyCallable::Function(name.to_owned()), explicit, args, env) {
            return;
        }
        if let Some(id) = self.checker.symbols.lookup(name)
            && let Some(identity) = self.checker.symbols.identity_of(id)
            && let Some(symbol) = self.checker.symbols.get(id)
            && let SymbolKind::Function(info) = &symbol.kind
        {
            self.forward_import(identity, info, explicit, args, env);
        }
    }

    /// Record the receiver permission used by a signature-bound invocation on an open type.
    fn observe_callable_value(&mut self, name: &str, ty: &ResolvedType) {
        let Some(binder) = self.binder(ty) else {
            return;
        };
        let target = &self.targets[self.index];
        let parameter = &target.generic_params[binder.1];
        if parameter
            .bounds
            .iter()
            .any(|bound| callable_receiver(&bound.name).is_some())
            || !parameter
                .bounds
                .iter()
                .any(|bound| self.checker.is_written_callable_bound(&bound.name, bound))
        {
            return;
        }
        let access = if target.writable_params.contains(&name) {
            CallableReceiver::Mutable
        } else {
            CallableReceiver::Shared
        };
        self.bounds.direct.insert((binder, Capability::Invoke(access)));
    }

    /// Resolve a source receiver or module before attaching a forwarding edge. A bare generic clone is a direct use.
    fn observe_method(
        &mut self,
        receiver: &Spanned<Expr>,
        method: &str,
        explicit: &[Spanned<Type>],
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
        owner: Option<&str>,
    ) {
        let receiver_ty = TypeChecker::scan_type(receiver, env);
        if clone_methods::from_str(method).is_some() && explicit.is_empty() && args.is_empty() {
            self.require(receiver_ty.as_ref(), Capability::Clone);
        }
        if let Some(ResolvedType::Generic(name, items)) = &receiver_ty
            && (collection_type_id(name) == Some(CollectionTypeId::Generator)
                || name == traits::as_str(TraitId::Iterator))
        {
            use incan_lang::lang::surface::iterator_methods::{IteratorMethodId, from_str};
            match from_str(method) {
                Some(IteratorMethodId::Fold | IteratorMethodId::Reduce) => {
                    if let Some(CallArg::Positional(initial) | CallArg::Named(_, initial)) = args.first() {
                        self.require(TypeChecker::scan_type(initial, env).as_ref(), Capability::Clone);
                    }
                }
                Some(
                    IteratorMethodId::Filter
                    | IteratorMethodId::TakeWhile
                    | IteratorMethodId::SkipWhile
                    | IteratorMethodId::Find,
                ) => {
                    self.require(items.first(), Capability::Clone);
                }
                _ => {}
            }
        }
        let receiver_owner = match (&receiver.node, &receiver_ty) {
            (Expr::SelfExpr, _) => owner,
            (_, Some(ResolvedType::Named(name) | ResolvedType::Generic(name, _))) => Some(name.as_str()),
            _ => None,
        };
        if let Some(owner) = receiver_owner {
            self.forward_local(
                &HashKeyCallable::Method {
                    owner: owner.to_owned(),
                    method: method.to_owned(),
                },
                explicit,
                args,
                env,
            );
        } else if let Expr::Ident(module) = &receiver.node
            && let Some(path) = self.checker.module_path_for_imported_name(module)
        {
            let path = ImportPath::simple(path);
            if let Some(identity) = self.checker.dependency_member_identity(&path, method)
                && let Some(SymbolKind::Function(info)) = self.checker.dependency_member_symbol_for_path(&path, method)
            {
                self.forward_import(&identity, &info, explicit, args, env);
            }
        }
    }

    /// Record a direct operation on one of this callable's binders.
    fn require(&mut self, ty: Option<&ResolvedType>, capability: Capability) {
        if let Some(binder) = ty.and_then(|ty| self.binder(ty)) {
            self.bounds.direct.insert((binder, capability));
        }
    }

    /// Match a rigid type variable from the source environment to its declaration position.
    fn binder(&self, ty: &ResolvedType) -> Option<Binder> {
        let (ResolvedType::Named(name) | ResolvedType::TypeVar(name)) = ty else {
            return None;
        };
        self.targets[self.index]
            .body_binders()
            .position(|param| &param.name == name)
            .map(|position| (self.index, position))
    }

    /// Retain the transfer to a single local declaration, including type arguments without value parameters.
    fn forward_local(
        &mut self,
        callee: &HashKeyCallable,
        explicit: &[Spanned<Type>],
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
    ) -> bool {
        let Some(candidate) = self.bounds.local.get(callee).copied() else {
            return false;
        };
        if let Some(callee) = candidate {
            let target = &self.targets[callee];
            let params = || {
                target
                    .params
                    .iter()
                    .map(|(name, kind, ty)| (Some(name.as_str()), *kind, ty))
            };
            for (position, parameter) in target.generic_params.iter().enumerate() {
                if let Some(reader) = self.forwarded_binder(&parameter.name, position, explicit, args, env, params()) {
                    self.bounds.readers.entry((callee, position)).or_default().push(reader);
                }
            }
        }
        true
    }

    /// Forward source obligations within this project. Compiled signatures also retain implicit operator
    /// requirements, which describe the concrete operation of the forwarded type argument.
    fn forward_import(
        &mut self,
        identity: &CanonicalSymbolId,
        info: &FunctionInfo,
        explicit: &[Spanned<Type>],
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
    ) {
        let project_source = self.checker.callable_source_is_in_current_project(identity);
        let params = || {
            info.params
                .iter()
                .map(|param| (param.name.as_deref(), param.kind, &param.ty))
        };
        for (position, parameter) in info.type_params.iter().enumerate() {
            let Some(bounds) = info.type_param_bound_details.get(parameter) else {
                continue;
            };
            let Some(reader) = self.forwarded_binder(parameter, position, explicit, args, env, params()) else {
                continue;
            };
            for bound in bounds {
                if (project_source
                    || inferred_operator(bound).is_some()
                    || CallableReceiver::from_requirement(&bound.name).is_some())
                    && let Some(capability) = self.bounds.capability_for_bound(self.checker, parameter, bound)
                {
                    self.bounds.direct.insert((reader, capability));
                }
            }
        }
    }

    /// Map an explicit argument, or an ordinary positional or named value argument, to a caller binder.
    fn forwarded_binder<'p>(
        &self,
        parameter: &str,
        position: usize,
        explicit: &[Spanned<Type>],
        args: &[CallArg],
        env: &HashMap<String, ResolvedType>,
        params: impl Iterator<Item = (Option<&'p str>, ParamKind, &'p ResolvedType)> + Clone,
    ) -> Option<Binder> {
        if let Some(argument) = explicit.get(position)
            && !matches!(argument.node, Type::Infer)
        {
            return self.binder(&resolve_type(&argument.node, &self.checker.symbols));
        }
        let mut positional = params.clone().filter(|(_, kind, _)| *kind == ParamKind::Normal);
        for arg in args {
            let (param, expr) = match arg {
                CallArg::Positional(expr) => (positional.next(), expr),
                CallArg::Named(name, expr) => (
                    params.clone().find(|(param, _, _)| *param == Some(name.node.as_str())),
                    expr,
                ),
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => return None,
            };
            if let Some((_, _, formal)) = param
                && let Some(actual) = TypeChecker::scan_type(expr, env)
                && let Some(bound) = TypeChecker::scan_binding(formal, &actual, parameter)
            {
                return self.binder(&bound);
            }
        }
        None
    }
}
