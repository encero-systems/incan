# RFC 182: `std.cryptography` — post-quantum signatures and encryption

- **Status:** Draft
- **Created:** 2026-12-22
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 065 (`std.hash` stable hashing primitives)
    - RFC 066 (`std.http` HTTP client surface)
    - RFC 103 (`std.secrets` secret strings and bytes)
    - RFC 104 (ambient runtime capabilities and receipts)
    - RFC 125 (Loaf registry and baked asset distribution)
- **Issue:** —
- **RFC PR:** —
- **Written against:** v0.6
- **Shipped in:** —

## Summary

This RFC proposes `std.cryptography`, the standard library's home for public-key cryptography: digital signatures, and encryption for a recipient. Its recommended algorithms are hybrids that pair an established elliptic-curve algorithm with a NIST post-quantum one, so that a break in either alone does not break the result. Every key, signature and sealed message names its algorithm, private keys never appear as plain `bytes`, and an algorithm can be retired without changing the API.

## Core model

1. **Hashing stays where it is.** `std.hash` already provides SHA-2, SHA-3, SHAKE, BLAKE and HMAC-SHA256. This RFC adds what a hash cannot do: prove who signed something, and send something only one recipient can read.
2. **Hybrid by recommendation.** Verification of a hybrid signature succeeds only when both component signatures verify. Reading a sealed message without its key requires breaking both components.
3. **The key decides the algorithm.** Verification and opening use the algorithm of the key the program holds, never one chosen by the incoming message.
4. **Secrets are typed.** Private keys are opaque, and an opened message is `SecretBytes`.
5. **Implementations are adopted, not authored.** Operations on secrets use an established cryptographic library through Rust interop.

## Motivation

### Background

Public-key cryptography gives each party two related keys: a private key to keep and a public key to share. It does two jobs in this RFC:

- **Signatures** prove who made something and that it has not changed since. The private key signs, and anyone with the public key can check. A signature does not hide the content.
- **Encryption for a recipient** hides the content. Anyone with the public key can seal a message, and only the private key opens it.

Ed25519 is one of the most widely used signature algorithms today. Many SSH keys use it, and so does Oven when it checks registry data. It is fast, its keys and signatures are small, and it is not known to be broken. X25519 is its counterpart for agreeing on an encryption key.

Both are safe only as long as nobody can work out the private key from the public one. Ordinary computers cannot do that in any useful time, but a large enough quantum computer could, and its owner could then sign as someone else or read their messages. The same holds for RSA and the other elliptic-curve algorithms. No such computer is publicly known to exist. Post-quantum algorithms run on ordinary computers and rest on different problems that a quantum computer is not known to solve efficiently.

Hash functions such as SHA-256 are not affected in the same way, which is why this RFC leaves `std.hash` alone.

### Why now

NIST has standardized replacements: ML-KEM (FIPS 203) for key establishment, and ML-DSA (FIPS 204) and SLH-DSA (FIPS 205) for signatures. NIST IR 8547 deprecates the quantum-vulnerable public-key algorithms after 2030 and disallows them after 2035.

Two kinds of data cannot wait for that schedule. Traffic recorded today can be decrypted later if its key exchange is broken, and a public key pinned into shipped software stays trusted for as long as that software runs.

An Incan program has no standard answer today. It must choose a Rust crate, work out which parameters are sound, decide how to combine algorithms, and avoid printing its own private key. Each choice is easy to get wrong without any visible failure.

The new algorithms are also younger than the ones they replace, and their safety margins are still being studied. A design that swaps one algorithm for another has the same weakness again. Hybrids and replaceable algorithms address that directly.

## Goals

- Provide `std.cryptography.signatures` for signing and verification.
- Provide `std.cryptography.encryption` for sealing a message to a recipient's public key.
- Recommend one hybrid algorithm for each job.
- Provide a hash-based signature algorithm for long-lived, rarely used keys.
- Verify existing Ed25519 signatures, without creating new ones.
- Encode the algorithm with every key, signature and sealed message.
- Keep private keys and opened messages inside secret types.
- Let algorithms be added and retired without changing the API.

## Non-Goals

- This RFC does not add or change hash algorithms.
- This RFC does not define password hashing, which `std.password` owns.
- This RFC does not define TLS, certificates or a public-key infrastructure. The TLS stack that `std.http` uses decides its own key exchange.
- This RFC does not define quantum key distribution or any protocol that needs quantum hardware.
- This RFC does not define key storage, rotation schedules or hardware-backed keys.
- This RFC does not expose raw key encapsulation or shared secrets. A protocol library that needs them can justify a later addition.
- This RFC does not define encryption under a key both sides already share, or streaming encryption of large files.
- This RFC does not claim FIPS validation, or that any algorithm is unbreakable.
- This RFC does not change how Oven verifies registries or toolchain releases.

