# Registry publication records

This pure Incan Loaf defines the registry's published record models and one typed COMIC codec. Production sources perform no IO. `ed25519` holds the one signature verification shared with Oven: `verify_ed25519(key, message, signature)` and `Ed25519Verifier.create(key)`, which decodes a key once for many signatures. It handles public values only and never signs. The supplied publisher models live in `common`, `events`, `event_*`, `statement`, `audit_feed`, `asset_manifest`, `policy`, `catalog`, `graph`, and `c_sysroot`. `registry_models` defines the real root and sparse index. Hosted workflow records are listed below.

`RecordCodec.comic[T with Walk](values: list[T]) -> Result[bytes, str]` prints an ordered document with shared descriptions. `RecordCodec.read[T with Reconstruct](data: bytes) -> Result[list[T], str]` restores only the requested declared type. For example:

```incan
from pub::incan_registry_contract import FileStatement, RecordCodec

encoded = RecordCodec.comic[FileStatement]([statement])?
restored = RecordCodec.read[FileStatement](encoded)?
```

Batch consumers use `RecordTypeReader.create(shapes: list[ShapeInfo]) -> Result[Self, str]` and `RecordWriter.create[T with Walk]() -> Result[Self, str]`. A reader's `read[T with Reconstruct](data: bytes) -> Result[list[T], str]` and `one[T with Reconstruct](data: bytes) -> Result[T, str]` admit each document's own description against its held roots. A writer's `comic[T with Walk](values: list[T]) -> Result[bytes, str]` requires the type selected at construction. `with_budget` on each type accepts an explicit construction `Budget`; later documents always use independent allowances. The one-shot `RecordCodec` methods delegate to these types.

```incan
reader = RecordTypeReader.create([ShapeInfo.of[FileStatement]()])?
writer = RecordWriter.create[FileStatement]()?
for body in documents:
    values = reader.read[FileStatement](body)?
    publications.append(writer.comic(values)?)
```

`EventReader.create() -> Self` starts a consumer-owned kind table. Hold one mutable reader and call `read(kind: str, data: bytes) -> Result[Event, str]` for every event. It builds each encountered kind's roots once, including the two alternatives for publish and adopt. Unknown kinds, wrong roots, cardinality and subject scopes retain the `EventFile.read` checks.

The compiler's checked shape supplies nominal, field, variant, and dependency identities. The manifest is the single declaration of this Loaf's provisional package identity. Every COMIC nominal path includes `n_<hex of complete closed selector>.<model name>` so models with the same display name under different package identities produce different publication bytes. The path is derived, never copied into source. Readers require the complete expected description closure and root selector, rejecting changed descriptions, unknown or duplicate fields, unknown variants, and missing required members.

The standard library handles typed row encoding, typed reconstruction, and all COMIC parsing and printing. A held codec shares one admitted binary dictionary across its documents; each row backing belongs to its document. dev.16 describes tuple-enum payload members using numeric names such as `0`, which its COMIC reader rejects as field labels. The sole text binding derives `item_0` from that checked position and translates its member identity at the text boundary. Named members and all nominal and variant identities retain the compiler's values. There is no per-model schema or constructor binding. Each operation has a shared allowance of 64 MiB of charged bytes, 4,194,304 charged elements, and 64 active levels; this accounts for protocol work and intermediate envelopes, rather than only the returned body size. Document values and backing are released on return. Held type descriptions live until the consumer releases the reader or writer; there is no global cache. Their recorded construction cost is charged against each document allowance without rebuilding them.

- An event file's root is its kind's own model (`PublishEvent`, `AssetEvent` and so on), so each file describes only that model; `Event` is the in-memory union and never a published root.

| file | records |
|---|---|
| events.incn | Event (the in-memory union) and the file-kind table |
| event_yank.incn | YankEvent, UnyankEvent, PublisherRequest |

`EventFile.comic(event: Event) -> Result[bytes, str]` writes one event rooted at its own kind's model. `EventFile.read(kind: str, data: bytes) -> Result[Event, str]` takes the kind from the file name, requires exactly one root, and refuses another model while naming both the expected and actual roots. `publish` admits `PublishEvent` for `crates-io` and `AuthoredPublishEvent` for a nonempty authored scope; `adopt` admits `AdoptEvent` for `crates-io` and `CloveAdoptEvent` for `c`. The other kinds use `FactEvent`, `AttestEvent`, `AssetEvent`, `YankEvent`, `UnyankEvent`, `AdvisoryEvent`, and `TrustedPublisherEvent` respectively. `c` and `crates-io` are reserved scopes. `Event` is the in-memory union and is never a published root. A yank and an unyank have distinct model identities even with identical fields. The reader parses once and shares the selected kind's checked model descriptions throughout reconstruction; it never constructs the union's description closure.

