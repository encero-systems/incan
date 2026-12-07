//! Source flow over local modes, owned initializers, observers, branches, loops and loans.

use super::{InputFlow, ResolvedType, TypeChecker, checked, flow, source, source_graph};

/// Authored equality retains its declared exclusive slot instead of receiving standard Eq's shared read.
#[test]
fn selected_equality_retains_authored_operand_access() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        r#"class Label:
    pub name: str

    def __eq__(self, mut other: BorrowedMut[str]) -> Owned[bool]:
        other = "changed"
        return true

def same(label: Borrowed[Label], mut text: BorrowedMut[str], proof: Owned[int] = 0) -> bool:
    return label == text
"#,
    )?;
    for (span, operator) in &checker.type_info.calls.resolved_operator_calls {
        assert!(
            checker.type_info.selected_equality_input_call(*span).is_some(),
            "operator {operator:?} at {span:?}: type {:?}, identity {:?}, input {:?}, errors {:?}",
            checker.type_info.expr_type(*span),
            checker.type_info.resolved_identity(*span),
            checker.type_info.protocols.explicit_input_calls.get(span),
            checker.errors,
        );
    }
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    let graph = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find_map(|(owner, proof)| match proof {
            InputFlow::Checked { graph, .. } if owner.declaration_name == "same" => Some(graph),
            _ => None,
        })
        .ok_or("missing checked equality body")?;
    let invocation = graph
        .invocations
        .values()
        .next()
        .ok_or("missing selected equality invocation")?;
    let [argument] = invocation.arguments.as_slice() else {
        return Err("equality must have one written operand".into());
    };
    assert_eq!(argument.slot, 0);
    assert_eq!(argument.access, incan_semantics_core::IncanInputAccess::Exclusive);
    Ok(())
}

/// Immutable module constants are values outside a callable's storage graph. Mutable module static storage and
/// every other unsupported root keep the existing exact refusal instead of acquiring synthetic local permissions.
#[test]
fn module_constants_are_values_but_static_storage_remains_refused() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "const LIMIT: int = 1\ndef cap(limit: int) -> int:\n    return limit\ndef inspect(value: Borrowed[int], proof: Owned[int] = 0) -> int:\n    return value + cap(LIMIT)\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }) })
    );
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }) })
    );

    let refused = checked(
        "static LIMIT: int = 1\ndef cap(limit: int) -> int:\n    return limit\ndef inspect(value: Borrowed[int], proof: Owned[int] = 0) -> int:\n    return value + cap(LIMIT)\n",
    )?;
    let flow = refused
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "inspect")
        .map(|(_, flow)| flow)
        .ok_or("missing static source flow")?;
    let InputFlow::Unavailable(unavailable) = flow else {
        return Err(format!("unsupported static storage admitted: {flow:?}").into());
    };
    assert_eq!(unavailable.reason, "place is not a prepared parameter or checked local");
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    Ok(())
}

/// One explicit-input route may call a checked private helper, read supported fields and extend a checked local list.
/// The compound update must not grant static storage, an alias or an unproved element transfer local permissions.
#[test]
fn explicit_input_uses_private_helper_fields_and_checked_local_compound_assignment()
-> Result<(), Box<dyn std::error::Error>> {
    let source = "const LIMIT: int = 1\nmodel Record:\n    value: int\ndef record_value(record: Borrowed[Record], proof: Owned[int] = 0) -> int:\n    return record.value\ndef above(value: int, limit: int) -> bool:\n    return value > limit\ndef summarize(values: list[int], limit: int) -> int:\n    return values[0] + limit\ndef encode_record(record: Borrowed[Record], proof: Owned[int] = 0) -> int:\n    mut values: list[int] = []\n    values += [record.value]\n    value = record_value(record)\n    if above(record.value, LIMIT):\n        return 0\n    return summarize([value], LIMIT)\n";
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
    assert!(
        checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| {
                owner.declaration_name == "encode_record" && matches!(flow, InputFlow::Checked { .. })
            })
    );
    Ok(())
}

/// Ordinary immutable helper slots retain inferred access to exact checked parameter/field places. Explicit owned
/// slots must still refuse a projection rooted in a borrowed input instead of manufacturing a transfer.
#[test]
fn explicit_input_infers_only_checked_parameter_and_field_reads() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "enum Family:\n    Local\nmodel Record:\n    root: str\n    family: Family\ndef nonempty(value: str) -> bool:\n    return value != \"\"\ndef family_name(family: Family) -> str:\n    match family:\n        Family.Local => return \"local\"\ndef inspect(record: Borrowed[Record], proof: Owned[int] = 0) -> bool:\n    if not nonempty(record.root):\n        return false\n    return family_name(record.family) == \"local\"\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }) })
    );

    let refused = checked(
        "model Record:\n    root: str\ndef consume(value: Owned[str]) -> None:\n    pass\ndef inspect(record: Borrowed[Record], proof: Owned[int] = 0) -> None:\n    consume(record.root)\n",
    )?;
    assert!(
        refused.errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0126")
                && error.message == "This operation requires access not granted by its ownership contract"
        }),
        "borrowed field acquired an owned transfer: {:?}",
        refused.errors
    );
    Ok(())
}

/// A checker-selected call returning a closed scalar is fresh variant storage. A place projected from a borrowed
/// input remains unavailable as an owned payload without checked transfer materialization.
#[test]
fn explicit_input_variant_payload_accepts_only_fresh_closed_calls() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "enum Value:\n    Text(str)\ndef inspect(values: Borrowed[list[str]], proof: Owned[int] = 0) -> Value:\n    return Value.Text(str(len(values)))\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }) })
    );

    let refused_source = "enum Value:\n    Item(list[str])\ndef inspect(value: Owned[list[str]]) -> Value:\n    mut held: BorrowedMut[list[str]] = value\n    return Value.Item(held)\n";
    let refused = checked(refused_source)?;
    let state = refused
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "inspect")
        .map(|(_, state)| state)
        .ok_or("missing borrowed-payload source flow")?;
    let InputFlow::Unavailable(unavailable) = state else {
        return Err(format!("borrowed payload admitted: {state:?}").into());
    };
    assert_eq!(unavailable.reason, source::BORROWED_VALUE_IN_OWNED_FIELD);
    assert_eq!(
        refused_source.get(unavailable.span.start..unavailable.span.end),
        Some("held")
    );
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    Ok(())
}

