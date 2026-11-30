use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

const REGION_SIZE: usize = 8;
const MIN_DYNAMIC_RANGE: u8 = 24;
const MIN_IMAGE_EDGE: usize = 5 * REGION_SIZE;
const ROW_SKIP: usize = 2;
const MIN_CENTER_HITS: u32 = 2;
const MAX_CANDIDATES: usize = 12;
const MAX_MODULE_SIZE_RATIO: f64 = 1.5;
const MAX_LEG_RATIO: f64 = 1.3;
const HYPOTENUSE_TOLERANCE: f64 = 0.1;
const VERSION_SEARCH_RADIUS: i32 = 2;
const MIN_TIMING_SAMPLES: usize = 5;
const MIN_TIMING_MATCH: f64 = 0.8;

struct FinderCenter {
    x: f64,
    y: f64,
    module_size: f64,
    count: u32,
}

fn distance(a: &FinderCenter, b: &FinderCenter) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn is_finder_ratio(counts: &[usize; 5]) -> bool {
    if counts.contains(&0) {
        return false;
    }
    let total: usize = counts.iter().sum();
    if total < 7 {
        return false;
    }
    let module_size = total as f64 / 7.0;
    let max_variance = module_size / 2.0;
    (module_size - counts[0] as f64).abs() < max_variance
        && (module_size - counts[1] as f64).abs() < max_variance
        && (3.0 * module_size - counts[2] as f64).abs() < 3.0 * max_variance
        && (module_size - counts[3] as f64).abs() < max_variance
        && (module_size - counts[4] as f64).abs() < max_variance
}

fn center_from_end(counts: &[usize; 5], end: usize) -> f64 {
    end as f64 - counts[4] as f64 - counts[3] as f64 - counts[2] as f64 / 2.0
}

struct Binarized {
    dark: Vec<bool>,
    width: usize,
    height: usize,
}

impl Binarized {
    fn new(luma: &[u8], width: usize, height: usize) -> Self {
        let regions_x = width.div_ceil(REGION_SIZE);
        let regions_y = height.div_ceil(REGION_SIZE);
        let mut black_points = vec![0.0f64; regions_x * regions_y];
        for ry in 0..regions_y {
            for rx in 0..regions_x {
                let mut min = u8::MAX;
                let mut max = 0u8;
                let mut sum = 0u32;
                for dy in 0..REGION_SIZE {
                    let row = (ry * REGION_SIZE + dy).min(height - 1) * width;
                    for dx in 0..REGION_SIZE {
                        let value = luma[row + (rx * REGION_SIZE + dx).min(width - 1)];
                        min = min.min(value);
                        max = max.max(value);
                        sum += u32::from(value);
                    }
                }
                let mut black_point = f64::from(sum) / (REGION_SIZE * REGION_SIZE) as f64;
                if max - min <= MIN_DYNAMIC_RANGE {
                    black_point = f64::from(min) / 2.0;
                    if rx > 0 && ry > 0 {
                        let neighbors = (black_points[(ry - 1) * regions_x + rx]
                            + 2.0 * black_points[ry * regions_x + rx - 1]
                            + black_points[(ry - 1) * regions_x + rx - 1])
                            / 4.0;
                        if f64::from(min) < neighbors {
                            black_point = neighbors;
                        }
                    }
                }
                black_points[ry * regions_x + rx] = black_point;
            }
        }
        let mut dark = vec![false; width * height];
        for ry in 0..regions_y {
            let top = ry.clamp(2, regions_y - 3);
            for rx in 0..regions_x {
                let left = rx.clamp(2, regions_x - 3);
                let mut sum = 0.0;
                for oy in top - 2..=top + 2 {
                    for ox in left - 2..=left + 2 {
                        sum += black_points[oy * regions_x + ox];
                    }
                }
                let threshold = sum / 25.0;
                for y in ry * REGION_SIZE..((ry + 1) * REGION_SIZE).min(height) {
                    for x in rx * REGION_SIZE..((rx + 1) * REGION_SIZE).min(width) {
                        let index = y * width + x;
                        dark[index] = f64::from(luma[index]) <= threshold;
                    }
                }
            }
        }
        Self {
            dark,
            width,
            height,
        }
    }

