//! A checked carrier has the same declaration name in API validation and in the inspection report.

use incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX;

use super::{ApiDeclaration, TypeChecker, TypeRef, collect_checked_api_metadata, lexer, parser};
use crate::api_metadata::{present_checked_api_type_names, validate_checked_api_docstrings};
use crate::library_manifest::VisitTypeRefs;

/// Check nominal leaves at generic depth, a true disagreement, and the same leaves in reader-facing metadata.
#[test]
fn api_docstrings_and_inspection_use_checked_declaration_names() -> Result<(), String> {
    let source = r#"
import labels
from labels import Label as LocalLabel

pub const EMPTY: Option[labels.Label] = None

pub type CandidateLabel = labels.Label

@requires(label: labels.Label)
pub trait KeepsLabel:
    def label(self) -> labels.Label

pub trait Carries[T]:
    def item(self) -> T

pub trait CarriesLabel with Carries[labels.Label]:
    def label(self) -> labels.Label

pub def open_label[T with Carries[labels.Label]](value: labels.Label, _owner: T) -> labels.Label:
    return value

pub def nested(values: list[Option[labels.Label]]) -> list[Option[labels.Label]]:
    return values

pub def imported_as(value: LocalLabel) -> LocalLabel:
    return value

pub model Reader:
    pub value: labels.Label

    pub def matching(self, value: labels.Label) -> Option[labels.Label]:
        """Return the label.

        Returns:
            Option[Label]: The label.
        """
        return Some(value)

    pub def different(self, value: labels.Label) -> List[labels.Label]:
        """Return the labels.

        Returns:
            List[str]: The labels.
        """
        return [value]
"#;
    let labels = parse("pub type Label = newtype str\n")?;
    let program = parse(source)?;
    let mut checker = TypeChecker::new();
    checker.import_module(&labels, "labels");
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    let checked = checker.type_info();
    let mut api = collect_checked_api_metadata(&program, &checker, vec!["reader".to_owned()]);
    let diagnostics = validate_checked_api_docstrings(std::slice::from_ref(&api), |_| Ok::<_, String>(checked))?;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0].error.message,
        "API docstring drift for `different`: documented return type `List[str]` does not match checked return type `List[Label]`"
    );

    let reader = reader_model(&api)?;
    let field_type = &reader.fields.first().ok_or("missing value field")?.ty;
    assert!(matches!(field_type, TypeRef::Named { name, .. } if name.starts_with(NOMINAL_CARRIER_KEY_PREFIX)));

    present_checked_api_type_names(&mut api, checked);
    api.visit_type_refs(&mut |ty| {
        assert_ne!(*ty, TypeRef::Unknown, "a checked source annotation lost its type");
    });
    let reader = reader_model(&api)?;
    let label = TypeRef::Named {
        name: "Label".into(),
        origin: None,
    };
    assert_eq!(reader.fields.first().ok_or("missing value field")?.ty, label);
    let method = reader
        .methods
        .iter()
        .find(|method| method.name == "matching")
        .ok_or("missing matching method")?;
    assert_eq!(method.params.first().ok_or("missing value parameter")?.ty, label);
    assert!(
        matches!(&method.return_type, TypeRef::Applied { args, .. } if args.as_slice() == std::slice::from_ref(&label)),
        "{:?}",
        method.return_type
    );
    for name in ["open_label", "imported_as"] {
        let function = api
            .declarations
            .iter()
            .find_map(|declaration| match declaration {
                ApiDeclaration::Function(function) if function.name == name => Some(function),
                _ => None,
            })
            .ok_or_else(|| format!("missing function {name}"))?;
        assert_eq!(function.params.first().ok_or("missing value parameter")?.ty, label);
        assert_eq!(function.return_type, label);
    }
    Ok(())
}

/// Parse ordinary source for the module-import checker path.
fn parse(source: &str) -> Result<crate::ast::Program, String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
}

/// Select the public model whose structural type leaves are being inspected.
fn reader_model(api: &super::CheckedApiMetadata) -> Result<&super::super::ApiModel, String> {
    api.declarations
        .iter()
        .find_map(|declaration| match declaration {
            ApiDeclaration::Model(model) if model.name == "Reader" => Some(model),
            _ => None,
        })
        .ok_or_else(|| "missing Reader model".to_owned())
}
