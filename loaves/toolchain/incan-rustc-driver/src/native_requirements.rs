//! Native declaration inputs kept by both placements before constructing the rustc session.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::NativeBodyUse;
use serde::{Deserialize, Serialize};

use crate::closures::{CaptureTransfer, capture_transfer};
use crate::native_crates::callee_root;
use crate::native_declarations::{CallableDeclaration, NativeBodyDeclarations, NativeUnitDeclarations};
#[cfg(test)]
use crate::plan::Plan;
use crate::plan::{Callee, CalleeKind, ForeignFunction, PlanType};

/// An exact foreign declaration and the first frame that requires it, in diagnostic order.
#[derive(Serialize, Deserialize)]
pub(crate) struct ForeignUse {
    /// First function that requires this occurrence, used for a typed refusal.
    pub(crate) owner: String,
    /// Exact verified foreign signature and link capability.
    pub(crate) declaration: ForeignFunction,
}

/// One storage operation that needs a native guarded forwarder and a result check.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum GuardUse<'a> {
    Local(i64, &'a str),
    Linked(&'a str, &'a str),
}

/// A guarded method's exact checked storage identity and native helper.
#[derive(Serialize, Deserialize)]
pub(crate) enum StaticGuard {
    /// A cell declared by this unit, named by its slot and helper.
    Local(i64, String),
    /// A producer-owned cell, named by its accessor path and consumer helper.
    Linked(String, String),
}

impl GuardUse<'_> {
    /// Keep a distinct selected method independently of the executable operand that calls it.
    fn retain(self) -> StaticGuard {
        match self {
            Self::Local(slot, method) => StaticGuard::Local(slot, method.to_owned()),
            Self::Linked(path, method) => StaticGuard::Linked(path.to_owned(), method.to_owned()),
        }
    }
}

/// Native Clone obligations for one boxed callback's captures, in parameter order.
#[derive(Serialize, Deserialize)]
pub(crate) struct ClosureCloneUse {
    pub(crate) owner: String,
    pub(crate) captures: Vec<PlanType>,
}

/// Exact metadata needed by a boxed closure's injected callback.
#[derive(Serialize, Deserialize)]
pub(crate) struct LiftedClosure {
    /// Symbol of the frame that executes the checked closure body.
    pub(crate) evaluator: String,
    /// Arity named by the constructor and checked against rustc's inferred environment.
    pub(crate) arity: i64,
    /// The callback owns its environment for a consuming closure.
    pub(crate) consumes: bool,
    /// The declared callable object accepts an exclusive receiver.
    pub(crate) exclusive: bool,
    /// At least one capture itself needs an exclusive receiver.
    pub(crate) has_exclusive_capture: bool,
    /// Transfer each capture in constructor parameter order.
    pub(crate) transfers: Vec<CaptureTransfer>,
    /// Diagnostic location of the constructor's call to the evaluator.
    pub(crate) span: crate::plan::SourceSpan,
}

impl LiftedClosure {
    /// Project the capture ABI once from the eager producer's exact constructor declaration.
    fn new(
        frame: &CallableDeclaration<'_>,
        evaluator: String,
        arity: i64,
        lifted: Option<CallableDeclaration<'_>>,
    ) -> Self {
        let consumes = matches!(
            frame.return_type,
            PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_)
        );
        let exclusive = matches!(
            frame.return_type,
            PlanType::ExclusiveClosure(_) | PlanType::LendingClosure(_)
        );
        let transfers = frame
            .parameters
            .iter()
            .enumerate()
            .map(|(slot, capture)| {
                let input = lifted
                    .as_ref()
                    .and_then(|callee| callee.parameters.get(slot))
                    .map(|parameter| &parameter.ty);
                capture_transfer(consumes, exclusive, &capture.ty, input)
            })
            .collect::<Vec<_>>();
        let has_exclusive_capture = transfers
            .iter()
            .any(|mode| matches!(mode, CaptureTransfer::Reborrow | CaptureTransfer::BorrowOwned));
        Self {
            evaluator,
            arity,
            consumes,
            exclusive,
            has_exclusive_capture,
            transfers,
            span: frame.span.clone(),
        }
    }
}

/// Declaration inputs for the native environments rustc injects around one executable owner.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct InjectedBody {
    /// The first producer call with an explicit capture environment.
    pub(crate) generator: Option<Callee>,
    /// The lifted evaluator symbol and source-ordered capture arity.
    pub(crate) closure: Option<LiftedClosure>,
    /// The generated declaration implements a shared callable constructor.
    pub(crate) shared: bool,
    /// Local generic callees named by the checked body for Rust source reachability.
    pub(crate) open_callees: Vec<Callee>,
}

