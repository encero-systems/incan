//! Inject target-verified foreign declarations structurally; executable bridge behavior remains in Incan.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::ast_build::{binding, ident};
use crate::declarations::{item, ty};
use crate::error::PlanError;
use crate::native_requirements::ForeignUse;
use crate::plan::{AttributeArgument, AttributeValue, ForeignFunction, NativeAttribute};
use rustc_ast as ast;
use rustc_hir::def_id::DefId;
use rustc_middle::ty::TyCtxt;
use rustc_span::{Span, Symbol};
use thin_vec::{ThinVec, thin_vec};

/// Declare each selected foreign symbol once, refusing conflicting signatures under one retained declaration key.
pub(crate) fn items(
    uses: &[ForeignUse],
    generator: &ast::attr::AttrIdGenerator,
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut selected = BTreeMap::new();
    for ForeignUse { owner, declaration } in uses {
        if let Some(previous) = selected.insert(&declaration.name, declaration)
            && previous != declaration
        {
            return Err(PlanError::Invalid {
                function: owner.clone(),
                reason: "conflicting verified foreign declaration".into(),
            });
        }
    }
    Ok(selected
        .values()
        .map(|declaration| foreign_module(declaration, generator, span))
        .collect())
}

/// The static archives the native link line names, each where the linker finds it. A Clove names its library through
/// the plan's foreign calls and a declared C artifact through `-l static=`; both are searched in the `-L` native
/// directories in order, so the governed compiler can be granted exactly these files and nothing beside them.
pub(crate) fn linked_archives(
    foreign: &[crate::native_requirements::ForeignUse],
    rustc_args: &[String],
    target: &str,
) -> Vec<PathBuf> {
    let mut names = Vec::new();
    for used in foreign {
        let declaration = &used.declaration;
        if !declaration.clove.is_empty() && !names.contains(&declaration.library) {
            names.push(declaration.library.clone());
        }
    }
    static_archives(&names, rustc_args, target)
}

/// The file names a static library `name` is looked for under on `target`, in order: the target's own (`name.lib` on
/// Windows, `libname.a` elsewhere), then `libname.a`, which the Windows linker also reads.
fn static_file_names(name: &str, target: &str) -> Vec<String> {
    let archive = format!("lib{name}.a");
    let Some(target) = crate::adapter::development_link::described(target) else {
        return vec![archive];
    };
    let own = format!(
        "{}{name}{}",
        target.options.staticlib_prefix, target.options.staticlib_suffix
    );
    if own == archive { vec![own] } else { vec![own, archive] }
}

/// Resolve `names` and each `-l static=` library in the native search directories of `rustc_args`, first match wins.
fn static_archives(names: &[String], rustc_args: &[String], target: &str) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = Vec::new();
    let mut libraries: Vec<String> = names.to_vec();
    let mut arguments = rustc_args.iter();
    while let Some(argument) = arguments.next() {
        let (flag, value) = match argument.as_str() {
            "-L" | "-l" => (argument.as_str(), arguments.next().map(String::as_str)),
            spelled if spelled.starts_with("-L") || spelled.starts_with("-l") => (&spelled[..2], Some(&spelled[2..])),
            _ => continue,
        };
        let Some(value) = value else { continue };
        if flag == "-L" {
            let path = value
                .strip_prefix("native=")
                .or_else(|| value.strip_prefix("all="))
                .or_else(|| (!value.contains('=')).then_some(value));
            directories.extend(path.map(PathBuf::from));
        } else if let Some((kind, name)) = value.split_once('=')
            && kind.split(':').next() == Some("static")
            && !libraries.iter().any(|library| library == name)
        {
            libraries.push(name.to_owned());
        }
    }
    libraries
        .iter()
        .filter_map(|name| {
            let files = static_file_names(name, target);
            directories
                .iter()
                .flat_map(|directory| files.iter().map(move |file| directory.join(file)))
                .find(|path| path.is_file())
        })
        .filter_map(|path| path.canonicalize().ok())
        .collect()
}