`RegistryRoot.comic()` and `RegistryRoot.read(bytes)` require one root with the publisher's bare hexadecimal `registry` and algorithm-prefixed base64 `root` string. `PackageIndex.comic(list[IndexVersion])` preserves input order. `PackageIndex.read(bytes, package)` decodes a package once and indexes its `(version, revision)` coordinates for repeated `select(version, revision)` calls. Duplicate coordinates, mixed packages, negative counts, simultaneous adoption and Clove provenance, and nonpositive adoption or Clove revisions are refused. `IndexVersion.revision()` returns the adoption revision, then the Clove revision, otherwise zero for an authored or not-yet-adopted publication. `CloveProvenance` carries its positive `revision` and the existing `DerivedFrom` record. Empty package documents select no versions.

Index source names follow the publisher: `version`, `rust_facet`, `kind`, `build_script`, and `default_features`. Fact summaries carry the binding fields flat. The real sample has no `requires` or `rust.build-script`, so those facts are optional; no requirement ranges or build-script state are synthesized. Absent executable-owner lists become empty lists, as the publisher's conventions prescribe. A file statement retains the original payload digest and raw signature; serializing that statement does not sign the newly encoded index. The registry must sign its newly published bytes through its normal signing route.

Canonical fixtures are generated from typed values under `loaves/toolchain/incan_registry_contract/tests/fixture_writer`. The root, five hashbrown index versions, and statement use only the supplied real fields. Other fixtures are explicitly synthetic. To regenerate the entire fixture set, run this single command from `loaves/toolchain/incan_registry_contract/tests/fixture_writer`:

```sh
oven update && incan run ./src/main.incn
```

Run `incan test tests --fail-on-empty` from `loaves/toolchain/incan_registry_contract/tests/fixture_writer`. The release test runner discovers these sources as tests of the nested consumer project. Tests start in their project’s root. The ordinary consumer Loaf exercises imported declaration identity, every published root type, every event tag, all tuple-payload alternatives, generated canonical bytes, complete typed state equality, and malformed-input refusals. All contract tests live in this ordinary consumer, including the unchanged offer-selection checks. The consumer keeps the published declarations under their real producer identity.

A registry tool can depend on this workspace member through RFC 117's `loaf`, `git`, and exact `rev` dependency form, selecting this manifest's project name and the immutable published commit. Keep the existing Oven and script path dependencies. Provider authentication, root pins, archive digests, and signature verification remain the consuming tool's responsibility.

## Hosted records

`handoffs` and `pins` hold the registry tool's own records (hand-offs between its workflow jobs and its workflow pins). The registry never publishes them, and no toolchain code reads the ones that tool writes. Two are written by a publisher's Oven for the registry to read: `YankRequest`, and `PublicationHandoff`, the `publication.comic` a release carries to say which of its assets are the source Loaf, the baked units with their `closure.comic`, or a yank request. They are hosted in this Loaf only until the registry tool builds with a toolchain under which it can encode models under its own scoped name; they then move into the tool, and these two modules are removed here in the same step.
## Segmented audit feed

`audit_feed` defines the version 2 publication models without IO or cryptography. Producers call `RecordCodec.comic[FeedHead]([head])`, `RecordCodec.comic[FeedSegment]([segment])`, or `RecordCodec.comic[FileStatement]([statement])`. Consumers call `RecordCodec.one[T](bytes)` to require exactly one complete root with the declared nominal identity. The supplied model files carry no codec methods.

The producer writes `audit/v2/head.comic` and `audit/v2/segments/000001.comic` onward. Every nonfinal segment contains `SEGMENT_SIZE` envelopes. Each summary contains the segment's first sequence, envelope count, final accumulator and `sha256:` digest of its complete COMIC bytes. Sequence numbers start at one.

`FeedHead.transition` is optional and `Transition.signature` is optional; an absent signature means awaiting signing and is refused by Oven. A feed with no transition starts at 64 zeroes. A segmented observation requires the same transition, including its presence and signature; Oven keeps no legacy observation and treats an older stored one as absent. The Loaf defines `SEGMENT_SIZE = 100` once. The model module documents the exact signed transition and accumulator line forms. A segment's `previous_head` is the accumulator immediately before its first envelope; the last summary's head is the signed checkpoint head. The producer and Oven own signature, digest and canonical line-form operations. They use the typed fields directly and never reconstruct an envelope by re-encoding COMIC.

