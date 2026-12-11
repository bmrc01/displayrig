fn main() {
    println!("cargo:rerun-if-changed=assets/profile-name.rc");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/displayrig.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        std::fs::write(
            out_dir.join("app-version.h"),
            format!(
                "#define APP_VERSION {major},{minor},{patch},0\n\
                 #define APP_VERSION_STRING \"{version}\"\n\
                 #define APP_DESCRIPTION \"{description}\"\n\
                 #define APP_PUBLISHER \"{publisher}\"\n",
                major = env!("CARGO_PKG_VERSION_MAJOR"),
                minor = env!("CARGO_PKG_VERSION_MINOR"),
                patch = env!("CARGO_PKG_VERSION_PATCH"),
                version = env!("CARGO_PKG_VERSION"),
                description = env!("CARGO_PKG_DESCRIPTION"),
                publisher = env!("CARGO_PKG_AUTHORS"),
            ),
        )
        .expect("write Windows version metadata");
        embed_resource::compile(
            "assets/app.rc",
            embed_resource::ParamsIncludeDirs([out_dir]),
        )
        .manifest_required()
        .expect("compile DisplayRig's Windows resources");
    }
}
