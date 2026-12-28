//! Automatic native traits of union storage, without granting a deferred producer Clone, Debug or equality.

use crate::decls::has_derive;
use crate::plan_indices::table_position;
use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{
    EnumDeclaration, PlanType, carrier_position, is_carrier_index, list_leaf_type, tuple_element_type,
};
use incan_semantics_core::body_ir::{EnumDeclaration as SourceEnumDeclaration, NominalDeclaration};
use std::collections::HashMap;

/// The automatic native traits a union carrier can derive: each holds only when every payload provides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnionTraits {
    pub(crate) clone: bool,
    pub(crate) debug: bool,
    /// Two values of the union are equal when they hold the same member and that member's values are equal.
    pub(crate) equality: bool,
    /// The equality is total (`Eq`): every member's is, so no member is a floating-point value.
    pub(crate) total: bool,
    /// Every member hashes, so a union with a total equality can be a set element or a dict key.
    pub(crate) hash: bool,
}

impl UnionTraits {
    const ALL: Self = Self {
        clone: true,
        debug: true,
        equality: true,
        total: true,
        hash: true,
    };
    const NONE: Self = Self {
        clone: false,
        debug: false,
        equality: false,
        total: false,
        hash: false,
    };
    /// Clone and Debug without equality.
    const UNEQUAL: Self = Self {
        clone: true,
        debug: true,
        equality: false,
        total: false,
        hash: false,
    };

    /// A checked source declaration provides its automatic Clone and Debug, and the equality and hash it declares.
    fn declared(equality: bool, total: bool, hash: bool) -> Self {
        Self {
            equality,
            total: equality && total,
            hash,
            ..Self::ALL
        }
    }

    /// The same traits without a hash: a native set or map, which hashes no value of its own.
    fn unhashed(self) -> Self {
        Self { hash: false, ..self }
    }

    /// Keep what both requirements provide.
    fn combine(&mut self, next: Self) {
        self.clone &= next.clone;
        self.debug &= next.debug;
        self.equality &= next.equality;
        self.total &= next.total;
        self.hash &= next.hash;
    }
}

/// The checked source declarations a payload's nominal owner indexes.
pub(crate) struct SourceOwners<'a> {
    pub(crate) nominals: &'a [NominalDeclaration],
    pub(crate) enums: &'a [SourceEnumDeclaration],
}

/// Determine every native trait in one affected-layout walk. Declared source nominals already satisfy their
/// automatic Clone/Debug checks and compare through their checked equality; intrinsic carriers instead inherit the
/// capabilities of their actual payloads.
pub(crate) fn capabilities(
    members: &[PlanType],
    owners: &SourceOwners<'_>,
    intrinsics: &[EnumDeclaration],
) -> UnionTraits {
    let mut walk = Walk {
        owners,
        intrinsics,
        retained: HashMap::new(),
    };
    walk.fields(members.iter())
}

/// One walk's tables and the intrinsic owners it already settled.
struct Walk<'a, 'b> {
    owners: &'a SourceOwners<'b>,
    intrinsics: &'a [EnumDeclaration],
    retained: HashMap<i64, UnionTraits>,
}

