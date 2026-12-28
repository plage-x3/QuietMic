//! Puts the icon and app name into the Windows exe. `assets/app.res` is compiled ahead of time from
//! `assets/app.rc`, so building needs no extra tools: Microsoft's linker takes it as is.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.res");
    let is = |key: &str, value: &str| std::env::var(key).is_ok_and(|v| v == value);
    if is("CARGO_CFG_TARGET_OS", "windows") && is("CARGO_CFG_TARGET_ENV", "msvc") {
        let folder = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins={}", std::path::Path::new(&folder).join("assets").join("app.res").display());
    }
}
