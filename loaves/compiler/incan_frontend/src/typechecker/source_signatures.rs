//! Publish compiler-owned source signatures after collection, independently of executable representations.

use std::collections::{BTreeMap, HashMap};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{IdentityBindings, ImplementedTrait, NominalLookup};
use incan_semantics_core::stable_identity::source_signature::SourceSignatureContext;
use incan_semantics_core::stable_identity::{DeclarationSignature, StableDeclarationContext, StableDeclarationId};

use crate::ast::{Declaration, EnumDecl, FieldDecl, MethodDecl, Program, Receiver, Span, Spanned, TypeParam};
use crate::ownership_metadata::{CheckedOwnershipContract, source_input_access};
use crate::symbols::{CallableParam, MethodInfo, ResolvedType, SymbolKind, TypeInfo, rust_generic_base};

use super::type_info::semantic_callable_param_from_resolved;
use super::{TypeChecker, semantic_type_from_resolved};

impl TypeChecker {
    /// Derive the persistent module-level identity for one decoded free-function binding.
    ///
    /// Record-scoped activations use this after installing an authenticated environment declaration without its
    /// source AST. The same signature projection as ordinary collection keeps the record identity authoritative.
    pub(in crate::typechecker) fn stable_function_identity(
        &self,
        binding: &super::FunctionBindingInfo,
    ) -> Option<StableDeclarationId> {
        let canonical = binding.identity.as_ref()?;
        let nominals = self.checked_nominal_type_identities();
        let rust_items = self.imported_rust_items();
        source_callable_identity(
            canonical,
            SourceInputs {
                parameters: &binding.params,
                ownership: self.type_info.declarations.ownership_contracts.get(canonical),
                receiver_offset: 0,
                implements: &[],
                rust_items: &rust_items,
            },
            &binding.return_type,
            binding.is_async,
            &[],
            nominals.as_ref(),
            None,
        )
    }

