//! Candidate-dependent parts of the shared-read rules. A fixed hypothesis evaluates the same rules as booleans.
//! Fresh input settlement retains only the decisions that can change when a candidate loses shared access.

use std::borrow::Cow;
use std::collections::HashSet;

use incan_semantics_core::{IncanInputAccess, substitute_type_parameters};

use super::{Candidate, IncanType, Signature, SignatureParameter, Signatures, bir, call_argument_slot};

/// The declared input one call argument reaches. A generic callable declares it in its own type parameters, so a type
/// read from it is only comparable with the caller's after the call's checked type arguments close it.
#[derive(Clone, Copy)]
pub(super) struct CallInput<'a> {
    pub(super) parameter: &'a SignatureParameter,
    signature: &'a Signature,
    callee: &'a bir::Callee,
}

impl<'a> CallInput<'a> {
    /// The value type this input lends at the call, when the input takes shared access. `receiver` supplies the checked
    /// type of the call's first argument.
    pub(super) fn shared_owner(
        self,
        candidates: &HashSet<Candidate>,
        receiver: impl FnOnce() -> Option<IncanType>,
    ) -> Option<Cow<'a, IncanType>> {
        self.parameter
            .takes_loan(candidates)
            .then(|| self.lent_type(receiver))
            .flatten()
    }

    /// The declared value type closed by this call: a callable's own type parameters by the call's type arguments, and
    /// its declaring owner's by the receiver. An inferred loan of a type parameter exists only where an instance lends
    /// its argument ([`IncanType::lends_as_type_argument`]); a type the caller's own frame leaves open is decided by
    /// each of its instances.
    fn lent_type(self, receiver: impl FnOnce() -> Option<IncanType>) -> Option<Cow<'a, IncanType>> {
        let (declared, written) = match &self.parameter.ty {
            IncanType::Ref(owner) => (owner.as_ref(), true),
            owner => (owner, false),
        };
        if !names_type_parameter(declared) {
            return Some(Cow::Borrowed(declared));
        }
        let own = &self.signature.type_parameters;
        let (arguments, owner) = match self.callee {
            bir::Callee::Function(bir::CallableTarget::Named(target)) => (&target.type_args, &target.receiver_type),
            bir::Callee::Method(target) => (&target.type_args, &None),
            _ => return None,
        };
        let closed = match owner {
            // An associated function's binders are its owner's followed by its own.
            Some(IncanType::Generic { args, .. }) if own.len() == args.len() + arguments.len() => {
                let arguments = args.iter().chain(arguments).cloned().collect::<Vec<_>>();
                substitute_type_parameters(declared, own, &arguments).ok()
            }
            _ => substitute_type_parameters(declared, own, arguments).ok().or_else(|| {
                let (mut names, mut values) = self.receiver_arguments(&receiver()?)?;
                names.extend_from_slice(own);
                values.extend_from_slice(arguments);
                substitute_type_parameters(declared, &names, &values).ok()
            }),
        }?;
        (written || names_type_parameter(&closed) || closed.lends_as_type_argument()).then_some(Cow::Owned(closed))
    }

    /// Pair the type parameters of the method's declaring owner with the arguments of the receiver the call passes.
    fn receiver_arguments(self, receiver: &IncanType) -> Option<(Vec<String>, Vec<IncanType>)> {
        let IncanType::Generic { base, args } = unreferenced(receiver) else {
            return None;
        };
        let IncanType::Generic {
            base: declared,
            args: parameters,
        } = unreferenced(&self.signature.parameters.first()?.ty)
        else {
            return None;
        };
        if base != declared || args.len() != parameters.len() {
            return None;
        }
        let names = parameters
            .iter()
            .map(|parameter| match parameter {
                IncanType::TypeVar(name) => Some(name.clone()),
                _ => None,
            })
            .collect::<Option<_>>()?;
        Some((names, args.clone()))
    }
}

/// The value type behind any references.
fn unreferenced(mut ty: &IncanType) -> &IncanType {
    while let IncanType::Ref(inner) | IncanType::RefMut(inner) = ty {
        ty = inner;
    }
    ty
}

