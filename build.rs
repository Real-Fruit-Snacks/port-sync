// Windows: embed the icon, the manifest (DPI awareness, modern controls) and the version
// into port-sync.exe. Do not ship an executable missing the manifest or the tray states.
fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    for icon in ["app", "waiting", "attention"] {
        println!("cargo:rerun-if-changed=assets/{icon}.ico");
    }
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=docs/fonts/OFL.txt");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let v = env!("CARGO_PKG_VERSION");
    let parts: Vec<&str> = v.split(['.', '-']).take(3).collect();
    let commas = format!("{},{},{},0", parts[0], parts[1], parts[2]);
    let defs = [format!("PS_VERSION_COMMAS={}", commas), format!("PS_VERSION_STR=\"{}\"", v)];
    embed_resource::compile("assets/app.rc", &defs).manifest_required().expect("Windows resources must compile");
}
