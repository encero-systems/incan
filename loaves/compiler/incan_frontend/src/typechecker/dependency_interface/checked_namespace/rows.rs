//! A module's checked rows as both its fresh seal and its restore read them: the one routine that builds a consumer's
//! interface from the rows, the publication the rows carry for a library module, and the package they declare.

use super::{
    Arc, CheckedNamespaceError, CheckedNamespaceInterface, ModuleDependencyInterface, NamespacePublication, Program,
    SymbolOrigin,
};
use crate::library_publication::ModulePublication;

/// Refuse a library publication that is not whole or that belongs to another module than `module_path`.
pub(super) fn admit_publication(
    value: &ModulePublication,
    module_path: &[String],
) -> Result<(), CheckedNamespaceError> {
    value.validate().map_err(CheckedNamespaceError::Invalid)?;
    if value.module_path != module_path {
        return Err(CheckedNamespaceError::Invalid(
            "library publication belongs to another namespace".into(),
        ));
    }
    Ok(())
}

impl CheckedNamespaceInterface {
    /// Build the interface of a module its own check just sealed from its rows, by the routine [`Self::installable`]
    /// uses for a restore, and keep the rows with it for its publication.
    pub(in crate::typechecker) fn interface_from_rows(self) -> Result<Arc<ModuleDependencyInterface>, String> {
        let mut interface = self.install()?;
        interface.checked_rows = Some(Arc::new(self));
        Ok(Arc::new(interface))
    }

    /// The same rows with the library publication of the module, checked as
    /// [`Self::from_checked_with_publication`] checks it; `None` when the publication's module holds a declaration
    /// the rows cannot.
    pub fn with_publication(
        mut self,
        program: &Program,
        publication: Option<Arc<ModulePublication>>,
    ) -> Result<Option<Self>, CheckedNamespaceError> {
        let Some(value) = publication else {
            return Ok(Some(self));
        };
        admit_publication(&value, &self.module_path)?;
        if !super::declarations::supports_namespace(program, true) {
            return Ok(None);
        }
        self.publication_inputs = None;
        self.publication =
            Some(NamespacePublication::checked(value, &self.module_name).map_err(CheckedNamespaceError::Invalid)?);
        Ok(Some(self))
    }
}

impl ModuleDependencyInterface {
    /// Whether every declaration this module owns belongs to `package`, or to no package when it is `None`: what a
    /// check of the module in a build of `package` would have given them. Rows checked without a library publication
    /// name their package only through their declarations, so a restore holds them to the build's own.
    pub fn declares_only_package(&self, package: Option<&str>) -> bool {
        self.direct_member_identities
            .values()
            .all(|identity| match &identity.origin {
                SymbolOrigin::Package { library, module_path } if module_path == &self.module_path => {
                    package == Some(library.as_str())
                }
                SymbolOrigin::Module(path) if path == &self.module_path => package.is_none(),
                _ => true,
            })
    }
}
