//! Generates the Swift and Kotlin bindings from the built library:
//! `cargo run -p orbit-mobile --features bindgen --bin uniffi-bindgen --
//! generate --library <lib> --language swift|kotlin --out-dir <dir>`
//! (`scripts/mobile/build-core.sh` does it). Never shipped.

fn main() {
    uniffi::uniffi_bindgen_main()
}
