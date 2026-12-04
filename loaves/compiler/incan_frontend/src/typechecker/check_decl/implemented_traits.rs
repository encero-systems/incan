//! The trait instantiations a type's methods implement, paired by RFC 025's rule before source keys are frozen.

use std::collections::{BTreeMap, HashMap, HashSet};

use incan_semantics_core::body_ir::ImplementedTrait;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use crate::ast::{Declaration, Program};
use crate::symbols::{MethodInfo, ResolvedType, SymbolKind, TypeBoundInfo, TypeInfo};

use super::super::semantic_type_from_resolved;
use super::{MemberBindingSurface, TypeChecker};

/// One method an adoption asks for: the trait declaring it, that trait's type arguments and the instantiated method.
type Obligation = (String, Vec<ResolvedType>, MethodInfo);

impl TypeChecker {
    /// Record the trait instantiations each method of every source nominal type implements, from the collected
    /// adoptions and methods, before any key is frozen or any body is checked.
    pub(in crate::typechecker) fn record_implemented_traits(&mut self, program: &Program) {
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
        self.type_info.declarations.implemented_traits = implemented;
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
                        Self::method_trait_target_matches(method, origin)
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
                    for (origin, arguments, _) in taken.into_iter().map(|index| asked[index]) {
                        let Some(trait_identity) = self.trait_identity_named(origin) else {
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
                    && Self::method_trait_target_matches(overload, origin)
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
    fn trait_identity_named(&self, name: &str) -> Option<CanonicalSymbolId> {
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

    /// A direct call of a method that two methods of one signature declare stays the checker's ambiguity error: the
    /// receiver does not say which instantiation it means.
    #[test]
    fn a_direct_call_of_two_methods_of_one_signature_stays_ambiguous() -> Result<(), Box<dyn std::error::Error>> {
        let methods = "\n    def label(self) -> str:\n        return \"int\"\n\n    def label(self) -> str:\n        \
                       return \"str\"\n\ndef main() -> None:\n    println(Boxed().label())\n";
        let source = format!("{TAGGED}{methods}");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["tags".into()]));
        let Err(errors) = checker.check_test_program(&program) else {
            return Err("the direct call was accepted".into());
        };
        let messages = errors.iter().map(|error| error.message.as_str()).collect::<Vec<_>>();
        assert_eq!(messages, ["Ambiguous trait method call 'label'"]);
        Ok(())
    }
}