/// Native linkage and metadata obligations consumed independently of the executable frame inventory.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct NativeRequirements {
    pub(crate) roots: BTreeSet<String>,
    pub(crate) nominal_paths: BTreeMap<String, String>,
    /// Foreign calls in first-use order, including conflicts that the foreign declaration reader must refuse.
    pub(crate) foreign: Vec<ForeignUse>,
    /// The first clone obligation for each nominal owner, preserving refusal priority.
    pub(crate) clone_bounds: Vec<Callee>,
    /// Closure captures which the injected AST or callback MIR clones.
    pub(crate) closure_clones: Vec<ClosureCloneUse>,
    /// Cells with a selected local load operation, besides the Loaf's separately declared exports.
    pub(crate) static_loads: BTreeSet<i64>,
    /// Distinct guarded methods in first-use order for metadata validation.
    pub(crate) static_guards: Vec<StaticGuard>,
    /// The exact first generated call of each shape, keyed by its enclosing definition.
    pub(crate) injected_bodies: BTreeMap<String, InjectedBody>,
    /// Display and Debug entry points in first-use order.
    pub(crate) formats: Vec<bool>,
    /// Model and metadata carrier pairs in first-use order, including conflicting uses.
    pub(crate) field_metadata: Vec<(i64, i64)>,
    /// Exact checked shape tables supplied by the selected callable declarations.
    pub(crate) shape_metadata: Vec<(String, i64, incan_mir_plan_native::SharedShape)>,
    /// Future output carriers in declaration order, inner aliases before enclosing futures.
    pub(crate) future_outputs: Vec<PlanType>,
    /// Exact zip pairs used by a frame, external signature, or published zip carrier.
    pub(crate) zip_shapes: Vec<(crate::plan::TupleElement, crate::plan::TupleElement)>,
    /// Shared callable carrier signatures in first-declaration order.
    pub(crate) shared_signatures: Vec<Vec<PlanType>>,
    /// Erased callable signatures in first typed use order.
    pub(crate) cloned_signatures: Vec<Vec<PlanType>>,
    /// One signature per selected panic hook in first-use order.
    pub(crate) panic_signatures: Vec<Vec<PlanType>>,
}

impl NativeRequirements {
    /// Collect the current eager producer's exact requirements once, before either native placement uses them.
    #[cfg(test)]
    pub(crate) fn from_plan(plan: &Plan) -> Self {
        let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
        let inputs = crate::native_declarations::DeclarationInputs::from_plan(plan, &indexes);
        Self::from_declarations(
            NativeUnitDeclarations::from(plan),
            |name| inputs.function(name),
            plan.functions.iter().map(NativeBodyDeclarations::from_product),
        )
    }

