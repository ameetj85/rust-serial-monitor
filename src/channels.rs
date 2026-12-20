//! In-memory history for the chart. The database keeps everything; this is bounded.

use std::collections::VecDeque;

/// Points kept per channel for plotting.
const MAX_POINTS: usize = 200_000;
/// Garbled input (wrong baud rate) can invent names, so cap how many are tracked.
const MAX_CHANNELS: usize = 32;

pub struct Channel {
    pub name: String,
    pub visible: bool,
    points: VecDeque<[f64; 2]>,
}

impl Channel {
    pub fn latest(&self) -> Option<f64> {
        self.points.back().map(|p| p[1])
    }

    pub fn first_x(&self) -> Option<f64> {
        self.points.front().map(|p| p[0])
    }

    /// The points between `from` and `to`, plus one neighbour on each side so lines
    /// reach the plot's edges. Thinned to about `2 * buckets` points, keeping each
    /// bucket's minimum and maximum so spikes stay visible.
    pub fn view(&self, from: f64, to: f64, buckets: usize) -> Vec<[f64; 2]> {
        let start = self
            .points
            .partition_point(|p| p[0] < from)
            .saturating_sub(1);
        let end = (self.points.partition_point(|p| p[0] <= to) + 1).min(self.points.len());
        let points = self.points.range(start..end.max(start));
        if points.len() <= buckets * 2 {
            return points.copied().collect();
        }

        // Buckets sit at fixed multiples of their width, so the line doesn't shimmer
        // while the view scrolls.
        let width = (to - from) / buckets as f64;
        let mut thinned = Vec::with_capacity(buckets * 2 + 8);
        let mut flush = |low: [f64; 2], high: [f64; 2]| {
            let (a, b) = if low[0] <= high[0] {
                (low, high)
            } else {
                (high, low)
            };
            thinned.push(a);
            if a != b {
                thinned.push(b);
            }
        };
        let mut current: Option<(f64, [f64; 2], [f64; 2])> = None;
        for &point in points {
            let bucket = (point[0] / width).floor();
            match &mut current {
                Some((b, low, high)) if *b == bucket => {
                    if point[1] < low[1] {
                        *low = point;
                    }
                    if point[1] > high[1] {
                        *high = point;
                    }
                }
                _ => {
                    if let Some((_, low, high)) = current {
                        flush(low, high);
                    }
                    current = Some((bucket, point, point));
                }
            }
        }
        if let Some((_, low, high)) = current {
            flush(low, high);
        }
        thinned
    }
}

#[derive(Default)]
pub struct Channels(pub Vec<Channel>);

impl Channels {
    pub fn add(&mut self, seconds: f64, readings: Vec<(String, f64)>, max_visible: usize) {
        for (name, value) in readings {
            let index = match self.0.iter().position(|c| c.name == name) {
                Some(index) => index,
                None if self.0.len() < MAX_CHANNELS => {
                    self.0.push(Channel {
                        name,
                        visible: self.0.len() < max_visible,
                        points: VecDeque::new(),
                    });
                    self.0.len() - 1
                }
                None => continue,
            };
            let points = &mut self.0[index].points;
            if points.len() == MAX_POINTS {
                points.pop_front();
            }
            points.push_back([seconds, value]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinning_keeps_spikes_and_order() {
        let mut channels = Channels::default();
        for i in 0..100_000 {
            let value = if i == 54_321 { 99.0 } else { 0.0 };
            channels.add(f64::from(i) * 0.001, vec![("a".into(), value)], 8);
        }
        let view = channels.0[0].view(0.0, 100.0, 500);
        assert!(view.len() <= 1010, "{}", view.len());
        assert!(view.iter().any(|p| p[1] == 99.0));
        assert!(view.is_sorted_by(|a, b| a[0] <= b[0]));
    }

    #[test]
    fn view_includes_neighbours() {
        let mut channels = Channels::default();
        for i in 0..10 {
            channels.add(f64::from(i), vec![("a".into(), 0.0)], 8);
        }
        let view = channels.0[0].view(2.5, 4.5, 100);
        let xs: Vec<f64> = view.iter().map(|p| p[0]).collect();
        assert_eq!(xs, [2.0, 3.0, 4.0, 5.0]);
        assert_eq!(channels.0[0].view(50.0, 60.0, 100).len(), 1);
    }
}
