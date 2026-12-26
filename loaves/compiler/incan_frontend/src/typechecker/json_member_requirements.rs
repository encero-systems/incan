//! The JSON form of a declaration's members: a type that provides a `std.serde.json` trait needs it of every member.
//!
//! A `model`, `class`, `enum` or newtype that derives or adopts `Serialize` (or `Deserialize`) serializes (or parses)
//! each field, variant payload or underlying value, so every one of those types must provide the trait as well. A
//! `model` or `class` member that neither derives nor adopts it used to pass the check and fail the build instead
//! (#1886, #1867). This module refuses that member at check time.
//!
//! `decimal`, frozen types and anonymous unions have no JSON form at all, so a member that holds one is refused too
//! (#1561).
//!
//! The relation is [`TypeChecker::type_without_json_form`]'s, extended in the one way a declaration's members differ
//! from a route payload: an `enum` or newtype member serializes through its contents, since lowering gives such a
//! member the serde derive of the declaration that holds it, so the search goes on into its payloads or underlying
//! value. Only a `model` or `class` that certainly lacks the trait is refused; a type the checker cannot classify is
//! left to the build.

use crate::ast::Span;
use crate::diagnostics::errors::{self, DerivedMember};
use crate::symbols::{ResolvedType, TypeBoundInfo, TypeInfo};
use incan_lang::lang::stdlib::{self, StdlibJsonTraitId};
use incan_lang::lang::types::numerics;

use super::TypeChecker;
use super::helpers::collection_type_id;

/// The type inside a member type that has no JSON form for a protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonFormGap {
    /// A `model` or `class` that neither derives nor adopts the protocol trait, by name.
    Nominal(String),
    /// `decimal` or a frozen type, which no protocol serializes, as the checker spells it (#1561).
    Builtin(String),
}

/// The source name of a `std.serde.json` protocol trait, for diagnostics.
fn protocol_name(protocol: StdlibJsonTraitId) -> &'static str {
    match protocol {
        StdlibJsonTraitId::Serialize => "Serialize",
        StdlibJsonTraitId::Deserialize => "Deserialize",
    }
}

impl TypeChecker {
    /// Name an anonymous union, decimal or frozen type that directly lacks a JSON form; no wire format is inferred.
    pub(super) fn builtin_type_without_json_form(&self, ty: &ResolvedType) -> Option<String> {
        match ty {
            ResolvedType::Generic(name, _) if name == crate::symbols::UNION_TYPE_NAME => Some(self.diagnostic_type(ty)),
            ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::FrozenList(_)
            | ResolvedType::FrozenSet(_)
            | ResolvedType::FrozenDict(_, _) => Some(self.diagnostic_type(ty)),
            ResolvedType::Generic(name, _) if numerics::decimal_constructor_from_str(name).is_some() => {
                Some(self.diagnostic_type(ty))
            }
            _ => None,
        }
    }

    /// Return whether one trait spelling names the `std.serde.json` `protocol` trait.
    ///
    /// The spelling is resolved to its declaring module and source name as a bound is
    /// ([`Self::trait_bound_module_path`], [`Self::trait_bound_source_name`]); a known spelling of the stdlib trait
    /// (`Serialize`, `json.Serialize`) is a fallback only when no checked module or semantic trait owns it. A local
    /// marker with that name never acquires the JSON protocol.
    fn names_json_protocol(
        &self,
        spelling: &str,
        module_path: Option<&[String]>,
        source_name: Option<&str>,
        protocol: StdlibJsonTraitId,
    ) -> bool {
        let module_path = module_path
            .map(<[String]>::to_vec)
            .or_else(|| self.trait_bound_module_path(spelling));
        let source_name = source_name
            .map(str::to_string)
            .or_else(|| self.trait_bound_source_name(spelling))
            .unwrap_or_else(|| spelling.to_string());
        match module_path {
            Some(path) => stdlib::stdlib_json_trait_id_for_identity(&path, &source_name) == Some(protocol),
            None => {
                self.lookup_semantic_trait_info(spelling).is_none()
                    && stdlib::stdlib_json_trait_id(spelling) == Some(protocol)
            }
        }
    }

    /// Return whether a type's trait adoptions, which include what its derives adopt, provide the `std.serde.json`
    /// `protocol` trait, directly or through a supertrait of an adopted trait.
    pub(in crate::typechecker) fn adoptions_provide_json_protocol(
        &self,
        adoptions: &[TypeBoundInfo],
        protocol: StdlibJsonTraitId,
    ) -> bool {
        adoptions.iter().any(|adoption| {
            self.names_json_protocol(
                &adoption.name,
                adoption.module_path.as_deref(),
                adoption.source_name.as_deref(),
                protocol,
            ) || self
                .semantic_supertrait_closure(&adoption.name)
                .iter()
                .any(|(supertrait, _)| self.names_json_protocol(supertrait, None, None, protocol))
        })
    }

