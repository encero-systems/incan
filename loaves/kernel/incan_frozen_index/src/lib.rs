//! Shared fingerprints and bucket storage for keys baked into frozen collections.

/// A deterministic fingerprint over an admitted key's values, independent of host integer width and byte order.
pub struct Fingerprint(u64);

impl Fingerprint {
    /// Start a fingerprint at the FNV-1a offset basis.
    pub fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Append one fixed-width scalar or a sequence length.
    pub fn word(&mut self, value: u128) {
        self.write(&value.to_le_bytes());
    }

    /// Append a length-delimited byte sequence, including embedded zero bytes.
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u128);
        self.write(bytes);
    }

    /// Finish without retaining any part of the key.
    pub fn finish(self) -> u64 {
        self.0
    }

    /// Mix each byte once using FNV-1a.
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.push_byte(byte);
        }
    }

    /// Append a byte when the caller reads a byte sequence through a wider literal carrier.
    pub fn push_byte(&mut self, byte: u8) {
        self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
}

impl Default for Fingerprint {
    /// Start an empty fingerprint.
    fn default() -> Self {
        Self::new()
    }
}

/// A key whose equality has a fingerprint the compiler can also compute for its baked value.
pub trait FrozenKey {
    /// Append this key's primitive components, in equality order.
    fn fingerprint_into(&self, state: &mut Fingerprint);

    /// Hash the probe once before selecting candidates.
    fn fingerprint(&self) -> u64 {
        let mut state = Fingerprint::new();
        self.fingerprint_into(&mut state);
        state.finish()
    }
}

macro_rules! integer_keys {
    ($($ty:ty => $wide:ty),+ $(,)?) => {$(
        impl FrozenKey for $ty {
            /// Widen without losing any integer bits.
            fn fingerprint_into(&self, state: &mut Fingerprint) {
                state.word(u128::from_le_bytes((*self as $wide).to_le_bytes()));
            }
        }
    )+};
}

integer_keys!(
    i8 => i128, i16 => i128, i32 => i128, i64 => i128, i128 => i128, isize => i128,
    u8 => u128, u16 => u128, u32 => u128, u64 => u128, u128 => u128, usize => u128,
);

impl FrozenKey for bool {
    /// Feed the boolean's exact scalar value.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        state.word(u128::from(*self));
    }
}

impl FrozenKey for f32 {
    /// Feed float bits, using the same bits for both zeros because they compare equal.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        state.word(if *self == 0.0 { 0 } else { u128::from(self.to_bits()) });
    }
}

impl FrozenKey for f64 {
    /// Feed float bits, using the same bits for both zeros because they compare equal.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        state.word(if *self == 0.0 { 0 } else { u128::from(self.to_bits()) });
    }
}

impl FrozenKey for str {
    /// Feed the UTF-8 bytes of the key.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        state.bytes(self.as_bytes());
    }
}

impl FrozenKey for String {
    /// Use the same fingerprint as borrowed text.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        self.as_str().fingerprint_into(state);
    }
}

impl FrozenKey for [u8] {
    /// Feed the bytes in order.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        state.bytes(self);
    }
}

impl FrozenKey for Vec<u8> {
    /// Use the same fingerprint as the baked byte slice.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        self.as_slice().fingerprint_into(state);
    }
}

macro_rules! tuple_keys {
    ($name:ident:$slot:tt $(, $rest:ident:$next:tt)*) => {
        impl<$name: FrozenKey $(, $rest: FrozenKey)*> FrozenKey for ($name, $($rest,)*) {
            /// Feed each component once, preserving tuple field order.
            fn fingerprint_into(&self, state: &mut Fingerprint) {
                self.$slot.fingerprint_into(state);
                $(self.$next.fingerprint_into(state);)*
            }
        }
    };
}

tuple_keys!(A:0);
tuple_keys!(A:0, B:1);
tuple_keys!(A:0, B:1, C:2);
tuple_keys!(A:0, B:1, C:2, D:3);
tuple_keys!(A:0, B:1, C:2, D:3, E:4);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10);
tuple_keys!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11);

/// Build bucket offsets followed by row ordinals in bucket order. Equal hashes preserve declaration order.
pub fn bake_buckets(hashes: &[u64]) -> Vec<usize> {
    if hashes.is_empty() {
        return Vec::new();
    }
    let count = hashes.len().next_power_of_two();
    let mut offsets = vec![0; count + 1];
    for &hash in hashes {
        offsets[bucket(hash, count) + 1] += 1;
    }
    for position in 1..offsets.len() {
        offsets[position] += offsets[position - 1];
    }
    let mut positions = offsets[..count].to_vec();
    let first_row = offsets.len();
    offsets.resize(first_row + hashes.len(), 0);
    for (row, &hash) in hashes.iter().enumerate() {
        let position = &mut positions[bucket(hash, count)];
        offsets[first_row + *position] = row;
        *position += 1;
    }
    offsets
}

/// Select the target-independent bucket. Blend the upper hash bits before applying the table's power-of-two mask.
pub fn bucket(hash: u64, count: usize) -> usize {
    let mixed = hash ^ (hash >> 32);
    (mixed as usize) & (count - 1)
}

/// Read the bucket's row ordinals from the baked offsets and rows.
pub fn candidates(index: &[usize], rows: usize, hash: u64) -> &[usize] {
    let count = index.len() - rows - 1;
    let selected = bucket(hash, count);
    let first_row = count + 1;
    &index[first_row + index[selected]..first_row + index[selected + 1]]
}
