//! Which published cells finer than the planet's depth exist (Nick 2026-11-29: "The massive 404's are fucking annoying"): for every depth-8 cell with finer cells under it, a bit for each of its descendants from depth 9 to 14 that has a base, and a bit for each of its descendants from depth 8 to 13 that has a route bundle. A device that holds it asks the bucket for no cell it does not list; over a place with no regional bake (Hainan on the Pro, 2026-11-29: 646 of 1081 fetches were 404s, each Cloudflare's 27 KB page) it asks for none.
//! One document for the planet, a few hundred KB, published at `base/coverage.vsf` so the edge keeps it as briefly as the bases.

use vsf::types::{Tensor, WorldCell};
use vsf::{VsfBuilder, VsfSection, VsfType};

use crate::CellKey;

/// The depth whose cells root the coverage: the planet's own depth, every cell of which is published or known absent the usual way.
pub const ROOT: u8 = 8;
/// The finest depth a cell is baked at.
pub const FINEST: u8 = 14;
/// Bits a root holds for its bases at depths 9 to 14 (4 + 16 + … + 4096) and for its route bundles keyed at depths 8 to 13 (1 + 4 + … + 1024).
const BASE_BITS: usize = (1 << 2) + (1 << 4) + (1 << 6) + (1 << 8) + (1 << 10) + (1 << 12);
const ROUTE_BITS: usize = 1 + (1 << 2) + (1 << 4) + (1 << 6) + (1 << 8) + (1 << 10);

/// One root's bits: its bases' and its route bundles'.
#[derive(Clone, Debug, PartialEq)]
struct Root {
    prefix: u64,
    base: Vec<u8>,
    route: Vec<u8>,
}

/// The coverage: the roots with finer cells under them, by their prefix.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    roots: Vec<Root>,
}

/// Where a descendant of a root at `depth` sits among the root's bits: the bits of the depths above it (from `first`), then its place among its depth's `4^(depth − ROOT)` cells.
fn bit(root: u64, k: CellKey, first: u8) -> usize {
    let mut at = 0usize;
    for d in first..k.depth {
        at += 1 << (2 * (d - ROOT) as usize);
    }
    at + (k.prefix - (root << (2 * (k.depth - ROOT) as u32))) as usize
}

fn get(bits: &[u8], i: usize) -> bool {
    bits[i >> 3] >> (i & 7) & 1 == 1
}

impl Coverage {
    /// The coverage of these published bases and route bundles (any depth: those outside the coverage's depths are passed over).
    pub fn build(bases: impl IntoIterator<Item = CellKey>, bundles: impl IntoIterator<Item = CellKey>) -> Coverage {
        let mut roots: Vec<Root> = Vec::new();
        let mut put = |k: CellKey, route: bool| {
            let (lo, hi) = if route { (ROOT, FINEST - 1) } else { (ROOT + 1, FINEST) };
            if k.depth < lo || k.depth > hi {
                return;
            }
            let root = k.ancestor(ROOT).prefix;
            let i = match roots.binary_search_by_key(&root, |r| r.prefix) {
                Ok(i) => i,
                Err(i) => {
                    roots.insert(i, Root { prefix: root, base: vec![0; BASE_BITS.div_ceil(8)], route: vec![0; ROUTE_BITS.div_ceil(8)] });
                    i
                }
            };
            let r = &mut roots[i];
            let (bits, b) = if route { (&mut r.route, bit(root, k, ROOT)) } else { (&mut r.base, bit(root, k, ROOT + 1)) };
            bits[b >> 3] |= 1 << (b & 7);
        };
        for k in bases {
            put(k, false);
        }
        for k in bundles {
            put(k, true);
        }
        Coverage { roots }
    }

    /// Whether a base is published for `k`: None for a cell outside the coverage's depths (asked for the usual way).
    pub fn base(&self, k: CellKey) -> Option<bool> {
        if k.depth <= ROOT || k.depth > FINEST {
            return None;
        }
        let root = k.ancestor(ROOT).prefix;
        Some(self.roots.binary_search_by_key(&root, |r| r.prefix).is_ok_and(|i| get(&self.roots[i].base, bit(root, k, ROOT + 1))))
    }

