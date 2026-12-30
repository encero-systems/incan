# std.compression reference

`std.compression` compresses and decompresses byte payloads and binary streams. It exports `Codec`, `CompressionError`, `decompress_auto`, `decompress_auto_stream` and the codec modules below.

## Codec modules

| Module | Format |
| --- | --- |
| `gzip` | gzip-wrapped deflate |
| `zlib` | zlib-wrapped deflate |
| `deflate` | raw deflate |
| `zstd` | Zstandard frames |
| `bz2` | bzip2 streams |
| `lzma` | XZ/LZMA-family streams |
| `snappy` | framed Snappy |
| `snappy.raw` | raw Snappy blocks |
| `brotli` | one Brotli stream |

Every codec module exports `Codec` and `CompressionError`. Each top-level codec module also exports `File`, the `std.fs.File` type. `snappy.raw` has the two byte helpers only.

### Byte helpers

```incan
compress(data: bytes, level: Option[int] = None) -> Result[bytes, CompressionError]
decompress(data: bytes) -> Result[bytes, CompressionError]
```

`compress` returns encoded bytes; `decompress` returns plain bytes. The level ranges and decoding boundaries below apply to these helpers and their streaming counterparts. Empty input compresses to valid encoded bytes that decompress to empty output.

### Stream helpers

```incan
compress_stream(
    source: Union[BytesIO, File],
    target: Union[BytesIO, File],
    level: Option[int] = None,
    chunk_size: int = 65536,
) -> Result[None, CompressionError]

decompress_stream(
    source: Union[BytesIO, File],
    target: Union[BytesIO, File],
    chunk_size: int = 65536,
) -> Result[None, CompressionError]
```

`BytesIO` is `std.io.BytesIO`; `File` is `std.fs.File`. `compress_stream` reads plain bytes from the source's current position and writes compressed bytes at the target's current position. `decompress_stream` reads compressed bytes and writes plain bytes. Success returns `Ok(None)`. Neither helper closes either stream. A decoding failure may leave partial output in the target.

`chunk_size` is the maximum number of output bytes moved in one step and must be positive. A non-positive value returns `invalid_chunk_size` before either stream is touched. There is no total decompressed-size limit.

### Levels

`None` selects the codec default. A numeric level outside its range returns `invalid_level` before input is read. A supplied Snappy level returns `unsupported_option`.

| Codec | Supported levels | Default |
| --- | --- | --- |
| `gzip`, `zlib`, `deflate`, `bz2`, `lzma` | `0` through `9` | `6` |
| `zstd` | `-7` through `22` | `0` |
| `brotli` | `0` through `11` | `11` |
| `snappy`, `snappy.raw` | `None` only | `None` |

### Decoding boundaries

Gzip, bzip2 and XZ decoding accepts every concatenated member. Zlib and raw deflate decoding refuses bytes after the stream with `invalid_data` and unfinished input with `truncated_input`. Autodetection has the selected codec's decoding behavior.

Brotli reads and writes exactly one complete stream, with the built-in dictionary, no shared dictionary and no large-window extension. No window-size or encoder-mode arguments are exposed. Encoded bytes at a particular level are not a stable contract.

A Brotli stream ends with the meta-block whose `ISLAST` bit is set. Input that ends before that block is complete returns `truncated_input`. A malformed field returns `invalid_data`, including when the input is also short. Bytes after the stream, including a second stream, return `invalid_data`. The error's `kind` is stable independently of `detail` wording.

## Codec

`Codec` is a string-valued enum. `value(self) -> str` returns the associated string.

| Variant | Value |
| --- | --- |
| `Codec.Gzip` | `"gzip"` |
| `Codec.Zlib` | `"zlib"` |
| `Codec.Deflate` | `"deflate"` |
| `Codec.Zstd` | `"zstd"` |
| `Codec.Bz2` | `"bz2"` |
| `Codec.Lzma` | `"lzma"` |
| `Codec.Snappy` | `"snappy"` |
| `Codec.Brotli` | `"brotli"` |

`Codec.all() -> list[Codec]` returns every variant in the table's order. Raw Snappy blocks share `Codec.Snappy`.

## Autodetection

```incan
decompress_auto(
    data: bytes,
    allowed: list[Codec] = Codec.all(),
) -> Result[tuple[Codec, bytes], CompressionError]

decompress_auto_stream(
    source: Union[BytesIO, File],
    target: Union[BytesIO, File],
    allowed: list[Codec] = Codec.all(),
    chunk_size: int = 65536,
) -> Result[Codec, CompressionError]
```

`decompress_auto` returns the detected codec and plain bytes. `decompress_auto_stream` writes plain bytes to the target and returns the codec. Its stream types, chunk validation and partial-output behavior are those of `decompress_stream`.

Detection selects the first signature match in `allowed` order. An empty list or input matching no allowed signature returns `unsupported_codec`. Detection uses framing bytes only, without inspecting file extensions, paths or MIME types. Raw deflate, raw Snappy blocks and Brotli are never selected, including when `allowed` contains only `Codec.Brotli` or `Codec.Deflate`.

## CompressionError

Fallible helpers return `Err(CompressionError)` on failure. The model implements the error interface and has these public fields:

| Field | Type | Contract |
| --- | --- | --- |
| `kind` | `str` | Stable category: `invalid_data`, `truncated_input`, `unsupported_codec`, `unsupported_option`, `invalid_level`, `invalid_chunk_size`, `io`, or `backend`. |
| `codec` | `Option[Codec]` | The codec involved, or `None` for an autodetection refusal before a codec is selected. |
| `operation` | `str` | The failed operation, such as `compress`, `decompress_stream` or `decompress_auto_stream`. |
| `detail` | `str` | Diagnostic detail; its wording is not stable. |

`CompressionError.message(self) -> str` returns `detail`. `CompressionError.source(self) -> Option[str]` returns `None`.

## Boundaries

`std.compression` provides no archive containers, dictionary training, authenticated encryption, checksums or password hashing.

## See also

- [Compress and decompress data](../../how-to/compression.md)
- [`std.io` reference](io.md)
- [`std.fs` reference](fs.md)
- [`std.encoding` reference](encoding.md)
