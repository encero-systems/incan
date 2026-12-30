//! The package path table enlarges only the stored namespace frame: the library publication keeps its dictionary.

use crate::encoded_descriptions::encoded_descriptions;
use crate::namespace_schema::{
    NAMESPACE_INTERFACE_DESCRIPTION, PUBLICATION_INPUTS, namespace_descriptions_for_signature, publication_descriptions,
};

/// The package path field of a namespace frame root and the selectors of its two shapes.
const TABLE_MARKERS: [&[u8]; 3] = [
    b"\x27\xaf\xa8\xcc\xc6\xc0",
    b"\x43\x54\xdb\xcc\x30\xe7\x00",
    b"\x09\x18\x37\xd7\x46\xad\x00",
];

/// Whether any encoded description of the set carries `marker`.
fn describes(descriptions: &[internal_models_bindings::Description], marker: &[u8]) -> Result<bool, String> {
    Ok(encoded_descriptions(descriptions)?
        .iter()
        .any(|(bytes, _)| bytes.windows(marker.len()).any(|window| window == marker)))
}

/// A library publication's dictionary describes neither the package path field nor its two shapes, which only the
/// stored namespace frame's dictionary describes. The publication dictionary may grow for its own reasons; the table
/// never enters it.
#[test]
fn the_library_publication_dictionary_does_not_describe_the_package_path_table() -> Result<(), String> {
    let stored = namespace_descriptions_for_signature(false, false, false, false, false, true);
    for marker in TABLE_MARKERS {
        assert!(
            describes(&stored, marker)?,
            "the stored namespace frame lacks {marker:02x?}"
        );
        assert!(
            !describes(&publication_descriptions(), marker)?,
            "the library publication describes {marker:02x?}"
        );
    }
    Ok(())
}

/// A stored namespace frame describes the table, after every slot it had before, and keeps its type reference last.
#[test]
fn only_the_stored_namespace_frame_describes_the_package_path_table() -> Result<(), String> {
    let stored = namespace_descriptions_for_signature(false, false, false, false, false, true);
    let published = namespace_descriptions_for_signature(false, false, false, false, false, false);
    assert!(
        stored.len() > published.len() + 2,
        "stored namespaces also describe retained source facts"
    );
    assert!(describes(&stored, PUBLICATION_INPUTS)?);
    assert!(!describes(&published, PUBLICATION_INPUTS)?);
    let before_type_ref = published.len() - 1;
    for slot in (0..before_type_ref).filter(|slot| *slot != NAMESPACE_INTERFACE_DESCRIPTION) {
        assert_eq!(stored[slot], published[slot], "slot {slot} moved");
    }
    assert_eq!(stored.last(), published.last());
    Ok(())
}
