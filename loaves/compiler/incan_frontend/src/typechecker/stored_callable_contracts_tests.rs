//! Which modules settle a stored callable's guarantee, and how a consumer's calls are held to it.

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

use super::{CallableReceiver, SlotCall, SlotSupply, StoredCallableContracts, StoredCallableEvidence};
use crate::ast::Span;

/// The identity of the function `name` declared in `module`.
fn declared(module: &str, name: &str) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(
        vec![module.to_owned()],
        name,
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(0, 10),
    )
}

/// A call of `button.on_click` from `caller` at `at`, through `root`, reaching it mutably when `mutable_reach` is set.
fn call(caller: CanonicalSymbolId, mutable_reach: bool, root: &str, at: usize) -> SlotCall {
    SlotCall {
        slot: declared("button", "on_click"),
        caller,
        span: Span::new(at, at + 5),
        mutable_reach,
        root: Some(root.to_owned()),
    }
}

/// `button`'s own `click` calls the slot through `mut self`.
fn library() -> StoredCallableEvidence {
    StoredCallableEvidence {
        calls: vec![call(declared("button", "click"), true, "self", 10)],
        ..Default::default()
    }
}

/// A module that stores a state-changing carrier in the slot.
fn mutating() -> StoredCallableEvidence {
    StoredCallableEvidence {
        supplies: vec![SlotSupply {
            slot: declared("button", "on_click"),
            label: "field 'on_click'".into(),
            owner: "Button".into(),
            slot_name: "Button.on_click".into(),
            signature: "() -> int".into(),
            carrier: "Counter".into(),
            span: Span::new(40, 50),
        }],
        ..Default::default()
    }
}

/// A module that calls the slot through a read-only binding.
fn read_only() -> StoredCallableEvidence {
    StoredCallableEvidence {
        calls: vec![call(declared("main", "preview"), false, "button", 70)],
        ..Default::default()
    }
}

/// A read-only call in a program's entry module has no vote: the slot stays mutable for the mutating script, and the
/// call itself is refused with the binding to make `mut` and the call that fixes the guarantee.
#[test]
fn an_entry_modules_read_only_call_is_held_to_the_librarys_guarantee() {
    let (library, mutating, read_only) = (library(), mutating(), read_only());
    let (contracts, diagnostics) =
        StoredCallableContracts::settle([(&library, true), (&mutating, false), (&read_only, false)]);
    assert_eq!(
        contracts.mode(&declared("button", "on_click")),
        Some(CallableReceiver::Mutable)
    );
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let (index, error) = &diagnostics[0];
    assert_eq!(*index, 2);
    let rendered = format!("{error:?}");
    assert!(rendered.contains("mut button"), "{rendered}");
    assert!(rendered.contains("'click'"), "{rendered}");

    // Without the read-only script the mutating script settles exactly as before.
    let (alone, diagnostics) = StoredCallableContracts::settle([(&library, true), (&mutating, false)]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(
        alone.mode(&declared("button", "on_click")),
        contracts.mode(&declared("button", "on_click"))
    );
}

/// The same read-only call in a library module votes, so the state-changing supply is refused instead.
#[test]
fn a_library_modules_read_only_call_votes() {
    let (library, mutating, read_only) = (library(), mutating(), read_only());
    let (contracts, diagnostics) =
        StoredCallableContracts::settle([(&library, true), (&mutating, false), (&read_only, true)]);
    assert_eq!(
        contracts.mode(&declared("button", "on_click")),
        Some(CallableReceiver::Shared)
    );
    assert_eq!(diagnostics.iter().map(|(index, _)| *index).collect::<Vec<_>>(), [1]);
}

/// A program that declares the slot in its own entry module still settles that slot from its own calls.
#[test]
fn an_entry_module_votes_on_the_slots_it_declares() {
    let own = StoredCallableEvidence {
        calls: vec![call(declared("button", "click"), true, "self", 10)],
        supplies: mutating().supplies,
        ..Default::default()
    };
    let (contracts, diagnostics) = StoredCallableContracts::settle([(&own, false)]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(
        contracts.mode(&declared("button", "on_click")),
        Some(CallableReceiver::Mutable)
    );
}
