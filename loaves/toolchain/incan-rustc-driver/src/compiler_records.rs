//! Copy compiler record values from verified baked Loaf publications (RFC 179).
//!
//! The frontend owns the record models and digests. This module copies the publisher's exact values.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use incan_frontend::library_manifest::{
    capabilities::CapabilityCatalog,
    compiler_records::{RecordContentVerification, RecordFamily},
    fact_set::{LibraryPublicationHeader, PublishedFactSet},
};
use internal_models_native::library_fact_archive::FactExport;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

mod signature_pack;
use signature_pack::SignaturePack;

const EXPORT_SCHEMA: &str = "incan.compiler-record-export/2";

/// Return the checked registry projection to the Oven inspection command that selected its library.
pub(crate) fn registry(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --library-registry PATH".into());
    };
    let registry = incan_frontend::library_manifest::compiler_records::read_registry_metadata(Path::new(path))?;
    println!("{}", serde_json::to_string(&registry)?);
    Ok(())
}

/// Print the actual admitted library, declaration and optional documentation records in COMIC.
pub(crate) fn facts(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::library_declaration_rows::{LibraryDeclarationKind, inspect_library_declaration};
    use internal_models_native::library_documentation::{decode_library_documentation, inspect_library_documentation};
    use internal_models_native::library_metadata::inspect_library_metadata;

    let docs = arguments.last().is_some_and(|argument| argument == "--docs");
    let operands = &arguments[..arguments.len() - usize::from(docs)];
    let (path, selected) = match operands {
        [path] => (path, None),
        [path, name] => (path, Some(name.as_str())),
        _ => return Err("usage: incan-rustc-driver --library-facts PATH [DECLARATION] [--docs]".into()),
    };
    let (mut set, marker) = PublishedFactSet::from_publication(Path::new(path))?;
    let selected_key = selected
        .map(|name| incan_frontend::library_manifest::select_rust_declaration(&mut set, &marker.name, name))
        .transpose()?
        .flatten();
    let address = selected.map(|name| format!("{:x}", Sha256::digest(name.as_bytes())));
    let keys = set
        .keys()
        .filter(|key| {
            let family = key.split('/').next().unwrap_or_default();
            (selected.is_none() && family == RecordFamily::Metadata.as_str())
                || (docs && family == RecordFamily::Documentation.as_str())
                || (LibraryDeclarationKind::from_name(family).is_some()
                    && selected_key.as_deref().map_or_else(
                        || {
                            address
                                .as_deref()
                                .is_none_or(|address| key.rsplit('/').next() == Some(address))
                        },
                        |selected| *key == selected,
                    ))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut records = Vec::new();
    let mut found = false;
    for key in keys {
        let value = set
            .read(&key)?
            .ok_or_else(|| format!("missing library record `{key}`"))?;
        let family = key
            .split('/')
            .next()
            .ok_or_else(|| format!("malformed library record `{key}`"))?;
        if family == RecordFamily::Metadata.as_str() {
            records.insert(0, inspect_library_metadata(&value, &key)?);
        } else if family == RecordFamily::Documentation.as_str() {
            if let Some(selected) = selected {
                let documentation = decode_library_documentation(&value, &key)?;
                if documentation.anchor != selected && documentation.anchor.rsplit("::").next() != Some(selected) {
                    continue;
                }
            }
            records.push(inspect_library_documentation(&value, &key)?);
        } else if let Some(kind) = LibraryDeclarationKind::from_name(family) {
            records.push(inspect_library_declaration(kind, &key, &value)?);
            found = true;
        }
    }
    if let Some(selected) = selected
        && !found
    {
        return Err(format!("library `{}` has no declaration named `{selected}`", marker.name).into());
    }
    print!("{}", internal_models_native::render_compiler_facts(&records)?);
    Ok(())
}

/// One value the compiler validated and Oven will place in the sealed set.
#[derive(Serialize)]
struct ExportedRecord {
    key: String,
    revision: String,
    object: String,
}

/// Copy the exact baked records of every standard Loaf below `loaves` into the portable record export.
pub(crate) fn export(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (installed, output, typed) = match arguments {
        [installed, output] => (installed, output, false),
        [installed, output, flag] if flag == "--crumb-index" => (installed, output, true),
        _ => return Err("usage: incan-rustc-driver --compiler-records INSTALLED OUTPUT [--crumb-index]".into()),
    };
    let installed = Path::new(installed);
    let output = Path::new(output);
    if output.exists() {
        return Err(format!("compiler-record export already exists: {}", output.display()).into());
    }
    fs::create_dir_all(output.join("objects"))?;
    let mut manifests = manifest_paths(installed)?;
    manifests.sort();
    let mut records = Vec::new();
    let mut catalogs = BTreeMap::<String, CapabilityCatalog>::new();
    let mut sharing = SignaturePack::select(installed)?;
    for path in manifests {
        let marker = fs::read(&path)?;
        let manifest_digest = format!("{:x}", Sha256::digest(&marker));
        let name = LibraryPublicationHeader::decode(&marker)?.name;
        let profile = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("manifest has no UTF-8 profile directory: {}", path.display()))?;
        let catalog = matches!(profile, "debug" | "release").then(|| catalogs.entry(profile.to_owned()).or_default());
        export_manifest(
            output,
            profile,
            &path,
            &manifest_digest,
            &name,
            &mut records,
            catalog,
            sharing.as_mut(),
        )?;
    }
    if let Some(sharing) = sharing {
        sharing.finish()?;
    }
    for (profile, catalog) in catalogs {
        let (key, value) = catalog.encode(&profile)?;
        write_object(output, key, &value, &mut records)?;
    }
    records.sort_by(|left, right| left.key.cmp(&right.key));
    if typed {
        let members = records
            .into_iter()
            .map(|record| internal_models::CompilerExportMember {
                key: record.key,
                revision: record.revision,
            })
            .collect::<Vec<_>>();
        let encoded = internal_models::encode_compiler_export(&members)?;
        fs::write(output.join("index.crumb"), encoded)?;
    } else {
        let index = json!({"schema": EXPORT_SCHEMA, "records": records});
        fs::write(output.join("index.json"), serde_json::to_vec(&index)?)?;
    }
    Ok(())
}

/// Inventory ordinary manifest files without following directory symlinks or accepting another artifact suffix.
fn manifest_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut pending = vec![root.to_path_buf()];
    let mut manifests = Vec::new();
    while let Some(directory) = pending.pop() {
        let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && entry.path().extension().is_some_and(|extension| extension == "incnlib") {
                manifests.push(entry.path());
            }
        }
    }
    Ok(manifests)
}

