fn main() {
    // `tauri.linux.conf.json` bundles the ONNX Runtime provider libraries that
    // ort stages into `target/release` for packaged builds. Those files only
    // exist after a release build, but tauri-build resolves and validates every
    // configured resource path for dev builds too, so `tauri dev` failed with:
    //
    //   resource path `target/release/libonnxruntime_providers_cuda.so` doesn't exist
    //
    // Dev builds run from `target/debug`, where ort has already placed the same
    // libraries next to the binary and `align.rs` finds them via the executable
    // directory, so those release bundle resources are not needed here. CI
    // already passes the same override (see .github/workflows/ci.yml); drop just
    // those entries for local dev builds so the release resource configuration
    // (and therefore bundled output) is left untouched.
    skip_release_provider_resources_for_dev();

    tauri_build::build()
}

fn skip_release_provider_resources_for_dev() {
    // TAURI_CONFIG is read by tauri-build in this same process and is merged as
    // a JSON merge patch, where a null value removes the key. Respect any
    // override the Tauri CLI or the caller already provided.
    if std::env::var_os("TAURI_CONFIG").is_some() {
        return;
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if target_os == "linux" && profile == "debug" {
        std::env::set_var(
            "TAURI_CONFIG",
            r#"{"bundle":{"resources":{
                "target/release/libonnxruntime_providers_cuda.so": null,
                "target/release/libonnxruntime_providers_shared.so": null
            }}}"#,
        );
    }
}
