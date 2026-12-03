// Ícone do .exe. Se o .ico mudar, recriar com o rc.exe do Windows SDK:
// rc /nologo /fo icons\simrust.res icons\simrust.rc
fn main() {
    println!("cargo:rerun-if-changed=icons/simrust.res");
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins={dir}/icons/simrust.res");
}
