fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // icone (logo Cait Sith) + metadados embutidos via windres
        let windres = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("sabu_icon.o");
        let status = std::process::Command::new(&windres)
            .args(["sabu.rc", "-O", "coff", "-o"]).arg(&out).status()
            .expect("windres nao encontrado");
        assert!(status.success(), "windres falhou ao embutir icone/metadados");
        println!("cargo:rustc-link-arg={}", out.display());
    }
    println!("cargo:rerun-if-changed=sabu.ico");
    println!("cargo:rerun-if-changed=sabu.rc");
    println!("cargo:rerun-if-changed=build.rs");
}
