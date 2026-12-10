//! Indexed declarations shared by compact preflight and the rustc adapter.

use incan_mir_plan_native::{FunctionSlot, Local, ZipCarrier};
use std::collections::{HashMap, HashSet, hash_map::Entry};

use crate::plan::{
    Callee, CalleeKind, Constant, EnumDeclaration, ExternalFunction, Function, GenericEnumDeclaration,
    GenericModelDeclaration, ModelDeclaration, NativeAttribute, Operand, OperandKind, Parameter, Plan, PlanType,
    RvalueKind, SourceSpan, StatementKind, StaticCell, TerminatorKind,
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

/// Unit-wide declarations needed by native linkage and injected metadata.
pub(crate) struct NativeUnitDeclarations<'a> {
    pub(crate) models: &'a [ModelDeclaration],
    pub(crate) enums: &'a [EnumDeclaration],
    pub(crate) externals: &'a [ExternalFunction],
    pub(crate) zip_carriers: &'a [ZipCarrier],
}

impl<'a> From<&'a Plan> for NativeUnitDeclarations<'a> {
    /// Lend the unit's declaration tables independently of its executable products.
    fn from(plan: &'a Plan) -> Self {
        Self {
            models: &plan.models,
            enums: &plan.enums,
            externals: &plan.externals,
            zip_carriers: &plan.zip_carriers,
        }
    }
}

/// A native requirement already selected by one body producer, in source execution order.
pub(crate) enum NativeDeclarationUse<'a> {
    /// A Rust constant whose path must bind in this unit.
    RustItem(&'a str),
    /// A compiler-owned operation with a native declaration or metadata obligation.
    Call(&'a Callee),
}

/// The body producer's owned ABI effects and borrowed checked storage for one declaration.
pub(crate) struct NativeBodyDeclarations<'a> {
    pub(crate) callable: CallableDeclaration<'a>,
    pub(crate) locals: &'a [Local],
    pub(crate) uses: Vec<NativeDeclarationUse<'a>>,
}

impl<'a> NativeBodyDeclarations<'a> {
    /// Project a retained product's native requirements once. The declaration reader receives only these effects
    /// and never reads the blocks. A generated spawn carries captures exactly when its constructor has parameters.
    pub(crate) fn from_product(function: &'a Function) -> Self {
        let callable = CallableDeclaration::from(function);
        let mut uses = Vec::new();
        for block in &function.blocks {
            for statement in &block.statements {
                if let StatementKind::Assign(_, value) = &statement.kind
                    && let RvalueKind::Use(Operand {
                        kind: OperandKind::Literal(Constant::RustItem(path, _)),
                        ..
                    }) = &value.kind
                {
                    uses.push(NativeDeclarationUse::RustItem(path));
                }
            }
            if let TerminatorKind::Call(callee, ..) = &block.terminator.kind
                && retained_native_requirement(&callee.kind, !callable.parameters.is_empty())
            {
                uses.push(NativeDeclarationUse::Call(callee));
            }
        }
        Self {
            callable,
            locals: &function.locals,
            uses,
        }
    }
}

/// Select native declaration effects. Ordinary planned or already-declared external calls add no body effects.
fn retained_native_requirement(callee: &CalleeKind, has_parameters: bool) -> bool {
    match callee {
        CalleeKind::SpawnGenerator(..) => has_parameters,
        CalleeKind::StaticLoad(_)
        | CalleeKind::StaticMethod(..)
        | CalleeKind::LinkedStaticMethod(..)
        | CalleeKind::ClosureBody(..)
        | CalleeKind::ClosureBodyOnce(..)
        | CalleeKind::SharedCallableBody(_)
        | CalleeKind::FormatValue(..)
        | CalleeKind::FieldMetadata(..)
        | CalleeKind::InstallPanicHook(_)
        | CalleeKind::Foreign(_)
        | CalleeKind::CloneEnum(..)
        | CalleeKind::CloneModel(..) => true,
        _ => false,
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
        Self::from_parts(plan, &plan.functions, indexes)
    }

    /// Borrow the declaration tables separately from the positioned products that still lend callable headers.
    pub(crate) fn from_parts(plan: &'a Plan, functions: &'a [FunctionSlot], indexes: &'a DeclarationIndexes) -> Self {
        Self {
            models: &plan.models,
            enums: &plan.enums,
            generic_models: &plan.generic_models,
            generic_enums: &plan.generic_enums,
            statics: &plan.statics,
            externals: &plan.externals,
            span: &plan.span,
            programs: &plan.programs,
            functions,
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