/// The search directories and runtime libraries of the Clove archives the plan's foreign calls link (RFC 159).
///
/// Each call names its Clove and configuration; the unit description names the archive Oven compiled for it. A plan
/// that links two configurations of one Clove is refused, because both archives define the same symbols.
pub(crate) fn clove_link_arguments(
    uses: &[ForeignUse],
    cloves: &[incan_driver::unit::UnitClove],
    target: &str,
) -> Result<Vec<String>, PlanError> {
    let mut selected: BTreeMap<&str, &str> = BTreeMap::new();
    let mut arguments: Vec<String> = Vec::new();
    for ForeignUse { owner, declaration } in uses {
        if declaration.clove.is_empty() {
            continue;
        }
        let invalid = |reason: String| PlanError::Invalid {
            function: owner.clone(),
            reason,
        };
        if let Some(previous) = selected.insert(&declaration.clove, &declaration.configuration)
            && previous != declaration.configuration
        {
            return Err(invalid(format!(
                "Clove `{}` is linked in configurations `{previous}` and `{}` in one link closure",
                declaration.clove, declaration.configuration
            )));
        }
        let clove = cloves
            .iter()
            .find(|clove| clove.name == declaration.clove)
            .ok_or_else(|| invalid(format!("the unit describes no Clove `{}`", declaration.clove)))?;
        let configuration = clove
            .configurations
            .iter()
            .find(|configuration| configuration.name == declaration.configuration)
            .ok_or_else(|| {
                invalid(format!(
                    "Clove `{}` has no compiled configuration `{}`",
                    declaration.clove, declaration.configuration
                ))
            })?;
        let directory = configuration
            .archive
            .parent()
            .ok_or_else(|| invalid("a Clove archive has no directory".into()))?;
        let search = format!("-Lnative={}", directory.display());
        if !arguments.contains(&search) {
            arguments.push(search);
        }
        if clove.cplusplus
            && let Some(runtime) = cplusplus_runtime(target)
            && !arguments.iter().any(|argument| argument == runtime)
        {
            arguments.push(runtime.to_owned());
        }
    }
    Ok(arguments)
}

/// The C++ runtime a C++ Clove links for `target`: `c++` on Apple targets, `stdc++` on others, and none with the
/// MSVC linker, which takes its C++ runtime from the C runtime the program links.
fn cplusplus_runtime(target: &str) -> Option<&'static str> {
    let Some(target) = crate::adapter::development_link::described(target) else {
        return Some(if cfg!(target_os = "macos") {
            "-ldylib=c++"
        } else {
            "-ldylib=stdc++"
        });
    };
    if target.is_like_msvc {
        None
    } else if target.is_like_darwin {
        Some("-ldylib=c++")
    } else {
        Some("-ldylib=stdc++")
    }
}

/// Resolve only an injected foreign item with the exact plan declaration key, without Rust crate-path guessing.
pub(crate) fn resolve(tcx: TyCtxt<'_>, name: &str) -> Result<DefId, PlanError> {
    tcx.hir_crate_items(())
        .foreign_items()
        .map(|item| item.owner_id.to_def_id())
        .find(|def| tcx.opt_item_name(*def).is_some_and(|symbol| symbol.as_str() == name))
        .ok_or_else(|| PlanError::UnknownCallee(name.into()))
}

