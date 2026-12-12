//! Exports a decoded symbol alongside the enum declared by the authority Loaf.

pub use incan_authority::SymbolNamespace;

/// The decoded declaration's namespace.
pub struct Selected {
    /// The namespace named by the input.
    pub namespace: SymbolNamespace,
}

/// Decode the fixture's two declaration kinds or report that the spelling is absent.
pub fn decode_incan_symbol_identity(value: &str) -> Result<Option<Selected>, String> {
    let namespace = match value {
        "member" => SymbolNamespace::Member,
        "module" => SymbolNamespace::Module,
        _ => return Ok(None),
    };
    Ok(Some(Selected { namespace }))
}

/// Accept the defining enum in a callable signature as well as a field.
pub fn is_member_namespace(namespace: SymbolNamespace) -> bool {
    namespace == SymbolNamespace::Member
}
