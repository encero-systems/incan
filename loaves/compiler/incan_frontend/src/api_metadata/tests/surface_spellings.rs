//! The written spelling of a return or alias target type is presentation: it changes what is displayed and nothing
//! the checker or the dependency interface decides with.

use super::{ApiDeclaration, CheckedApiMetadata, TypeChecker, collect_checked_api_metadata, lexer, parser};
use crate::checked_document::api_markdown::{
    api_type_alias_markdown, format_api_function_signature, format_api_method_signature,
};

const THROUGH_ALIASES: &str = "pub type Count = int\n\npub type Total = Count\n\npub def counted(value: Count) -> Type[Count]:\n    return int\n\npub model Tally:\n    pub n: int\n\n    def total(self) -> Count:\n        return self.n\n";
const DIRECT: &str = "pub type Count = int\n\npub type Total = int\n\npub def counted(value: Count) -> Type[int]:\n    return int\n\npub model Tally:\n    pub n: int\n\n    def total(self) -> int:\n        return self.n\n";

/// The checked API metadata of one module named `tally`.
fn metadata(source: &str) -> Result<CheckedApiMetadata, String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("tally".to_string()));
    checker.set_current_module_path(Some(vec!["tally".to_string()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(collect_checked_api_metadata(
        &program,
        &checker,
        vec!["tally".to_string()],
    ))
}

/// The function, the model method and the second alias of the fixture, in that order.
fn declarations(
    metadata: &CheckedApiMetadata,
) -> Result<
    (
        &super::super::ApiFunction,
        &super::super::ApiMethod,
        &super::super::ApiTypeAlias,
    ),
    String,
> {
    let mut function = None;
    let mut method = None;
    let mut alias = None;
    for declaration in &metadata.declarations {
        match declaration {
            ApiDeclaration::Function(item) if item.name == "counted" => function = Some(item),
            ApiDeclaration::Model(item) if item.name == "Tally" => {
                method = item.methods.iter().find(|candidate| candidate.name == "total");
            }
            ApiDeclaration::TypeAlias(item) if item.name == "Total" => alias = Some(item),
            _ => {}
        }
    }
    Ok((
        function.ok_or("missing function")?,
        method.ok_or("missing method")?,
        alias.ok_or("missing alias")?,
    ))
}

/// Two spellings of one type check, export and key alike; only the displayed signature keeps the alias.
#[test]
fn a_written_alias_spelling_is_presentation_only() -> Result<(), String> {
    let aliased = metadata(THROUGH_ALIASES)?;
    let direct = metadata(DIRECT)?;
    let (function, method, alias) = declarations(&aliased)?;
    let (plain_function, plain_method, plain_alias) = declarations(&direct)?;

    assert_eq!(function.return_type, plain_function.return_type);
    assert_eq!(method.return_type, plain_method.return_type);
    assert_eq!(alias.type_alias, plain_alias.type_alias);
    assert_eq!(function.return_surface_type_name.as_deref(), Some("Type[Count]"));
    assert_eq!(method.return_surface_type_name.as_deref(), Some("Count"));
    assert_eq!(alias.target_surface_type_name.as_deref(), Some("Count"));
    assert_eq!(plain_function.return_surface_type_name, None);
    assert_eq!(plain_method.return_surface_type_name, None);
    assert_eq!(plain_alias.target_surface_type_name, None);

    // Clearing the presentation leaves the same declaration apart from source positions.
    let mut stripped = function.clone();
    stripped.return_surface_type_name = None;
    stripped.anchor = plain_function.anchor.clone();
    assert_eq!(&stripped, plain_function);

    // The dependency interface never decides with the spelling: both selectors are noncanonical.
    for selector in [
        [0x3d, 0xc8, 0x21, 0x69, 0x55, 0x71],
        [0xb9, 0x20, 0xe3, 0x7e, 0x0f, 0xfb],
    ] {
        assert!(!internal_models_native::namespace_field_is_canonical(&selector));
    }

    assert!(format_api_function_signature(function).ends_with("-> Type[Count]"));
    assert!(!format_api_function_signature(plain_function).contains("Count]"));
    assert!(format_api_method_signature("Tally", method).ends_with("-> Count"));
    assert!(api_type_alias_markdown(alias).contains("pub type Total = Count"));
    Ok(())
}
