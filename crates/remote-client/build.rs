//! Rebuilds the embedded UI when a browser module is added, renamed or removed.
fn main() {
    println!("cargo:rerun-if-changed=app");
    println!("cargo:rerun-if-changed=web");
    println!("cargo:rerun-if-changed=cloud");
}
