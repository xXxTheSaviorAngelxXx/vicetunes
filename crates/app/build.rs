//! Compiles the Slint UI for the software renderer (glyphs are rasterised at build time for the
//! font sizes the UI uses, so no font file is read at run time) and adds the program icon and
//! version information to vicetunes.exe.

#[path = "../../build-support/winres.rs"]
mod winres;

fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer);
    slint_build::compile_with_config("ui/app.slint", config).expect("slint compile failed");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=../../assets/fonts");

    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let ico = std::path::Path::new(&dir).join("../../assets/icon/ViceTunes.ico");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    winres::link(
        &ico,
        &winres::Info {
            version: &version,
            file_name: "vicetunes.exe",
            description: "ViceTunes",
            product: "ViceTunes",
            company: "ViceTunes",
            copyright: "ViceTunes License, free with credit",
        },
    );
}