## Guide-level explanation

### Signing

The sender creates a key pair once, keeps the signing key and publishes the verifying key:

```incan
from std.cryptography.signatures import CryptographyError, SigningAlgorithm, SigningKey

def sign_report(report: bytes) -> Result[None, CryptographyError]:
    key = SigningKey.generate(SigningAlgorithm.MlDsa65Ed25519)?
    signature = key.sign(report, context="acme-report-v1")?

    publish(key.verifying_key().encode(), signature.encode())
    return Ok(None)
```

The receiver already trusts the verifying key and checks the report against it:

```incan
from std.cryptography.signatures import CryptographyError, Signature, VerifyingKey

def accept_report(trusted: VerifyingKey, report: bytes, received: bytes) -> Result[None, CryptographyError]:
    signature = Signature.decode(received)?
    trusted.verify(report, signature, context="acme-report-v1")?
    return Ok(None)
```

`context` says what the signature is for. A signature made for one purpose does not verify for another, even under the same key.

`verify` returns `Result[None, CryptographyError]` rather than a `bool`, so a failed check is an error to handle and not a value that is easy to ignore.

### Encrypting for a recipient

The recipient creates a key pair and publishes the encryption key. Anyone with that key can seal a message, and only the recipient can open it:

```incan
from std.cryptography.encryption import CryptographyError, DecryptionKey, EncryptionAlgorithm
from std.secrets import SecretBytes

def round_trip(message: bytes) -> Result[SecretBytes, CryptographyError]:
    recipient = DecryptionKey.generate(EncryptionAlgorithm.HpkeMlKem768X25519)?
    sealed = recipient.encryption_key().seal(message, context="acme-invoice-v1")?
    return recipient.open(sealed, context="acme-invoice-v1")
```

Opening fails if the message was altered, was sealed for someone else, or was sealed with another `context`. It does not prove who sent the message, because the encryption key is public. A program that needs to know signs the message as well.

### Choosing an algorithm

| Situation | Algorithm |
| --- | --- |
| Signing in general | `SigningAlgorithm.MlDsa65Ed25519` |
| A root key that signs rarely and must last for years | `SigningAlgorithm.SlhDsaSha2_192s` |
| Encrypting for a recipient | `EncryptionAlgorithm.HpkeMlKem768X25519` |
| Checking existing Ed25519 signatures | `SignatureAlgorithm.Ed25519` |

SLH-DSA relies only on the strength of a hash function, not on lattice problems. Its price is size: about 16 KB for each signature at this level, against about 3.4 KB for the hybrid and 64 bytes for Ed25519.

## Reference-level explanation

The code blocks in this section are normative signature sketches for a prospective API. `...` omits bodies.

### Algorithms

```incan
pub enum SigningAlgorithm(str):
    MlDsa65Ed25519 = "ml-dsa-65+ed25519"
    SlhDsaSha2_192s = "slh-dsa-sha2-192s"


pub enum SignatureAlgorithm(str):
    MlDsa65Ed25519 = "ml-dsa-65+ed25519"
    SlhDsaSha2_192s = "slh-dsa-sha2-192s"
    Ed25519 = "ed25519"

    def quantum_resistant(self) -> bool: ...


pub enum EncryptionAlgorithm(str):
    HpkeMlKem768X25519 = "hpke-ml-kem-768+x25519"
```

`SigningAlgorithm` lists what a program may sign with, and `SignatureAlgorithm` what it may verify. A variant in both must have the same value.

- `MlDsa65Ed25519` must combine ML-DSA-65 and Ed25519 as one composite algorithm. Its construction must follow a published composite ML-DSA specification and must not be an Incan-specific one.
- `SlhDsaSha2_192s` must implement the FIPS 205 parameter set of that name.
- `HpkeMlKem768X25519` must be HPKE (IETF RFC 9180) in base mode with a published hybrid of ML-KEM-768 and X25519, one fixed key derivation function and one fixed 256-bit authenticated cipher. It must not ship before the hybrid HPKE suite it implements is a published standard.
- `Ed25519` must implement IETF RFC 8032 and exists only to verify existing signatures. There must be no API that creates an Ed25519 key or signature on its own. `quantum_resistant()` must return `false` for it and `true` for the other two.

Every operation that creates a key must take its algorithm explicitly. The module must not provide a default algorithm, matching the rule RFC 065 sets for `std.hash`.

### Signatures

