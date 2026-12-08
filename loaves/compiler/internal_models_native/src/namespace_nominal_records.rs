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

/// The source-layout and selected-member inputs of an authored nominal frame.
#[derive(Debug, PartialEq)]
pub struct NominalFrameFacts {
    /// Exact declaration node in the selected namespace revision, ordered independently of source traversal.
    pub owner: String,
    /// Positioned canonical declaration corroborating the owner in the selected namespace.
    pub canonical: CanonicalSymbolId,
    /// Checked storage types in local slot order.
    pub locals: Vec<IncanType>,
    /// The checked frame result before the declaring receiver closes any written `Self`.
    pub result: IncanType,
    /// Whether the first local is the declaring receiver.
    pub has_receiver: bool,
    /// Selected method and receiver pairs in first-use order.
    pub members: Vec<SelectedMember>,
    /// Generic calls that can contribute nominal layouts, in checked statement order.
    pub generic_calls: Vec<GenericCallFacts>,
}

/// The same checked type description used by the source and executable namespaces.
static DESCRIPTIONS: LazyLock<Vec<Description>> = LazyLock::new(|| {
    let mut descriptions = executable_type_descriptions(false);
    descriptions.push(model_description(
        ROOT,
        "incan.compiler.namespace-nominal-frames/1",
        &[ModelField::new(
            b"frames",
            "frames",
            concat!(
                "list<tuple<string,string,list<enum@b0e0f36c4c22>,enum@b0e0f36c4c22,boolean,",
                "list<tuple<string,enum@b0e0f36c4c22>>,",
                "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>>>",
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
