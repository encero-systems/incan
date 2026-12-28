//! Namespace ownership derived from the compiler's single standard-library catalog.
//!
//! A matching package name selects publication policy and the owner of capabilities checked from that package's own
//! sources, including executable units. Oven admits a reserved package name only from the selected standard tree;
//! the driver consumes that unit selection. This identity grants no authority. Installed namespace admission still
//! authenticates original checked package/generation associations.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use super::stdlib::STDLIB_NAMESPACES;

/// One ordinary standard package and the reserved top-level namespaces it may publish.
#[derive(Debug, PartialEq, Eq)]
pub struct StandardPackageNamespacePolicy {
    /// Canonical ordinary package name.
    pub package_name: &'static str,
    /// Reserved roots this package owns below `std`; compiler-only namespaces have no package issuer here.
    pub namespace_roots: Vec<&'static str>,
}

/// Compiler-pinned publication policies, projected from the module catalog without a second ownership list.
pub static STANDARD_PACKAGE_NAMESPACE_POLICIES: LazyLock<Vec<StandardPackageNamespacePolicy>> = LazyLock::new(|| {
    let mut packages = BTreeMap::<_, Vec<_>>::new();
    for namespace in STDLIB_NAMESPACES {
        if let Some(package) = namespace.package {
            packages.entry(package).or_default().push(namespace.name);
        }
    }
    packages
        .into_iter()
        .map(|(package_name, namespace_roots)| StandardPackageNamespacePolicy {
            package_name,
            namespace_roots,
        })
        .collect()
});

/// Look up publication and source-capability ownership policy by canonical package name; this grants no authority.
pub fn standard_package_namespace_policy(name: &str) -> Option<&'static StandardPackageNamespacePolicy> {
    STANDARD_PACKAGE_NAMESPACE_POLICIES
        .iter()
        .find(|policy| policy.package_name == name)
}
