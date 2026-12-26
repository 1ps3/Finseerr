#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Restrict static DLL imports to System32 so portable launches from Downloads
    // cannot be hijacked by side-by-side non-KnownDLL system libraries.
    println!("cargo:rustc-link-arg-bin=finseerr=/DEPENDENTLOADFLAG:0x800");
    println!("cargo:rustc-check-cfg=cfg(portable)");
    println!("cargo:rerun-if-env-changed=FINSEERR_BUNDLE");
    if let Some(root) = std::env::var_os("FINSEERR_BUNDLE") {
        println!("cargo:rustc-cfg=portable");
        println!(
            "cargo:rustc-env=BUNDLE_DIR={}",
            std::path::Path::new(&root).canonicalize()?.display()
        );
        println!(
            "cargo:rerun-if-changed={}",
            std::path::Path::new(&root).display()
        );
    }
    use image::{
        ExtendedColorType,
        codecs::ico::{IcoEncoder, IcoFrame},
    };
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg,
    };
    use std::{env, fs::File, path::PathBuf};

    const ART: &str = "../artwork/FinSeerr.svg";
    const RESOURCES: &str = "../scripts/FinSeerr.rc";
    println!("cargo:rerun-if-changed={ART}");
    println!("cargo:rerun-if-changed={RESOURCES}");

    // Windows picks the closest icon for the current taskbar scale. Render each
    // entry directly from the vector so the small sizes retain their edges.
    let svg = usvg::Tree::from_data(&std::fs::read(ART)?, &usvg::Options::default())?;
    let mut frames = Vec::new();
    for side in [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 96, 128, 256] {
        let mut pixels = Pixmap::new(side, side).expect("valid icon size");
        let scale = side as f32 / svg.size().width();
        resvg::render(
            &svg,
            Transform::from_scale(scale, scale),
            &mut pixels.as_mut(),
        );
        frames.push(IcoFrame::with_encoded(
            pixels.encode_png()?,
            side,
            side,
            ExtendedColorType::Rgba8,
        )?);
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    IcoEncoder::new(File::create(out.join("FinSeerr.ico"))?).encode_images(&frames)?;
    // GPUI loads resource 1 as the window class icon.
    embed_resource::compile_for(RESOURCES, ["finseerr"], embed_resource::NONE)
        .manifest_required()
        .expect("compile FinSeerr's Windows resources");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    println!("cargo:rustc-check-cfg=cfg(portable)");
}
