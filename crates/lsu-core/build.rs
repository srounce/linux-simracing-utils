//! Embeds every `po/*.po` of the repository in the library, by language code.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

#[allow(dead_code)]
#[path = "src/i18n/po.rs"]
mod po;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let dir = manifest.join("../../po");
    // Watching the directory itself picks up a language that is added.
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| entries.filter_map(|e| Some(e.ok()?.path())).collect())
        .unwrap_or_default();
    files.retain(|path| path.extension().is_some_and(|ext| ext == "po"));
    files.sort();

    let mut source = String::from("pub(crate) static EMBEDDED: &[(&str, &str)] = &[\n");
    for path in files {
        let shown = path.display();
        let code = path.file_stem().and_then(|stem| stem.to_str());
        let code = code.unwrap_or_else(|| panic!("{shown} has no UTF-8 name"));
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("{shown}: {err}"));
        if let Err(err) = po::Catalogue::parse(&text) {
            panic!("{shown}: {err}");
        }
        let path = path.canonicalize().expect("the file was just read");
        writeln!(source, "    ({code:?}, include_str!({path:?})),").expect("writing to a String");
    }
    source.push_str("];\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("set by cargo")).join("catalogues.rs");
    fs::write(&out, source).unwrap_or_else(|err| panic!("{}: {err}", out.display()));
}