```incan
pub class SigningKey:
    @staticmethod
    def generate(algorithm: SigningAlgorithm) -> Result[Self, CryptographyError]: ...
    @staticmethod
    def decode(encoded: SecretBytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> SigningAlgorithm: ...
    def verifying_key(self) -> VerifyingKey: ...
    def sign(self, message: bytes, context: str) -> Result[Signature, CryptographyError]: ...
    def encode(self) -> Result[SecretBytes, CryptographyError]: ...


pub class VerifyingKey:
    @staticmethod
    def decode(encoded: bytes) -> Result[Self, CryptographyError]: ...
    @staticmethod
    def from_raw(algorithm: SignatureAlgorithm, raw: bytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> SignatureAlgorithm: ...
    def verify(self, message: bytes, signature: Signature, context: str) -> Result[None, CryptographyError]: ...
    def encode(self) -> bytes: ...


pub class Signature:
    @staticmethod
    def decode(encoded: bytes) -> Result[Self, CryptographyError]: ...
    @staticmethod
    def from_raw(algorithm: SignatureAlgorithm, raw: bytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> SignatureAlgorithm: ...
    def encode(self) -> bytes: ...
```

- `verify` must use the verifying key's algorithm. A signature naming another algorithm must be refused with `AlgorithmMismatch` before any cryptographic operation runs.
- Verification of a composite signature must succeed only when both components verify. The error must not say which component failed, and a component must not be offered as a separately verifiable signature.
- `from_raw` accepts the bare byte encoding the algorithm's specification defines, so that keys and signatures made by other software can be verified. The caller names the algorithm, and `from_raw` must apply the same checks as `decode`.
- `context` is required, and its UTF-8 encoding must be at most 255 bytes. An empty context is permitted for ML-DSA and SLH-DSA interoperability.
- Pure Ed25519 has no context parameter. `verify` with an `Ed25519` key must refuse a non-empty context with `UnsupportedContext` rather than ignore it.

### Encryption

```incan
pub class DecryptionKey:
    @staticmethod
    def generate(algorithm: EncryptionAlgorithm) -> Result[Self, CryptographyError]: ...
    @staticmethod
    def decode(encoded: SecretBytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> EncryptionAlgorithm: ...
    def encryption_key(self) -> EncryptionKey: ...
    def open(self, sealed: SealedMessage, context: str) -> Result[SecretBytes, CryptographyError]: ...
    def encode(self) -> Result[SecretBytes, CryptographyError]: ...


pub class EncryptionKey:
    @staticmethod
    def decode(encoded: bytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> EncryptionAlgorithm: ...
    def seal(self, message: bytes | SecretBytes, context: str) -> Result[SealedMessage, CryptographyError]: ...
    def encode(self) -> bytes: ...


pub class SealedMessage:
    @staticmethod
    def decode(encoded: bytes) -> Result[Self, CryptographyError]: ...

    def algorithm(self) -> EncryptionAlgorithm: ...
    def encode(self) -> bytes: ...
```

- Every `seal` must use a fresh encapsulation, so sealing the same message twice gives different results. The API must not expose nonces, encapsulated keys or shared secrets.
- `context` is required, must be bound into the encryption, and has the same 255-byte limit as for signatures.
- `open` must refuse a message sealed under another algorithm with `AlgorithmMismatch`. Every other failure to open must return `DecryptionFailed` without saying why, and must not return any part of the message.
- Documentation must state that sealing hides the content but not its length or the time it was sent, does not identify the sender, and does not protect past messages once the decryption key leaks.

### Encoding

Each encoded value must begin with a format version, the kind of value and its algorithm, followed by the algorithm's own byte encoding. `decode` must refuse an unknown version, a different kind, an unknown algorithm, a wrong length and trailing bytes. It must perform every key check its algorithm's specification requires.

The encoding is Incan's own envelope. Keys must also be importable and exportable in the standard formats other tools use: SubjectPublicKeyInfo for public keys and PKCS #8 for private keys, wherever a published standard defines that encoding for the algorithm. A private key exported this way is `SecretBytes`. Importing must perform the same checks as `decode`.

### Secrets and randomness

- `SigningKey` and `DecryptionKey` must follow the display, debug, serialization, equality and cloning rules RFC 103 sets for `SecretBytes`, and must not expose key material as plain `bytes`.
- Operations on private keys and the secrets derived from them must not branch on, or index memory by, secret values.
- Randomness must come from the operating system's secure generator and requires RFC 104's `host.random`. There must be no caller-supplied seed or generator in the public API.
- Failure to obtain randomness must return `RandomnessUnavailable`. There must be no fallback generator.

### Errors

```incan
pub enum CryptographyErrorKind(str):
    MalformedEncoding = "malformed_encoding"
    UnsupportedAlgorithm = "unsupported_algorithm"
    AlgorithmMismatch = "algorithm_mismatch"
    UnsupportedContext = "unsupported_context"
    VerificationFailed = "verification_failed"
    DecryptionFailed = "decryption_failed"
    RandomnessUnavailable = "randomness_unavailable"
    SecretUnavailable = "secret_unavailable"


pub model CryptographyError with Error:
    pub kind: CryptographyErrorKind

    def message(self) -> str: ...
```

