//! The editor's Loaf index, built from a program's Loaf index: each Loaf's public modules with the declarations an
//! import of them can name and the hover markdown of each, and the flat exports of its root.

use std::collections::BTreeMap;

use incan_syntax::editor_loaves::{EDITOR_LOAVES_SCHEMA, EditorLoaf, EditorLoaves, LoafMember, LoafModule, MemberKind};
use sha2::{Digest, Sha256};

use super::api_markdown::{
    api_class_markdown, api_const_markdown, api_enum_markdown, api_function_markdown, api_model_markdown,
    api_newtype_markdown, api_partial_markdown, api_static_markdown, api_trait_markdown, api_type_alias_markdown,
    checked_api_markdown,
};
use crate::api_metadata::{
    ApiDeclaration, CheckedApiMetadataPackage, checked_api_declaration_is_public_namespace_member,
    checked_api_modules_for_public_namespace, checked_api_public_module_paths, resolve_api_alias_target,
};
use crate::library_manifest::LibraryManifest;
use crate::library_manifest::compiler_records::RecordFamily;
use crate::library_manifest::{ExportIdentity, FunctionExport, declaration_key};
use crate::loaf_index::{LoafEntry, LoafIndex, LoafIndexError, LoafNamespace};

/// The identity of a program's Loaf closure: each Loaf's key and stable identity, in key order, read from the admitted
/// inventory without decoding a manifest. The program's editor documents and its Loaf index name the same digest.
pub fn loaves_digest(index: &LoafIndex) -> String {
    let mut hasher = Sha256::new();
    for (key, identity, _) in index.admitted_identities() {
        hasher.update(key.as_bytes());
        hasher.update(b"\t");
        hasher.update(identity.stable_key().as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// The editor's view of every Loaf a program reaches.
pub fn editor_loaves(index: &LoafIndex) -> EditorLoaves {
    EditorLoaves {
        schema: EDITOR_LOAVES_SCHEMA.to_string(),
        digest: loaves_digest(index),
        loaves: index.entries().map(editor_loaf).collect(),
    }
}

/// Render a public callable's retained signature without opening unrelated declarations.
pub fn callable_signature(
    index: &LoafIndex,
    library: &str,
    module: &[String],
    name: &str,
) -> Result<Option<String>, LoafIndexError> {
    if module.is_empty() {
        let Some(rows) = index.root_declaration_records(library, RecordFamily::Function, name)? else {
            return Ok(None);
        };
        let [value] = rows.as_slice() else { return Ok(None) };
        let Ok(callable) = <FunctionExport as serde::Deserialize>::deserialize(value) else {
            return Ok(None);
        };
        let signature = super::api_markdown::format_function_signature(
            &callable.name,
            callable.is_async,
            &callable.type_params,
            &callable.params,
            &callable.return_type,
            None,
            callable.ownership.as_ref(),
        );
        return Ok(Some(format!("pub {signature}:")));
    }

    let Some(namespace) = index.public_namespace(library, module)? else {
        return Ok(None);
    };
    let Some(identities) = namespace.get("identities") else {
        return Ok(None);
    };
    let Ok(exports) = <Vec<ExportIdentity> as serde::Deserialize>::deserialize(identities) else {
        return Ok(None);
    };
    let mut keys = exports
        .into_iter()
        .filter(|export| export.public_name == name)
        .filter_map(|export| declaration_key(&export.canonical?.hydrate()?, export.source_signature));
    let Some(key) = keys.next().filter(|_| keys.next().is_none()) else {
        return Ok(None);
    };
    let Some(declaration) = index.scoped_declaration(library, &key)? else {
        return Ok(None);
    };
    let ApiDeclaration::Function(function) = declaration.as_ref() else {
        return Ok(None);
    };
    let signature = super::api_markdown::format_api_function_signature(function);
    Ok(Some(format!("pub {signature}:")))
}

/// One Loaf: its namespace, public modules and flat exports.
fn editor_loaf(entry: &LoafEntry) -> EditorLoaf {
    let manifest = &entry.artifact.manifest;
    let binding_root = entry.binding_root();
    let modules = manifest
        .contract_metadata
        .api
        .as_ref()
        .map(|api| public_modules(api, &binding_root))
        .unwrap_or_default();
    EditorLoaf {
        key: entry.key.clone(),
        name: entry.artifact.identity.name.clone(),
        version: entry.artifact.identity.version.clone(),
        standard_roots: match &entry.namespace {
            LoafNamespace::Standard { policy } => policy.namespace_roots.iter().map(|root| root.to_string()).collect(),
            LoafNamespace::Dependency { .. } => Vec::new(),
        },
        binding_root,
        modules,
        flat_exports: flat_exports(manifest, &entry.binding_root()),
    }
}

/// Every public module of a checked API, by path, with its members.
fn public_modules(api: &CheckedApiMetadataPackage, binding_root: &[String]) -> Vec<LoafModule> {
    let mut paths = checked_api_public_module_paths(api);
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .filter(|path| !path.is_empty())
        .map(|path| LoafModule {
            members: members(api, binding_root, &path),
            path,
        })
        .collect()
}

/// The public declarations an import of one module can name, by name. A name more than one source module declares
/// is offered as ambiguous, naming those modules; its hover is the first declaration's.
fn members(api: &CheckedApiMetadataPackage, binding_root: &[String], path: &[String]) -> Vec<LoafMember> {
    let module = binding_root.iter().chain(path).cloned().collect::<Vec<_>>();
    let mut declarations: BTreeMap<String, Vec<(Vec<String>, MemberKind, String)>> = BTreeMap::new();
    for source_module in checked_api_modules_for_public_namespace(api, path) {
        for declaration in &source_module.declarations {
            if !checked_api_declaration_is_public_namespace_member(declaration) {
                continue;
            }
            let Some((name, kind)) = declaration_member(declaration) else {
                continue;
            };
            declarations.entry(name.to_string()).or_default().push((
                source_module.module_path.clone(),
                kind,
                member_markdown(api, &source_module.module_path, declaration),
            ));
        }
    }
    declarations
        .into_iter()
        .map(|(name, mut candidates)| {
            let markdown = candidates.first().map(|candidate| {
                candidates
                    .iter()
                    .filter(|item| item.0 == candidate.0)
                    .map(|item| item.2.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            });
            candidates.sort_by(|left, right| left.0.cmp(&right.0));
            candidates.dedup_by(|left, right| left.0 == right.0);
            let (kind, detail) = match candidates.as_slice() {
                [only] => (only.1, format!("public declaration of {}", module_display(&module))),
                _ => (
                    MemberKind::Reference,
                    format!(
                        "ambiguous public name; qualify one of: {}",
                        candidates
                            .iter()
                            .map(|(path, _, _)| path.join("."))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ),
            };
            LoafMember {
                name,
                kind,
                detail,
                markdown,
            }
        })
        .collect()
}

/// A Loaf's flat export facade, by name; a name in two export groups keeps the first group's kind.
fn flat_exports(manifest: &LibraryManifest, binding_root: &[String]) -> Vec<LoafMember> {
    let exports = &manifest.exports;
    let groups: [(Vec<&str>, MemberKind); 11] = [
        (
            exports.models.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Class,
        ),
        (
            exports.classes.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Class,
        ),
        (
            exports.functions.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Function,
        ),
        (
            exports.partials.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Function,
        ),
        (
            exports.traits.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Interface,
        ),
        (
            exports.enums.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Enum,
        ),
        (
            exports.newtypes.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Class,
        ),
        (
            exports.type_aliases.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::TypeParameter,
        ),
        (
            exports.consts.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Constant,
        ),
        (
            exports.statics.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Constant,
        ),
        (
            exports.aliases.iter().map(|item| item.name.as_str()).collect(),
            MemberKind::Reference,
        ),
    ];
    let mut members = BTreeMap::new();
    for (names, kind) in groups {
        for name in names {
            members.entry(name.to_string()).or_insert_with(|| LoafMember {
                name: name.to_string(),
                kind,
                detail: "public export".to_string(),
                markdown: None,
            });
        }
    }
    if let Some(api) = &manifest.contract_metadata.api {
        for member in self::members(api, binding_root, &[]) {
            if let Some(export) = members.get_mut(&member.name) {
                export.markdown = member.markdown;
            }
        }
    }
    members.into_values().collect()
}

/// A module path as source spells it: `pub::key.a.b` or `std.a.b`.
fn module_display(module: &[String]) -> String {
    match module {
        [root, rest @ ..] if root == "pub" => format!("pub::{}", rest.join(".")),
        _ => module.join("."),
    }
}

/// The member name and kind of one checked public API declaration.
fn declaration_member(declaration: &ApiDeclaration) -> Option<(&str, MemberKind)> {
    match declaration {
        ApiDeclaration::Function(item) => Some((&item.name, MemberKind::Function)),
        ApiDeclaration::Model(item) => Some((&item.name, MemberKind::Class)),
        ApiDeclaration::Class(item) => Some((&item.name, MemberKind::Class)),
        ApiDeclaration::Trait(item) => Some((&item.name, MemberKind::Interface)),
        ApiDeclaration::Enum(item) => Some((&item.name, MemberKind::Enum)),
        ApiDeclaration::Newtype(item) => Some((&item.name, MemberKind::Class)),
        ApiDeclaration::TypeAlias(item) => Some((&item.name, MemberKind::TypeParameter)),
        ApiDeclaration::Const(item) => Some((&item.name, MemberKind::Constant)),
        ApiDeclaration::Static(item) => Some((&item.name, MemberKind::Constant)),
        ApiDeclaration::Alias(item) => Some((
            &item.name,
            if item.projected_function.is_some() {
                MemberKind::Function
            } else {
                MemberKind::Reference
            },
        )),
        ApiDeclaration::Partial(item) => Some((&item.name, MemberKind::Function)),
    }
}

/// Project an alias through the same checked target path used by package publication, preserving every
/// same-name function under that path.
fn member_markdown(api: &CheckedApiMetadataPackage, module_path: &[String], declaration: &ApiDeclaration) -> String {
    let ApiDeclaration::Alias(alias) = declaration else {
        return declaration_markdown(declaration);
    };
    let mut path = resolve_api_alias_target(module_path, &alias.target_path);
    let mut visited = std::collections::BTreeSet::new();
    while visited.insert(path.clone()) {
        let Some((name, module)) = path.split_last() else {
            break;
        };
        let Some(source) = api.modules.iter().find(|source| source.module_path == module) else {
            break;
        };
        let functions = source
            .declarations
            .iter()
            .filter_map(|item| match item {
                ApiDeclaration::Function(function) if function.name == *name => Some(api_function_markdown(function)),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !functions.is_empty() {
            return format!(
                "`{}` is an alias of `{name}`.\n\n{}",
                alias.name,
                functions.join("\n\n")
            );
        }
        let Some(next) = source.declarations.iter().find_map(|declaration| match declaration {
            ApiDeclaration::Alias(next) if next.name == *name => Some(next),
            _ => None,
        }) else {
            break;
        };
        path = resolve_api_alias_target(module, &next.target_path);
    }
    declaration_markdown(declaration)
}

/// The hover markdown of one checked public API declaration.
fn declaration_markdown(declaration: &ApiDeclaration) -> String {
    match declaration {
        ApiDeclaration::Function(function) => api_function_markdown(function),
        ApiDeclaration::Model(model) => api_model_markdown(model),
        ApiDeclaration::Class(class) => api_class_markdown(class),
        ApiDeclaration::Trait(trait_decl) => api_trait_markdown(trait_decl),
        ApiDeclaration::Enum(enum_decl) => api_enum_markdown(enum_decl),
        ApiDeclaration::Newtype(newtype) => api_newtype_markdown(newtype),
        ApiDeclaration::TypeAlias(alias) => api_type_alias_markdown(alias),
        ApiDeclaration::Const(konst) => api_const_markdown(konst),
        ApiDeclaration::Static(static_decl) => api_static_markdown(static_decl),
        ApiDeclaration::Alias(alias) => checked_api_markdown(
            format!("pub alias {} = {}", alias.name, alias.target_path.join("::")),
            "public import alias",
            Vec::new(),
        ),
        ApiDeclaration::Partial(partial) => api_partial_markdown(partial),
    }
}
