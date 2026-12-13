//! The canonical callable capability and its migration diagnostics.

/// The source declaration shared by all packages.
pub const NAME: &str = "Callable";

/// The method the checker derives from the callable's signature.
pub const METHOD_NAME: &str = "__call__";

/// The standard module that declares the capability.
pub const MODULE_PATH: &[&str] = &["std", "traits", "callable"];

/// The package that publishes the standard callable declaration. Its identity is part of the installed native
/// generation, so the compiler recognizes the declaration only from this package.
pub const PACKAGE: &str = super::stdlib::STDLIB_PRIMITIVES_LOAF;

/// Internal type constructor for the result of an open callable marker. Its sole argument is the checked callable
/// type, whose retained signature supplies the result when the enclosing function or method is instantiated.
pub const RESULT_PROJECTION: &str = "<callable-result>";

/// Return the former input count of a retired source name, for migration diagnostics only.
pub fn retired_arity(name: &str) -> Option<usize> {
    match name {
        "Callable0" => Some(0),
        "Callable1" => Some(1),
        "Callable2" => Some(2),
        _ => None,
    }
}

/// Identify the standard declaration's module path.
pub fn module_path_matches(path: &[String]) -> bool {
    path.iter().map(String::as_str).eq(MODULE_PATH.iter().copied())
}
