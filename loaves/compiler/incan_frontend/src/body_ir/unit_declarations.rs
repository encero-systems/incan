//! The declarations that one lowering pass shares among the modules it lowers.

use std::sync::OnceLock;

use super::canonical_rebinding::{self, CallRebindings, CallTargets};
use super::declaration_index::{ContextIndex, DeclarationIndex, Reads};
use super::{CanonicalSymbolId, ContextModules, bir};

/// The indexes of one lowering pass: its loaded Loaves, and the source modules that it has completed.
///
/// Each module is indexed once. A module that is lowered or restored reads the shared indexes through its
/// [`SourceContext`], which names the source modules it can see.
pub struct UnitDeclarations<'a> {
    loaded: &'a [bir::BodyIrModule],
    loaded_index: OnceLock<DeclarationIndex<'a>>,
    loaded_calls: OnceLock<CallTargets<'a>>,
    sources: SourceModules<'a>,
}

/// Source modules that a pass completes one after another, each at a position that its readers name.
#[derive(Default)]
pub struct SourceModules<'a> {
    calls: CallTargets<'a>,
    index: DeclarationIndex<'a>,
    /// Modules added since a module was last lowered against these.
    unindexed: Vec<(usize, &'a bir::BodyIrModule)>,
}

/// The source modules that one module reads.
#[derive(Clone, Copy, Default)]
pub struct SourceContext<'a> {
    /// The ascending positions of its imports among the pass's source modules.
    pub imports: &'a [usize],
    /// The completed members of its import cycle.
    pub completed: Option<&'a SourceModules<'a>>,
    /// The members of its import cycle with its own position, after which it reads their declarations.
    pub following: Option<(&'a SourceModules<'a>, usize)>,
}

impl<'a> SourceModules<'a> {
    /// Add the completed module at `position`.
    pub fn add(&mut self, position: usize, module: &'a bir::BodyIrModule) {
        canonical_rebinding::add_call_targets(&mut self.calls, position, module);
        self.unindexed.push((position, module));
    }

    /// Index the declarations of the added modules. A module that is lowered reads them; a restored one does not.
    pub fn index_declarations(&mut self) {
        for (position, module) in self.unindexed.drain(..) {
            self.index.add_module(position, module);
        }
    }
}

impl<'a> SourceContext<'a> {
    /// The groups of source modules in context order, with what this context sees of each.
    fn groups<'b>(self, sources: &'b SourceModules<'b>) -> [Option<(&'b SourceModules<'b>, Reads<'b>)>; 3]
    where
        'a: 'b,
    {
        [
            Some((sources, Reads::Listed(self.imports))),
            self.completed.map(|completed| (completed, Reads::All)),
            self.following.map(|(members, own)| (members, Reads::After(own))),
        ]
    }
}

impl<'a> UnitDeclarations<'a> {
    /// Borrow the fixed dependencies of one compilation. They are indexed when a module first reads them.
    pub fn new(loaded: &'a [bir::BodyIrModule]) -> Self {
        Self {
            loaded,
            loaded_index: OnceLock::new(),
            loaded_calls: OnceLock::new(),
            sources: SourceModules::default(),
        }
    }

    /// The source modules that this pass has completed.
    pub fn sources_mut(&mut self) -> &mut SourceModules<'a> {
        &mut self.sources
    }

    /// The modules that a module is lowered against.
    pub fn context<'b>(&'b self, sources: SourceContext<'b>) -> ContextModules<'b> {
        let loaded = self.loaded_index.get_or_init(|| DeclarationIndex::of(self.loaded));
        let [imported, completed, following] = sources
            .groups(&self.sources)
            .map(|group| group.map(|(modules, reads)| (&modules.index, reads)));
        ContextModules::indexed(ContextIndex::new([
            Some((loaded, Reads::All)),
            imported,
            completed,
            following,
        ]))
    }

    /// Rebind the imported calls of a module to their current locations and return the changes.
    /// The `selected` roster of a module's imported calls can establish that none needs rewriting before any body
    /// opens.
    pub fn refresh(
        &self,
        module: &mut bir::BodyIrModule,
        sources: SourceContext<'_>,
        selected: Option<&[CanonicalSymbolId]>,
    ) -> CallRebindings {
        if let Some(targets) = selected {
            let changed = self.select(sources, targets);
            canonical_rebinding::apply_module_call_rebindings(module, &changed);
            return changed;
        }
        canonical_rebinding::refresh_calls(module, |previous| self.displaced(sources, previous))
    }

    /// Resolve a module's imported call locators from its declaration context alone.
    pub fn select(&self, sources: SourceContext<'_>, targets: &[CanonicalSymbolId]) -> CallRebindings {
        targets
            .iter()
            .filter_map(|previous| Some((previous.clone(), self.displaced(sources, previous)?.clone())))
            .collect()
    }

    /// The current location of an imported call's callable, when its recorded one is gone.
    fn displaced<'b>(
        &'b self,
        sources: SourceContext<'b>,
        previous: &CanonicalSymbolId,
    ) -> Option<&'b CanonicalSymbolId> {
        let loaded = self.loaded_calls.get_or_init(|| {
            let mut targets = CallTargets::new();
            for (position, module) in self.loaded.iter().enumerate() {
                canonical_rebinding::add_call_targets(&mut targets, position, module);
            }
            targets
        });
        let groups = sources.groups(&self.sources);
        let groups = groups.iter().flatten().map(|&(modules, reads)| (&modules.calls, reads));
        let candidates = std::iter::once((loaded, Reads::All))
            .chain(groups)
            .filter_map(|(calls, reads)| Some((calls.get(previous.declaration_name.as_str())?, reads)))
            .flat_map(|(named, reads)| {
                named
                    .iter()
                    .filter_map(move |&(position, target)| reads.sees(position).then_some(target))
            })
            .collect::<Vec<_>>();
        canonical_rebinding::displaced_call_target(previous, &candidates)
    }
}
