//! The trait instantiations a type's methods implement, paired by RFC 025's rule before source keys are frozen.

use std::collections::{BTreeMap, HashMap, HashSet};

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::surface::methods::clone_methods::{self, CloneMethodId};
use incan_lang::lang::traits::{self, TraitId};
use incan_semantics_core::body_ir::{ImplementedTrait, TraitImplementation};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use crate::ast::{Declaration, Program};
use crate::symbols::{MethodInfo, ResolvedType, SymbolKind, TypeBoundInfo, TypeInfo};

use super::super::derive_contract::comparison_supplies_trait;
use super::super::semantic_type_from_resolved;
use super::{MemberBindingSurface, TypeChecker};

/// One method an adoption asks for: the trait declaring it, that trait's type arguments and the instantiated method.
type Obligation = (String, Vec<ResolvedType>, MethodInfo);

impl TypeChecker {
    /// Record the trait instantiations each method of every source nominal type implements, from the collected
    /// adoptions and methods, before any key is frozen or any body is checked.
    pub(in crate::typechecker) fn record_implemented_traits(&mut self, program: &Program) {
        let mut implemented = BTreeMap::new();
        let clone_method = clone_methods::as_str(CloneMethodId::Clone);
        let eq_method = magic_methods::as_str(MagicMethodId::Eq);
        let mut authored_clones = Vec::new();
        let mut authored_equalities = Vec::new();
        for declaration in &program.declarations {
            let Some(name) = nominal_name(&declaration.node) else {
                continue;
            };
            let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get(id)) else {
                continue;
            };
            let Some((adoptions, overloads)) = adoptions_and_overloads(&symbol.kind) else {
                continue;
            };
            if !adoptions.is_empty() {
                self.implemented_by_overloads(adoptions, overloads, &mut implemented);
            }
            if overloads.contains_key(clone_method) && self.owner_has_automatic_clone(name) {
                authored_clones.push(name);
            }
            if overloads.contains_key(eq_method) {
                authored_equalities.push(name);
            }
        }
        self.type_info.declarations.implemented_traits = implemented;
        self.record_authored_standard_overrides(&authored_clones, TraitId::Clone, clone_method);
        self.record_authored_standard_overrides(&authored_equalities, TraitId::Eq, eq_method);
    }

    /// Project dependency method adoptions without installing own-module implementation facts. The source interface
    /// uses the ordinary overload pairing while its lexical trait bindings are still active.
    pub(in crate::typechecker) fn source_method_implementations(
        &self,
        program: &Program,
    ) -> BTreeMap<CanonicalSymbolId, Vec<ImplementedTrait>> {
        let mut implemented = BTreeMap::new();
        for declaration in &program.declarations {
            let Some(name) = nominal_name(&declaration.node) else {
                continue;
            };
            let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get(id)) else {
                continue;
            };
            let Some((adoptions, overloads)) = adoptions_and_overloads(&symbol.kind) else {
                continue;
            };
            if !adoptions.is_empty() {
                self.implemented_by_overloads(adoptions, overloads, &mut implemented);
            }
        }
        implemented
    }

    /// Retain the checked implementation of standard cloning and equality supplied by an authored method.
    /// Generic dispatch needs the exact declaration even when the owner has no written trait adoption.
    fn record_authored_standard_overrides(&mut self, owners: &[&str], trait_id: TraitId, method_name: &str) {
        if owners.is_empty() {
            return;
        }
        let trait_name = traits::as_str(trait_id);
        let Some(slot) = self.standard_trait_method(trait_name, method_name) else {
            return;
        };
        let Some(identity) = &slot.identity else {
            return;
        };
        let mut implementations = Vec::new();
        for &name in owners {
            let Some(owner_id) = self.symbols.lookup(name) else {
                continue;
            };
            let Some(owner) = self.symbols.identity_of(owner_id) else {
                continue;
            };
            let Some(symbol) = self.symbols.get(owner_id) else {
                continue;
            };
            let Some((_, overloads)) = adoptions_and_overloads(&symbol.kind) else {
                continue;
            };
            let self_ty = self.trait_conformance_self_type(name);
            let type_params = match &symbol.kind {
                SymbolKind::Type(TypeInfo::Class(info)) => info.type_params.as_slice(),
                SymbolKind::Type(TypeInfo::Model(info)) => info.type_params.as_slice(),
                SymbolKind::Type(TypeInfo::Enum(info)) => info.type_params.as_slice(),
                SymbolKind::Type(TypeInfo::Newtype(info)) => info.type_params.as_slice(),
                _ => continue,
            };
            let requirement = self.concretize_trait_method_requirement(&slot, &self_ty);
            let mut matching = overloads.get(method_name).into_iter().flatten().filter(|method| {
                method.owner.as_deref() == Some(name)
                    && method.has_body
                    && method.type_params.is_empty()
                    && method.trait_target.is_none()
                    && (trait_id != TraitId::Eq || comparison_supplies_trait(method, name, type_params))
                    && self.method_sigs_compatible(
                        &requirement,
                        &self.concretize_trait_method_requirement(method, &self_ty),
                    )
            });
            let (Some(method), None) = (matching.next(), matching.next()) else {
                continue;
            };
            if let Some(implementation) = &method.identity {
                implementations.push(TraitImplementation {
                    owner: owner.clone(),
                    method: identity.clone(),
                    implementation: implementation.clone(),
                    slot_arguments: Vec::new(),
                    type_arguments: Vec::new(),
                });
            }
        }
        self.type_info
            .declarations
            .checked_standard_implementations
            .extend(implementations);
    }

    /// Pair the methods of one name with the trait methods the adoptions ask for, on each receiver surface. A trait
    /// method no overload took in the pairing goes to the first overload that fills it, so one method that fills two
    /// instantiations implements both.
    fn implemented_by_overloads(
        &self,
        adoptions: &[TypeBoundInfo],
        overloads: &HashMap<String, Vec<MethodInfo>>,
        implemented: &mut BTreeMap<CanonicalSymbolId, Vec<ImplementedTrait>>,
    ) {
        let obligations = self.adoption_obligations(adoptions);
        for (method_name, group) in overloads {
            let Some(asked) = obligations.get(method_name) else {
                continue;
            };
            for surface in [MemberBindingSurface::Type, MemberBindingSurface::Instance] {
                let methods = group
                    .iter()
                    .filter(|method| surface.accepts_method(method))
                    .collect::<Vec<_>>();
                let asked = asked
                    .iter()
                    .filter(|(_, _, method)| surface.accepts_method(method))
                    .collect::<Vec<_>>();
                if methods.is_empty() || asked.is_empty() {
                    continue;
                }
                let pairing = self.pair_trait_overloads(
                    &methods,
                    &asked
                        .iter()
                        .map(|(origin, _, method)| (origin.as_str(), method))
                        .collect::<Vec<_>>(),
                );
                let mut filled = pairing
                    .iter()
                    .map(|paired| paired.iter().copied().collect::<Vec<_>>())
                    .collect::<Vec<_>>();
                for (index, (origin, _, expected)) in asked.iter().enumerate() {
                    if pairing.contains(&Some(index)) {
                        continue;
                    }
                    if let Some(method) = methods.iter().position(|method| {
                        self.method_trait_target_matches(method, origin)
                            && self.method_sigs_compatible(expected, method)
                    }) {
                        filled[method].push(index);
                    }
                }
                for (method, mut taken) in methods.iter().zip(filled) {
                    let Some(identity) = &method.identity else {
                        continue;
                    };
                    taken.sort_unstable();
                    let mut traits: Vec<ImplementedTrait> = Vec::new();
                    for (origin, arguments, slot) in taken.into_iter().map(|index| asked[index]) {
                        let callable_owner = slot
                            .identity
                            .as_ref()
                            .and_then(incan_semantics_core::body_ir::callable_slot_owner);
                        let Some(trait_identity) = callable_owner.or_else(|| self.trait_identity_named(origin)) else {
                            continue;
                        };
                        let arguments = arguments.iter().map(semantic_type_from_resolved).collect();
                        let instantiation = ImplementedTrait {
                            trait_identity,
                            arguments,
                        };
                        if !traits.contains(&instantiation) {
                            traits.push(instantiation);
                        }
                    }
                    if !traits.is_empty() {
                        implemented.insert(identity.clone(), traits);
                    }
                }
            }
        }
    }

    /// The methods each adoption asks for, its supertraits' included, by method name and in adoption order.
    fn adoption_obligations(&self, adoptions: &[TypeBoundInfo]) -> HashMap<String, Vec<Obligation>> {
        let mut obligations: HashMap<String, Vec<Obligation>> = HashMap::new();
        for adoption in adoptions {
            let Some(declared) = self.lookup_trait_info(&adoption.name) else {
                continue;
            };
            if adoption.type_args.len() != declared.type_params.len() {
                continue;
            }
            let instantiated;
            let info = if adoption.type_args.is_empty() {
                declared
            } else {
                instantiated = self.instantiate_trait_info(declared, &adoption.type_args);
                &instantiated
            };
            let mut entries = Vec::new();
            self.collect_instantiated_trait_method_entries(
                &adoption.name,
                info,
                &adoption.type_args,
                adoption.module_path.as_deref(),
                &mut HashSet::new(),
                &mut entries,
            );
            for entry in entries {
                obligations.entry(entry.method_name).or_default().push((
                    entry.origin_trait,
                    entry.origin_type_args,
                    entry.info,
                ));
            }
        }
        obligations
    }

    /// Pair each overload, in declaration order, with the first trait method it fills that no earlier overload took.
    /// This is RFC 025's rule, by which two overloads of one call shape implement two instantiations of one trait.
    pub(super) fn pair_trait_overloads(
        &self,
        overloads: &[&MethodInfo],
        obligations: &[(&str, &MethodInfo)],
    ) -> Vec<Option<usize>> {
        let mut taken = vec![false; obligations.len()];
        let mut pairing = Vec::with_capacity(overloads.len());
        for overload in overloads {
            let paired = obligations.iter().enumerate().position(|(index, (origin, expected))| {
                !taken[index]
                    && self.method_trait_target_matches(overload, origin)
                    && self.method_sigs_compatible(expected, overload)
            });
            if let Some(index) = paired {
                taken[index] = true;
            }
            pairing.push(paired);
        }
        pairing
    }

    /// The checked declaration of the trait an obligation names.
    pub(super) fn trait_identity_named(&self, name: &str) -> Option<CanonicalSymbolId> {
        if name.starts_with("pub::") {
            let (path, member) = self.resolve_bound_trait_path(name)?;
            return self.package_trait_declaration(&path, &member);
        }
        self.symbols
            .lookup(name)
            .and_then(|symbol| self.symbols.identity_of(symbol))
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Trait)
            .cloned()
    }
}

