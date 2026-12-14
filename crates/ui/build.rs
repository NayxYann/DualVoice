//! Embeds the icon in the Windows executable.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("../../assets/dualvoice.ico");
        if let Err(error) = resource.compile() {
            // A missing icon must not stop the build.
            println!("cargo:warning=cannot embed the icon: {error}");
        }
    }
    println!("cargo:rerun-if-changed=../../assets/dualvoice.ico");
    println!("cargo:rerun-if-changed=build.rs");
}
