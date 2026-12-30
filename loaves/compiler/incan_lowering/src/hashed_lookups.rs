//! Set and dictionary lookups. A lookup only reads its key, so the native call borrows it and the program keeps it.

use incan_mir_plan_native::{ExternalFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::Operand as SourceOperand;

use crate::call_arguments::call_argument_operand;
use crate::collections::{collection_arguments, collection_reference};
use crate::dictionary_key_text::formatter_pointer;
use crate::frame::Builder;
use crate::layout_types::shared_receiver_type;

/// The dictionary read that lends the value a key selects.
pub(crate) const DICTIONARY_ENTRY: &str = "incan_std_primitives::collections::dict_get_with_key_text";
/// The dictionary read that copies the value a key selects out of a guarded static.
pub(crate) const DICTIONARY_ENTRY_COPY: &str = "incan_std_primitives::collections::dict_copy_with_key_text";
/// The exclusive loan of the value a key selects.
pub(crate) const DICTIONARY_ENTRY_MUT: &str = "incan_std_primitives::collections::dict_get_mut_with_key_text";

/// The key a lookup passes: the type its hash table hashes and compares, and the shared reference that carries it.
pub(crate) struct KeyProbe {
    pub(crate) ty: PlanType,
    pub(crate) reference: PlanType,
}

impl KeyProbe {
    /// A text key is probed as a string slice, so a literal or a text view needs no owned `String`.
    pub(crate) fn for_key(key: &PlanType) -> Result<Self, String> {
        if *key == PlanType::String {
            return Ok(Self {
                ty: PlanType::NativeStr,
                reference: PlanType::StrRef,
            });
        }
        Self::stored(key)
    }

    /// Probe with a reference to the stored key type. A static's guard forwards its key through a frame of its own,
    /// whose parameters can't be string slices.
    pub(crate) fn stored(key: &PlanType) -> Result<Self, String> {
        Ok(Self {
            ty: key.clone(),
            reference: shared_receiver_type(key.clone())?,
        })
    }

    /// Lend the checked key for the duration of the call.
    pub(crate) fn lend(
        &self,
        builder: &mut Builder,
        key: &SourceOperand,
        span: &SourceSpan,
    ) -> Result<Operand, String> {
        call_argument_operand(builder, key, &self.reference, span, false, IncanInputAccess::Inferred)
    }
}

/// A native lookup in a set or a dictionary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HashedLookup {
    /// Whether the set holds the value, or the dictionary has an entry for the key.
    Contains,
    /// The stored value as an `Option`, copied out.
    Find,
    /// The stored value as an `Option` that holds a reference to it.
    FindLoan,
    /// The stored value, copied out, or the default the call takes.
    FindOr,
    /// The stored value, copied out of a guarded static, or the missing-key error.
    EntryCopy,
    /// An exclusive loan of the stored value, or the missing-key error.
    EntryMut,
}

impl HashedLookup {
    /// Declare the lookup for one checked collection and probe. `result` is the checked `Option` carrier of a
    /// [`HashedLookup::Find`] or a [`HashedLookup::FindLoan`], or the loan of an [`HashedLookup::EntryMut`]; every
    /// other result follows from the collection.
    pub(crate) fn declare(
        self,
        collection: &PlanType,
        probe: &KeyProbe,
        result: Option<PlanType>,
        span: &SourceSpan,
    ) -> Result<ExternalFunction, String> {
        let arguments = collection_arguments(collection);
        let mut parameters = vec![
            collection_reference(collection, self == Self::EntryMut),
            probe.reference.clone(),
        ];
        let [key, rest @ ..] = arguments.as_slice() else {
            return Err("unsupported Body IR lookup in a noncollection".into());
        };
        let (path, result) = match (self, rest, result) {
            (Self::Contains, [], None) => ("incan_std_primitives::collections::set_contains", PlanType::Bool),
            (Self::Contains, [_], None) => ("incan_std_primitives::collections::dict_contains_key", PlanType::Bool),
            (Self::Find, [_], Some(option)) => ("incan_std_primitives::collections::dict_find", option),
            (Self::FindLoan, [_], Some(option)) => ("std::collections::HashMap::get", option),
            (Self::FindOr, [value], None) => {
                parameters.push(value.clone());
                ("incan_std_primitives::collections::dict_find_or", value.clone())
            }
            (Self::EntryCopy, [value], None) => (DICTIONARY_ENTRY_COPY, value.clone()),
            (Self::EntryMut, [_], Some(loan)) => (DICTIONARY_ENTRY_MUT, loan),
            _ => return Err("unsupported Body IR set indexing".into()),
        };
        if matches!(self, Self::EntryCopy | Self::EntryMut) {
            parameters.push(formatter_pointer(probe.reference.clone()));
        }
        let mut type_arguments = vec![key.clone(), probe.ty.clone()];
        type_arguments.extend(rest.iter().cloned());
        if self == Self::FindLoan {
            // The map's own method declares its value before the probe that its call adds.
            type_arguments.swap(1, 2);
        }
        Ok(ExternalFunction {
            loan_contract: incan_mir_plan_native::ExternalLoanContract {
                container_payloads: match rest {
                    [] => vec![0],
                    [_] if self == Self::FindLoan => vec![0, 1],
                    [_] => vec![0, 2],
                    _ => return Err("unsupported Body IR lookup payload arity".into()),
                },
                result_source: matches!(self, Self::FindLoan | Self::EntryMut).then_some(0),
            },
            path: path.into(),
            type_arguments,
            parameters,
            return_type: result,
            span: span.clone(),
        })
    }
}
