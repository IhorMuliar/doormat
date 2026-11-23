//! `uniffi-bindgen-swift`: generates the Swift bindings, the C header and
//! the module map from `libdoormat_ffi.a` (see `apps/mac/build-core.sh`).

fn main() {
    uniffi::uniffi_bindgen_swift()
}
