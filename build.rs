fn main() {
    #[cfg(feature = "gui")]
    slint_build::compile("ui/app.slint").expect("ui/app.slint");

    // The icon and version of DyskLink.exe, as Explorer and the taskbar show them.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/icon.ico")
            .set("ProductName", "DyskLink")
            .set("FileDescription", "DyskLink");
        resource.compile().expect("Windows resources");
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