/// A builtin slice with a borrow-free result reads its checked base and bounds. A user-selected slice operator
/// continues through the selected-call refusal.
#[test]
fn explicit_input_slice_requires_builtin_borrow_free_facts() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "def inspect(rows: Borrowed[list[list[str]]], proof: Owned[int] = 0) -> int:\n    return len(rows[1:])\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }) })
    );

    let plain = checked("def tail(text: Borrowed[str]) -> str:\n    return text[1:]\n")?;
    assert!(plain.errors.is_empty(), "{:?}", plain.errors);
    let graph = source_graph(
        "def tail(text: Borrowed[str], start: int, end: int, step: int) -> Owned[str]:\n    return text[start:end:step]\n",
    )?
    .map_err(|error| error.reason)?;
    let accesses: Vec<_> = graph
        .nodes
        .iter()
        .filter_map(|node| match &node.event {
            flow::Event::Access { place, access, .. } => match &place.root {
                flow::Root::Binding(identity) => Some((identity.declaration_name.as_str(), *access)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        accesses,
        ["text", "start", "end", "step"].map(|name| (name, flow::Access::Read))
    );

    let refused = checked(
        "class Shelf with Sliceable[int]:\n    pub values: list[int]\n    def __getslice__(self, start: Option[int], end: Option[int], step: Option[int]) -> list[int]:\n        return self.values\ndef inspect(shelf: Borrowed[Shelf], proof: Owned[int] = 0) -> int:\n    return len(shelf[1:])\n",
    )?;
    let state = refused
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "inspect")
        .map(|(_, state)| state)
        .ok_or("missing selected-slice source flow")?;
    let InputFlow::Unavailable(unavailable) = state else {
        return Err(format!("user-selected slice admitted as builtin: {state:?}").into());
    };
    assert_eq!(unavailable.reason, "operator needs selected callable access facts");
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    Ok(())
}

/// An owned parameter can transfer a checked field into fresh aggregate storage. The same field under a borrowed
/// parameter must remain refused; the list literal cannot hide a clone or partial ownership change.
#[test]
fn explicit_input_list_elements_require_transferable_field_roots() -> Result<(), Box<dyn std::error::Error>> {
    let accepted_source =
        "model Record:\n    value: str\ndef collect(record: Owned[Record]) -> list[str]:\n    return [record.value]\n";
    let accepted = checked(accepted_source)?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "collect" && matches!(flow, InputFlow::Checked { .. }) })
    );
    let accepted_graph = accepted
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "collect")
        .and_then(|(_, flow)| match flow {
            InputFlow::Checked { graph, .. } => Some(graph),
            _ => None,
        })
        .ok_or("missing checked collect graph")?;
    assert!(accepted_graph.value_uses.iter().any(|(span, value_use)| {
        value_use.kind == flow::ValueUseKind::Move && accepted_source.get(span.start..span.end) == Some("record.value")
    }));

    let refused = [
        (
            "borrowed root",
            "model Record:\n    value: str\ndef collect(record: Borrowed[Record], proof: Owned[int] = 0) -> list[str]:\n    return [record.value]\n",
            "list element needs checked retained-owner projection",
        ),
        (
            "borrowed alias",
            "model Record:\n    value: str\ndef collect(record: Owned[Record]) -> list[str]:\n    let alias: Borrowed[Record] = record\n    return [alias.value]\n",
            "list element needs checked retained-owner projection",
        ),
        (
            "indexed element",
            "def collect(values: Owned[list[str]]) -> list[str]:\n    return [values[0]]\n",
            "list element needs checked retained-owner projection",
        ),
        (
            "static root",
            "model Record:\n    value: str\nstatic STORED: Record = Record(value=\"stored\")\ndef collect(seed: Owned[int]) -> list[str]:\n    return [STORED.value]\n",
            "place is not a prepared parameter or checked local",
        ),
    ];
    for (label, source, expected) in refused {
        let checker = checked(source)?;
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "collect")
            .map(|(_, state)| state)
            .ok_or_else(|| format!("missing {label} source flow"))?;
        let InputFlow::Unavailable(unavailable) = state else {
            return Err(format!("{label} entered owned list storage: {state:?}").into());
        };
        assert_eq!(unavailable.reason, expected, "{label}: {:?}", checker.errors);
        assert!(
            !checker.errors.is_empty()
                && checker
                    .errors
                    .iter()
                    .all(|error| error.stable_code() == Some("INCAN-T0123")),
            "{label} produced an unrelated diagnostic: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// A builtin method may receive `?` applied to a checked fresh call result. A stored borrowed value remains refused
/// as a non-Copy append argument and cannot acquire transfer materialization from the surrounding method call.
#[test]
fn explicit_input_builtin_method_accepts_only_fresh_try_call_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "enum Fault:\n    Bad\ndef make() -> Result[bytes, Fault]:\n    return Ok(b\"row\")\ndef collect(seed: Owned[int]) -> Result[list[bytes], Fault]:\n    mut rows: list[bytes] = []\n    rows.append(make()?)\n    return Ok(rows)\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| { owner.declaration_name == "collect" && matches!(flow, InputFlow::Checked { .. }) })
    );

    for (label, source) in [
        (
            "stored borrowed value",
            "def collect(value: Borrowed[bytes], proof: Owned[int] = 0) -> list[bytes]:\n    mut rows: list[bytes] = []\n    rows.append(value)\n    return rows\n",
        ),
        (
            "returned borrowed view",
            "enum Fault:\n    Bad\ndef view(value: Borrowed[bytes]) -> Result[Borrowed[bytes], Fault] from value:\n    return Ok(value)\ndef collect(value: Borrowed[bytes], proof: Owned[int] = 0) -> Result[list[bytes], Fault]:\n    mut rows: list[bytes] = []\n    rows.append(view(value)?)\n    return Ok(rows)\n",
        ),
    ] {
        let checker = checked(source)?;
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "collect")
            .map(|(_, state)| state)
            .ok_or_else(|| format!("missing {label} append source flow"))?;
        let InputFlow::Unavailable(unavailable) = state else {
            return Err(format!("{label} admitted as fresh append storage: {state:?}").into());
        };
        assert_eq!(
            unavailable.reason, "a non-Copy builtin method argument needs checked ownership transfer materialization",
            "{label}: {:?}",
            checker.errors
        );
        assert!(
            !checker.errors.is_empty()
                && checker
                    .errors
                    .iter()
                    .all(|error| error.stable_code() == Some("INCAN-T0123")),
            "{label} produced an unrelated diagnostic: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// A closed source enum parameter may be observed by an immutable ordinary helper without widening the whole-value
/// route for borrowed strings or other stored parameters.
#[test]
fn explicit_input_whole_parameter_requires_closed_enum_facts() -> Result<(), Box<dyn std::error::Error>> {
    let positive = checked(
        "enum Family:\n    Local\n    Final\ndef family_name(family: Family) -> str:\n    match family:\n        Family.Local => return \"local\"\n        Family.Final => return \"final\"\ndef inspect(rows: Borrowed[list[list[str]]], family: Family, proof: Owned[int] = 0) -> str:\n    if len(rows) == 0:\n        return \"empty\"\n    return family_name(family)\n",
    )?;
    let refused = checked(
        "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    user_print(value)\ndef user_print(value: str) -> None:\n    pass\n",
    )?;
    let state = refused
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "inspect")
        .map(|(_, state)| state)
        .ok_or("missing whole borrowed observer flow")?;
    let InputFlow::Unavailable(unavailable) = state else {
        return Err(format!("whole borrowed observer admitted: {state:?}").into());
    };
    assert_eq!(
        unavailable.reason,
        "ordinary argument requires inferred access or mutable binding facts"
    );
    assert!(!refused.errors.is_empty());
    assert!(
        refused
            .errors
            .iter()
            .all(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    assert!(positive.errors.is_empty(), "{:?}", positive.errors);
    assert!(
        positive
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| owner.declaration_name == "inspect" && matches!(flow, InputFlow::Checked { .. }))
    );
    Ok(())
}

/// A builtin list concatenation creates fresh list storage after reading both exact list operands. A stored list or
/// checker-selected user `__add__` result must not acquire transfer authority from the append boundary.
#[test]
fn explicit_input_builtin_list_concat_is_fresh_without_transfer_authority() -> Result<(), Box<dyn std::error::Error>> {
    let positive = checked(
        "model Field:\n    family: str\n    node: str\n    values: list[str]\ndef collect(field: Borrowed[Field], proof: Owned[int] = 0) -> list[list[str]]:\n    mut rows: list[list[str]] = []\n    rows.append([field.family, field.node] + field.values)\n    return rows\n",
    )?;
    for (label, source) in [
        (
            "stored list field",
            "model Field:\n    values: list[str]\ndef collect(field: Borrowed[Field], proof: Owned[int] = 0) -> list[list[str]]:\n    mut rows: list[list[str]] = []\n    rows.append(field.values)\n    return rows\n",
        ),
        (
            "selected user addition",
            "model Words:\n    values: list[str]\n    def __add__(self, other: Words) -> list[str]:\n        return []\ndef collect(left: Borrowed[Words], right: Borrowed[Words], proof: Owned[int] = 0) -> list[list[str]]:\n    mut rows: list[list[str]] = []\n    rows.append(left + right)\n    return rows\n",
        ),
    ] {
        let checker = checked(source)?;
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "collect")
            .map(|(_, state)| state)
            .ok_or_else(|| format!("missing {label} flow"))?;
        let InputFlow::Unavailable(unavailable) = state else {
            return Err(format!("{label} acquired append transfer authority: {state:?}").into());
        };
        assert_eq!(
            unavailable.reason, "a non-Copy builtin method argument needs checked ownership transfer materialization",
            "{label}: {:?}",
            checker.errors
        );
        assert!(!checker.errors.is_empty(), "{label} produced no refusal");
        assert!(
            checker
                .errors
                .iter()
                .all(|error| error.stable_code() == Some("INCAN-T0123"))
        );
    }
    assert!(positive.errors.is_empty(), "{:?}", positive.errors);
    assert!(
        positive
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| owner.declaration_name == "collect" && matches!(flow, InputFlow::Checked { .. }))
    );
    Ok(())
}

