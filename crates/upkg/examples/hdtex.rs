//! Builds an HD texture pack (`*.p2hd`, read by `upkg::texture::hd`) from the game's own textures.
//!
//! ```text
//! hdtex export <Textures dir> <work dir> [--max N]   textures up to N (512) px -> work/in/*.png, work/list.tsv
//! realesrgan-ncnn-vulkan -i work/in -o work/out -n realesrgan-x4plus -s 4 -f png
//! hdtex pack <work dir> <out.p2hd>                   work/out (x4) -> 2x, mips, DXT1/DXT5
//! ```
//! Exported images are padded with `MARGIN` pixels wrapped around from the opposite edge, so the
//! upscaler sees tiling textures as continuous and the cropped result has no seams. The alpha
//! channel is not taken from the upscaler: it is the original alpha resized (bilinear, wrapped),
//! thresholded for masked textures.
//!
//! Pack layout (little endian): `P2HD` u32 version=1, u32 count; per entry: u16 key length, key
//! (lower-case `package.group.name`), u8 format (3 DXT1, 8 DXT5), u32 width, u32 height, u8 mips,
//! per mip (u64 offset, u32 length); then the mip data.
use std::io::Write;
use std::path::{Path, PathBuf};
use upkg::texture::{read_texture, TexFormat};
use upkg::Package;

const MARGIN: u32 = 8;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("export") if a.len() >= 3 => {
            let max = a.iter().position(|x| x == "--max").and_then(|i| a.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(512);
            export(Path::new(&a[1]), Path::new(&a[2]), max)
        }
        Some("pack") if a.len() >= 3 => pack(Path::new(&a[1]), Path::new(&a[2])),
        // Pipeline test without an upscaler: work/in -> work/out at 4x (nearest), `--tint` reddens.
        Some("fake") if a.len() >= 2 => fake(Path::new(&a[1]), a.iter().any(|x| x == "--tint")),
        _ => {
            eprintln!("usage: hdtex export <Textures dir> <work dir> [--max N] | hdtex pack <work dir> <out.p2hd>");
            std::process::exit(2);
        }
    }
}

fn export(dir: &Path, work: &Path, max: u32) {
    let inp = work.join("in");
    std::fs::create_dir_all(&inp).unwrap();
    let mut list = String::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("utx"))).collect();
    files.sort();
    let (mut n, mut skipped) = (0, 0);
    for f in files {
        let Ok(pkg) = Package::open(&f) else { continue };
        // Fonts gain nothing and glyph pages must stay pixel-exact; icon sheets for pad buttons and
        // achievements are drawn small on a handheld.
        let stem = f.file_stem().unwrap().to_string_lossy().to_ascii_lowercase();
        if (0..pkg.exports.len()).any(|i| pkg.export_class(i) == "Font") || ["buttonicons", "achievementicons"].contains(&stem.as_str()) {
            continue;
        }
        for i in 0..pkg.exports.len() {
            if pkg.export_class(i) != "Texture" {
                continue;
            }
            let path = pkg.full_path(upkg::package::ObjRef::Export(i)).to_ascii_lowercase();
            if path.contains(".alphamaps.") || path.contains("heightmap") {
                skipped += 1;
                continue;
            }
            let Ok(t) = read_texture(&pkg, i) else { continue };
            let color = matches!(t.format, TexFormat::P8 | TexFormat::Rgba8 | TexFormat::Rgb8 | TexFormat::Dxt1 | TexFormat::Dxt3 | TexFormat::Dxt5);
            let Some(m0) = t.mips.first() else { continue };
            if !color || m0.data.is_empty() || m0.width < 16 || m0.height < 16 || m0.width.max(m0.height) > max || m0.width != t.width || m0.height != t.height {
                skipped += 1;
                continue;
            }
            let Ok((w, h, mut px)) = t.decode_rgba(0) else { skipped += 1; continue };
            let key = pkg.full_path(upkg::package::ObjRef::Export(i)).to_ascii_lowercase();
            let alpha = if px.chunks(4).all(|p| p[3] == 255) { 0 } else if px.chunks(4).all(|p| p[3] == 0 || p[3] == 255) { 1 } else { 2 };
            // Only binary masks: cut-out texels never show. Textures with soft alpha keep their
            // colour there, since translucent (additive) drawing shows it.
            if alpha == 1 {
                dilate(&mut px, w, h);
            }
            // Wrap-padded RGB (alpha 255: the upscaler only sees colour).
            let (pw, ph) = (w + 2 * MARGIN, h + 2 * MARGIN);
            let mut padded = vec![0u8; (pw * ph * 3) as usize];
            for y in 0..ph {
                for x in 0..pw {
                    let sx = (x + w - MARGIN % w) % w;
                    let sy = (y + h - MARGIN % h) % h;
                    let s = ((sy * w + sx) * 4) as usize;
                    let d = ((y * pw + x) * 3) as usize;
                    padded[d..d + 3].copy_from_slice(&px[s..s + 3]);
                }
            }
            write_png(&inp.join(format!("{key}.png")), pw, ph, png::ColorType::Rgb, &padded);
            std::fs::write(work.join("src").join(format!("{key}.rgba")), &px).or_else(|_| {
                std::fs::create_dir_all(work.join("src"))?;
                std::fs::write(work.join("src").join(format!("{key}.rgba")), &px)
            }).unwrap();
            list += &format!("{key}\t{w}\t{h}\t{alpha}\n");
            n += 1;
        }
    }
    std::fs::write(work.join("list.tsv"), list).unwrap();
    println!("exported {n} textures, skipped {skipped}");
}

