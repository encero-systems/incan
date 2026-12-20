//! Closed native operation instructions owned by a prepared frame.

use std::collections::BTreeSet;
use std::sync::Arc;

use internal_models_native::namespace_operation_sites::{LexicalSite, OperationAddress, validate_lexical_sites};

use crate::nominal::NominalRemap;
use crate::positions::WirePositions;
use crate::wire::{Wire, list, required, write_wire};
use crate::{Callee, ExternalFunction, PlanType, Projection};

use super::schema_operation_recipe::ROOT;
use super::wire_operation_recipe::RecipePlacement;
use super::wire_schema::OPERATION_RECIPE_SCHEMA;

#[path = "operation_recipe_stream.rs"]
mod stream;
pub(super) use stream::RecipePart;
pub use stream::{OperationRecipeReader, write_operation_recipe_roots};

/// Largest operation root admitted by the same budget as other typed native Plan roots.
pub const MAX_OPERATION_RECIPE_BYTES: u32 = crate::wire::MAX_RECORD_BYTES as u32;

/// Encode one bounded root of frame tables in pending order, using the declarations' pre-fold placement.
pub fn encode_operation_recipe_root(
    frames: &[BorrowedOperationFrame<'_>],
    remap: &mut NominalRemap,
    externals: &[ExternalFunction],
) -> Result<Vec<u8>, String> {
    let mut placement = RecipePlacement {
        remap,
        externals,
        positions: WirePositions::preserve(),
    };
    let frames = list(frames, |frame| placement.write_frame(frame))?;
    write_wire(
        ROOT,
        &OPERATION_RECIPE_SCHEMA,
        Wire::Record(vec![required(b"frames", frames)]),
    )
}

/// Admit the owned root bytes against the exact declaration context and refuse malformed operation references.
pub fn decode_operation_recipe_root(
    bytes: Vec<u8>,
    remap: &mut NominalRemap,
    externals: &[ExternalFunction],
) -> Result<Vec<FrameOperationRecipes>, String> {
    let mut frames = Vec::new();
    let mut reader = OperationRecipeReader::default();
    reader.read(bytes, remap, externals, |frame| {
        frames.push(frame);
        Ok(())
    })?;
    reader.finish()?;
    Ok(frames)
}

/// Match a closed recipe frame to its pre-fold declaration and selected checked source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationFrameSelector {
    /// Position in the authenticated prepared unit's pending roster.
    pub pending: usize,
    /// Selected source position in the same request's source table.
    pub source: usize,
    /// Checked declaration address within that source.
    pub origin: OperationFrameOrigin,
}

/// A checked frame's declaration role and original position in that role's inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationFrameOrigin {
    /// Ordinary checked callable.
    Callable(usize),
    /// Computed static initializer.
    StaticInitializer(usize),
    /// Original definition behind a checked decorator.
    DecoratedOriginal(usize),
    /// Per-instance decorator computation.
    DecoratorInitializer(usize),
    /// Closed specialization whose full identity is paired with the pending roster position.
    ClosedInstance(usize),
    /// Lifted checked evaluator whose body is supplied by the named enclosing frame position.
    Evaluator(usize),
}

/// An admitted frame's exact roster position and closed operation table.
#[derive(PartialEq)]
pub struct FrameOperationRecipes {
    /// Exact pre-fold owner and selected checked frame.
    pub selector: OperationFrameSelector,
    /// Closed operations associated with that owner.
    pub table: FrameOperationTable,
}

/// A root writer borrows the prepared table beside the selector given by its pending roster.
pub struct BorrowedOperationFrame<'a> {
    /// Exact pre-fold owner and selected checked frame.
    pub selector: OperationFrameSelector,
    /// Table retained by the declaration that supplies the owner.
    pub table: &'a FrameOperationTable,
}