impl Walk<'_, '_> {
    /// Cache each reached intrinsic owner once, and combine independent payload contracts without scanning siblings.
    fn payload(&mut self, ty: &PlanType) -> UnionTraits {
        match ty {
            PlanType::Generator(..)
            | PlanType::Future(_)
            | PlanType::ListIntoIter(..)
            | PlanType::ClosureOnce(_)
            | PlanType::NativeClosureOnce(..)
            | PlanType::BorrowingClosureOnce(_)
            | PlanType::ExclusiveClosure(_)
            | PlanType::LendingClosure(_) => UnionTraits::NONE,
            PlanType::Closure(_) | PlanType::SharedCallable(_) => UnionTraits {
                clone: true,
                debug: false,
                equality: false,
                total: false,
                hash: false,
            },
            PlanType::NativeClosure(..) | PlanType::NativeTraitObject(..) => UnionTraits::NONE,
            PlanType::BorrowingClosure(_) => UnionTraits::NONE,
            PlanType::ScalarMutRef(_)
            | PlanType::StringMutRef
            | PlanType::ModelMutRef(..)
            | PlanType::EnumMutRef(..)
            | PlanType::ListMutRef(..)
            | PlanType::SetMutRef(_)
            | PlanType::DictMutRef(..)
            | PlanType::TupleMutRef(_)
            | PlanType::GeneratorMutRef(..)
            | PlanType::SliceMutRef(_)
            | PlanType::NativeArrayMutRef(..)
            | PlanType::ExclusiveClosureRef(_)
            | PlanType::LendingClosureRef(_) => UnionTraits::NONE,
            // Storage without a native equality the checker can name keeps its Clone and Debug.
            PlanType::TypeToken(_)
            | PlanType::ValidationError
            | PlanType::ValidationErrorRef
            | PlanType::RangeValue
            | PlanType::ZipIterator(..)
            | PlanType::ZipIteratorRef(..)
            | PlanType::GeneratorYield(..)
            | PlanType::GeneratorYieldRef(..)
            | PlanType::FunctionPointer(_)
            | PlanType::FunctionItem(..)
            | PlanType::ClosureRef(_)
            | PlanType::BorrowingClosureRef(_)
            | PlanType::CallableArguments(_)
            | PlanType::RawPointer(..)
            | PlanType::Trait(_)
            | PlanType::HashedIterator(_)
            | PlanType::Parameter(..)
            | PlanType::Applied(..) => UnionTraits::UNEQUAL,
            // A floating-point value compares, but not totally.
            PlanType::Float | PlanType::F32 | PlanType::F64 => UnionTraits::declared(true, false, false),
            // A fixed-precision decimal compares by value totally and hashes.
            PlanType::Decimal => UnionTraits::declared(true, true, true),
            PlanType::Enum(owner, _) | PlanType::EnumRef(owner, _) if is_carrier_index(*owner) => self.carrier(*owner),
            PlanType::Enum(owner, _) | PlanType::EnumRef(owner, _) => {
                let derives = self
                    .owners
                    .enums
                    .get(table_position(*owner))
                    .map(|declaration| &declaration.derives);
                UnionTraits::declared(
                    derives.is_some_and(|derives| has_derive(derives, DeriveId::PartialEq)),
                    derives.is_some_and(|derives| has_derive(derives, DeriveId::Eq)),
                    derives.is_some_and(|derives| has_derive(derives, DeriveId::Hash)),
                )
            }
            PlanType::Model(owner, _) | PlanType::ModelRef(owner, _) => {
                let declaration = self.owners.nominals.get(table_position(*owner));
                UnionTraits::declared(
                    declaration.is_some_and(|declaration| {
                        has_derive(&declaration.derives, DeriveId::PartialEq)
                            || declaration.comparison_equality.is_some()
                    }),
                    declaration.is_some_and(|declaration| has_derive(&declaration.derives, DeriveId::Eq)),
                    declaration.is_some_and(|declaration| has_derive(&declaration.derives, DeriveId::Hash)),
                )
            }
            PlanType::Tuple(fields) | PlanType::TupleRef(fields) => {
                let mut result = UnionTraits::ALL;
                for field in fields {
                    result.combine(self.payload(&tuple_element_type(field)));
                }
                result
            }
            PlanType::List(leaf, _) | PlanType::ListRef(leaf, _) => self.payload(&list_leaf_type(leaf)),
            PlanType::Set(leaf) | PlanType::SetRef(leaf) => self.payload(&list_leaf_type(leaf)).unhashed(),
            PlanType::Dict(key, value) | PlanType::DictRef(key, value) => {
                let mut result = self.payload(&list_leaf_type(key));
                result.combine(self.payload(&list_leaf_type(value)));
                result.unhashed()
            }
            // A shared view compares, clones and prints through what it views.
            PlanType::NativeArray(fields, _)
            | PlanType::NativeArrayRef(fields, _)
            | PlanType::NativeSlice(fields)
            | PlanType::SliceRef(fields)
            | PlanType::ScalarRef(fields)
            | PlanType::Boxed(fields) => self.fields(fields.iter()),
            // A baked collection is cloned and printed by its own type and compares through its elements.
            PlanType::FrozenCollection(_, elements) | PlanType::FrozenCollectionRef(_, elements) => {
                let elements = self.fields(elements.iter());
                UnionTraits::declared(elements.equality, elements.total, false)
            }
            _ => UnionTraits::ALL,
        }
    }

    /// An intrinsic carrier's traits are those of its payloads; a layout cycle provides no automatic trait evidence.
    fn carrier(&mut self, owner: i64) -> UnionTraits {
        if let Some(result) = self.retained.get(&owner) {
            return *result;
        }
        self.retained.insert(owner, UnionTraits::NONE);
        let intrinsics = self.intrinsics;
        let result = intrinsics
            .get(table_position(carrier_position(owner)))
            .map_or(UnionTraits::NONE, |declaration| {
                self.fields(declaration.variants.iter().flat_map(|variant| variant.fields.iter()))
            });
        self.retained.insert(owner, result);
        result
    }

    /// Read each reached field once and retain the independent requirements.
    fn fields<'t>(&mut self, types: impl Iterator<Item = &'t PlanType>) -> UnionTraits {
        let mut result = UnionTraits::ALL;
        for ty in types {
            result.combine(self.payload(ty));
        }
        result
    }
}