    /// The Rust items this module imports, by the base their structured applications keep in a checked type. Such an
    /// item is no source nominal, but a signature that applies one to a source type names it by the item's identity.
    fn imported_rust_items(&self) -> BTreeMap<String, CanonicalSymbolId> {
        self.symbols
            .active_module_symbols()
            .filter_map(|(id, symbol)| match &symbol.kind {
                SymbolKind::RustItem(info) => {
                    let base = rust_generic_base(&symbol.name, info).to_owned();
                    self.symbols.identity_of(id).map(|identity| (base, identity.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// The type binders of a function declaration, or of the checked function a partial declaration names. Other
    /// declarations have no callable binders.
    fn callable_binders(&self, declaration: &Declaration) -> Option<Vec<String>> {
        match declaration {
            Declaration::Function(function) => Some(binder_names(&function.type_params)),
            Declaration::Partial(partial) => Some(
                self.symbols
                    .lookup(&partial.name)
                    .and_then(|id| self.symbols.get(id))
                    .and_then(|symbol| match &symbol.kind {
                        SymbolKind::Function(function) => Some(function.type_params.clone()),
                        _ => None,
                    })
                    .unwrap_or_default(),
            ),
            _ => None,
        }
    }

    /// The key this module's own check gave each of its methods: its stable identity, owner, name and signature, as a
    /// body record spells it. Overloads of one name differ in their signature, so each has a key of its own.
    pub(crate) fn own_method_keys(&self) -> impl Iterator<Item = (&CanonicalSymbolId, String)> {
        self.type_info
            .declarations
            .source_identities
            .iter()
            .filter(|(member, _)| member.kind == incan_semantics_core::SemanticSourceTargetKind::Method)
            .map(|(member, identity)| (member, identity.render_compact()))
    }

    /// Publish method keys while a source dependency's lexical signature scope is still active. The same projection
    /// as its own check preserves ownership contracts, trait instantiations and nominal binders without checking
    /// bodies.
    pub(super) fn record_dependency_method_keys(&mut self, program: &Program, public_only: bool) {
        let implementations = self.source_method_implementations(program);
        let rust_items = self.imported_rust_items();
        let mut identities = BTreeMap::new();
        for declaration in &program.declarations {
            if !public_only || super::is_public_decl(declaration) {
                let Some((name, _, _)) = nominal_methods(&declaration.node) else {
                    continue;
                };
                let Some(id) = self.symbols.lookup(name) else { continue };
                let Some(owner) = self.symbols.identity_of(id) else {
                    continue;
                };
                let Some(symbol) = self.symbols.get(id) else { continue };
                let Some(scope) = self.declaration_nominal_scopes.get(owner) else {
                    continue;
                };
                self.record_method_identities(
                    declaration,
                    owner,
                    &symbol.kind,
                    scope.as_ref(),
                    &rust_items,
                    &implementations,
                    &mut identities,
                );
            }
        }
        self.dependency_member_keys.extend(
            identities
                .into_iter()
                .filter(|(member, _)| member.kind == incan_semantics_core::SemanticSourceTargetKind::Method)
                .map(|(member, identity)| (member, identity.render_compact())),
        );
    }

    /// Freeze source identities using settled collected signatures, before defaults, bodies or decorator rebinding.
    /// The trait instantiations each method implements are recorded first, from the same collected declarations.
    pub(super) fn record_source_declaration_identities(&mut self, program: &Program) {
        self.record_implemented_traits(program);
        let nominals = self.checked_nominal_type_identities();
        let rust_items = self.imported_rust_items();
        let mut identities = BTreeMap::new();
        for declaration in &program.declarations {
            if matches!(declaration.node, Declaration::Function(_) | Declaration::Partial(_))
                && let Some(binding) = self
                    .type_info
                    .declarations
                    .function_bindings_by_span
                    .get(&declaration.span)
            {
                let Some(canonical) = &binding.identity else { continue };
                let Some(binders) = self.callable_binders(&declaration.node) else {
                    continue;
                };
                if let Some(identity) = source_callable_identity(
                    canonical,
                    SourceInputs {
                        parameters: &binding.params,
                        ownership: self.type_info.declarations.ownership_contracts.get(canonical),
                        receiver_offset: 0,
                        implements: &[],
                        rust_items: &rust_items,
                    },
                    &binding.return_type,
                    binding.is_async,
                    &binders,
                    self.declaration_nominal_scopes
                        .get(canonical)
                        .map_or(nominals.as_ref() as &dyn NominalLookup, |scope| scope.as_ref()),
                    None,
                ) {
                    identities.insert(canonical.clone(), identity);
                }
                continue;
            }
            self.record_nominal_source_identities(declaration, nominals.as_ref(), &rust_items, &mut identities);
        }
        let declarations = &mut self.type_info.declarations;
        self.record_positions.source = identities
            .iter()
            .map(|(canonical, stable)| (stable.render_compact(), canonical.clone()))
            .collect();
        declarations.source_identities = identities;
    }

    /// Project the selected nominal's members against their checked slots and stable enclosing declaration.
    fn record_nominal_source_identities(
        &self,
        declaration: &Spanned<Declaration>,
        nominals: &dyn NominalLookup,
        rust_items: &BTreeMap<String, CanonicalSymbolId>,
        identities: &mut BTreeMap<CanonicalSymbolId, StableDeclarationId>,
    ) {
        let Some((name, _, _)) = nominal_methods(&declaration.node) else {
            return;
        };
        let Some(owner) = self
            .type_info
            .declarations
            .declaration_identities
            .get(&declaration.span)
        else {
            return;
        };
        let Some(stable_owner) = StableDeclarationId::from_canonical(owner, None, None) else {
            return;
        };
        if let Some(fields) = nominal_fields(&declaration.node) {
            record_field_identities(
                identities,
                fields,
                &self.type_info.declarations.member_declaration_identities,
                &stable_owner,
            );
        }
        if let Declaration::Enum(enumeration) = &declaration.node {
            record_enum_variant_identities(
                identities,
                enumeration,
                &self.type_info.declarations.member_declaration_identities,
                &stable_owner,
            );
        }
        let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get(id)) else {
            return;
        };
        self.record_method_identities(
            declaration,
            owner,
            &symbol.kind,
            nominals,
            rust_items,
            &self.type_info.declarations.implemented_traits,
            identities,
        );
    }

    /// Project authored method slots through the same signature producer for own and dependency collection. The
    /// explicit owner comes from that collection's declaration binding, never another module's colliding source span.
    fn record_method_identities(
        &self,
        declaration: &Spanned<Declaration>,
        owner: &CanonicalSymbolId,
        symbol: &SymbolKind,
        nominals: &dyn NominalLookup,
        rust_items: &BTreeMap<String, CanonicalSymbolId>,
        implementations: &BTreeMap<CanonicalSymbolId, Vec<ImplementedTrait>>,
        identities: &mut BTreeMap<CanonicalSymbolId, StableDeclarationId>,
    ) {
        let Some((_, binders, methods)) = nominal_methods(&declaration.node) else {
            return;
        };
        let Some(stable_owner) = StableDeclarationId::from_canonical(owner, None, None) else {
            return;
        };
        let Some((checked, overloads)) = checked_methods(symbol) else {
            return;
        };
        for method in methods {
            let candidate = overloads
                .and_then(|groups| groups.get(&method.node.name))
                .and_then(|group| {
                    group.iter().find(|candidate| {
                        candidate
                            .identity
                            .as_ref()
                            .is_some_and(|identity| identity.declaration_span == method.span)
                    })
                })
                .or_else(|| checked.get(&method.node.name));
            let Some(candidate) = candidate else { continue };
            let binders = binder_names(binders);
            if let Some(identity) = self.method_identity(
                candidate,
                &stable_owner,
                binders,
                nominals,
                rust_items,
                candidate
                    .identity
                    .as_ref()
                    .and_then(|id| implementations.get(id))
                    .map_or(&[], Vec::as_slice),
            ) {
                identities.insert(identity.0.clone(), identity.1);
            }
        }
    }

    /// Project one checked method within its owner, whose type parameters are `binders`, with the method's identity.
    fn method_identity<'a>(
        &self,
        method: &'a MethodInfo,
        owner: &StableDeclarationId,
        mut binders: Vec<String>,
        nominals: &dyn NominalLookup,
        rust_items: &BTreeMap<String, CanonicalSymbolId>,
        implements: &[ImplementedTrait],
    ) -> Option<(&'a CanonicalSymbolId, StableDeclarationId)> {
        let canonical = method.identity.as_ref()?;
        let parameters = receiver_parameters(method);
        binders.extend(method.type_params.iter().cloned());
        let declarations = &self.type_info.declarations;
        let identity = source_callable_identity(
            canonical,
            SourceInputs {
                parameters: &parameters,
                ownership: declarations.ownership_contracts.get(canonical),
                receiver_offset: usize::from(method.receiver.is_some()),
                implements,
                rust_items,
            },
            &method.return_type,
            method.is_async,
            &binders,
            self.declaration_nominal_scopes
                .get(canonical)
                .map_or(nominals as &dyn NominalLookup, |scope| scope.as_ref()),
            Some(StableDeclarationContext {
                owner: owner.clone(),
                binding_ordinal: 0,
            }),
        )?;
        Some((canonical, identity))
    }

    /// The key that tells one of an imported type's overloaded methods from the others: the method's identity within
    /// `owner`, whose type parameters are `binders`, with the signature that the imported layout gives it.
    pub(in crate::typechecker) fn overloaded_method_key(
        &self,
        method: &MethodInfo,
        owner: &CanonicalSymbolId,
        binders: &[String],
    ) -> Option<String> {
        let owner = StableDeclarationId::from_canonical(owner, None, None)?;
        let nominals = self.checked_nominal_type_identities();
        let rust_items = self.imported_rust_items();
        let (_, identity) = self.method_identity(
            method,
            &owner,
            binders.to_vec(),
            &nominals,
            &rust_items,
            method
                .identity
                .as_ref()
                .and_then(|id| self.type_info.declarations.implemented_traits.get(id))
                .map_or(&[], Vec::as_slice),
        )?;
        Some(identity.render_compact())
    }

    /// The signature that tells one of a package type's overloaded methods from the others on a stable path: `method`
    /// as the Loaf's records lay out `owner`, whose type parameters are `binders`, with the nominal names the Loaf
    /// publishes. It reads nothing of a checker's own scope, so every checker that reads the same Loaf gives the
    /// same signature; a method whose signature names a type outside `nominals` has none.
    pub(crate) fn package_method_signature(
        method: &MethodInfo,
        owner: &CanonicalSymbolId,
        binders: &[String],
        nominals: &dyn NominalLookup,
    ) -> Option<DeclarationSignature> {
        let canonical = method.identity.as_ref()?;
        let parameters = receiver_parameters(method);
        let mut binders = binders.to_vec();
        binders.extend(method.type_params.iter().cloned());
        let identity = source_callable_identity(
            canonical,
            SourceInputs {
                parameters: &parameters,
                ownership: None,
                receiver_offset: usize::from(method.receiver.is_some()),
                implements: &[],
                rust_items: &BTreeMap::new(),
            },
            &method.return_type,
            method.is_async,
            &binders,
            nominals,
            Some(StableDeclarationContext {
                owner: StableDeclarationId::from_canonical(owner, None, None)?,
                binding_ordinal: 0,
            }),
        )?;
        identity.signature
    }
}

/// A method's checked parameters with its receiver, if it has one, first.
fn receiver_parameters(method: &MethodInfo) -> Vec<CallableParam> {
    let mut parameters = method.params.clone();
    if let Some(receiver) = method.receiver {
        let mut receiver_parameter =
            CallableParam::named("self", ResolvedType::SelfType, crate::ast::ParamKind::Normal);
        receiver_parameter.is_mut = receiver == Receiver::Mutable;
        parameters.insert(0, receiver_parameter);
    }
    parameters
}

/// Project each model or class field through its checked member identity and enclosing stable declaration.
fn record_field_identities(
    identities: &mut BTreeMap<CanonicalSymbolId, StableDeclarationId>,
    fields: &[Spanned<FieldDecl>],
    members: &HashMap<Span, CanonicalSymbolId>,
    owner: &StableDeclarationId,
) {
    for field in fields {
        let Some(canonical) = members.get(&field.span) else {
            continue;
        };
        let context = StableDeclarationContext {
            owner: owner.clone(),
            binding_ordinal: 0,
        };
        if let Some(identity) = StableDeclarationId::from_canonical(canonical, None, Some(context)) {
            identities.insert(canonical.clone(), identity);
        }
    }
}

/// Project each enum variant through its checked member identity and enclosing stable declaration.
fn record_enum_variant_identities(
    identities: &mut BTreeMap<CanonicalSymbolId, StableDeclarationId>,
    enumeration: &EnumDecl,
    members: &HashMap<Span, CanonicalSymbolId>,
    owner: &StableDeclarationId,
) {
    for variant in &enumeration.variants {
        let Some(canonical) = members.get(&variant.span) else {
            continue;
        };
        let context = StableDeclarationContext {
            owner: owner.clone(),
            binding_ordinal: 0,
        };
        if let Some(identity) = StableDeclarationId::from_canonical(canonical, None, Some(context)) {
            identities.insert(canonical.clone(), identity);
        }
    }
}

/// The checked callable frame and its source slots; method ownership indices exclude the prepended receiver. A method
/// that implements trait methods carries the trait instantiations it implements.
struct SourceInputs<'a> {
    parameters: &'a [CallableParam],
    ownership: Option<&'a CheckedOwnershipContract>,
    receiver_offset: usize,
    implements: &'a [ImplementedTrait],
    rust_items: &'a BTreeMap<String, CanonicalSymbolId>,
}

/// The names a source signature can use: the declaration's nominals first, then the Rust items its module imports.
struct SignatureNames<'a> {
    nominals: &'a dyn NominalLookup,
    rust_items: &'a BTreeMap<String, CanonicalSymbolId>,
}

impl NominalLookup for SignatureNames<'_> {
    /// Borrow the nominal or the Rust item this exact name selects.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.nominals.binding(name).or_else(|| self.rust_items.get(name))
    }

