use std::path::{Path, PathBuf};

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();

    // Ícone do .exe. Se o .ico mudar, recriar com o rc.exe do Windows SDK:
    // rc /nologo /fo icons\simrust.res icons\simrust.rc
    println!("cargo:rerun-if-changed=icons/simrust.res");
    println!("cargo:rustc-link-arg-bins={dir}/icons/simrust.res");

    ffmpeg(&dir);
}

/// FFmpeg (scripts/get-ffmpeg.ps1): compila a ponte em C, liga as bibliotecas e leva as DLLs para junto do .exe.
fn ffmpeg(dir: &str) {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-changed=native/decoder.c");
    let ffmpeg = std::env::var("FFMPEG_DIR").map(PathBuf::from).unwrap_or_else(|_| Path::new(dir).join("third_party/ffmpeg"));
    assert!(
        ffmpeg.join("include/libavcodec/avcodec.h").exists(),
        "FFmpeg não encontrado em {}: rode scripts/get-ffmpeg.ps1",
        ffmpeg.display()
    );
    cc::Build::new().file("native/decoder.c").include(ffmpeg.join("include")).compile("simrust_decoder");
    println!("cargo:rustc-link-search=native={}", ffmpeg.join("lib").display());
    println!("cargo:rustc-link-lib=dylib=avcodec");
    println!("cargo:rustc-link-lib=dylib=avutil");

    // target\<perfil>\build\<pacote>\out -> target\<perfil>
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // a pasta do perfil é a que contém "build": o número de níveis abaixo dela muda entre versões do Cargo
    let profile = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent).unwrap();
    // pastas de OUT_DIR declaradas aqui entram no PATH de `cargo test` e `cargo run`
    println!("cargo:rustc-link-search=native={}", out.display());
    for entry in std::fs::read_dir(ffmpeg.join("bin")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with(".dll") && ["avcodec", "avutil", "swresample"].iter().any(|p| name.starts_with(p)) {
            for folder in [profile.to_path_buf(), profile.join("deps"), out.clone()] {
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::copy(&path, folder.join(&name)).unwrap();
            }
        }
    }
}
