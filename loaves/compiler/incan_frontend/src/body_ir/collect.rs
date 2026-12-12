//! One-pass collection of the module-local facts lowering retains: defaults, declarations, and canonical member
//! layouts.

use super::{
    BodyIrLoweringFacts, CanonicalSymbolId, CollectionTypeId, CompilerNodeId, ContextModules, DeriveId,
    FunctionDefaultSource, FunctionDefaultSources, HashMap, HashSet, IncanPrimitiveType, IncanType,
    LocalFunctionDeclarations, LocalReceiverMethod, ResolvedType, SemanticSourceTargetKind, TypeCheckInfo, ast, bir,
    checked_json, derives, is_direct_native_enum, is_direct_replacement_checked_class,
    is_direct_replacement_checked_model, is_direct_replacement_checked_newtype, is_direct_replacement_fieldless_enum,
    is_direct_replacement_value_enum, lower_constant_initializer_body, lower_static_initializer_body,
    newtype_string_conversion, parameter_types, partials, primitives, registry_descriptions, registry_effects,
    semantic_type_from_resolved, source_comparison,
};
use crate::typechecker::ClassLayoutInfo;

mod baked_constants;
mod callable_facts;
mod constants_and_statics;
mod nominal_declarations;
mod trait_implementations;

pub(super) use callable_facts::{
    PublishedCallables, collect_function_default_sources, collect_local_function_declarations,
    collect_local_nongeneric_function_identities, collect_published_callables, collect_published_newtype_returns,
    method_default_key,
};
pub(super) use constants_and_statics::{
    collect_computed_constants, collect_constants, collect_local_receiver_methods, collect_published_storage_types,
    collect_statics, collect_type_aliases, frozen_literal_constant,
};
pub(super) use nominal_declarations::{
    collect_local_enum_declarations, collect_local_fieldless_enum_declarations, collect_local_nominal_declarations,
    collect_local_trait_declarations, collect_local_value_enum_declarations,
};
pub(super) use trait_implementations::{
    checked_slot_method_name, collect_local_trait_implementations, collect_trait_argument_witnesses,
};

/// The source-owned return of one checked nongeneric method, indexed without resolving a consumer spelling.
#[derive(Clone, PartialEq)]
pub(super) struct PublishedNewtypeReturn {
    /// The providing frame's checked return carrier, with its own canonical type binding.
    pub(super) ty: IncanType,
    /// Exact checked storage selected by that return binding; a consumer must retain this same declaration.
    pub(super) declaration: bir::NominalDeclaration,
}

/// One source-local trait an admitted adopter implements, at the instantiation the checker recorded for it.
struct AdoptedTrait<'program> {
    declaration: &'program ast::TraitDecl,
    /// Checked type arguments, one per trait type parameter.
    arguments: Vec<ResolvedType>,
    /// Supertraits this direct adoption reaches, by name; `None` for a trait reached only as a supertrait.
    direct_ancestors: Option<Vec<String>>,
}

impl AdoptedTrait<'_> {
    /// Bind the trait's type parameters to this instantiation's arguments for its default bodies.
    fn type_arguments(&self) -> Vec<bir::TraitTypeArgument> {
        self.declaration
            .type_params
            .iter()
            .zip(&self.arguments)
            .map(|(parameter, argument)| bir::TraitTypeArgument {
                parameter: parameter.name.clone(),
                argument: semantic_type_from_resolved(argument),
            })
            .collect()
    }
}
