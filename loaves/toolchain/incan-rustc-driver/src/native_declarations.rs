//! Indexed declarations shared by compact preflight and the rustc adapter.

use incan_mir_plan_native::FunctionSlot;
use std::collections::{HashMap, HashSet, hash_map::Entry};

use crate::plan::{
    Callee, EnumDeclaration, ExternalFunction, Function, GenericEnumDeclaration, GenericModelDeclaration,
    ModelDeclaration, NativeAttribute, Parameter, Plan, PlanType, SourceSpan, StaticCell,
};

/// Stable positions in a compilation's native declaration roster. Metadata may refine values at the same positions.
pub(crate) struct DeclarationIndexes {
    functions: HashMap<String, usize>,
    repeated_functions: HashSet<usize>,
    externals: HashMap<String, Vec<usize>>,
}

impl DeclarationIndexes {
    /// Index the first function by name and every external in its admitted order.
    pub(crate) fn new(functions: &[FunctionSlot], externals: &[ExternalFunction]) -> Self {
        let mut function_positions = HashMap::with_capacity(functions.len());
        let mut repeated_functions = HashSet::new();
        for (position, function) in functions.iter().enumerate() {
            match function_positions.entry(function.name.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(position);
                }
                Entry::Occupied(slot) => {
                    repeated_functions.insert(*slot.get());
                }
            }
        }
        let mut external_positions: HashMap<String, Vec<usize>> = HashMap::new();
        for (position, external) in externals.iter().enumerate() {
            match external_positions.get_mut(&external.path) {
                Some(positions) => positions.push(position),
                None => {
                    external_positions.insert(external.path.clone(), vec![position]);
                }
            }
        }
        Self {
            functions: function_positions,
            repeated_functions,
            externals: external_positions,
        }
    }

    /// Find a callable declaration's position without reading an executable value.
    pub(crate) fn function(&self, name: &str) -> Option<usize> {
        self.functions.get(name).copied()
    }

    /// Lend the available exact equations for this path in declaration order.
    pub(crate) fn externals(&self, path: &str) -> &[usize] {
        self.externals.get(path).map_or(&[], Vec::as_slice)
    }
}

/// The callable data needed for native declaration injection and the checked conversion-root preflight.
pub(crate) struct CallableDeclaration<'a> {
    pub(crate) name: &'a str,
    pub(crate) parameters: &'a [Parameter],
    pub(crate) return_type: &'a PlanType,
    pub(crate) is_async: bool,
    /// Checked location of the declaration, shared with the authored native diagnostics.
    pub(crate) span: &'a SourceSpan,
    /// Exact callee a native constructor boxes without running its body.
    pub(crate) future_callee: Option<&'a Callee>,
    /// Checked source macro attributes in application order.
    pub(crate) attributes: &'a [NativeAttribute],
    /// Retained source reference binders of the inputs and result.
    pub(crate) signature_lifetimes: &'a [Vec<String>],
    /// Input slot whose loan a returned native carrier preserves.
    pub(crate) retained_result_source: i64,
    /// Type of the return slot and first input slot, when these slots exist.
    pub(crate) leading_slots: [Option<&'a PlanType>; 2],
}

impl<'a> From<&'a Function> for CallableDeclaration<'a> {
    /// Project the admitted declaration without borrowing its blocks or remaining locals.
    fn from(function: &'a Function) -> Self {
        Self {
            name: &function.name,
            parameters: &function.parameters,
            return_type: &function.return_type,
            is_async: function.is_async,
            span: &function.span,
            future_callee: function.future_callee.as_ref(),
            attributes: &function.attributes,
            signature_lifetimes: &function.signature_lifetimes,
            retained_result_source: function.retained_result_source,
            leading_slots: [function.locals.first(), function.locals.get(1)].map(|slot| slot.map(|local| &local.ty)),
        }
    }
}

/// All non-body inputs used by the validation pass. A body is supplied separately as one product at a time.
pub(crate) struct DeclarationInputs<'a> {
    pub(crate) models: &'a [ModelDeclaration],
    pub(crate) enums: &'a [EnumDeclaration],
    pub(crate) generic_models: &'a [GenericModelDeclaration],
    pub(crate) generic_enums: &'a [GenericEnumDeclaration],
    pub(crate) statics: &'a [StaticCell],
    pub(crate) externals: &'a [ExternalFunction],
    pub(crate) span: &'a SourceSpan,
    pub(crate) programs: &'a [String],
    functions: &'a [FunctionSlot],
    indexes: &'a DeclarationIndexes,
}

impl<'a> DeclarationInputs<'a> {
    /// Borrow declarations owned by the current producer. Its function slots are exposed only as compact headers.
    pub(crate) fn from_plan(plan: &'a Plan, indexes: &'a DeclarationIndexes) -> Self {
        Self {
            models: &plan.models,
            enums: &plan.enums,
            generic_models: &plan.generic_models,
            generic_enums: &plan.generic_enums,
            statics: &plan.statics,
            externals: &plan.externals,
            span: &plan.span,
            programs: &plan.programs,
            functions: &plan.functions,
            indexes,
        }
    }

    /// Lend callable headers in canonical order, including duplicates for validation.
    pub(crate) fn functions(&self) -> impl Iterator<Item = CallableDeclaration<'a>> {
        self.functions.iter().map(|slot| CallableDeclaration::from(&**slot))
    }

    /// Resolve a checked callable by exact name.
    pub(crate) fn function(&self, name: &str) -> Option<CallableDeclaration<'a>> {
        Some(CallableDeclaration::from(
            &*self.functions[self.indexes.function(name)?],
        ))
    }

    /// Resolve a checked bridge target and preserve the distinction between absent and ambiguous declarations.
    pub(crate) fn function_with_uniqueness(&self, name: &str) -> Option<(CallableDeclaration<'a>, bool)> {
        let position = self.indexes.function(name)?;
        Some((
            CallableDeclaration::from(&*self.functions[position]),
            !self.indexes.repeated_functions.contains(&position),
        ))
    }

    /// Resolve the admitted external equations for a path without scanning other externals.
    pub(crate) fn externals_for(&self, path: &str) -> impl Iterator<Item = &'a ExternalFunction> {
        self.indexes
            .externals(path)
            .iter()
            .map(|&position| &self.externals[position])
    }
}
