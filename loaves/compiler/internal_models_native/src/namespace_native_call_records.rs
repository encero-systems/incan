//! Checked callable boundaries and the source storage that selects their native operands.

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use super::{CheckedTextInput, CloneReceiverStep, ClosureBranch, FrameFieldRead};

/// Whether a registered method selects the same immutable length observation as builtin `len`.
pub fn is_frozen_length_method(method: BuiltinMethodId) -> bool {
    use incan_lang::lang::surface::{
        frozen_bytes_methods::FrozenBytesMethodId, frozen_dict_methods::FrozenDictMethodId,
        frozen_list_methods::FrozenListMethodId, frozen_set_methods::FrozenSetMethodId,
    };

    matches!(
        method,
        BuiltinMethodId::FrozenBytes(FrozenBytesMethodId::Len)
            | BuiltinMethodId::FrozenDict(FrozenDictMethodId::Len)
            | BuiltinMethodId::FrozenList(FrozenListMethodId::Len)
            | BuiltinMethodId::FrozenSet(FrozenSetMethodId::Len)
    )
}

/// Whether a registered carrier method only observes the receiver's tag.
pub fn is_carrier_predicate(method: BuiltinMethodId) -> bool {
    use incan_lang::lang::surface::{option_methods::OptionMethodId, result_methods::ResultMethodId};

    matches!(
        method,
        BuiltinMethodId::Option(OptionMethodId::IsSome | OptionMethodId::IsNone)
            | BuiltinMethodId::Result(ResultMethodId::IsOk | ResultMethodId::IsErr)
    )
}

/// A checked native call's declaration selector, with its source site and plain result slot.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NativeCallFacts {
    /// Canonical Rust item or compiled Loaf callable selected by the checker.
    pub target: CanonicalSymbolId,
    /// Checked type arguments in declaration order. A named associated call includes its applied owner before its
    /// method arguments.
    pub arguments: Vec<IncanType>,
    /// The whole checked receiver local when a source or compiled method selects the signature.
    pub receiver: Option<usize>,
    /// Typechecking's exact trait-slot arguments, distinct from a method's own binders and native SDK arguments.
    pub trait_arguments: Option<Vec<IncanType>>,
    /// Lexical owner of a checked future constructor, when this call produces an awaitable value.
    pub future_site: Option<CheckedFutureSite>,
    /// The whole checked destination local, when the call directly initializes one.
    pub result: Option<usize>,
    /// Written operands that can require boundary effects once the selected ABI is available.
    pub operands: Vec<NativeOperandFacts>,
    /// Omitted constructor fields or ordinary function slots selecting declaration-owned computations in order.
    pub defaults: Vec<usize>,
    /// Written field operands of an authenticated Rust record construction.
    pub native_constructor: bool,
    /// Source byte offset for the selected native declaration.
    pub start: usize,
}

/// Exact checked statement address used for a boxed future's native name.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CheckedFutureSite {
    /// Position in the final checked statement list.
    pub statement: usize,
    /// Enclosing checked regions, from the frame's root.
    pub branches: Vec<ClosureBranch>,
}

impl NativeCallFacts {
    /// Identify an ordinary synchronous source-call candidate before considering its selected declaration.
    pub fn uses_positioned_source_abi(&self) -> bool {
        self.uses_positioned_free_call() && self.arguments.is_empty()
    }

    /// Identify the checked binding of a fully supplied free function applied to concrete scalar types.
    pub fn uses_positioned_generic_abi(&self) -> bool {
        self.uses_positioned_free_call() && self.defaults.is_empty() && fixed_scalar_arguments(&self.arguments)
    }

    /// Keep direct source invocations distinct from receivers, trait dispatch and deferred execution.
    fn uses_positioned_free_call(&self) -> bool {
        self.target.kind == SemanticSourceTargetKind::Function
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && self.receiver.is_none()
            && self.trait_arguments.is_none()
            && self.future_site.is_none()
            && !self.native_constructor
    }

    /// Identify an exact named Rust call rather than a method receiver, constructor or future recipe.
    pub fn uses_positioned_rust_abi(&self) -> bool {
        self.target.kind == SemanticSourceTargetKind::RustItem
            && matches!(self.target.origin, SymbolOrigin::RustCrate(_))
            && self.receiver.is_none()
            && self.future_site.is_none()
            && !self.native_constructor
            && self.defaults.is_empty()
    }

