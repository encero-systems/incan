//! Closed warning and stored-callable projections. No diagnostic or invocation fact is serialized as JSON.

use super::{Cell, Project, read_fields};
use crate::diagnostics::{CompileError, ErrorKind, RelatedDeclaration, RelatedSpan};
use crate::typechecker::stored_callable_contracts::{
    ReturnInvocation, SlotCall, SlotReturn, SlotSupply, StoredCallableEvidence,
};

model! { SlotCall {
    slot: 0x736c6f745f5f,
    caller: 0x63616c6c6572,
    span: 0x7370616e5f5f,
    mutable_reach: 0x6d757461626c,
    root: 0x726f6f745f5f,
} }

model! { SlotSupply {
    slot: 0x736c6f745f5f,
    label: 0x6c6162656c5f,
    owner: 0x6f776e65725f,
    slot_name: 0x6e616d655f5f,
    signature: 0x7369676e6174,
    carrier: 0x636172726965,
    span: 0x7370616e5f5f,
} }

model! { SlotReturn {
    owner: 0x6f776e65725f,
    span: 0x7370616e5f5f,
    producer: 0x70726f647563,
    carrier: 0x636172726965,
    mutable: 0x6d757461626c,
} }

model! { ReturnInvocation {
    producer: 0x70726f647563,
    span: 0x7370616e5f5f,
    read_only_binding: 0x62696e64696e,
} }

model! { StoredCallableEvidence {
    calls: 0x63616c6c735f,
    supplies: 0x737570706c79,
    returns: 0x72657475726e,
    return_invocations: 0x696e766f6b65,
} }

model! { RelatedSpan {
    span: 0x7370616e5f5f,
    label: 0x6c6162656c5f,
} }

model! { RelatedDeclaration {
    identity: 0x6f776e65725f,
    site_span: 0x736974655f5f,
    label: 0x6c6162656c5f,
} }

/// Borrowed optional diagnostic text produces one owned cell only when the fact is present.
fn optional_text(value: Option<&str>) -> Cell {
    match value {
        None => Cell::None,
        Some(value) => Cell::Some(Box::new(Cell::Text(value.to_owned()))),
    }
}

/// Bind all observable diagnostic facts by their declared identities, keeping related origins explicit.
fn warning(value: &CompileError) -> Result<Cell, String> {
    if !matches!(value.kind, ErrorKind::Warning | ErrorKind::Lint) {
        return Err("checked namespace contains a fatal diagnostic".into());
    }
    Ok(Cell::Record(vec![
        (0x6d73675f5f5f, value.message.project()),
        (0x7370616e5f5f, value.span.project()),
        (0x6c696e745f5f, matches!(value.kind, ErrorKind::Lint).project()),
        (0x6c6162656c5f, optional_text(value.primary_label())),
        (0x6e6f7465735f, String::project_list(value.notes())),
        (0x68696e74735f, String::project_list(value.hints())),
        (0x72656c73706e, RelatedSpan::project_list(value.related_spans())),
        (
            0x72656c646563,
            RelatedDeclaration::project_list(value.related_declarations()),
        ),
        (0x657870656374, optional_text(value.expected())),
        (0x61637475616c, optional_text(value.actual())),
        (0x636f64655f5f, optional_text(value.stable_code())),
    ]))
}

/// Restore the exact selected diagnostic, validating catalog codes and refusing mismatched supplemental facts.
fn restore_warning(value: Cell) -> Result<CompileError, String> {
    let Cell::Record(fields) = value else {
        return Err("expected a declared namespace warning".into());
    };
    let [
        message,
        span,
        lint,
        label,
        notes,
        hints,
        related,
        declarations,
        expected,
        actual,
        code,
    ] = read_fields(
        fields,
        [
            0x6d73675f5f5f,
            0x7370616e5f5f,
            0x6c696e745f5f,
            0x6c6162656c5f,
            0x6e6f7465735f,
            0x68696e74735f,
            0x72656c73706e,
            0x72656c646563,
            0x657870656374,
            0x61637475616c,
            0x636f64655f5f,
        ],
    )?;
    let mut value = if bool::restore(lint)? {
        CompileError::lint(String::restore(message)?, Project::restore(span)?)
    } else {
        CompileError::warning(String::restore(message)?, Project::restore(span)?)
    };
    if let Some(label) = Option::<String>::restore(label)? {
        value = value.with_primary_label(label);
    }
    for note in Vec::<String>::restore(notes)? {
        value = value.with_note(note);
    }
    for hint in Vec::<String>::restore(hints)? {
        value = value.with_hint(hint);
    }
    for related in Vec::<RelatedSpan>::restore(related)? {
        value = value.with_related_span(related.span, related.label);
    }
    for related in Vec::<RelatedDeclaration>::restore(declarations)? {
        value = match related.site_span {
            Some(site) => value.with_related_declaration_at(related.identity, site, related.label),
            None => value.with_related_declaration(related.identity, related.label),
        };
    }
    match (Option::<String>::restore(expected)?, Option::<String>::restore(actual)?) {
        (Some(expected), Some(actual)) => value = value.with_expected_actual(expected, actual),
        (None, None) => {}
        _ => return Err("namespace warning has incomplete expected/actual facts".into()),
    }
    if let Some(code) = Option::<String>::restore(code)? {
        let entry = crate::diagnostics::explain(&code).ok_or_else(|| format!("unknown diagnostic code {code}"))?;
        value = value.with_stable_code(entry.code);
    }
    Ok(value)
}

