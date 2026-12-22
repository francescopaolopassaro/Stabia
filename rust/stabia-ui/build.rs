//! Puts the Free Router catalog next to the executable, where the program looks for it.

use std::path::PathBuf;

fn main() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog");
    println!("cargo:rerun-if-changed={}", source.display());
    let Some(out) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    // OUT_DIR is <target>/<profile>/build/<crate>/out.
    let Some(profile) = out.ancestors().nth(3) else {
        return;
    };
    let target = profile.join("catalog");
    if std::fs::create_dir_all(&target).is_ok() {
        for name in ["index.json", "providers.json", "models.json"] {
            if let Err(e) = std::fs::copy(source.join(name), target.join(name)) {
                println!("cargo:warning=catalog {name} not copied: {e}");
            }
        }
    }
}
