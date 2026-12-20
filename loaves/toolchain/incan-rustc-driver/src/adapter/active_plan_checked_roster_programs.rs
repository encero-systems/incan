//! Programs whose operations were selected outside the declared native roster, compiled and run end to end.

use super::program_tests::verify_checked_program;

/// A tuple-keyed dictionary probes, inserts and reads through its declared key helpers.
const TUPLE_KEYS: &str = concat!(
    "def main() -> int:\n",
    "    mut contexts: Dict[tuple[str, str], int] = {}\n",
    "    key = (\"compiler\", \"project\")\n",
    "    if key not in contexts:\n",
    "        contexts[key] = 1\n",
    "    assert contexts[key] == 1\n",
    "    return 0\n",
);

/// A lent optional scalar's payload compares with an owned scalar, directly and in a closed generic instance.
const BORROWED_OPTION_SCALAR: &str = concat!(
    "from rust::incan_std_primitives::collections import list_get\n\n",
    "model Ring[T with (Clone, Eq)]:\n",
    "    slots: list[Option[T]] = []\n\n",
    "    def holds(self, value: T) -> bool:\n",
    "        for position in range(len(self.slots)):\n",
    "            slot: Borrowed[Option[T]] = list_get(self.slots, position)\n",
    "            match slot:\n",
    "                Some(stored) =>\n",
    "                    if stored == value:\n",
    "                        return true\n",
    "                None => pass\n",
    "        return false\n\n",
    "def contains_borrowed(slots: list[Option[int]], value: int) -> bool:\n",
    "    for position in range(len(slots)):\n",
    "        slot: Borrowed[Option[int]] = list_get(slots, position)\n",
    "        match slot:\n",
    "            Some(stored) =>\n",
    "                if stored == value:\n",
    "                    return true\n",
    "            None => pass\n",
    "    return false\n\n",
    "def main() -> int:\n",
    "    ring = Ring[int](slots=[Some(1), None, Some(7)])\n",
    "    assert ring.holds(7)\n",
    "    assert not ring.holds(2)\n",
    "    assert contains_borrowed(ring.slots, 7)\n",
    "    assert not contains_borrowed(ring.slots, 2)\n",
    "    return 0\n",
);

/// A tuple key reaches its probe, insert and read helpers through the declared roster.
#[test]
fn checked_tuple_keys_use_their_declared_helpers() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TUPLE_KEYS, "tuple-keys")
}

/// A lent scalar payload compares with an owned scalar of its type.
#[test]
fn checked_borrowed_scalar_payloads_compare_by_value() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(BORROWED_OPTION_SCALAR, "borrowed-option-scalar")
}
