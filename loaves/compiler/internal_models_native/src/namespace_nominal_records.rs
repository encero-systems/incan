//! Positioned nominal-discovery inputs independent of executable statements.

use std::sync::LazyLock;

use incan_semantics_core::body_ir::CheckedForeignCall;
use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_checked_projection};
use crate::namespace_schema::executable_type_descriptions;
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"nstype\x00";
const FOREIGN_FRAME_VERSION: &[u8] = b"NSNT\x05";
const LEGACY_FRAME_MAGIC: &[u8] = b"CRMB";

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
    /// Verified foreign declarations selected by the checked prefix and their source byte offsets.
    pub foreign_calls: Vec<(CheckedForeignCall, usize)>,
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

/// Keep the same checked type dictionary while admitting versioned frame-demand tuples.
fn descriptions(foreign: bool) -> Vec<Description> {
    let mut descriptions = executable_type_descriptions(false);
    let common = concat!(
        "list<tuple<string,string,u64,",
        "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
        "tuple<boolean,list<tuple<u64,u64>>,",
        "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
        "list<tuple<string,option<u64>,option<enum@b0e0f36c4c22>>>,",
        "list<tuple<string,u64>>,tuple<list<i64>,list<i64>,list<i64>>",
    );
    let (version, tail) = if foreign {
        (
            "incan.compiler.namespace-nominal-frames/5",
            concat!(
                ",list<tuple<string,string,string,string,string,string,boolean,string,",
                "list<enum@b0e0f36c4c22>,enum@b0e0f36c4c22,u64>>>>>",
            ),
        )
    } else {
        ("incan.compiler.namespace-nominal-frames/4", ">>>")
    };
    descriptions.push(model_description(
        ROOT,
        version,
        &[ModelField::new(b"frames", "frames", &format!("{common}{tail}"))],
    ));
    descriptions
}

static LEGACY_DESCRIPTIONS: LazyLock<Vec<Description>> = LazyLock::new(|| descriptions(false));
static FOREIGN_DESCRIPTIONS: LazyLock<Vec<Description>> = LazyLock::new(|| descriptions(true));

static LEGACY_READER: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(|| PreparedWireReader::create(ROOT, &LEGACY_DESCRIPTIONS, "namespace nominal frames"));
static FOREIGN_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
    PreparedWireReader::create(
        ROOT,
        &FOREIGN_DESCRIPTIONS,
        "namespace nominal frames with foreign uses",
    )
});

/// Write typed frame facts. A record without retained foreign uses keeps the original Crumb representation.
pub fn encode_nominal_frame_atoms(value: &NamespaceAtom, foreign: bool) -> Result<Vec<u8>, String> {
    if !foreign {
        return encode_checked_projection(ROOT, &LEGACY_DESCRIPTIONS, value);
    }
    let row = encode_checked_projection(ROOT, &FOREIGN_DESCRIPTIONS, value)?;
    let mut encoded = Vec::with_capacity(FOREIGN_FRAME_VERSION.len() + row.len());
    encoded.extend_from_slice(FOREIGN_FRAME_VERSION);
    encoded.extend(row);
    Ok(encoded)
}

/// Select the exact description before admitting the row, preserving earlier nominal records.
pub fn decode_nominal_frame_atoms(encoded: &[u8]) -> Result<(NamespaceAtom, bool), String> {
    let (reader, row, foreign) = if let Some(row) = encoded.strip_prefix(FOREIGN_FRAME_VERSION) {
        (&*FOREIGN_READER, row, true)
    } else if encoded.starts_with(LEGACY_FRAME_MAGIC) {
        (&*LEGACY_READER, encoded, false)
    } else {
        return Err("unsupported namespace nominal frame version".into());
    };
    Ok((
        decode_prepared_checked_projection(reader.as_ref().map_err(Clone::clone)?, row)?,
        foreign,
    ))
}