    /// Borrow the declaration's nominals; a Rust item is only looked up by name.
    fn entries(&self) -> IdentityBindings<'_> {
        self.nominals.entries()
    }
}

/// Project one checked callable with explicit binder and owner context; unresolved types publish no portable key.
fn source_callable_identity(
    canonical: &CanonicalSymbolId,
    inputs: SourceInputs<'_>,
    return_type: &ResolvedType,
    is_async: bool,
    binders: &[String],
    nominals: &dyn NominalLookup,
    owner: Option<StableDeclarationContext>,
) -> Option<StableDeclarationId> {
    let mut parameters = inputs
        .parameters
        .iter()
        .map(semantic_callable_param_from_resolved)
        .collect::<Vec<_>>();
    if let Some(contract) = inputs.ownership {
        if contract.schema_version != 1 {
            return None;
        }
        for mode in &contract.modes {
            let Some(slot) = mode.component.parameter else { continue };
            if !mode.component.children.is_empty() {
                continue;
            }
            let Some(access) = source_input_access(mode.mode) else {
                continue;
            };
            let parameter = parameters.get_mut(slot.checked_add(inputs.receiver_offset)?)?;
            parameter.input_access = access;
            parameter.ty = semantic_type_from_resolved(&mode.underlying);
        }
    }
    let names = SignatureNames {
        nominals,
        rust_items: inputs.rust_items,
    };
    let signature = SourceSignatureContext {
        nominals: &names,
        binders,
    }
    .method(
        &parameters,
        &semantic_type_from_resolved(return_type),
        is_async,
        inputs.implements,
    )?;
    StableDeclarationId::from_canonical(canonical, Some(signature), owner)
}

