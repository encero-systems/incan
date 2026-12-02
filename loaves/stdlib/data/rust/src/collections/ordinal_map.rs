//! Rust support for generated `std.collections.OrdinalMap` modules.
//!
//! The user-facing type and public API are authored in `loaves/stdlib/data/src/collections.incn`. This module only
//! supplies the crate-local Rust fragment that generated `std.collections` modules splice in when they need borrowed
//! string-key lookup without exposing borrow syntax in Incan source.

/// Add private-field-aware string lookup helpers to a generated `std.collections.OrdinalMap[str]`.
///
/// The macro must be expanded inside the generated `std.collections` module because the map's compact storage fields
/// are intentionally private to that module. Keeping this body in `incan_std_data` avoids embedding the implementation
/// details in backend emission while still letting codegen route concrete `OrdinalMap[str]` calls to borrowed probes.
#[doc(hidden)]
#[macro_export]
macro_rules! __incan_ordinal_map_string_fast_impls {
    ($missing_ordinal:path, $ordinal_map_error:path) => {
        impl OrdinalMap<String> {
            /// Return whether an ordinal-map key matching the provided string exists.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_contains_str(&self, key: &str) -> bool {
                self.__incan_ordinal_find_str(key, true) >= 0
            }

            /// Return an ordinal-map value for indexing syntax or raise a key error.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_getitem_str(&self, key: &str) -> i64 {
                match self.__incan_ordinal_require_str(key) {
                    Ok(value) => value,
                    Err(_) => $missing_ordinal(),
                }
            }

            /// Return an optional ordinal-map value for the provided string key.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_get_str(&self, key: &str) -> Option<i64> {
                let index = self.__incan_ordinal_find_str(key, true);
                if index < 0 {
                    None
                } else {
                    Some(self.__incan_ordinal_at_fast(index))
                }
            }

            /// Return an ordinal-map value for a required string key or raise a key error.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_require_str(&self, key: &str) -> Result<i64, OrdinalMapError> {
                match self.__incan_ordinal_get_str(key) {
                    Some(value) => Ok(value),
                    None => Err($ordinal_map_error(
                        OrdinalMapErrorKind::MissingKey.clone(),
                        "OrdinalMap key is not present".to_string(),
                        -1i64,
                    )),
                }
            }

            /// Return an ordinal-map value for a known-present string key without rechecking presence.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_get_unchecked_str(&self, key: &str) -> i64 {
                let index = self.__incan_ordinal_find_str(key, false);
                if index < 0 {
                    $missing_ordinal()
                } else {
                    self.__incan_ordinal_at_fast(index)
                }
            }

            /// Return optional ordinal-map values for a sequence of string keys.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_get_many_str(&self, keys: &[String]) -> Vec<Option<i64>> {
                let mut out = Vec::with_capacity(keys.len());
                for key in keys {
                    out.push(self.__incan_ordinal_get_str(key.as_str()));
                }
                out
            }

            /// Return required ordinal-map values for a sequence of string keys or raise on the first miss.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_require_many_str(&self, keys: &[String]) -> Result<Vec<i64>, OrdinalMapError> {
                let mut out = Vec::with_capacity(keys.len());
                for (index, key) in keys.iter().enumerate() {
                    match self.__incan_ordinal_get_str(key.as_str()) {
                        Some(value) => out.push(value),
                        None => {
                            return Err($ordinal_map_error(
                                OrdinalMapErrorKind::MissingKey.clone(),
                                "OrdinalMap key is not present".to_string(),
                                i64::try_from(index).unwrap_or(i64::MAX),
                            ));
                        }
                    }
                }
                Ok(out)
            }

            /// Return ordinal-map values for known-present string keys without rechecking presence.
            #[doc(hidden)]
            #[inline]
            pub fn __incan_ordinal_get_many_unchecked_str(&self, keys: &[String]) -> Vec<i64> {
                let mut out = Vec::with_capacity(keys.len());
                for key in keys {
                    out.push(self.__incan_ordinal_get_unchecked_str(key.as_str()));
                }
                out
            }

            /// Find the ordinal-map slot for a string key using compact key metadata.
            #[inline]
            fn __incan_ordinal_find_str(&self, key: &str, verify_exact: bool) -> i64 {
                if self.slot_count_value == 0 {
                    return -1i64;
                }

                let key_bytes = key.as_bytes();
                let hash = $crate::collections::__private::ordinal_key_hash_bytes(key_bytes);
                let mut slot = hash % self.slot_count_value;
                let mut probes = 0i64;

                while probes < self.slot_count_value {
                    let encoded = self.__incan_ordinal_slot_at_fast(slot);
                    if encoded == 0 {
                        return -1i64;
                    }

                    let record_index = encoded - 1i64;
                    if self.__incan_ordinal_hash_at_fast(record_index) == hash
                        && (!verify_exact || self.__incan_ordinal_key_bytes_equal_str(record_index, key_bytes))
                    {
                        return record_index;
                    }

                    slot = (slot + 1i64) % self.slot_count_value;
                    probes += 1i64;
                }

                -1i64
            }

            /// Return the ordinal-map value at a precomputed slot index.
            #[inline]
            fn __incan_ordinal_at_fast(&self, record_index: i64) -> i64 {
                let Ok(position) = usize::try_from(record_index) else {
                    return $missing_ordinal();
                };
                if let Some(value) = self.ordinal_values.get(position) {
                    *value
                } else {
                    self.__incan_ordinal_read_compact_int_fast(
                        self.ordinals.as_slice(),
                        record_index * self.ordinal_width,
                        self.ordinal_width,
                    )
                }
            }

            /// Return the compact hash stored for a precomputed ordinal-map slot.
            #[inline]
            fn __incan_ordinal_hash_at_fast(&self, record_index: i64) -> i64 {
                usize::try_from(record_index)
                    .ok()
                    .and_then(|position| self.hash_values.get(position))
                    .copied()
                    .unwrap_or(-1i64)
            }

            /// Return the compact slot metadata stored at a precomputed ordinal-map offset.
            #[inline]
            fn __incan_ordinal_slot_at_fast(&self, slot_index: i64) -> i64 {
                let Ok(slot_position) = usize::try_from(slot_index) else {
                    return 0i64;
                };
                if let Some(value) = self.slot_values.get(slot_position) {
                    *value
                } else {
                    self.__incan_ordinal_read_compact_int_fast(
                        self.slots.as_slice(),
                        slot_index * self.slot_width,
                        self.slot_width,
                    )
                }
            }

            /// Return whether the compact key bytes at an offset match the provided string key.
            #[inline]
            fn __incan_ordinal_key_bytes_equal_str(&self, record_index: i64, key_bytes: &[u8]) -> bool {
                let Ok(position) = usize::try_from(record_index) else {
                    return false;
                };
                if let Some(stored) = self.key_byte_values.get(position) {
                    return stored.as_slice() == key_bytes;
                }

                let start = self.__incan_ordinal_read_compact_int_fast(
                    self.key_offsets.as_slice(),
                    record_index * self.key_offset_width,
                    self.key_offset_width,
                );
                let end = self.__incan_ordinal_read_compact_int_fast(
                    self.key_offsets.as_slice(),
                    (record_index + 1i64) * self.key_offset_width,
                    self.key_offset_width,
                );
                // A negative offset names no key, and an end before its start selects no bytes.
                let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                    return false;
                };
                match self.key_records.get(start..end) {
                    Some(stored) => stored == key_bytes,
                    None => false,
                }
            }

            /// Read a compact little-endian integer from ordinal-map metadata.
            #[inline]
            fn __incan_ordinal_read_compact_int_fast(&self, data: &[u8], offset: i64, width: i64) -> i64 {
                let Ok(offset) = usize::try_from(offset) else {
                    return 0i64;
                };
                let byte = |index: usize| i64::from(data.get(offset + index).copied().unwrap_or(0));
                let mut value = byte(0);
                if width >= 2 {
                    value += byte(1) * 256i64;
                }
                if width >= 4 {
                    value += byte(2) * 65_536i64;
                    value += byte(3) * 16_777_216i64;
                }
                if width >= 8 {
                    value += byte(4) * 4_294_967_296i64;
                    value += byte(5) * 1_099_511_627_776i64;
                    value += byte(6) * 281_474_976_710_656i64;
                    value += byte(7) * 72_057_594_037_927_936i64;
                }
                value
            }
        }
    };
}
