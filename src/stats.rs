pub struct Summary {
    pub mean: f64,
    pub min: f64,
    pub median: f64,
    pub max: f64,
    pub std_dev: f64,
    pub p10: Option<f64>,
    pub p90: Option<f64>,
    pub outliers: Option<usize>,
}

impl Summary {
    pub fn from_samples(samples: &mut [f64]) -> Option<Self> {
        if samples.iter().any(|value| !value.is_finite()) {
            return None;
        }
        samples.sort_unstable_by(f64::total_cmp);
        let middle = samples.len() / 2;
        let upper = *samples.get(middle)?;
        let median = if samples.len().is_multiple_of(2) {
            samples[middle - 1] / 2.0 + upper / 2.0
        } else {
            upper
        };
        let min = samples[0];
        let max = *samples.last()?;
        // Normalize before accumulation so large finite inputs cannot overflow
        // the sum or the squared differences.
        let scale = min.abs().max(max.abs());
        let (mean, std_dev) = if scale == 0.0 {
            (0.0, 0.0)
        } else {
            let count = samples.len() as f64;
            let mean = samples.iter().map(|value| value / scale).sum::<f64>() / count;
            let errors = samples.iter().map(|value| (value / scale - mean).powi(2));
            let deviation = (errors.sum::<f64>() / (count - 1.0).max(1.0)).sqrt();
            (mean.clamp(-1.0, 1.0) * scale, deviation * scale)
        };
        let percentile = |fraction: f64| {
            let position = (samples.len() - 1) as f64 * fraction;
            let lower = position.floor() as usize;
            let weight = position.fract();
            samples[lower] * (1.0 - weight) + samples[position.ceil() as usize] * weight
        };
        let outliers = (samples.len() >= 8).then(|| {
            let low = percentile(0.25);
            let high = percentile(0.75);
            let fence = 1.5 * (high - low);
            samples
                .iter()
                .filter(|&&value| value < low - fence || value > high + fence)
                .count()
        });
        Some(Self {
            mean,
            min,
            median,
            max,
            std_dev,
            p10: (samples.len() >= 10).then(|| percentile(0.10)),
            p90: (samples.len() >= 10).then(|| percentile(0.90)),
            outliers,
        })
    }

    pub fn coefficient_of_variation(&self) -> Option<f64> {
        (self.mean > 0.0).then(|| self.std_dev / self.mean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_unsorted_samples() {
        let summary = Summary::from_samples(&mut [8.0, 3.0, 6.0, 1.0]).unwrap();
        assert_eq!((summary.min, summary.median, summary.max), (1.0, 4.5, 8.0));
        assert!((summary.std_dev - (29.0_f64 / 3.0).sqrt()).abs() < 1e-12);
        assert_eq!(
            Summary::from_samples(&mut [7.0, 2.0, 3.0]).unwrap().median,
            3.0
        );
        assert!(Summary::from_samples(&mut []).is_none());
    }

    #[test]
    fn large_measurements_do_not_overflow_intermediate_totals() {
        let stats = Summary::from_samples(&mut [8e307, 9e307, 1e308]).unwrap();
        assert!((stats.mean / 9e307 - 1.0).abs() < 1e-14);
        assert!((stats.std_dev / 1e307 - 1.0).abs() < 1e-14);
        assert!(Summary::from_samples(&mut [1.0, f64::INFINITY]).is_none());
    }

    #[test]
    fn percentiles_and_outliers_keep_all_samples() {
        let stats = Summary::from_samples(&mut [10.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(stats.p10, Some(1.0));
        assert!((stats.p90.unwrap() - 1.9).abs() < 1e-12);
        assert_eq!(stats.outliers, Some(1));
        assert!((stats.mean - 1.9).abs() < 1e-12);
        assert!(Summary::from_samples(&mut [1.0, 2.0])
            .unwrap()
            .p90
            .is_none());
    }
}
