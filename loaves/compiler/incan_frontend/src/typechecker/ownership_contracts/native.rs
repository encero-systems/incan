//! Native calls in an explicit body. The selected Rust signature gives every slot its access, as an explicit
//! contract would: a `&T` input is borrowed shared, a `&mut T` input exclusively, and a value input is owned. The
//! receiver is borrowed as `&self` or `&mut self` selects. Each call becomes an input call of the body, keyed by a
//! callee identity naming its Rust item at the call site, with the contract its signature gives it.

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

use super::{InputCall, InputCallKind};
use crate::ast::{Receiver, Span};
use crate::ownership_metadata::{AccessMode, CheckedOwnershipContract, SourceSlot, TypeComponent};
use crate::symbols::ResolvedType;
use crate::typechecker::RustCheckedCall;
use crate::typechecker::type_info::{ProtocolArtifacts, RustInteropArtifacts};

/// A native function returning the same callable type binder as exactly one input preserves that environment's
/// dependencies. Equal substituted function types alone are insufficient: rustc's signature identities must agree.
fn native_callable_result_source(checked: &RustCheckedCall) -> Option<SourceSlot> {
    if !matches!(checked.return_type, ResolvedType::Function(..))
        || checked.signature_loans.len() != checked.parameters.len() + 1
    {
        return None;
    }
    let result = checked.signature_loans.last()?;
    let [binder] = result.as_slice() else { return None };
    if !binder.starts_with("type:") {
        return None;
    }
    let mut sources = checked
        .parameters
        .iter()
        .zip(&checked.signature_loans)
        .enumerate()
        .filter(|(_, (parameter, loans))| matches!(parameter.ty, ResolvedType::Function(..)) && *loans == result);
    let (index, _) = sources.next()?;
    if sources.next().is_some() {
        return None;
    }
    if checked.has_receiver && index == 0 {
        Some(SourceSlot::Receiver)
    } else {
        Some(SourceSlot::Parameter(index - usize::from(checked.has_receiver)))
    }
}

/// The admitted owners retained by one native result and the carrier payload that exposes its borrowed value. An
/// empty source set is a rustc-proven static result; `None` from selection means the result holds no native loan.
#[derive(Debug, Clone)]
pub(super) struct NativeResultDependencies {
    pub(super) call: String,
    pub(super) sources: Vec<SourceSlot>,
    pub(super) storage: NativeResultStorage,
}

/// The part of a native result that can retain its signature-proven dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeResultStorage {
    /// The native value itself retains its source.
    Direct,
    /// One builtin carrier payload retains its source.
    Payload(usize),
    /// Both Result payloads retain the same source.
    SharedResult,
}

impl NativeResultDependencies {
    /// Select a single borrowed payload when no other variant can retain the result loan.
    pub(super) fn carried_payload(&self) -> Option<usize> {
        match self.storage {
            NativeResultStorage::Payload(slot) => Some(slot),
            NativeResultStorage::Direct | NativeResultStorage::SharedResult => None,
        }
    }

    /// A carrier cannot itself be substituted for an existing borrowed place.
    pub(super) fn holds_direct_loan(&self) -> bool {
        self.storage == NativeResultStorage::Direct
    }
}

/// Retain native calls for this invocation frame from their checked signatures. Calls already owned by this frame
/// or by a nested callable stay with that owner. A released closure's calls may belong to its parent, so checking
/// that closure again must rebuild those facts under its new frame rather than reuse the parent's facts.
/// A call whose signature gives a slot no access the source flow can check is left without one, and the source flow
/// refuses it. `body` selects the source extent; without it the checked native calls are this body's own.
pub(in crate::typechecker) fn retain_native_input_calls(
    protocols: &mut ProtocolArtifacts,
    rust: &RustInteropArtifacts,
    owner: &CanonicalSymbolId,
    body: Option<Span>,
) {
    for (&span, checked) in &rust.checked_calls {
        // ---- Calls executed by this frame rather than a nested callable ----
        if body.is_some_and(|body| span.start < body.start || span.end > body.end) {
            continue;
        }
        if let Some(previous) = protocols
            .explicit_input_calls
            .get(&span)
            .and_then(|call| call.owner.as_ref())
        {
            if previous == owner {
                continue;
            }
            // A nested declaration and its call share this source origin. Its deferred body keeps its own proof
            // when the enclosing body admits native calls over the larger source extent.
            let frame = previous.declaration_span;
            if previous.origin == owner.origin
                && body.is_some_and(|body| {
                    body.start <= frame.start
                        && frame.start <= span.start
                        && span.end <= frame.end
                        && frame.end <= body.end
                })
            {
                continue;
            }
        }

        // ---- Rebuild a missing or foreign-frame fact from the selected native signature ----
        let Some((call, contract)) = native_input_call(owner, span, checked) else {
            continue;
        };
        protocols.native_input_contracts.insert(call.callee.clone(), contract);
        protocols.explicit_input_calls.insert(span, call);
    }
}

