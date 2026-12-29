#[allow(dead_code)]
#[path = "../shared/packed.rs"]
mod packed;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    packed::pack_dictionaries("../shared/locales");
}
