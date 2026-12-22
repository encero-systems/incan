//! Serve installed compiler membership and absence proofs from an independently pinned store index.

use std::path::Path;

use incan_worker_host_bindings::{
    disk_root, entries_with_prefixes, find, limited_entries_with_prefix, page_checked_bytes,
};
use internal_models_native::library_fact_families::REACHABLE_DECLARATION_ORDINAL;

use crate::record_snapshot::valid_digest;

const CURRENT_PIN: &str = "class2:";
const ORDINARY: &str = "ordinary";
const REACHABLE: &str = "reachable";

/// One installed compiler record member and its revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryMember {
    pub key: String,
    pub revision: String,
}

/// The members of one key range and the index bytes checked to read them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryAnswer {
    pub members: Vec<DirectoryMember>,
    pub checked_bytes: i64,
}

/// Bind the new directory layout to the root pin without changing the sealed payload's identity.
pub fn classed_directory_pin(top: &str) -> String {
    format!("{CURRENT_PIN}{top}")
}

/// Whether the pin selects the declaration-class index.
pub fn classed_directory(top: &str) -> bool {
    top.starts_with(CURRENT_PIN)
}

/// The new layout is built beside a predecessor until the installation stage can withdraw the old directory.
pub fn classed_directory_name() -> String {
    "selection-v2".into()
}

/// Order leaves by Loaf, family, declaration class, member hash, and ordinal.
pub fn directory_member_key(seal: &str, key: &str, revision: &str) -> Result<String, String> {
    let DirectoryMemberAddress { facet, ordinal, member } = member_address(key, revision)?;
    let class = declaration_class(ordinal)?;
    Ok(format!("{seal}\t{facet}/{class}/{member}/{ordinal}/{revision}"))
}

/// The borrowed logical identity used to emit or validate one indexed membership.
struct DirectoryMemberAddress<'a> {
    facet: &'a str,
    ordinal: &'a str,
    member: &'a str,
}

/// Split only the fixed key suffix, since the Loaf name may have a scope.
fn member_address<'a>(key: &'a str, revision: &str) -> Result<DirectoryMemberAddress<'a>, String> {
    let mut fields = key.rsplitn(3, '/');
    let (Some(member), Some(ordinal), Some(facet)) = (fields.next(), fields.next(), fields.next()) else {
        return Err("invalid compiler directory member identity".to_owned());
    };
    if !valid_facet(facet) || !valid_digest(member) || !valid_digest(revision) {
        return Err("invalid compiler directory member identity".to_owned());
    }
    Ok(DirectoryMemberAddress { facet, ordinal, member })
}

/// Reachability-only declarations are numbered above the public declaration range by the archive schema.
fn declaration_class(ordinal: &str) -> Result<&'static str, String> {
    if ordinal.len() < 8 || !ordinal.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid compiler directory ordinal".to_owned());
    }
    let value = ordinal
        .parse::<usize>()
        .map_err(|_| "invalid compiler directory ordinal")?;
    Ok(if value < REACHABLE_DECLARATION_ORDINAL {
        ORDINARY
    } else {
        REACHABLE
    })
}

/// The prefix is `loaf/profile/package/family`, and `package` may have a scope.
fn valid_facet(facet: &str) -> bool {
    let Some(rest) = facet.strip_prefix("loaf/") else {
        return false;
    };
    let mut fields = rest.split('/');
    let (Some(profile), Some(owner), Some(member)) = (fields.next(), fields.next(), fields.next()) else {
        return false;
    };
    !profile.is_empty()
        && !owner.is_empty()
        && !member.is_empty()
        && fields
            .next()
            .is_none_or(|family| !family.is_empty() && fields.next().is_none())
}

