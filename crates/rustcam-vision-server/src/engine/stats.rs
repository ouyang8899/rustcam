/// Standard deviation of per-pixel saturation `S = (max - min) / max * 255`.
pub fn saturation_stddev(rgb: &[u8]) -> f64 {
    if rgb.len() < 3 {
        return 0.0;
    }
    let mut n = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for px in rgb.as_chunks::<3>().0 {
        let max = px[0].max(px[1]).max(px[2]) as f64;
        let min = px[0].min(px[1]).min(px[2]) as f64;
        let s = if max > 0.0 {
            (max - min) / max * 255.0
        } else {
            0.0
        };
        n += 1.0;
        sum += s;
        sum_sq += s * s;
    }
    if n == 0.0 {
        return 0.0;
    }
    let mean = sum / n;
    (sum_sq / n - mean * mean).max(0.0).sqrt()
}

fn gray_histogram(gray: &[u8], bins: usize) -> Vec<f64> {
    let mut hist = vec![0.0_f64; bins];
    if gray.is_empty() {
        return hist;
    }
    for &v in gray {
        let idx = (v as usize * bins) / 256;
        hist[idx.min(bins - 1)] += 1.0;
    }
    let total = gray.len() as f64;
    for h in &mut hist {
        *h /= total;
    }
    hist
}

/// Pearson correlation of the 32-bin grayscale histograms of two frames.
pub fn hist_correlation(a: &[u8], b: &[u8]) -> f64 {
    let bins = 32;
    let ha = gray_histogram(a, bins);
    let hb = gray_histogram(b, bins);
    let mean_a = ha.iter().sum::<f64>() / bins as f64;
    let mean_b = hb.iter().sum::<f64>() / bins as f64;
    let mut num = 0.0;
    let mut den_a = 0.0;
    let mut den_b = 0.0;
    for i in 0..bins {
        let da = ha[i] - mean_a;
        let db = hb[i] - mean_b;
        num += da * db;
        den_a += da * da;
        den_b += db * db;
    }
    if den_a <= f64::EPSILON || den_b <= f64::EPSILON {
        return 1.0;
    }
    (num / (den_a.sqrt() * den_b.sqrt())).clamp(-1.0, 1.0)
}

/// Fraction of `block`x`block` tiles whose grayscale stddev is below `stddev_max`.
pub fn featureless_block_ratio(
    gray: &[u8],
    width: u32,
    height: u32,
    block: u32,
    stddev_max: f64,
) -> f64 {
    let (w, h, b) = (width as usize, height as usize, block.max(1) as usize);
    if w == 0 || h == 0 || gray.len() < w * h {
        return 0.0;
    }
    let mut total = 0usize;
    let mut flat = 0usize;
    let mut y = 0usize;
    while y + b <= h {
        let mut x = 0usize;
        while x + b <= w {
            let mut sum = 0.0;
            let mut sum_sq = 0.0;
            for yy in y..y + b {
                for xx in x..x + b {
                    let v = gray[yy * w + xx] as f64;
                    sum += v;
                    sum_sq += v * v;
                }
            }
            let n = (b * b) as f64;
            let mean = sum / n;
            let stddev = (sum_sq / n - mean * mean).max(0.0).sqrt();
            total += 1;
            if stddev < stddev_max {
                flat += 1;
            }
            x += b;
        }
        y += b;
    }
    if total == 0 {
        0.0
    } else {
        flat as f64 / total as f64
    }
}

/// Horizontal and vertical neighbouring-pixel gradient energies.
pub fn edge_energies(gray: &[u8], width: u32, height: u32) -> (f64, f64) {
    let (w, h) = (width as usize, height as usize);
    if w < 2 || h < 2 || gray.len() < w * h {
        return (0.0, 0.0);
    }
    let mut vertical = 0.0;
    let mut horizontal = 0.0;
    for y in 0..h {
        for x in 0..w {
            let v = gray[y * w + x] as f64;
            if x + 1 < w {
                vertical += (gray[y * w + x + 1] as f64 - v).abs();
            }
            if y + 1 < h {
                horizontal += (gray[(y + 1) * w + x] as f64 - v).abs();
            }
        }
    }
    (vertical, horizontal)
}

/// Distinguishes 0 and 90 degrees only.
pub fn rotation_from_edges(vertical: f64, horizontal: f64) -> i32 {
    if horizontal > 0.0 && horizontal > vertical * 1.5 {
        90
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_pixels_have_zero_saturation() {
        let rgb = vec![100, 100, 100, 50, 50, 50];
        assert_eq!(saturation_stddev(&rgb), 0.0);
    }

    #[test]
    fn colorful_pixels_have_positive_saturation() {
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128];
        assert!(saturation_stddev(&rgb) > 50.0);
    }

    #[test]
    fn histogram_of_identical_images_is_one() {
        let gray: Vec<u8> = (0..=255).collect();
        assert!((hist_correlation(&gray, &gray) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn disjoint_histograms_are_negatively_correlated() {
        let dark = vec![0u8; 64];
        let bright = vec![255u8; 64];
        assert!(hist_correlation(&dark, &bright) < 0.0);
    }

    #[test]
    fn uniform_image_is_fully_featureless() {
        let gray = vec![90u8; 16 * 16];
        let ratio = featureless_block_ratio(&gray, 16, 16, 8, 3.0);
        assert!((ratio - 1.0).abs() < 1e-9);
    }

    #[test]
    fn checkerboard_is_not_featureless() {
        let mut gray = vec![0u8; 16 * 16];
        for y in 0..16 {
            for x in 0..16 {
                if (x + y) % 2 == 0 {
                    gray[y * 16 + x] = 255;
                }
            }
        }
        let ratio = featureless_block_ratio(&gray, 16, 16, 8, 3.0);
        assert_eq!(ratio, 0.0);
    }

    #[test]
    fn vertical_stripes_produce_more_vertical_energy() {
        let mut gray = vec![0u8; 16 * 16];
        for y in 0..16 {
            for x in 0..16 {
                if x % 2 == 0 {
                    gray[y * 16 + x] = 255;
                }
            }
        }
        let (vertical, horizontal) = edge_energies(&gray, 16, 16);
        assert!(vertical > horizontal * 2.0);
        assert_eq!(rotation_from_edges(vertical, horizontal), 0);
    }

    #[test]
    fn horizontal_stripes_look_rotated() {
        let mut gray = vec![0u8; 16 * 16];
        for y in 0..16 {
            for x in 0..16 {
                if y % 2 == 0 {
                    gray[y * 16 + x] = 255;
                }
            }
        }
        let (vertical, horizontal) = edge_energies(&gray, 16, 16);
        assert_eq!(rotation_from_edges(vertical, horizontal), 90);
    }
}
