fn main() {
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
