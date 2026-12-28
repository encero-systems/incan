//! Why a unit's checking stopped, kept in the form the checker produced it.
//!
//! The build's checking is the one checking route: a build renders a stopped check as text, and a check command reports
//! it as text or as its JSON report. Source diagnostics therefore travel whole until a command renders them.

use incan_driver::diagnostics::CliDiagnosticFailure;

/// Why checking stopped: source diagnostics, kept whole, or a refusal that has only its words.
#[derive(Debug)]
pub(crate) enum CheckFailure {
    /// The checker's diagnostics, with the warnings gathered before them and the sources that render them.
    Diagnostics(Box<CliDiagnosticFailure>),
    /// A refusal without a source position.
    Refused(String),
}

impl CheckFailure {
    /// The failure as a build prints it: the diagnostics rendered for a human, or the refusal's words.
    pub(crate) fn render(&self) -> String {
        match self {
            Self::Diagnostics(failure) => failure.render_human(),
            Self::Refused(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for CheckFailure {
    /// Shows the failure as [`CheckFailure::render`] gives it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.render())
    }
}

impl From<String> for CheckFailure {
    /// A refusal that has only its words.
    fn from(message: String) -> Self {
        Self::Refused(message)
    }
}

impl From<&str> for CheckFailure {
    /// A refusal that has only its words.
    fn from(message: &str) -> Self {
        Self::Refused(message.to_owned())
    }
}

impl From<CheckFailure> for String {
    /// The failure as a build prints it.
    fn from(failure: CheckFailure) -> Self {
        failure.render()
    }
}

impl std::error::Error for CheckFailure {}
