//! Infer exact empty local initializers from their checked body constraints.

use std::collections::HashSet;

use super::TypeChecker;
use crate::ast::{AssignmentStmt, CallArg, Expr, Literal, Span, Spanned};
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{ResolvedType, SymbolKind, canonical_builtin_member_identity};
use crate::typechecker::helpers::collection_type_id;
use crate::typechecker::type_info::BodyIrEmptyCollectionRequirement;
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::{self, ListMethodId};
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::CanonicalSymbolId;

impl TypeChecker {
    /// Track an exact unannotated empty local. Its canonical identity joins later writes and expected destinations
    /// within this body; an annotation or a concrete initializer already determines its own storage.
    pub(in crate::typechecker) fn retain_body_ir_empty_collection_initializer(&mut self, assignment: &AssignmentStmt) {
        let Some(identity) = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .cloned()
        else {
            return;
        };
        let candidates = &mut self.type_info.expressions.body_ir_empty_collection_requirements;
        if candidates.contains_key(&identity) {
            return;
        }
        if assignment.ty.is_some() || identity.declaration_span != assignment.name_span {
            return;
        }

        // ---- Initializer: a syntactically empty builtin ----
        let Some((collection, initializer, wrappers)) = self.empty_local_initializer(&assignment.value) else {
            return;
        };
        let Some(ResolvedType::Generic(name, arguments)) = self.body_ir_checked_value_type(assignment.value.span)
        else {
            return;
        };
        if collection_type_id(name) != Some(collection)
            || arguments.is_empty()
            || arguments.iter().any(|ty| *ty != ResolvedType::Unknown)
        {
            return;
        }

        // ---- Storage: one requirement for this declaration ----
        let candidate = BodyIrEmptyCollectionRequirement {
            initializer,
            declaration_write: assignment.name_span,
            collection_name: name.clone(),
            arguments: None,
            invalidated: false,
            permitted_reads: wrappers,
        };
        self.type_info
            .expressions
            .body_ir_empty_collection_requirements
            .insert(identity, candidate);
    }

    /// Identify an empty builtin and its transparent parentheses in one source walk. Wrapper spans are retained
    /// only for a qualifying initializer, so every expression that lowering sees receives the same settled carrier.
    fn empty_local_initializer(&self, value: &Spanned<Expr>) -> Option<(CollectionTypeId, Span, HashSet<Span>)> {
        if let Expr::Paren(inner) = &value.node {
            let (kind, initializer, mut wrappers) = self.empty_local_initializer(inner)?;
            wrappers.insert(value.span);
            return Some((kind, initializer, wrappers));
        }
        let kind = match &value.node {
            Expr::List(entries) if entries.is_empty() => CollectionTypeId::List,
            Expr::Dict(entries) if entries.is_empty() => CollectionTypeId::Dict,
            Expr::Set(entries) if entries.is_empty() => CollectionTypeId::Set,
            Expr::Literal(Literal::None) => CollectionTypeId::Option,
            _ if self.is_empty_collection_constructor(value) => {
                self.type_info.resolved_collection_constructor(value.span)?
            }
            _ => return None,
        };
        Some((kind, value.span, HashSet::new()))
    }