/// `?` may unwrap a selected call only after the call result itself is proven to carry no retained dependency. A
/// returned view in the success payload remains refused at the builtin append boundary.
#[test]
fn explicit_input_try_call_requires_closed_carrier_dependency_facts() -> Result<(), Box<dyn std::error::Error>> {
    let positive = checked(
        "enum Fault:\n    Bad(str)\ndef encode(value: int) -> Result[bytes, Fault]:\n    if value < 0:\n        return Err(Fault.Bad(\"negative\"))\n    return Ok(b\"row\")\ndef collect(seed: Owned[int]) -> Result[list[bytes], Fault]:\n    value = 1\n    mut rows: list[bytes] = []\n    rows.append(encode(value)?)\n    return Ok(rows)\n",
    )?;
    let refused = checked(
        "enum Fault:\n    Bad\ndef view(value: Borrowed[bytes]) -> Result[Borrowed[bytes], Fault] from value:\n    return Ok(value)\ndef collect(value: Borrowed[bytes]) -> Result[list[bytes], Fault]:\n    mut rows: list[bytes] = []\n    rows.append(view(value)?)\n    return Ok(rows)\n",
    )?;
    let state = refused
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "collect")
        .map(|(_, state)| state)
        .ok_or("missing returned-view carrier flow")?;
    let InputFlow::Unavailable(unavailable) = state else {
        return Err(format!("returned view bypassed dependency facts: {state:?}").into());
    };
    assert_eq!(
        unavailable.reason,
        "a non-Copy builtin method argument needs checked ownership transfer materialization"
    );
    assert!(!refused.errors.is_empty());
    assert!(
        refused
            .errors
            .iter()
            .all(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    assert!(positive.errors.is_empty(), "{:?}", positive.errors);
    assert!(
        positive
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| owner.declaration_name == "collect" && matches!(flow, InputFlow::Checked { .. }))
    );
    Ok(())
}