/// Whether a type names a type parameter that a call or an instance still closes.
pub(super) fn names_type_parameter(ty: &IncanType) -> bool {
    match ty {
        IncanType::TypeVar(_) => true,
        IncanType::Generic { args, .. } | IncanType::Tuple(args) => args.iter().any(names_type_parameter),
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => names_type_parameter(inner),
        IncanType::NativeArray { element, .. } => names_type_parameter(element),
        IncanType::Function { params, return_type } => {
            params.iter().any(|parameter| names_type_parameter(&parameter.ty)) || names_type_parameter(return_type)
        }
        _ => false,
    }
}

/// A checked access mode that may revert to its declared mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Fixed(IncanInputAccess),
    Inferred(Candidate, IncanInputAccess),
}

impl Access {
    /// Resolve the recorded access under the current set of sharing candidates.
    fn get(self, candidates: &HashSet<Candidate>) -> IncanInputAccess {
        match self {
            Self::Fixed(access) => access,
            Self::Inferred(candidate, access) => {
                if candidates.contains(&candidate) {
                    IncanInputAccess::InferredShared
                } else {
                    access
                }
            }
        }
    }

    /// Retain the candidate switch only if its two access modes differ for this test.
    pub(super) fn test(self, accepts: impl Fn(IncanInputAccess) -> bool) -> Proof {
        match self {
            Self::Fixed(access) => accepts(access).into(),
            Self::Inferred(candidate, access) => {
                let present = accepts(IncanInputAccess::InferredShared);
                if present == accepts(access) {
                    present.into()
                } else {
                    Proof::Present(candidate, present)
                }
            }
        }
    }

    /// Duplicate signatures must agree on every effective access, including slots other than the selected one.
    fn agrees(self, other: Self) -> Proof {
        match (self, other) {
            (Self::Fixed(access), other) | (other, Self::Fixed(access)) => other.test(|mode| access == mode),
            _ if self == other => true.into(),
            _ => Proof::Equal(self, other),
        }
    }
}

/// A read condition with the statement geometry factored out. Only candidate membership can change its answer.
pub(super) enum Proof {
    Fixed(bool),
    Present(Candidate, bool),
    Equal(Access, Access),
    All(Vec<Proof>),
    If(Box<[Proof; 3]>),
}

impl From<bool> for Proof {
    /// A local read rule has no dependency on inferred callable access.
    fn from(value: bool) -> Self {
        Self::Fixed(value)
    }
}

impl Proof {
    /// Combine required reads, retaining only terms that can change. Fixed checks allocate no proof nodes.
    pub(super) fn all(reads: impl IntoIterator<Item = Self>) -> Self {
        let mut conditions = Conjunction::default();
        for proof in reads {
            if !conditions.add(proof) {
                break;
            }
        }
        conditions.finish()
    }

    /// Check the next requirement only when the first can hold.
    pub(super) fn and(self, next: impl FnOnce() -> Self) -> Self {
        match self {
            Self::Fixed(false) => self,
            Self::Fixed(true) => next(),
            _ => Self::all([self, next()]),
        }
    }

    /// Keep both paths of a candidate-dependent decision, such as admission of an immediate callback.
    pub(super) fn choose(self, yes: impl FnOnce() -> Self, no: impl FnOnce() -> Self) -> Self {
        match self {
            Self::Fixed(true) => yes(),
            Self::Fixed(false) => no(),
            test => match (yes(), no()) {
                (Self::Fixed(true), Self::Fixed(false)) => test,
                (Self::Fixed(yes), Self::Fixed(no)) if yes == no => yes.into(),
                (yes, no) => Self::If(Box::new([test, yes, no])),
            },
        }
    }

    /// Evaluate only the retained access decisions under the current hypothesis.
    pub(super) fn holds(&self, candidates: &HashSet<Candidate>) -> bool {
        match self {
            Self::Fixed(value) => *value,
            Self::Present(candidate, wanted) => candidates.contains(candidate) == *wanted,
            Self::Equal(left, right) => left.get(candidates) == right.get(candidates),
            Self::All(reads) => reads.iter().all(|proof| proof.holds(candidates)),
            Self::If(test) => test[if test[0].holds(candidates) { 1 } else { 2 }].holds(candidates),
        }
    }

