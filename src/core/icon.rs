// The Porchlight icons, drawn in code (used at run time for the tray and the windows, and at
// build time for the files in assets/icons, where build.rs `include!`s this file). All fifteen
// share one shape, a "P" that is also a lamp and an eye, in a rounded square:
// the design is Porchlight's icon pack. An optional status dot goes on top.

/// One icon of the pack: colours as 0xRRGGBB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconStyle {
    /// Stored in the settings.
    pub id: &'static str,
    pub name: &'static str,
    /// Background gradient, start and end.
    pub bg1: u32,
    pub bg2: u32,
    pub body: u32,
    pub ring: u32,
    pub pupil: u32,
    /// The colour of its palette its colour scheme is built on.
    pub seed: u32,
}

const fn style(id: &'static str, name: &'static str, c: [u32; 5], seed: u32) -> IconStyle {
    IconStyle { id, name, bg1: c[0], bg2: c[1], body: c[2], ring: c[3], pupil: c[4], seed }
}

/// The pack, in its order; the first is the default.
pub const ICONS: [IconStyle; 15] = [
    style("original", "Original", [0xc9ff91, 0x46dcaa, 0x074239, 0xabffb0, 0x074239], 0x46dcaa),
    style("lagoon", "Lagoon", [0x91fff0, 0x00b7d6, 0x063752, 0x71fff1, 0x063752], 0x00b7d6),
    style("sky", "Sky", [0xbceaff, 0x5495ff, 0x102c72, 0xa0eaff, 0x102c72], 0x5495ff),
    style("lilac", "Lilac", [0xe9d3ff, 0xa687ff, 0x3b176f, 0xf5cbff, 0x3b176f], 0xa687ff),
    style("orchid", "Orchid", [0xffc0eb, 0xee68ad, 0x611452, 0xffd7ed, 0x611452], 0xee68ad),
    style("honey", "Honey", [0xfff398, 0xffab31, 0x442509, 0xffe993, 0x442509], 0xffab31),
    style("peach", "Peach", [0xffdb9a, 0xff8066, 0x622337, 0xffd799, 0x622337], 0xff8066),
    style("cherry", "Cherry", [0xff7368, 0xc81746, 0xfff8eb, 0xff7368, 0x39081a], 0xc81746),
    style("cobalt", "Cobalt", [0x439cff, 0x1634bd, 0xf6fbff, 0x439cff, 0x031644], 0x1634bd),
    style("evergreen", "Evergreen", [0x119780, 0x02443f, 0xdbffe8, 0x119780, 0x002825], 0x119780),
    style("firefly", "Firefly", [0x253358, 0x060c1c, 0xffc455, 0xffe895, 0x12172a], 0xffc455),
    style("aurora", "Aurora", [0x163e49, 0x04141e, 0x58f9c4, 0xacffdc, 0x001826], 0x58f9c4),
    style("ice", "Ice", [0x203d69, 0x060e21, 0x68dfff, 0xbdfaff, 0x07152c], 0x68dfff),
    style("neon", "Neon", [0x382159, 0x100b24, 0xe4b4ff, 0xffd8fa, 0x210837], 0xe4b4ff),
    style("eclipse", "Eclipse", [0x393b42, 0x090a0e, 0xf4f5fa, 0xd51f46, 0x171722], 0xd51f46),
];

/// The icon with this id, or the default one.
pub fn icon_style(id: &str) -> &'static IconStyle {
    ICONS.iter().find(|i| i.id == id).unwrap_or(&ICONS[0])
}

