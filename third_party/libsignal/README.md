# Vendored libsignal

The Signal protocol implementation behind `crates/xenia-omemo`, copied from Signal's
repositories with four small patches. It is vendored because the patch below is needed
for OMEMO 0.3 and there is no fork to depend on. OMEMO 2 uses only its identity key pair and
XEdDSA signatures (its own ratchet is in `crates/xenia-omemo/src/v2`, see
`docs/ARCHITECTURE.md`) and needed no patch.

| Directory   | Crate                | Upstream                                                                 |
| ----------- | -------------------- | ------------------------------------------------------------------------ |
| `protocol/` | `libsignal-protocol` | signalapp/libsignal `rust/protocol`, tag v0.74.1                         |
| `core/`     | `libsignal-core`     | signalapp/libsignal `rust/core`, tag v0.74.1                             |
| `crypto/`   | `signal-crypto`      | signalapp/libsignal `rust/crypto`, tag v0.74.1                           |
| `spqr/`     | `spqr`               | signalapp/SparsePostQuantumRatchet, tag v1.0.0                           |

- libsignal v0.74.1 is commit `fd34ab35ce21d1133ff254a44a7060a3ef72cf1b` (2025-06-10).
- SparsePostQuantumRatchet v1.0.0 is commit `d6c10734689ec5844d09c1a054a288d36cde2adc`.

Only `src/`, `Cargo.toml` and `build.rs` were copied; tests, benches, examples and fuzz
targets were not. The first commit that adds this directory holds the sources exactly
as upstream has them, so `git diff` against it shows every local change.

## Why v0.74.1

It is the newest libsignal that still speaks protocol version 3 (classic X3DH) in both
directions: bundles without a Kyber prekey, `UsePQRatchet::No`, and 31-bit device ids in
`ProtocolAddress`. v0.75.0 and later refuse version 3, which is what every OMEMO 0.3
client (Conversations, Monal, Dino, Gajim) sends.

## Patches

The same changes as `.patch` files, relative to this directory, are in `patches/`.

1. **`0001-omemo-0.3-version-byte.patch`.** libsignal writes the version byte of
   `SignalMessage` and `PreKeySignalMessage` as `(version << 4) | 4` (the newest version
   it knows), so a version 3 message starts with `0x34`. libsignal-protocol-java writes
   `0x33`, and Gajim's oldmemo refuses anything else ("Version byte missing"). The byte
   is covered by the message MAC, so it cannot be rewritten afterwards. The patch writes
   `(version << 4) | version`, which is `0x33` for version 3 and unchanged (`0x44`) for
   version 4. Parsing is unaffected: libsignal only reads the high nibble.
2. **`0002-committed-protobuf-code.patch`.** Upstream runs `prost-build` in `build.rs`,
   which needs `protoc` on every machine that builds Xenia, including the Xcode build
   phase. The generated code is committed instead (`protocol/src/proto/generated/`,
   `spqr/src/proto/generated/`), the `include!`s point at it and `build.rs` is gone.
   `regenerate-protos.sh` recreates it (needs `protoc` and cargo); its output is byte
   for byte what upstream's `build.rs` produces with prost-build 0.13.5.
3. **`0003-standalone-manifests.patch`.** The crates no longer belong to libsignal's
   workspace, so `workspace = true` entries are replaced by the versions upstream's
   workspace pinned at v0.74.1, crates point at each other by path, and dev and build
   dependencies and bench targets are removed. spqr also drops sha2's `asm` feature:
   it compiles assembly through `cc` and, since Cargo features are additive, would
   switch every `sha2` user in Xenia's build to it; sha2's portable code with its CPU
   intrinsics is used instead.

4. **`0004-rustsec-dependency-bumps.patch`.** Newer versions of three dependencies than
   upstream v0.74.1 pins, for RustSec advisories:
   - `libcrux-ml-kem` 0.0.2 to 0.0.10 (in `protocol/` and `spqr/`), which brings
     `libcrux-sha3` 0.0.2 to 0.0.10 for RUSTSEC-2026-0074, -0207 and -0208. None of them
     reach ML-KEM's own use of SHA-3, but 0.0.2 pins `libcrux-sha3` exactly. Its default
     features are turned off: they only add the `rand`-taking wrappers, whose code does
     not build against rand 0.10.4, and libsignal calls only the seeded functions
     (`generate_key_pair(seed)`, `encapsulate(pk, seed)`, the incremental `from_seed`).
     The API libsignal uses is otherwise unchanged and needed no source edits.
   - `curve25519-dalek` 4.1.3 to 5.1.0, `x25519-dalek` 2.0 to 3.0 and `sha2` 0.10 to 0.11
     in `core/`, for RUSTSEC-2026-0620 (incorrect scalar multiplication in the AVX-512
     backend; 4.1.3 selects that backend at runtime only when built with nightly, so
     Xenia's stable builds were not exposed). `core/src/curve/curve25519.rs` (XEdDSA and
     X25519) compiles unchanged against them, and its unit tests, including the fixed
     signature and agreement vectors, pass. `sha2` moves with it because
     `Scalar::from_hash` takes a `digest` 0.11 hash.
   - `spqr/` no longer depends on `curve25519-dalek`: only its `#[cfg(test)]` code in
     `src/test/` uses it, and that code does not build here anyway (its dev dependencies
     were removed by patch 3).

Upstream's workspace swaps in Signal's fork of `curve25519-dalek`
(`signal-curve25519-4.1.3`) through `[patch.crates-io]`. That does not carry over to a
path dependency; these crates build against the crates.io release of `curve25519-dalek`
(5.1.0 since patch 4), which provides everything they use, and pass Xenia's tests and
the Gajim interop test with it.

No dependency was dropped from libsignal-protocol: the post-quantum code (`spqr`,
`libcrux-ml-kem`) and `rayon` (used by sealed sender) are part of its types and
functions, and removing them would mean editing many files. Rustc 1.97 prints one
`mismatched_lifetime_syntaxes` warning for `protocol/src/state/session.rs`; it is
upstream's code and harmless.

## Licence

This code is AGPL-3.0-only (see `LICENSE`); the Xenia code that uses it is
GPL-3.0-or-later. Section 13 of the GNU GPL version 3 explicitly allows combining a work
under it with a work under the GNU AGPL version 3 into one combined work. Each part keeps
its own licence: this directory stays under the AGPL, including its section 13 about
users interacting over a network, which is met by keeping the complete, patched source
here in Xenia's public repository.

## Updating

Copy the same set of directories from a newer tag over these, keeping the manifests'
standalone form and patch 4's dependency versions (unless the new tag pins newer ones),
reapply the patches in `patches/` (`git apply --directory=third_party/libsignal`), run
`regenerate-protos.sh`, and run `cargo test -p xenia-omemo` with the Gajim interop test
enabled (see `crates/xenia-omemo/README.md`). Note that any tag from v0.75.0 on drops
protocol version 3 and cannot be used for OMEMO 0.3.
