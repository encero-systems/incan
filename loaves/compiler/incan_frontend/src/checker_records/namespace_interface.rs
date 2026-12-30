//! The admitted declaration surface of a selected namespace, which its consumers read against the session's Loaves.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::library_publication::ModulePublication;
use crate::loaf_index::LoafIndex;
use crate::typechecker::{CheckedNamespaceInterface, ModuleDependencyInterface, TypeCheckInfo};
use incan_semantics_core::CanonicalSymbolId;

/// The module identity is needed to select a namespace. Its checked declaration tables are only needed
/// when a source module imports it. The compiler adapter owns the authenticated encoding in between.
///
/// A stored namespace can name package declarations by path, which only the session's Loaves resolve. Every consumer
/// that reads its declarations therefore passes those Loaves, and the adapter decodes the namespace once for all of
/// them: a restored namespace is whole, or it is not used.
pub trait GraphNamespaceInterface: std::fmt::Debug + Send + Sync {
    /// True when the checked root belongs to this collected module, including synthetic module paths.
    fn belongs_to(&self, name: &str, path: &[String]) -> bool;

    /// Restore the declarations against `loaves` without installing them, so a namespace no checker reads is known to
    /// be whole before lowering or publication reads it. A namespace checked in this process is whole already.
    fn restore(&self, _: &Arc<LoafIndex>) -> Result<(), String> {
        Ok(())
    }

    /// Materialize and validate all declarations before another checker observes their lookup tables.
    fn installable(&self, loaves: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String>;

    /// The Loaf interfaces the installed declarations were resolved against; empty when none was needed or none yet.
    fn package_interfaces(&self) -> crate::package_paths::PackageInterfaces {
        Vec::new()
    }

    /// Materialize a library contribution only when library publication consumes the admitted namespace.
    fn publication(&self, loaves: &Arc<LoafIndex>) -> Result<Option<Arc<ModulePublication>>, String>;

    /// Derive a contribution from retained admitted declaration facts only when the library consumer needs it.
    /// Suppliers without the new source facts return absence and retain the established rebuild refusal.
    fn derive_publication(
        &self,
        loaves: &Arc<LoafIndex>,
        program: &crate::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<CheckedNamespaceInterface>, String>;

    /// Supply only the declaring nominal-name scope needed by library API documentation.
    fn publication_type_info(&self, loaves: &Arc<LoafIndex>) -> Result<Option<Arc<TypeCheckInfo>>, String>;

    /// Project the checked member authorities only when retained generic requests need them.
    fn lowering_member_owners(&self, loaves: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String>;
}

/// A namespace checked in this process is already whole: it names no package declaration by path.
impl GraphNamespaceInterface for CheckedNamespaceInterface {
    fn belongs_to(&self, name: &str, path: &[String]) -> bool {
        self.module_name() == name && self.module_path() == path
    }

    fn installable(&self, _: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.installable().map_err(String::from)
    }

    /// Lend the same source-owned contribution as the namespace's typed record.
    fn publication(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<ModulePublication>>, String> {
        Ok(self.publication())
    }

    /// Project the library view without entering the checker again.
    fn derive_publication(
        &self,
        loaves: &Arc<LoafIndex>,
        program: &crate::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<CheckedNamespaceInterface>, String> {
        self.with_derived_publication(loaves, program, package, registry_path, published_path)
    }

    /// Supply the retained nominal names without reconstructing expression-checking facts.
    fn publication_type_info(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<TypeCheckInfo>>, String> {
        Ok(self.publication_type_info())
    }

    fn lowering_member_owners(&self, _: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        Ok(self.lowering_member_owners())
    }
}