/// Project only the selected warning group; no namespace interface or checked body is visited.
pub fn warnings_value(warnings: &[CompileError]) -> Result<Cell, String> {
    Ok(Cell::Record(vec![(
        0x726f77735f5f,
        Cell::List(warnings.iter().map(warning).collect::<Result<Vec<_>, _>>()?),
    )]))
}

/// Restore an authenticated warning group selected independently of the namespace bodies.
pub fn restore_warnings(value: Cell) -> Result<Vec<CompileError>, String> {
    let Cell::Record(fields) = value else {
        return Err("expected a declared namespace warning group".into());
    };
    let [rows] = read_fields(fields, [0x726f77735f5f])?;
    let Cell::List(rows) = rows else {
        return Err("namespace warnings are not rows".into());
    };
    rows.into_iter().map(restore_warning).collect()
}

/// Project the four closed evidence row families once from their existing checked owner.
pub fn callable_value(value: &StoredCallableEvidence) -> Cell {
    value.project()
}

/// Restore only the evidence witnessed by this selected positioned namespace.
pub fn restore_callable(value: Cell) -> Result<StoredCallableEvidence, String> {
    Project::restore(value)
}

#[cfg(test)]
mod tests {
    use super::{
        ReturnInvocation, SlotCall, SlotReturn, SlotSupply, StoredCallableEvidence, callable_value, restore_callable,
        restore_warnings, warnings_value,
    };
    use crate::ast::Span;
    use crate::diagnostics::CompileError;
    use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};
    use internal_models_native::decode_prepared_checked_item;
    use internal_models_native::namespace_rows::encode_prepared_checked_item;

    /// The closed auxiliary models preserve rich diagnostics and every callable family without a namespace body.
    #[test]
    fn declared_auxiliary_groups_preserve_the_checked_facts() -> Result<(), Box<dyn std::error::Error>> {
        let identity = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Module(vec!["provider".into()]),
            declaration_name: "callback".into(),
            kind: SemanticSourceTargetKind::Function,
            scope_discriminant: None,
            declaration_span: Span::new(1, 8),
        };
        let warnings = vec![
            CompileError::lint("checked warning".into(), Span::new(20, 24))
                .with_primary_label("primary")
                .with_note("note")
                .with_hint("hint")
                .with_expected_actual("shared", "mutable")
                .with_related_span(Span::new(25, 30), "nearby")
                .with_related_declaration_at(identity.clone(), Span::new(3, 5), "provider")
                .with_stable_code("INCAN-T0001"),
        ];
        let reader = internal_models::prepare_namespace_warnings()?;
        let bytes =
            encode_prepared_checked_item(&reader, b"nswarn\0", &super::super::to_atom(warnings_value(&warnings)?))?;
        let restored = super::super::to_cell(decode_prepared_checked_item(&reader, b"nswarn\0", &bytes)?)?;
        assert_eq!(restore_warnings(restored)?, warnings);
        assert!(warnings_value(&[CompileError::new("fatal".into(), Span::new(0, 1))]).is_err());

        let evidence = StoredCallableEvidence {
            calls: vec![SlotCall {
                slot: identity.clone(),
                caller: identity.clone(),
                span: Span::new(40, 42),
                mutable_reach: true,
                root: Some("owner".into()),
            }],
            supplies: vec![SlotSupply {
                slot: identity.clone(),
                label: "supply".into(),
                owner: "Owner".into(),
                slot_name: "callback".into(),
                signature: "int".into(),
                carrier: "Carrier".into(),
                span: Span::new(50, 52),
            }],
            returns: vec![SlotReturn {
                owner: identity.clone(),
                span: Span::new(60, 62),
                producer: Some(identity.clone()),
                carrier: "Carrier".into(),
                mutable: true,
            }],
            return_invocations: vec![ReturnInvocation {
                producer: identity,
                span: Span::new(70, 72),
                read_only_binding: "binding".into(),
            }],
        };
        let callable = internal_models::prepare_namespace_callable_evidence()?;
        let encoded = encode_prepared_checked_item(
            &callable,
            b"nscall\0",
            &super::super::to_atom(callable_value(&evidence)),
        )?;
        assert!(decode_prepared_checked_item(&reader, b"nswarn\0", &encoded).is_err());
        let cell = super::super::to_cell(decode_prepared_checked_item(&callable, b"nscall\0", &encoded)?)?;
        let restored = restore_callable(cell)?;
        assert_eq!(serde_json::to_value(&restored)?, serde_json::to_value(&evidence)?);
        Ok(())
    }
}
