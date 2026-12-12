//! Squarified treemap layout (Bruls, Huizing and van Wijk, 2000).
//!
//! A plain slice-and-dice layout turns small files into slivers too thin to see or click;
//! squarifying keeps rectangles close to square for the cost of one extra loop.

use egui::{Rect, pos2};

/// Rectangles with areas proportional to `weights` that tile `area`, in the same order.
/// Squarest when the weights are sorted largest first. Weights must be positive.
pub fn squarify(weights: &[f32], area: Rect) -> Vec<Rect> {
    let total: f32 = weights.iter().sum();
    if weights.is_empty() || total <= 0.0 || area.area() <= 0.0 {
        return vec![Rect::from_min_size(area.min, egui::Vec2::ZERO); weights.len()];
    }
    let scale = area.area() / total;
    let mut out = Vec::with_capacity(weights.len());
    let mut free = area;
    let mut start = 0;
    while start < weights.len() {
        let side = free.width().min(free.height());
        let mut end = start + 1;
        while end < weights.len() && worst(&weights[start..=end], side, scale) <= worst(&weights[start..end], side, scale) {
            end += 1;
        }
        free = place_row(&weights[start..end], scale, free, &mut out);
        start = end;
    }
    out
}

/// The worst aspect ratio in a row laid along a side of length `side`.
fn worst(row: &[f32], side: f32, scale: f32) -> f32 {
    let sum = row.iter().sum::<f32>() * scale;
    let side2 = side * side;
    row.iter()
        .map(|w| {
            let a = w * scale;
            (side2 * a / (sum * sum)).max(sum * sum / (side2 * a))
        })
        .fold(0.0, f32::max)
}

/// Place a row along the shorter side of `free`; returns what is left.
fn place_row(row: &[f32], scale: f32, free: Rect, out: &mut Vec<Rect>) -> Rect {
    let sum = row.iter().sum::<f32>() * scale;
    let mut rest = free;
    if free.width() >= free.height() {
        // A column on the left, cells stacked top to bottom.
        let width = sum / free.height();
        let mut y = free.min.y;
        for w in row {
            let h = w * scale / width;
            out.push(Rect::from_min_max(pos2(free.min.x, y), pos2(free.min.x + width, y + h)));
            y += h;
        }
        rest.min.x += width;
    } else {
        // A row along the top, cells left to right.
        let height = sum / free.width();
        let mut x = free.min.x;
        for w in row {
            let cell = w * scale / height;
            out.push(Rect::from_min_max(pos2(x, free.min.y), pos2(x + cell, free.min.y + height)));
            x += cell;
        }
        rest.min.y += height;
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(600.0, 400.0))
    }

    #[test]
    fn areas_are_proportional_and_inside() {
        let weights = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
        let rects = squarify(&weights, area());
        assert_eq!(rects.len(), weights.len());
        let total: f32 = weights.iter().sum();
        for (r, w) in rects.iter().zip(weights) {
            let expected = area().area() * w / total;
            assert!((r.area() - expected).abs() < 1.0, "{r:?} should have area {expected}");
            assert!(area().expand(0.01).contains_rect(*r), "{r:?} is outside");
        }
    }

    #[test]
    fn single_weight_fills_the_area() {
        assert_eq!(squarify(&[5.0], area()), vec![area()]);
    }

    #[test]
    fn empty_input_gives_no_rects() {
        assert!(squarify(&[], area()).is_empty());
    }
}
