use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=GPU_READER_WIRE_DIR");
    let wire = PathBuf::from(
        env::var_os("GPU_READER_WIRE_DIR")
            .expect("Set GPU_READER_WIRE_DIR to headscale_mini/reader-android"),
    );
    let root = wire.parent().expect("parent of reader-android");
    let path = root
        .join("control-proto/src/stun.rs")
        .canonicalize()
        .expect("Reader STUN codec");
    println!("cargo:rerun-if-changed={}", path.display());
    // Share the Reader's exact validated wire format without linking any
    // enrollment, Tor, or private key handling into the lab operator.
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("codec.rs"),
        format!("#[allow(dead_code)] #[path = {path:?}] mod stun;\n"),
    )
    .unwrap();
}
