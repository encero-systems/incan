//! Typed Crumb contents of the existing private output owner and session roster files.

use internal_models_bindings::{Description, Value};
use internal_models_native::crumb_rows::{ModelField, model_description, required_value};
use internal_models_native::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use std::io::{self, Write};
use std::path::Path;

const OWNER: &[u8] = b"nvownr\x00";
const SESSIONS: &[u8] = b"nvsess\x00";
const SCOPE: &[u8] = b"scope_";
const GENERATIONS: &[u8] = b"gens__";

/// The complete canonical scope identity is one ownership fact, independent of its decorative filesystem spelling.
fn description(sessions: bool) -> Description {
    let mut fields = vec![ModelField::new(SCOPE, "scope_identity", "string")];
    let (selector, name) = if sessions {
        fields.push(ModelField::new(GENERATIONS, "linked_generations", "list<string>"));
        (SESSIONS, "incan.native-session-roster/1")
    } else {
        (OWNER, "incan.native-output-owner/1")
    };
    model_description(selector, name, &fields)
}

/// Encode the exact scope into the existing compiler record. The public codec consumes its text, so this boundary
/// owns one copy of the complete identity, never a copy of native objects or a generic metadata tree.
pub(super) fn encode_owner(scope: &str) -> Result<Vec<u8>, String> {
    encode_graph_row(
        OWNER,
        &description(false),
        vec![required_value(SCOPE, Value::Text(scope.to_owned()))],
    )
}

/// Decode once and move out the identity selected by its stable field identity.
pub(super) fn decode_owner(encoded: &[u8]) -> Result<String, String> {
    let fields = decode_graph_row(encoded, OWNER, &description(false), 1)?;
    fields
        .into_iter()
        .find_map(|field| match (field.identity.as_slice(), field.value) {
            (SCOPE, Value::Text(scope)) => Some(scope),
            _ => None,
        })
        .ok_or_else(|| "native output owner has no scope identity".into())
}

/// Encode one scope and the full digests of its indexed generations. The codec owns one copy of each small digest;
/// names are rederived on read, so no consumer parses the readable portion of a generated name.
pub(super) fn encode_sessions<'a>(scope: &str, generations: impl Iterator<Item = &'a str>) -> Result<Vec<u8>, String> {
    encode_graph_row(
        SESSIONS,
        &description(true),
        vec![
            required_value(SCOPE, Value::Text(scope.to_owned())),
            required_value(
                GENERATIONS,
                Value::List(
                    generations
                        .map(|generation| Value::Text(generation.to_owned()))
                        .collect(),
                ),
            ),
        ],
    )
}

/// Admit the roster once, match fields by identity, and move each generation out without rereading or cloning it.
pub(super) fn decode_sessions(encoded: &[u8]) -> Result<(String, Vec<String>), String> {
    let fields = decode_graph_row(encoded, SESSIONS, &description(true), 2)?;
    let (mut owner, mut generations) = (None, None);
    for field in fields {
        match (field.identity.as_slice(), field.value) {
            (SCOPE, Value::Text(scope)) => owner = Some(scope),
            (GENERATIONS, Value::List(values)) => {
                generations = Some(
                    values
                        .into_iter()
                        .map(|value| match value {
                            Value::Text(generation) => Ok(generation),
                            _ => Err("native session generation is not text".to_owned()),
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            _ => return Err("native session roster has an unexpected field".into()),
        }
    }
    Ok((
        owner.ok_or("native session roster has no scope identity")?,
        generations.ok_or("native session roster has no generations")?,
    ))
}

/// Publish one complete private record under the output lock, leaving no partial bytes after interruption.
pub(super) fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("private record has no directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    super::publish_staged(staged, path)
}