/// Effects and operations shared by a frame's declaration and execution before placement.
#[derive(Default, PartialEq)]
pub struct FrameOperationTable {
    /// Parent-before-child lexical prefixes, local to this frame.
    pub sites: Arc<[LexicalSite]>,
    /// Ordered effects emitted from the frame's own declarations and closed instances.
    pub effects: Vec<OperationEffect>,
    /// Operations in checked declaration order.
    pub operations: Vec<OperationRecipe>,
}

/// One declaration-issued effect, referred to by frame-local ordinal from its consumers.
#[derive(PartialEq)]
pub enum OperationEffect {
    /// A closed Plan target with its declaration span and any already selected external signature.
    Target {
        /// Target and source attribution retained by declaration verification.
        callee: Callee,
        /// External slot for a bound runtime call, preserving its exact selected alias.
        external: Option<usize>,
        /// The position of this same occurrence in the callable's declaration effect view.
        declaration: Option<usize>,
    },
    /// A compiler-issued helper declaration in the frame's closed helper inventory.
    Helper {
        /// Original helper position in declaration order.
        position: usize,
        /// Root of the evaluator's operations when the helper owns a checked computation.
        evaluator: Option<internal_models_native::namespace_operation_sites::SiteOrdinal>,
    },
    /// An admitted, already scheduled checked instance.
    Instance(usize),
}

/// Instructions for reaching one declared operation from its current executable operands.
#[derive(PartialEq)]
pub struct OperationRecipe {
    /// Exact lexical position and input slot used by executable lowering.
    pub address: OperationAddress,
    /// Closed action selected at declaration preparation.
    pub route: OperationRoute,
    /// Operand instructions in written evaluation order.
    pub operands: Vec<OperationOperand>,
    /// Where the operation puts its result.
    pub result: OperationResult,
}

/// One native selection with a route-specific closed payload.
#[derive(PartialEq)]
pub enum OperationRoute {
    /// Two callbacks in authored order and the constructor that consumes their futures.
    Race(RaceOperation),
    /// Bind an already declared checked evaluator and its optional environment constructor.
    Closure(ClosureOperation),
    /// Compare in the original operand order using a selected comparison family.
    Compare(ComparisonOperation),
    /// Collection storage is set by the selected external or inline instruction.
    Collection(CollectionOperation),
    /// Predicate over a checked collection and its exact optional view conversion.
    Membership(MembershipOperation),
    /// Read a checked scalar cell through its selected storage and declaration.
    ScalarRead(ScalarCellOperation),
    /// Replace a checked scalar cell through its selected storage and declaration.
    ScalarWrite(ScalarCellOperation),
    /// Execute a selected declaration or a typed dynamic value.
    Call(CallOperation),
    /// Render this input using the selected inline, scalar, or native formatter.
    Format(FormatOperation),
    /// Inline bookkeeping selected for this checked operation.
    Inline,
    /// Emit the declaration-selected refusal at the operation boundary.
    Refusal(OperationRefusal),
}

/// Closed native race operation. The common operand and result instructions hold its moves and destination.
#[derive(PartialEq)]
pub struct RaceOperation {
    /// Binding locals in the corresponding checked evaluator.
    pub bindings: [usize; 2],
    /// Helper effects supplying the winner callbacks.
    pub callbacks: [usize; 2],
    /// Closed constructor target in the same frame's effect inventory.
    pub constructor: usize,
}

/// Lift a callable at its checked binding position using its already placed native implementation.
#[derive(PartialEq)]
pub struct ClosureOperation {
    /// Evaluator effect referring to the original child scope.
    pub evaluator: usize,
    /// Native environment constructor for an owned binding.
    pub constructor: Option<usize>,
    /// Reify the declared evaluator item into a pointer in this binding.
    pub pointer: bool,
}

/// Comparison operator and the closed family that implements it.
#[derive(PartialEq)]
pub struct ComparisonOperation {
    /// Original source comparison operator.
    pub operator: internal_models_native::namespace_nominal_records::CheckedComparison,
    /// The selected comparison implementation.
    pub instruction: ComparisonInstruction,
}