    /// Lend the receiver type retained for the standard string conversion trait's associated method.
    pub fn string_conversion_receiver(&self) -> Option<&IncanType> {
        let [receiver] = self.arguments.as_slice() else {
            return None;
        };
        (is_string_conversion_method(&self.target)
            && self.receiver.is_none()
            && self.trait_arguments.is_none()
            && self.future_site.is_none()
            && self.defaults.is_empty()
            && !self.native_constructor
            && self.operands.len() <= 1
            && self.operands.first().is_none_or(|input| input.parameter == 0))
        .then_some(receiver)
    }

    /// Lend the checked owner, error, and codec of an associated reconstruction with one source slot.
    pub fn stored_reconstruction_arguments(&self) -> Option<&[IncanType; 3]> {
        if !is_stored_reconstruction(&self.target)
            || self.receiver.is_some()
            || self.future_site.is_some()
            || self.native_constructor
            || self.operands.len() > 1
            || self.operands.first().is_some_and(|operand| operand.parameter != 0)
            || !self.defaults.is_empty()
        {
            return None;
        }
        self.arguments.as_slice().try_into().ok()
    }

    /// Validate the checked global or baked input of a sequence builtin with no local storage slot.
    pub fn nonlocal_sequence_input(&self) -> Option<(incan_lang::lang::builtins::BuiltinFnId, &IncanType)> {
        use incan_lang::lang::builtins::BuiltinFnId;
        use incan_lang::lang::types::collections::CollectionTypeId;
        use incan_semantics_core::IncanPrimitiveType;

        let builtin = self.sequence_builtin()?;
        if !self.operands.is_empty() {
            return None;
        }
        let [source] = self.arguments.as_slice() else {
            return None;
        };
        let length = builtin == BuiltinFnId::Len
            && (matches!(source, IncanType::Primitive(IncanPrimitiveType::FrozenBytes))
                || [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
                    .into_iter()
                    .any(|collection| source.collection_arguments(collection).is_some()));
        (length
            || [
                CollectionTypeId::FrozenList,
                CollectionTypeId::FrozenDict,
                CollectionTypeId::FrozenSet,
            ]
            .into_iter()
            .any(|collection| source.collection_arguments(collection).is_some()))
        .then_some((builtin, source))
    }

    /// Lend the local and index of a nested list measured after materializing the selected element.
    pub fn indexed_list_length(&self) -> Option<(usize, CheckedTextInput)> {
        use incan_lang::lang::builtins::BuiltinFnId;

        if self.sequence_builtin()? != BuiltinFnId::Len || !self.arguments.is_empty() {
            return None;
        }
        let [
            NativeOperandFacts {
                parameter: 0,
                value: CheckedTextInput::Local { slot, .. },
                fields,
                access: CheckedOperandAccess::Index { key, .. },
                indexed_field,
                payload_steps,
            },
        ] = self.operands.as_slice()
        else {
            return None;
        };
        (fields.is_empty() && indexed_field.is_empty() && payload_steps.is_empty()).then_some((*slot, *key))
    }

    /// Lend the complete indexed path of a sequence operation or carrier tag observation.
    pub fn indexed_observation(
        &self,
    ) -> Option<(
        usize,
        &NativeOperandFacts,
        Option<incan_lang::lang::builtins::BuiltinFnId>,
    )> {
        use incan_lang::lang::builtins::method_from_parts;
        use incan_semantics_core::{HirSourceSpan, SymbolNamespace};

        if self.target.origin != SymbolOrigin::Builtin
            || self.target.scope_discriminant.is_some()
            || self.target.declaration_span != HirSourceSpan::new(0, 0)
            || !self.arguments.is_empty()
            || self.receiver.is_some()
            || self.trait_arguments.is_some()
            || self.future_site.is_some()
            || !self.defaults.is_empty()
            || self.native_constructor
        {
            return None;
        }
        let builtin = self.sequence_builtin();
        if builtin.is_none() {
            if self.target.namespace != SymbolNamespace::Member || self.target.kind != SemanticSourceTargetKind::Method
            {
                return None;
            }
            let (owner, member) = self.target.declaration_name.split_once('.')?;
            let method = method_from_parts(owner, member)?;
            if owner != method.owner() || member != method.member() || !is_carrier_predicate(method) {
                return None;
            }
        }
        let [operand] = self.operands.as_slice() else {
            return None;
        };
        let CheckedTextInput::Local { slot, clone: false } = operand.value else {
            return None;
        };
        (operand.parameter == 0
            && operand.access == (CheckedOperandAccess::IndexedField { borrowed: true })
            && operand.fields.is_empty()
            && operand.payload_steps.is_empty()
            && operand.indexed_field.iter().any(|step| step.index_input().is_some()))
        .then_some((slot, operand, builtin))
    }

    /// Identify an indexed sequence operation added after the length and tag observation profile.
    pub fn uses_indexed_sequence_operation(&self) -> bool {
        self.indexed_observation().is_some_and(|(_, _, builtin)| {
            builtin.is_some_and(|builtin| builtin != incan_lang::lang::builtins::BuiltinFnId::Len)
        })
    }

    /// Recognize a canonical compiler-owned sequence function independently of its retained operand.
    fn sequence_builtin(&self) -> Option<incan_lang::lang::builtins::BuiltinFnId> {
        use incan_lang::lang::builtins::{BuiltinFnId, as_str, from_str};
        use incan_semantics_core::{HirSourceSpan, SymbolNamespace};

        if self.target.origin != SymbolOrigin::Builtin
            || self.target.scope_discriminant.is_some()
            || self.target.declaration_span != HirSourceSpan::new(0, 0)
            || self.receiver.is_some()
            || self.trait_arguments.is_some()
            || self.future_site.is_some()
            || !self.defaults.is_empty()
            || self.native_constructor
        {
            return None;
        }
        match (&self.target.namespace, &self.target.kind) {
            (SymbolNamespace::OrdinaryLexical, SemanticSourceTargetKind::Builtin) => {
                let builtin = from_str(&self.target.declaration_name)?;
                (self.target.declaration_name == as_str(builtin)
                    && matches!(
                        builtin,
                        BuiltinFnId::Len | BuiltinFnId::Sorted | BuiltinFnId::Sum | BuiltinFnId::Min | BuiltinFnId::Max
                    ))
                .then_some(builtin)
            }
            (SymbolNamespace::Member, SemanticSourceTargetKind::Method) => {
                let (owner, member) = self.target.declaration_name.split_once('.')?;
                let method = incan_lang::lang::builtins::method_from_parts(owner, member)?;
                (owner == method.owner() && member == method.member() && is_frozen_length_method(method))
                    .then_some(BuiltinFnId::Len)
            }
            _ => None,
        }
    }

    /// Whether the call selects omissions on a bound model or class constructor.
    pub fn uses_constructor_defaults(&self) -> bool {
        !self.defaults.is_empty()
            && matches!(
                self.target.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
            )
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && self.arguments.is_empty()
            && self.receiver.is_none()
            && self.result.is_some()
    }

    /// Whether the checked source function or selected method has declaration-owned omitted arguments.
    pub fn uses_ordinary_defaults(&self) -> bool {
        !self.defaults.is_empty()
            && (self.target.kind == SemanticSourceTargetKind::Function && self.uses_source_boundary()
                || self.uses_associated_call()
                || self.uses_method_arguments() && self.defaults.iter().all(|slot| *slot > 0))
            && !self.native_constructor
    }

    /// Validate the builtin identity and exact scalar source of a native numeric resize.
    pub fn numeric_resize(
        &self,
    ) -> Option<(
        incan_lang::lang::types::numerics::NumericResizeMethodId,
        &incan_semantics_core::IncanPrimitiveType,
    )> {
        use incan_lang::lang::builtins::{BuiltinMethodId, method_from_parts};
        use incan_lang::lang::types::numerics::{NumericResizeMethodId, NumericTypeId};
        use incan_semantics_core::{HirSourceSpan, IncanPrimitiveType, SymbolNamespace};

        let target = &self.target;
        if target.origin != SymbolOrigin::Builtin
            || target.namespace != SymbolNamespace::Member
            || target.kind != SemanticSourceTargetKind::Method
            || target.scope_discriminant.is_some()
            || target.declaration_span != HirSourceSpan::new(0, 0)
            || self.receiver.is_some()
            || self.result.is_none()
            || self.operands.iter().any(|operand| operand.parameter != 0)
            || self.operands.len() > 1
        {
            return None;
        }
        let (owner, member) = target.declaration_name.split_once('.')?;
        let BuiltinMethodId::NumericResize(number, policy) = method_from_parts(owner, member)? else {
            return None;
        };
        let [IncanType::Primitive(source)] = self.arguments.as_slice() else {
            return None;
        };
        let source_matches = match source {
            IncanPrimitiveType::Int => number == NumericTypeId::I64,
            IncanPrimitiveType::Float => number == NumericTypeId::F64,
            IncanPrimitiveType::Numeric(kind) => *kind == number && number != NumericTypeId::Bool,
            _ => false,
        };
        (source_matches && matches!(policy, NumericResizeMethodId::Try | NumericResizeMethodId::Saturating))
            .then_some((policy, source))
    }

    /// Whether this boundary selects the typed payload of a checked source variant.
    pub fn uses_variant_operands(&self) -> bool {
        self.target.kind == SemanticSourceTargetKind::Variant
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && self.arguments.is_empty()
            && self.receiver.is_none()
            && self.result.is_some()
            && self.defaults.is_empty()
            && !self.operands.is_empty()
    }

    /// Whether a checked named call selects the operands, defaults, or result of a source associated declaration.
    pub fn uses_associated_call(&self) -> bool {
        self.target.kind == SemanticSourceTargetKind::Method
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && self.receiver.is_none()
            && (!self.operands.is_empty() || !self.defaults.is_empty() || self.result.is_some())
    }

    /// Whether an associated call's arguments include binders from its applied owner or method.
    pub fn uses_associated_application(&self) -> bool {
        self.uses_associated_call() && !self.arguments.is_empty()
    }

    /// Whether a checked call supplies arguments through a function-valued local or parameter.
    pub fn uses_callable_parameter(&self) -> bool {
        matches!(
            self.target.kind,
            SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
        ) && matches!(
            self.target.origin,
            SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
        ) && self.arguments.is_empty()
            && self.receiver.is_some()
            && self.defaults.is_empty()
    }

    /// Determine whether the checked selector uses source operands beyond the original Rust-item format.
    pub fn uses_source_boundary(&self) -> bool {
        (!self.operands.is_empty()
            || !self.defaults.is_empty()
            || matches!(self.target.origin, SymbolOrigin::Module(_)) && self.uses_positioned_source_abi()
            || self.target.kind == SemanticSourceTargetKind::Function
                && (!self.arguments.is_empty() || self.future_site.is_some()))
            && self.receiver.is_none()
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && (self.target.kind == SemanticSourceTargetKind::Function
                || matches!(
                    self.target.kind,
                    SemanticSourceTargetKind::Model
                        | SemanticSourceTargetKind::Class
                        | SemanticSourceTargetKind::Newtype
                ) && self.arguments.is_empty()
                    && self.result.is_some())
    }

    /// The projected receiver, when the checked method named one before its ordinary arguments.
    pub fn receiver_operand(&self) -> Option<&NativeOperandFacts> {
        (self.target.kind == SemanticSourceTargetKind::Method)
            .then_some(self.receiver)
            .flatten()
            .and_then(|_| self.operands.first().filter(|operand| operand.parameter == 0))
    }

    /// The written ordinary operands, in declaration-slot order after an optional receiver selection.
    pub fn ordinary_operands(&self) -> &[NativeOperandFacts] {
        &self.operands[usize::from(self.receiver_operand().is_some())..]
    }

    /// Identify an ordinary method with a whole receiver and explicit written-to-bound operand facts.
    pub fn uses_positioned_receiver_abi(&self) -> bool {
        let Some((operand, ordinary)) = self.operands.split_first() else {
            return false;
        };
        self.target.kind == SemanticSourceTargetKind::Method
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && matches!(operand.value, CheckedTextInput::Local { slot, clone: false } if Some(slot) == self.receiver)
            && operand.parameter == 0
            && operand.access == CheckedOperandAccess::Direct
            && operand.fields.is_empty()
            && operand.indexed_field.is_empty()
            && operand.payload_steps.is_empty()
            && ordinary.iter().all(|input| input.parameter > 0)
            && self.arguments.is_empty()
            && self.defaults.is_empty()
            && self.trait_arguments.is_none()
            && self.future_site.is_none()
            && !self.native_constructor
    }

    /// Whether this boundary retains the ordinary arguments of a selected source instance method.
    pub fn uses_method_arguments(&self) -> bool {
        (!self.operands.is_empty() || !self.defaults.is_empty() || self.has_method_selection())
            && self.receiver.is_some()
            && self.target.kind == SemanticSourceTargetKind::Method
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
    }

    /// Whether the source method selects an explicit adoption or closes method binders.
    pub fn has_method_selection(&self) -> bool {
        self.receiver.is_some() && (self.trait_arguments.is_some() || !self.arguments.is_empty())
    }

    /// The type parameter whose closed argument selects a receiverless trait slot's implementation, as in
    /// `K.ordinal_encoding()`. The record names the parameter in place of an owner.
    pub fn static_trait_receiver(&self) -> Option<&IncanType> {
        let ([receiver @ IncanType::TypeVar(_)], Some(_)) = (self.arguments.as_slice(), &self.trait_arguments) else {
            return None;
        };
        (self.receiver.is_none()
            && self.target.kind == SemanticSourceTargetKind::Method
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && self.operands.is_empty()
            && self.defaults.is_empty()
            && self.future_site.is_none()
            && !self.native_constructor)
            .then_some(receiver)
    }

    /// Whether this boundary uses an exact generic application or a projected native operand.
    pub fn uses_operand_projection(&self) -> bool {
        self.uses_source_boundary() && !self.arguments.is_empty()
            || self
                .operands
                .iter()
                .any(|operand| operand.access != CheckedOperandAccess::Direct)
    }
}

/// Whether every generic argument is a closed scalar that does not alter callable storage.
pub fn fixed_scalar_arguments(arguments: &[IncanType]) -> bool {
    use incan_semantics_core::IncanPrimitiveType::{Bool, Float, Int};
    !arguments.is_empty()
        && arguments
            .iter()
            .all(|ty| matches!(ty, IncanType::Primitive(Bool | Float | Int)))
}

/// Recognize the published standard method role before the consumer authenticates its exact selected trait slot.
pub fn is_string_conversion_method(identity: &CanonicalSymbolId) -> bool {
    use incan_lang::lang::{stdlib, trait_capabilities};
    use incan_semantics_core::SymbolNamespace;

    let standard = trait_capabilities::string_try_from();
    identity.kind == SemanticSourceTargetKind::Method
        && identity.namespace == SymbolNamespace::Member
        && identity.scope_discriminant.is_none()
        && standard.required_methods.contains(&identity.declaration_name.as_str())
        && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
            if library == stdlib::STDLIB_PRIMITIVES_LOAF && module_path.as_slice() == &standard.module_path[1..])
}

