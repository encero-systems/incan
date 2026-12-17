//! Materialize checked callable descriptions as ordinary typed reflection records.

use std::collections::{BTreeMap, BTreeSet};

use incan_lang::lang::magic_methods::{MagicMethodId, as_str};
use incan_lang::lang::stdlib::{self, signature};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::api_metadata::{ApiDocstring, function_docstring, parse_docstring};
use crate::symbols::ResolvedType;
use crate::typechecker::TypeCheckInfo;
use crate::typechecker::canonical_nodes::nominal_methods;
use crate::typechecker::signature_projections::CheckedArgumentModelSource;
use crate::typechecker::signature_reflection::{
    CheckedSignatureReflection, ReflectedDocumentation, ReflectedParameter, ReflectedType,
};

use super::{BodyBuilder, ast, bir, hir_span};

/// Parsed docs shared by the lowering of all queries targeting the same source declaration.
pub(super) type SourceDocstrings = BTreeMap<StableDeclarationId, ApiDocstring>;

/// Read only selected documentation from its current source owner. Checked keys identify overloads independently of
/// their source position, while the current revision's checked map supplies the exact AST span to read.
pub(super) fn source_docstrings(program: &ast::Program, facts: &TypeCheckInfo) -> SourceDocstrings {
    let requested = facts
        .expressions
        .signature_reflections
        .values()
        .map(|signature| &signature.doc)
        .chain(
            facts
                .declarations
                .argument_model_calls
                .values()
                .flatten()
                .filter_map(|model| match &model.source {
                    CheckedArgumentModelSource::Closed { doc, .. } => Some(doc),
                    CheckedArgumentModelSource::Inherited { .. } => None,
                }),
        )
        .filter_map(|doc| match doc {
            ReflectedDocumentation::Source(identity) => Some(identity),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let mut docs = BTreeMap::new();
    if requested.is_empty() {
        return docs;
    }
    let anchors = facts
        .declarations
        .source_identities
        .iter()
        .filter_map(|(canonical, stable)| {
            requested
                .contains(stable)
                .then_some((canonical.declaration_span, stable))
        })
        .collect::<BTreeMap<_, _>>();
    let mut read = |span, body: &[ast::Spanned<ast::Statement>]| {
        if let Some(&identity) = anchors.get(&span) {
            let source = function_docstring(body);
            if let Some(doc) = parse_docstring(source.as_deref()) {
                docs.insert(identity.clone(), doc);
            }
        }
    };
    for declaration in &program.declarations {
        if let ast::Declaration::Function(function) = &declaration.node {
            read(declaration.span, &function.body);
        }
        for method in nominal_methods(&declaration.node) {
            if let Some(body) = &method.node.body {
                read(method.span, body);
            }
        }
    }
    docs
}

impl BodyBuilder<'_, '_> {
    /// A signature query materializes its checked description without producing or invoking the callable.
    pub(super) fn lower_signature_reflection(
        &mut self,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let facts = self.type_info;
        let signature = facts.expressions.signature_reflections.get(&span)?;
        let mut records = Records {
            body: self,
            scope,
            span: hir_span(span),
            out,
        };
        Some(records.signature(signature).unwrap_or_else(|reason| {
            records
                .body
                .unsupported_operand(reason.into(), scope, records.span, records.out)
        }))
    }
}

/// Emit ordinary construction operations in the current statement's storage.
struct Records<'a, 'type_info, 'source> {
    body: &'a mut BodyBuilder<'type_info, 'source>,
    scope: bir::ScopeId,
    span: HirSourceSpan,
    out: &'a mut Vec<bir::Statement>,
}

impl Records<'_, '_, '_> {
    /// Assemble the standard signature value exclusively from facts selected by checking.
    fn signature(&mut self, value: &CheckedSignatureReflection) -> Result<bir::Operand, &'static str> {
        let mut parameters = Vec::with_capacity(value.parameters.len());
        for slot in &value.parameters {
            parameters.push(self.parameter(slot, value.identity.as_deref())?);
        }
        let parameters = self.list(signature::PARAMETER, parameters)?;
        let returns = self.type_display(&value.returns)?;
        let returns = self.model(signature::TYPE, vec![returns])?;
        let receiver = value
            .receiver
            .as_ref()
            .map(|receiver| {
                self.model(
                    signature::RECEIVER,
                    vec![text(&receiver.source), text(&receiver.access)],
                )
            })
            .transpose()?;
        let receiver_ty = self.carrier(signature::RECEIVER)?.0;
        let receiver = self.option(receiver_ty, receiver);
        let mut type_parameters = Vec::with_capacity(value.type_parameters.len());
        for parameter in &value.type_parameters {
            type_parameters.push(self.model(signature::TYPE, vec![frozen_text(parameter)])?);
        }
        let type_parameters = self.list(signature::TYPE, type_parameters)?;
        let name = self.optional_text(value.name.as_deref());
        let identity = self.optional_text(value.identity.as_deref());
        let contract = self.option(self.carrier(signature::CONTRACT)?.0, None);
        let source = self.body.lowering_facts.signature_docstrings;
        let doc = match &value.doc {
            ReflectedDocumentation::None => None,
            ReflectedDocumentation::Source(identity) => source.get(identity),
            ReflectedDocumentation::Published(doc) => Some(doc),
        };
        let doc = doc.map(|doc| self.doc(doc)).transpose()?;
        let doc = self.option(self.carrier(signature::DOC)?.0, doc);
        self.model(
            signature::SIGNATURE,
            vec![
                parameters,
                returns,
                receiver,
                type_parameters,
                name,
                identity,
                contract,
                doc,
            ],
        )
    }

    /// Retain the checked display type, caller-visible name and parent of one parameter record.
    fn parameter(&mut self, slot: &ReflectedParameter, parent: Option<&str>) -> Result<bir::Operand, &'static str> {
        let name = self.optional_text(slot.name.as_deref());
        let display = self.type_display(&slot.ty)?;
        let ty = self.model(signature::TYPE, vec![display.clone()])?;
        let parent = self.optional_text(parent);
        let required = bir::Operand::Constant(bir::Constant::Bool(slot.required));
        let mutable = bir::Operand::Constant(bir::Constant::Bool(slot.mutable));
        self.model(
            signature::PARAMETER,
            vec![name, text(&slot.kind), ty, display, required, mutable, parent],
        )
    }

    /// Separate the first paragraph from the rest of the parser's prose and keep the named sections structured.
    fn doc(&mut self, doc: &ApiDocstring) -> Result<bir::Operand, &'static str> {
        let (summary, description) = match doc.summary.as_deref() {
            Some(prose) => match prose.split_once("\n\n") {
                Some((summary, description)) => (Some(summary), Some(description)),
                None => (Some(prose), None),
            },
            None => (None, None),
        };
        let summary = self.optional_text(summary);
        let description = self.optional_text(description);
        let mut parameters = Vec::with_capacity(doc.params.len());
        for parameter in &doc.params {
            parameters.push(self.model(
                signature::DOC_PARAMETER,
                vec![text(&parameter.name), text(&parameter.description)],
            )?);
        }
        let parameters = self.list(signature::DOC_PARAMETER, parameters)?;
        let returns = doc
            .returns
            .as_ref()
            .map(|returns| {
                let ty = self.optional_text(returns.ty.as_deref());
                self.model(signature::DOC_RETURN, vec![ty, text(&returns.description)])
            })
            .transpose()?;
        let returns = self.option(self.carrier(signature::DOC_RETURN)?.0, returns);
        self.model(signature::DOC, vec![summary, description, parameters, returns])
    }

    /// Materialize static text once, deferring an enclosing generic parameter until its instance is lowered.
    fn type_display(&mut self, descriptor: &ReflectedType) -> Result<bir::Operand, &'static str> {
        let text_ty = IncanType::Primitive(IncanPrimitiveType::FrozenStr);
        match descriptor {
            ReflectedType::Display(name) => Ok(frozen_text(name)),
            ReflectedType::Specialized(ty) => {
                let owner = self.carrier(signature::SIGNATURE)?.1.clone();
                let member = owner.generated_member(as_str(MagicMethodId::Signature), SemanticSourceTargetKind::Method);
                let target = bir::TypeMetadataTarget {
                    member,
                    owner,
                    receiver_type: ty.clone(),
                    operation: bir::TypeMetadataOperation::SignatureTypeDisplay,
                };
                let mut display = self.body.push_call_temp(
                    bir::Callee::TypeMetadata(target),
                    Vec::new(),
                    text_ty,
                    self.scope,
                    self.span,
                    false,
                    self.out,
                );
                if let bir::Operand::Place(read) = &mut display {
                    read.fact = bir::OwnershipFact::Copy;
                    read.last_use = false;
                }
                Ok(display)
            }
        }
    }

    /// Resolve a checked SDK carrier by its original authority, irrespective of local names and aliases.
    fn carrier(&self, carrier: &str) -> Result<(IncanType, &incan_semantics_core::CanonicalSymbolId), &'static str> {
        let (name, identity) = self.body.type_info.declarations.body_ir_native_type_identities.iter()
            .find(|(_, identity)| identity.declaration_name == carrier
                && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
                    if library == stdlib::STDLIB_PRIMITIVES_LOAF && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE))
            .ok_or("missing checked signature reflection carrier")?;
        Ok((self.body.checked_type(&ResolvedType::Named(name.clone())), identity))
    }

    /// Construct a checked immutable metadata carrier through the regular nominal aggregate route.
    fn model(&mut self, name: &str, values: Vec<bir::Operand>) -> Result<bir::Operand, &'static str> {
        self.model_instance(name, Vec::new(), values)
    }

    /// Construct a checked standard record, closing its declaration's type parameters at this use.
    fn model_instance(
        &mut self,
        name: &str,
        arguments: Vec<IncanType>,
        values: Vec<bir::Operand>,
    ) -> Result<bir::Operand, &'static str> {
        let (ty, identity) = self.carrier(name)?;
        let ty = match ty {
            IncanType::Named(base) if !arguments.is_empty() => IncanType::Generic { base, args: arguments },
            ty => ty,
        };
        let fields = values.len();
        let (direct_declaration_id, canonical_field_layout) =
            self.body.nominal_constructor_layout(Some(identity), fields);
        let aggregate = bir::AggregateKind::Constructor(Box::new(bir::ConstructorTarget {
            name: name.into(),
            canonical: Some(identity.clone()),
            direct_declaration_id,
            canonical_field_layout,
            binding: bir::ArgumentBinding::resolved_positional(fields),
        }));
        Ok(self.assign(
            bir::Rvalue::Aggregate(aggregate, super::args::fixed_elements(values)),
            ty,
        ))
    }

    /// Wrap an owned array behind the SDK's read-only interface, so successive queries release their own storage.
    fn list(&mut self, element: &str, values: Vec<bir::Operand>) -> Result<bir::Operand, &'static str> {
        let (element, _) = self.carrier(element)?;
        let ty = IncanType::builtin_collection(CollectionTypeId::List, vec![element.clone()]);
        let elements = self.assign(
            bir::Rvalue::Aggregate(bir::AggregateKind::List, super::args::fixed_elements(values)),
            ty,
        );
        self.model_instance(signature::LIST, vec![element], vec![elements])
    }

    /// Preserve absence and presence in a typed metadata field.
    fn option(&mut self, element: IncanType, value: Option<bir::Operand>) -> bir::Operand {
        let value = match value {
            Some(value) => {
                bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, super::args::fixed_elements(vec![value]))
            }
            None => bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::None)),
        };
        self.assign(
            value,
            IncanType::builtin_collection(CollectionTypeId::Option, vec![element]),
        )
    }

    /// Materialize an optional string without converting absence to an empty string.
    fn optional_text(&mut self, value: Option<&str>) -> bir::Operand {
        self.option(IncanType::Primitive(IncanPrimitiveType::Str), value.map(text))
    }

    /// Append the construction at the query's checked source position.
    fn assign(&mut self, value: bir::Rvalue, ty: IncanType) -> bir::Operand {
        self.body.push_assign_temp(value, ty, self.scope, self.span, self.out)
    }
}

/// Produce ordinary source text for a reflected name or documentation component.
fn text(value: &str) -> bir::Operand {
    bir::Operand::Constant(bir::Constant::Str(value.into()))
}

/// Retain a baked type name as a copyable metadata field.
fn frozen_text(value: &str) -> bir::Operand {
    bir::Operand::Constant(bir::Constant::FrozenStr(value.into()))
}
