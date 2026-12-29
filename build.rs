fn main() {
    println!("cargo:rerun-if-changed=installer/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new().set_icon("installer/icon.ico").set("ProductName", "UnrealBreaks").set("FileDescription", "UnrealBreaks").compile().expect("icon and version info");
    }
}
