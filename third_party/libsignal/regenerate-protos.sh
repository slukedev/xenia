#!/bin/sh
# Regenerates the prost code committed under protocol/src/proto/generated and
# spqr/src/proto/generated. Upstream generates it in build.rs, which needs protoc on
# every build machine (including the Xcode build phase); committing it removes that.
# Run this after changing a .proto file or the prost version. Needs protoc and cargo.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/src"
cat >"$work/Cargo.toml" <<'EOF'
[package]
name = "regenerate-protos"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
prost-build = "=0.13.5"

[workspace]
EOF
cat >"$work/src/main.rs" <<'EOF'
// Arguments: output directory, include directory, .proto files.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, include, protos) = (&args[0], &args[1], &args[2..]);
    std::fs::create_dir_all(out).expect("create output directory");
    let mut config = prost_build::Config::new();
    config.protoc_arg("--experimental_allow_proto3_optional");
    config.out_dir(out);
    config.compile_protos(protos, &[include]).expect("protos compile");
}
EOF

run() {
    cargo run --quiet --manifest-path "$work/Cargo.toml" -- "$@"
}

run "$here/protocol/src/proto/generated" "$here/protocol/src" \
    "$here/protocol/src/proto/fingerprint.proto" \
    "$here/protocol/src/proto/sealed_sender.proto" \
    "$here/protocol/src/proto/service.proto" \
    "$here/protocol/src/proto/storage.proto" \
    "$here/protocol/src/proto/wire.proto"
run "$here/spqr/src/proto/generated" "$here/spqr/src" \
    "$here/spqr/src/proto/pq_ratchet.proto"
