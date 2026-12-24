//! Grammar for plain values emitted by generated checker call-artifact projections.

/// A generated call-artifact row's grammar: one checked type, one `true` flag, one checked identity, one collection
/// or one resolved operator call. A codec whose values have structure of their own admits no plain values: its row is
/// read by the grammar in `input_fields::call_artifacts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallArtifactCodec {
    SpanType,
    SpanSet,
    SpanIdentity,
    Operator,
    Method,
    StoredCallableCall,
    StoredCallableSupply,
    StoredCallableReturn,
    StoredCallableInvocation,
    Collection,
    ReexportCall,
    ConstructorBinding,
    IsInstanceTarget,
    FixedUnpack,
    GeneratedMembers,
    ErrorDisplays,
}

impl CallArtifactCodec {
    /// Return the stable string spelling of this codec.
    pub fn value(&self) -> String {
        match self {
            Self::SpanType => "span-type",
            Self::SpanSet => "span-set",
            Self::SpanIdentity => "span-identity",
            Self::Operator => "operator",
            Self::StoredCallableCall => "stored-callable-call",
            Self::StoredCallableSupply => "stored-callable-supply",
            Self::StoredCallableReturn => "stored-callable-return",
            Self::StoredCallableInvocation => "stored-callable-invocation",
            Self::Method => "method",
            Self::Collection => "collection",
            Self::ReexportCall => "reexport-call",
            Self::ConstructorBinding => "constructor-binding",
            Self::IsInstanceTarget => "isinstance-target",
            Self::FixedUnpack => "fixed-unpack",
            Self::GeneratedMembers => "generated-members",
            Self::ErrorDisplays => "error-displays",
        }
        .to_owned()
    }

    /// Classify a codec by its value-enum spelling.
    pub fn from_value(value: &str) -> Option<Self> {
        match value {
            "span-type" => Some(Self::SpanType),
            "span-set" => Some(Self::SpanSet),
            "span-identity" => Some(Self::SpanIdentity),
            "operator" => Some(Self::Operator),
            "stored-callable-call" => Some(Self::StoredCallableCall),
            "stored-callable-supply" => Some(Self::StoredCallableSupply),
            "stored-callable-return" => Some(Self::StoredCallableReturn),
            "stored-callable-invocation" => Some(Self::StoredCallableInvocation),
            "method" => Some(Self::Method),
            "collection" => Some(Self::Collection),
            "reexport-call" => Some(Self::ReexportCall),
            "constructor-binding" => Some(Self::ConstructorBinding),
            "isinstance-target" => Some(Self::IsInstanceTarget),
            "fixed-unpack" => Some(Self::FixedUnpack),
            "generated-members" => Some(Self::GeneratedMembers),
            "error-displays" => Some(Self::ErrorDisplays),
            _ => None,
        }
    }

    /// Whether these flat values are what a plain codec writes.
    pub fn admits_plain_values(&self, values: &[String]) -> bool {
        match (self, values) {
            (Self::SpanSet, [flag]) => flag == "true",
            (Self::SpanIdentity, [identity]) => !identity.is_empty(),
            (Self::Collection, [name]) => incan_lang::lang::types::collections::from_str(name).is_some(),
            (Self::StoredCallableCall, [slot, caller, mutable]) => {
                !slot.is_empty() && !caller.is_empty() && matches!(mutable.as_str(), "true" | "false")
            }
            (Self::StoredCallableSupply, [slot, label, owner, name, signature, carrier]) => {
                [slot, label, owner, name, signature, carrier]
                    .iter()
                    .all(|field| !field.is_empty())
            }
            (Self::StoredCallableReturn, [owner, _, carrier, mutable]) => {
                !owner.is_empty() && !carrier.is_empty() && matches!(mutable.as_str(), "true" | "false")
            }
            (Self::StoredCallableInvocation, [producer, binding]) => !producer.is_empty() && !binding.is_empty(),
            (Self::Operator, [kind, method]) => OperatorKind::from_value(kind).is_some() && !method.is_empty(),
            _ => false,
        }
    }
}

/// Operator spelling and enum value are specified together for both directions.
macro_rules! operator_kinds {
    ($($kind:ident = $text:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum OperatorKind { $($kind),+ }

        impl OperatorKind {
            /// Recognize the exact spelling supplied by the frontend.
            pub fn from_value(value: &str) -> Option<Self> {
                match value { $($text => Some(Self::$kind),)+ _ => None }
            }

            /// Return the record spelling of this operator.
            pub fn value(&self) -> String {
                match self { $(Self::$kind => $text,)+ }.to_owned()
            }
        }
    }
}
operator_kinds! {
    Binary = "binary", Unary = "unary", Index = "index", Slice = "slice", IndexAssign = "index-assign",
    Truthiness = "truthiness", Len = "len", Contains = "contains", Call = "call",
    ConsumingCall = "consuming-call", MutableCall = "mutable-call",
}

/// Identify the grammar of one field's rows. The checker writes a row for every field of its call-artifact schema that
/// another record family doesn't carry, and its generated codec test requires each of them to have an entry here.
pub fn call_artifact_codec(selector: &str) -> Option<CallArtifactCodec> {
    match selector {
        "body_ir_factory_owner_types"
        | "body_ir_constructor_types"
        | "inferred_constructor_types"
        | "inferred_call_result_types"
        | "race_arm_binding_types" => Some(CallArtifactCodec::SpanType),
        "body_ir_factory_result_conflicts"
        | "mutable_receiver_method_calls"
        | "closure_holding_params"
        | "closure_returning_callables"
        | "capturing_callable_bindings" => Some(CallArtifactCodec::SpanSet),
        "body_ir_string_slice_members"
        | "body_ir_self_result_methods"
        | "body_ir_async_call_targets"
        | "body_ir_native_argument_identities"
        | "body_ir_native_codec_members"
        | "body_ir_stored_callable_fields"
        | "body_ir_generic_newtype_constructors"
        | "source_display_methods"
        | "stored_callable_places"
        | "stored_callable_producers" => Some(CallArtifactCodec::SpanIdentity),
        "stored_callable_calls" => Some(CallArtifactCodec::StoredCallableCall),
        "stored_callable_supplies" => Some(CallArtifactCodec::StoredCallableSupply),
        "stored_callable_returns" => Some(CallArtifactCodec::StoredCallableReturn),
        "stored_callable_return_invocations" => Some(CallArtifactCodec::StoredCallableInvocation),
        "resolved_method_calls" => Some(CallArtifactCodec::Method),
        "resolved_collection_constructors" => Some(CallArtifactCodec::Collection),
        "body_ir_reexport_calls" => Some(CallArtifactCodec::ReexportCall),
        "body_ir_native_constructor_bindings" | "body_ir_module_constructor_bindings" => {
            Some(CallArtifactCodec::ConstructorBinding)
        }
        "isinstance_targets" => Some(CallArtifactCodec::IsInstanceTarget),
        "fixed_unpack_plans" => Some(CallArtifactCodec::FixedUnpack),
        "compiler_generated_member_identities" => Some(CallArtifactCodec::GeneratedMembers),
        "error_message_display_types" => Some(CallArtifactCodec::ErrorDisplays),
        "resolved_operator_calls" => Some(CallArtifactCodec::Operator),
        _ => None,
    }
}