    /// Report each switch used by this proof, including those in a presently inactive alternative.
    pub(super) fn visit_candidates(&self, visit: &mut impl FnMut(Candidate)) {
        match self {
            Self::Fixed(_) => {}
            Self::Present(candidate, _) => visit(*candidate),
            Self::Equal(left, right) => {
                for access in [left, right] {
                    if let Access::Inferred(candidate, _) = access {
                        visit(*candidate);
                    }
                }
            }
            Self::All(reads) => reads.iter().for_each(|proof| proof.visit_candidates(visit)),
            Self::If(reads) => reads.iter().for_each(|proof| proof.visit_candidates(visit)),
        }
    }
}

/// Build a conjunction from a lexical visitor without storing unconditional reads.
#[derive(Default)]
pub(super) struct Conjunction {
    conditions: Vec<Proof>,
    refused: bool,
}

impl Conjunction {
    /// Whether a preceding local check has already refused this conjunction.
    pub(super) fn refused(&self) -> bool {
        self.refused
    }

    /// Retain the condition and indicate whether the conjunction can still hold.
    pub(super) fn add(&mut self, proof: Proof) -> bool {
        match proof {
            Proof::Fixed(true) => {}
            Proof::Fixed(false) => self.refused = true,
            proof => self.conditions.push(proof),
        }
        !self.refused
    }

    /// Avoid allocating an intermediate proof node for a single changing condition.
    pub(super) fn finish(mut self) -> Proof {
        if self.refused {
            false.into()
        } else if self.conditions.len() <= 1 {
            self.conditions.pop().unwrap_or(Proof::Fixed(true))
        } else {
            Proof::All(self.conditions)
        }
    }
}

/// The candidate hypothesis for one read proof. Only fresh settlement records access switches.
#[derive(Clone, Copy)]
pub(super) struct Checks<'a> {
    candidates: &'a HashSet<Candidate>,
    kept: Option<&'a HashSet<Candidate>>,
}

impl<'a> Checks<'a> {
    /// Evaluate immediately against a fixed hypothesis, including the compatibility read-only solver.
    pub(super) fn current(candidates: &'a HashSet<Candidate>) -> Self {
        Self { candidates, kept: None }
    }

    /// Record every access switch that this settlement can refuse.
    pub(super) fn recording(candidates: &'a HashSet<Candidate>, kept: &'a HashSet<Candidate>) -> Self {
        Self {
            candidates,
            kept: Some(kept),
        }
    }

    /// Fixed slots and retained publication slots use their effective access throughout this settlement.
    fn access(self, parameter: &SignatureParameter) -> Access {
        if let Some((candidate, kept)) = parameter.candidate.zip(self.kept)
            && !kept.contains(&candidate)
            && self.candidates.contains(&candidate)
            && parameter.access != IncanInputAccess::InferredShared
        {
            Access::Inferred(candidate, parameter.access)
        } else {
            Access::Fixed(parameter.access(self.candidates))
        }
    }