    /// Whether a route bundle is published at `parent` (the parent of the four cells it holds): None outside the coverage's depths.
    pub fn route(&self, parent: CellKey) -> Option<bool> {
        if parent.depth < ROOT || parent.depth >= FINEST {
            return None;
        }
        let root = parent.ancestor(ROOT).prefix;
        Some(self.roots.binary_search_by_key(&root, |r| r.prefix).is_ok_and(|i| get(&self.roots[i].route, bit(root, parent, ROOT))))
    }

    /// How many roots it holds.
    pub fn roots(&self) -> usize {
        self.roots.len()
    }

    /// As a VSF document: one `root` section a root, its cell (`u` depth, `wm` world cell) and its two bit planes (`t_u3`).
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut b = VsfBuilder::new();
        for r in &self.roots {
            let key = CellKey { depth: ROOT, prefix: r.prefix };
            let mut s = VsfSection::new("root");
            s.add_field_multi("cell", vec![VsfType::u(ROOT as usize, false), VsfType::wm(WorldCell::from_raw(key.raw()))]);
            s.add_field("base", VsfType::t_u3(Tensor::new(vec![r.base.len()], r.base.clone())));
            s.add_field("route", VsfType::t_u3(Tensor::new(vec![r.route.len()], r.route.clone())));
            b = b.add_section_direct(s);
        }
        b.build().map_err(|e| format!("{e:?}"))
    }

    /// From [`Self::encode`]'s document: a root whose cell or bit planes do not read is left out (its cells then fetched the usual way).
    pub fn decode(bytes: &[u8]) -> Option<Coverage> {
        let (header, end) = vsf::VsfHeader::decode(bytes).ok()?;
        let sections = header.sections(bytes, end).ok()?;
        let mut roots = Vec::new();
        for s in sections.into_iter().filter(|s| s.name == "root") {
            let (mut raw, mut base, mut route) = (None, None, None);
            for f in s.fields {
                match f.name.as_str() {
                    "cell" => {
                        for v in &f.values {
                            if let VsfType::wm(w) = v {
                                raw = Some(w.raw());
                            }
                        }
                    }
                    "base" => {
                        if let Some(VsfType::t_u3(t)) = f.values.into_iter().next() {
                            base = Some(t.data);
                        }
                    }
                    "route" => {
                        if let Some(VsfType::t_u3(t)) = f.values.into_iter().next() {
                            route = Some(t.data);
                        }
                    }
                    _ => {}
                }
            }
            // WHY the lengths: the planes come off the network, and a short one would be read past its end by the bit lookups.
            let (Some(raw), Some(base), Some(route)) = (raw, base, route) else { continue };
            if base.len() != BASE_BITS.div_ceil(8) || route.len() != ROUTE_BITS.div_ceil(8) {
                continue;
            }
            roots.push(Root { prefix: raw >> (60 - 2 * ROOT as u32), base, route });
        }
        roots.sort_by_key(|r| r.prefix);
        Some(Coverage { roots })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A base and a bundle listed are there, their neighbours and the cells of a root with nothing are not, the planet's depths are not the coverage's to say, and the document reads back as it was.
    #[test]
    fn the_coverage_says_what_is_published() {
        let at = |lat: f64, lon: f64, d: u8| CellKey::containing(mahere_coord::Coord::from_lat_lon(lat, lon), d);
        let (a14, a9, b12) = (at(47.6, -122.3, 14), at(47.6, -122.3, 9), at(45.5, -110.0, 12));
        let bundle = a14.parent();
        let c = Coverage::build([a14, a9, b12, at(47.6, -122.3, 8)], [bundle]);
        assert_eq!(c.roots(), 2);
        assert_eq!((c.base(a14), c.base(a9), c.base(b12)), (Some(true), Some(true), Some(true)));
        let (_, v) = a14.grid();
        let beside = CellKey::from_grid(a14.diamond(), 14, a14.grid().0 + 1, v);
        assert_eq!(c.base(beside), Some(false), "a neighbour not baked");
        assert_eq!(c.base(at(-33.9, 151.2, 13)), Some(false), "a root with nothing under it");
        assert_eq!((c.base(at(47.6, -122.3, 8)), c.base(at(47.6, -122.3, 15))), (None, None), "outside the coverage's depths");
        assert_eq!((c.route(bundle), c.route(bundle.parent())), (Some(true), Some(false)));
        let back = Coverage::decode(&c.encode().unwrap()).unwrap();
        assert_eq!(back, c);
    }
}
