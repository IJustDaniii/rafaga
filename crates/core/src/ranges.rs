use std::collections::BTreeMap;

/// Conjunto de intervalos `[inicio, fin)` ya escritos en disco, siempre fusionados.
#[derive(Debug, Default, Clone)]
pub struct RangeSet {
    map: BTreeMap<u64, u64>,
    covered: u64,
}

impl RangeSet {
    pub fn from_pairs(pairs: &[(u64, u64)]) -> Self {
        let mut set = Self::default();
        for &(start, end) in pairs {
            set.insert(start, end);
        }
        set
    }

    pub fn insert(&mut self, mut start: u64, mut end: u64) {
        if start >= end {
            return;
        }
        if let Some((&s, &e)) = self.map.range(..=start).next_back() {
            if e >= start {
                start = s;
                end = end.max(e);
            }
        }
        while let Some((&s, &e)) = self.map.range(start..=end).next() {
            end = end.max(e);
            self.map.remove(&s);
            self.covered -= e - s;
        }
        self.covered += end - start;
        self.map.insert(start, end);
    }

    pub fn covered(&self) -> u64 {
        self.covered
    }

    pub fn pairs(&self) -> Vec<(u64, u64)> {
        self.map.iter().map(|(&s, &e)| (s, e)).collect()
    }

    /// Huecos que faltan hasta `total`.
    pub fn missing(&self, total: u64) -> Vec<(u64, u64)> {
        let mut gaps = Vec::new();
        let mut cursor = 0;
        for (&s, &e) in &self.map {
            if s > cursor {
                gaps.push((cursor, s.min(total)));
            }
            cursor = cursor.max(e);
        }
        if cursor < total {
            gaps.push((cursor, total));
        }
        gaps
    }

    /// Porcentaje cubierto en cada una de las `buckets` partes iguales del archivo.
    pub fn histogram(&self, total: u64, buckets: usize) -> Vec<u8> {
        if total == 0 || buckets == 0 {
            return Vec::new();
        }
        let width = total as f64 / buckets as f64;
        let mut filled = vec![0f64; buckets];
        for (&s, &e) in &self.map {
            let first = ((s as f64 / width) as usize).min(buckets - 1);
            let last = ((e as f64 / width) as usize).min(buckets - 1);
            for (i, slot) in filled.iter_mut().enumerate().take(last + 1).skip(first) {
                let from = (s as f64).max(i as f64 * width);
                let to = (e as f64).min((i + 1) as f64 * width);
                *slot += (to - from).max(0.0);
            }
        }
        filled
            .into_iter()
            .map(|f| (f / width * 100.0).round().min(100.0) as u8)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_reports_gaps() {
        let mut set = RangeSet::default();
        set.insert(10, 20);
        set.insert(30, 40);
        assert_eq!(set.missing(50), vec![(0, 10), (20, 30), (40, 50)]);
        set.insert(20, 30);
        assert_eq!(set.pairs(), vec![(10, 40)]);
        set.insert(0, 50);
        assert_eq!(set.covered(), 50);
        assert!(set.missing(50).is_empty());
    }

    #[test]
    fn histogram_covers_partial_buckets() {
        let set = RangeSet::from_pairs(&[(0, 25), (50, 75)]);
        assert_eq!(set.histogram(100, 4), vec![100, 0, 100, 0]);
        assert_eq!(set.histogram(100, 2), vec![50, 50]);
    }
}