/// Comparison effects differ in both their input order and storage ownership.
#[derive(PartialEq)]
pub enum ComparisonInstruction {
    /// Primitive scalar comparison.
    Inline,
    /// A closed structural comparison on evaluated operands.
    Native(usize),
    /// Compare a guarded cell read against the other operand.
    Guarded(GuardedComparisonRecipe),
}

/// Exact storage, guard target, and argument preparation for a guarded compared value.
#[derive(PartialEq)]
pub struct GuardedComparisonRecipe {
    /// Reference to the chosen guard target in the frame's ordered effects.
    pub effect: usize,
    /// Reference to the issued observation helper.
    pub helper: usize,
    /// Cell position in the already selected unit's static table.
    pub slot: usize,
    /// Whether the guarded read supplies the right operand.
    pub reversed: bool,
    /// Closed projection of the guard's shared receiver.
    pub projection: Projection,
    /// Acquisition of the other operand before the cell is guarded.
    pub argument: GuardedArgument,
    /// The comparison executed under the issued guard.
    pub body: GuardedComparisonBody,
}

/// The native comparison on the two places visible inside the selected guard.
#[derive(PartialEq)]
pub enum GuardedComparisonBody<Target = usize> {
    /// Compare the tags of two checked fieldless enum values.
    Tags,
    /// Test the observed Option's discriminant against None.
    NoneTag,
    /// Compare two loans with the declared trait or runtime ABI.
    Borrowed {
        /// Closed target in the frame effect pool.
        target: Target,
        /// Shared ABI argument type for both observed places.
        reference: PlanType,
        /// Negate a native equality operation to implement checked inequality.
        negate: bool,
    },
    /// Compare slice views, using the existing loan when that input is already a slice.
    Sliced {
        /// Closed comparison target in the frame effect pool.
        target: Target,
        /// Retained slice element type.
        element: PlanType,
        /// Optional vector reference for each side in written operand order.
        vectors: [Option<PlanType>; 2],
    },
}

impl<Target> GuardedComparisonBody<Target> {
    /// Place the comparison's target without changing its selected argument instructions.
    pub fn map_target<Placed>(self, place: impl FnOnce(Target) -> Placed) -> GuardedComparisonBody<Placed> {
        match self {
            Self::Tags => GuardedComparisonBody::Tags,
            Self::NoneTag => GuardedComparisonBody::NoneTag,
            Self::Borrowed {
                target,
                reference,
                negate,
            } => GuardedComparisonBody::Borrowed {
                target: place(target),
                reference,
                negate,
            },
            Self::Sliced {
                target,
                element,
                vectors,
            } => GuardedComparisonBody::Sliced {
                target: place(target),
                element,
                vectors,
            },
        }
    }
}

/// Observed comparisons select the other operand's storage during declaration preparation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GuardedArgument {
    /// A tag test requires only the guarded receiver.
    Omitted,
    /// Borrow a checked text operand.
    Text,
    /// Lend the already evaluated slice.
    Slice,
    /// Borrow the evaluated vector or equivalent collection.
    Collection,
    /// Borrow according to the observation helper's closed reference ABI.
    Nominal,
}

/// Closed collection operation using an already chosen carrier and native target.
#[derive(PartialEq)]
pub struct CollectionOperation {
    /// Concrete storage carrier of the selected receiver.
    pub receiver: PlanType,
    /// Native effect when the selection requires a target.
    pub effect: Option<usize>,
    /// Special operand and output preparation for a local hashed method.
    pub hash_action: Option<HashAction>,
}

/// One membership predicate and the exact view a vector receiver supplies to it.
#[derive(PartialEq)]
pub struct MembershipOperation {
    /// The checked receiver's storage before any observation.
    pub receiver: PlanType,
    /// Native predicate in the frame effect table.
    pub predicate: usize,
    /// The vector-loan conversion, when the receiver is not yet a slice.
    pub view: Option<MembershipView>,
}