/// Gives transparent texels the colour of their opaque neighbours (repeatedly, wrapping), so the
/// upscaler does not bleed the mask colour into the edges of leaves and fences.
fn dilate(px: &mut [u8], w: u32, h: u32) {
    let mut known: Vec<bool> = px.chunks(4).map(|p| p[3] >= 128).collect();
    if !known.iter().any(|&k| k) {
        return;
    }
    for _ in 0..32 {
        let mut changed = false;
        let prev = known.clone();
        let src = px.to_vec();
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if prev[i] {
                    continue;
                }
                let (mut s, mut n) = ([0u32; 3], 0);
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                    let j = (((y as i32 + dy).rem_euclid(h as i32) as u32) * w + (x as i32 + dx).rem_euclid(w as i32) as u32) as usize;
                    if prev[j] {
                        for c in 0..3 {
                            s[c] += src[j * 4 + c] as u32;
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    for c in 0..3 {
                        px[i * 4 + c] = (s[c] / n) as u8;
                    }
                    known[i] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn fake(work: &Path, tint: bool) {
    std::fs::create_dir_all(work.join("out")).unwrap();
    for e in std::fs::read_dir(work.join("in")).unwrap().flatten() {
        let Some((w, h, px)) = read_png_rgba(&e.path()) else { continue };
        let mut out = vec![0u8; (w * h * 16 * 3) as usize];
        for y in 0..h * 4 {
            for x in 0..w * 4 {
                let s = (((y / 4) * w + x / 4) * 4) as usize;
                let d = ((y * w * 4 + x) * 3) as usize;
                out[d..d + 3].copy_from_slice(&px[s..s + 3]);
                if tint {
                    out[d] = 255;
                }
            }
        }
        write_png(&work.join("out").join(e.file_name()), w * 4, h * 4, png::ColorType::Rgb, &out);
    }
}

fn write_png(path: &Path, w: u32, h: u32, ct: png::ColorType, data: &[u8]) {
    let f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut e = png::Encoder::new(f, w, h);
    e.set_color(ct);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(data).unwrap();
}

fn read_png_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let d = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let px = &buf[..info.buffer_size()];
    let out = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => px.to_vec(),
        (png::ColorType::Rgb, png::BitDepth::Eight) => px.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        _ => return None,
    };
    Some((w, h, out))
}

/// Bilinear sample of a wrapped RGBA8 image's alpha at texel-space (x, y).
fn alpha_at(px: &[u8], w: u32, h: u32, x: f32, y: f32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |xx: i64, yy: i64| px[((yy.rem_euclid(h as i64) as u32 * w + xx.rem_euclid(w as i64) as u32) * 4 + 3) as usize] as f32;
    let (xi, yi) = (x0 as i64, y0 as i64);
    let top = at(xi, yi) * (1.0 - fx) + at(xi + 1, yi) * fx;
    let bot = at(xi, yi + 1) * (1.0 - fx) + at(xi + 1, yi + 1) * fx;
    top * (1.0 - fy) + bot * fy
}

fn half(px: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..4 {
                let mut s = 0u32;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (sx, sy) = ((x * 2 + dx).min(w - 1), (y * 2 + dy).min(h - 1));
                    s += px[((sy * w + sx) * 4 + c) as usize] as u32;
                }
                out[((y * nw + x) * 4 + c) as usize] = ((s + 2) / 4) as u8;
            }
        }
    }
    (nw, nh, out)
}