/// Identify the primitive Loaf's checked associated reconstruction slot.
pub fn is_stored_reconstruction(identity: &CanonicalSymbolId) -> bool {
    use incan_lang::lang::magic_methods::{self, MagicMethodId};
    use incan_lang::lang::stdlib;

    identity.kind == SemanticSourceTargetKind::Method
        && identity.declaration_name == magic_methods::as_str(MagicMethodId::Reconstruct)
        && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
            if library == stdlib::STDLIB_PRIMITIVES_LOAF
                && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE)
}

/// A checked argument's declared slot and source storage, without its executable expression.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NativeOperandFacts {
    /// Declared parameter slot, retaining the checker's binding.
    pub parameter: usize,
    /// Source local or literal and the checked ownership decision.
    pub value: CheckedTextInput,
    /// Canonical field path from the source local to the stored argument.
    pub fields: Vec<FrameFieldRead>,
    /// How the checked source selects its stored argument or materializes an exact literal.
    pub access: CheckedOperandAccess,
    /// Complete indexed field selection in checked source order, or empty for a direct, indexed, or sliced operand.
    pub indexed_field: Vec<CloneReceiverStep>,
    /// Ordered checked payload selections before the canonical field suffix.
    pub payload_steps: Vec<CheckedPayloadStep>,
}

/// One recorded payload selection proved by checked source narrowing.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CheckedPayloadStep {
    /// Select a member of the exact source union.
    Union(IncanType),
    /// Select the checked Some payload of an exact Option.
    Option {
        /// Accepted carrier before this projection.
        option_type: IncanType,
        /// Checked type of the Some payload.
        payload_type: IncanType,
    },
}

/// The selection from a canonical operand prefix needed by a typed call boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedOperandAccess {
    /// Pass the retained place or text literal directly through its parameter boundary.
    #[default]
    Direct,
    /// Read one retained sequence element or dictionary key.
    Index {
        /// Checked source of key or index, when it needs native materialization.
        key: CheckedTextInput,
        /// The checked source can lend this element to a shared argument slot.
        borrowed: bool,
    },
    /// Borrow intermediate elements and select a field from the final loan.
    IndexedField {
        /// The checked source may lend the selected field to a matching reference input.
        borrowed: bool,
    },

    /// Read a payload selected by the checker's explicit narrowing facts, followed by canonical fields.
    Payload,
    /// Materialize a new vector for the checked bounds of a slice.
    Slice,
    /// Materialize a byte vector, with writes only when the literal supplies bytes.
    BytesLiteral { nonempty: bool },
}