/// One declared conversion that lends a vector loan as the predicate's slice.
#[derive(PartialEq)]
pub struct MembershipView {
    /// Native call in the frame effect table.
    pub effect: usize,
    /// The shared vector loan the selected call accepts.
    pub input: PlanType,
}

/// Checked hashed method behavior independent of its admitted parameter and result types.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HashAction {
    /// Observe through a read-only loan and put the result directly at the destination.
    Read,
    /// Read a value into the selected Option and replace the old destination afterwards.
    Optional,
    /// Clear a table through its declared exclusive loan.
    Clear,
    /// Prepare all values before acquiring an exclusive loan and write the authored Unit afterwards.
    Insert,
}

/// One scalar whose native storage has been resolved in the joined unit.
#[derive(PartialEq)]
pub struct ScalarCellOperation {
    /// Exact declaration slot in the unit's static table.
    pub slot: usize,
    /// Target that reads or replaces this cell.
    pub target: usize,
    /// Whether this cell needs its declaring module's computed initialization.
    pub initialize: bool,
    /// Supply the unit ID and cell slot to legacy runtime storage.
    pub literal: bool,
    /// The native accessor taking a shared producer guard, when needed.
    pub helper: Option<usize>,
}

/// A call to an admitted target or an evaluated callable value.
#[derive(PartialEq)]
pub enum CallOperation {
    /// Target or scheduled instance/helper in the frame's effect inventory.
    Declared(usize),
    /// Forward an evaluated function pointer through this argument's issued owning adapter.
    ForwardPointer {
        /// Native forwarding evaluator declared beside the argument's constructor.
        evaluator: usize,
        /// Constructor of the invocation's owned callable environment.
        constructor: usize,
    },
    /// The dynamic operand is evaluated by the executable. Its ABI is already closed.
    Dynamic {
        /// Position in the recipe's ordered operand instructions.
        callee: usize,
        /// Ordered parameter types followed by the result type.
        signature: Vec<PlanType>,
        /// Checked invocation and environment access.
        receiver: DynamicReceiver,
    },
}

/// Native invocation of a value whose ABI is known before the executable supplies its operand.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DynamicReceiver {
    /// Read a stateless item or pointer.
    Value,
    /// Lend an owned read-only closure for one call.
    OwnedClosure,
    /// Lend a borrowing environment for one call.
    BorrowingClosure,
    /// Lend a mutable environment exclusively for one call.
    ExclusiveClosure,
}

/// Closed formatter instruction for one reached input.
#[derive(PartialEq)]
pub enum FormatOperation {
    /// A literal text segment is appended inline.
    Text,
    /// A selected scalar formatter without a separate native target.
    Scalar {
        /// Debug formatting uses the checked debug display contract.
        debug: bool,
    },
    /// Render from an admitted runtime or trait formatter target.
    Native(usize),
}

/// Structured refusals remain at their original operation and source span.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OperationRefusal {
    /// The checked operation has an unsupported destination.
    Destination,
    /// A selected input cannot be represented in native storage.
    Operand(usize),
}

/// One input supplying an operand or previously evaluated value to the operation.
#[derive(PartialEq)]
pub struct OperationOperand {
    /// Origin within the checked statement or earlier recipes.
    pub source: OperandSource,
    /// How to acquire its storage.
    pub access: OperandAccess,
    /// Concrete type when the access needs an explicit Plan carrier.
    pub ty: Option<PlanType>,
}

/// The emitter supplies the current place or expression value identified by this checked input.
#[derive(PartialEq)]
pub enum OperandSource {
    /// Original written argument index.
    Written(usize),
    /// The current checked receiver.
    Receiver,
    /// A checked local allocated for this frame.
    Local(usize),
    /// A default computation in the closed signature's parameter order.
    Default(usize),
    /// Result from the given preceding operation's position in this frame.
    PriorResult(usize),
}