`message()` must be chosen from `kind` alone and must not contain key material, message content or the reason a verification or decryption failed. `SecretUnavailable` reports a `SecretError` from RFC 103 storage. Both submodules must export these two types.

## Design details

### Retiring an algorithm

An algorithm is retired in stages: creating keys with it becomes deprecated, then refused, while verifying and opening existing data continues. Removing those is a breaking change that needs its own RFC, except when the algorithm is broken in practice; then a release may refuse it at once and must say so in its release notes.

### Interaction with existing features

- **`std.hash`:** unchanged. HMAC remains the choice when both sides already share a key.
- **`std.secrets`:** a prerequisite. This module must not ship with a temporary plain-bytes private key API.
- **Rust interop:** the backing library is reached directly through `rust::`. Its types must not appear in the public API, so that it can be replaced.
- **Async:** all operations are synchronous. SLH-DSA signing is slow enough that documentation should advise against running it on an async executor thread.

### Compatibility / migration

This is a new module and breaks nothing.

## Alternatives considered

- **Call it `std.crypto`.** Shorter, and familiar from Go and Node.js. Rejected because it also reads as cryptocurrency, and the standard library spells out names such as `std.compression` and `std.encoding`.
- **Add signatures to `std.hash`.** Rejected: signatures involve keys, secrets and randomness, and hashing involves none of them.
- **Post-quantum algorithms only.** Rejected: a flaw in a young algorithm or its implementation would then have nothing behind it.
- **Expose key encapsulation and its shared secret.** Rejected: no planned library needs it, and a caller holding a raw shared secret would have to design the encryption around it.
- **Allow new Ed25519 signing keys.** Rejected: nothing planned needs them, and adding them later is compatible while withdrawing them is not.
- **Expose the component algorithms and let callers combine them.** Rejected: combining them safely is the hard part.
- **Leave it to third-party Loaves.** Rejected: each program would again make the choices this RFC exists to settle.
- **Return plain `bytes` from `open`.** Rejected: what was sealed was confidential, and plain bytes can be logged or serialized by accident. `SecretBytes` costs one scoped reveal where the content is used.
- **Offer SLH-DSA at the 128-bit level instead of `slh-dsa-sha2-192s`.** Rejected: the 192-bit level matches the security category of ML-DSA-65, and this algorithm serves long-lived, rarely used keys, where the larger signature matters least.
- **Write the algorithms in Incan.** Rejected for operations on secrets, because the compiler does not promise constant-time code. Verification handles only public values and could be written in Incan.

## Drawbacks

- Post-quantum keys and signatures are much larger, which matters for small messages and embedded tokens.
- The standard library takes on a security-critical dependency and must ship fixes for it promptly.
- Library choice is limited. The RustCrypto implementations state that they have not been independently audited, and `aws-lc-rs` brings C and assembly code that must build under Oven on every supported target.
- A maintained list of algorithms is a permanent responsibility.

## Implementation architecture

*This section is non-normative.*

`aws-lc-rs` is the first candidate for the backing library. Before choosing it, a prototype should confirm that it builds as an adopted Loaf on every supported target, and that it covers the composite signature, the hybrid HPKE suite and SLH-DSA. Published test vectors for each algorithm should run as contract cases, including vectors that must be refused.

## Layers affected

- **Stdlib / Runtime**: must provide the two modules, their secret-key handling and the backing library binding.
- **Typechecker / Symbol resolution**: must treat private key types as sensitive wherever RFC 103 requires it for `SecretBytes`. No new syntax is needed.
- **Tooling**: capability inspection must report `host.random` for key generation, signing where the algorithm uses randomness, and sealing.
- **Documentation**: must provide a reference page and a guide for choosing an algorithm.

## Inspectability and tooling surface

- **Artifact or metadata:** checked API metadata exposes the modules and algorithm enums, as for any standard module.
- **Inspection command:** `incan inspect codegraph` finds uses of each algorithm variant, which lets a project locate where it still accepts `Ed25519`.
- **Diagnostics:** runtime failures use `CryptographyErrorKind`. Deprecated algorithms produce the ordinary deprecation diagnostic at the use site.
- **Provenance:** the source span of the algorithm variant at key creation.
- **Not implicit:** the module never selects an algorithm, falls back to a weaker one or accepts one half of a hybrid.

## Unresolved questions

- Which exact specifications should be referenced for composite ML-DSA and for hybrid HPKE, and which key derivation function and cipher does the HPKE suite fix? The hybrid HPKE suite was still an IETF draft when this RFC was written.
- Which backing library meets the target, build and algorithm requirements? If none covers a listed algorithm, should that algorithm wait?

<!-- Rename this section to "Design Decisions" once all questions have been resolved. An RFC cannot move from Draft to Planned until no unresolved questions remain. -->
