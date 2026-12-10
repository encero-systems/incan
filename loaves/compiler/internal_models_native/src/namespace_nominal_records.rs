//! Positioned nominal-discovery inputs independent of executable statements.

use std::sync::LazyLock;

use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_checked_projection};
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
    /// Ordered storage and execution-shape reads used before selecting this callable's Plan.
    pub demands: FrameDemandFacts,
}

/// Statement-derived facts independently usable with any checked specialization of an authored frame.
#[derive(Debug, Default, PartialEq)]
pub struct FrameDemandFacts {
    /// Whether this callable owns a yield and needs a generator constructor.
    pub generator: bool,
    /// Checked plain-local assignments eligible to carry a receiver alias, in execution tree order.
    pub receiver_aliases: Vec<(usize, usize)>,
    /// Carrier reads in native layout discovery order.
    pub carriers: Vec<FrameCarrierRead>,
    /// Method targets with the checked local or type token that proves their receiver.
    pub members: Vec<FrameMemberRead>,
    /// Primitive facades selected directly by checked calls, with their original byte offsets.
    pub runtime_calls: Vec<(String, usize)>,
    /// Which checked locals need the cursor representation of this exact frame.
    pub storage: FrameStorageFacts,
}

/// Declaration-side choices for checked locals that participate in iteration.
#[derive(Debug, Default, PartialEq)]
pub struct FrameStorageFacts {
    /// One-past-LocalId native slots polled by a builtin iteration.
    pub polls: Vec<i64>,
    /// Polled slots whose checked initializer moves an owned source.
    pub taking: Vec<i64>,
    /// Slots whose producer or alias lends a generator of pairs.
    pub pairs: Vec<i64>,
}

/// One checked method invocation's receiver selection.
#[derive(Debug, PartialEq)]
pub struct FrameMemberRead {
    /// Canonical declaration selected by checking the call.
    pub target: CanonicalSymbolId,
    /// The local slot or static type token that provides the receiver.
    pub receiver: FrameMemberReceiver,
}

/// A checked receiver input, resolved against the current frame's storage.
#[derive(Debug, PartialEq)]
pub enum FrameMemberReceiver {
    /// The body local whose type may close under specialization.
    Local(usize),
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
}

/// The same checked type description used by the source and executable namespaces.
static DESCRIPTIONS: LazyLock<Vec<Description>> = LazyLock::new(|| {
    let mut descriptions = executable_type_descriptions(false);
    descriptions.push(model_description(
        ROOT,
        "incan.compiler.namespace-nominal-frames/4",
        &[ModelField::new(
            b"frames",
            "frames",
            concat!(
                "list<tuple<string,string,u64,",
                "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
                "tuple<boolean,list<tuple<u64,u64>>,",
                "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
                "list<tuple<string,option<u64>,option<enum@b0e0f36c4c22>>>,",
                "list<tuple<string,u64>>,tuple<list<i64>,list<i64>,list<i64>>>>>",
            ),
        )],
    ));
    descriptions
});

static READER: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(|| PreparedWireReader::create(ROOT, &DESCRIPTIONS, "namespace nominal frames"));

/// Write the typed frame facts under their independent planning description.
pub fn encode_nominal_frame_atoms(value: &NamespaceAtom) -> Result<Vec<u8>, String> {
    encode_checked_projection(ROOT, &DESCRIPTIONS, value)
}

/// Read positioned facts while lending the process's immutable checked-type dictionary.
pub fn decode_nominal_frame_atoms(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    decode_prepared_checked_projection(READER.as_ref().map_err(Clone::clone)?, encoded)
}
