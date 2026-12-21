//! Settle installed source facade members against their selected dependency modules.

use super::{Arc, HashMap, ImportPath, SymbolKind, TypeChecker};
use std::collections::BTreeSet;

type MemberKey = (String, String);

/// The installed declarations provide physical symbols. Routes only distinguish another source member from a
/// terminal value already admitted under the selected provider.
enum Route {
    Member(MemberKey),
    Terminal(Option<Arc<SymbolKind>>),
}

/// A live facade edge and the exact external route it can name if the source chain has no materialized symbol.
struct PendingRoute {
    key: MemberKey,
    external: Option<(ImportPath, String)>,
}

impl TypeChecker {
    /// Settle each missing facade once after its provider closure is installed. Publish successful materializations
    /// under the existing facade keys; an unresolved link keeps its provenance for checked name resolution.
    pub(super) fn refresh_installed_dependency_reexports(&mut self) {
        let mut pending = BTreeSet::new();
        for (module, links) in &self.dependency_member_reexports {
            let installed = self.dependency_member_symbols.get(module);
            for name in links.keys() {
                if installed.is_none_or(|members| !members.contains_key(name)) {
                    pending.insert((module.clone(), name.clone()));
                }
            }
        }
        let mut settled = HashMap::new();
        while let Some(first) = pending.pop_first() {
            let mut active = vec![PendingRoute {
                key: first,
                external: None,
            }];
            let mut terminal = loop {
                let Some(current) = active.last_mut() else { break None };
                let Some((path, member)) = self
                    .dependency_member_reexports
                    .get(&current.key.0)
                    .and_then(|links| links.get(&current.key.1))
                    .map(|link| (link.target_module.clone(), link.target_name.clone()))
                else {
                    break None;
                };
                let route = self.installed_reexport_route(&current.key.0, &path, &member, &mut settled);
                current.external = Some((path, member));
                match route {
                    Route::Terminal(symbol) => break symbol,
                    Route::Member(next) if pending.remove(&next) => {
                        active.push(PendingRoute {
                            key: next,
                            external: None,
                        });
                    }
                    Route::Member(_) => break None,
                }
            };
            for PendingRoute { key, external } in active.into_iter().rev() {
                if terminal.is_none()
                    && let Some((path, member)) = external
                {
                    terminal = self.external_dependency_reexport_symbol(&path, &member).map(Arc::new);
                }
                settled.insert(key, terminal.clone());
            }
        }
        let mut settled = settled.into_iter().collect::<Vec<_>>();
        settled.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        for ((module, member), symbol) in settled {
            if let Some(symbol) = symbol
                && self
                    .dependency_member_symbols
                    .get(&module)
                    .is_none_or(|members| !members.contains_key(&member))
            {
                Arc::make_mut(self.dependency_member_symbols.entry(module).or_default())
                    .insert(member, symbol.as_ref().clone());
            }
        }
    }

    /// Select a source target exactly as ordinary member lookup selects its module. An already checked declaration
    /// remains the terminal even if the same name also has a facade link.
    fn installed_reexport_route(
        &self,
        base: &str,
        path: &ImportPath,
        member: &str,
        settled: &mut HashMap<MemberKey, Option<Arc<SymbolKind>>>,
    ) -> Route {
        let base_module_path = self.dependency_module_path_segments.get(base).map(Vec::as_slice);
        let fallback = [base.to_owned()];
        let base_module_path = base_module_path.unwrap_or(&fallback);
        let Some((module, members)) =
            self.dependency_module_key_and_entry(base_module_path, path, &self.dependency_member_symbols)
        else {
            return Route::Terminal(None);
        };
        let key = (module.to_owned(), member.to_owned());
        if let Some(symbol) = settled.get(&key) {
            return Route::Terminal(symbol.clone());
        }
        if let Some(symbol) = members.get(member) {
            let symbol = Arc::new(symbol.clone());
            settled.insert(key, Some(Arc::clone(&symbol)));
            return Route::Terminal(Some(symbol));
        }
        Route::Member(key)
    }
}
