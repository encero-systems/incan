//! Completed mutation records retain exact known bodies, empty owner sets, reassigned source identities, forwarded
//! parameters and undecided arguments.

use super::{
    ArgumentPlace, BTreeMap, BTreeSet, CanonicalSymbolId, HashMap, HashSet, MutParamBody, MutParamForward,
    MutationLocal, MutationSource, PendingMutArgument, RecordedMutation, SemanticSourceTargetKind, Span,
};
use incan_semantics_core::{SymbolNamespace, SymbolOrigin};

/// Construct distinct source owners without relying on checker-local symbol numbering.
fn owner(name: &str) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["mutation_records".into()]),
        declaration_name: name.into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: Span::new(1, 2),
    }
}

/// An undecided argument for `callee` that no fact outside its own call describes yet.
fn pending(order: usize, callee: Option<CanonicalSymbolId>, place: ArgumentPlace) -> PendingMutArgument {
    PendingMutArgument {
        order,
        callee,
        callee_name: "operation".into(),
        param: "value".into(),
        position: 1,
        place,
        uncopyable_type: None,
        shared_native_field: false,
        span: Span::new(10, 20),
        through_local: None,
    }
}

/// Empty changed-owner maps, same-offset generated bindings, forwards and undecided arguments must survive the
/// canonical projection exactly. An argument's order counts from the body, not from the module it was checked in.
#[test]
fn completed_facts_roundtrip_without_erasing_empty_owners() -> Result<(), Box<dyn std::error::Error>> {
    let empty = owner("a_empty");
    let changing = owner("z_changing");
    let authored = Span::new(30, 40);
    let generated = authored.with_expansion(Some([1; 32]));
    let forward = MutParamForward {
        owner: changing.clone(),
        param: "a".into(),
        callee: empty.clone(),
        callee_param: "value".into(),
        through_local: Some(authored),
    };
    let immutable = || ArgumentPlace::Immutable {
        binding: Some("items".into()),
    };
    let local = MutationLocal {
        source: MutationSource {
            bodies_checked: HashSet::from([changing.clone(), empty.clone()]),
            changed: HashMap::from([
                (changing.clone(), HashSet::from(["z".into(), "a".into()])),
                (empty.clone(), HashSet::new()),
            ]),
            forwards: vec![forward.clone()],
            reassigned_locals: HashSet::from([generated, authored]),
        },
        pending: vec![
            pending(9, None, ArgumentPlace::Temporary),
            pending(7, Some(empty.clone()), immutable()),
        ],
        ..MutationLocal::default()
    };
    let expected = RecordedMutation {
        bodies: BTreeSet::from([empty.clone(), changing.clone()]),
        changed: BTreeMap::from([
            (empty.clone(), BTreeSet::new()),
            (changing.clone(), BTreeSet::from(["a".into(), "z".into()])),
        ]),
        reassigned: BTreeSet::from([authored, generated]),
        forwards: vec![forward],
        arguments: vec![
            pending(0, Some(empty.clone()), immutable()),
            pending(1, None, ArgumentPlace::Temporary),
        ],
    };
    let record = local
        .record_projection()
        .ok_or("completed mutation projection refused")?;
    assert_eq!(record, expected);
    assert_eq!(record.changed.keys().collect::<Vec<_>>(), vec![&empty, &changing]);
    let restored = MutationLocal::from_record_projection(record);
    assert_eq!(restored.source.bodies_checked, local.source.bodies_checked);
    assert_eq!(restored.source.changed, local.source.changed);
    assert_eq!(restored.source.reassigned_locals, local.source.reassigned_locals);
    assert_eq!(restored.record_projection(), Some(expected));
    assert!(local.plain_bodies().is_none());
    assert!(restored.plain_bodies().is_none());
    let empty_record = RecordedMutation::default();
    let empty_local = MutationLocal::from_record_projection(empty_record.clone());
    assert_eq!(empty_local.record_projection(), Some(empty_record));
    assert!(empty_local.plain_bodies().is_some());
    Ok(())
}

/// Every fact of a body still being checked independently refuses projection, even when the recorded facts are empty.
#[test]
fn unfinished_facts_are_never_discarded() {
    let identity = owner("pending");
    let span = Span::new(10, 20);
    let cases = [
        (
            "function_values",
            MutationLocal {
                function_values: HashMap::from([(span, identity.clone())]),
                ..MutationLocal::default()
            },
        ),
        (
            "loop_variables",
            MutationLocal {
                loop_variables: vec![(span, false)],
                ..MutationLocal::default()
            },
        ),
        (
            "current",
            MutationLocal {
                current: Some(MutParamBody {
                    identity,
                    params: HashMap::new(),
                    closure_depth: 0,
                    views: Vec::new(),
                }),
                ..MutationLocal::default()
            },
        ),
    ];
    for (capability, local) in cases {
        assert!(local.record_projection().is_none(), "dropped {capability}");
    }
}
