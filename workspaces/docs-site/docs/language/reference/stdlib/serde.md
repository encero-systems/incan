# `std.serde`

The JSON traits are declared in `std.serde.json`.

| Trait | Method | Contract |
| --- | --- | --- |
| `Serialize` | `to_json(self) -> str` | Encodes the value as JSON using its serialization implementation. Derived models serialize fields in declaration order. |
| `Deserialize` | `from_json(json_str: str) -> Result[Self, str]` | Decodes a JSON string into a value. Derived models match fields by name. Invalid input returns an error string. |