/// Retain the physical symbol and explicit system library as Rust link attributes on an ordinary C declaration.
fn foreign_module(declaration: &ForeignFunction, generator: &ast::attr::AttrIdGenerator, span: Span) -> Box<ast::Item> {
    let parameters = declaration
        .parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| ast::Param {
            attrs: ThinVec::new(),
            ty: ty(parameter, span),
            pat: binding(&format!("argument_{index}"), span),
            id: ast::DUMMY_NODE_ID,
            span,
            is_placeholder: false,
        })
        .collect();
    let function = Box::new(ast::Item {
        attrs: thin_vec![ast::attr::mk_attr_name_value_str(
            generator,
            ast::AttrStyle::Outer,
            ast::Safety::Default,
            Symbol::intern("link_name"),
            Symbol::intern(&declaration.symbol),
            span
        )],
        id: ast::DUMMY_NODE_ID,
        span,
        vis: ast::Visibility {
            kind: ast::VisibilityKind::Public,
            span,
            tokens: None,
        },
        kind: ast::ForeignItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(&declaration.name, span),
            generics: ast::Generics::default(),
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl {
                    inputs: parameters,
                    output: ast::FnRetTy::Ty(ty(&declaration.return_type, span)),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: None,
            eii_impls: ThinVec::new(),
        })),
        tokens: None,
    });
    let mut module = item(
        ast::ItemKind::ForeignMod(ast::ForeignMod {
            extern_span: span,
            safety: ast::Safety::Unsafe(span),
            abi: Some(ast::StrLit {
                symbol: Symbol::intern("C"),
                suffix: None,
                symbol_unescaped: Symbol::intern("C"),
                style: ast::StrStyle::Cooked,
                span,
            }),
            items: thin_vec![function],
        }),
        span,
    );
    module.vis.kind = ast::VisibilityKind::Inherited;
    let mut arguments = vec![AttributeArgument {
        name: "name".into(),
        value: AttributeValue::Text(declaration.library.clone()),
    }];
    // A Clove's library is the static archive Oven compiled; the unit's search path names its directory.
    if !declaration.clove.is_empty() {
        arguments.push(AttributeArgument {
            name: "kind".into(),
            value: AttributeValue::Text("static".into()),
        });
    }
    // An Apple framework (`c.framework`) links as a framework, as 0.5.1's `#[link(kind = "framework")]` did.
    if declaration.framework {
        arguments.push(AttributeArgument {
            name: "kind".into(),
            value: AttributeValue::Text("framework".into()),
        });
    }
    module.attrs.push(crate::native_attributes::attribute_item(
        generator,
        &NativeAttribute {
            path: "link".into(),
            arguments,
        },
        span,
    ));
    module
}

#[cfg(test)]
mod tests {
    use super::{cplusplus_runtime, static_archives};
    use std::{fs, io};

    /// The link line names exactly its archives; an archive beside them that it does not name is left out.
    #[test]
    fn linked_archives_name_only_the_archives_the_link_line_names() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let interop = directory.path().join("interop");
        let clove = directory.path().join("clove");
        fs::create_dir_all(&interop)?;
        fs::create_dir_all(&clove)?;
        for path in [
            interop.join("libbridge.a"),
            interop.join("libunnamed.a"),
            clove.join("libshim.a"),
        ] {
            fs::write(path, b"!<arch>\n")?;
        }
        let arguments = [
            format!("-Lnative={}", interop.display()),
            "-lstatic=bridge".to_owned(),
            "-L".to_owned(),
            format!("native={}", clove.display()),
        ];
        let archives = static_archives(&["shim".to_owned()], &arguments, "x86_64-unknown-linux-gnu");
        let expected = vec![
            clove.join("libshim.a").canonicalize()?,
            interop.join("libbridge.a").canonicalize()?,
        ];
        assert_eq!(archives, expected);
        assert!(!archives.contains(&interop.join("libunnamed.a").canonicalize()?));

        // A Windows link finds the target's own name first and still reads an archive named the GNU way.
        fs::write(clove.join("shim.lib"), b"!<arch>\n")?;
        let archives = static_archives(&["shim".to_owned()], &arguments, "x86_64-pc-windows-msvc");
        let expected = vec![
            clove.join("shim.lib").canonicalize()?,
            interop.join("libbridge.a").canonicalize()?,
        ];
        assert_eq!(archives, expected);
        Ok(())
    }

    /// A C++ Clove links the C++ runtime its target names, and none through the MSVC linker.
    #[test]
    fn a_cplusplus_clove_links_its_targets_runtime() {
        assert_eq!(cplusplus_runtime("aarch64-apple-darwin"), Some("-ldylib=c++"));
        assert_eq!(cplusplus_runtime("x86_64-unknown-linux-gnu"), Some("-ldylib=stdc++"));
        assert_eq!(cplusplus_runtime("x86_64-pc-windows-msvc"), None);
    }
}
