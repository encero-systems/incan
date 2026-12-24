//! Settle the invocation requirements collected by ordinary checked source calls.

use std::collections::BTreeMap;

use incan_lang::interop::capabilities::CallableReceiver;
use incan_semantics_core::CanonicalSymbolId;

use crate::ast::Span;
use crate::diagnostics::CompileError;

/// A checked call to a stored callable within its declaring compilation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SlotCall {
    pub slot: CanonicalSymbolId,
    pub caller: CanonicalSymbolId,
    pub span: Span,
    pub mutable_reach: bool,
    /// The binding the call reaches the stored value through, named in the hint of a refused read-only call.
    pub root: Option<String>,
}

impl SlotCall {
    /// Whether the calling body sits in the module that declares the slot, which votes on its own slots.
    fn declared_beside_slot(&self) -> bool {
        let owner = incan_semantics_core::canonical_module_identity(&self.slot);
        owner.is_some() && owner == incan_semantics_core::canonical_module_identity(&self.caller)
    }
}

/// The settled receiver and the checked call which determines that guarantee.
#[derive(Debug, Default, Clone)]
pub(crate) struct SlotGuarantee {
    read_only_call: Option<SlotCall>,
    mutable_call: Option<SlotCall>,
}

impl SlotGuarantee {
    /// Record the first call of each kind in the unit's source order.
    pub(crate) fn observe(&mut self, call: &SlotCall) {
        let witness = if call.mutable_reach {
            &mut self.mutable_call
        } else {
            &mut self.read_only_call
        };
        if witness.as_ref().is_none_or(|previous| {
            (&call.caller.origin, call.span, &call.caller) < (&previous.caller.origin, previous.span, &previous.caller)
        }) {
            *witness = Some(call.clone());
        }
    }

    /// Any read-only call fixes shared access; an uncalled slot has the same guarantee.
    pub(crate) fn receiver(&self) -> CallableReceiver {
        if self.read_only_call.is_some() || self.mutable_call.is_none() {
            CallableReceiver::Shared
        } else {
            CallableReceiver::Mutable
        }
    }

    /// Cite the first read-only call, or the first mutable call when every call has mutable reach.
    pub(crate) fn witness(&self) -> Option<&SlotCall> {
        self.read_only_call.as_ref().or(self.mutable_call.as_ref())
    }
}

/// A checked supply whose mutable carrier can only be admitted after all declaring calls settle.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SlotSupply {
    pub slot: CanonicalSymbolId,
    pub label: String,
    pub owner: String,
    pub slot_name: String,
    pub signature: String,
    pub carrier: String,
    pub span: Span,
}

impl SlotSupply {
    /// Report a receiver mismatch at the supplier. Related locations retain their own source origin.
    pub(crate) fn refusal(&self, guarantees: &BTreeMap<CanonicalSymbolId, SlotGuarantee>) -> Option<CompileError> {
        let guarantee = guarantees.get(&self.slot);
        if guarantee.is_some_and(|guarantee| guarantee.receiver() == CallableReceiver::Mutable) {
            return None;
        }
        let mut error = CompileError::type_error(
            format!(
                "Callable {} requires a read-only receiver. '{}' changes state when called from '{}'.",
                self.label, self.carrier, self.slot_name,
            ),
            self.span,
        )
        .with_hint(format!(
            "Use a generic owner such as '{}[F with Callable[{}]]' to retain the carrier's receiver",
            self.owner, self.signature,
        ));
        if let Some(call) = guarantee.and_then(SlotGuarantee::witness) {
            error = error.with_related_declaration_at(
                call.caller.clone(),
                call.span,
                format!(
                    "'{}' calls '{}' through read-only access",
                    call.caller.declaration_name, self.slot_name
                ),
            );
        }
        Some(error)
    }
}

/// A checked owned callable return or a call forwarding another stored return.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SlotReturn {
    pub owner: CanonicalSymbolId,
    pub span: Span,
    pub producer: Option<CanonicalSymbolId>,
    pub carrier: String,
    pub mutable: bool,
}

/// A checked invocation whose result origin may eventually require mutable access.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReturnInvocation {
    pub producer: CanonicalSymbolId,
    pub span: Span,
    pub read_only_binding: String,
}

/// Checked receiver inputs retained by one positioned namespace. Local-record replay uses semantic source anchors
/// instead, since individual bodies can survive an offset change.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct StoredCallableEvidence {
    pub(crate) calls: Vec<SlotCall>,
    pub(crate) supplies: Vec<SlotSupply>,
    pub(crate) returns: Vec<SlotReturn>,
    pub(crate) return_invocations: Vec<ReturnInvocation>,
}

