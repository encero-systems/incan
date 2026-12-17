//! Checked source slots for callable argument models and deferred forwarding.

use incan_lang::lang::callables::{ParamKind, SlotShape};
use incan_lang::lang::types::collections::CollectionTypeId;
use serde::{Deserialize, Serialize};

use super::{
    FieldMetadata, LocalId, NewtypeDeserialize, NewtypeStringConversion, NominalDeclaration, SharedIdentities,
};
use crate::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParam, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind,
};

/// One checked callable parameter with its source role retained beside its native passing facts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectedCallableParameter {
    /// The original signature slot, with the payload type before packing or adding presence.
    pub parameter: IncanCallableParam,
    /// The caller-facing role, including positional-only and keyword-only fixed slots.
    pub role: ParamKind,
}

impl SlotShape for ProjectedCallableParameter {
    /// Return the checked caller-facing role used by the shared slot binder.
    fn kind(&self) -> ParamKind {
        self.role
    }

    /// Borrow the argument-model field name retained by the declaration.
    fn keyword_or_label(&self) -> Option<&str> {
        self.parameter.name.as_deref()
    }

    /// Read the supplier's omission rule without materializing its default.
    fn omittable(&self) -> bool {
        self.parameter.has_default
    }
}

/// The signature and identity that authorize an argument model.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ArgumentModelSignature {
    /// The selected declaration's checked stable identity. A standalone callable contract has no declaration.
    pub declaration: Option<String>,
    /// The checked caller-facing slots, excluding a bound receiver.
    pub parameters: Vec<ProjectedCallableParameter>,
    /// The checked callable result.
    pub result: IncanType,
}

/// Whether one JSON object key represents a required payload or its independent presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArgumentFieldPresence {
    /// The key is required, even if its payload permits null.
    Required,
    /// Key absence is represented by the model field's outer Option.
    Omittable,
}

/// A checked argument-model field and the payload from which its storage type is constructed.
pub struct ArgumentModelField<'a> {
    /// The parameter's checked name.
    pub name: &'a str,
    /// The physical stored type before argument presence is applied.
    pub payload: IncanType,
    /// Independent presence of the object key.
    pub presence: ArgumentFieldPresence,
}

impl ArgumentModelField<'_> {
    /// Apply presence around the payload, retaining a nullable payload inside the outer Option.
    pub fn storage(self) -> IncanType {
        match self.presence {
            ArgumentFieldPresence::Required => self.payload,
            ArgumentFieldPresence::Omittable => {
                IncanType::builtin_collection(CollectionTypeId::Option, vec![self.payload])
            }
        }
    }
}

/// A caller-facing slot which cannot be represented by an owned argument-model field.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ArgumentModelParameterError<'a> {
    /// The callable contract supplies no field name.
    #[error("ArgumentsOf requires a named parameter in slot {0}")]
    Unnamed(usize),
    /// Caller-visible writes require invocation storage a model field cannot lend.
    #[error("ArgumentsOf cannot represent mut parameter '{0}'")]
    Mutable(&'a str),
}