/// Resource-observer fixtures reach cleanup through checked calls. An independent nominal result can flow into a
/// conditional transfer whether the producing helper takes an ordinary or an explicit owned argument.
#[test]
fn resource_probe_wrappers_retain_independent_call_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    // A source-free label stays available after the conditional transfer of a different value.
    let literal = checked(
        "def observe(label: str) -> None:\n    print(label)\ndef consume(value: Owned[str]) -> None:\n    pass\ndef main(flag: bool) -> None:\n    value = \"initial\"\n    if flag:\n        consume(value)\n    observe(\"join\")\n",
    )?;
    assert!(literal.errors.is_empty(), "{:?}", literal.errors);
    assert!(
        literal
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, state)| { owner.declaration_name == "main" && matches!(state, InputFlow::Checked { .. }) })
    );
    for source in [
        "class Holder:\n    pub value: int\ndef make(value: int) -> Holder:\n    return Holder(value=value)\ndef consume(value: Owned[Holder]) -> None:\n    pass\ndef main(flag: bool) -> None:\n    value = make(1)\n    if flag:\n        consume(value)\n",
        "class Holder:\n    pub value: int\ndef make(value: Owned[int]) -> Holder:\n    return Holder(value=value)\ndef consume(value: Owned[Holder]) -> None:\n    pass\ndef main(flag: bool) -> None:\n    value = make(1)\n    if flag:\n        consume(value)\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{:?}", checker.errors);
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "main")
            .map(|(_, state)| state)
            .ok_or("missing caller source flow")?;
        let InputFlow::Checked { graph, .. } = state else {
            return Err(format!("missing checked resource probe boundary: {state:?}").into());
        };
        assert!(
            graph
                .invocations
                .iter()
                .any(|(span, call)| call.callee.declaration_name == "make"
                    && source.get(span.start..span.end) == Some("make(1)"))
        );
        assert!(graph.loans.is_empty());
    }
    Ok(())
}

/// An ordinary value parameter can take a fresh model constructor because its checked field binding authenticates
/// both the nominal allocation and its inputs. One exact local field is transferred rather than copied.
#[test]
fn ordinary_calls_accept_authenticated_fresh_and_moved_model_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "model Label:\n    pub name: str\nclass Graph:\n    pub labels: list[Label]\n    pub def add(mut self, label: Label) -> None:\n        self.labels.append(label)\n    pub def read_view(self) -> Borrowed[Graph] from self:\n        return self\ndef main() -> None:\n    mut graph = Graph(labels=[])\n    graph.add(Label(name=\"editor\"))\n    reader = graph.read_view()\n    println(reader.labels[0].name)\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    assert!(
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .any(|(owner, flow)| owner.declaration_name == "main" && matches!(flow, InputFlow::Checked { .. }))
    );

    let moved = "model Label:\n    pub name: str\nclass Graph:\n    pub labels: list[Label]\n    pub def add(mut self, label: Label) -> None:\n        self.labels.append(label)\n    pub def read_view(self) -> Borrowed[Graph] from self:\n        return self\ndef main() -> None:\n    name = \"editor\"\n    mut graph = Graph(labels=[])\n    graph.add(Label(name=name))\n    reader = graph.read_view()\n    println(reader.labels[0].name)\n";
    let checker = checked(moved)?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    let graph = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find_map(|(owner, flow)| match flow {
            InputFlow::Checked { graph, .. } if owner.declaration_name == "main" => Some(graph),
            _ => None,
        })
        .ok_or("missing moved-constructor source graph")?;
    assert!(
        graph.value_uses.iter().any(|(span, value_use)| {
            value_use.kind == flow::ValueUseKind::Move && moved.get(span.start..span.end) == Some("name")
        }),
        "constructor local was not retained as a move: {graph:?}"
    );

    let reused_source = "model Label:\n    pub name: str\nclass Graph:\n    pub labels: list[Label]\n    pub def add(mut self, label: Label) -> None:\n        self.labels.append(label)\n    pub def read_view(self) -> Borrowed[Graph] from self:\n        return self\ndef main() -> None:\n    name = \"editor\"\n    mut graph = Graph(labels=[])\n    graph.add(Label(name=name))\n    reader = graph.read_view()\n    println(reader.labels[0].name)\n    println(name)\n";
    let reused = checked(reused_source)?;
    assert!(
        reused.errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0126")
                && reused_source.get(error.span.start..error.span.end) == Some("name")
        }),
        "post-move reuse was accepted: {:?}",
        reused.type_info.protocols.explicit_input_flow
    );
    Ok(())
}

/// Local modes keep their callable owner through settlement, and an ordinary following function does not
/// inherit a previous body's ownership profile, including in the legacy cold-baseline comparison route.
#[test]
fn local_mode_facts_stay_with_their_callable() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def borrowed(proof: Owned[int] = 0) -> int:\n    mut value = 1\n    mut view: BorrowedMut[int] = value\n    view = 2\n    return value\ndef ordinary() -> int:\n    return 3\n";
    for legacy in [false, true] {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.legacy_body_checking = legacy;
        let _ = checker.check_test_program(&program);
        assert_eq!(checker.type_info.protocols.explicit_local_modes.len(), 1);
        assert_eq!(checker.type_info.protocols.explicit_input_flow.len(), 1);
        assert!(
            checker
                .type_info
                .protocols
                .explicit_input_flow
                .keys()
                .all(|owner| owner.declaration_name == "borrowed")
        );
    }
    Ok(())
}