    fn is_dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.width + x]
    }

    fn cross_check(
        &self,
        fixed: usize,
        start: usize,
        max_count: usize,
        original_total: usize,
        vertical: bool,
    ) -> Option<f64> {
        let limit = if vertical { self.height } else { self.width };
        let is_dark = |position: usize| {
            if vertical {
                self.is_dark(fixed, position)
            } else {
                self.is_dark(position, fixed)
            }
        };
        let mut counts = [0usize; 5];
        let mut position = start as isize;
        while position >= 0 && is_dark(position as usize) {
            counts[2] += 1;
            position -= 1;
        }
        if position < 0 {
            return None;
        }
        while position >= 0 && !is_dark(position as usize) && counts[1] <= max_count {
            counts[1] += 1;
            position -= 1;
        }
        if position < 0 || counts[1] > max_count {
            return None;
        }
        while position >= 0 && is_dark(position as usize) && counts[0] <= max_count {
            counts[0] += 1;
            position -= 1;
        }
        if counts[0] > max_count {
            return None;
        }
        let mut position = start + 1;
        while position < limit && is_dark(position) {
            counts[2] += 1;
            position += 1;
        }
        if position == limit {
            return None;
        }
        while position < limit && !is_dark(position) && counts[3] < max_count {
            counts[3] += 1;
            position += 1;
        }
        if position == limit || counts[3] >= max_count {
            return None;
        }
        while position < limit && is_dark(position) && counts[4] < max_count {
            counts[4] += 1;
            position += 1;
        }
        if counts[4] >= max_count {
            return None;
        }
        let total: usize = counts.iter().sum();
        if 5 * total.abs_diff(original_total) >= 2 * original_total {
            return None;
        }
        if is_finder_ratio(&counts) {
            Some(center_from_end(&counts, position))
        } else {
            None
        }
    }

    fn record_center(
        &self,
        counts: &[usize; 5],
        end_x: usize,
        y: usize,
        centers: &mut Vec<FinderCenter>,
    ) {
        let total: usize = counts.iter().sum();
        let row_center_x = center_from_end(counts, end_x);
        let Some(center_y) = self.cross_check(row_center_x as usize, y, counts[2], total, true)
        else {
            return;
        };
        let Some(center_x) = self.cross_check(
            center_y as usize,
            row_center_x as usize,
            counts[2],
            total,
            false,
        ) else {
            return;
        };
        let module_size = total as f64 / 7.0;
        if let Some(existing) = centers.iter_mut().find(|center| {
            (center.x - center_x).abs() <= module_size
                && (center.y - center_y).abs() <= module_size
                && (center.module_size - module_size).abs() <= center.module_size.max(1.0)
        }) {
            let previous = f64::from(existing.count);
            let merged = previous + 1.0;
            existing.x = (existing.x * previous + center_x) / merged;
            existing.y = (existing.y * previous + center_y) / merged;
            existing.module_size = (existing.module_size * previous + module_size) / merged;
            existing.count += 1;
            return;
        }
        centers.push(FinderCenter {
            x: center_x,
            y: center_y,
            module_size,
            count: 1,
        });
    }

    fn finder_centers(&self) -> Vec<FinderCenter> {
        let mut centers = Vec::new();
        for y in (0..self.height).step_by(ROW_SKIP) {
            let mut counts = [0usize; 5];
            let mut state = 0usize;
            for x in 0..self.width {
                if self.is_dark(x, y) {
                    if state % 2 == 1 {
                        state += 1;
                    }
                    counts[state] += 1;
                } else if state % 2 == 1 {
                    counts[state] += 1;
                } else if state == 4 {
                    if is_finder_ratio(&counts) {
                        self.record_center(&counts, x, y, &mut centers);
                    }
                    counts = [counts[2], counts[3], counts[4], 1, 0];
                    state = 3;
                } else {
                    state += 1;
                    counts[state] += 1;
                }
            }
            if state == 4 && is_finder_ratio(&counts) {
                self.record_center(&counts, self.width, y, &mut centers);
            }
        }
        centers
    }

    fn timing_matches(
        &self,
        corner: &FinderCenter,
        along: &FinderCenter,
        across: &FinderCenter,
        version: i32,
    ) -> bool {
        let length = distance(corner, along);
        let across_length = distance(corner, across);
        let modules = 10 + 4 * version;
        let step = length / f64::from(modules);
        let (ux, uy) = ((along.x - corner.x) / length, (along.y - corner.y) / length);
        let (vx, vy) = (
            (across.x - corner.x) / across_length,
            (across.y - corner.y) / across_length,
        );
        let mut samples = 0usize;
        let mut matches = 0usize;
        for k in 5..=modules - 5 {
            let offset = f64::from(k);
            let x = (corner.x + (ux * offset + vx * 3.0) * step).round();
            let y = (corner.y + (uy * offset + vy * 3.0) * step).round();
            let inside =
                (0.0..self.width as f64).contains(&x) && (0.0..self.height as f64).contains(&y);
            if !inside {
                return false;
            }
            samples += 1;
            if self.is_dark(x as usize, y as usize) == ((k - 5) % 2 == 0) {
                matches += 1;
            }
        }
        samples >= MIN_TIMING_SAMPLES && matches as f64 >= samples as f64 * MIN_TIMING_MATCH
    }

    fn has_timing_pattern(
        &self,
        corner: &FinderCenter,
        along: &FinderCenter,
        across: &FinderCenter,
        row_module_size: f64,
    ) -> bool {
        let length = distance(corner, along);
        let mut angle = (along.y - corner.y).atan2(along.x - corner.x).abs() % FRAC_PI_2;
        if angle > FRAC_PI_4 {
            angle = FRAC_PI_2 - angle;
        }
        let module_size = row_module_size * angle.cos();
        let estimate = ((length / module_size - 10.0) / 4.0).round() as i32;
        (estimate - VERSION_SEARCH_RADIUS..=estimate + VERSION_SEARCH_RADIUS)
            .filter(|version| (1..=40).contains(version))
            .any(|version| self.timing_matches(corner, along, across, version))
    }

    fn is_qr_triple(&self, a: &FinderCenter, b: &FinderCenter, c: &FinderCenter) -> bool {
        let min_size = a.module_size.min(b.module_size).min(c.module_size);
        let max_size = a.module_size.max(b.module_size).max(c.module_size);
        if max_size > min_size * MAX_MODULE_SIZE_RATIO {
            return false;
        }
        let (ab, bc, ca) = (distance(a, b), distance(b, c), distance(c, a));
        let (corner, first, second, hypotenuse) = if bc >= ab && bc >= ca {
            (a, b, c, bc)
        } else if ca >= ab && ca >= bc {
            (b, c, a, ca)
        } else {
            (c, a, b, ab)
        };
        let leg_a = distance(corner, first);
        let leg_b = distance(corner, second);
        if leg_a.max(leg_b) > leg_a.min(leg_b) * MAX_LEG_RATIO {
            return false;
        }
        let expected = leg_a.hypot(leg_b);
        if (hypotenuse - expected).abs() > expected * HYPOTENUSE_TOLERANCE {
            return false;
        }
        let module_size = (a.module_size + b.module_size + c.module_size) / 3.0;
        self.has_timing_pattern(corner, first, second, module_size)
            && self.has_timing_pattern(corner, second, first, module_size)
    }
}