/// Copy the verified values of one baked Loaf as content-named objects and list their keys.
fn export_manifest(
    output: &Path,
    profile: &str,
    path: &Path,
    manifest_digest: &str,
    name: &str,
    records: &mut Vec<ExportedRecord>,
    mut catalog: Option<&mut CapabilityCatalog>,
    sharing: Option<&mut SignaturePack>,
) -> Result<(), Box<dyn std::error::Error>> {
    let prefix = format!("loaf/{profile}/{name}");
    let export = FactExport::open(path, manifest_digest)?;
    let mut verification = RecordContentVerification::default();
    let destination = sharing
        .as_ref()
        .and_then(|sharing| sharing.destination(path))
        .filter(|_| export.has_declarations());
    let mut packed = Vec::new();
    let receipt = export.stage_records(|key, value, revision| -> Result<(), Box<dyn std::error::Error>> {
        verification.record(&key, &value)?;
        if key.split('/').next() == Some(RecordFamily::Metadata.as_str())
            && let Some(catalog) = catalog.as_deref_mut()
        {
            catalog.insert(name, &value)?;
        }
        write_verified_object(
            output,
            format!("{prefix}/{key}"),
            &value,
            hex::encode(revision),
            records,
        )?;
        if destination.is_some() {
            let kind = key.split('/').next().ok_or("missing shared signature record kind")?;
            let family = RecordFamily::ALL
                .into_iter()
                .find(|family| family.as_str() == kind)
                .ok_or("unregistered packed compiler record kind")?;
            packed.push((key, family, value));
        }
        Ok(())
    })?;
    verification.verify(&receipt.record_content)?;
    if let (Some(sharing), Some(destination)) = (sharing, destination) {
        sharing.publish(&destination, packed, receipt)?;
    }
    Ok(())
}

/// Address and write one encoded record value without combining it with sibling records.
fn write_object(
    output: &Path,
    key: String,
    bytes: &[u8],
    records: &mut Vec<ExportedRecord>,
) -> Result<(), Box<dyn std::error::Error>> {
    write_verified_object(output, key, bytes, hex::encode(Sha256::digest(bytes)), records)
}

/// Write bytes whose revision the archive reader has already verified.
fn write_verified_object(
    output: &Path,
    key: String,
    bytes: &[u8],
    revision: String,
    records: &mut Vec<ExportedRecord>,
) -> Result<(), Box<dyn std::error::Error>> {
    let object = format!("objects/{revision}");
    let path = output.join(&object);
    if path.exists() {
        if fs::read(&path)? != bytes {
            return Err(format!("compiler-record object collision at {}", path.display()).into());
        }
    } else {
        fs::write(&path, bytes)?;
    }
    records.push(ExportedRecord { key, revision, object });
    Ok(())
}
