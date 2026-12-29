//! RevGrove's icon master. Coordinates are percentages of the colored tile.
//! The display background and drop shadow are not part of the icon.
const WHITE: [u8; 3] = [245, 252, 255];
const NODES: [(f32, f32); 4] = [(50., 18.), (24.3, 45.), (75.4, 36.2), (50., 79.4)];
const LEFT: [(f32, f32); 4] = [(50., 67.4), (50., 55.2), (30., 63.3), (28., 51.6)];
const RIGHT: [(f32, f32); 4] = [(50., 59.4), (50., 47.3), (69., 54.7), (72., 42.9)];

type Point = (f32, f32);
const STEPS: usize = 24;

fn curve([a, b, c, d]: [Point; 4]) -> [Point; STEPS + 1] {
    std::array::from_fn(|i| {
        let t = i as f32 / STEPS as f32;
        let u = 1. - t;
        let mix =
            |a, b, c, d| u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d;
        (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
    })
}

fn touches(segments: &[Point], (x, y): Point, width: f32) -> bool {
    segments.windows(2).any(|w| {
        let (a, b) = w[0];
        let dx = w[1].0 - a;
        let dy = w[1].1 - b;
        let t = (((x - a) * dx + (y - b) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (x - a - t * dx).powi(2) + (y - b - t * dy).powi(2) <= width * width
    })
}

struct Mark {
    nodes: [Point; 4],
    left: [Point; STEPS + 1],
    right: [Point; STEPS + 1],
    outer: f32,
    inner: f32,
    stroke: f32,
}

impl Mark {
    fn for_size(n: usize) -> Self {
        let px = 100. / n as f32;
        let mut nodes = NODES;
        // Align the stem and ring centres to the small raster. Keep an
        // open counter even when the normal ring would be under a pixel.
        if n <= 24 {
            for p in &mut nodes {
                *p = ((p.0 / px).round() * px, (p.1 / px).round() * px);
            }
        }
        Self {
            nodes,
            left: curve(LEFT),
            right: curve(RIGHT),
            outer: 9.15_f32.max(1.86 * px),
            inner: 5.0_f32.max(0.93 * px),
            stroke: 2.6_f32.max(0.65 * px),
        }
    }

    fn sample(&self, x: f32, y: f32) -> Option<[u8; 3]> {
        let dx = ((x - 50.).abs() - 30.).max(0.);
        let dy = ((y - 50.).abs() - 30.).max(0.);
        if dx * dx + dy * dy > 400. {
            return None;
        }
        let blend = (x + 1.35 * y) / 235.;
        let tile = [
            (35. + 53. * blend).round() as u8,
            (168. - 87. * blend).round() as u8,
            (231. + 14. * blend).round() as u8,
        ];
        for (i, &(u, v)) in self.nodes.iter().enumerate() {
            let d = (x - u).powi(2) + (y - v).powi(2);
            if d <= self.outer * self.outer {
                return Some(if i == 0 || d >= self.inner * self.inner {
                    WHITE
                } else {
                    tile
                });
            }
        }
        let ink = (x - 50.).abs() <= self.stroke && (18.0..80.).contains(&y)
            || (22.0..54.).contains(&x)
                && (45.0..73.).contains(&y)
                && touches(&self.left, (x, y), self.stroke)
            || (46.0..78.).contains(&x)
                && (37.0..65.).contains(&y)
                && touches(&self.right, (x, y), self.stroke);
        Some(if ink { WHITE } else { tile })
    }
}

fn bitmap(n: usize) -> Vec<u8> {
    let mark = Mark::for_size(n);
    let mut result = Vec::new();
    for field in [
        40,
        n as u32,
        n as u32 * 2,
        32 << 16 | 1,
        0,
        (n * n * 4) as u32,
        0,
        0,
        0,
        0,
    ] {
        result.extend(field.to_le_bytes());
    }
    let stride = n.div_ceil(32) * 4;
    let mut mask = vec![0u8; stride * n];
    for dy in 0..n {
        for x in 0..n {
            let mut rgb = [0u32; 3];
            let mut count = 0;
            for iy in 0..4 {
                for ix in 0..4 {
                    let scaled = |i: usize, k: usize| ((4 * i + k) as f32 + 0.5) * 25. / (n as f32);
                    if let Some(c) = mark.sample(scaled(x, ix), scaled(n - dy - 1, iy)) {
                        for j in 0..3 {
                            rgb[j] += c[j] as u32;
                        }
                        count += 1;
                    }
                }
            }
            if count == 0 {
                mask[stride * dy + x / 8] |= 1 << (7 - x % 8);
            }
            result.extend(rgb.into_iter().rev().map(|c| (c / count.max(1)) as u8));
            result.push(((255 * count + 8) / 16) as u8);
        }
    }
    result.extend(mask);
    result
}
pub fn icon() -> Vec<u8> {
    let sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
    let mut out = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut images = Vec::new();
    for n in sizes {
        let image = bitmap(n);
        out.extend([n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((image.len() as u32).to_le_bytes());
        out.extend(((6 + sizes.len() * 16 + images.len()) as u32).to_le_bytes());
        images.extend(image);
    }
    out.extend(images);
    out
}
