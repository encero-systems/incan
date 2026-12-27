# RFC 181: `std.compression.brotli` — Brotli streams

- **Status:** Implemented
- **Created:** 2026-12-18
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 061 (`std.compression`), whose codec set and conventions this RFC extends
    - RFC 125 (the Loaf registry), which supplies the backend as adopted Loaves
- **Issue:** [#4618](https://github.com/encero-systems/incan/issues/4618)
- **RFC PR:** [#4713](https://github.com/encero-systems/incan/pull/4713), [#4762](https://github.com/encero-systems/incan/pull/4762)
- **Written against:** v0.6
- **Shipped in:** v0.6

## Summary

`std.compression` gains a `brotli` codec module that compresses and decompresses single Brotli streams as defined by IETF RFC 7932. It has the same four helpers as every other codec module: `compress`, `decompress`, `compress_stream` and `decompress_stream`. `Codec` gains a `Brotli` variant. Brotli is never autodetected, because a Brotli stream carries no signature.

## Motivation

RFC 061 chose its codecs for files and data pipelines: gzip, zlib, deflate, zstd, bzip2, XZ and Snappy. Brotli is the one widely deployed general-purpose format it leaves out, and two ordinary jobs need it:

- **Web payloads.** `br` is a standard HTTP content encoding. A program that serves or fetches such a payload has to produce or read Brotli.
- **Web fonts.** WOFF2 compresses its font data with Brotli. A program that reads or writes WOFF2, such as a font subsetter, cannot avoid it.

Today an Incan program that meets either case has no standard route. It must declare its own Rust dependency and write its own error mapping, which repeats work the other seven codecs already share.

## Goals

- Add `std.compression.brotli` with one-shot and streaming helpers that match the other codec modules in name, signature and error type.
- Add `Codec.Brotli` so a `CompressionError` can name the codec.
- State how levels, truncated input and trailing bytes behave.
- Keep autodetection honest: Brotli is never guessed.

## Non-Goals

- **WOFF2.** This RFC supplies the compression a WOFF2 reader or writer needs. The container format is not part of `std.compression`.
- **Shared or custom dictionaries.** Only the format's built-in dictionary is used.
- **Window-size and encoder-mode options.** The encoder uses one fixed window and the generic mode.
- **Large-window Brotli.** The extension beyond RFC 7932 is not produced.
- **Concatenated streams.** RFC 7932 defines no multi-stream container, so none is read or written.

## Guide-level explanation

Brotli works like the other codec modules:

```incan
from std.compression import brotli

def pack(page: bytes) -> Result[bytes, brotli.CompressionError]:
    return brotli.compress(page)
```

`compress` takes an optional level from `0` (fastest) through `11` (smallest). With no level it uses `11`, the format's reference default. That default favors size over speed; a program that compresses on a hot path should pass a lower level.

```incan
fast = brotli.compress(page, Some(4))?
plain = brotli.decompress(fast)?
```

The stream helpers move data between `BytesIO` and `File` values in bounded steps:

```incan
from std.compression import brotli
from std.io import BytesIO

packed = BytesIO()
brotli.compress_stream(BytesIO(page), packed)?
```

Autodetection never chooses Brotli. A program that might receive Brotli decides that from outside the bytes, for example from a `Content-Encoding` header or a file format's own layout, and calls `brotli.decompress` itself.

## Reference-level explanation

### Module surface

`std.compression.brotli` must expose:

- `compress(data: bytes, level: Option[int] = None) -> Result[bytes, CompressionError]`
- `decompress(data: bytes) -> Result[bytes, CompressionError]`
- `compress_stream(source, target, level: Option[int] = None, chunk_size: int = 65536) -> Result[None, CompressionError]`
- `decompress_stream(source, target, chunk_size: int = 65536) -> Result[None, CompressionError]`

`source` and `target` are each a `BytesIO` or a `File`, as in the other codec modules. The module must publish `Codec`, `CompressionError` and `File` under its own name, as the other codec modules do.

### Output format

`compress` and `compress_stream` must produce exactly one complete Brotli stream that any RFC 7932 decoder accepts. The output must not use a shared dictionary or the large-window extension. Compressing empty input must produce a valid stream that decompresses to empty output.

### Levels

A level must be an integer from `0` through `11`. `None` must select `11`. Any other value must be refused with `kind == "invalid_level"` before any input is read.

The bytes produced at a given level are not part of the contract. Only their decompressed value is.

### Decompression

`decompress` and `decompress_stream` must accept one Brotli stream. They must refuse:

- input that is not a Brotli stream, with `kind == "invalid_data"`;
- input that continues after the stream ends, with `kind == "invalid_data"`;
- input that ends before the stream does, with `kind == "truncated_input"`.

A stream ends with the meta-block whose `ISLAST` bit is set (IETF RFC 7932, section 9.2). Input that runs out before that meta-block is complete is truncated, and so is empty input. Input with a malformed field before that point is invalid, even if it is also short. The kind must follow from the decoder's state when the input runs out, not from the wording of a backend's error message.

### Streaming

`chunk_size` must be positive, and a non-positive value must be refused with `kind == "invalid_chunk_size"` before either stream is touched. A stream helper may have written part of its output to `target` before it reports a decoding failure.

### Codec identity and autodetection

`Codec` must gain the variant `Brotli` with the value `"brotli"`. `Codec.all()` must include it, after the existing members, so the list remains every codec.

`decompress_auto` and `decompress_auto_stream` must never select `Codec.Brotli`, whatever the `allowed` list holds. Input that matches no allowed signature is refused with `kind == "unsupported_codec"`, as today.

## Design details

### Why Brotli is in `Codec.all()` and still never detected

`Codec.all()` is the default `allowed` filter for autodetection, and it already contains `Codec.Deflate`, which has no signature and never matches. Brotli follows that precedent. Leaving Brotli out would make `all()` mean "every codec except one", and callers who build tables keyed by codec would have to add it by hand.

### Why the default level is 11

The other codec modules use their format's conventional default. For Brotli that is quality `11`. A lower default would be faster, but it would surprise anyone comparing output size against other Brotli tools, and the level argument is already there for callers who want speed.

### Why truncated input is `truncated_input`

The other codecs tell a cut-off stream apart from a corrupt one, and a caller reading from a network or a partial file acts differently on each: it waits for more bytes or retries the transfer, rather than rejecting the source. Brotli can promise the same distinction without depending on one decoder's internals, because the format itself marks the last meta-block. Every conforming decoder knows whether it has reached that meta-block when the input runs out.

### Compatibility

The change is additive for programs that do not match on `Codec` exhaustively. A program with an exhaustive `match` over `Codec` gains one unhandled variant and must add an arm. The standard library's own matches are the only ones known to be affected.

## Alternatives considered

- **Leave Brotli to third-party Loaves.** Rejected: the error type, the stream helpers and the level conventions would be reimplemented by each user, and WOFF2 tooling written in Incan would depend on a package outside the standard set for a format the web treats as basic.
- **Leave `Codec.Brotli` out of `Codec.all()`.** Rejected for the reason given under Design details.
- **Detect Brotli heuristically.** Rejected: any byte sequence can begin a Brotli stream, so a heuristic would decode non-Brotli input into garbage without an error.
- **Expose window size and encoder mode now.** Deferred: no current use needs them, and a later RFC can add optional parameters without breaking this surface.
- **Default to a mid-range level.** Rejected for the reason given under Design details.

## Drawbacks

- The standard packages gain one more backend and its dependency closure, which adds to the size of an installed toolchain.
- Level `11` is slow on large inputs, and it is the default.
- Every exhaustive `match` over `Codec` needs a new arm.

## Implementation architecture

*(Non-normative.)* The recommended shape is the one every existing codec module uses: a thin Incan module over an existing pure-Rust Brotli implementation reached through Rust interop, with the backend supplied as adopted Loaves from the registry and pinned in the release's registry supply. No new authored Rust is needed.

## Layers affected

- **Typechecker / Symbol resolution**: the standard-library namespace registry lists `brotli` as a submodule of `std.compression`.
- **Stdlib / Runtime (the `incan_std_<component>` facets)**: the compression component gains the module, the `Codec` variant, the autodetection arms that decline Brotli, and one backend dependency.
- **LSP / Tooling**: the release's declared registry supply gains the backend and its dependencies; completion picks the module up from the registry.
- **Documentation**: the `std.compression` reference and how-to list the codec, its levels and its refusals.

## Progress Checklist

### Stdlib / Runtime

- [x] `std.compression.brotli` with `compress`, `decompress`, `compress_stream` and `decompress_stream`, publishing `Codec`, `CompressionError` and `File`.
- [x] `Codec.Brotli` with the value `"brotli"`, last in `Codec.all()`.
- [x] Levels `0` through `11`, `None` selecting `11`, and `invalid_level` before any input is read.
- [x] Decoding refusals follow the decoder's state: `truncated_input` for input that ends before the last meta-block, `invalid_data` for malformed fields and for bytes after the stream.
- [x] Stream helpers with bounded buffers and `invalid_chunk_size` before either stream is touched.
- [x] `decompress_auto` and `decompress_auto_stream` never select `Codec.Brotli`.

### Typechecker / Symbol resolution

- [x] The standard-library namespace registry lists `brotli` under `std.compression`.

### Tooling

- [x] The release's declared registry supply carries the backend and its dependencies.

### Tests

- [x] Round trips through both entry forms, level and chunk-size refusals, truncated, malformed and trailing input, autodetection refusal and `Codec.all()` order.
- [x] Check and behavior cases for the module surface and codec names.

### Docs

- [x] The `std.compression` reference and how-to list the codec, its levels and its refusals.
- [x] Release notes entry.

## Design Decisions

- **`None` selects level `11`.** It is the format's reference default, and the level argument is there for callers who compress on a request path.
- **Truncated Brotli input reports `truncated_input`,** as the other codecs do. The format's `ISLAST` bit defines where a stream ends, so the distinction does not tie the contract to one decoder.
- **`Codec.all()` includes `Codec.Brotli`.** `all()` stays "every codec", as it already is with `Codec.Deflate`, which is never detected either.
