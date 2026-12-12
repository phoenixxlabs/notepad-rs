// Generates app.res (icon + manifest) by hand so no rc.exe / SDK is needed,
// and hands it straight to link.exe.
use std::{env, fs, path::PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_MANIFEST: u16 = 24;

fn main() {
    println!("cargo:rerun-if-changed=notepad.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut res = Vec::new();
    // Null header every .res file starts with.
    res.extend(0u32.to_le_bytes());
    res.extend(32u32.to_le_bytes());
    res.extend([0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    res.extend([0u8; 16]);

    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes());
    group.extend((sizes.len() as u16).to_le_bytes());
    // The standalone installer uses the same images in ICO format.
    let mut ico = group.clone();
    let mut pixels = Vec::new();
    for (i, &s) in sizes.iter().enumerate() {
        let dib = icon_image(s);
        let id = (i + 1) as u16;
        group.push(if s >= 256 { 0 } else { s as u8 });
        group.push(if s >= 256 { 0 } else { s as u8 });
        group.extend([0u8, 0]);
        group.extend(1u16.to_le_bytes());
        group.extend(32u16.to_le_bytes());
        group.extend((dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&group[group.len() - 12..]);
        ico.extend(((6 + sizes.len() * 16 + pixels.len()) as u32).to_le_bytes());
        pixels.extend_from_slice(&dib);
        group.extend(id.to_le_bytes());
        entry(&mut res, RT_ICON, id, &dib, 0x1010);
    }
    ico.extend(pixels);
    fs::write(out.join("notepad.ico"), ico).unwrap();
    entry(&mut res, RT_GROUP_ICON, 1, &group, 0x1030);
    let manifest = fs::read("notepad.manifest").unwrap();
    entry(&mut res, RT_MANIFEST, 1, &manifest, 0x1030);

    let res_path = out.join("app.res");
    fs::write(&res_path, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    // Setup and explicit external actions use ShellExecute. Ordinary editing does not.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:shell32.dll");
    // Winsock is only needed by the HTML live preview: load it on first use, not at startup.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:ws2_32.dll");
    // Only needed for a COM error report (emoji renderer) and for random hash seeds (live preview
    // token): load them if that ever happens, not at startup.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:oleaut32.dll");
    if !env::var("TARGET").unwrap_or_default().contains("-win7-") {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:bcryptprimitives.dll");
    }
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}

fn entry(out: &mut Vec<u8>, typ: u16, name: u16, data: &[u8], flags: u16) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(typ.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(name.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(flags.to_le_bytes());
    out.extend(0x0409u16.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

// ---- procedural icon: a sheet of paper with a folded corner and text lines ----

fn rrect(x: f32, y: f32, l: f32, t: f32, r: f32, b: f32, rad: f32) -> bool {
    if x < l || x > r || y < t || y > b {
        return false;
    }
    let dx = (l + rad - x).max(x - (r - rad)).max(0.0);
    let dy = (t + rad - y).max(y - (b - rad)).max(0.0);
    dx * dx + dy * dy <= rad * rad
}

/// Returns straight-alpha RGBA for a point in unit space (y down).
fn shade(x: f32, y: f32) -> [f32; 4] {
    const L: f32 = 0.16;
    const T: f32 = 0.06;
    const R: f32 = 0.84;
    const B: f32 = 0.94;
    const F: f32 = 0.24; // fold size
    const W: f32 = 0.045; // border width
    let border = [0.24, 0.27, 0.32, 1.0];
    let paper = [0.985, 0.985, 0.975, 1.0];
    let fold = [0.80, 0.85, 0.92, 1.0];
    let line = [0.55, 0.59, 0.66, 1.0];
    let rust = [0.80, 0.36, 0.15, 1.0];
    let clear = [0.0, 0.0, 0.0, 0.0];

    let fx = x - (R - F); // >0 inside fold column
    let fy = y - T; // <F inside fold row
    let in_fold_box = fx > 0.0 && fy < F;
    // Past the diagonal = cut away.
    if in_fold_box && fx > fy {
        return clear;
    }
    if !rrect(x, y, L, T, R, B, 0.06) {
        return clear;
    }
    // Diagonal crease and the fold triangle.
    if in_fold_box {
        if (fx - fy).abs() < W * 0.75 || fy > F - W {
            return border;
        }
        if fx < W && fy < F {
            return border;
        }
        return fold;
    }
    if !rrect(x, y, L + W, T + W, R - W, B - W, 0.03) {
        return border;
    }
    let lines: [(f32, f32, [f32; 4]); 4] = [(0.40, 0.70, rust), (0.53, 0.70, line), (0.66, 0.70, line), (0.79, 0.56, line)];
    for (cy, end, col) in lines {
        if (y - cy).abs() < 0.035 && x > 0.28 && x < end {
            return col;
        }
    }
    paper
}

fn icon_image(s: u32) -> Vec<u8> {
    let ss = 4u32; // supersampling
    let mut px = vec![[0u8; 4]; (s * s) as usize];
    for py in 0..s {
        for pxi in 0..s {
            let mut acc = [0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = (pxi as f32 + (sx as f32 + 0.5) / ss as f32) / s as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / ss as f32) / s as f32;
                    let c = shade(x, y);
                    // accumulate premultiplied
                    acc[0] += c[0] * c[3];
                    acc[1] += c[1] * c[3];
                    acc[2] += c[2] * c[3];
                    acc[3] += c[3];
                }
            }
            let n = (ss * ss) as f32;
            let a = acc[3] / n;
            let (r, g, b) = if a > 0.0 { (acc[0] / n / a, acc[1] / n / a, acc[2] / n / a) } else { (0.0, 0.0, 0.0) };
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            px[(py * s + pxi) as usize] = [q(b), q(g), q(r), q(a)];
        }
    }
    // Explorer's large icon is cold data in the same image as the editor.
    // Store its exact RGBA pixels as PNG, keeping small window icons as DIBs.
    if s == 256 {
        for pixel in &mut px {
            pixel.swap(0, 2);
        }
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, s, s);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("icon header");
        writer.write_image_data(px.as_flattened()).expect("icon pixels");
        writer.finish().expect("icon trailer");
        return data;
    }
    let mask_stride = s.div_ceil(32) * 4;
    let mut d = Vec::new();
    d.extend(40u32.to_le_bytes());
    d.extend((s as i32).to_le_bytes());
    d.extend(((s * 2) as i32).to_le_bytes());
    d.extend(1u16.to_le_bytes());
    d.extend(32u16.to_le_bytes());
    d.extend(0u32.to_le_bytes());
    d.extend((s * s * 4 + mask_stride * s).to_le_bytes());
    d.extend([0u8; 16]);
    for row in (0..s).rev() {
        for col in 0..s {
            d.extend(px[(row * s + col) as usize]);
        }
    }
    for row in (0..s).rev() {
        let mut bits = vec![0u8; mask_stride as usize];
        for col in 0..s {
            if px[(row * s + col) as usize][3] == 0 {
                bits[(col / 8) as usize] |= 0x80 >> (col % 8);
            }
        }
        d.extend(bits);
    }
    d
}
