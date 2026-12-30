//! A value enum that derives Display reaches the native route: it displays its value there, so the derive needs no
//! native implementation.

use super::checked_seed;
use crate::ast;
use crate::body_ir::has_direct_native_enum_derives;

#[test]
fn a_value_enum_deriving_display_is_planned_on_the_native_route() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "@derive(Display)\nenum Tagged(str):\n    One = \"one\"\n    Two = \"two\"\n\n",
        "@derive(Display)\nenum Plain:\n    Up\n    Down\n",
    );
    let (program, facts, _) = checked_seed(source)?;
    let enums: Vec<&ast::EnumDecl> = program
        .declarations
        .iter()
        .filter_map(|declaration| match &declaration.node {
            ast::Declaration::Enum(value) => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(enums.len(), 2);
    for value in enums {
        assert!(has_direct_native_enum_derives(value, &facts), "{}", value.name);
    }
    Ok(())
}
