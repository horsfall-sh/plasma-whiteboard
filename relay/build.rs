//! Lists the guides of `guides/`: one `<use case>.md` file there is one guide of `wb_guide`,
//! so a new use case is one new file.

use std::{env, fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("guides");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=guides");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("relay/guides")
        .map(|e| e.expect("relay/guides").path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    let mut out = String::from("&[\n");
    for f in files {
        let name = f
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("a plain name");
        out.push_str(&format!(
            "    ({name:?}, include_str!({:?})),\n",
            f.to_str().expect("a plain path")
        ));
    }
    out.push_str("]\n");
    let to = PathBuf::from(env::var("OUT_DIR").unwrap()).join("guides.rs");
    fs::write(to, out).expect("write guides.rs");
}
