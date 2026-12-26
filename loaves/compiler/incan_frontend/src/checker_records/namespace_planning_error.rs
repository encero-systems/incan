//! Refusals at the checked namespace planning and executable-scope boundary.

use incan_semantics_core::executable_representation::ExecutableRepresentationError;
use internal_models_native::namespace_layout_records::NamespaceLayoutAdmissionError;

/// Why an independently selected namespace input could not supply its checked facts.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NamespacePlanningError {
    /// An encoded companion, retained frame, or store snapshot could not be admitted.
    #[error("{0}")]
    Admission(String),
    /// The encoded record uses a version this reader does not support.
    #[error("{0}")]
    Version(String),
    /// The admitted record belongs to a different namespace or frame owner.
    #[error("{0}")]
    Owner(String),
    /// The selected data does not restore to the required checked planning facts.
    #[error("{0}")]
    Projection(String),
    /// The selected scope has no live binding in the pinned snapshot or exchange.
    #[error("selected executable scope is missing")]
    MissingScope,
    /// A package path the selected value names refers to no current declaration, or to more than one: the value is not
    /// read, and its module is checked again.
    #[error("{0}")]
    PackagePath(crate::package_paths::PackagePathRefusal),
}

impl From<ExecutableRepresentationError> for NamespacePlanningError {
    /// Keep a version refusal distinct from invalid declaration data.
    fn from(error: ExecutableRepresentationError) -> Self {
        match error {
            ExecutableRepresentationError::UnsupportedVersion { .. } => Self::Version(error.to_string()),
            _ => Self::Projection(error.to_string()),
        }
    }
}

impl From<NamespaceLayoutAdmissionError> for NamespacePlanningError {
    /// Preserve the companion format's distinction between admission and ownership.
    fn from(error: NamespaceLayoutAdmissionError) -> Self {
        match error {
            NamespaceLayoutAdmissionError::Admission(detail) => Self::Admission(detail),
            NamespaceLayoutAdmissionError::Owner => Self::Owner(error.to_string()),
        }
    }
}

impl From<internal_models::ExecutableScopeFault> for NamespacePlanningError {
    /// Keep a missing snapshot binding distinct from a refused frame or invalid projection.
    fn from(error: internal_models::ExecutableScopeFault) -> Self {
        use internal_models::ExecutableScopeFault;
        match error {
            ExecutableScopeFault::Missing => Self::MissingScope,
            ExecutableScopeFault::Admission(detail) => Self::Admission(detail),
            ExecutableScopeFault::Projection(detail) => Self::Projection(detail),
            ExecutableScopeFault::Owner(detail) => Self::Owner(detail),
        }
    }
}

impl From<NamespacePlanningError> for String {
    /// Render a typed refusal at a consumer that produces diagnostic text.
    fn from(error: NamespacePlanningError) -> Self {
        error.to_string()
    }
}