    /// Keep determining list appends, set additions and dictionary inserts. Other checked operations do not supply
    /// a payload constraint and cannot erase one supplied elsewhere in the body.
    pub(in crate::typechecker::check_expr) fn retain_body_ir_empty_collection_use(
        &mut self,
        expression: &Spanned<Expr>,
        errors_before: usize,
    ) {
        if self.errors.len() != errors_before || self.closure_depth != 0 {
            return;
        }

        // ---- Reads: length and string joining ----
        if self.type_info.resolved_builtin_call(expression.span) == Some(BuiltinFnId::Len) {
            let arguments = match &expression.node {
                Expr::Call(_, _, arguments) | Expr::MethodCall(_, _, _, arguments) => arguments,
                _ => return,
            };
            if let [CallArg::Positional(value)] = arguments.as_slice() {
                self.allow_body_ir_empty_collection_read(value);
            }
            return;
        }
        if self.type_info.resolved_builtin_method_call(expression.span)
            == Some(BuiltinMethodId::Str(StringMethodId::Join))
        {
            let Expr::MethodCall(_, _, type_args, arguments) = &expression.node else {
                return;
            };
            if type_args.is_empty()
                && let [CallArg::Positional(value)] = arguments.as_slice()
            {
                self.allow_body_ir_empty_string_list_read(value);
            }
            return;
        }
        let Expr::MethodCall(receiver, _, type_args, arguments) = &expression.node else {
            return;
        };

        // ---- Dictionary: a checked entry fixes both arguments ----
        if type_args.is_empty()
            && self.type_info.resolved_builtin_method_call(expression.span)
                == Some(BuiltinMethodId::Dict(DictMethodId::Insert))
            && let [CallArg::Positional(key), CallArg::Positional(value)] = arguments.as_slice()
        {
            if let (Some(key_ty), Some(value_ty)) = (
                self.body_ir_checked_value_type(key.span).cloned(),
                self.body_ir_checked_value_type(value.span).cloned(),
            ) {
                self.retain_body_ir_empty_dict_entry(receiver, key, &key_ty, &value_ty);
                self.allow_body_ir_empty_collection_read(receiver);
            }
            return;
        }

        // ---- List or set: a checked element fixes the payload ----
        let is_append = type_args.is_empty()
            && self.type_info.resolved_identity(expression.span)
                == Some(&canonical_builtin_member_identity(
                    collections::as_str(CollectionTypeId::List),
                    list_methods::as_str(ListMethodId::Append),
                ));
        let is_add = type_args.is_empty()
            && self.type_info.resolved_builtin_method_call(expression.span)
                == Some(BuiltinMethodId::Set(SetMethodId::Add));
        let actual = match arguments.as_slice() {
            [CallArg::Positional(value)] if is_append || is_add => self.body_ir_checked_value_type(value.span).cloned(),
            _ => None,
        };
        let Some(actual) = actual.filter(|ty| self.empty_collection_argument_is_determined(ty)) else {
            return;
        };
        if let Some(candidate) = self.empty_collection_receiver(receiver)
            && matches!(
                collection_type_id(&candidate.collection_name),
                Some(CollectionTypeId::List | CollectionTypeId::Set)
            )
        {
            candidate.permitted_reads.insert(receiver.span);
            match &candidate.arguments {
                None => candidate.arguments = Some(vec![actual]),
                Some(previous) if previous.as_slice() == std::slice::from_ref(&actual) => {}
                _ => candidate.invalidated = true,
            }
        }
    }

    /// Authorize an exact collection use and supply its type after a checked write fixed its element or entries.
    /// The final lexical audit publishes that type at the initializer and every permitted receiver.
    pub(in crate::typechecker) fn settled_empty_collection_receiver(
        &mut self,
        receiver: &Spanned<Expr>,
    ) -> Option<ResolvedType> {
        if self.closure_depth != 0 {
            return None;
        }
        self.empty_local_read_type(receiver.span, None)
    }