/// The name of a type that can adopt traits and declare methods.
fn nominal_name(declaration: &Declaration) -> Option<&str> {
    Some(match declaration {
        Declaration::Model(owner) => &owner.name,
        Declaration::Class(owner) => &owner.name,
        Declaration::Enum(owner) => &owner.name,
        Declaration::Newtype(owner) => &owner.name,
        _ => return None,
    })
}

/// A collected type's trait adoptions and its methods grouped by name.
fn adoptions_and_overloads(kind: &SymbolKind) -> Option<(&[TypeBoundInfo], &HashMap<String, Vec<MethodInfo>>)> {
    Some(match kind {
        SymbolKind::Type(TypeInfo::Model(owner)) => (&owner.trait_adoptions, &owner.method_overloads),
        SymbolKind::Type(TypeInfo::Class(owner)) => (&owner.trait_adoptions, &owner.method_overloads),
        SymbolKind::Type(TypeInfo::Enum(owner)) => (&owner.trait_adoptions, &owner.method_overloads),
        SymbolKind::Type(TypeInfo::Newtype(owner)) => (&owner.trait_adoptions, &owner.method_overloads),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use incan_semantics_core::{IncanPrimitiveType, IncanType};

    use super::TypeChecker;

    /// The trait `Tag` and the head of a model `Boxed` that adopts it for `int` and for `str`.
    const TAGGED: &str = "trait Tag[T]:\n    def label(self) -> str: ...\n\nmodel Boxed with (Tag[int], Tag[str]):\n    \
                          n: int = 0\n";

    /// The arguments of the `Tag` instantiations each method `label` of `source` implements, in declaration order.
    fn implemented_labels(source: &str) -> Result<Vec<Vec<Vec<IncanType>>>, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["tags".into()]));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut labels = Vec::new();
        for (method, traits) in &checker.type_info.declarations.implemented_traits {
            if method.declaration_name != "label" {
                continue;
            }
            let mut arguments = Vec::new();
            for implemented in traits {
                assert_eq!(implemented.trait_identity.declaration_name, "Tag");
                arguments.push(implemented.arguments.clone());
            }
            labels.push((method.declaration_span.start, arguments));
        }
        labels.sort_by_key(|(start, _)| *start);
        Ok(labels.into_iter().map(|(_, arguments)| arguments).collect())
    }

    /// The primitive type `primitive`.
    fn primitive(primitive: IncanPrimitiveType) -> Vec<IncanType> {
        vec![IncanType::Primitive(primitive)]
    }

    /// Two methods of one name and signature implement the two instantiations in the order the type adopts them.
    #[test]
    fn two_methods_of_one_signature_implement_one_instantiation_each() -> Result<(), Box<dyn std::error::Error>> {
        let methods = "\n    def label(self) -> str:\n        return \"int\"\n\n    def label(self) -> str:\n        \
                       return \"str\"\n";
        let labels = implemented_labels(&format!("{TAGGED}{methods}"))?;
        assert_eq!(
            labels,
            [
                [primitive(IncanPrimitiveType::Int)],
                [primitive(IncanPrimitiveType::Str)]
            ]
        );
        Ok(())
    }

    /// One method that fills both instantiations implements both.
    #[test]
    fn one_method_implements_every_instantiation_it_fills() -> Result<(), Box<dyn std::error::Error>> {
        let method = "\n    def label(self) -> str:\n        return \"either\"\n";
        let labels = implemented_labels(&format!("{TAGGED}{method}"))?;
        assert_eq!(
            labels,
            [[primitive(IncanPrimitiveType::Int), primitive(IncanPrimitiveType::Str)]]
        );
        Ok(())
    }

    /// The two `label` methods of one signature that `Boxed` declares for `Tag[int]` and `Tag[str]`.
    const LABELS: &str = "\n    def label(self) -> str:\n        return \"int\"\n\n    def label(self) -> str:\n        \
                          return \"str\"\n";

    /// The hint a same-signature ambiguity of `Boxed().label()` gives: only a bound can select one instantiation.
    const LABEL_BOUND_HINT: &str = "Select one instantiation with a generic bound: in `def label_of[T with Tag[int]](value: \
                                    T) -> str`, `value.label()` calls the `Tag[int]` method";

    /// The hint offered when the candidates' parameter types differ.
    const ARGUMENTS_HINT: &str = "Pass arguments whose types only one candidate's parameters accept";

    /// The hint offered when the candidates' result types differ.
    const EXPECTED_RESULT_HINT: &str = "Give the call an expected result type that only one candidate returns";

    /// Check `source` as the module `tags` through the test helpers that refuse internal names in diagnostic text.
    fn check_tags(source: &str) -> Result<Result<(), Vec<crate::diagnostics::CompileError>>, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["tags".into()]));
        Ok(checker.check_test_program(&program))
    }

    /// The one ambiguity `source` is refused with: its message, notes and hints.
    fn ambiguity(source: &str) -> Result<(String, Vec<String>, Vec<String>), Box<dyn std::error::Error>> {
        let Err(errors) = check_tags(source)? else {
            return Err("the ambiguous call was accepted".into());
        };
        let [error] = errors.as_slice() else {
            return Err(format!("expected one error, found {errors:?}").into());
        };
        Ok((error.message.clone(), error.notes().to_vec(), error.hints().to_vec()))
    }

    /// A model `Boxed` that adopts `Tag[int]` and `Tag[str]` of a trait `Tag[T]` declaring `member`, with the two
    /// methods `methods` in that order and a `main` whose body is `call`.
    fn tagged(member: &str, methods: [&str; 2], call: &str) -> String {
        let [first, second] = methods;
        format!(
            "trait Tag[T]:\n    {member}: ...\n\nmodel Boxed with (Tag[int], Tag[str]):\n    n: int = 0\n\n    \
             {first}\n\n    {second}\n\ndef main() -> None:\n    {call}\n"
        )
    }

    /// A direct call of a method that two methods of one signature declare stays the checker's ambiguity error: the
    /// receiver does not say which instantiation it means. The diagnostic names both instantiations, and since neither
    /// the arguments nor an expected result type can choose, it offers only RFC 025's bound form (#3789).
    #[test]
    fn a_direct_call_of_two_methods_of_one_signature_stays_ambiguous() -> Result<(), Box<dyn std::error::Error>> {
        let source = format!("{TAGGED}{LABELS}\ndef main() -> None:\n    println(Boxed().label())\n");
        let (message, notes, hints) = ambiguity(&source)?;
        assert_eq!(message, "Ambiguous trait method call 'label'");
        assert_eq!(notes, ["Candidates: `Tag[int].label`, `Tag[str].label`"]);
        assert_eq!(hints, [LABEL_BOUND_HINT]);
        Ok(())
    }

    /// Candidates whose parameter types differ are selected by the arguments, so that is the only fix offered; they
    /// are named in the order the type adopts their instantiations, not the order it declares the methods.
    #[test]
    fn candidates_of_different_parameter_types_offer_the_arguments() -> Result<(), Box<dyn std::error::Error>> {
        let source = tagged(
            "def put(self, value: Option[T]) -> str",
            [
                "def put(self, value: Option[str]) -> str:\n        return \"str\"",
                "def put(self, value: Option[int]) -> str:\n        return \"int\"",
            ],
            "println(Boxed().put(None))",
        );
        let (_, notes, hints) = ambiguity(&source)?;
        assert_eq!(notes, ["Candidates: `Tag[int].put`, `Tag[str].put`"]);
        assert_eq!(hints, [ARGUMENTS_HINT]);
        Ok(())
    }

    /// Candidates whose result types differ are selected by an expected result type, so that is the only fix offered.
    #[test]
    fn candidates_of_different_result_types_offer_an_expected_type() -> Result<(), Box<dyn std::error::Error>> {
        let source = tagged(
            "def get(self) -> T",
            [
                "def get(self) -> int:\n        return 1",
                "def get(self) -> str:\n        return \"one\"",
            ],
            "println(Boxed().get())",
        );
        let (_, notes, hints) = ambiguity(&source)?;
        assert_eq!(notes, ["Candidates: `Tag[int].get`, `Tag[str].get`"]);
        assert_eq!(hints, [EXPECTED_RESULT_HINT]);
        Ok(())
    }

    /// Candidates that differ in both offer both fixes, and no bound.
    #[test]
    fn candidates_that_differ_in_both_offer_both_fixes() -> Result<(), Box<dyn std::error::Error>> {
        let source = tagged(
            "def pick(self, value: Option[T]) -> T",
            [
                "def pick(self, value: Option[int]) -> int:\n        return 1",
                "def pick(self, value: Option[str]) -> str:\n        return \"one\"",
            ],
            "println(Boxed().pick(None))",
        );
        let (_, notes, hints) = ambiguity(&source)?;
        assert_eq!(notes, ["Candidates: `Tag[int].pick`, `Tag[str].pick`"]);
        assert_eq!(hints, [ARGUMENTS_HINT, EXPECTED_RESULT_HINT]);
        Ok(())
    }

    /// A value bounded by both instantiations reports the same ambiguity through the bounds, from the same decision.
    #[test]
    fn a_value_bounded_by_both_instantiations_names_both() -> Result<(), Box<dyn std::error::Error>> {
        let call = "\ndef both[T with (Tag[int], Tag[str])](value: T) -> str:\n    return value.label()\n";
        let source = format!("{TAGGED}{LABELS}{call}");
        let (_, notes, hints) = ambiguity(&source)?;
        assert_eq!(notes, ["Candidates: `Tag[int].label`, `Tag[str].label`"]);
        assert_eq!(hints, [LABEL_BOUND_HINT]);
        Ok(())
    }

    /// The bound form the hint offers is accepted, as is RFC 025's rule 3 example of a bound through a type parameter.
    #[test]
    fn a_bound_that_names_one_instantiation_selects_it() -> Result<(), Box<dyn std::error::Error>> {
        let functions = "\ndef label_of[T with Tag[int]](value: T) -> str:\n    return value.label()\n\ndef show[F, T \
                         with Tag[F]](value: T) -> str:\n    return value.label()\n\ndef main() -> None:\n    \
                         println(label_of(Boxed()))\n    println(show[str, Boxed](Boxed()))\n";
        let source = format!("{TAGGED}{LABELS}{functions}");
        check_tags(&source)?.map_err(|errors| format!("{errors:?}"))?;
        Ok(())
    }

    /// The module `tags` a consumer imports: `Boxed` with its two `label` methods of one signature, and `Single` with a
    /// public method declared once and an unmarked one.
    const TAGS_MODULE: &str = "pub trait Tag[T]:\n    def label(self) -> str: ...\n\npub model Boxed with (Tag[int], \
                               Tag[str]):\n    pub n: int = 0\n\n    def label(self) -> str:\n        return \"int\"\n\n    \
                               def label(self) -> str:\n        return \"str\"\n\npub model Single:\n    pub n: int = \
                               0\n\n    pub def name(self) -> str:\n        return \"single\"\n\n    def hidden(self) -> \
                               str:\n        return \"hidden\"\n";

    /// Check `body` as the `main` of a consumer that imports with `import`, against the module `tags`, through the test
    /// helpers that refuse internal names in diagnostic text.
    fn check_consumer(import: &str, body: &str) -> Result<Result<(), Vec<crate::diagnostics::CompileError>>, String> {
        let parse = |source: &str| {
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
        };
        let tags = parse(TAGS_MODULE)?;
        let consumer = parse(&format!("{import}\n\ndef main() -> None:\n    {body}\n"))?;
        let mut checker = TypeChecker::new();
        Ok(checker.check_test_program_with_imports(&consumer, &[("tags", &tags)]))
    }

    /// The one error `body` is refused with in a consumer that imports with `import`: its message, notes and hints.
    fn consumer_error(
        import: &str,
        body: &str,
    ) -> Result<(String, Vec<String>, Vec<String>), Box<dyn std::error::Error>> {
        let Err(errors) = check_consumer(import, body)? else {
            return Err(format!("`{body}` was accepted").into());
        };
        let [error] = errors.as_slice() else {
            return Err(format!("expected one error, found {errors:?}").into());
        };
        Ok((error.message.clone(), error.notes().to_vec(), error.hints().to_vec()))
    }

    /// A value built through its module path is an instance of its declaration, so a call of its methods goes through
    /// the one method resolution a value of the imported name goes through: the same-signature ambiguity is refused
    /// with the same diagnostic, candidates and hint included (#3843).
    #[test]
    fn a_call_through_a_module_path_is_ambiguous_as_through_the_imported_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let by_path = consumer_error("import tags", "println(tags.Boxed().label())")?;
        let by_name = consumer_error("from tags import Boxed", "println(Boxed().label())")?;
        assert_eq!(by_path, by_name);
        let (message, notes, hints) = by_path;
        assert_eq!(message, "Ambiguous trait method call 'label'");
        assert_eq!(notes, ["Candidates: `Tag[int].label`, `Tag[str].label`"]);
        assert_eq!(hints, [LABEL_BOUND_HINT]);
        let in_parentheses = consumer_error("import tags", "println((tags.Boxed()).label())")?;
        assert_eq!(in_parentheses.0, "Ambiguous trait method call 'label'");
        Ok(())
    }

    /// A method declared once is selected through a module path and gives the call its declared result type, and an
    /// unmarked method stays private to its type however the value is built (#3843).
    #[test]
    fn a_method_declared_once_is_typed_through_a_module_path() -> Result<(), Box<dyn std::error::Error>> {
        check_consumer("import tags", "name: str = tags.Single().name()")?.map_err(|errors| format!("{errors:?}"))?;
        let (message, _, _) = consumer_error("import tags", "count: int = tags.Single().name()")?;
        assert_eq!(
            message,
            "Assignment to 'count' has type mismatch: expected 'Int', found 'Str'"
        );
        let by_path = consumer_error("import tags", "println(tags.Single().hidden())")?;
        let by_name = consumer_error("from tags import Single", "println(Single().hidden())")?;
        assert_eq!(by_path, by_name);
        assert_eq!(by_path.0, "Method 'hidden' on 'Single' is private");
        Ok(())
    }

    /// A method its declaration does not have is refused through a module path as through the imported name, on an
    /// instance and on the type (#3843).
    #[test]
    fn a_missing_method_is_refused_through_a_module_path() -> Result<(), Box<dyn std::error::Error>> {
        let by_path = consumer_error("import tags", "println(tags.Single().missing())")?;
        let by_name = consumer_error("from tags import Single", "println(Single().missing())")?;
        assert_eq!(by_path, by_name);
        assert_eq!(by_path.0, "Type 'Single' has no method 'missing(...)'");
        let (message, _, _) = consumer_error("import tags", "println(tags.Single.missing())")?;
        assert_eq!(message, "Type 'Single' has no method 'missing(...)'");
        Ok(())
    }
}