/// Operand acquisition selected using the declaration's resolved storage and ownership.
#[derive(Clone, Copy, PartialEq)]
pub enum OperandAccess {
    /// Transfer the value out of its checked storage.
    Move,
    /// Copy the value from its unchanged storage.
    Copy,
    /// Lend the value read-only.
    Shared,
    /// Lend the value exclusively.
    Exclusive,
    /// Materialize a value using the closed carrier type.
    Materialize,
    /// Honor the source's explicit owned-input contract, including its checked Copy case.
    OwnedInput,
    /// Lend a stored or freshly prepared carrier using the inferred sharing contract.
    InferredShared,
    /// A checked omission uses the declared default policy.
    Omitted,
}

/// Result placement selected before executable lowering creates any native temporary.
#[derive(PartialEq)]
pub enum OperationResult {
    /// The operation supplies no result.
    None,
    /// Store into a selected checked local.
    Local(usize),
    /// Produce a temporary for a subsequent operation.
    Temporary(PlanType),
}

impl FrameOperationTable {
    /// Lend the targets shared with the header in their original declaration order.
    pub fn declaration_effects(&self) -> impl Iterator<Item = (usize, &Callee)> {
        self.effects.iter().filter_map(OperationEffect::declared_target)
    }

    /// Check addresses, reference kinds and prior-result order before the executable provider sees this frame.
    pub(super) fn validate(&self) -> Result<(), String> {
        validate_lexical_sites(&self.sites)?;
        let mut operations = BTreeSet::new();
        for (position, operation) in self.operations.iter().enumerate() {
            if operation.address.site.0 >= self.sites.len() {
                return Err(format!(
                    "native operation {position} names lexical site {} of {}",
                    operation.address.site.0,
                    self.sites.len(),
                ));
            }
            if !operations.insert(operation.address) {
                let first = self
                    .operations
                    .iter()
                    .position(|earlier| earlier.address == operation.address)
                    .unwrap_or(position);
                return Err(format!(
                    "duplicate native operation address {:?}: {} at operation {first} and {} at operation {position}",
                    operation.address,
                    self.operations[first].route.label(),
                    operation.route.label(),
                ));
            }
            if operation.operands.iter().any(|operand| {
                matches!(operand.source, OperandSource::PriorResult(prior)
                    if prior >= position || self.operations[prior].result == OperationResult::None)
            }) {
                return Err("native operation names an unavailable result".into());
            }
            operation.route.validate(&self.effects, operation.operands.len())?;
        }
        let mut previous = None;
        for (position, _) in self.declaration_effects() {
            if previous.is_some_and(|earlier| earlier >= position) {
                return Err("native recipe has unordered declaration effects".into());
            }
            previous = Some(position);
        }
        for effect in &self.effects {
            if matches!(effect, OperationEffect::Helper { evaluator: Some(site), .. } if site.0 >= self.sites.len()) {
                return Err("native recipe helper names an absent evaluator".into());
            }
        }
        Ok(())
    }
}

impl OperationEffect {
    /// Lend a target that also supplies one native declaration occurrence.
    pub fn declared_target(&self) -> Option<(usize, &Callee)> {
        match self {
            Self::Target {
                callee,
                declaration: Some(position),
                ..
            } => Some((*position, callee)),
            _ => None,
        }
    }
}

