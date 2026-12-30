//! The native producer's observed library bodies and their independently authenticated current meanings.

use std::collections::BTreeMap;
use std::path::Path;

use internal_models_bindings::{Description, Value};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, items, text, tuple_items};
use crate::hex_text::{hexlify, unhexlify};
use crate::library_declaration_rows::{LibraryDeclarationKind, decode_library_declaration_kind};
use crate::library_fact_archive::{PublishedFactSet, split_address};

/// The staging companion carried by a sealed native Fact.
pub const NATIVE_BODY_READS_FILE: &str = ".incan-native-body-reads.crumb";
/// The identity domain of the certificate and conservative native envelope.
pub const NATIVE_BODY_READS_PROFILE: &str = "incan.native-body-reads/1";
const SELECTOR: &[u8] = b"natbod\0";

/// One declaration whose body a native compilation selected, independently of its publication generation.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NativeBodyRead {
    /// Defining package, never the consumer's import alias.
    pub library: String,
    /// Registered declaration kind.
    pub kind: String,
    /// Checked declaration identity, including its overload signature.
    pub identity: String,
    /// Public binding name used only when the declaration is a root rather than a scoped row.
    pub selector: String,
    /// Domain-separated producer body meaning, as hex bytes.
    pub digest: String,
}

/// The compiler's body reads, bound by Oven to the other inputs before sealing the immutable native Fact.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeBodyReads {
    /// Identity of every non-body native input. Empty in compiler staging until Oven certifies it.
    pub base: String,
    /// Canonically ordered, unique declaration reads from this compilation.
    pub reads: Vec<NativeBodyRead>,
}

/// Describe the two facts without a generic value tree or embedded field names.
fn description() -> Description {
    model_description(
        SELECTOR,
        NATIVE_BODY_READS_PROFILE,
        &[
            ModelField::new(b"base__", "base", "string"),
            ModelField::new(b"reads_", "reads", "list<tuple<string,string,string,string,string>>"),
        ],
    )
}

impl NativeBodyReads {
    /// Encode the request's typed evidence; the sealed form has a nonempty base.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let reads = self
            .reads
            .iter()
            .map(|read| {
                Value::Tuple(vec![
                    Value::Text(read.library.clone()),
                    Value::Text(read.kind.clone()),
                    Value::Text(read.identity.clone()),
                    Value::Text(read.selector.clone()),
                    Value::Text(read.digest.clone()),
                ])
            })
            .collect();
        encode_graph_row(
            SELECTOR,
            &description(),
            vec![
                required_value(b"base__", Value::Text(self.base.clone())),
                required_value(b"reads_", Value::List(reads)),
            ],
        )
    }

    /// Admit only this typed form. A caller selecting reusable evidence treats any refusal as absence.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let fields = decode_graph_row(bytes, SELECTOR, &description(), 2)?;
        let reads = items(&fields[1].value)?
            .iter()
            .map(|value| {
                let row = tuple_items(value, 5)?;
                let read = NativeBodyRead {
                    library: text(&row[0])?,
                    kind: text(&row[1])?,
                    identity: text(&row[2])?,
                    selector: text(&row[3])?,
                    digest: text(&row[4])?,
                };
                if LibraryDeclarationKind::from_name(&read.kind).is_none()
                    || unhexlify(&read.digest).map_or(true, |digest| digest.len() != 32)
                {
                    return Err("invalid native body read".into());
                }
                Ok(read)
            })
            .collect::<Result<Vec<_>, String>>()?;
        if reads.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("native body reads are not unique and ordered".into());
        }
        Ok(Self {
            base: text(&fields[0].value)?,
            reads,
        })
    }
}

/// One admitted provider directory and its logical name index, shared by all demanded reads of that provider.
#[derive(Debug)]
pub struct NativeBodyArchive {
    set: PublishedFactSet,
    names: BTreeMap<(String, [u8; 32]), Vec<usize>>,
    meanings: BTreeMap<(String, String), Option<String>>,
}

impl NativeBodyArchive {
    /// Authenticate one provider directory from a raw manifest digest or a `sha256:` identity. The index visits its
    /// directory once and opens no declaration payload.
    pub fn open(manifest: &str, digest: &str) -> Result<Self, String> {
        let digest = digest.strip_prefix("sha256:").unwrap_or(digest);
        let (set, _) = PublishedFactSet::open_for_read(Path::new(manifest), digest)?;
        let mut names = BTreeMap::<_, Vec<_>>::new();
        for (slot, address) in set.keys().enumerate() {
            let (kind, _, identity) = split_address(address)?;
            if LibraryDeclarationKind::from_name(kind).is_some() {
                names.entry((kind.to_owned(), identity)).or_default().push(slot);
            }
        }
        Ok(Self {
            set,
            names,
            meanings: BTreeMap::new(),
        })
    }

    /// Read one stable declaration's current body, verifying its existing full row range before decoding.
    /// Repeated demands borrow this request's meaning; unrelated declaration payloads remain unopened.
    pub fn body(&mut self, kind: &str, identity: &str, selector: &str) -> Result<Option<String>, String> {
        let key = (kind.to_owned(), identity.to_owned());
        if let Some(meaning) = self.meanings.get(&key) {
            return Ok(meaning.clone());
        }
        let registered = LibraryDeclarationKind::from_name(kind).ok_or("unknown body declaration kind")?;
        let mut meaning = None;
        // Scoped rows use the declaration identity; public roots use their checked binding name.
        for name in [identity, selector] {
            let hash: [u8; 32] = Sha256::digest(name.as_bytes()).into();
            let Some(slots) = self.names.get(&(kind.to_owned(), hash)) else {
                continue;
            };
            for &slot in slots {
                let bytes = self.set.read_slot(slot).map_err(|error| error.to_string())?;
                let (selected, row) = decode_library_declaration_kind(registered, identity, &bytes)?;
                if selected != identity {
                    continue;
                }
                let Some(body) = row.body_digest else { continue };
                if body.len() != 32 {
                    return Err("invalid library body digest".into());
                }
                let value = hexlify(&body);
                if meaning.as_ref().is_some_and(|prior| prior != &value) {
                    return Err("ambiguous library body meaning".into());
                }
                meaning = Some(value);
            }
            if meaning.is_some() || selector == identity {
                break;
            }
        }
        self.meanings.insert(key, meaning.clone());
        Ok(meaning)
    }
}