/// A builtin collection-length read observes a transferred owner just as a primitive read does. Literal
/// construction cannot hide that transfer, and source-defined length hooks retain their separate refusal.
#[test]
fn collection_length_observes_transferred_storage() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def consume(values: Owned[list[int]]) -> int:\n    return len(values)\ndef main() -> None:\n    values = [1, 2, 3]\n    consume(values)\n    assert len(values) == 3\n";
    let checker = checked(source)?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126")),
        "{:?}",
        checker.errors
    );
    for source in [
        "def collect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    values = [value]\n",
        "def collect(values: Borrowed[list[int]], proof: Owned[int] = 0) -> None:\n    copied = [*values]\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0123")),
            "unsupported collection admitted: {source}"
        );
    }
    Ok(())
}

/// Owned local destinations retain their exact initializer event; a later read of the same place cannot stand
/// in for that event, and a second destination cannot acquire the first destination's initializer authority.
#[test]
fn owned_local_initializers_retain_exact_source_events() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def inspect(value: Owned[int]) -> int:\n    let held: Owned[int] = (value)\n    assert value == 1\n    return held\n";
    let graph = source_graph(source)?.map_err(|error| format!("{error:?}"))?;
    assert_eq!(graph.owned_locals.len(), 1);
    assert!(
        flow::analyze(&graph)
            .map_err(|error| format!("{error:?}"))?
            .conflicts
            .is_empty()
    );
    let (destination, initializer) = graph
        .owned_locals
        .first_key_value()
        .ok_or("missing owned initializer")?;
    assert_eq!(destination.declaration_name, "held");
    let stored = initializer.source.as_ref().ok_or("missing stored source")?;
    let index = initializer.access_node.ok_or("missing initializer event")?;
    let other = graph.nodes.iter().enumerate().find_map(|(candidate, node)| {
            (candidate != index && matches!(&node.event, flow::Event::Access { place, access: flow::Access::Read, .. } if place == stored)).then_some(candidate)
        }).ok_or("missing later read of the same place")?;
    let mut wrong = graph.clone();
    wrong
        .owned_locals
        .get_mut(destination)
        .ok_or("missing destination")?
        .access_node = Some(other);
    assert!(flow::analyze(&wrong).is_err());
    let mut absent = graph.clone();
    absent
        .owned_locals
        .get_mut(destination)
        .ok_or("missing destination")?
        .access_node = None;
    assert!(flow::analyze(&absent).is_err());
    let mut outside = graph.clone();
    outside
        .owned_locals
        .get_mut(destination)
        .ok_or("missing destination")?
        .access_node = Some(graph.nodes.len());
    assert!(flow::analyze(&outside).is_err());
    let mut missing_owner = graph.clone();
    missing_owner
        .permissions
        .remove(&flow::Root::Binding(destination.clone()));
    assert!(flow::analyze(&missing_owner).is_err());
    Ok(())
}

/// Registry-selected primitive observers retain reads after transfer; user functions and nominal hooks do not
/// acquire the builtin's access contract merely by being named print or len.
#[test]
fn primitive_observers_keep_checked_reads() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def inspect(value: Borrowed[str], flag: bool, proof: Owned[int] = 0) -> None:\n    assert flag, value\n    print(value)\n",
        "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    assert false, f\"failed: {value}\"\n    print(value)\n",
        "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    assert true, \"literal\"\n    assert false, value\n",
        "def inspect(value: Borrowed[str], flag: bool, proof: Owned[int] = 0) -> None:\n    assert flag, f\"first: {value}\"\n    assert flag, f\"second: {value}\"\n    return\n    print(value)\n",
        "def replace(mut value: BorrowedMut[str], proof: Owned[int] = 0) -> str:\n    value = \"changed\"\n    return \"changed\"\ndef inspect(value: Borrowed[str], mut other: BorrowedMut[str], flag: bool, proof: Owned[int] = 0) -> None:\n    assert flag, f\"{value}{replace(other)}\"\n    print(value)\n",
        "def replace(mut value: BorrowedMut[str], proof: Owned[int] = 0) -> str:\n    value = \"changed\"\n    return \"changed\"\ndef inspect(mut other: BorrowedMut[str], flag: bool, proof: Owned[int] = 0) -> None:\n    assert flag, replace(other)\n    print(other)\n",
        "def inspect(flag: bool) -> None:\n    assert flag, consume(\"fresh\")\ndef consume(value: Owned[str]) -> str:\n    return \"failed\"\n",
        "def inspect(value: Owned[int], flag: bool) -> None:\n    assert flag, consume(value)\n    print(value)\ndef consume(value: Owned[int]) -> str:\n    return \"failed\"\n",
        "def inspect(flag: bool) -> None:\n    value = \"stored\"\n    assert flag, consume(value)\ndef consume(value: Owned[str]) -> str:\n    return \"failed\"\n",
        "def inspect(flag: bool) -> None:\n    let value: Owned[str] = \"stored\"\n    assert flag, consume(value)\ndef consume(value: Owned[str]) -> str:\n    return \"failed\"\n",
        "def inspect(value: Owned[str], flag: bool) -> None:\n    assert flag, consume(value)\ndef consume(value: Owned[str]) -> str:\n    return \"failed\"\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
    }
    let source = "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    print(value)\n    assert len(value) > 0, \"empty\"\n";
    let graph = source_graph(source)?.map_err(|error| format!("{error:?}"))?;
    assert!(
        flow::analyze(&graph)
            .map_err(|error| format!("{error:?}"))?
            .conflicts
            .is_empty()
    );
    let source = "def inspect(value: Owned[str]) -> None:\n    consume(value)\n    assert len(value) > 0\ndef consume(value: Owned[str]) -> None:\n    pass\n";
    let graph = source_graph(source)?.map_err(|error| format!("{error:?}"))?;
    assert!(
        !flow::analyze(&graph)
            .map_err(|error| format!("{error:?}"))?
            .conflicts
            .is_empty()
    );
    let checker = checked(source)?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126"))
    );
    for source in [
        "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    user_print(value)\ndef user_print(value: str) -> None:\n    pass\n",
        "def inspect(value: Borrowed[Measure], proof: Owned[int] = 0) -> int:\n    return len(value)\nclass Measure:\n    def __len__(self) -> int:\n        return 1\n",
    ] {
        assert!(
            source_graph(source)?.is_err(),
            "unprojected observer admitted: {source}"
        );
    }
    let shadowed = checked(
        "def inspect(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    print(value)\ndef print(value: str) -> None:\n    pass\n",
    )?;
    assert!(
        shadowed
            .errors
            .iter()
            .any(|error| error.stable_code() != Some("INCAN-T0123")),
        "protected builtin shadowing must remain rejected"
    );
    Ok(())
}

