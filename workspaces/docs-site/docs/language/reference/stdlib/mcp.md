# `std.mcp`

## `IntegerBounds`

Fields are `minimum: int` and `maximum: int`, both inclusive. A tool specification that supplies bounds must declare exactly one integer argument. Bounds must be in ascending order.

## `ToolSpec`

| Field | Type and default |
| --- | --- |
| `name` | `str` |
| `description` | `str` |
| `fields` | `FrozenList[FieldInfo]` |
| `read_only` | `bool` |
| `open_world` | `bool` |
| `integer_bounds` | `Option[IntegerBounds] = None` |

`to_json_value(self) -> Result[JsonValue, str]` returns an object with `name`, `description`, `inputSchema` and `annotations`. The schema accepts fields with type `str` or `int` under their wire names. Fields without defaults are required. Duplicate wire names, unsupported field types and invalid integer bounds return `Err`. The annotations expose `readOnlyHint` and `openWorldHint`.

## `closed_tool_arguments`

`closed_tool_arguments(arguments: JsonValue, declared: FrozenList[FieldInfo]) -> Result[Dict[str, JsonValue], str]` returns the fields of a JSON object when every key is a declared wire name. Other JSON values or undeclared keys return `Err`. Missing fields and field values are left for the caller to validate.