/// Read the union of selected family ranges. The ordinary-only selector applies to exact family prefixes.
pub fn read_directory(
    directory: &str,
    pin: &str,
    seal: &str,
    prefixes: Vec<String>,
    member: Option<String>,
    ordinary_only: bool,
    maximum: i64,
) -> Result<DirectoryAnswer, String> {
    let current = pin.strip_prefix(CURRENT_PIN);
    let top = current.unwrap_or(pin);
    let fields: Vec<&str> = top.split(':').collect();
    let packed = fields.len() == 4 && valid_digest(fields[0]) && valid_digest(fields[3]);
    if !(valid_digest(top) || packed) || !valid_digest(seal) || maximum < 0 {
        return Err("invalid installed compiler directory pin".to_owned());
    }
    let root = Path::new(directory);
    let root = if current.is_some() {
        root.with_file_name(classed_directory_name())
    } else {
        root.to_path_buf()
    };
    let path = disk_root(root.to_str().ok_or("compiler directory path is not UTF-8")?.to_owned());
    let top = top.to_owned();
    let before = page_checked_bytes();
    match find(&path, top.clone(), &format!("@{seal}")).map_err(|error| error.detail)? {
        Some(anchor) if anchor.tombstone => {
            return Err("installed compiler directory seal anchor is deleted".to_owned());
        }
        Some(_) => {}
        None => return Err("installed compiler directory belongs to another sealed set".to_owned()),
    }

    // ---- Physical selection ----
    let seal_prefix = format!("{seal}\t");
    let ranges = physical_ranges(
        &seal_prefix,
        prefixes,
        member.as_deref(),
        ordinary_only,
        current.is_some(),
    );
    let rows = if maximum > 0 && (current.is_some() || !ordinary_only) {
        let mut rows = Vec::new();
        for range in ranges {
            let remaining = maximum - i64::try_from(rows.len()).map_err(|error| error.to_string())?;
            if remaining == 0 {
                break;
            }
            rows.extend(limited_entries_with_prefix(&path, &top, &range, remaining).map_err(|error| error.detail)?);
        }
        rows
    } else {
        entries_with_prefixes(&path, &top, &ranges).map_err(|error| error.detail)?
    };

    // ---- Canonical logical members ----
    let mut members = Vec::with_capacity(rows.len());
    for row in rows {
        if row.location.as_ref().is_none_or(|location| location.tombstone) {
            return Err("invalid installed compiler directory leaf location".to_owned());
        }
        let (key, revision, class) = logical_member(&row.key, &seal_prefix, current.is_some())?;
        if ordinary_only && class == REACHABLE {
            continue;
        }
        members.push(DirectoryMember {
            key,
            revision: revision.to_owned(),
        });
        if i64::try_from(members.len()) == Ok(maximum) {
            break;
        }
    }
    Ok(DirectoryAnswer {
        members,
        checked_bytes: page_checked_bytes() - before,
    })
}

/// Build bounded physical ranges. A predecessor can seek the same families, then must classify their ordinals.
fn physical_ranges(
    seal_prefix: &str,
    prefixes: Vec<String>,
    member: Option<&str>,
    ordinary: bool,
    current: bool,
) -> Vec<String> {
    let mut ranges = Vec::new();
    for prefix in prefixes {
        match (current, ordinary, member) {
            (true, true, Some(member)) => ranges.push(format!("{seal_prefix}{prefix}{ORDINARY}/{member}/")),
            (true, true, None) => ranges.push(format!("{seal_prefix}{prefix}{ORDINARY}/")),
            (true, false, Some(member)) => {
                ranges.push(format!("{seal_prefix}{prefix}{ORDINARY}/{member}/"));
                ranges.push(format!("{seal_prefix}{prefix}{REACHABLE}/{member}/"));
            }
            (_, _, Some(member)) => ranges.push(format!("{seal_prefix}{prefix}{member}/")),
            (_, _, None) => ranges.push(format!("{seal_prefix}{prefix}")),
        }
    }
    ranges
}

/// Restore a logical record key and verify the physical leaf's declared class and ordinal.
fn logical_member<'a>(
    row: &'a str,
    seal_prefix: &str,
    current: bool,
) -> Result<(String, &'a str, &'static str), String> {
    let identity = row
        .strip_prefix(seal_prefix)
        .ok_or("compiler directory leaf escaped its seal")?;
    let mut fields = identity.rsplitn(4, '/');
    let (Some(revision), Some(ordinal), Some(member), Some(scope)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err("invalid installed compiler directory leaf".to_owned());
    };
    let class = declaration_class(ordinal)?;
    let facet = if current {
        scope
            .strip_suffix(class)
            .and_then(|prefix| prefix.strip_suffix('/'))
            .ok_or("installed compiler directory leaf has a different declaration class")?
    } else {
        scope
    };
    let key = format!("{facet}/{ordinal}/{member}");
    member_address(&key, revision)?;
    Ok((key, revision, class))
}