/// Retain binder order from the checked declaration's lexical frame rather than a global traversal table.
fn binder_names(parameters: &[TypeParam]) -> Vec<String> {
    parameters.iter().map(|parameter| parameter.name.clone()).collect()
}

/// Select authored methods and their enclosing generic frame without resolving annotations again.
fn nominal_methods(declaration: &Declaration) -> Option<(&str, &[TypeParam], &[Spanned<MethodDecl>])> {
    Some(match declaration {
        Declaration::Model(owner) => (&owner.name, &owner.type_params, &owner.methods),
        Declaration::Class(owner) => (&owner.name, &owner.type_params, &owner.methods),
        Declaration::Enum(owner) => (&owner.name, &owner.type_params, &owner.methods),
        Declaration::Newtype(owner) => (&owner.name, &owner.type_params, &owner.methods),
        Declaration::Trait(owner) => (&owner.name, &owner.type_params, &owner.methods),
        _ => return None,
    })
}

/// Select nominal fields that own checked member declarations.
fn nominal_fields(declaration: &Declaration) -> Option<&[Spanned<FieldDecl>]> {
    match declaration {
        Declaration::Model(owner) => Some(&owner.fields),
        Declaration::Class(owner) => Some(&owner.fields),
        _ => None,
    }
}

/// Borrow the collector's checked method candidates, including same-owner overloads.
fn checked_methods(
    kind: &SymbolKind,
) -> Option<(&HashMap<String, MethodInfo>, Option<&HashMap<String, Vec<MethodInfo>>>)> {
    Some(match kind {
        SymbolKind::Type(TypeInfo::Model(owner)) => (&owner.methods, Some(&owner.method_overloads)),
        SymbolKind::Type(TypeInfo::Class(owner)) => (&owner.methods, Some(&owner.method_overloads)),
        SymbolKind::Type(TypeInfo::Enum(owner)) => (&owner.methods, Some(&owner.method_overloads)),
        SymbolKind::Type(TypeInfo::Newtype(owner)) => (&owner.methods, Some(&owner.method_overloads)),
        SymbolKind::Trait(owner) => (&owner.methods, None),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::TypeChecker;
    use incan_semantics_core::SemanticSourceTargetKind;
    use incan_semantics_core::stable_identity::StableDeclarationLocation;
    use std::collections::BTreeMap;

    /// Source identities remain inspectable while the explicit execution diagnostic deliberately refuses these bodies.
    fn signatures(source: &str) -> Result<BTreeMap<String, String>, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        if let Err(errors) = checker.check_test_program(&program) {
            checker.errors = errors;
        }
        Ok(checker
            .type_info
            .declarations
            .source_identities
            .values()
            .filter_map(|identity| {
                Some((
                    identity.declaration_name.clone(),
                    identity.signature.as_ref()?.as_str().to_owned(),
                ))
            })
            .collect())
    }

    /// Canonical alias resolution preserves one key, while access modes on the same underlying scalar remain distinct.
    #[test]
    fn checked_input_modes_determine_source_signature() -> Result<(), Box<dyn std::error::Error>> {
        let mut keys = std::collections::BTreeSet::new();
        for mode in ["int", "Borrowed[int]", "BorrowedMut[int]", "Owned[int]"] {
            let source = format!("def take(value: {mode}) -> int:\n    return 1\n");
            let signatures = signatures(&source)?;
            keys.insert(signatures.get("take").ok_or("missing checked source identity")?.clone());
        }
        assert_eq!(keys.len(), 4);
        let direct = signatures("def take(value: Borrowed[int]) -> int:\n    return 1\n")?;
        let aliased = signatures("type Input = Borrowed[int]\ndef take(value: Input) -> int:\n    return 1\n")?;
        assert_eq!(direct.get("take"), aliased.get("take"));
        let native = signatures("def take(value: &int) -> int:\n    return 1\n")?;
        assert_eq!(direct.get("take"), native.get("take"));
        let parameter = incan_semantics_core::IncanCallableParam {
            name: Some("value".into()),
            // RFC 164: a `Borrowed[int]` parameter is the native `&int` parameter, with no contract mode of its own.
            ty: incan_semantics_core::IncanType::Ref(Box::new(incan_semantics_core::IncanType::Primitive(
                incan_semantics_core::IncanPrimitiveType::Int,
            ))),
            kind: incan_semantics_core::IncanCallableParamKind::Normal,
            has_default: false,
            is_partial_preset: false,
            is_mut: false,
            native_owned: false,
            input_access: incan_semantics_core::IncanInputAccess::Inferred,
        };
        let nominals = BTreeMap::new();
        let expected = super::SourceSignatureContext {
            nominals: &nominals,
            binders: &[],
        }
        .callable(
            &[parameter],
            &incan_semantics_core::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int),
            false,
        )
        .ok_or("missing expected source signature")?;
        assert_eq!(direct.get("take").map(String::as_str), Some(expected.as_str()));
        Ok(())
    }

    /// Enum variants retain their enclosing declaration in persistent identities even when a top-level declaration
    /// has the same spelling as one variant.
    #[test]
    fn enum_variant_source_identities_keep_their_owner() -> Result<(), Box<dyn std::error::Error>> {
        let source =
            "model Cancelled:\n    reason: str\n\nenum CompletionStatus:\n    Success\n    Failed\n    Cancelled\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["engine_messages".into()]));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;

        for name in ["Failed", "Cancelled"] {
            let canonical = checker
                .type_info
                .declarations
                .member_declaration_identities
                .values()
                .find(|identity| {
                    identity.kind == SemanticSourceTargetKind::Variant && identity.declaration_name == name
                })
                .ok_or_else(|| format!("missing canonical variant identity for {name}"))?;
            let stable = checker
                .type_info
                .declarations
                .source_identities
                .get(canonical)
                .ok_or_else(|| format!("missing stable variant identity for {name}"))?;
            let StableDeclarationLocation::Nested { owner, binding_ordinal } = &stable.location else {
                return Err(format!("variant {name} has no enclosing stable owner").into());
            };
            assert_eq!(owner.declaration_name, "CompletionStatus");
            assert_eq!(*binding_ordinal, 0);
        }
        Ok(())
    }

    /// Same-spelled fields on distinct nominal declarations retain their distinct enclosing owners.
    #[test]
    fn model_field_source_identities_keep_their_owner() -> Result<(), Box<dyn std::error::Error>> {
        let source = "model ProgramOutcome:\n    transaction: int\n\nmodel NativeSelection:\n    transaction: int\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["engine_programs".into()]));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;

        let fields = checker
            .type_info
            .declarations
            .member_declaration_identities
            .values()
            .filter(|identity| {
                identity.kind == SemanticSourceTargetKind::Field && identity.declaration_name == "transaction"
            })
            .collect::<Vec<_>>();
        assert_eq!(fields.len(), 2);
        let mut owners = fields
            .iter()
            .map(|canonical| {
                let stable = checker
                    .type_info
                    .declarations
                    .source_identities
                    .get(*canonical)
                    .ok_or("missing stable field identity")?;
                let StableDeclarationLocation::Nested { owner, binding_ordinal } = &stable.location else {
                    return Err("field has no enclosing stable owner");
                };
                assert_eq!(*binding_ordinal, 0);
                Ok(owner.declaration_name.clone())
            })
            .collect::<Result<Vec<_>, &str>>()?;
        owners.sort();
        assert_eq!(owners, ["NativeSelection", "ProgramOutcome"]);
        Ok(())
    }
}