/// Restore the checked native calls of each invocation frame from that frame's retained graph. A graph that names
/// another Rust item at a call than its checked native call selected is refused.
pub(in crate::typechecker) fn restore_native_input_calls(
    protocols: &mut ProtocolArtifacts,
    rust: &RustInteropArtifacts,
) -> bool {
    for (owner, flow) in &protocols.explicit_input_flow {
        let graph = match flow {
            super::InputFlow::Checked { graph, .. } | super::InputFlow::Invalid { graph, .. } => graph,
            super::InputFlow::Unavailable(_) => continue,
        };
        for (&span, invocation) in &graph.invocations {
            if !protocols.explicit_input_calls.contains_key(&span)
                && let Some(checked) = rust.checked_calls.get(&span)
                && let Some((call, contract)) = native_input_call(owner, span, checked)
            {
                protocols.native_input_contracts.insert(call.callee.clone(), contract);
                protocols.explicit_input_calls.insert(span, call);
            }
            if matches!(invocation.callee.origin, SymbolOrigin::RustCrate(_))
                && protocols
                    .explicit_input_calls
                    .get(&span)
                    .is_none_or(|call| call.callee != invocation.callee)
            {
                return false;
            }
        }
    }
    true
}

/// The callee identity of a native call: its Rust item, anchored at the call site.
pub(in crate::typechecker) fn native_callee(path: &str, span: Span) -> Option<CanonicalSymbolId> {
    let segments: Vec<String> = path.split("::").map(str::to_owned).collect();
    Some(CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        declaration_name: segments.last()?.clone(),
        origin: SymbolOrigin::RustCrate(segments),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: span,
    })
}

/// The input call and contract a native call's checked signature gives it.
fn native_input_call(
    owner: &CanonicalSymbolId,
    span: Span,
    checked: &RustCheckedCall,
) -> Option<(InputCall, CheckedOwnershipContract)> {
    // The checked parameters keep each native slot's reference mode, the receiver's first.
    let first = usize::from(checked.has_receiver);
    let receiver = match checked.parameters.first().map(|parameter| &parameter.ty) {
        _ if !checked.has_receiver => None,
        Some(ResolvedType::Ref(_)) => Some(Receiver::Immutable),
        Some(ResolvedType::RefMut(_)) => Some(Receiver::Mutable),
        // A value receiver is represented as present here; source flow reads or moves it according to its checked
        // Copy capability instead of manufacturing a receiver loan.
        Some(_) => Some(Receiver::Immutable),
        None => return None,
    };
    let mut parameters = checked.parameters.get(first..)?.to_vec();
    let mut modes = Vec::with_capacity(parameters.len());
    for (slot, parameter) in parameters.iter_mut().enumerate() {
        let (mode, underlying) = match &parameter.ty {
            ResolvedType::Ref(inner) => (OwnershipMode::Borrowed, inner.as_ref().clone()),
            ResolvedType::RefMut(inner) => (OwnershipMode::BorrowedMut, inner.as_ref().clone()),
            other => (OwnershipMode::Owned, other.clone()),
        };
        // An input call's parameters carry value types; the contract carries their access.
        parameter.ty = underlying.clone();
        modes.push(AccessMode {
            mode,
            component: TypeComponent {
                parameter: Some(slot),
                children: Vec::new(),
            },
            underlying,
        });
    }
    let callee = native_callee(&checked.path, span)?;
    let call = InputCall {
        site: span,
        kind: InputCallKind::Native,
        prospective_only: false,
        owner: Some(owner.clone()),
        callee,
        parameters,
        receiver,
        generic_result_source: native_callable_result_source(checked),
    };
    let contract = CheckedOwnershipContract {
        schema_version: 1,
        modes,
        result_source: None,
    };
    Some((call, contract))
}

impl crate::typechecker::TypeCheckInfo {
    /// Whether a selected native method takes its receiver by value rather than by shared or mutable reference.
    pub(in crate::typechecker) fn native_value_receiver(&self, span: Span) -> bool {
        self.protocols
            .explicit_input_calls
            .get(&span)
            .is_some_and(|call| call.kind == InputCallKind::Native && call.receiver.is_some())
            && self
                .rust
                .checked_calls
                .get(&span)
                .and_then(|call| call.parameters.first())
                .is_some_and(|parameter| !matches!(parameter.ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_)))
    }
}

