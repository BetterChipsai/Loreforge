fn main() {
    // Embedded migrations and the embedded SPA must trigger a rebuild when they change.
    println!("cargo:rerun-if-changed=migrations");
    // A missing rerun path makes Cargo rerun this script on every build, so make sure the SPA output
    // directory exists (empty until `npm run build`; the server then serves a placeholder page).
    let _ = std::fs::create_dir_all("../../web/dist");
    println!("cargo:rerun-if-changed=../../web/dist");
}
