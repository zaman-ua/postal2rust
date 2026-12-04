//! Smoothed-model packs (`*.p2hm`): skeletal mesh sections after curved subdivision
//! ([`crate::subdiv`]), baked ahead of time by `examples/hdmesh.rs` so the game does not spend
//! tens of milliseconds per new character mesh on a handheld CPU.
//!
//! Per mesh (key: lower-case `package.group.name`) and part (index in the LOD's section order),
//! up to three [`Variant`]s. Layout (little endian): `P2HM`, u32 version = 1, u32 entry count;
//! per entry: u16 key length, key, u8 variant, u16 part, u32 vertices, u32 indices, u64 offset;
//! at the offset: positions (3 f32), normals (3 f32), uvs (2 f32), joints (4 u16), weights
//! (4 f32) per vertex, then u32 indices.
use crate::model::SkinSection;
use std::collections::HashMap;
use std::io::Write;
use std::sync::OnceLock;

/// Which smoothed section of a mesh part.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Variant {
    /// The full LOD, subdivided once: the character at normal distance.
    Full = 0,
    /// The full LOD, subdivided twice: close up and first-person arms.
    Near = 1,
    /// LOD 1 subdivided once, so stepping down from [`Variant::Full`] does not pop.
    Lod1 = 2,
}

impl Variant {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Full,
            1 => Self::Near,
            2 => Self::Lod1,
            _ => return None,
        })
    }
}

type Key = (String, Variant, u16);
struct Loc {
    data: &'static [u8],
    verts: usize,
    indices: usize,
}

static PACKS: OnceLock<HashMap<Key, Loc>> = OnceLock::new();

/// Opens the packs (later ones win). Call once at startup; returns how many sections they hold.
pub fn install(paths: &[std::path::PathBuf]) -> usize {
    let mut all = HashMap::new();
    for p in paths {
        match open(p) {
            Ok(m) => all.extend(m),
            Err(e) => eprintln!("hd models: {}: {e}", p.display()),
        }
    }
    let n = all.len();
    let _ = PACKS.set(all);
    n
}

/// Whether any pack is installed.
pub fn installed() -> bool {
    PACKS.get().is_some_and(|p| !p.is_empty())
}

const VERT_BYTES: usize = 12 + 12 + 8 + 8 + 16;

fn open(path: &std::path::Path) -> std::io::Result<HashMap<Key, Loc>> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not a P2HM pack");
    let f = std::fs::File::open(path)?;
    // SAFETY: read-only game data, mapped for the life of the process.
    let map: &'static [u8] = Box::leak(Box::new(unsafe { memmap2::Mmap::map(&f)? }));
    if map.len() < 12 || &map[..4] != b"P2HM" || u32::from_le_bytes(map[4..8].try_into().unwrap()) != 1 {
        return Err(bad());
    }
    let get = |i: usize, n: usize| map.get(i..i + n).ok_or_else(bad);
    let count = u32::from_le_bytes(get(8, 4)?.try_into().unwrap()) as usize;
    let mut out = HashMap::with_capacity(count);
    let mut i = 12;
    for _ in 0..count {
        let kl = u16::from_le_bytes(get(i, 2)?.try_into().unwrap()) as usize;
        let key = String::from_utf8_lossy(get(i + 2, kl)?).into_owned();
        i += 2 + kl;
        let variant = Variant::from_u8(get(i, 1)?[0]).ok_or_else(bad)?;
        let part = u16::from_le_bytes(get(i + 1, 2)?.try_into().unwrap());
        let verts = u32::from_le_bytes(get(i + 3, 4)?.try_into().unwrap()) as usize;
        let indices = u32::from_le_bytes(get(i + 7, 4)?.try_into().unwrap()) as usize;
        let off = u64::from_le_bytes(get(i + 11, 8)?.try_into().unwrap()) as usize;
        i += 19;
        let data = get(off, verts * VERT_BYTES + indices * 4)?;
        out.insert((key, variant, part), Loc { data, verts, indices });
    }
    Ok(out)
}

/// The baked section of `mesh_key` (lower-case `package.group.name`), if a pack has it.
pub fn lookup(mesh_key: &str, variant: Variant, part: usize) -> Option<SkinSection> {
    let l = PACKS.get()?.get(&(mesh_key.to_string(), variant, part as u16))?;
    let mut d = l.data;
    let mut take = |n: usize| {
        let (a, b) = d.split_at(n);
        d = b;
        a
    };
    let f32s = |b: &[u8]| b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>();
    let v = l.verts;
    let pos = f32s(take(v * 12));
    let nrm = f32s(take(v * 12));
    let uv = f32s(take(v * 8));
    let joints: Vec<[u16; 4]> = take(v * 8).chunks_exact(8).map(|c| [0, 1, 2, 3].map(|k| u16::from_le_bytes([c[k * 2], c[k * 2 + 1]]))).collect();
    let w = f32s(take(v * 16));
    let indices = take(l.indices * 4).chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    Some(SkinSection {
        positions: pos.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        normals: nrm.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        uvs: uv.chunks_exact(2).map(|c| [c[0], c[1]]).collect(),
        joints,
        weights: w.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect(),
        indices,
    })
}

/// Writes a pack: `(mesh key, variant, part, section)` entries.
pub fn write(path: &std::path::Path, entries: &[(String, Variant, u16, SkinSection)]) -> std::io::Result<()> {
    let header: usize = 12 + entries.iter().map(|e| 2 + e.0.len() + 19).sum::<usize>();
    let mut index = Vec::with_capacity(header);
    let mut data = Vec::new();
    for (key, variant, part, s) in entries {
        index.extend_from_slice(&(key.len() as u16).to_le_bytes());
        index.extend_from_slice(key.as_bytes());
        index.push(*variant as u8);
        index.extend_from_slice(&part.to_le_bytes());
        index.extend_from_slice(&(s.positions.len() as u32).to_le_bytes());
        index.extend_from_slice(&(s.indices.len() as u32).to_le_bytes());
        index.extend_from_slice(&((header + data.len()) as u64).to_le_bytes());
        for p in &s.positions {
            p.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
        }
        for p in &s.normals {
            p.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
        }
        for p in &s.uvs {
            p.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
        }
        for p in &s.joints {
            p.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
        }
        for p in &s.weights {
            p.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
        }
        s.indices.iter().for_each(|v| data.extend_from_slice(&v.to_le_bytes()));
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(b"P2HM")?;
    f.write_all(&1u32.to_le_bytes())?;
    f.write_all(&(entries.len() as u32).to_le_bytes())?;
    f.write_all(&index)?;
    f.write_all(&data)?;
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = SkinSection { positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]], normals: vec![[0.0, 0.0, 1.0]; 3], uvs: vec![[0.5, 0.25]; 3], joints: vec![[1, 2, 3, 4]; 3], weights: vec![[0.25; 4]; 3], indices: vec![0, 1, 2] };
        let dir = std::env::temp_dir().join(format!("p2hm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.p2hm");
        write(&p, &[("pkg.mesh".into(), Variant::Near, 3, s)]).unwrap();
        let m = open(&p).unwrap();
        let l = &m[&("pkg.mesh".to_string(), Variant::Near, 3)];
        assert_eq!((l.verts, l.indices), (3, 3));
        let _ = PACKS.set(m);
        let back = lookup("pkg.mesh", Variant::Near, 3).unwrap();
        assert_eq!(back.positions[2], [7.0, 8.0, 9.0]);
        assert_eq!(back.joints[1], [1, 2, 3, 4]);
        assert_eq!(back.indices, vec![0, 1, 2]);
        assert!(lookup("pkg.mesh", Variant::Full, 3).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