impl crate::typechecker::TypeChecker {
    /// Whether a checked native result has complete signature facts and cannot retain a native loan. This lets an
    /// aggregate such as `Result[usize, Error]` finish a call without borrowing merely because its receiver was lent.
    pub(super) fn native_result_is_independent(&self, span: Span) -> bool {
        self.type_info.rust.checked_calls.get(&span).is_some_and(|call| {
            call.signature_loans.len() == call.parameters.len() + 1
                && !self.type_holds_native_signature_loan(&call.return_type)
        })
    }

    /// RFC 164 with slice 09B for an Incan callee: an ordinary call whose result is the native reference borrows from
    /// the input Rust's lifetime elision ties it to, the receiver or else the only argument slot holding a borrow. A
    /// borrow-only signature's borrowed result names that input with `from`, checked at its declaration.
    fn ordinary_result_dependencies(&self, span: Span) -> Result<Option<NativeResultDependencies>, String> {
        let Some(call) = self
            .type_info
            .protocols
            .explicit_input_calls
            .get(&span)
            .filter(|call| call.kind == InputCallKind::Ordinary)
        else {
            return Ok(None);
        };
        if !matches!(
            self.type_info.expr_type(span),
            Some(ResolvedType::Ref(_) | ResolvedType::RefMut(_))
        ) {
            return Ok(None);
        }
        let sources = if call.receiver.is_some() {
            vec![SourceSlot::Receiver]
        } else {
            let borrowed: Vec<usize> = call
                .parameters
                .iter()
                .enumerate()
                .filter(|(_, parameter)| holds_reference(&parameter.ty))
                .map(|(slot, _)| slot)
                .collect();
            match borrowed.as_slice() {
                [slot] => vec![SourceSlot::Parameter(*slot)],
                _ => {
                    return Err(format!(
                        "`{}` returns a borrow that Rust's elision ties to no single input",
                        call.callee.declaration_name
                    ));
                }
            }
        };
        Ok(Some(NativeResultDependencies {
            call: call.callee.declaration_name.clone(),
            sources,
            storage: NativeResultStorage::Direct,
        }))
    }

    /// Whether a call is an ordinary call whose result is a borrow of one of its inputs.
    pub(super) fn ordinary_borrowed_result(&self, span: Span) -> bool {
        self.ordinary_result_dependencies(span)
            .is_ok_and(|dependencies| dependencies.is_some())
    }

    /// Select every caller-owned input whose Rust loan identity occurs in this native call's result. Missing facts
    /// retain the established refusal, while an exact empty result set represents a static lifetime.
    pub(super) fn native_result_dependencies(&self, span: Span) -> Result<Option<NativeResultDependencies>, String> {
        self.native_result_dependencies_for(span, false)
    }

    /// A returned reference payload requires a lifetime shared with an input. An equal type parameter or a
    /// receiver that happens to carry a loan independently supplies no proof of that reference's lifetime.
    pub(super) fn native_carrier_result_dependencies(
        &self,
        span: Span,
    ) -> Result<Option<NativeResultDependencies>, String> {
        self.native_result_dependencies_for(span, true)
    }

