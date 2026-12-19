//! The Body IR modules one module is lowered against, borrowed where their owners keep them.

use incan_semantics_core::body_ir as bir;

use super::seed_facts::SeedFacts;

/// Every module of a [`ContextModules`] view in order: the loaded modules, then the borrowed ones.
pub type ContextModulesIter<'a> = std::iter::Chain<
    std::slice::Iter<'a, bir::BodyIrModule>,
    std::iter::Copied<std::slice::Iter<'a, &'a bir::BodyIrModule>>,
>;

/// The Body IR modules a module is lowered against: a run of modules kept together, then modules kept elsewhere.
///
/// A compilation lowers each source component against the same dependency Loaves and against the source modules the
/// component imports. The view reads both where they are kept, so a component never copies the context it reads.
#[derive(Clone, Copy, Default)]
pub struct ContextModules<'a> {
    loaded: &'a [bir::BodyIrModule],
    borrowed: &'a [&'a bir::BodyIrModule],
    seed_facts: Option<&'a SeedFacts<'a>>,
}

impl<'a> ContextModules<'a> {
    /// View `loaded` followed by `borrowed`.
    pub fn new(loaded: &'a [bir::BodyIrModule], borrowed: &'a [&'a bir::BodyIrModule]) -> Self {
        Self {
            loaded,
            borrowed,
            seed_facts: None,
        }
    }

    /// Reuse the unit owner's loaded roster index and admit the authored modules visible to this component.
    pub(super) fn with_dependency_index(
        loaded: &'a [bir::BodyIrModule],
        seed_facts: &'a SeedFacts<'a>,
        borrowed: &'a [&'a bir::BodyIrModule],
    ) -> Self {
        Self {
            loaded,
            borrowed,
            seed_facts: Some(seed_facts),
        }
    }

    /// The loaded roster's reusable fact index, if the caller owns a tracked lowering pass.
    pub(super) fn dependency_facts(&self) -> Option<&'a SeedFacts<'a>> {
        self.seed_facts
    }

    /// The source modules selected by this component and any already checked cycle peers.
    pub(super) fn borrowed(&self) -> &'a [&'a bir::BodyIrModule] {
        self.borrowed
    }

    /// Every module in order: the loaded modules, then the borrowed ones.
    pub fn iter(self) -> ContextModulesIter<'a> {
        self.loaded.iter().chain(self.borrowed.iter().copied())
    }
}

impl<'a> IntoIterator for ContextModules<'a> {
    type Item = &'a bir::BodyIrModule;
    type IntoIter = ContextModulesIter<'a>;

    /// Iterate the loaded modules, then the borrowed ones, as `iter` does.
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> From<&'a [bir::BodyIrModule]> for ContextModules<'a> {
    /// View a run of loaded modules with nothing borrowed.
    fn from(loaded: &'a [bir::BodyIrModule]) -> Self {
        Self::new(loaded, &[])
    }
}

impl<'a> From<&'a Vec<bir::BodyIrModule>> for ContextModules<'a> {
    /// View a vector's modules as the loaded run, with nothing borrowed.
    fn from(loaded: &'a Vec<bir::BodyIrModule>) -> Self {
        Self::from(loaded.as_slice())
    }
}

impl<'a, const N: usize> From<&'a [bir::BodyIrModule; N]> for ContextModules<'a> {
    /// View an array's modules as the loaded run, with nothing borrowed.
    fn from(loaded: &'a [bir::BodyIrModule; N]) -> Self {
        Self::from(loaded.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextModules, bir};

    fn module(name: &str) -> bir::BodyIrModule {
        bir::BodyIrModule::declarations_only(name.to_string())
    }

    #[test]
    fn a_view_reads_its_modules_in_place_and_in_order() {
        let loaded = vec![module("dependency")];
        let imported = module("imported");
        let built = module("built");
        let borrowed = [&imported, &built];
        let context = ContextModules::new(&loaded, &borrowed);

        let read = context.iter().collect::<Vec<_>>();

        assert_eq!(read.len(), 3);
        assert!(std::ptr::eq(read[0], &loaded[0]));
        assert!(std::ptr::eq(read[1], &imported));
        assert!(std::ptr::eq(read[2], &built));
    }
}
