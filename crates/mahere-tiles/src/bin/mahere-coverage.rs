//! `mahere-coverage <published dir>`: which published cells finer than the planet's depth exist ([`mahere_tiles::coverage`]), from the names under `<published dir>/base` and `<published dir>/route`, written to `<published dir>/base/coverage.vsf` for the upload (2026-11-29). Run after every publish, beside `mahere-route-bundles`.
use std::path::PathBuf;

use mahere_tiles::CellKey;
use mahere_tiles::coverage::Coverage;
use mahere_tiles::publish::Layer;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&a[1]);
    let keys = |l: Layer| -> Vec<CellKey> {
        std::fs::read_dir(root.join(l.dir()))
            .map(|d| d.filter_map(|e| e.ok()).filter_map(|e| CellKey::from_name(e.file_name().to_str()?.strip_suffix(".vsf")?)).collect())
            .unwrap_or_default()
    };
    let (bases, bundles) = (keys(Layer::Base), keys(Layer::Route));
    let c = Coverage::build(bases.iter().copied(), bundles.iter().copied());
    let doc = c.encode().expect("the coverage's document");
    let out = root.join(Layer::Base.dir()).join("coverage.vsf");
    std::fs::write(&out, &doc).expect("the coverage written");
    eprintln!("{} bases and {} route bundles: {} roots at depth {}, {} KB, at {}", bases.len(), bundles.len(), c.roots(), mahere_tiles::coverage::ROOT, doc.len() >> 10, out.display());
}