impl StoredCallableEvidence {
    /// Move one owner's observations into the current namespace, preserving the order in each fact family.
    pub(super) fn append(&mut self, local: Self) {
        let Self {
            calls,
            supplies,
            returns,
            return_invocations,
        } = local;
        self.calls.extend(calls);
        self.supplies.extend(supplies);
        self.returns.extend(returns);
        self.return_invocations.extend(return_invocations);
    }

    /// Empty namespaces need no extra record content.
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
            && self.supplies.is_empty()
            && self.returns.is_empty()
            && self.return_invocations.is_empty()
    }
}

/// Receiver guarantees settled once for the authored modules in a compilation.
#[derive(Debug, Default, Clone)]
pub struct StoredCallableContracts {
    slots: BTreeMap<CanonicalSymbolId, SlotGuarantee>,
    returns: BTreeMap<CanonicalSymbolId, SlotReturn>,
}

impl StoredCallableContracts {
    /// Combine the checked call sites and report state-changing suppliers to read-only slots.
    ///
    /// Each module's evidence comes with whether it votes. The calls of voting modules settle each slot's guarantee;
    /// a consumer module (a program's entry module or a test module) votes only on the slots it declares itself, so
    /// no program or test changes what the library guarantees to the others. A consumer's read-only call of another
    /// module's slot settled mutable is refused, citing the call that fixes the guarantee, and every module's supplies
    /// are checked against the settled guarantee.
    pub fn settle<'a>(
        infos: impl IntoIterator<Item = (&'a StoredCallableEvidence, bool)>,
    ) -> (Self, Vec<(usize, CompileError)>) {
        let (infos, votes): (Vec<_>, Vec<_>) = infos.into_iter().unzip();
        let mut contracts = Self::default();
        for (info, votes) in infos.iter().zip(&votes) {
            for call in info.calls.iter().filter(|call| *votes || call.declared_beside_slot()) {
                contracts.slots.entry(call.slot.clone()).or_default().observe(call);
            }
        }
        contracts.settle_returns(infos.iter().flat_map(|info| &info.returns));
        let mut diagnostics = Vec::new();
        for (index, info) in infos.iter().enumerate() {
            if !votes[index] {
                for call in info
                    .calls
                    .iter()
                    .filter(|call| !call.mutable_reach && !call.declared_beside_slot())
                {
                    if let Some(error) = contracts.consumer_call_refusal(call) {
                        diagnostics.push((index, error));
                    }
                }
            }
            for use_site in &info.return_invocations {
                if let Some(returned) = contracts
                    .returns
                    .get(&use_site.producer)
                    .filter(|returned| returned.mutable)
                {
                    diagnostics.push((
                        index,
                        CompileError::type_error(
                            format!(
                                "'{}' holds a callable that may change its state when called",
                                use_site.read_only_binding
                            ),
                            use_site.span,
                        )
                        .with_hint(format!(
                            "Declare 'mut {}' to invoke this value",
                            use_site.read_only_binding
                        ))
                        .with_related_declaration_at(
                            returned.owner.clone(),
                            returned.span,
                            format!(
                                "'{}' may return a state-changing callable ({})",
                                returned.owner.declaration_name, returned.carrier
                            ),
                        ),
                    ));
                }
            }
            for supply in &info.supplies {
                if let Some(error) = supply.refusal(&contracts.slots) {
                    diagnostics.push((index, error));
                }
            }
        }
        (contracts, diagnostics)
    }

    /// Refuse a consumer's read-only call of a slot whose voting calls settled it mutable, as a separately compiled
    /// consumer of the published guarantee is refused.
    fn consumer_call_refusal(&self, call: &SlotCall) -> Option<CompileError> {
        let guarantee = self.slots.get(&call.slot)?;
        if guarantee.receiver() != CallableReceiver::Mutable {
            return None;
        }
        let error = CompileError::type_error(
            "This stored callable may change its state when called".into(),
            call.span,
        );
        let error = match &call.root {
            Some(name) => error.with_hint(format!("Use a mutable binding such as 'mut {name}'")),
            None => error.with_hint("Store the callable in a mutable binding before calling it"),
        };
        let Some(witness) = guarantee.witness() else {
            return Some(error);
        };
        Some(error.with_related_declaration_at(
            witness.caller.clone(),
            witness.span,
            format!(
                "The call in '{}' fixes the mutable guarantee",
                witness.caller.declaration_name
            ),
        ))
    }

