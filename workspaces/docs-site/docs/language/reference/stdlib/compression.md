# std.compression reference

`std.compression` provides codec-based compression and decompression for byte payloads, `BytesIO` streams, and `std.fs.File` handles.

```incan
from std.compression import gzip, decompress_auto, Codec
from std.io import BytesIO
```

Use explicit codec modules when the data format is known. Use autodetection only when the input may be one of several framed formats and the caller is willing to handle a no-match error.

## Codec Modules

`std.compression` exposes these codec namespaces:

| Namespace | Format |
| --------- | ------ |
| `gzip` | gzip-wrapped deflate |
| `zlib` | zlib-wrapped deflate |
| `deflate` | raw deflate |
| `zstd` | zstd frames |
| `bz2` | bzip2 streams |
| `lzma` | XZ/LZMA-family streams |
| `snappy` | framed Snappy |
| `snappy.raw` | raw Snappy blocks for advanced interop |
| `brotli` | one Brotli stream (RFC 7932) |

Each top-level codec namespace exposes one-shot helpers: `compress(payload, level=None)` and `decompress(payload)`.

Decoding gzip, bzip2 or xz input, one-shot or streaming, decodes every concatenated member. zlib and raw deflate input with bytes after the end of its stream is refused with `invalid_data`, and input that ends inside a stream is refused with `truncated_input`. Autodetection decodes as the detected codec does.

Brotli input is one stream, which ends with the meta-block whose `ISLAST` bit is set. Input that ends before that meta-block is complete is refused with `truncated_input`. Malformed input, even when it is also short, and bytes after the end of the stream, a second stream included, are refused with `invalid_data`.

The default `snappy` namespace uses framed Snappy. Raw Snappy is available under `std.compression.snappy.raw` and is not part of autodetection.

## Streaming

Every required codec module exposes stream helpers over `std.io.BytesIO` and `std.fs.File`.

`compress_stream(source, target, level=None, chunk_size=65536)` reads plain bytes from `source` and writes compressed bytes to `target`. `decompress_stream(source, target, chunk_size=65536)` reads compressed bytes and writes plain bytes.

`chunk_size` must be positive. A non-positive value returns a `CompressionError` with `kind == "invalid_chunk_size"`.

## Levels

`level=None` selects the codec default.

| Codec | Supported levels |
| ----- | ---------------- |
| `gzip`, `zlib`, `deflate`, `bz2`, `lzma` | `0` through `9` |
| `zstd` | `-7` through `22` |
| `brotli` | `0` through `11`; the default is `11` |
| `snappy`, `snappy.raw` | no configurable level |

Codecs with numeric levels return `CompressionError(kind="invalid_level", ...)` for out-of-range values. Snappy returns `CompressionError(kind="unsupported_option", ...)` when a level is supplied.

## Autodetection

Autodetection is explicit and decompression-only.

`decompress_auto(data, allowed=Codec.all())` returns `(Codec, bytes)`. `decompress_auto_stream(source, target, allowed=Codec.all(), chunk_size=65536)` writes the decoded stream to `target` and returns the detected `Codec`.

The `allowed` list is binding. An empty list or a payload whose signature does not match any allowed codec returns `CompressionError(kind="unsupported_codec", ...)`.

Autodetection uses signatures and framing bytes only. It does not inspect file extensions, paths, or MIME types, and never selects raw deflate, raw Snappy or Brotli. `Codec.all()` contains `Codec.Deflate` and `Codec.Brotli`, and neither ever matches.

## Errors

Fallible helpers return `Result[..., CompressionError]`.

| Field | Meaning |
| ----- | ------- |
| `kind` | Stable category such as `invalid_data`, `truncated_input`, `unsupported_codec`, `unsupported_option`, `invalid_level`, `invalid_chunk_size`, `io`, or `backend`. |
| `codec` | The codec involved in the failure, when known. |
| `operation` | The operation that failed, such as `compress`, `decompress_stream`, or `decompress_auto_stream`. |
| `detail` | Backend or stdlib validation detail for diagnostics. |

## Boundaries

`std.compression` does not provide archive containers such as ZIP or TAR, dictionary training APIs, authenticated encryption, checksums, or password hashing.

## See Also

- [Compress and decompress data](../../how-to/compression.md)
- [`std.io` reference](io.md)
- [`std.fs` reference](fs.md)
- [`std.encoding` reference](encoding.md)