    /// Read the currently determined carrier of an exact unresolved local read and retain it for final publication.
    /// A read before its determining use is updated at settlement; another declaration with the same spelling is not.
    /// A narrowed Option read retains its payload view, and an already concrete refinement remains unchanged.
    pub(in crate::typechecker) fn empty_local_read_type(
        &mut self,
        span: Span,
        checked: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let identity = self.type_info.resolved_identity(span)?;
        let candidate = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get(identity)?;
        let recorded = checked.or_else(|| self.type_info.expr_type(span));
        if recorded.is_some_and(|ty| !ty.has_inference_hole()) {
            return None;
        }
        let narrowed = matches!(recorded, Some(ResolvedType::Unknown))
            && collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Option);
        let ty = candidate
            .arguments
            .as_ref()
            .filter(|_| !candidate.invalidated)
            .and_then(|arguments| {
                if narrowed {
                    arguments.first().cloned()
                } else {
                    Some(ResolvedType::Generic(
                        candidate.collection_name.clone(),
                        arguments.clone(),
                    ))
                }
            });
        let identity = identity.clone();
        if self.candidate_edits.is_some() {
            self.candidate_map_write(
                |checker| &mut checker.type_info.expressions.body_ir_empty_collection_requirements,
                &identity,
            );
        }
        if let Some(candidate) = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get_mut(&identity)
        {
            candidate.permitted_reads.insert(span);
        }
        ty
    }

    /// Constrain a selected read from its checked destination. Only this local's empty initializer is eligible;
    /// arbitrary unknown expressions and constructors belonging to another callable never acquire a guessed type.
    pub(in crate::typechecker) fn constrain_empty_local_read(
        &mut self,
        span: Span,
        expected: &ResolvedType,
    ) -> Option<ResolvedType> {
        if self.closure_depth != 0 {
            return None;
        }
        let identity = self.type_info.resolved_identity(span)?;
        let candidate = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get(identity)?;
        let narrowed = self.type_info.expr_type(span) == Some(&ResolvedType::Unknown)
            && collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Option);
        let carrier =
            narrowed.then(|| ResolvedType::Generic(candidate.collection_name.clone(), vec![expected.clone()]));
        let identity = identity.clone();
        let fixed = self.constrain_empty_initializer(&identity, carrier.as_ref().unwrap_or(expected))?;
        if narrowed {
            fixed.option_inner_type().cloned()
        } else {
            Some(fixed)
        }
    }

    /// Reuse a determining write's carrier as the context of a later empty replacement. No other local changes
    /// its initializer context, and an unresolved candidate still needs a determining use.
    pub(in crate::typechecker) fn empty_local_write_type(&self, span: Span, name: &str) -> Option<ResolvedType> {
        let identity = self.type_info.resolved_write_identity(span, name)?;
        let candidate = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get(identity)?;
        let arguments = candidate.arguments.as_ref().filter(|_| !candidate.invalidated)?;
        Some(ResolvedType::Generic(
            candidate.collection_name.clone(),
            arguments.clone(),
        ))
    }

    /// A later assignment supplies the same payload constraint as a typed read, using the checked write identity.
    pub(in crate::typechecker) fn constrain_empty_local_write(
        &mut self,
        span: Span,
        name: &str,
        value: &ResolvedType,
    ) -> Option<ResolvedType> {
        let Some(identity) = self.type_info.resolved_write_identity(span, name) else {
            return None;
        };
        let Some(candidate) = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get(identity)
        else {
            return None;
        };
        let mut value = value;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = value {
            value = inner;
        }
        let lifted = (collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Option)
            && !value.is_option())
        .then(|| ResolvedType::Generic(candidate.collection_name.clone(), vec![value.clone()]));
        let identity = identity.clone();
        self.constrain_empty_initializer(&identity, lifted.as_ref().unwrap_or(value))
    }

    /// Close an empty local's arguments once, then expose its fixed type to subsequent checks. Concrete conflicting
    /// constraints retain the first type so ordinary assignment and argument compatibility report the mismatch.
    fn constrain_empty_initializer(
        &mut self,
        identity: &CanonicalSymbolId,
        expected: &ResolvedType,
    ) -> Option<ResolvedType> {
        if !self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .contains_key(identity)
        {
            return None;
        }

        // ---- Destination: only complete arguments of this family constrain storage ----
        let expanded = self.expand_type_aliases(expected.clone());
        let mut expected = &expanded;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = expected {
            expected = inner;
        }
        let ResolvedType::Generic(name, arguments) = expected else {
            return None;
        };
        if arguments.is_empty()
            || !arguments
                .iter()
                .all(|ty| self.empty_collection_argument_is_determined(ty))
        {
            return None;
        }
        self.candidate_map_write(
            |checker| &mut checker.type_info.expressions.body_ir_empty_collection_requirements,
            identity,
        );
        let candidate = self
            .type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get_mut(identity)?;
        if candidate.invalidated || collection_type_id(name) != collection_type_id(&candidate.collection_name) {
            return None;
        }
        let arguments = candidate.arguments.get_or_insert_with(|| arguments.clone());
        let ty = ResolvedType::Generic(candidate.collection_name.clone(), arguments.clone());

        // ---- Binding: subsequent checks observe the fixed carrier ----
        if let Some(symbol) = self.symbols.lookup_declared(&identity.declaration_name)
            && self.symbols.identity_of(symbol) == Some(identity)
            && matches!(self.symbols.get(symbol).map(|symbol| &symbol.kind), Some(SymbolKind::Variable(info)) if info.ty != ty)
            && let Some(symbol) = self.symbols.get_mut(symbol)
            && let SymbolKind::Variable(info) = &mut symbol.kind
        {
            info.ty = ty.clone();
        }
        Some(ty)
    }

    /// An admitted dictionary write establishes the key and value through the same initializer contract.
    /// The key must meet the ordinary literal key requirements before that contract can be used by later reads.
    pub(in crate::typechecker) fn retain_body_ir_empty_dict_entry(
        &mut self,
        receiver: &Spanned<Expr>,
        index: &Spanned<Expr>,
        key: &ResolvedType,
        value: &ResolvedType,
    ) {
        if self.closure_depth != 0
            || [key, value]
                .into_iter()
                .any(|ty| !self.empty_collection_argument_is_determined(ty))
        {
            return;
        }
        let unresolved = self.empty_collection_receiver(receiver).is_some_and(|candidate| {
            collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Dict)
                && candidate.arguments.is_none()
                && !candidate.invalidated
        });
        if !unresolved {
            return;
        }
        let errors_before = self.errors.len();
        self.refuse_unhashable_collection_member(HashedCollectionRole::DictKey, key, index.span);
        if self.errors.len() == errors_before
            && let Some(candidate) = self.empty_collection_receiver(receiver)
        {
            candidate.arguments = Some(vec![key.clone(), value.clone()]);
        }
    }

    /// A concrete value or an active parameter determines storage when its enclosing declaration is instantiated.
    /// An unknown type has no such declaration, and a diverging write never provides a value.
    fn empty_collection_argument_is_determined(&self, ty: &ResolvedType) -> bool {
        !matches!(ty, ResolvedType::Never)
            && (self.active_type_param_name(ty).is_some() || self.body_ir_requirement_is_closed(ty))
    }

    /// An exact lexical receiver can constrain its own initializer. A projection or an alias of it cannot.
    fn empty_collection_receiver(&mut self, value: &Spanned<Expr>) -> Option<&mut BodyIrEmptyCollectionRequirement> {
        if !matches!(value.node, Expr::Ident(_)) {
            return None;
        }
        if self.candidate_edits.is_some()
            && let Some(identity) = self.type_info.references.resolved_identities.get(&value.span).cloned()
        {
            self.candidate_map_write(
                |checker| &mut checker.type_info.expressions.body_ir_empty_collection_requirements,
                &identity,
            );
        }
        let identity = self.type_info.references.resolved_identities.get(&value.span)?;
        self.type_info
            .expressions
            .body_ir_empty_collection_requirements
            .get_mut(identity)
    }

    /// Authorize a direct read by the checked length operation.
    pub(in crate::typechecker::check_expr) fn allow_body_ir_empty_collection_read(&mut self, value: &Spanned<Expr>) {
        if let Some(candidate) = self.empty_collection_receiver(value) {
            candidate.permitted_reads.insert(value.span);
        }
    }

    /// Authorize `str.join` once an append established the list's string element.
    fn allow_body_ir_empty_string_list_read(&mut self, value: &Spanned<Expr>) {
        if let Some(candidate) = self.empty_collection_receiver(value)
            && collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::List)
            && candidate.arguments.as_deref() == Some(&[ResolvedType::Str])
        {
            candidate.permitted_reads.insert(value.span);
        }
    }

    /// A checked return or equality partner can determine the local's payload, as can an assignment. The normal
    /// compatibility check owns conflicts; this helper records the exact read to update at settlement.
    pub(in crate::typechecker) fn allow_body_ir_empty_collection_typed_read(
        &mut self,
        value: &Spanned<Expr>,
        expected: &ResolvedType,
    ) {
        self.constrain_empty_local_read(value.span, expected);
        self.allow_body_ir_empty_collection_read(value);
    }

    /// Publish the declaration, initializer and reads with their one checked executable type. An absent Option
    /// observed only as a whole value completes through the shared uninhabited policy after all constraints settle.
    /// A payload read or empty collection with no determining type receives a source diagnostic before lowering.
    pub(in crate::typechecker) fn publish_body_ir_empty_collections(&mut self) {
        let mut candidates = std::mem::take(&mut self.type_info.expressions.body_ir_empty_collection_requirements);
        if candidates.is_empty() {
            return;
        }

        // ---- Absence: complete only Option slots whose exact reads never extract their payload ----
        for candidate in candidates.values_mut() {
            if candidate.arguments.is_none()
                && !candidate.invalidated
                && collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Option)
                && candidate.permitted_reads.iter().all(|span| {
                    !self.type_info.references.resolved_identities.contains_key(span)
                        || self.uninhabited_option_observations.contains(span)
                })
            {
                let mut payload = ResolvedType::Unknown;
                super::literal_carriers::seal_uninhabited_payload(&mut payload);
                candidate.arguments = Some(vec![payload]);
            }
        }

        // ---- Writes: one traversal for every candidate in this body ----
        let references = &mut self.type_info.references;
        for (key, written) in &mut references.resolved_write_types {
            if let Some(candidate) = references
                .resolved_write_identities
                .get(key)
                .and_then(|id| candidates.get(id))
                && !candidate.invalidated
                && let Some(arguments) = &candidate.arguments
            {
                *written = ResolvedType::Generic(candidate.collection_name.clone(), arguments.clone());
            }
        }

        // ---- Values: update the initializer and exact reads, or ask for an annotation ----
        for (identity, candidate) in candidates {
            let Some(arguments) = candidate.arguments.filter(|_| !candidate.invalidated) else {
                let kind = collection_type_id(&candidate.collection_name);
                let (parameters, initializer) = match kind {
                    Some(CollectionTypeId::Option) => ("T", constructors::as_str(ConstructorId::None)),
                    Some(CollectionTypeId::Dict)
                        if self
                            .type_info
                            .resolved_collection_constructor(candidate.initializer)
                            .is_some() =>
                    {
                        ("K, V", "dict()")
                    }
                    Some(CollectionTypeId::Dict) => ("K, V", "{}"),
                    Some(CollectionTypeId::Set) => ("T", "set()"),
                    Some(CollectionTypeId::List)
                        if self
                            .type_info
                            .resolved_collection_constructor(candidate.initializer)
                            .is_some() =>
                    {
                        ("T", "list()")
                    }
                    _ => ("T", "[]"),
                };
                let spelling = if kind == Some(CollectionTypeId::Option) {
                    candidate.collection_name
                } else {
                    candidate.collection_name.to_ascii_lowercase()
                };
                let prefix = if self.read_only_binding_spans.contains(&candidate.declaration_write) {
                    ""
                } else {
                    "mut "
                };
                let example = format!(
                    "{prefix}{}: {spelling}[{parameters}] = {initializer}",
                    identity.declaration_name
                );
                self.errors.push(errors::local_type_not_inferred(
                    &identity.declaration_name,
                    &example,
                    candidate.declaration_write,
                ));
                continue;
            };
            let ty = ResolvedType::Generic(candidate.collection_name, arguments);
            self.retain_body_ir_value_type(candidate.initializer, ty.clone());
            self.record_expr_type(candidate.initializer, ty.clone());
            self.type_info
                .expressions
                .body_ir_binding_types
                .insert(identity, ty.clone());
            for span in candidate.permitted_reads {
                let recorded = self.type_info.expr_type(span);
                if recorded.is_some_and(|recorded| !recorded.has_inference_hole()) {
                    continue;
                }
                let read = if recorded == Some(&ResolvedType::Unknown) {
                    ty.option_inner_type().unwrap_or(&ty)
                } else {
                    &ty
                };
                self.retain_body_ir_value_type(span, read.clone());
                self.record_expr_type(span, read.clone());
            }
        }
    }
}