type Packed = (String, u8, u32, u32, Vec<Vec<u8>>);

/// One texture: crop the upscaler's margin, box-filter to 2x, alpha from the original, mips, DXT.
fn pack_one(work: &Path, line: &str) -> Option<Packed> {
    let f: Vec<&str> = line.split('\t').collect();
    let (key, w, h, alpha) = (f[0], f[1].parse::<u32>().ok()?, f[2].parse::<u32>().ok()?, f[3].parse::<u8>().ok()?);
    let (uw, uh, up) = read_png_rgba(&work.join("out").join(format!("{key}.png")))?;
    let scale = uw / (w + 2 * MARGIN);
    if scale < 2 || uh / (h + 2 * MARGIN) != scale {
        return None;
    }
    let src = std::fs::read(work.join("src").join(format!("{key}.rgba"))).ok()?;
    let (cw, ch) = (w * scale, h * scale);
    let mut img = vec![0u8; (cw * ch * 4) as usize];
    for y in 0..ch {
        let s = (((y + MARGIN * scale) * uw + MARGIN * scale) * 4) as usize;
        img[(y * cw * 4) as usize..((y + 1) * cw * 4) as usize].copy_from_slice(&up[s..s + (cw * 4) as usize]);
    }
    let (mut iw, mut ih) = (cw, ch);
    while iw > w * 2 {
        (iw, ih, img) = half(&img, iw, ih);
    }
    // Alpha resized from the original (soft); masks are cut per mip at the threshold that keeps
    // the original's coverage, or thin leaves vanish a few mips down.
    let mut soft = vec![255.0f32; (iw * ih) as usize];
    if alpha != 0 {
        for y in 0..ih {
            for x in 0..iw {
                soft[(y * iw + x) as usize] = alpha_at(&src, w, h, (x as f32 + 0.5) * w as f32 / iw as f32 - 0.5, (y as f32 + 0.5) * h as f32 / ih as f32 - 0.5);
            }
        }
    }
    let coverage = src.chunks(4).filter(|p| p[3] >= 128).count() as f32 / (w * h) as f32;
    let cut = |soft: &[f32]| -> f32 {
        let mut v = soft.to_vec();
        v.sort_by(|a, b| b.total_cmp(a));
        let k = ((coverage * v.len() as f32).round() as usize).min(v.len());
        if k == 0 { 256.0 } else { v[k - 1].max(1.0) }
    };
    let apply = |img: &mut [u8], soft: &[f32]| {
        let t = if alpha == 1 { cut(soft) } else { 0.0 };
        for (p, &a) in img.chunks_mut(4).zip(soft) {
            p[3] = match alpha {
                1 => if a >= t { 255 } else { 0 },
                _ => a.round().clamp(0.0, 255.0) as u8,
            };
        }
    };
    apply(&mut img, &soft);
    let fmt = if alpha == 0 { texpresso::Format::Bc1 } else { texpresso::Format::Bc3 };
    let mut mips = Vec::new();
    let (mut mw, mut mh, mut m) = (iw, ih, img);
    loop {
        let mut block = vec![0u8; fmt.compressed_size(mw as usize, mh as usize)];
        fmt.compress(&m, mw as usize, mh as usize, texpresso::Params { algorithm: texpresso::Algorithm::ClusterFit, ..Default::default() }, &mut block);
        mips.push(block);
        if mw == 1 && mh == 1 {
            break;
        }
        let (nw, nh, mut n) = half(&m, mw, mh);
        soft = half_f(&soft, mw, mh);
        apply(&mut n, &soft);
        (mw, mh, m) = (nw, nh, n);
    }
    Some((key.to_string(), if alpha == 0 { 3 } else { 8 }, iw, ih, mips))
}