pub(crate) fn has_qr_code(luma: &[u8], width: usize, height: usize) -> bool {
    if width < MIN_IMAGE_EDGE || height < MIN_IMAGE_EDGE || luma.len() < width * height {
        return false;
    }
    let image = Binarized::new(luma, width, height);
    let mut candidates: Vec<FinderCenter> = image
        .finder_centers()
        .into_iter()
        .filter(|center| center.count >= MIN_CENTER_HITS)
        .collect();
    candidates.sort_by_key(|center| std::cmp::Reverse(center.count));
    candidates.truncate(MAX_CANDIDATES);
    for (i, a) in candidates.iter().enumerate() {
        for (j, b) in candidates.iter().enumerate().skip(i + 1) {
            for c in candidates.iter().skip(j + 1) {
                if image.is_qr_triple(a, b, c) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE_QR: [&str; 33] = [
        "#######.#.####.#.......##.#######",
        "#.....#...##.##...##....#.#.....#",
        "#.###.#..#.#..#..##..#..#.#.###.#",
        "#.###.#.####...###.#.##...#.###.#",
        "#.###.#.#..#.#..#..#.##...#.###.#",
        "#.....#.#..###.#....#####.#.....#",
        "#######.#.#.#.#.#.#.#.#.#.#######",
        "........#.##..#..#.####.#........",
        "#...#.#######.####..##########..#",
        "##.....#.#.....#.##..#.#.#...##..",
        "#..##.####...####.#....###...#...",
        "#.#..#.###.#.#.##..##.#.###....##",
        "#.#####.#.##.#..#..#..########.##",
        "##.###........#...###...#.....#..",
        "..#..##.#.#..#.#.##.####.#####.#.",
        "...#....####.######..#..######...",
        "#...####.#..###.####.##.#.#.##.#.",
        ".##.#..#....#.##..#....#.#...##..",
        "....######.#.#.###...###...#.#...",
        "##.##...##....##.#####...#.#...#.",
        "#.#...#.##.##.....#.#..#.#####..#",
        "#.#......#......##.#.####.....##.",
        "..##..###..##...#.##.#######.###.",
        ".....#...###.....#####...#..##.##",
        "###..##..#####.####.##..######.#.",
        "........##.##..#.#...#.##...#.#..",
        "#######.###.##.##.#.#...#.#.##...",
        "#.....#.....#..##.....#.#...#..#.",
        "#.###.#.##..##.##.....#.######.##",
        "#.###.#..#..###...####.##.###.##.",
        "#.###.#........#.#..#.....###.#..",
        "#.....#..###.######..#..#.#..#...",
        "#######.##.#.#..#######.#.#..#..#",
    ];

    struct Gray {
        luma: Vec<u8>,
        width: usize,
        height: usize,
    }

    fn render(modules: &[String], module_size: usize, dark: u8, light: u8) -> Gray {
        let quiet_zone = 4;
        let width = (modules.len() + quiet_zone * 2) * module_size;
        let mut luma = vec![light; width * width];
        for (r, row) in modules.iter().enumerate() {
            for (c, cell) in row.chars().enumerate() {
                if cell != '#' {
                    continue;
                }
                for y in 0..module_size {
                    for x in 0..module_size {
                        luma[((r + quiet_zone) * module_size + y) * width
                            + (c + quiet_zone) * module_size
                            + x] = dark;
                    }
                }
            }
        }
        Gray {
            luma,
            width,
            height: width,
        }
    }

    fn invite_modules() -> Vec<String> {
        INVITE_QR.iter().map(|row| (*row).to_string()).collect()
    }

    fn place(image: &Gray, width: usize, height: usize, left: usize, top: usize) -> Gray {
        let mut luma = vec![235u8; width * height];
        for y in 0..image.height {
            for x in 0..image.width {
                luma[(top + y) * width + left + x] = image.luma[y * image.width + x];
            }
        }
        Gray {
            luma,
            width,
            height,
        }
    }

    fn rotate(image: &Gray, degrees: f64) -> Gray {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let size =
            (image.width as f64 * cos.abs() + image.height as f64 * sin.abs()).ceil() as usize;
        let mut luma = vec![255u8; size * size];
        let center = size as f64 / 2.0;
        for y in 0..size {
            for x in 0..size {
                let dx = x as f64 - center;
                let dy = y as f64 - center;
                let source_x = (dx * cos + dy * sin + image.width as f64 / 2.0).round();
                let source_y = (-dx * sin + dy * cos + image.height as f64 / 2.0).round();
                if (0.0..image.width as f64).contains(&source_x)
                    && (0.0..image.height as f64).contains(&source_y)
                {
                    luma[y * size + x] =
                        image.luma[source_y as usize * image.width + source_x as usize];
                }
            }
        }
        Gray {
            luma,
            width: size,
            height: size,
        }
    }

    fn detect(image: &Gray) -> bool {
        has_qr_code(&image.luma, image.width, image.height)
    }

    #[test]
    fn detects_qr_codes_at_several_module_sizes() {
        for module_size in [2, 3, 4, 8] {
            assert!(
                detect(&render(&invite_modules(), module_size, 0, 255)),
                "module size {module_size}"
            );
        }
    }

    #[test]
    fn detects_a_small_qr_code_inside_a_large_photo() {
        let qr = render(&invite_modules(), 3, 0, 255);
        assert!(detect(&place(&qr, 1200, 900, 700, 400)));
    }

    #[test]
    fn detects_a_low_contrast_qr_code() {
        assert!(detect(&render(&invite_modules(), 4, 90, 200)));
    }

    #[test]
    fn detects_rotated_qr_codes() {
        let qr = render(&invite_modules(), 6, 0, 255);
        for degrees in [90.0, 180.0, 30.0, 45.0] {
            assert!(detect(&rotate(&qr, degrees)), "rotation {degrees}");
        }
    }

    #[test]
    fn ignores_images_without_a_qr_code() {
        assert!(!has_qr_code(&vec![255u8; 400 * 300], 400, 300));
        let mut state = 7u32;
        let noise: Vec<u8> = (0..400 * 400)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        assert!(!has_qr_code(&noise, 400, 400));
        let checkerboard: Vec<u8> = (0..320 * 320)
            .map(|index| {
                let (x, y) = (index % 320, index / 320);
                if (x / 4 + y / 4) % 2 == 1 { 255 } else { 0 }
            })
            .collect();
        assert!(!has_qr_code(&checkerboard, 320, 320));
    }

    #[test]
    fn needs_the_timing_pattern_between_finder_patterns() {
        let count = INVITE_QR.len();
        let in_finder =
            |r: usize, c: usize| (r < 7 && (c < 7 || c >= count - 7)) || (r >= count - 7 && c < 7);
        let finders_only: Vec<String> = INVITE_QR
            .iter()
            .enumerate()
            .map(|(r, row)| {
                row.chars()
                    .enumerate()
                    .map(|(c, cell)| if in_finder(r, c) { cell } else { '.' })
                    .collect()
            })
            .collect();
        assert!(!detect(&render(&finders_only, 4, 0, 255)));
    }

    #[test]
    fn ignores_images_too_small_to_hold_a_qr_code() {
        assert!(!has_qr_code(&[0u8; 30 * 30], 30, 30));
    }
}