    /// Propagate owned return guarantees along checked forwarding edges. Mutable suppliers take precedence.
    fn settle_returns<'a>(&mut self, values: impl Iterator<Item = &'a SlotReturn>) {
        let mut readers: BTreeMap<&CanonicalSymbolId, Vec<&SlotReturn>> = BTreeMap::new();
        let mut shared = Vec::new();
        let mut mutable = Vec::new();
        for value in values {
            if let Some(producer) = &value.producer {
                readers.entry(producer).or_default().push(value);
            } else if value.mutable {
                mutable.push((value, true));
            } else {
                shared.push((value, false));
            }
        }
        shared.append(&mut mutable);
        while let Some((value, mutable)) = shared.pop() {
            if self.returns.contains_key(&value.owner) {
                continue;
            }
            let mut settled = value.clone();
            settled.mutable = mutable;
            self.returns.insert(value.owner.clone(), settled);
            shared.extend(
                readers
                    .remove(&value.owner)
                    .into_iter()
                    .flatten()
                    .map(|edge| (edge, mutable)),
            );
        }
    }

    /// The checked receiver of an observed storage slot or a result with a mutating supplier.
    pub fn mode(&self, identity: &CanonicalSymbolId) -> Option<CallableReceiver> {
        self.slots.get(identity).map(SlotGuarantee::receiver).or_else(|| {
            self.returns.get(identity).map(|result| {
                if result.mutable {
                    CallableReceiver::Mutable
                } else {
                    CallableReceiver::Shared
                }
            })
        })
    }

    /// Whether the declaring compilation permits a callable in this slot to change its state.
    pub fn permits_mutation(&self, identity: &CanonicalSymbolId) -> bool {
        self.slots
            .get(identity)
            .is_some_and(|contract| contract.receiver() == CallableReceiver::Mutable)
    }

    /// Whether this declaration returns a callable that may change its state.
    pub fn returns_mutable_view(&self, identity: &CanonicalSymbolId) -> bool {
        self.returns.get(identity).is_some_and(|returned| returned.mutable)
    }

    /// Whether this result travels in an owned callable view.
    pub fn returns_owned_view(&self, identity: &CanonicalSymbolId) -> bool {
        self.returns.contains_key(identity)
    }

    /// Give an expression or result the settled ABI of its producer, preserving plain function pointers.
    pub fn select_result_type(&self, identity: &CanonicalSymbolId, ty: &mut incan_semantics_core::IncanType) {
        if self.returns_mutable_view(identity) {
            Self::select_storage_type(ty);
        } else if self.returns_owned_view(identity) && matches!(ty, incan_semantics_core::IncanType::Function { .. }) {
            let signature = std::mem::replace(ty, incan_semantics_core::IncanType::Unknown);
            *ty =
                incan_semantics_core::generic(incan_semantics_core::OWNED_CALLABLE_STORAGE.to_owned(), vec![signature]);
        }
    }

    /// Select the mutable representation for a checked slot and preserve any collections wrapping it.
    pub fn select_storage_type(ty: &mut incan_semantics_core::IncanType) {
        use incan_semantics_core::{IncanType, MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE};

        match ty {
            IncanType::Generic { base, .. } if base == OWNED_CALLABLE_STORAGE => {
                MUTABLE_CALLABLE_STORAGE.clone_into(base)
            }
            IncanType::Generic { base, .. } if base == MUTABLE_CALLABLE_STORAGE => {}
            IncanType::Generic { args, .. } => {
                for arg in args {
                    Self::select_storage_type(arg);
                }
            }
            IncanType::Function { .. } => {
                let signature = std::mem::replace(ty, IncanType::Unknown);
                *ty = incan_semantics_core::generic(MUTABLE_CALLABLE_STORAGE.to_owned(), vec![signature]);
            }
            _ => {}
        }
    }

    /// Retain the checked access in the declaration types lowered and published for this source module.
    pub fn retain_field_storage(&self, fields: &mut [incan_semantics_core::body_ir::NominalDeclaration]) {
        if self.slots.is_empty() {
            return;
        }
        for owner in fields {
            for (identity, field) in owner.field_identities.iter().zip(&mut owner.field_types) {
                if self.permits_mutation(identity) {
                    Self::select_storage_type(field);
                }
            }
        }
    }

    /// Publish the witness for each inferred storage slot. The type record carries the receiver mode.
    pub fn published_witnesses(&self, package: &str) -> Vec<crate::library_manifest::StoredCallableWitnessExport> {
        use crate::library_manifest::{CanonicalIdentityExport, StoredCallableWitnessExport};
        use incan_semantics_core::HirSourceSpan;

        let mut witnesses = self
            .slots
            .iter()
            .filter_map(|(slot, contract)| {
                let call = contract.witness()?;
                Some(StoredCallableWitnessExport {
                    mutable: contract.receiver() == CallableReceiver::Mutable,
                    slot: CanonicalIdentityExport::from_canonical(package, slot)?,
                    caller: CanonicalIdentityExport::from_canonical(package, &call.caller)?,
                    span: HirSourceSpan::new(call.span.start, call.span.end).with_expansion(call.span.expansion),
                })
            })
            .collect::<Vec<_>>();
        witnesses.extend(self.returns.values().filter_map(|returned| {
            let owner = CanonicalIdentityExport::from_canonical(package, &returned.owner)?;
            Some(StoredCallableWitnessExport {
                mutable: returned.mutable,
                slot: owner.clone(),
                caller: owner,
                span: HirSourceSpan::new(returned.span.start, returned.span.end)
                    .with_expansion(returned.span.expansion),
            })
        }));
        witnesses
    }

    /// Project a settled result to the same callable type that compiled consumers invoke.
    pub fn publish_return(&self, owner: &CanonicalSymbolId, ty: &mut crate::library_manifest::TypeRef) {
        if self.returns_mutable_view(owner) {
            Self::stamp_mutable_view(ty);
        } else if self.returns_owned_view(owner) && matches!(ty, crate::library_manifest::TypeRef::Function { .. }) {
            let signature = std::mem::replace(ty, crate::library_manifest::TypeRef::Unknown);
            *ty = crate::library_manifest::TypeRef::Applied {
                origin: None,
                name: incan_semantics_core::OWNED_CALLABLE_STORAGE.to_owned(),
                args: vec![signature],
            };
        }
    }

    /// Project a member's settled result through the same canonical identity used by call checking.
    pub fn publish_member_return(
        &self,
        owner: Option<&crate::library_manifest::CanonicalIdentityExport>,
        ty: &mut crate::library_manifest::TypeRef,
    ) {
        if let Some(owner) = owner.and_then(|id| id.hydrate()) {
            self.publish_return(&owner, ty);
        }
    }

    /// Settle the API projection at the checked declaration's module and anchor.
    pub fn publish_api_return(&self, module: &[String], function: &mut crate::api_metadata::ApiFunction) {
        let origin = |id: &CanonicalSymbolId| match &id.origin {
            incan_semantics_core::SymbolOrigin::Module(path)
            | incan_semantics_core::SymbolOrigin::Package { module_path: path, .. } => path == module,
            _ => false,
        };
        if let Some(owner) = self.returns.keys().find(|id| {
            origin(id)
                && id.declaration_name == function.name
                && id.declaration_span.start >= function.anchor.span.start
                && id.declaration_span.end <= function.anchor.span.end
        }) {
            self.publish_return(owner, &mut function.return_type);
        }
    }

    /// Retain the checked receiver in fields exported to source consumers and API readers.
    pub fn publish_fields(&self, fields: &mut [crate::library_manifest::FieldExport]) {
        if self.slots.is_empty() {
            return;
        }
        for field in fields {
            let Some(identity) = field.canonical.as_ref().and_then(|id| id.hydrate()) else {
                continue;
            };
            let Some(contract) = self.slots.get(&identity) else {
                continue;
            };
            if contract.receiver() != CallableReceiver::Mutable {
                continue;
            }
            Self::stamp_mutable_view(&mut field.ty);
        }
    }
    /// Apply the checked mode to the stored signature while retaining its argument and result contracts.
    fn stamp_mutable_view(ty: &mut crate::library_manifest::TypeRef) {
        use crate::library_manifest::TypeRef;
        use incan_semantics_core::{MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE};

        match ty {
            TypeRef::Applied { name, .. } if name == OWNED_CALLABLE_STORAGE => {
                MUTABLE_CALLABLE_STORAGE.clone_into(name)
            }
            TypeRef::Applied { name, .. } if name == MUTABLE_CALLABLE_STORAGE => {}
            TypeRef::Applied { args, .. } => {
                for argument in args {
                    Self::stamp_mutable_view(argument);
                }
            }
            TypeRef::Function { .. } => {
                let signature = std::mem::replace(ty, TypeRef::Unknown);
                *ty = TypeRef::Applied {
                    origin: None,
                    name: MUTABLE_CALLABLE_STORAGE.to_owned(),
                    args: vec![signature],
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "stored_callable_contracts_tests.rs"]
mod tests;