    /// Return whether a `@derive(...)` spelling is one the compiler classifies: a builtin derive, or a `std.serde.json`
    /// trait or the `std.serde.json` module, whose adoptions the type's trait adoptions record.
    pub(in crate::typechecker) fn derive_is_classified(&self, derive: &str) -> bool {
        if incan_lang::lang::derives::from_str(derive).is_some() {
            return true;
        }
        if self
            .module_path_for_imported_name(derive)
            .is_some_and(|path| stdlib::is_stdlib_json_trait_module_path(&path))
        {
            return true;
        }
        let path = self.derive_trait_path(derive);
        path.split_last().is_some_and(|(trait_name, module_path)| {
            stdlib::stdlib_json_trait_id_for_identity(module_path, trait_name).is_some()
        })
    }

    /// Return the first type inside a member type of a declaration that provides `protocol` which certainly has no JSON
    /// form for it, or `None` when every part has, or may have, one.
    ///
    /// `decimal` and the frozen types have none ([`Self::builtin_type_without_json_form`]). Collections, `Option`,
    /// `Result` and tuples carry their elements, and a generic nominal needs its type arguments to provide the
    /// trait too. A `model` or `class` is decided by [`Self::nominal_certainly_lacks_json_form`]. An `enum` or
    /// newtype that does not provide the trait itself is searched through its payloads or underlying value, which
    /// it serializes; one that provides it is checked at its own declaration. `visiting` stops a type that contains
    /// itself.
    fn member_type_without_json_form(
        &self,
        ty: &ResolvedType,
        protocol: StdlibJsonTraitId,
        visiting: &mut Vec<String>,
    ) -> Option<JsonFormGap> {
        if let Some(builtin) = self.builtin_type_without_json_form(ty) {
            return Some(JsonFormGap::Builtin(builtin));
        }
        match ty {
            ResolvedType::Named(name) => self.nominal_member_without_json_form(name, &[], protocol, visiting),
            ResolvedType::Generic(name, args) => {
                if collection_type_id(name).is_some() {
                    return args
                        .iter()
                        .find_map(|arg| self.member_type_without_json_form(arg, protocol, visiting));
                }
                self.nominal_member_without_json_form(name, args, protocol, visiting)
            }
            ResolvedType::Tuple(items) => items
                .iter()
                .find_map(|item| self.member_type_without_json_form(item, protocol, visiting)),
            _ => None,
        }
    }

    /// The nominal case of [`Self::member_type_without_json_form`]: the nominal itself, then its type arguments.
    fn nominal_member_without_json_form(
        &self,
        name: &str,
        args: &[ResolvedType],
        protocol: StdlibJsonTraitId,
        visiting: &mut Vec<String>,
    ) -> Option<JsonFormGap> {
        if self.nominal_certainly_lacks_json_form(name, protocol) {
            return Some(JsonFormGap::Nominal(name.to_string()));
        }
        let contents = match self.lookup_type_info(name) {
            Some(TypeInfo::Enum(info)) if !self.adoptions_provide_json_protocol(&info.trait_adoptions, protocol) => {
                info.variant_fields.values().flatten().cloned().collect::<Vec<_>>()
            }
            Some(TypeInfo::Newtype(info))
                if !info.is_rusttype && !self.adoptions_provide_json_protocol(&info.trait_adoptions, protocol) =>
            {
                vec![info.underlying.clone()]
            }
            _ => Vec::new(),
        };
        if !contents.is_empty() && !visiting.iter().any(|visited| visited == name) {
            visiting.push(name.to_string());
            let found = contents
                .iter()
                .find_map(|content| self.member_type_without_json_form(content, protocol, visiting));
            visiting.pop();
            if found.is_some() {
                return found;
            }
        }
        args.iter()
            .find_map(|arg| self.member_type_without_json_form(arg, protocol, visiting))
    }