/// 2x2 box filter of a single-channel image (clamped at odd edges).
fn half_f(v: &[f32], w: u32, h: u32) -> Vec<f32> {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0f32; (nw * nh) as usize];
    for y in 0..nh {
        for x in 0..nw {
            let mut s = 0.0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                s += v[(((y * 2 + dy).min(h - 1)) * w + (x * 2 + dx).min(w - 1)) as usize];
            }
            out[(y * nw + x) as usize] = s / 4.0;
        }
    }
    out
}

fn pack(work: &Path, out: &Path) {
    let list = std::fs::read_to_string(work.join("list.tsv")).unwrap();
    let lines: Vec<&str> = list.lines().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut packed: Vec<(usize, Packed)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut v = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(l) = lines.get(i) else { break };
                        if let Some(p) = pack_one(work, l) {
                            v.push((i, p));
                        }
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    packed.sort_by_key(|p| p.0);
    let missing = lines.len() - packed.len();
    let count = packed.len() as u32;
    let mut index: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    let mut entries: Vec<(String, u8, u32, u32, Vec<(u64, u32)>)> = Vec::new();
    for (_, (key, fmt, w, h, mips)) in packed {
        let mut offs = Vec::new();
        for m in mips {
            offs.push((data.len() as u64, m.len() as u32));
            data.extend_from_slice(&m);
        }
        entries.push((key, fmt, w, h, offs));
    }
    for (key, fmt, w, h, mips) in &entries {
        index.extend_from_slice(&(key.len() as u16).to_le_bytes());
        index.extend_from_slice(key.as_bytes());
        index.push(*fmt);
        index.extend_from_slice(&w.to_le_bytes());
        index.extend_from_slice(&h.to_le_bytes());
        index.push(mips.len() as u8);
        for (o, l) in mips {
            index.extend_from_slice(&o.to_le_bytes());
            index.extend_from_slice(&l.to_le_bytes());
        }
    }
    let header = 12 + index.len() as u64;
    // Offsets in the index are relative to the data block; fix them up to file offsets.
    let mut fixed = Vec::with_capacity(index.len());
    {
        let mut i = 0;
        while i < index.len() {
            let kl = u16::from_le_bytes([index[i], index[i + 1]]) as usize;
            fixed.extend_from_slice(&index[i..i + 2 + kl + 1 + 8 + 1]);
            let nm = index[i + 2 + kl + 9] as usize;
            i += 2 + kl + 10;
            for _ in 0..nm {
                let o = u64::from_le_bytes(index[i..i + 8].try_into().unwrap()) + header;
                fixed.extend_from_slice(&o.to_le_bytes());
                fixed.extend_from_slice(&index[i + 8..i + 12]);
                i += 12;
            }
        }
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap());
    f.write_all(b"P2HD").unwrap();
    f.write_all(&1u32.to_le_bytes()).unwrap();
    f.write_all(&count.to_le_bytes()).unwrap();
    f.write_all(&fixed).unwrap();
    f.write_all(&data).unwrap();
    println!("packed {count} textures ({} MB), {missing} missing", (header as usize + data.len()) / 1_000_000);
}
