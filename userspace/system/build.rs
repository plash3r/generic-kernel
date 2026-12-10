use std::{env, path::PathBuf};

fn main() {
    let linker = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("linker.ld");
    println!("cargo:rerun-if-changed={}", linker.display());
    for name in ["generic-init", "generic-shell", "generic-uapi-probe"] {
        println!("cargo:rustc-link-arg-bin={name}=-T{}", linker.display());
        println!("cargo:rustc-link-arg-bin={name}=-no-pie");
    }
}
