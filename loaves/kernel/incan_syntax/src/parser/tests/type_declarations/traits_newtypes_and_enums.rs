//! Trait supertraits and adoptions, newtypes and rusttypes, interop edges, metadata keys and enums.

use super::{
    CollectionTypeId, CompileError, Declaration, InteropAdapterKind, InteropDirection, ParseCase, Receiver,
    RefusalCase, Type, ValueEnumLiteral, ValueEnumType, collections, parse_str, parse_str_err, require_class_decl,
    require_enum_decl, require_newtype_decl, require_simple_type, require_trait_decl, run_parse_cases,
    run_refusal_cases, test_failure,
};

#[test]
fn test_parse_method_trait_target_after_return_type_is_rejected() -> Result<(), Vec<CompileError>> {
    let source = r#"
type UserId = rusttype i64 with Display:
    def fmt(self, f: Formatter) -> Result[None, FmtError] for Display:
        pass
"#;
    let Err(errors) = parse_str(source) else {
        return Err(test_failure("method trait target after return type should be rejected"));
    };
    assert!(
        errors.iter().any(|err| err
            .message
            .contains("Method trait target must appear before the return type")),
        "expected focused method trait target placement diagnostic, got {errors:?}"
    );
    Ok(())
}

#[test]
fn test_parse_interop_edge_missing_via_or_try_is_error() {
    let source = r#"
type Email = rusttype RustEmailAddress:
    interop:
        from str Email.parse
"#;
    let result = parse_str(source);
    assert!(
        result.is_err(),
        "expected parser error for missing `via`/`try` in interop edge"
    );
    let errs = match result {
        Err(errs) => errs,
        Ok(_) => Vec::new(),
    };
    assert!(
        errs.iter()
            .any(|e| e.message.contains("Expected `via` or `try` in interop edge")),
        "expected missing-adapter-kind parser error, got: {errs:?}"
    );
}

#[test]
fn test_parse_interop_edge_missing_from_or_into_is_error() {
    let source = r#"
type Email = rusttype RustEmailAddress:
    interop:
        str via Email.parse
"#;
    let result = parse_str(source);
    assert!(
        result.is_err(),
        "expected parser error for missing `from`/`into` in interop edge"
    );
    let errs = match result {
        Err(errs) => errs,
        Ok(_) => Vec::new(),
    };
    assert!(
        errs.iter()
            .any(|e| e.message.contains("Expected `from` or `into` in interop edge")),
        "expected missing-direction parser error, got: {errs:?}"
    );
}

#[test]
fn duplicate_rename_and_canonical_metadata_keys_are_refused() -> Result<(), Vec<CompileError>> {
    for (metadata, key) in [
        ("renamed_from=\"email\", renamed_from=[\"address\"]", "renamed_from"),
        ("canonical=true, canonical=false", "canonical"),
        ("renamed_from { name=\"old\" }, renamed_from=\"older\"", "renamed_from"),
        ("renamed_from { name=\"old\", name=\"older\" }", "name"),
        ("renamed_from { name=\"old\", since=\"0.5\", since=\"0.6\" }", "since"),
    ] {
        let source = format!("model Account:\n  value [{metadata}]: str\n");
        let errors = parse_str_err(&source, "expected a duplicate field metadata key")?;
        assert!(
            errors[0].message.contains(&format!("Duplicate '{key}'")),
            "Unexpected error: {}",
            errors[0].message
        );
    }
    Ok(())
}