/// Branch, loop and local-loan programs, each with whether its source flow has a conflict.
const BRANCH_AND_LOOP_CASES: &[(&str, bool)] = &[
    (
        "def add(value: Borrowed[int], proof: Owned[int] = 0) -> int:\n    return value + 1\n",
        false,
    ),
    ("def transfer(value: Owned[str]) -> str:\n    return value\n", false),
    (
        "def copy(value: Borrowed[str], proof: Owned[int] = 0) -> str:\n    return value\n",
        true,
    ),
    (
        "def branch(value: Owned[str], flag: bool) -> str:\n    if flag:\n        taken = value\n    return value\n",
        true,
    ),
    (
        "def repeat(value: Owned[str]) -> None:\n    loop:\n        taken = value\n        continue\n",
        true,
    ),
    (
        "def restore(mut value: Owned[str]) -> str:\n    taken = value\n    value = \"new\"\n    return value\n",
        false,
    ),
    (
        "def local(mut value: Owned[int]) -> int:\n    mut view: BorrowedMut[int] = value\n    view = view + 1\n    return value\n",
        false,
    ),
    (
        "def local_only(proof: Owned[int] = 0) -> int:\n    mut value = 1\n    mut view: BorrowedMut[int] = value\n    view = 2\n    return value\n",
        false,
    ),
    (
        "def conflict(mut value: Owned[int]) -> int:\n    let view: Borrowed[int] = value\n    value = 2\n    return view\n",
        true,
    ),
    (
        "def readonly(mut value: Owned[int]) -> int:\n    mut view: Borrowed[int] = value\n    view = 2\n    return value\n",
        true,
    ),
    (
        "def reborrow(mut value: Owned[int]) -> int:\n    mut parent: BorrowedMut[int] = value\n    mut child: BorrowedMut[int] = parent\n    parent = 2\n    return child\n",
        true,
    ),
    (
        "def branch_release(mut value: Owned[int], flag: bool) -> int:\n    let view: Borrowed[int] = value\n    if flag:\n        return view\n    value = 2\n    return value\n",
        false,
    ),
    (
        "def shadow(mut value: Owned[int]) -> int:\n    let view: Borrowed[int] = value\n    Borrowed = 2\n    value = 3\n    return view\n",
        true,
    ),
    (
        "def nested(mut value: BorrowedMut[Customer], proof: Owned[int] = 0) -> int:\n    mut view: BorrowedMut[int] = value.address.count\n    view = 2\n    return value.address.count\nmodel Address:\n    count: int\nmodel Customer:\n    address: Address\n",
        false,
    ),
    (
        "def parent(value: Owned[Customer]) -> int:\n    let view: Borrowed[int] = value.address.count\n    let taken: Owned[Address] = value.address\n    return view\nmodel Address:\n    count: int\nmodel Customer:\n    address: Address\n",
        true,
    ),
    (
        "def sibling(mut value: BorrowedMut[Pair], proof: Owned[int] = 0) -> int:\n    let view: Borrowed[int] = value.left\n    value.right = 2\n    return view\nmodel Pair:\n    left: int\n    right: int\n",
        false,
    ),
    (
        "def overlapping(mut value: BorrowedMut[Pair], proof: Owned[int] = 0) -> int:\n    let view: Borrowed[int] = value.left\n    value.left = 2\n    return view\nmodel Pair:\n    left: int\n    right: int\n",
        true,
    ),
    (
        "def compound(mut value: BorrowedMut[int], proof: Owned[int] = 0) -> int:\n    value += 1\n    return value\n",
        false,
    ),
    (
        "def branch(flag: bool) -> None:\n    value = \"owned\"\n    if flag:\n        consume(value)\n    print(\"after join\")\ndef consume(value: Owned[str]) -> None:\n    pass\n",
        false,
    ),
    (
        "def branch(flag: bool) -> None:\n    let value: Owned[str] = \"owned\"\n    if flag:\n        consume(value)\n    print(\"after join\")\ndef consume(value: Owned[str]) -> None:\n    pass\n",
        false,
    ),
    (
        "def branch(value: Owned[str], flag: bool) -> None:\n    if flag:\n        consume(value)\n    else:\n        return\n    print(\"after join\")\ndef consume(value: Owned[str]) -> None:\n    pass\n",
        false,
    ),
    (
        "def branch(flag: bool) -> None:\n    mut value = \"owned\"\n    if flag:\n        consume(value)\n    value = \"new\"\n    print(value)\ndef consume(value: Owned[str]) -> None:\n    pass\n",
        false,
    ),
    (
        "def branch(flag: bool) -> None:\n    value = \"owned\"\n    if flag:\n        consume(value)\n    print(value)\ndef consume(value: Owned[str]) -> None:\n    pass\n",
        true,
    ),
    // A loop shares its stored iterable for every poll: items are read freely, the iterable is not edited
    // until the loop ends.
    (
        "def total(values: Borrowed[list[int]], proof: Owned[int] = 0) -> int:\n    mut sum = 0\n    for value in values:\n        sum += value\n    return sum\n",
        false,
    ),
    (
        "def reset(mut values: BorrowedMut[list[int]], proof: Owned[int] = 0) -> None:\n    for value in values:\n        values = [value]\n",
        true,
    ),
    (
        "def after(mut values: BorrowedMut[list[int]], proof: Owned[int] = 0) -> None:\n    mut sum = 0\n    for value in values:\n        sum += value\n    values = [sum]\n",
        false,
    ),
];

