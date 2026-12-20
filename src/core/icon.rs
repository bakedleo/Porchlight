// The Porchlight icon, drawn in code (used for the tray at run time and for the .ico at build
// time, where build.rs `include!`s this file). A warm lamp in a dark rounded square, with an
// optional status dot.

/// Status dot colour as 0xRRGGBB, or None.
pub fn render_icon(size: u32, dot: Option<u32>) -> Vec<u32> {
    let n = size as f32;
    let ss = 4; // supersampling per axis
    let mut out = vec![0u32; (size * size) as usize];
    for py in 0..size {
        for px in 0..size {
            let (mut r, mut g, mut b, mut a) = (0f32, 0f32, 0f32, 0f32);
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = (px as f32 + (sx as f32 + 0.5) / ss as f32) / n;
                    let y = (py as f32 + (sy as f32 + 0.5) / ss as f32) / n;
                    let c = sample(x, y, dot);
                    let ca = ((c >> 24) & 0xff) as f32 / 255.0;
                    r += ((c >> 16) & 0xff) as f32 * ca;
                    g += ((c >> 8) & 0xff) as f32 * ca;
                    b += (c & 0xff) as f32 * ca;
                    a += ca;
                }
            }
            let k = (ss * ss) as f32;
            let alpha = a / k;
            let (r, g, b) = if a > 0.0 { (r / a, g / a, b / a) } else { (0.0, 0.0, 0.0) };
            out[(py * size + px) as usize] = ((alpha * 255.0).round() as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
        }
    }
    out
}

fn in_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, rad: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + rad, x1 - rad);
    let cy = y.clamp(y0 + rad, y1 - rad);
    (x - cx).powi(2) + (y - cy).powi(2) <= rad * rad
}

fn sample(x: f32, y: f32, dot: Option<u32>) -> u32 {
    // status dot, bottom right, with a dark ring
    if let Some(d) = dot {
        let (cx, cy) = (0.78, 0.78);
        let dist = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        if dist < 0.17 {
            return 0xff000000 | d;
        }
        if dist < 0.23 {
            return 0xff0e1116;
        }
    }
    if !in_round_rect(x, y, 0.04, 0.04, 0.96, 0.96, 0.2) {
        return 0;
    }
    // lamp: glow circle with warm light
    let (lx, ly) = (0.5, 0.42);
    let d = ((x - lx).powi(2) + (y - ly).powi(2)).sqrt();
    if d < 0.2 {
        return 0xffffc857;
    }
    // lamp cap and base
    if in_round_rect(x, y, 0.3, 0.16, 0.7, 0.24, 0.03) {
        return 0xffe8edf3;
    }
    if in_round_rect(x, y, 0.36, 0.64, 0.64, 0.72, 0.03) {
        return 0xffe8edf3;
    }
    if (x - 0.5).abs() < 0.035 && y > 0.72 && y < 0.86 {
        return 0xffe8edf3;
    }
    // soft glow ring
    if d < 0.3 {
        let t = (0.3 - d) / 0.1;
        let a = (t * 0.55 * 255.0) as u32;
        return blend(0xff1c2027, 0xf59e0b, a);
    }
    0xff1c2027
}

fn blend(bg: u32, fg: u32, a: u32) -> u32 {
    let mix = |s: u32| {
        let b = (bg >> s) & 0xff;
        let f = (fg >> s) & 0xff;
        (b * (255 - a) + f * a) / 255
    };
    0xff000000 | mix(16) << 16 | mix(8) << 8 | mix(0)
}

/// Builds a .ico file (32-bit BMP entries) for the given sizes.
pub fn ico_file(sizes: &[u32]) -> Vec<u8> {
    let mut dir = Vec::new();
    let mut data = Vec::new();
    let header_len = 6 + 16 * sizes.len();
    dir.extend_from_slice(&[0, 0, 1, 0]);
    dir.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    for &s in sizes {
        let px = render_icon(s, None);
        let mut bmp = Vec::new();
        // BITMAPINFOHEADER, height doubled (XOR + AND masks)
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(s as i32).to_le_bytes());
        bmp.extend_from_slice(&((s * 2) as i32).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 24]);
        for row in (0..s).rev() {
            for col in 0..s {
                bmp.extend_from_slice(&px[(row * s + col) as usize].to_le_bytes());
            }
        }
        let mask_row = s.div_ceil(32) * 4;
        bmp.extend(std::iter::repeat(0u8).take((mask_row * s) as usize));
        let offset = header_len + data.len();
        dir.push(if s >= 256 { 0 } else { s as u8 });
        dir.push(if s >= 256 { 0 } else { s as u8 });
        dir.extend_from_slice(&[0, 0, 1, 0, 32, 0]);
        dir.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        dir.extend_from_slice(&(offset as u32).to_le_bytes());
        data.extend(bmp);
    }
    dir.extend(data);
    dir
}
