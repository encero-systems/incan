//! The editor's Loaf index (`incan.editor-loaves/1`): the public modules and members of every Loaf a program's
//! compilation reaches, from which the editor completes and hovers `from pub::…` and `from std.…` imports.
//!
//! The compiler produces it from the program's Loaf index; the editor reads it without the compiler. Every list is in
//! key, path or name order, and `digest` is the one the program's editor documents name, so the editor asks again only
//! when a document names another digest.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// The schema every editor Loaf index names.
pub const EDITOR_LOAVES_SCHEMA: &str = "incan.editor-loaves/1";

/// How the editor presents a Loaf member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    /// A public module.
    Module,
    /// A function, a partial, or an alias that projects one.
    Function,
    /// A model, class or newtype.
    Class,
    /// A trait.
    Interface,
    /// An enum.
    Enum,
    /// A type alias.
    TypeParameter,
    /// A const or static.
    Constant,
    /// An alias, or a public name more than one module declares.
    Reference,
}

/// One name a Loaf module offers to an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoafMember {
    /// The name an import spells.
    pub name: String,
    /// How it is presented.
    pub kind: MemberKind,
    /// The completion detail: where it is declared, or the modules an ambiguous name could mean.
    pub detail: String,
    /// The checked public API markdown a hover shows, when the member is a declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

/// One public module of a Loaf and the declarations an import of it can name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoafModule {
    /// The module's path below the Loaf's binding root.
    pub path: Vec<String>,
    /// Its public declarations, by name.
    pub members: Vec<LoafMember>,
}

/// One Loaf a program reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorLoaf {
    /// The key the program indexes it by: its dependency key, or the standard package's name.
    pub key: String,
    /// The Loaf's package name.
    pub name: String,
    /// The Loaf's exact version.
    pub version: String,
    /// The `std` roots a standard package owns; empty for a dependency.
    pub standard_roots: Vec<String>,
    /// The path its public modules are bound under: `["pub", key]`, or `["std"]` for a standard package.
    pub binding_root: Vec<String>,
    /// Every public module, by path.
    pub modules: Vec<LoafModule>,
    /// The flat exports an import of the Loaf's root names, by name.
    pub flat_exports: Vec<LoafMember>,
}

/// The Loaves of one program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorLoaves {
    /// Always [`EDITOR_LOAVES_SCHEMA`].
    pub schema: String,
    /// The identity of the program's Loaf closure, as its editor documents name it.
    pub digest: String,
    /// Every Loaf, by key.
    pub loaves: Vec<EditorLoaf>,
}

impl EditorLoaves {
    /// The Loaf owning a module path (`["pub", key, ..]` or `["std", root, ..]`).
    pub fn owner_of(&self, module: &[String]) -> Option<&EditorLoaf> {
        self.loaves.iter().find(|loaf| loaf.owns(module))
    }

    /// The dependency keys a `pub::` import can name.
    pub fn dependency_keys(&self) -> BTreeSet<String> {
        self.loaves
            .iter()
            .filter(|loaf| loaf.standard_roots.is_empty())
            .map(|loaf| loaf.key.clone())
            .collect()
    }

    /// The `std` roots a `std.` import can name.
    pub fn standard_roots(&self) -> BTreeSet<String> {
        self.loaves
            .iter()
            .flat_map(|loaf| loaf.standard_roots.iter().cloned())
            .collect()
    }
}

impl EditorLoaf {
    /// Whether this Loaf owns a module path.
    pub fn owns(&self, module: &[String]) -> bool {
        match module {
            [root, name, ..] if self.standard_roots.is_empty() => root == "pub" && name == &self.key,
            [root, name, ..] => root == "std" && self.standard_roots.contains(name),
            _ => false,
        }
    }

    /// The public module at a path below the binding root.
    pub fn module(&self, path: &[String]) -> Option<&LoafModule> {
        self.modules.iter().find(|module| module.path == path)
    }

    /// The public modules directly below a path.
    pub fn children(&self, path: &[String]) -> BTreeSet<String> {
        self.modules
            .iter()
            .filter(|module| module.path.starts_with(path) && module.path.len() == path.len() + 1)
            .map(|module| module.path[path.len()].clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{EditorLoaf, EditorLoaves, LoafModule};

    /// One Loaf, as dependency `words` or as the standard package owning `std.json`.
    fn loaf(standard: bool) -> EditorLoaf {
        let path = |segments: &[&str]| segments.iter().map(|segment| segment.to_string()).collect::<Vec<_>>();
        EditorLoaf {
            key: if standard { "stdlib_data" } else { "words" }.into(),
            name: "words".into(),
            version: "1.0.0".into(),
            standard_roots: if standard { vec!["json".into()] } else { Vec::new() },
            binding_root: if standard {
                path(&["std"])
            } else {
                path(&["pub", "words"])
            },
            modules: vec![
                LoafModule {
                    path: path(&["json"]),
                    members: Vec::new(),
                },
                LoafModule {
                    path: path(&["json", "values"]),
                    members: Vec::new(),
                },
            ],
            flat_exports: Vec::new(),
        }
    }

    /// A dependency owns `pub::key` paths and a standard package its `std` roots; children are one level down.
    #[test]
    fn loaves_own_their_namespaces_and_list_their_children() {
        let path = |segments: &[&str]| segments.iter().map(|segment| segment.to_string()).collect::<Vec<_>>();
        let loaves = EditorLoaves {
            schema: super::EDITOR_LOAVES_SCHEMA.into(),
            digest: "d".into(),
            loaves: vec![loaf(false), loaf(true)],
        };
        assert_eq!(
            loaves
                .owner_of(&path(&["pub", "words", "json"]))
                .map(|loaf| loaf.key.as_str()),
            Some("words")
        );
        assert_eq!(
            loaves.owner_of(&path(&["std", "json"])).map(|loaf| loaf.key.as_str()),
            Some("stdlib_data")
        );
        assert!(loaves.owner_of(&path(&["std", "words"])).is_none());
        assert_eq!(loaves.dependency_keys().into_iter().collect::<Vec<_>>(), ["words"]);
        assert_eq!(loaves.standard_roots().into_iter().collect::<Vec<_>>(), ["json"]);
        let standard = loaf(true);
        assert_eq!(
            standard.children(&path(&["json"])).into_iter().collect::<Vec<_>>(),
            ["values"]
        );
        assert!(standard.module(&path(&["json", "values"])).is_some());
    }
}
