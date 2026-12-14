//! Compiles the window (Slint, software renderer), embeds the application manifest (run as the
//! invoking user, never ask for administrator rights, declare Windows 10/11 support, allow long
//! paths) and adds the program icon and version information.

#[path = "../../build-support/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-changed=Install-ViceTunes.manifest");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=../../assets");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/installer.slint", config).expect("slint compile failed");

    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = std::path::Path::new(&dir).join("../../assets/icon/ViceTunes.ico");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    winres::link(
        &root,
        &winres::Info {
            version: &version,
            file_name: "Install-ViceTunes.exe",
            description: "ViceTunes Setup",
            product: "ViceTunes",
            company: "ViceTunes",
            copyright: "ViceTunes License, free with credit",
        },
    );
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\Install-ViceTunes.manifest");
    }
}
