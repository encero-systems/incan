//! RFC 131 grammar for error families, cases, messages and authored upstream relationships.

use crate::ast::{ErrorDefinition, ErrorMemberDecl};

use super::{CompileError, Declaration, parse_str, parse_str_err, test_failure};

/// The declaration head is contextual and case syntax retains its named payload and rendering.
#[test]
fn parses_error_family_and_preserves_ordinary_error_bindings() -> Result<(), Vec<CompileError>> {
    let source = r#"
error ReadFailure extends Parent:
    Unavailable = "Input is unavailable"
    Read(path: str, attempt: int = 1):
        message = f"Read {path}"
        caused_by = read_failure, fallback_failure
    LegacyRead = alias Read
    error Source:
        Closed

error ReadErrors = ReadFailure.Read | ReadFailure.Unavailable

def keep(error: str) -> str:
    return error
"#;
    let program = parse_str(source)?;
    let [family_decl, composition_decl, function_decl] = program.declarations.as_slice() else {
        return Err(test_failure("expected family, composition and function"));
    };
    let Declaration::Error(family) = &family_decl.node else {
        return Err(test_failure("expected an error family"));
    };
    let ErrorDefinition::Family { parent, members, .. } = &family.definition else {
        return Err(test_failure("expected an error family body"));
    };
    assert!(parent.is_some());
    let [unit, payload, alias, nested] = members.as_slice() else {
        return Err(test_failure("expected four authored family members"));
    };
    assert!(matches!(&unit.node, ErrorMemberDecl::Case(case) if case.fields.is_empty() && case.message.is_some()));
    let ErrorMemberDecl::Case(payload) = &payload.node else {
        return Err(test_failure("expected a named payload"));
    };
    assert_eq!(payload.fields.len(), 2);
    assert_eq!(payload.fields[0].node.name, "path");
    assert!(payload.fields[1].node.default.is_some());
    assert_eq!(payload.causes.len(), 2);
    assert!(matches!(&alias.node, ErrorMemberDecl::Alias(alias) if alias.target == "Read"));
    assert!(matches!(&nested.node, ErrorMemberDecl::Nested(nested) if nested.name == "Source"));
    assert!(matches!(&composition_decl.node, Declaration::Error(error)
        if matches!(&error.definition, ErrorDefinition::Composition(_))));
    assert!(matches!(&function_decl.node, Declaration::Function(function) if function.params[0].node.name == "error"));
    Ok(())
}

/// Error case declarations require a single header and a single message declaration.
#[test]
fn refuses_payload_and_duplicate_message_in_error_case_bodies() -> Result<(), Vec<CompileError>> {
    for case_body in ["field: str", "message = \"first\"\n        message = \"second\""] {
        let source = format!("error InputError:\n    Invalid:\n        {case_body}\n");
        assert!(
            parse_str_err(&source, "malformed error case should be refused")?
                .iter()
                .any(|error| error
                    .message
                    .contains("one message and explicit caused_by declarations"))
        );
    }
    Ok(())
}
