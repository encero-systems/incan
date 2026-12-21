//! The Body IR modules one module is lowered against, borrowed where their owners keep them.

use incan_semantics_core::body_ir as bir;

use super::declaration_index::{ContextIndex, DeclarationIndex};

/// The Body IR modules a module is lowered against: a run of modules kept together, then modules kept elsewhere.
///
/// A compilation lowers each source component against the same dependency Loaves and against the source modules the
/// component imports. The view reads both where they are kept, so a component never copies the context it reads. A
/// lowering pass supplies a view of its shared indexes instead ([`super::UnitDeclarations`]).
#[derive(Clone, Copy, Default)]
pub struct ContextModules<'a> {
    loaded: &'a [bir::BodyIrModule],
    borrowed: &'a [&'a bir::BodyIrModule],
    index: Option<ContextIndex<'a>>,
}

impl<'a> ContextModules<'a> {
    /// View `loaded` followed by `borrowed`.
    pub fn new(loaded: &'a [bir::BodyIrModule], borrowed: &'a [&'a bir::BodyIrModule]) -> Self {
        Self {
            loaded,
            borrowed,
            index: None,
        }
    }

    /// View the modules that a lowering pass has indexed.
    pub(super) fn indexed(index: ContextIndex<'a>) -> Self {
        Self {
            index: Some(index),
            ..Self::default()
        }
    }

    /// Index the modules of a view that no lowering pass has indexed. [`Self::declarations`] reads the result.
    pub(super) fn unshared_index(self) -> Option<DeclarationIndex<'a>> {
        self.index.is_none().then(|| DeclarationIndex::of(self.iter()))
    }

    /// The declarations of these modules, from the shared indexes or else from `unshared`.
    pub(super) fn declarations(self, unshared: Option<&'a DeclarationIndex<'a>>) -> ContextIndex<'a> {
        self.index
            .or_else(|| unshared.map(ContextIndex::all))
            .unwrap_or_default()
    }

    /// Every module in order: the loaded modules, then the borrowed ones.
    pub fn iter(self) -> impl Iterator<Item = &'a bir::BodyIrModule> {
        self.loaded
            .iter()
            .chain(self.borrowed.iter().copied())
            .chain(self.index.unwrap_or_default().modules())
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
