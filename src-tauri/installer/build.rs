fn main() {
    println!("cargo:rerun-if-env-changed=VIVIAN_SETUP_DEV_CERT");
    let public_cert = match std::env::var_os("VIVIAN_SETUP_DEV_CERT") {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", path.display());
            std::fs::read(path).expect("missing Vivian public signing certificate")
        }
        None => Vec::new(),
    };
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("setup.cer"), public_cert).unwrap();
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=installer.rc");
        println!("cargo:rerun-if-changed=installer.exe.manifest");
        println!("cargo:rerun-if-changed=../icons/icon.ico");
        let _ = embed_resource::compile("installer.rc", embed_resource::NONE);
    }
    println!("cargo:rerun-if-changed=ui/index.html");
    println!("cargo:rerun-if-changed=../icons/128x128.png");
}
