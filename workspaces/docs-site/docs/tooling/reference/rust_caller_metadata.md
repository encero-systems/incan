# Caller metadata constants

The caller namespaces expose immutable metadata bytes for the selected caller artifact.

## Constants

| Path | Type | Payload |
| --- | --- | --- |
| `LIBRARY::caller::METADATA` | `&[u8]` | A binary Crumb caller receipt with the library alternative. |
| `incan::caller::METADATA` | `&[u8]` | A binary Crumb caller receipt with the standard-library alternative. |

Each constant contains the complete encoded receipt. Its bytes have static lifetime and are not a UTF-8 text or JSON representation.

## Receipt

The Crumb declaration is `incan.caller-receipt/1`. The receipt has the following fields:

| Field | Type | Contract |
| --- | --- | --- |
| `schema` | string | `incan.oven.rust-caller/3` |
| `abi` | string | `incan.rust-caller/3` |
| `package_name` | string | Selected library package, or `incan_caller_std` for the standard-library caller. |
| `package_version` | string | Selected package version. |
| `compiler_version_range` | string | Required compiler version range. |
| `caller_facet_id` | string | Caller facet identity. |
| `caller_abi_version` | string | Selected caller ABI identity. |
| `caller_unit` | string | Selected caller unit identity. |
| `target` | string | Caller target. |
| `profile` | string | Caller build profile. |
| `library` | optional record | Library receipt; present only for a library caller. |
| `standard` | optional record | Standard-library receipt; present only for the standard-library caller. |

Exactly one of `library` and `standard` is present. The library record contains selected callee and support identities, features, exports, nominal types, panic policy, selected items and source mappings. The standard-library record contains selected callees, source mappings, call modes and host capabilities.
