// Embeds the app icon and version info into the Windows exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "Account Launcher")
            .set("FileDescription", "Account Launcher");
        if let Err(e) = res.compile() {
            // Missing resource compiler shouldn't break the build; the exe just has no icon.
            println!("cargo:warning=could not embed icon: {e}");
        }
    }
}