/// Sizes in the .ico files.
#[allow(dead_code)]
pub const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// The icon as ARGB pixels (not premultiplied). `dot`: status dot colour as 0xRRGGBB, or None.
pub fn render_icon(style: &IconStyle, size: u32, dot: Option<u32>) -> Vec<u32> {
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
                    let c = sample(style, x, y, dot);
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

fn in_circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> bool {
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

/// The colour at (x, y), both 0..1: the shapes of the icon pack's SVG (100 x 100), top first.
fn sample(i: &IconStyle, x: f32, y: f32, dot: Option<u32>) -> u32 {
    // status dot, bottom right, with a dark ring
    if let Some(d) = dot {
        if in_circle(x, y, 0.78, 0.78, 0.17) {
            return 0xff000000 | d;
        }
        if in_circle(x, y, 0.78, 0.78, 0.23) {
            return 0xff0e1116;
        }
    }
    let (px, py) = (x * 100.0, y * 100.0);
    if !in_round_rect(px, py, 0.0, 0.0, 100.0, 100.0, 23.0) {
        return 0;
    }
    let c = if in_circle(px, py, 56.0, 39.0, 3.5) {
        0xfffaf0
    } else if in_circle(px, py, 52.0, 43.0, 10.0) {
        i.pupil
    } else if in_circle(px, py, 52.0, 43.0, 16.0) {
        i.ring
    } else if in_circle(px, py, 52.0, 43.0, 26.0) || in_round_rect(px, py, 26.0, 17.0, 44.0, 84.0, 9.0) {
        i.body
    } else {
        // linear gradient from (0, 0) to (.35, 1)
        let t = ((x * 0.35 + y) / (0.35 * 0.35 + 1.0)).clamp(0.0, 1.0);
        let mix = |s: u32| {
            let a = ((i.bg1 >> s) & 0xff) as f32;
            let b = ((i.bg2 >> s) & 0xff) as f32;
            ((a + (b - a) * t).round() as u32) << s
        };
        mix(16) | mix(8) | mix(0)
    };
    0xff000000 | c
}

/// The icon as an SVG file.
#[allow(dead_code)]
pub fn svg_file(i: &IconStyle) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 100 100">
  <title>Porchlight {}</title>
  <defs><linearGradient id="g" x1="0" y1="0" x2=".35" y2="1"><stop offset="0" stop-color="#{:06x}"/><stop offset="1" stop-color="#{:06x}"/></linearGradient></defs>
  <rect width="100" height="100" rx="23" fill="url(#g)"/>
  <rect x="26" y="17" width="18" height="67" rx="9" fill="#{:06x}"/>
  <circle cx="52" cy="43" r="26" fill="#{:06x}"/>
  <circle cx="52" cy="43" r="16" fill="#{:06x}"/>
  <circle cx="52" cy="43" r="10" fill="#{:06x}"/>
  <circle cx="56" cy="39" r="3.5" fill="#fffaf0"/>
</svg>
"##,
        i.name, i.bg1, i.bg2, i.body, i.body, i.ring, i.pupil
    )
}

/// Builds a .ico file: 32-bit BMP entries, and for 256 px the given PNG.
#[allow(dead_code)]
pub fn ico_file(style: &IconStyle, sizes: &[u32], png256: &[u8]) -> Vec<u8> {
    let mut dir = Vec::new();
    let mut data = Vec::new();
    let header_len = 6 + 16 * sizes.len();
    dir.extend_from_slice(&[0, 0, 1, 0]);
    dir.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    for &s in sizes {
        if s == 256 {
            let offset = header_len + data.len();
            dir.extend_from_slice(&[0, 0, 0, 0, 1, 0, 32, 0]);
            dir.extend_from_slice(&(png256.len() as u32).to_le_bytes());
            dir.extend_from_slice(&(offset as u32).to_le_bytes());
            data.extend_from_slice(png256);
            continue;
        }
        let px = render_icon(style, s, None);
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
        dir.push(s as u8);
        dir.push(s as u8);
        dir.extend_from_slice(&[0, 0, 1, 0, 32, 0]);
        dir.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        dir.extend_from_slice(&(offset as u32).to_le_bytes());
        data.extend(bmp);
    }
    dir.extend(data);
    dir
}