    /// Refuse each member of a declaration that provides a `std.serde.json` trait whose type has no JSON form for it
    /// (#1886, #1867).
    ///
    /// `adoptions` are the declaration's trait adoptions, those its derives adopt included; `members` pair each
    /// member with its resolved type and the span of its declaration.
    pub(in crate::typechecker) fn refuse_members_without_json_form(
        &mut self,
        owner_kind: &str,
        owner_name: &str,
        adoptions: &[TypeBoundInfo],
        members: &[(DerivedMember<'_>, ResolvedType, Span)],
    ) {
        for protocol in [StdlibJsonTraitId::Serialize, StdlibJsonTraitId::Deserialize] {
            if !self.adoptions_provide_json_protocol(adoptions, protocol) {
                continue;
            }
            for (member, member_ty, span) in members {
                let error = match self.member_type_without_json_form(member_ty, protocol, &mut Vec::new()) {
                    None => continue,
                    Some(JsonFormGap::Nominal(holder)) => errors::member_type_lacks_json_protocol(
                        owner_kind,
                        owner_name,
                        *member,
                        &self.diagnostic_type(member_ty),
                        self.diagnostic_nominal_name(&holder),
                        protocol_name(protocol),
                        *span,
                    ),
                    Some(JsonFormGap::Builtin(holder)) => errors::member_type_has_no_json_form(
                        owner_kind,
                        owner_name,
                        *member,
                        &self.diagnostic_type(member_ty),
                        &holder,
                        protocol_name(protocol),
                        *span,
                    ),
                };
                self.errors.push(error);
            }
        }
    }

    /// Return the spelling of the first type inside the type of a value `json_stringify` writes that certainly has no
    /// `Serialize` form, or `None` when every part has, or may have, one.
    ///
    /// Collections, `Option`, `Result`, tuples and the frozen collections carry their elements, and a generic nominal
    /// its type arguments. A `model` or `class` is decided by [`Self::nominal_certainly_lacks_json_form`]. A type
    /// parameter of the body has a `Serialize` form only through its bounds, and a trait-typed value only through the
    /// trait or a supertrait of it. Any other type, an `enum` or newtype included, is left to the build.
    pub(in crate::typechecker) fn value_type_without_serialize_form(&self, ty: &ResolvedType) -> Option<String> {
        let protocol = StdlibJsonTraitId::Serialize;
        if let Some(builtin) = self.builtin_type_without_json_form(ty) {
            return Some(builtin);
        }
        if let Some(name) = self.active_type_param_name(ty) {
            let bounds = self.innermost_type_param_bounds(name)?;
            return (!self.adoptions_provide_json_protocol(bounds, protocol)).then(|| name.to_string());
        }
        match ty {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.value_type_without_serialize_form(inner),
            ResolvedType::Named(name) if self.lookup_trait_info(name).is_some() => {
                let trait_bound = TypeBoundInfo {
                    name: name.clone(),
                    source_name: None,
                    type_args: Vec::new(),
                    module_path: None,
                    implementation_type_params: Vec::new(),
                    inferred: false,
                };
                (!self.adoptions_provide_json_protocol(std::slice::from_ref(&trait_bound), protocol))
                    .then(|| name.clone())
            }
            ResolvedType::Named(name) => self
                .nominal_certainly_lacks_json_form(name, protocol)
                .then(|| name.clone()),
            ResolvedType::Generic(name, args) => {
                if collection_type_id(name).is_none() && self.nominal_certainly_lacks_json_form(name, protocol) {
                    return Some(name.clone());
                }
                args.iter().find_map(|arg| self.value_type_without_serialize_form(arg))
            }
            ResolvedType::Tuple(items) => items
                .iter()
                .find_map(|item| self.value_type_without_serialize_form(item)),
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => {
                self.value_type_without_serialize_form(inner)
            }
            ResolvedType::FrozenDict(key, value) => self
                .value_type_without_serialize_form(key)
                .or_else(|| self.value_type_without_serialize_form(value)),
            _ => None,
        }
    }

    /// Return the trait adoptions recorded for the nominal `name`, those its derives adopt included.
    pub(in crate::typechecker) fn nominal_trait_adoptions(&self, name: &str) -> Vec<TypeBoundInfo> {
        match self.lookup_type_info(name) {
            Some(TypeInfo::Model(info)) => info.trait_adoptions.clone(),
            Some(TypeInfo::Class(info)) => info.trait_adoptions.clone(),
            Some(TypeInfo::Enum(info)) => info.trait_adoptions.clone(),
            Some(TypeInfo::Newtype(info)) => info.trait_adoptions.clone(),
            _ => Vec::new(),
        }
    }

    /// Add serde's derive to a model's checked derives for each `std.serde.json` protocol its trait adoptions provide.
    ///
    /// Legacy lowering derives serde for a protocol trait adopted with `with`, directly or through a supertrait, just
    /// as for one named in `@derive`. The canonical selections also enter the Body IR-only native derive record, while
    /// the legacy selection table retains its existing update.
    pub(in crate::typechecker) fn record_adopted_json_derives(&mut self, model: &str, adoptions: &[TypeBoundInfo]) {
        let provided = self.adopted_json_derives(adoptions);
        if let Some(derives) = self.type_info.declarations.body_ir_model_derives.get_mut(model) {
            for derive in &provided {
                if !derives.iter().any(|existing| existing.as_str() == *derive) {
                    derives.push((*derive).to_owned());
                }
            }
        }
        let Some(derives) = self.type_info.declarations.model_derives.get_mut(model) else {
            return;
        };
        for derive in provided {
            if !derives.iter().any(|existing| existing == derive) {
                derives.push(derive.to_owned());
            }
        }
    }

    /// Return serde's derive for each `std.serde.json` protocol a type's trait adoptions provide, Serialize first, as
    /// legacy lowering forwards them into the type's Rust derives.
    pub(in crate::typechecker) fn adopted_json_derives(&self, adoptions: &[TypeBoundInfo]) -> Vec<&'static str> {
        [
            (StdlibJsonTraitId::Serialize, "serde::Serialize"),
            (StdlibJsonTraitId::Deserialize, "serde::Deserialize"),
        ]
        .into_iter()
        .filter(|(protocol, _)| self.adoptions_provide_json_protocol(adoptions, *protocol))
        .map(|(_, derive)| derive)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::TypeChecker;
    use crate::loaf_index::LoafIndex;
    use std::sync::Arc;

    /// Publish the actual standard owner/module identity and its derivable-trait metadata, rather than a source
    /// trait that happens to have the protocol's spelling.
    fn json_protocols(directory: &std::path::Path) -> Result<Arc<LoafIndex>, Box<dyn std::error::Error>> {
        use crate::api_metadata::{
            CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
            materialize_checked_api_public_namespaces,
        };
        use crate::library_exports::collect_checked_public_exports;
        use crate::library_manifest::LibraryManifest;
        let package = super::stdlib::find_namespace(super::stdlib::STDLIB_SERDE)
            .and_then(|namespace| namespace.package)
            .ok_or("missing serde package")?;
        let path = vec![super::stdlib::STDLIB_SERDE.into(), super::stdlib::STDLIB_JSON.into()];
        let source = parsed("pub trait Serialize:\n    pass\n\nconst __derives__ = [Serialize]\n")?;
        let mut provider = TypeChecker::new();
        provider.set_current_package_identity(Some(package.into()));
        provider.set_current_module_path(Some(path.clone()));
        provider
            .check_test_program(&source)
            .map_err(|errors| format!("{errors:?}"))?;
        let exports = collect_checked_public_exports(&source, &provider);
        let mut api = CheckedApiMetadataPackage {
            schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
            package: None,
            modules: vec![collect_checked_api_metadata(&source, &provider, path.clone())],
            public_namespaces: Vec::new(),
        };
        materialize_checked_api_public_namespaces(&mut api)?;
        let mut manifest = LibraryManifest::new(package, "0.6.0");
        manifest
            .contract_metadata
            .identity_graph
            .extend_checked_api_exports(package, &api, &[(path, exports)])?;
        manifest.contract_metadata.api = Some(api);
        manifest.write_checked_interface(
            &directory.join(format!("{}.incnlib", incan_loaf_names::artifact_stem(package))),
        )?;
        Ok(Arc::new(LoafIndex::deferred([(
            package.to_owned(),
            package.to_owned(),
            directory.to_owned(),
            true,
        )])?))
    }

    /// Parse each source fixture through the ordinary frontend, retaining its diagnostic context on setup failures.
    fn parsed(source: &str) -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
    }

    /// A JSON derive refuses anonymous union storage before native derive propagation; concrete fields still work.
    #[test]
    fn json_members_require_a_representable_form() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let loaves = json_protocols(directory.path())?;
        for ty in ["int", "str", "list[int]"] {
            let source = format!(
                "from std.serde.json import Serialize\n\n@derive(Serialize)\nmodel Payload:\n    value: {ty}\n"
            );
            let mut checker = TypeChecker::new();
            checker.set_loaves(Arc::clone(&loaves));
            checker
                .check_test_program(&parsed(&source)?)
                .map_err(|errors| format!("{ty}: {errors:?}"))?;
        }
        for ty in ["int | str", "list[int | str]", "tuple[int | str, int]"] {
            let source = format!(
                "from std.serde.json import Serialize\n\n@derive(Serialize)\nmodel Payload:\n    value: {ty}\n"
            );
            let mut checker = TypeChecker::new();
            checker.set_loaves(Arc::clone(&loaves));
            let errors = checker
                .check_test_program(&parsed(&source)?)
                .err()
                .ok_or_else(|| format!("JSON union accepted: {ty}"))?;
            assert!(
                errors
                    .iter()
                    .any(|error| error.message.contains("JSON form") && !error.hints().is_empty()),
                "{errors:?}"
            );
        }
        Ok(())
    }
}
