// Frames are kept in decode order. PTS may be non-monotonic for AVC B pictures.
pub(crate) struct Frame<T> {
    pub pts: f64,
    pub dts: f64,
    pub end: f64,
    pub key: bool,
    pub bytes: usize,
    pub data: T,
}

pub(crate) struct Timeline<T>(pub Vec<Frame<T>>);

impl<T> Timeline<T> {
    pub fn remove(&mut self, start: f64, end: f64) {
        let until = self
            .0
            .iter()
            .filter(|s| s.key && s.pts >= end)
            .map(|s| s.pts)
            .fold(f64::INFINITY, f64::min);
        let mut dependent = false;
        self.0.retain(|s| {
            if s.key {
                dependent = false;
            }
            if s.pts >= start && s.pts < until {
                dependent = true;
            }
            !dependent
        });
    }

    pub fn extend(&mut self, frames: Vec<Frame<T>>) {
        if frames.is_empty() {
            return;
        }
        let first = frames.iter().map(|f| f.pts).fold(f64::INFINITY, f64::min);
        let last = frames.iter().map(|f| f.end).fold(0., f64::max);
        if self
            .0
            .iter()
            .any(|f| f.pts >= first && f.pts + 0.002 < last)
        {
            self.remove(first, last - 0.002);
        }
        self.0.extend(frames);
        self.0.sort_by(|a, b| a.dts.total_cmp(&b.dts));
    }

    pub fn ranges(&self) -> Vec<(f64, f64)> {
        let mut times: Vec<_> = self.0.iter().map(|s| (s.pts, s.end)).collect();
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut ranges: Vec<(f64, f64)> = Vec::new();
        for (start, end) in times {
            if let Some(r) = ranges.last_mut()
                && start <= r.1 + 0.002
            {
                r.1 = r.1.max(end);
            } else {
                ranges.push((start, end));
            }
        }
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(n: u32) -> Frame<u32> {
        Frame {
            pts: n as f64,
            dts: n as f64,
            end: n as f64 + 1.,
            key: n % 3 == 0,
            bytes: 1,
            data: n,
        }
    }
    #[test]
    fn remove_discards_dependent_frames() {
        let mut t = Timeline((0..9).map(frame).collect());
        t.remove(1., 2.);
        assert_eq!(t.ranges(), vec![(0., 1.), (3., 9.)]);
        assert_eq!(t.0.iter().map(|s| s.bytes).sum::<usize>(), 7);
        t.remove(3., f64::INFINITY);
        assert_eq!(t.ranges(), vec![(0., 1.)]);
    }
    #[test]
    fn replacements_preserve_decode_order() {
        let mut t = Timeline((3..6).map(frame).collect());
        t.extend((0..3).map(frame).collect());
        t.extend((3..6).map(frame).collect());
        assert_eq!(t.ranges(), vec![(0., 6.)]);
        assert_eq!(
            t.0.iter().map(|s| s.data).collect::<Vec<_>>(),
            (0..6).collect::<Vec<_>>()
        );
    }
}