    /// Build linkage and injected items from declaration tables and one owner at a time in canonical order.
    pub(crate) fn from_declarations<'a>(
        declarations: NativeUnitDeclarations<'_>,
        lifted_declaration: impl Fn(&str) -> Option<CallableDeclaration<'a>>,
        bodies: impl IntoIterator<Item = NativeBodyDeclarations<'a>>,
    ) -> Self {
        let mut requirements = Self::default();
        requirements.retain_nominal_roots(&declarations);
        let mut foreign = BTreeMap::new();
        let mut clones = BTreeSet::new();
        let mut guards = BTreeSet::new();
        let mut metadata = BTreeSet::new();
        let mut shapes = BTreeMap::new();
        let mut shared_symbols = BTreeSet::new();
        for body in bodies {
            let frame = &body.callable;
            requirements.retain_frame_types(&body);
            let mut injected = InjectedBody::default();
            body.visit_uses(|usage| {
                let callee = match usage {
                    NativeBodyUse::RustItem(path) => {
                        requirements.require_path(path);
                        return;
                    }
                    NativeBodyUse::Call(callee) => callee,
                };
                if Self::needs_open_call(frame, callee, &lifted_declaration) {
                    injected.open_callees.push(callee.clone());
                }
                match &callee.kind {
                    CalleeKind::StaticLoad(slot) => {
                        requirements.static_loads.insert(*slot);
                    }
                    CalleeKind::StaticMethod(slot, name) => {
                        let guard = GuardUse::Local(*slot, name);
                        if guards.insert(guard) {
                            requirements.static_guards.push(guard.retain());
                        }
                    }
                    CalleeKind::LinkedStaticMethod(path, name) => {
                        requirements.require_path(path);
                        let guard = GuardUse::Linked(path, name);
                        if guards.insert(guard) {
                            requirements.static_guards.push(guard.retain());
                        }
                    }
                    CalleeKind::SpawnGenerator(..) if injected.generator.is_none() => {
                        injected.generator = Some(callee.clone());
                    }
                    CalleeKind::ClosureBody(lifted, captures) | CalleeKind::ClosureBodyOnce(lifted, captures)
                        if injected.closure.is_none() =>
                    {
                        injected.closure = Some(LiftedClosure::new(
                            frame,
                            lifted.clone(),
                            *captures,
                            lifted_declaration(lifted),
                        ));
                    }
                    CalleeKind::SharedCallableBody(signature) if !injected.shared => {
                        injected.shared = true;
                        if shared_symbols.insert(crate::shared_callables::name(signature)) {
                            requirements.shared_signatures.push(signature.clone());
                        }
                    }
                    CalleeKind::FormatValue(_, debug) if !requirements.formats.contains(debug) => {
                        requirements.formats.push(*debug);
                    }
                    CalleeKind::FieldMetadata(owner, info) if metadata.insert((*owner, *info)) => {
                        requirements.field_metadata.push((*owner, *info));
                    }
                    CalleeKind::ShapeMetadata(name, carrier, shape) => {
                        let proposed = (*carrier, shape);
                        let retain = match shapes.entry(name.as_str()) {
                            std::collections::btree_map::Entry::Vacant(slot) => {
                                slot.insert(proposed);
                                true
                            }
                            std::collections::btree_map::Entry::Occupied(slot) => *slot.get() != proposed,
                        };
                        if retain {
                            requirements
                                .shape_metadata
                                .push((name.clone(), *carrier, shape.clone()));
                        }
                    }
                    CalleeKind::InstallPanicHook(signature) if !requirements.panic_signatures.contains(signature) => {
                        requirements.panic_signatures.push(signature.clone());
                    }
                    CalleeKind::Foreign(declaration) => {
                        let needed = match foreign.entry(declaration.name.as_str()) {
                            std::collections::btree_map::Entry::Vacant(site) => {
                                site.insert(declaration);
                                true
                            }
                            std::collections::btree_map::Entry::Occupied(site) => *site.get() != declaration,
                        };
                        if needed {
                            requirements.foreign.push(ForeignUse {
                                owner: frame.name.to_owned(),
                                declaration: declaration.clone(),
                            });
                        }
                    }
                    CalleeKind::CloneEnum(_, name) if clones.insert((true, name.as_str())) => {
                        requirements.clone_bounds.push(callee.clone());
                    }
                    CalleeKind::CloneModel(_, name) if clones.insert((false, name.as_str())) => {
                        requirements.clone_bounds.push(callee.clone());
                    }
                    _ => {}
                }
            });
            requirements.retain_body_injections(frame, injected);
        }
        requirements.retain_declared_aliases(declarations);
        requirements
    }

    /// An open caller forwards a specialized crate-local call whose declaration also remains open.
    fn needs_open_call<'a>(
        frame: &CallableDeclaration<'_>,
        callee: &Callee,
        lifted_declaration: &impl Fn(&str) -> Option<CallableDeclaration<'a>>,
    ) -> bool {
        !frame.open_parameters.is_empty()
            && matches!(&callee.kind, CalleeKind::Instantiated(path, _)
            if path.strip_prefix("crate::").and_then(lifted_declaration)
                .is_some_and(|target| !target.open_parameters.is_empty()))
    }
    /// Keep the native roots for the models and enums already declared by the unit.
    fn retain_nominal_roots(&mut self, declarations: &NativeUnitDeclarations<'_>) {
        let nominals = declarations
            .models
            .iter()
            .map(|model| &model.library_item)
            .chain(declarations.enums.iter().map(|value| &value.library_item));
        for path in nominals.filter(|path| !path.is_empty()) {
            if let Some(root) = callee_root(path) {
                self.nominal_paths.entry(root.into()).or_insert_with(|| path.clone());
            }
        }
        self.roots.extend(self.nominal_paths.keys().cloned());
    }

    /// Keep the required constructor, generator, or open calls that accompany one declared body.
    fn retain_body_injections(&mut self, frame: &CallableDeclaration<'_>, injected: InjectedBody) {
        if let Some(closure) = &injected.closure {
            self.note_closure_clones(frame, closure);
        }
        if injected.generator.is_some()
            || injected.closure.is_some()
            || injected.shared
            || !injected.open_callees.is_empty()
        {
            self.injected_bodies.insert(frame.name.to_owned(), injected);
        }
    }

    /// Keep a frame's carrier aliases and the exact native roots named by local generators or a deferred callee.
    fn retain_frame_types(&mut self, body: &NativeBodyDeclarations<'_>) {
        let function = &body.callable;
        self.retain_type_aliases(function.return_type);
        body.visit_local_types(|ty| {
            self.retain_type_aliases(ty);
            crate::cloneable_closures::collect(ty, &mut self.cloned_signatures);
            if matches!(
                ty,
                PlanType::Generator(..)
                    | PlanType::GeneratorMutRef(..)
                    | PlanType::GeneratorYield(..)
                    | PlanType::GeneratorYieldRef(..)
            ) && !self.roots.contains("incan_std_primitives")
            {
                self.roots.insert("incan_std_primitives".into());
            }
        });
        for parameter in function.parameters {
            crate::cloneable_closures::collect(&parameter.ty, &mut self.cloned_signatures);
        }
        crate::cloneable_closures::collect(function.return_type, &mut self.cloned_signatures);
        let Some(callee) = function.future_callee else {
            return;
        };
        match &callee.kind {
            CalleeKind::External(path) => self.require_path(path),
            CalleeKind::Instantiated(path, arguments) | CalleeKind::FutureMethod(path, arguments) => {
                self.require_path(path);
                for argument in arguments {
                    crate::futures::retain_outputs(argument, &mut self.future_outputs);
                }
            }
            _ => {}
        }
    }

    /// Collect typed aliases while the current frame or external declaration lends its storage types.
    fn retain_type_aliases(&mut self, ty: &PlanType) {
        crate::futures::retain_outputs(ty, &mut self.future_outputs);
        crate::zip_carriers::retain_shapes(ty, &mut self.zip_shapes);
    }

    /// Apply the declaration tables after frame uses, keeping the established AST alias order.
    fn retain_declared_aliases(&mut self, declarations: NativeUnitDeclarations<'_>) {
        for external in declarations.externals {
            self.require_path(&external.path);
            self.retain_type_aliases(&external.return_type);
            for argument in external.parameters.iter().chain(&external.type_arguments) {
                self.retain_type_aliases(argument);
            }
        }
        for model in declarations.models {
            for argument in &model.library_type_arguments {
                crate::futures::retain_outputs(argument, &mut self.future_outputs);
            }
            for field in &model.fields {
                crate::futures::retain_outputs(&field.ty, &mut self.future_outputs);
                crate::cloneable_closures::collect(&field.ty, &mut self.cloned_signatures);
            }
            for argument in &model.library_type_arguments {
                crate::cloneable_closures::collect(argument, &mut self.cloned_signatures);
            }
        }
        for value in declarations.enums {
            for variant in &value.variants {
                for field in &variant.fields {
                    crate::futures::retain_outputs(field, &mut self.future_outputs);
                    crate::cloneable_closures::collect(field, &mut self.cloned_signatures);
                }
            }
        }
        for carrier in declarations.zip_carriers {
            crate::zip_carriers::retain_pair(&carrier.left, &carrier.right, &mut self.zip_shapes);
        }
        for external in declarations.externals {
            for ty in external
                .parameters
                .iter()
                .chain(&external.type_arguments)
                .chain([&external.return_type])
            {
                crate::cloneable_closures::collect(ty, &mut self.cloned_signatures);
            }
        }
    }

    /// Capture the ABI obligations without retaining the constructor's blocks or locals.
    fn note_closure_clones(&mut self, constructor: &CallableDeclaration<'_>, closure: &LiftedClosure) {
        let erased = matches!(constructor.return_type, PlanType::Closure(_));
        let captures: Vec<_> = constructor
            .parameters
            .iter()
            .zip(&closure.transfers)
            .filter(|(_, transfer)| erased || matches!(transfer, CaptureTransfer::Clone))
            .map(|(capture, _)| capture.ty.clone())
            .collect();
        if !captures.is_empty() {
            self.closure_clones.push(ClosureCloneUse {
                owner: constructor.name.to_owned(),
                captures,
            });
        }
    }

    /// Retain the native crate root named by a canonical path, if the path needs an explicit root.
    fn require_path(&mut self, path: &str) {
        if let Some(root) = callee_root(path)
            && !self.roots.contains(root)
        {
            self.roots.insert(root.to_owned());
        }
    }

    /// Borrow the exact roots in canonical order so link and declaration readers share one selection.
    pub(crate) fn roots(&self) -> impl Iterator<Item = &str> {
        self.roots.iter().map(String::as_str)
    }

    /// Name the first nominal that required a missing root, preserving the existing typed diagnostic.
    pub(crate) fn nominal_path(&self, root: &str) -> Option<&str> {
        self.nominal_paths.get(root).map(String::as_str)
    }
}