/// Source branch and back-edge projections preserve consuming uses and distinguish Copy reads from transfers.
#[test]
fn source_flow_tracks_inputs_through_branches_and_loops() -> Result<(), Box<dyn std::error::Error>> {
    for &(source, conflict) in BRANCH_AND_LOOP_CASES {
        let graph = source_graph(source)?.map_err(|error| format!("{source}\n{error:?}"))?;
        let analysis = flow::analyze(&graph).map_err(|error| format!("{source}\n{error:?}"))?;
        assert_eq!(
            !analysis.conflicts.is_empty(),
            conflict,
            "{source}\n{:?}",
            analysis.conflicts
        );
    }
    let dictionary = source_graph(
        "def present(streams: Borrowed[dict[str, Generator[int]]], key: str, proof: Owned[int] = 0) -> bool:\n    match streams.get(key):\n        Some(_) => return true\n        None => return false\n",
    )?
    .map_err(|error| format!("{error:?}"))?;
    let dictionary_analysis = flow::analyze(&dictionary).map_err(|error| format!("{error:?}"))?;
    assert_eq!(dictionary.dictionary_lookups.len(), 1);
    assert_eq!(
        super::super::dictionary::read_only_lookups(&dictionary, &dictionary_analysis).len(),
        1
    );
    Ok(())
}

/// Calls, aggregate results and temporary owners remain unavailable until their exact checked access
/// and dependency facts exist; a partial graph cannot count as validation of the whole callable.
#[test]
fn source_flow_refuses_unprojected_dependencies() -> Result<(), Box<dyn std::error::Error>> {
    let builtin =
        source_graph("def show(value: Borrowed[int], proof: Owned[int] = 0) -> int:\n    return abs(value)\n")?;
    assert!(
        builtin.is_ok(),
        "a selected core builtin must retain its checked operands"
    );
    for source in [
        "def local(value: Borrowed[str], proof: Owned[int] = 0) -> None:\n    let view: Reference[str] = value\n",
        "def temporary(proof: Owned[int] = 0) -> None:\n    let view: Borrowed[str] = \"temporary\"\n",
    ] {
        assert!(
            source_graph(source)?.is_err(),
            "unsupported dependency admitted: {source}"
        );
    }
    Ok(())
}

/// Transfers follow actual Copy evidence, including derives and composite carriers. An exclusive reference
/// never becomes Copy merely because the legacy caller-adaptation helper groups all reference types together.
#[test]
fn explicit_transfer_uses_copy_evidence() -> Result<(), Box<dyn std::error::Error>> {
    for (source, conflict) in [
        (
            "def exclusive(value: Owned[&mut int]) -> &mut int:\n    first = value\n    return value\n",
            true,
        ),
        (
            "def shared(value: Owned[&int]) -> &int:\n    first = value\n    return value\n",
            false,
        ),
        (
            "def derived(value: Owned[Point]) -> Point:\n    first = value\n    return value\n@derive(Copy)\nmodel Point:\n    x: int\n",
            false,
        ),
        (
            "def optional(value: Owned[Option[int]]) -> Option[int]:\n    first = value\n    return value\n",
            false,
        ),
    ] {
        let graph = source_graph(source)?.map_err(|error| format!("{source}\n{error:?}"))?;
        let analysis = flow::analyze(&graph).map_err(|error| format!("{source}\n{error:?}"))?;
        assert_eq!(!analysis.conflicts.is_empty(), conflict, "{source}\n{analysis:?}");
    }
    Ok(())
}

/// Canonical destinations retain the exact reborrow chain; lowering must not rediscover aliases by name.
#[test]
fn local_loan_destinations_keep_checked_sources() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def read(mut value: Owned[int]) -> int:\n    mut parent: BorrowedMut[int] = value\n    let child: Borrowed[int] = parent\n    return child\n";
    let mut graph = source_graph(source)?.map_err(|error| format!("{error:?}"))?;
    let parent = graph
        .local_loans
        .iter()
        .find(|(local, _)| local.declaration_name == "parent")
        .map(|(_, loan)| *loan)
        .ok_or("missing parent destination")?;
    let (child, child_loan) = graph
        .local_loans
        .iter()
        .find(|(local, _)| local.declaration_name == "child")
        .map(|(local, loan)| (local.clone(), *loan))
        .ok_or("missing child destination")?;
    assert_eq!(graph.local_loans.len(), 2);
    assert_eq!(graph.loans[child_loan.0].parent, Some(parent));
    assert!(
        flow::analyze(&graph)
            .map_err(|error| format!("{error:?}"))?
            .conflicts
            .is_empty()
    );
    let mut dual = graph.clone();
    dual.permissions.insert(
        flow::Root::Binding(child.clone()),
        flow::Permission {
            exclusive: false,
            writable: false,
            transferable: true,
        },
    );
    assert!(flow::analyze(&dual).is_err());
    let mut duplicate = graph.clone();
    let mut other = child.clone();
    other.declaration_name = "other".into();
    duplicate.local_loans.insert(other, child_loan);
    assert!(flow::analyze(&duplicate).is_err());
    graph.local_loans.insert(child.clone(), flow::LoanId(graph.loans.len()));
    assert!(flow::analyze(&graph).is_err());
    graph.local_loans.insert(child.clone(), child_loan);
    let mut invalid = child;
    invalid.kind = incan_semantics_core::SemanticSourceTargetKind::Parameter;
    graph.local_loans.insert(invalid, child_loan);
    assert!(flow::analyze(&graph).is_err());

    let source = r#"
class Cart:
    pub items: list[str]

async def grow(mut cart: Cart, item: str) -> int:
    cart.items.append(item)
    return len(cart.items)

async def overlap(mut cart: Cart) -> int:
    items = cart.items
    grown = await grow(cart, "plum")
    return grown + len(items)
"#;
    let checker = checked(source)?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126")),
        "the inferred field loan must remain live across the awaited write: {:?}",
        checker.errors
    );

    let copied_capture = r#"
def copy_reject() -> None:
    mut items = ["apple"]
    add: (str) -> None = (item) => items.append(item)
    add("plum")
