//! Settle exact empty collection initializers from their checked writes.

use super::TypeChecker;
use crate::ast::{AssignmentStmt, CallArg, Expr, Spanned};
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{ResolvedType, canonical_builtin_member_identity};
use crate::typechecker::helpers::collection_type_id;
use crate::typechecker::type_info::BodyIrEmptyCollectionRequirement;
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;

impl TypeChecker {
    /// Track an exact unannotated declaration with an empty list or dictionary initializer. A later assignment
    /// invalidates the first initializer so a different value cannot supply its representation.
    pub(in crate::typechecker) fn retain_body_ir_empty_collection_initializer(&mut self, assignment: &AssignmentStmt) {
        let Some(identity) = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .cloned()
        else {
            return;
        };
        let candidates = &mut self.type_info.expressions.body_ir_empty_collection_requirements;
        if let Some(candidate) = candidates.get_mut(&identity) {
            candidate.invalidated = true;
            return;
        }
        if assignment.ty.is_some() || identity.declaration_span != assignment.name_span {
            return;
        }
        let collection = match &assignment.value.node {
            Expr::List(entries) if entries.is_empty() => CollectionTypeId::List,
            Expr::Dict(entries) if entries.is_empty() => CollectionTypeId::Dict,
            _ => return,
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
        let candidate = BodyIrEmptyCollectionRequirement {
            initializer: assignment.value.span,
            declaration_write: assignment.name_span,
            collection_name: name.clone(),
            arguments: None,
            invalidated: false,
            permitted_reads: Default::default(),
        };
        self.type_info
            .expressions
            .body_ir_empty_collection_requirements
            .insert(identity, candidate);
    }

    /// Keep checked list appends and dictionary inserts, and authorize checked length and join reads.
    /// Captures and aliases give no additional permissions for the initializer's own lexical representation.
    pub(in crate::typechecker::check_expr) fn retain_body_ir_empty_collection_use(
        &mut self,
        expression: &Spanned<Expr>,
        errors_before: usize,
    ) {
        if self.errors.len() != errors_before || self.closure_depth != 0 {
            return;
        }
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
        let is_append = type_args.is_empty()
            && self.type_info.resolved_identity(expression.span)
                == Some(&canonical_builtin_member_identity("List", "append"));
        let actual = match arguments.as_slice() {
            [CallArg::Positional(value)] if is_append => self.body_ir_checked_value_type(value.span).cloned(),
            _ => None,
        };
        let actual = actual.filter(|ty| self.empty_collection_argument_is_determined(ty));
        if let Some(candidate) = self.empty_collection_receiver(receiver)
            && collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::List)
        {
            candidate.permitted_reads.insert(receiver.span);
            match (&candidate.arguments, actual) {
                (None, Some(actual)) => candidate.arguments = Some(vec![actual]),
                (Some(previous), Some(actual)) if previous.as_slice() == std::slice::from_ref(&actual) => {}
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
        let candidate = self.empty_collection_receiver(receiver)?;
        candidate.permitted_reads.insert(receiver.span);
        match &candidate.arguments {
            Some(arguments) if !candidate.invalidated => Some(ResolvedType::Generic(
                candidate.collection_name.clone(),
                arguments.clone(),
            )),
            _ => None,
        }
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

    /// A read whose checked context, an explicit return or an equality partner, has the type the collection's checked
    /// writes already closed authorizes that one read.
    pub(in crate::typechecker) fn allow_body_ir_empty_collection_typed_read(
        &mut self,
        value: &Spanned<Expr>,
        expected: &ResolvedType,
    ) {
        if let (ResolvedType::Generic(name, arguments), Some(candidate)) =
            (expected, self.empty_collection_receiver(value))
            && collection_type_id(name) == collection_type_id(&candidate.collection_name)
            && candidate.arguments.as_ref() == Some(arguments)
        {
            candidate.permitted_reads.insert(value.span);
        }
    }

    /// Publish the declaration, initializer and reads with their one checked executable type. An initializer with
    /// no determining write receives a source diagnostic before an unknown storage type can reach lowering.
    pub(in crate::typechecker) fn publish_body_ir_empty_collections(&mut self) {
        let candidates = std::mem::take(&mut self.type_info.expressions.body_ir_empty_collection_requirements);
        for (identity, candidate) in candidates {
            let Some(arguments) = candidate.arguments else {
                let name = &identity.declaration_name;
                let parameter = if collection_type_id(&candidate.collection_name) == Some(CollectionTypeId::Dict) {
                    "key and value"
                } else {
                    "element"
                };
                self.errors.push(
                    errors::type_param_not_determined(name, parameter, "checked write", candidate.initializer)
                        .with_hint(format!("Add a type annotation to the declaration of `{name}`")),
                );
                continue;
            };
            if candidate.invalidated
                || self
                    .type_info
                    .references
                    .resolved_write_identities
                    .iter()
                    .any(|((span, _), selected)| selected == &identity && *span != candidate.declaration_write)
                || self
                    .type_info
                    .references
                    .resolved_identities
                    .iter()
                    .any(|(span, selected)| selected == &identity && !candidate.permitted_reads.contains(span))
            {
                continue;
            }
            let ty = ResolvedType::Generic(candidate.collection_name, arguments);
            self.retain_body_ir_value_type(candidate.initializer, ty.clone());
            self.type_info
                .expressions
                .body_ir_binding_types
                .insert(identity, ty.clone());
            for span in candidate.permitted_reads {
                self.retain_body_ir_value_type(span, ty.clone());
            }
        }
    }
}
