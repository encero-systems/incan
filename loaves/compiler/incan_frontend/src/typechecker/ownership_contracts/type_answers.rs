//! What a body's ownership graph and its Rust closures ask about its value types.
//!
//! A body can use a type it never names, and another module declares whether that type is copied, can be cloned, holds
//! a borrow or crosses threads. The answers a body was checked with therefore travel with its record, and a restored
//! body asks again.

use std::collections::{BTreeMap, HashMap};

use incan_semantics_core::CanonicalSymbolId;

use crate::ast::Span;
use crate::symbols::ResolvedType;
use crate::typechecker::TypeChecker;
use crate::typechecker::type_info::ProtocolArtifacts;

/// A question about one type whose answer depends on the type's declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::typechecker) enum TypeQuestion {
    /// Reading a stored value copies it and leaves the source usable.
    Copies,
    /// A value can be cloned into storage of its own.
    Clones,
    /// A stored value keeps a borrow alive, directly or in a field.
    HoldsBorrow,
    /// The value is one user-defined nominal whose stored fields keep a borrow alive.
    NominalView,
    /// A value can keep a native loan alive, counting types that are still open.
    HoldsNativeLoan,
    /// A native signature's value keeps a native loan alive.
    HoldsSignatureLoan,
    /// A stored source value keeps a native loan alive.
    HoldsStorageLoan,
    /// A value is proven to be Rust's `Send`.
    Sends,
    /// A value is proven to be Rust's `Sync`.
    Shares,
}

impl TypeQuestion {
    /// Every question.
    const ALL: [Self; 9] = [
        Self::Copies,
        Self::Clones,
        Self::HoldsBorrow,
        Self::NominalView,
        Self::HoldsNativeLoan,
        Self::HoldsSignatureLoan,
        Self::HoldsStorageLoan,
        Self::Sends,
        Self::Shares,
    ];

    /// The question's spelling in a record.
    pub(in crate::typechecker) fn as_str(self) -> &'static str {
        match self {
            Self::Copies => "copies",
            Self::Clones => "clones",
            Self::HoldsBorrow => "holds-borrow",
            Self::NominalView => "nominal-view",
            Self::HoldsNativeLoan => "holds-native-loan",
            Self::HoldsSignatureLoan => "holds-signature-loan",
            Self::HoldsStorageLoan => "holds-storage-loan",
            Self::Sends => "sends",
            Self::Shares => "shares",
        }
    }

    /// The question a record spells `text`.
    pub(in crate::typechecker) fn from_record(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|question| question.as_str() == text)
    }
}

/// The answers one body was checked with.
pub(in crate::typechecker) type TypeAnswers = BTreeMap<TypeQuestion, HashMap<ResolvedType, bool>>;

impl TypeChecker {
    /// Answer `question` about `ty`. While an ownership graph is built each question is asked once, and its answer is
    /// kept for the body's record.
    pub(in crate::typechecker) fn answer_type(
        &self,
        question: TypeQuestion,
        ty: &ResolvedType,
        ask: impl FnOnce() -> bool,
    ) -> bool {
        let known = self
            .graph_type_answers
            .borrow()
            .as_ref()
            .map(|answers| answers.get(&question).and_then(|types| types.get(ty)).copied());
        match known {
            None => return ask(),
            Some(Some(answer)) => return answer,
            Some(None) => {}
        }
        let answer = ask();
        if let Some(answers) = &mut *self.graph_type_answers.borrow_mut() {
            answers.entry(question).or_default().insert(ty.clone(), answer);
        }
        answer
    }

    /// Start keeping the answers of the graph that is built next.
    pub(super) fn collect_type_answers(&self) {
        self.graph_type_answers.replace(Some(TypeAnswers::new()));
    }

    /// Stop keeping answers, and give `owner` those its Copy decisions do not already hold.
    pub(super) fn retain_type_answers(&mut self, owner: &CanonicalSymbolId) {
        let mut answers = self.graph_type_answers.take().unwrap_or_default();
        let protocols = &mut self.type_info.protocols;
        if let Some(decisions) = protocols.explicit_input_copy.get(owner)
            && let Some(copies) = answers.get_mut(&TypeQuestion::Copies)
        {
            copies.retain(|ty, _| !decisions.contains_key(ty));
        }
        answers.retain(|_, types| !types.is_empty());
        if !answers.is_empty() {
            protocols.explicit_input_type_answers.insert(owner.clone(), answers);
        }
    }

    /// Whether every type a restored body asked about still has the recorded answers. The body's
    /// own type environment must be active, as it was when the graphs were built.
    pub(in crate::typechecker) fn recorded_type_answers_hold(&self, protocols: &ProtocolArtifacts) -> bool {
        let mut decisions = protocols.explicit_input_copy.values().flatten();
        let mut answers = protocols.explicit_input_type_answers.values().flatten();
        decisions.all(|(ty, copies)| self.input_copy_value(ty) == *copies)
            && answers.all(|(question, types)| types.iter().all(|(ty, answer)| self.ask_type(*question, ty) == *answer))
    }

    /// Ask a recorded question again.
    fn ask_type(&self, question: TypeQuestion, ty: &ResolvedType) -> bool {
        match question {
            TypeQuestion::Copies => self.input_copy_value(ty),
            TypeQuestion::Clones => self.is_clone_type(ty),
            TypeQuestion::HoldsBorrow => self.type_holds_borrow(ty),
            TypeQuestion::NominalView => self.direct_nominal_view_type(ty),
            TypeQuestion::HoldsNativeLoan => self.type_holds_native_loan(ty),
            TypeQuestion::HoldsSignatureLoan => self.type_holds_native_signature_loan(ty),
            TypeQuestion::HoldsStorageLoan => self.type_holds_source_storage_loan(ty),
            TypeQuestion::Sends => self.native_thread_safety(ty, "Send") == Some(true),
            TypeQuestion::Shares => self.native_thread_safety(ty, "Sync") == Some(true),
        }
    }

    /// Keep the proofs that the captures of each closure in `body` may cross threads, for a closure whose Rust callee
    /// requires it. The call was checked before the graph is built, so the answers are those of the call.
    pub(super) fn keep_closure_thread_answers(&self, body: Span) {
        for (origin, storage) in &self.type_info.rust.closure_storage {
            if origin.start < body.start || origin.end > body.end {
                continue;
            }
            for capture in self.closure_captures(*origin).unwrap_or_default() {
                for (required, question) in [
                    (storage.send, TypeQuestion::Sends),
                    (storage.sync, TypeQuestion::Shares),
                ] {
                    if required {
                        self.answer_type(question, &capture.ty, || self.ask_type(question, &capture.ty));
                    }
                }
            }
        }
    }
}