The closed `Envelope` alternatives are Delegate, RevokeKey, Statement, Advisory and Revoke. Ordinary statements carry a file digest rather than a second copy of the event payload, and the event's subject, so a reader learns which package each event changed from the feed alone. An advisory withdrawal is an event of its own and names the advisory it clears in `withdraws`; a publication has none, and an absent optional field adds no accumulator line. Advisory and revocation reasons are bounded by `REASON_BYTES` on admission. Per-file statements retain their signed position, key, kind and payload digest; the consumer verifies the exact fetched bytes.

The fixture consumer exports `FeedWriter.head` and `FeedWriter.segment`, which write canonical test publications through these production methods. Oven's trust tests generate independent ephemeral test keys. The consumer's existing publication test checks typed feed round trips, exact root cardinality and malformed closed records without IO or cryptography. Oven independently tests every transition and accumulator line-form field.

`c_sysroot` defines `CSysroot` and `SysrootPackage`, the record beside each C sysroot archive. Its producer calls `RecordCodec.comic[CSysroot]([value])`. The fixture writer generates this root and all hosted `handoffs` and `pins` roots, plus optional-transition and index-provenance states, through the same codec. Hosted records carry no registry authority merely because they share this Loaf.

## Oven handoff records

`oven_closure`, `oven_unit`, and `oven_resolution` define the records Oven hands to the registry. Read one file with `RecordCodec.one[ClosureResult](bytes)`, `RecordCodec.one[ClosureUnit](bytes)`, or `RecordCodec.one[OvenResolution](bytes)`; write it with `RecordCodec.comic[T]([value])`. The record's declared nominal identity replaces the old JSON schema field. No legacy JSON reader is provided.

- `closure.comic` holds `ClosureResult`: profile, compiler binding (`rustc`, `target`, `compiler`), ordered lock digests, units, extern locators, refusals, and optional release roots.
- `entries/sha256-HEX/artifact.comic` holds the same `ClosureUnit` model embedded in the closure. It names the entry/unit identities, payload digest, source Loaf/version/registry/revision/checksum, domain/kind/profile/target, compiler metadata name and crate hash, relative artifact locator, optional refusal, features, dependency entries, and optional native owners. Revision is an integer; an empty legacy refusal becomes `None`.
- `ClosureUnit.native_owners` lists a `NativeOwner` for each native library whose C objects the unit's link facts compiled, in the facts' order: `library` is the static library's name, `recorded` the compiler owner identity the fact names, and `substitute` the identity of the local owner that compiled the objects instead, or `None` when the recorded owner did. The field is `None` for a unit without C objects and for one whose producer recorded no owner; such a producer compiled under the recorded owner only. An installed registry keeps the field for every unit it holds, inherited units included.
- An installed toolchain keeps its registry in `installed-registry.comic`, an `InstalledRegistry`: the closure, one `InstalledUnit` for each of its units, and the declared offers. `InstalledUnit.publisher` is the publisher the registry's index records for the unit's Loaf, version and revision. A unit compiled from another registry's archive names the publisher that adopted this archive, and is empty when none did. `InstalledUnit.adopted_archives` holds the digests of the registry archives that the index states as adopted from the archive such a unit was compiled from, sorted and unique; it is always written, and empty for every other unit. Oven refuses a unit when a signed revocation names its publisher, its own archive or one of its adopted archives.
- `source-resolution.comic` is written beside the issued-source lock, before compilation. `OvenResolution` holds archive demands (`loaf`, `version`, `archive_digest`, `domain`, `features`, `target_predicates`) and optional reused roots.

All digest fields, including extern payload digests, follow `common`'s `sha256:` plus lowercase hexadecimal convention. Former JSON maps are keyed record lists: externs carry `unit`, release roots carry `lock`, and reused roots carry `profile`. Externs and units follow sorted unit identity; release roots follow sorted lock digest; reused roots follow profile name. Lock and demand lists retain producer order, features and selected root entries retain their existing sorted order, dependency edges retain selection order, and refusals follow source coordinates with sorted unique reasons. An absent optional roots field is `None`; empty lists remain empty lists. These records describe the same verified products and demands; encoding them does not redefine native unit identities or source archive checksums.