#[test]
fn test_parse_non_string_metadata_value_error() -> Result<(), Vec<CompileError>> {
    let cases = [
        ("alias=123", "alias", "string literal"),
        ("description=true", "description", "string literal"),
        ("renamed_from=true", "renamed_from", "list of string literals"),
        ("renamed_from=[1]", "renamed_from", "list of string literals"),
        ("canonical=\"false\"", "canonical", "boolean literal"),
        ("canonical=0", "canonical", "boolean literal"),
        ("renamed_from { since=\"0.6\" }", "renamed_from", "containing name"),
        ("renamed_from { name=true }", "name", "list of string literals"),
        ("renamed_from { name=\"old\", since=true }", "since", "string literal"),
    ];
    for (metadata, key, expected) in cases {
        let source = format!("model Account:\n  type_ [{metadata}]: str\n");
        let errors = parse_str_err(&source, "expected an invalid field metadata value")?;
        assert!(
            errors[0].message.contains(key),
            "Unexpected error: {}",
            errors[0].message
        );
        assert!(
            errors[0].message.contains(expected),
            "Unexpected error: {}",
            errors[0].message
        );
        assert!(
            errors[0].message.contains("type_"),
            "Unexpected error: {}",
            errors[0].message
        );
    }
    Ok(())
}

#[test]
fn trait_newtype_enum_parse_cases() {
    run_parse_cases(TRAIT_NEWTYPE_ENUM_PARSE_CASES);
}

const TRAIT_NEWTYPE_ENUM_PARSE_CASES: &[ParseCase] = &[
    ParseCase {
        name: "test_parse_trait_with_supertraits",
        source: r#"
trait DataSet[T]:
    def len(self) -> int: ...

trait BoundedDataSet[T] with DataSet[T]:
    def sorted(self) -> Self: ...

trait Combo with BoundedDataSet[int], DataSet[str]:
    def go(self) -> None: ...
"#,
        check: |_source, program| {
            assert_eq!(program.declarations.len(), 3);

            let ds = require_trait_decl(&program.declarations[0])?;
            assert_eq!(ds.name, "DataSet");
            assert!(ds.traits.is_empty());

            let bounded = require_trait_decl(&program.declarations[1])?;
            assert_eq!(bounded.name, "BoundedDataSet");
            assert_eq!(bounded.traits.len(), 1);
            assert_eq!(bounded.traits[0].node.name, "DataSet");
            assert_eq!(bounded.traits[0].node.type_args.len(), 1);
            assert_eq!(require_simple_type(&bounded.traits[0].node.type_args[0])?, "T");

            let combo = require_trait_decl(&program.declarations[2])?;
            assert_eq!(combo.name, "Combo");
            assert_eq!(combo.traits.len(), 2);
            assert_eq!(combo.traits[0].node.name, "BoundedDataSet");
            assert_eq!(combo.traits[0].node.type_args.len(), 1);
            assert_eq!(combo.traits[1].node.name, "DataSet");
            assert_eq!(combo.traits[1].node.type_args.len(), 1);
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_parenthesized_declaration_trait_adoptions",
        source: r#"
class BinaryBuffer with (
    BinaryReader,
    BinaryRead[u8],
    BinaryWrite[u8],
):
    handle: Cursor[bytes]
"#,
        check: |_source, program| {
            let class = require_class_decl(&program.declarations[0])?;
            assert_eq!(class.traits.len(), 3);
            assert_eq!(class.traits[0].node.name, "BinaryReader");
            assert_eq!(class.traits[1].node.name, "BinaryRead");
            assert_eq!(class.traits[1].node.type_args.len(), 1);
            assert_eq!(class.traits[2].node.name, "BinaryWrite");
            assert_eq!(class.traits[2].node.type_args.len(), 1);
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_newtype_with_docstring",
        source: r#"
type UserId[T] = newtype int:
    """Opaque identifier wrapper."""

    def raw(self) -> int:
        return 1
"#,
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert_eq!(nt.name, "UserId");
            assert_eq!(nt.type_params.len(), 1);
            assert_eq!(nt.docstring.as_deref(), Some("Opaque identifier wrapper."));
            assert_eq!(nt.methods.len(), 1);
            assert_eq!(nt.methods[0].node.name, "raw");
            assert!(!nt.is_rusttype);
            assert!(nt.rebindings.is_empty());
            assert!(nt.interop_edges.is_empty());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_rusttype_with_rebinding_and_interop",
        source: r#"
type Sender[T] = rusttype RustSender[T]:
    send_now = try_send

    interop:
        from str try Sender.parse
        into bytes via Sender.encode
"#,
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert!(nt.is_rusttype);
            assert_eq!(nt.rebindings.len(), 1);
            assert_eq!(nt.rebindings[0].node.name, "send_now");
            assert_eq!(nt.interop_edges.len(), 2);
            assert!(matches!(nt.interop_edges[0].node.direction, InteropDirection::From));
            assert!(matches!(nt.interop_edges[0].node.adapter_kind, InteropAdapterKind::Try));
            assert!(matches!(nt.interop_edges[1].node.direction, InteropDirection::Into));
            assert!(matches!(nt.interop_edges[1].node.adapter_kind, InteropAdapterKind::Via));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_rusttype_with_trait_adoption_method_target_and_associated_type",
        source: r#"
type UserId = rusttype i64 with Display, Debug:
    type Output for Add[int] = UserId

    def fmt(self, f: Formatter) for Display -> Result[None, FmtError]:
        pass
"#,
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert!(nt.is_rusttype);
            assert_eq!(nt.traits.len(), 2);
            assert_eq!(nt.traits[0].node.name, "Display");
            assert_eq!(nt.traits[1].node.name, "Debug");

            assert_eq!(nt.associated_types.len(), 1);
            let associated_type = &nt.associated_types[0].node;
            assert_eq!(associated_type.name, "Output");
            assert_eq!(associated_type.trait_target.node.name, "Add");
            assert_eq!(associated_type.trait_target.node.type_args.len(), 1);
            assert_eq!(
                require_simple_type(&associated_type.trait_target.node.type_args[0])?,
                "int"
            );
            assert!(matches!(associated_type.ty.node, Type::Simple(ref name) if name == "UserId"));

            assert_eq!(nt.methods.len(), 1);
            let method = &nt.methods[0].node;
            assert_eq!(method.name, "fmt");
            let Some(target) = &method.trait_target else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected method trait target".to_string(),
                    nt.methods[0].span,
                )]);
            };
            assert_eq!(target.node.name, "Display");
            assert!(target.node.type_args.is_empty());
            assert!(matches!(
                method.return_type.node,
                Type::Generic(ref name, _) if name == collections::as_str(CollectionTypeId::Result)
            ));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_rusttype_minimal",
        source: r#"
