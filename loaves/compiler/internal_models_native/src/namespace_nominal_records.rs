//! Checked nominal-discovery inputs of an authored frame, independent of its executable statements.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_prepared_checked_projection};
use crate::namespace_schema::executable_type_descriptions;
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"nstype\x00";

/// One selected member together with the checked receiver of the invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedMember {
    /// The checked canonical method target.
    pub identity: CanonicalSymbolId,
    /// The receiver type proved by the source call.
    pub receiver: IncanType,
}

/// One checked callable selection with the type inputs that can demand a concrete nominal frame.
#[derive(Debug, PartialEq)]
pub struct GenericCallFacts {
    /// The positioned canonical declaration selected by checking.
    pub target: Option<CanonicalSymbolId>,
    /// The applied owner of a named associated call.
    pub receiver: Option<IncanType>,
    /// Ordered checked method or function arguments before substitution.
    pub arguments: Vec<IncanType>,
    /// Whether the target uses a canonical import locator that can move with its declaration.
    pub rebindable: bool,
}

/// Statement-derived inputs of a declared frame. The same namespace's declaration roster supplies its storage.
#[derive(Debug, PartialEq)]
pub struct NominalFrameFacts {
    /// Exact declaration node in the selected namespace revision, ordered independently of source traversal.
    pub owner: String,
    /// Positioned canonical declaration corroborating the owner in the selected namespace.
    pub canonical: CanonicalSymbolId,
    /// Number of checked locals in the same revision's declaration roster.
    pub local_count: usize,
    /// Generic calls that can contribute nominal layouts, in checked statement order.
    pub generic_calls: Vec<GenericCallFacts>,
    /// Statement reads that can add layouts before this callable's Plan is selected.
    pub demands: FrameDemandFacts,
}

/// Statement-derived facts that select layouts for any checked specialization of an authored frame. The native calls a
/// frame makes aren't among them, because the lowered frame declares those itself.
#[derive(Debug, Default, PartialEq)]
pub struct FrameDemandFacts {
    /// Whether this callable owns a yield and needs a generator constructor.
    pub generator: bool,
    /// Checked plain-local assignments eligible to carry a receiver alias, in execution tree order.
    pub receiver_aliases: Vec<(usize, usize)>,
    /// Carrier reads in native layout discovery order.
    pub carriers: Vec<FrameCarrierRead>,
    /// Method targets with the checked place or type token that proves their receiver.
    pub members: Vec<FrameMemberRead>,
    /// Invocation and forwarding facts for each immutable callable parameter, keyed by its slot.
    pub callable_uses: BTreeMap<usize, CallableParameterUses>,
}

/// Enough information to find omissions once the supplier's checked signature is known.
#[derive(Debug, Default, PartialEq)]
pub struct CallableParameterUses {
    /// Each direct invocation's checked arity and explicitly omitted slots.
    pub invokes: Vec<(usize, Vec<usize>)>,
    /// Generic targets and their parameter slots that retain this exact callable input.
    pub forwards: Vec<(CanonicalSymbolId, usize)>,
    /// Whether this frame can change or exclusively lend its incoming callable value.
    pub mutable: bool,
}

/// One checked method invocation's receiver selection.
#[derive(Debug, PartialEq)]
pub struct FrameMemberRead {
    /// Canonical declaration selected by checking the call.
    pub target: CanonicalSymbolId,
    /// The checked place or static type token that provides the receiver.
    pub receiver: FrameMemberReceiver,
}

/// A checked receiver input, resolved against the current frame's storage.
#[derive(Debug, PartialEq)]
pub enum FrameMemberReceiver {
    /// The body local whose type may close under specialization.
    Local(usize),
    /// A receiver reached through checked stored fields of a local.
    Fields {
        /// Frame slot whose type supplies the first field owner.
        local: usize,
        /// Exact field identities in projection order.
        path: Vec<CanonicalSymbolId>,
    },
    /// The exact type of a static receiver token in the checked statement.
    Token(IncanType),
}

/// One statement's contribution to the ordered carrier inventory.
#[derive(Debug, PartialEq)]
pub enum FrameCarrierRead {
    /// Exact function signature applied to these checked arguments.
    Call {
        /// Checked source or Loaf declaration.
        target: CanonicalSymbolId,
        /// Ordered applied type arguments.
        arguments: Vec<IncanType>,
        /// Whether this call reads an edit-local imported locator.
        rebindable: bool,
    },
    /// The checked type of a frozen aggregate argument.
    Argument(IncanType),
    /// The current specialization's local whose type a consuming loop polls.
    Iteration(Option<usize>),
    /// A local whose checked type crosses a static-match binding.
    MatchBinding(usize),
    /// A generated walk can require the iterator carrier of this checked receiver.
    StoredWalk(usize),
}

/// The frame list's typed row: a frame's owner, canonical identity, local count, generic calls and demands.
static READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
    let mut descriptions = executable_type_descriptions(false);
    descriptions.push(model_description(
        ROOT,
        "incan.compiler.namespace-nominal-frames/88",
        &[ModelField::new(
            b"frames",
            "frames",
            concat!(
                "list<tuple<string,string,u64,",
                "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
                "tuple<boolean,list<tuple<u64,u64>>,",
                "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
                "list<tuple<string,option<u64>,list<string>,option<enum@b0e0f36c4c22>>>,",
                "list<tuple<u64,tuple<list<tuple<u64,list<u64>>>,list<tuple<string,u64>>,boolean>>>>>>",
            ),
        )],
    ));
    PreparedWireReader::create(ROOT, &descriptions, "namespace nominal frames")
});

/// Write the checked frame list as one Crumb row.
pub fn encode_nominal_frame_atoms(value: &NamespaceAtom) -> Result<Vec<u8>, String> {
    encode_prepared_checked_projection(READER.as_ref().map_err(Clone::clone)?, value)
}

/// Read a frame list written by this format, refusing any other row.
pub fn decode_nominal_frame_atoms(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    decode_prepared_checked_projection(READER.as_ref().map_err(Clone::clone)?, encoded)
}
