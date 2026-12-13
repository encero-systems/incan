//! Statement-derived callable default inputs carried above executable demand.

use std::collections::BTreeMap;

use incan_semantics_core::{CanonicalSymbolId, IncanType};
use serde::{Deserialize, Serialize};

/// Checked immutable callable uses and suppliers in this exact body revision.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CallableDefaultInputs {
    /// Invocation and forwarding facts for each immutable generic parameter.
    pub parameters: BTreeMap<usize, CallableParameterUses>,
    /// Named or forwarded inputs of each selected generic call, keyed by its checked source position.
    pub supplies: BTreeMap<usize, Vec<CallableSupply>>,
}

/// Enough information to find omissions once the supplier's checked signature is known.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CallableParameterUses {
    /// Each direct invocation's checked arity and explicitly omitted slots.
    pub invokes: Vec<(usize, Vec<usize>)>,
    /// Generic targets and their parameter slots that retain this exact callable input.
    pub forwards: Vec<(CanonicalSymbolId, usize)>,
    /// Whether this frame can change or exclusively lend its incoming callable value.
    pub mutable: bool,
}

/// One selected slot of a generic call and its exact immutable supplier.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct CallableSupply {
    /// Parameter position in the receiving generic.
    pub parameter: usize,
    /// Declared or caller-supplied source of the callable.
    pub source: CallableSupplier,
}

/// The immutable checked source of a callable argument.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum CallableSupplier {
    /// An exact named item with the checked arguments that close its declaration.
    Named(CanonicalSymbolId, Vec<IncanType>),
    /// One caller parameter with an independently selected supplier.
    Forwarded(usize),
}
