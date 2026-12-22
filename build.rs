fn main() {
    // Makes RivaTuner's overlay leave our windows alone; it looks for this export in the program.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:RTSSHooksCompatibility,DATA");
    }
}