    /// Resolve the canonical checked slot and the condition under which it is unambiguous. Exact records take
    /// precedence over generic templates even if the exact records disagree.
    pub(super) fn slot<'call>(
        self,
        signatures: &'call Signatures,
        callee: &'call bir::Callee,
        index: usize,
    ) -> Option<(CallInput<'call>, Proof)> {
        let (identity, arguments, slot) = call_argument_slot(callee, index)?;
        let matching = signatures.by_identity.get(identity)?;
        let exact = matching
            .iter()
            .position(|signature| signature.arguments.as_slice() == arguments);
        let generic = |signature: &Signature| !signature.type_parameters.is_empty();
        let first = exact.or_else(|| matching.iter().position(generic))?;
        let signature = &matching[first];
        let parameter = signature.parameters.get(slot)?;
        let duplicates = matching[first + 1..].iter().filter(|other| match exact {
            Some(_) => other.arguments.as_slice() == arguments,
            None => generic(other),
        });
        let agreement = Proof::all(duplicates.map(|other| {
            if other.parameters.len() != signature.parameters.len() {
                return false.into();
            }
            Proof::all(other.parameters.iter().zip(&signature.parameters).map(|(left, right)| {
                if left.ty != right.ty
                    || left.callback_does_not_escape != right.callback_does_not_escape
                    || left.result_holds_loan != right.result_holds_loan
                {
                    return false.into();
                }
                self.access(left).agrees(self.access(right))
            }))
        }));
        let input = CallInput {
            parameter,
            signature,
            callee,
        };
        Some((input, agreement))
    }

    /// Require the selected input to receive the exact owner by shared access, in place or through a loan of it.
    /// `argument_type` reads the checked type of one of the call's arguments.
    pub(super) fn forwards(
        self,
        signatures: &Signatures,
        callee: &bir::Callee,
        index: usize,
        argument_type: impl Fn(usize) -> Option<IncanType>,
    ) -> Proof {
        let Some((input, agreement)) = self.slot(signatures, callee, index) else {
            return false.into();
        };
        agreement.and(|| {
            let shared = match &input.parameter.ty {
                IncanType::Ref(_) => true.into(),
                _ => self.access(input.parameter).test(|access| access.is_shared()),
            };
            shared.and(|| {
                input
                    .lent_type(|| argument_type(0))
                    .zip(argument_type(index))
                    .is_some_and(|(expected, argument)| {
                        // A local that this pass already lent reads its owner through a reference.
                        let owner = if let IncanType::Ref(owner) = &argument {
                            owner.as_ref()
                        } else {
                            &argument
                        };
                        argument == *expected || owner == expected.as_ref()
                    })
                    .into()
            })
        })
    }

    /// Require the selected callback slot to be concrete and nonescaping.
    pub(super) fn immediate(self, signatures: &Signatures, callee: &bir::Callee, index: usize) -> Proof {
        match self.slot(signatures, callee, index) {
            Some((input, agreement)) if input.parameter.callback_does_not_escape => agreement,
            _ => false.into(),
        }
    }

    /// Reject a simultaneous exclusive input under exactly the same signature selection as the capture's call.
    pub(super) fn nonexclusive(self, signatures: &Signatures, callee: &bir::Callee, index: usize) -> Proof {
        let Some((CallInput { parameter, .. }, agreement)) = self.slot(signatures, callee, index) else {
            return true.into();
        };
        agreement.choose(
            || {
                if matches!(parameter.ty, IncanType::RefMut(_)) {
                    false.into()
                } else {
                    self.access(parameter)
                        .test(|access| access != IncanInputAccess::Exclusive)
                }
            },
            || true.into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Checks, HashSet, IncanInputAccess, IncanType, bir};
    use crate::body_ir::representation_tests::checked_seed;
    use crate::body_ir::shared_reads::{body_signature, call_parameter};

    /// A duplicate declaration can lose agreement through a different slot from the one forwarding the value.
    #[test]
    fn forwarding_proof_rechecks_duplicate_signature_agreement() -> Result<(), Box<dyn std::error::Error>> {
        let (_, _, module) = checked_seed(
            "def read(value: str, label: str) -> int:\n    return len(value) + len(label)\n\ndef forward(value: str) -> int:\n    return read(value, \"x\")\n",
        )?;
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == "read")
            .ok_or("missing reader")?;
        let caller = module
            .bodies
            .iter()
            .find(|body| body.name == "forward")
            .ok_or("missing caller")?;
        let callee = caller
            .block
            .stmts
            .iter()
            .find_map(|statement| match &statement.kind {
                bir::StatementKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .ok_or("missing forwarding call")?;
        let original = body_signature(body, Some((0, 0))).ok_or("missing reader signature")?;
        let mut duplicate = body_signature(body, None).ok_or("missing duplicate signature")?;
        for parameter in &mut duplicate.parameters {
            parameter.access = IncanInputAccess::InferredShared;
        }
        let signatures = [original, duplicate].into_iter().collect();
        let value = (0, 0, 0);
        let label = (0, 0, 1);
        let mut candidates = HashSet::from([value, label]);
        let kept = HashSet::from([value]);
        let condition = Checks::recording(&candidates, &kept).forwards(&signatures, callee, 0, |_| {
            Some(IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str))
        });
        assert!(condition.holds(&candidates));
        let mut dependencies = HashSet::new();
        condition.visit_candidates(&mut |candidate| {
            dependencies.insert(candidate);
        });
        assert_eq!(dependencies, HashSet::from([label]));

        candidates.remove(&label);
        assert!(call_parameter(callee, 0, &signatures, &candidates).is_none());
        assert!(!condition.holds(&candidates));
        Ok(())
    }
}
