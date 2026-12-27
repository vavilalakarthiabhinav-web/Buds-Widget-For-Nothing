fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Buds Widget for Nothing");
        res.set("FileDescription", "Buds Widget for Nothing");
        res.set("ProductVersion", "0.3.0");
        res.set("FileVersion", "0.3.0");
        if let Err(err) = res.compile() {
            eprintln!("warning: icon resource not embedded: {err}");
        }
    }
}