impl OperationRoute {
    /// Name the route family in a diagnostic without exposing its closed carriers.
    fn label(&self) -> &'static str {
        match self {
            Self::Race(_) => "race",
            Self::Closure(_) => "closure binding",
            Self::Compare(_) => "comparison",
            Self::Collection(_) => "collection operation",
            Self::Membership(_) => "membership",
            Self::ScalarRead(_) => "scalar cell read",
            Self::ScalarWrite(_) => "scalar cell write",
            Self::Call(_) => "call",
            Self::Format(FormatOperation::Text) => "literal text",
            Self::Format(FormatOperation::Scalar { .. }) => "scalar format",
            Self::Format(FormatOperation::Native(_)) => "native format",
            Self::Inline => "inline",
            Self::Refusal(_) => "refusal",
        }
    }

    /// A semantic route can borrow only the effect kinds it is able to execute.
    fn validate(&self, effects: &[OperationEffect], operands: usize) -> Result<(), String> {
        let target = |position| matches!(effects.get(position), Some(OperationEffect::Target { .. }));
        let helper = |position| matches!(effects.get(position), Some(OperationEffect::Helper { .. }));
        let valid = match self {
            Self::Race(race) => helper(race.constructor) && race.callbacks.into_iter().all(helper),
            Self::Closure(closure) => {
                helper(closure.evaluator)
                    && closure.constructor.is_none_or(helper)
                    && !(closure.pointer && closure.constructor.is_some())
            }
            Self::Compare(comparison) => match &comparison.instruction {
                ComparisonInstruction::Inline => true,
                ComparisonInstruction::Native(effect) => target(*effect),
                ComparisonInstruction::Guarded(guarded) => {
                    let guard = match effects.get(guarded.effect) {
                        Some(OperationEffect::Target { callee, .. }) => match &callee.kind {
                            crate::CalleeKind::StaticMethod(slot, _) => usize::try_from(*slot) == Ok(guarded.slot),
                            crate::CalleeKind::LinkedStaticMethod(..) => true,
                            _ => false,
                        },
                        _ => false,
                    };
                    let body = match &guarded.body {
                        GuardedComparisonBody::NoneTag => guarded.argument == GuardedArgument::Omitted,
                        GuardedComparisonBody::Tags => guarded.argument != GuardedArgument::Omitted,
                        GuardedComparisonBody::Borrowed { target: effect, .. }
                        | GuardedComparisonBody::Sliced { target: effect, .. } => {
                            guarded.argument != GuardedArgument::Omitted && target(*effect)
                        }
                    };
                    guard
                        && body
                        && helper(guarded.helper)
                        && matches!(&guarded.projection, Projection::Deref(_) | Projection::DerefFields(_))
                }
            },
            Self::Collection(collection) => {
                collection.effect.is_none_or(target)
                    && (collection.hash_action.is_none() || collection.effect.is_some())
            }
            Self::Membership(membership) => {
                operands == 2
                    && target(membership.predicate)
                    && membership.view.as_ref().is_none_or(|view| target(view.effect))
            }
            Self::ScalarRead(cell) | Self::ScalarWrite(cell) => {
                let reads = matches!(self, Self::ScalarRead(_));
                if operands != usize::from(!reads) {
                    return Err("native scalar recipe has an invalid number of inputs".into());
                }
                let Some(OperationEffect::Target { callee, .. }) = effects.get(cell.target) else {
                    return Err("native scalar recipe names an absent cell target".into());
                };
                match &callee.kind {
                    crate::CalleeKind::External(_) => {
                        cell.helper.is_none() && !(reads && cell.literal && cell.initialize)
                    }
                    crate::CalleeKind::StaticLoad(slot) => {
                        reads && usize::try_from(*slot) == Ok(cell.slot) && !cell.literal && cell.helper.is_none()
                    }
                    crate::CalleeKind::StaticStore(slot) => {
                        !reads && usize::try_from(*slot) == Ok(cell.slot) && !cell.literal && cell.helper.is_none()
                    }
                    crate::CalleeKind::LinkedStaticMethod(..) => {
                        reads && !cell.literal && cell.helper.is_some_and(helper)
                    }
                    _ => false,
                }
            }
            Self::Call(CallOperation::Declared(effect)) => target(*effect),
            Self::Call(CallOperation::ForwardPointer { evaluator, constructor }) => {
                helper(*evaluator) && helper(*constructor)
            }
            Self::Call(CallOperation::Dynamic { callee, signature, .. }) => {
                *callee < operands && signature.len() == operands
            }
            Self::Format(FormatOperation::Native(effect)) => target(*effect),
            Self::Format(_) | Self::Inline | Self::Refusal(_) => true,
        };
        if valid {
            Ok(())
        } else {
            Err("native operation has an invalid route reference".into())
        }
    }
}

#[cfg(test)]
#[path = "operation_recipe_tests.rs"]
mod tests;
