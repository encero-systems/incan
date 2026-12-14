//! Render the caller's public result from the Rust identity of the checked callee return.

use incan_lang::interop::split_top_level_rust_args;

use crate::rust_caller::SUPPORT_CRATE;

/// One public success type and, for a declared Result, its unchanged native domain error.
pub(crate) struct CallResult<'a> {
    success: &'a str,
    domain: Option<&'a str>,
}

impl<'a> CallResult<'a> {
    /// Split the pinned native Result spelling without confusing nested type arguments with its two slots.
    pub(crate) fn new(result: &'a str) -> Self {
        if let Some((head, arguments)) = result.strip_suffix('>').and_then(|ty| ty.split_once('<'))
            && matches!(
                head.trim_start_matches("::"),
                "std::result::Result" | "core::result::Result"
            )
            && let [success, domain] = split_top_level_rust_args(arguments).as_slice()
        {
            return Self {
                success,
                domain: Some(domain),
            };
        }
        Self {
            success: result,
            domain: None,
        }
    }

    /// Return the success and optional authored domain slots for caller ABI metadata.
    pub(crate) fn slots(&self) -> (&'a str, Option<&'a str>) {
        (self.success, self.domain)
    }

    /// Name the public result, retaining the checked result lifetime when the domain payload borrows.
    pub(crate) fn signature(&self, error_module: &str) -> String {
        let error = if let Some(domain) = self.domain {
            let lifetime = error_lifetime(domain);
            format!("{error_module}::CallError{lifetime}")
        } else {
            format!("::{SUPPORT_CRATE}::errors::caller::CallerError")
        };
        format!("::core::result::Result<{}, {error}>", self.success)
    }

    /// Flatten the runtime's containment result after it has left the panic scope.
    pub(crate) fn body(&self, call: &str, error_module: &str) -> String {
        if self.domain.is_some() {
            format!("{call}?.map_err({error_module}::CallError::Domain)")
        } else {
            call.to_owned()
        }
    }

    /// Generate one named enum for the export, including Error support for domain types without Debug or Display.
    pub(crate) fn error_declaration(&self, public_path: &str) -> Option<String> {
        let domain = self.domain?;
        let lifetime = error_lifetime(domain);
        let boundary = format!("::{SUPPORT_CRATE}::errors::caller::CallerError");
        let domain_message = format!("{public_path}: Incan domain error");
        Some(format!(
            r#"
/// A checked domain or runtime-boundary error from the associated Incan export.
pub enum CallError{lifetime} {{
    /// The error value returned by the Incan function.
    Domain({domain}),
    /// A failure of the caller boundary.
    Boundary({boundary}),
}}
impl{lifetime} ::core::convert::From<{boundary}> for CallError{lifetime} {{
    /// Wrap a caller failure so the projected function can propagate it.
    fn from(error: {boundary}) -> Self {{
        Self::Boundary(error)
    }}
}}
impl ::core::fmt::Debug for CallError{lifetime} {{
    /// Describe the error without requiring formatting traits on the Incan domain type.
    fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{
        match self {{
            Self::Domain(_) => formatter.write_str({domain_message:?}),
            Self::Boundary(error) => ::core::fmt::Debug::fmt(error, formatter),
        }}
    }}
}}
impl ::core::fmt::Display for CallError{lifetime} {{
    /// Describe the error without requiring formatting traits on the Incan domain type.
    fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{
        match self {{
            Self::Domain(_) => formatter.write_str({domain_message:?}),
            Self::Boundary(error) => ::core::fmt::Display::fmt(error, formatter),
        }}
    }}
}}
impl ::std::error::Error for CallError{lifetime} {{
    /// Expose the underlying caller failure when one is present.
    fn source(&self) -> ::core::option::Option<&(dyn ::std::error::Error + 'static)> {{
        match self {{
            Self::Domain(_) => ::core::option::Option::None,
            Self::Boundary(error) => ::core::option::Option::Some(error),
        }}
    }}
}}
"#
        ))
    }
}

/// Bind only lifetimes retained by the domain error itself.
fn error_lifetime(domain: &str) -> &'static str {
    if domain.contains("'caller ") { "<'caller>" } else { "" }
}