type Email = rusttype RustEmailAddress
"#,
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert!(nt.is_rusttype);
            assert!(nt.traits.is_empty());
            assert!(nt.associated_types.is_empty());
            assert!(nt.methods.is_empty());
            assert!(nt.rebindings.is_empty());
            assert!(nt.interop_edges.is_empty());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_rusttype_qualified_underlying",
        source: "type MyBin = rusttype proto_type::Binary\n",
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert!(nt.is_rusttype);
            assert!(matches!(
                &nt.underlying.node,
                Type::Qualified(segs) if segs == &vec!["proto_type".to_string(), "Binary".to_string()]
            ));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_into_try_interop_edge",
        source: r#"
type Email = rusttype RustEmailAddress:
    def try_into_str(self) -> Result[str, str]:
        ...

    interop:
        into str try Email.try_into_str
"#,
        check: |_source, program| {
            let nt = require_newtype_decl(&program.declarations[0])?;
            assert_eq!(nt.interop_edges.len(), 1);
            assert!(matches!(nt.interop_edges[0].node.direction, InteropDirection::Into));
            assert!(matches!(nt.interop_edges[0].node.adapter_kind, InteropAdapterKind::Try));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_non_identifier_alias",
        source: r#"
model Weird:
  one_ [alias="1"]: int
"#,
        check: |_source, program| {
            let model = match &program.declarations[0].node {
                Declaration::Model(m) => m,
                _ => return Err(test_failure("Expected model")),
            };
            let field = &model.fields[0].node;
            assert_eq!(field.metadata.alias.as_deref(), Some("1"));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_model_with_traits",
        source: r#"
trait Describable:
  def describe(self) -> str: ...

model User with Describable:
  name: str
"#,
        check: |_source, program| {
            assert_eq!(program.declarations.len(), 2);
            match &program.declarations[1].node {
                Declaration::Model(m) => {
                    assert_eq!(m.name, "User");
                    assert_eq!(m.traits.len(), 1);
                    assert_eq!(m.traits[0].node.name, "Describable");
                }
                _ => return Err(test_failure("Expected model")),
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_model_with_multiple_traits",
        source: r#"
trait A:
  def a(self) -> int: ...

trait B:
  def b(self) -> int: ...

model User with A, B:
  x: int
"#,
        check: |_source, program| {
            assert_eq!(program.declarations.len(), 3);
            match &program.declarations[2].node {
                Declaration::Model(m) => {
                    assert_eq!(m.name, "User");
                    assert_eq!(m.traits.len(), 2);
                    assert_eq!(m.traits[0].node.name, "A");
                    assert_eq!(m.traits[1].node.name, "B");
                }
                _ => return Err(test_failure("Expected model")),
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_model_with_generic_trait_adoption_named_from",
        source: r#"
trait From[T]:
  @classmethod
  def from(cls, value: T) -> Self: ...

model UserId with From[int]:
  value: int
"#,
        check: |_source, program| {
            match &program.declarations[1].node {
                Declaration::Model(m) => {
                    assert_eq!(m.name, "UserId");
                    assert_eq!(m.traits.len(), 1);
                    assert_eq!(m.traits[0].node.name, "From");
                    assert_eq!(m.traits[0].node.type_args.len(), 1);
                }
                _ => return Err(test_failure("Expected model")),
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_named_and_positional_enum_payloads",
        source: "enum Outcome:\n    Done(count: int, path: str)\n    Retry(int)\n    Pending\n",
        check: |_source, program| {
            let en = require_enum_decl(&program.declarations[0])?;
            assert_eq!(en.variants[0].node.field_names, ["count", "path"]);
            assert_eq!(en.variants[0].node.fields.len(), 2);
            assert!(en.variants[1].node.field_names.is_empty());
            assert_eq!(en.variants[1].node.fields.len(), 1);
            assert!(en.variants[2].node.fields.is_empty());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_value_enum_with_string_values",
        source: "enum Color(str):\n    Red = \"red\"\n    Blue = \"blue\"\n    Cyan = alias Blue\n",
        check: |_source, program| {
            let en = require_enum_decl(&program.declarations[0])?;

            assert!(matches!(
                en.value_type.as_ref().map(|ty| ty.node),
                Some(ValueEnumType::Str)
            ));
            assert_eq!(en.variants.len(), 2);
            assert_eq!(en.variant_aliases.len(), 1);
            assert_eq!(en.variants[0].node.name, "Red");
            assert!(en.variants[0].node.fields.is_empty());
            assert!(matches!(
                en.variants[0].node.value.as_ref().map(|value| &value.node),
                Some(ValueEnumLiteral::Str(value)) if value == "red"
            ));
            assert!(matches!(
                en.variants[1].node.value.as_ref().map(|value| &value.node),
                Some(ValueEnumLiteral::Str(value)) if value == "blue"
            ));
            assert_eq!(en.variant_aliases[0].node.name, "Cyan");
            assert_eq!(en.variant_aliases[0].node.target, "Blue");
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_value_enum_with_integer_values",
        source: "enum Status(int):\n    Pending = 1\n    Done = 2\n",
        check: |_source, program| {
            let en = require_enum_decl(&program.declarations[0])?;

            assert!(matches!(
                en.value_type.as_ref().map(|ty| ty.node),
                Some(ValueEnumType::Int)
            ));
            assert_eq!(en.variants.len(), 2);
            assert!(matches!(
                en.variants[0].node.value.as_ref().map(|value| &value.node),
                Some(ValueEnumLiteral::Int(value)) if value.value == 1
            ));
            assert!(matches!(
                en.variants[1].node.value.as_ref().map(|value| &value.node),
                Some(ValueEnumLiteral::Int(value)) if value.value == 2
            ));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_enum_with_trait_adoption_and_method",
        source: r#"
enum Lookup with Index[str, int]:
    Mapping
    Empty

    def __getitem__(self, key: str) -> int:
        return 0
"#,
        check: |_source, program| {
            let en = require_enum_decl(&program.declarations[0])?;

            assert_eq!(en.name, "Lookup");
            assert_eq!(en.traits.len(), 1);
            assert_eq!(en.traits[0].node.name, "Index");
            assert_eq!(en.traits[0].node.type_args.len(), 2);
            assert_eq!(require_simple_type(&en.traits[0].node.type_args[0])?, "str");
            assert_eq!(require_simple_type(&en.traits[0].node.type_args[1])?, "int");
            assert_eq!(en.variants.len(), 2);
            assert_eq!(en.methods.len(), 1);
            assert_eq!(en.methods[0].node.name, "__getitem__");
            assert_eq!(en.methods[0].node.receiver, Some(Receiver::Immutable));
            assert_eq!(en.methods[0].node.params.len(), 1);
            assert!(en.methods[0].node.body.is_some());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_value_enum_with_trait_adoption_after_value_type",
        source: r#"
enum Env(str) with From[str]:
    Dev = "development"
    Prod = "production"

    @classmethod
    def from(cls, value: str) -> Self:
        return Env.Dev
"#,
        check: |_source, program| {
            let en = require_enum_decl(&program.declarations[0])?;

            assert!(matches!(
                en.value_type.as_ref().map(|ty| ty.node),
                Some(ValueEnumType::Str)
            ));
            assert_eq!(en.traits.len(), 1);
            assert_eq!(en.traits[0].node.name, "From");
            assert_eq!(en.traits[0].node.type_args.len(), 1);
            assert_eq!(require_simple_type(&en.traits[0].node.type_args[0])?, "str");
            assert_eq!(en.variants.len(), 2);
            assert_eq!(en.methods.len(), 1);
            assert_eq!(en.methods[0].node.name, "from");
            assert_eq!(en.methods[0].node.receiver, None);
            assert_eq!(en.methods[0].node.params.len(), 1);
            assert_eq!(en.methods[0].node.decorators.len(), 1);
            Ok(())
        },
    },
    ParseCase {
        name: "test_valid_enum_still_parses",
        source: "enum Status:\n    Pending\n    Active\n    Done(str)\n",
        check: |_source, program| {
            assert_eq!(program.declarations.len(), 1);
            match &program.declarations[0].node {
                Declaration::Enum(e) => {
                    assert!(e.value_type.is_none());
                    assert_eq!(e.variants.len(), 3);
                    assert_eq!(e.variants[0].node.name, "Pending");
                    assert_eq!(e.variants[1].node.name, "Active");
                    assert_eq!(e.variants[2].node.name, "Done");
                    assert!(e.variants.iter().all(|variant| variant.node.value.is_none()));
                    assert_eq!(e.variants[2].node.fields.len(), 1);
                }
                _ => return Err(test_failure("Expected enum")),
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_newtype_still_parses_with_newtype_keyword",
        source: "type Foo = newtype Bar\n",
        check: |_source, prog| {
            assert_eq!(prog.declarations.len(), 1);
            assert!(
                matches!(prog.declarations[0].node, Declaration::Newtype(_)),
                "Expected Newtype, got: {:?}",
                prog.declarations[0].node
            );
            Ok(())
        },
    },
];

#[test]
fn trait_newtype_enum_refusal_cases() {
    run_refusal_cases(TRAIT_NEWTYPE_ENUM_REFUSAL_CASES);
}

const TRAIT_NEWTYPE_ENUM_REFUSAL_CASES: &[RefusalCase] = &[
    RefusalCase {
        name: "test_enum_payload_rejects_an_unnamed_entry_after_named_fields",
        source: "enum Outcome:\n    Done(count: int, str)\n",
        check: |source, err| {
            assert!(err[0].message.contains("Expected a named payload field"));
            assert_eq!(&source[err[0].span.start..err[0].span.end], "str");
        },
    },
    RefusalCase {
        name: "test_enum_payload_rejects_a_named_entry_after_positional_types",
        source: "enum Outcome:\n    Done(int, path: str)\n",
        check: |source, err| {
            assert!(err[0].message.contains("Cannot mix named and unnamed payload fields"));
            assert_eq!(&source[err[0].span.start..err[0].span.end], "path");
        },
    },
    RefusalCase {
        name: "test_enum_payload_rejects_a_duplicate_field_name",
        source: "enum Outcome:\n    Done(count: int, count: int)\n",
        check: |source, err| {
            assert!(err[0].message.contains("Duplicate payload field 'count'"));
            assert_eq!(err[0].span.start, source.rfind("count").map_or(0, |offset| offset));
        },
    },
    RefusalCase {
        name: "test_enum_payload_rejects_a_field_default",
        source: "enum Outcome:\n    Done(count: int = 0)\n",
        check: |_source, err| {
            assert!(
                err[0]
                    .message
                    .contains("Named enum payload fields cannot have defaults")
            );
        },
    },
    RefusalCase {
        name: "test_parse_duplicate_metadata_key_error",
        source: r#"
model Account:
  type_ [alias="a", alias="b"]: str
"#,
        check: |_source, err| {
            assert!(
                err[0].message.contains("Duplicate 'alias'"),
                "Unexpected error: {}",
                err[0].message
            );
        },
    },
    RefusalCase {
        name: "test_parse_duplicate_description_key_error",
        source: r#"
model Account:
  type_ [description="a", description="b"]: str
"#,
        check: |_source, err| {
            assert!(
                err[0].message.contains("Duplicate 'description'"),
                "Unexpected error: {}",
                err[0].message
            );
        },
    },
    RefusalCase {
        name: "test_parse_unknown_metadata_key_error",
        source: r#"
model Account:
  type_ [unknown="value"]: str
"#,
        check: |_source, err| {
            assert!(
                err[0].message.contains("Unknown field metadata key"),
                "Unexpected error: {}",
                err[0].message
            );
        },
    },
    RefusalCase {
        name: "test_enum_fat_arrow_mapping_rejected_with_hint",
        source: "enum Categories:\n    GROCERIES => Category(\"Groceries\")\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("mapped values"),
                "Expected hint about mapped values, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_enum_dotted_variant_rejected_with_hint",
        source: "enum FlowType:\n    Cash.Inflow\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("cannot contain dots"),
                "Expected hint about dots, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_enum_assigned_value_rejected_with_hint",
        source: "enum Color:\n    Red = 1\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("assigned values"),
                "Expected hint about assigned values, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_value_enum_variant_requires_explicit_value",
        source: "enum Color(str):\n    Red\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("explicit literal values"),
                "Expected hint about explicit literal values, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_value_enum_variant_payload_rejected",
        source: "enum Color(str):\n    Red(str) = \"red\"\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("cannot carry tuple or struct payloads"),
                "Expected hint about value enum payloads, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_value_enum_variant_literal_type_must_match_header",
        source: "enum Color(str):\n    Red = 1\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("Expected string literal value"),
                "Expected hint about string literal values, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_value_enum_header_type_must_be_str_or_int",
        source: "enum Color(float):\n    Red = 1\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("must be 'str' or 'int'"),
                "Expected hint about value enum backing types, got: {msg}"
            );
        },
    },
    RefusalCase {
        name: "test_enum_colon_annotation_rejected_with_hint",
        source: "enum Fields:\n    Name: str\n",
        check: |_source, err| {
            let msg = format!("{:?}", err);
            assert!(
                msg.contains("type annotations"),
                "Expected hint about type annotations, got: {msg}"
            );
        },
    },
];