"#;
    let checker = checked(copied_capture)?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.message.contains("Cannot change 'items' inside a closure")),
        "a captured owned local must still refuse a write: {:?}",
        checker.errors
    );

    let writable_capture = r#"
class Cart:
    pub items: list[str]

def add_twice(mut cart: Cart) -> None:
    mut items = cart.items
    add: (str) -> None = (item) => items.append(item)
    add("plum")
    add("fig")
    println(cart.items)
"#;
    let checker = checked(writable_capture)?;
    assert!(
        checker.errors.is_empty(),
        "a direct caller-visible field loan must permit writes through the closure: {:?}",
        checker.errors
    );
    assert_writable_async_field_effect()?;
    Ok(())
}

/// A write through an admitted field loan publishes the owning parameter's mutation to known callers.
fn assert_writable_async_field_effect() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
class Cart:
    pub items: list[str]

async def pause() -> None:
    pass

async def tally(mut cart: Cart) -> int:
    mut items = cart.items
    items.append("plum")
    await pause()
    items.append("fig")
    return len(cart.items)

async def accepted() -> int:
    mut cart = Cart(items=["apple"])
    return await tally(cart)
"#;
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "mutable caller: {:?}", checker.errors);
    let graph = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find_map(|(owner, flow)| match flow {
            InputFlow::Checked { graph, .. } if owner.declaration_name == "tally" => Some(graph),
            _ => None,
        })
        .ok_or("missing checked tally ownership graph")?;
    let loan = graph
        .local_loans
        .iter()
        .find_map(|(identity, loan)| (identity.declaration_name == "items").then_some(*loan))
        .ok_or("missing writable field loan")?;
    assert_eq!(
        graph
            .nodes
            .iter()
            .filter(|node| matches!(node.event, flow::Event::Access { access: flow::Access::Write, through: Some(id), .. } if id == loan))
            .count(),
        2
    );

    let immutable = format!(
        "{source}\nasync def rejected() -> int:\n    let cart = Cart(items=[\"apple\"])\n    return await tally(cart)\n"
    );
    let checker = checked(&immutable)?;
    assert!(
        checker.errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0117")
                && error
                    .notes()
                    .iter()
                    .any(|note| note.contains("'tally' changes the parameter 'cart'"))
        }),
        "the known tally call must refuse an immutable cart: {:?}",
        checker.errors
    );
    Ok(())
}

/// Generic trait defaults retain an exact conditional result obligation; removal or type replacement cannot
/// turn the source proof into an unconditional permission to release caller-owned loans.
#[test]
fn generic_trait_result_requires_closed_dependency_proof() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"trait Visit:
    def visit[E, W with Sink[E]](self, mut sink: BorrowedMut[W]) -> Result[None, E]:
        pass

trait Sink[E]:
    def feed[V with Visit](mut self, value: Borrowed[V]) -> Result[None, E]:
        return value.visit(self)

class Value with Visit:
    pub count: int
    def visit[E, W with Sink[E]](self, mut sink: W) -> Result[None, E]:
        return Ok(None)

class Reader with Sink[str]:
    pub count: int

def main() -> Result[None, str]:
    value = Value(count=7)
    mut reader = Reader(count=0)
    reader.feed(value)?
    assert value.count == 7
    return Ok(None)
"#;
    let checker = checked(source)?;
    assert!(
        checker.errors.is_empty(),
        "errors={:?}; calls={:?}",
        checker.errors,
        checker
            .type_info
            .protocols
            .explicit_input_calls
            .iter()
            .filter(|(_, call)| call
                .owner
                .as_ref()
                .is_some_and(|owner| owner.declaration_name == "feed"))
            .map(|(span, call)| (
                call,
                checker.type_info.expr_type(*span),
                checker.type_info.selected_input_contract(call)
            ))
            .collect::<Vec<_>>()
    );
    let (owner, state) = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "feed")
        .ok_or("missing feed flow")?;
    let InputFlow::Checked { graph, .. } = state else {
        return Err(format!("{state:?}").into());
    };
    let (span, invocation) = graph
        .invocations
        .iter()
        .find(|(_, call)| call.result_requirement.is_some())
        .ok_or("generic call lost its conditional obligation")?;
    assert_eq!(
        invocation.result_requirement.as_ref(),
        checker.type_info.expr_type(*span)
    );
    assert!(checker.type_info.checked_input_body(owner)?.is_some());
    for replacement in [None, Some(ResolvedType::Str)] {
        let mut corrupted = checker.type_info.clone();
        let Some(InputFlow::Checked { graph, .. }) = corrupted.protocols.explicit_input_flow.get_mut(owner) else {
            return Err("missing copied graph".into());
        };
        graph
            .invocations
            .get_mut(span)
            .ok_or("missing copied invocation")?
            .result_requirement = replacement;
        assert!(corrupted.checked_input_body(owner).is_err());
    }
    Ok(())
}

#[test]
fn classified_index_read_covers_the_loop_index_before_the_element() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"def emit(value: bytes) -> Result[None, str]:
    return Ok(None)

def supplied(value: Borrowed[str]) -> Result[list[bytes], str]:
    return Ok([b"a", b"b"])

def collect(item: str) -> Result[None, str]:
    rows = supplied(item)?
    for idx in range(len(rows)):
        emit(rows[idx])?
    return Ok(None)
"#;
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}

/// Only an ordinary input without a copy and with a reachable later use needs a settled frame.
#[test]
fn ordinary_input_obligations_require_uncopyable_reuse() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        r#"def read[T](_value: T) -> int:
    return 1

def read_twice[T](value: T, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample

def read_once[T](value: T, count: int) -> int:
    let sample = count
    return read(value) + sample

def read_copied(value: str, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample

def read_bounded[T with Clone](value: T, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample
"#,
    )?;
    assert!(checker.errors.is_empty(), "{:#?}", checker.errors);
    let pending = checker.type_info.pending_place_checks().collect::<Vec<_>>();
    assert_eq!(pending.len(), 1, "{:#?}", checker.warnings());
    let inputs = pending[0]
        .targets()
        .map(|target| target.declaration_name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(inputs, ["read"]);
    Ok(())
}