    /// Project the selected signature's loan identities. Ordinary retained native owners also use the existing
    /// owner-type dependency policy. A declared reference payload uses only the signature's lifetime edges.
    fn native_result_dependencies_for(
        &self,
        span: Span,
        lifetime_only: bool,
    ) -> Result<Option<NativeResultDependencies>, String> {
        let Some(call) = self.type_info.rust.checked_calls.get(&span) else {
            return if lifetime_only {
                Ok(None)
            } else {
                self.ordinary_result_dependencies(span)
            };
        };
        if !self.type_holds_native_signature_loan(&call.return_type) {
            return Ok(None);
        }
        let expected = call.parameters.len() + 1;
        if call.signature_loans.len() != expected {
            return Err(format!(
                "native call `{}` has no retained result loan contract",
                call.path
            ));
        }
        let result = call
            .signature_loans
            .last()
            .ok_or_else(|| format!("native call `{}` has no retained result loan contract", call.path))?;
        let is_evidence =
            |identity: &String| !lifetime_only || identity == "elided" || identity.starts_with("lifetime:");
        if !result.iter().any(is_evidence) {
            return Ok(Some(NativeResultDependencies {
                call: call.path.clone(),
                sources: Vec::new(),
                storage: native_result_storage(self, &call.return_type, false)?,
            }));
        }
        let first_argument = usize::from(call.has_receiver);
        let mut sources = Vec::new();
        for (index, loans) in call.signature_loans[..call.parameters.len()].iter().enumerate() {
            if !self.type_holds_native_signature_loan(&call.parameters[index].ty)
                || !loans.iter().any(|loan| is_evidence(loan) && result.contains(loan))
            {
                continue;
            }
            let source = if call.has_receiver && index == 0 {
                SourceSlot::Receiver
            } else {
                SourceSlot::Parameter(index - first_argument)
            };
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        // A method on a native owner with lifetime parameters may return the owner's carried loan rather than the
        // receiver reference's call-bounded loan. Rust's signature establishes that result lifetime, and the source
        // receiver is the Incan value that physically carries it.
        if !lifetime_only
            && sources.is_empty()
            && call.has_receiver
            && call
                .parameters
                .first()
                .map(|parameter| match &parameter.ty {
                    ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => inner.as_ref(),
                    value => value,
                })
                .is_some_and(|receiver| self.type_holds_native_signature_loan(receiver))
        {
            sources.push(SourceSlot::Receiver);
        }
        if sources.is_empty() {
            return Err(format!(
                "native call `{}` returns a borrowed value without an admitted Incan owner",
                call.path
            ));
        }
        let storage = native_result_storage(self, &call.return_type, !lifetime_only && sources.len() == 1)?;
        Ok(Some(NativeResultDependencies {
            call: call.path.clone(),
            sources,
            storage,
        }))
    }
}

/// Identify the borrowed storage of a native result. Both arms can share one source only when the signature proves
/// one common owner. A computation that requires different owners per arm still needs variant-specific evidence.
fn native_result_storage(
    checker: &crate::typechecker::TypeChecker,
    result: &ResolvedType,
    common_owner: bool,
) -> Result<NativeResultStorage, String> {
    let ResolvedType::Generic(_, arguments) = result else {
        return Ok(NativeResultStorage::Direct);
    };
    if result.is_option() {
        let borrowed = arguments
            .first()
            .is_some_and(|value| checker.type_holds_native_signature_loan(value));
        return Ok(if borrowed {
            NativeResultStorage::Payload(0)
        } else {
            NativeResultStorage::Direct
        });
    }
    if result.is_result() {
        let borrowed = arguments
            .iter()
            .enumerate()
            .filter_map(|(index, value)| checker.type_holds_native_signature_loan(value).then_some(index))
            .collect::<Vec<_>>();
        return match borrowed.as_slice() {
            [] => Ok(NativeResultStorage::Direct),
            [payload] => Ok(NativeResultStorage::Payload(*payload)),
            [0, 1] if common_owner => Ok(NativeResultStorage::SharedResult),
            _ => Err("native Result carries loans in more than one payload".into()),
        };
    }
    Ok(NativeResultStorage::Direct)
}

/// Whether a type holds a native reference at any depth: one input lifetime for Rust's elision.
fn holds_reference(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Ref(_) | ResolvedType::RefMut(_) => true,
        ResolvedType::Generic(_, arguments) | ResolvedType::Tuple(arguments) => arguments.iter().any(holds_reference),
        ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => holds_reference(inner),
        ResolvedType::FrozenDict(key, value) => holds_reference(key) || holds_reference(value),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{ResolvedType, RustCheckedCall, SourceSlot, Span};
    use crate::symbols::CallableParam;
    use crate::typechecker::TypeChecker;

    /// Equal generic types in a Rust signature do not make a static reference borrow its input.
    #[test]
    fn carried_native_reference_requires_lifetime_identity() -> Result<(), String> {
        let mut checker = TypeChecker::new();
        let span = Span::new(0, 1);
        let reference = ResolvedType::Ref(Box::new(ResolvedType::Int));
        checker.type_info.rust.checked_calls.insert(
            span,
            RustCheckedCall {
                storage: None,
                source_type_parameters: Vec::new(),
                signature_loans: vec![vec!["type:T".into()], vec!["type:T".into()]],
                receiver_adjustments: Vec::new(),
                path: "native::reference".into(),
                type_arguments: vec![ResolvedType::Int],
                parameters: vec![CallableParam::positional(reference.clone())],
                return_type: ResolvedType::Generic("Option".into(), vec![reference]),
                result_item_path: None,
                has_receiver: false,
            },
        );
        let relation = checker
            .native_carrier_result_dependencies(span)?
            .ok_or("missing native result")?;
        assert!(relation.sources.is_empty());
        let call = checker
            .type_info
            .rust
            .checked_calls
            .get_mut(&span)
            .ok_or("missing native signature")?;
        for slot in &mut call.signature_loans {
            slot.push("lifetime:a".into());
        }
        let relation = checker
            .native_carrier_result_dependencies(span)?
            .ok_or("missing native result")?;
        assert_eq!(relation.sources, [SourceSlot::Parameter(0)]);
        assert_eq!(relation.carried_payload(), Some(0));
        Ok(())
    }
}
