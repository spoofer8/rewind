fn main() {
    // Makes RivaTuner's overlay leave our windows alone; it looks for this export in the program.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:RTSSHooksCompatibility,DATA");
        #[cfg(windows)]
        {
            println!("cargo:rerun-if-changed=src/rewind.ico");
            winresource::WindowsResource::new()
                .set_icon("src/rewind.ico")
                .set("FileDescription", "Rewind")
                .set("ProductName", "Rewind")
                .set("OriginalFilename", "rewind.exe")
                .compile_for("rewind")
                .expect("could not embed the Windows app icon");
        }
    }
}
