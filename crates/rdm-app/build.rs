fn main() {
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent".into()),
    )
    .expect("slint ui compiles");

    // Icon and version info for RDM.exe.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rdm.ico");
        res.set("ProductName", "RDM");
        res.set("FileDescription", "RDM download manager");
        res.set_manifest(include_str!("assets/rdm.exe.manifest"));
        if let Err(e) = res.compile() {
            println!("cargo:warning=no Windows resources: {e}");
        }
    }
}