impl ArgumentModelSignature {
    /// Mint a deterministic model identity. A contract has structural identity, while two declarations with the same
    /// signature retain separate identities. Descriptions and default expressions do not change the key.
    pub fn identity(&self) -> Result<CanonicalSymbolId, String> {
        let digest = crate::semantic_digest::semantic_digest(self).map_err(|error| error.to_string())?;
        let key = format!("__incan_arguments_{}", digest.trim_start_matches("sha256:"));
        Ok(CanonicalSymbolId::module_declaration(
            vec!["__incan_argument_models".into(), key.clone()],
            key,
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 0),
        ))
    }

    /// Retain the checked fields in the nominal table. A field default records omission rather than evaluating any
    /// default expression of the source callable.
    pub fn nominal(
        &self,
        identities: SharedIdentities,
        descriptions: &[Option<String>],
        mut derives: Vec<String>,
    ) -> Result<NominalDeclaration, String> {
        use incan_lang::lang::derives::{FIELD_INFO_DERIVE_NAME, INCAN_CLASS_DERIVE_NAME};

        for marker in [FIELD_INFO_DERIVE_NAME, INCAN_CLASS_DERIVE_NAME] {
            if !derives.iter().any(|derive| derive == marker) {
                derives.push(marker.to_owned());
            }
        }
        let canonical = self.identity()?;
        let name = canonical.declaration_name.clone();
        let mut fields = Vec::new();
        let mut field_types = Vec::new();
        let mut field_identities = Vec::new();
        let mut presence = Vec::new();
        let mut reflection = Vec::new();
        for (index, field) in self.fields().enumerate() {
            let field = field.map_err(|error| error.to_string())?;
            let has_default = field.presence == ArgumentFieldPresence::Omittable;
            fields.push(field.name.to_owned());
            field_identities.push(canonical.generated_member(field.name, SemanticSourceTargetKind::Field));
            presence.push(has_default);
            let name = field.name.to_owned();
            let storage = field.storage();
            reflection.push(FieldMetadata {
                record_identity: crate::record_identity::record_member_identity(&name).to_vec(),
                name,
                record_canonical: true,
                renamed_from: Vec::new(),
                renamed_from_lifecycle: None,
                position: index,
                default_is_empty: false,
                alias: None,
                description: descriptions.get(index).cloned().flatten(),
                type_name: storage.to_string(),
                has_default,
            });
            field_types.push(storage);
        }
        let count = fields.len();
        let module = crate::canonical_module_identity(&canonical).ok_or("argument model has no canonical module")?;
        Ok(NominalDeclaration {
            error_diagnostic: None,
            linked_layout_witness: None,
            record_package_identity: None,
            record_identity_absence: None,
            renamed_from: None,
            trait_adoptions: Vec::new(),
            native_item: String::new(),
            class_inheritance: None,
            native_type_arguments: Vec::new(),
            direct_declaration_id: CompilerNodeId::declaration(&module, &name),
            canonical,
            name,
            fields,
            field_identities,
            field_types,
            owned_callable_fields: Vec::new(),
            field_public: vec![true; count],
            field_aliases: vec![None; count],
            argument_model_presence: presence,
            argument_model_signature: Some(Box::new(self.clone())),
            reflection_fields: Some((0..count).collect()),
            reflection_metadata: Some(reflection),
            comparison_equality: None,
            public: false,
            has_field_defaults: false,
            field_default_body: None,
            validated_constructor: None,
            method_partial_defaults: Vec::new(),
            display_method: None,
            newtype_deserialize: NewtypeDeserialize::Unselected,
            newtype_predicates: None,
            newtype_string_conversion: NewtypeStringConversion::Unselected,
            derives,
            named_type_identities: identities,
            type_parameters: Vec::new(),
            type_parameter_count: 0,
        })
    }

    /// Project the model field at each source slot, in declaration order.
    pub fn fields(&self) -> impl Iterator<Item = Result<ArgumentModelField<'_>, ArgumentModelParameterError<'_>>> {
        self.parameters.iter().enumerate().map(|(index, slot)| {
            let parameter = &slot.parameter;
            let name = parameter
                .name
                .as_deref()
                .ok_or(ArgumentModelParameterError::Unnamed(index + 1))?;
            if parameter.is_mut {
                return Err(ArgumentModelParameterError::Mutable(name));
            }
            let payload = match slot.role {
                ParamKind::RestPositional => {
                    IncanType::builtin_collection(CollectionTypeId::List, vec![parameter.ty.clone()])
                }
                ParamKind::RestKeyword => IncanType::builtin_collection(
                    CollectionTypeId::Dict,
                    vec![IncanType::Primitive(IncanPrimitiveType::Str), parameter.ty.clone()],
                ),
                _ => parameter.ty.clone(),
            };
            let presence = if parameter.has_default {
                ArgumentFieldPresence::Omittable
            } else {
                ArgumentFieldPresence::Required
            };
            Ok(ArgumentModelField {
                name,
                payload,
                presence,
            })
        })
    }
}

/// The argument signature becomes concrete when instantiation supplies the binder's checked callable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArgumentModelSource {
    /// The lexical type parameter in the frozen generic body.
    Binder(String),
    /// The selected closed source signature.
    Signature(Box<ArgumentModelSignature>),
}

/// Closed checked evidence supplied by an instantiation of one argument-model binder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentModelBinding {
    /// Lexical binder in the selected generic declaration.
    pub binder: String,
    /// Exact supplier identity and caller-facing slots selected by checking the call.
    pub signature: ArgumentModelSignature,
    /// Checked argument-field descriptions taken from that declaration's authenticated documentation.
    pub descriptions: Vec<Option<String>>,
    /// Native model derives approved for this binder's concrete payloads.
    pub derives: Vec<String>,
}

/// A checked argument-model input at a call site, before its enclosing frame has been specialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArgumentModelInput {
    /// The caller already selected one complete declaration or callable contract.
    Closed(ArgumentModelBinding),
    /// The callable's identity and slots come from the enclosing generic frame.
    Inherited(ArgumentModelInheritance),
}

/// A projection forwarded from an enclosing binder to an exact callee binder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentModelInheritance {
    /// The callee's binder to bind when the call is specialized.
    pub binder: String,
    /// The enclosing generic binder that supplies the checked signature and docs.
    pub source: String,
    /// The forwarding declaration's changes to its inherited signature, if it is the supplied callable.
    pub wrapper: Option<ArgumentModelWrapper>,
    /// Derives the receiving checker selected for this model.
    pub derives: Vec<String>,
}

/// The caller-facing part of a named forwarding declaration that the inherited callable does not determine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentModelWrapper {
    /// The declaration identity of the wrapper before storage erases it.
    pub declaration: String,
    /// The named wrapper's checked result in the enclosing frame.
    pub result: IncanType,
    /// The parameters the wrapper itself documents, in authored order.
    pub documentation: Vec<ArgumentParameterDocumentation>,
}

/// One named parameter description written in the forwarding wrapper's docstring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentParameterDocumentation {
    /// The caller-facing parameter named in the docstring.
    pub name: String,
    /// The parsed description of that parameter.
    pub description: String,
}

/// Deferred wrapper parameters. The wrapper body reads its collected model through this local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentParameterExpansion {
    /// The local receiving the collected argument model.
    pub model: LocalId,
    /// The checked source of the slots to insert in the invocation frame.
    pub source: ArgumentModelSource,
}
