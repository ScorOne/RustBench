#[derive(Clone, Copy)]
pub struct Cache {
    pub bytes: usize,
    pub line: usize,
}

pub struct Hardware {
    pub model: String,
    pub features: Vec<&'static str>,
    pub caches: [Option<Cache>; 3],
    pub avx2: bool,
    pub avx512: bool,
}

impl Hardware {
    pub fn detect() -> Self {
        let mut info = Self {
            model: String::from("unknown"),
            features: Vec::new(),
            caches: [None; 3],
            avx2: false,
            avx512: false,
        };
        info.detect_arch();
        info
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn detect_arch(&mut self) {
        #[cfg(target_arch = "x86")]
        use std::arch::x86::{__cpuid, __cpuid_count};
        #[cfg(target_arch = "x86_64")]
        use std::arch::x86_64::{__cpuid, __cpuid_count};

        macro_rules! detect_features {
            ($($feature:tt),+ $(,)?) => {
                $(if std::arch::is_x86_feature_detected!($feature) {
                    self.features.push($feature);
                })+
            };
        }
        detect_features!(
            "sse",
            "sse2",
            "sse3",
            "ssse3",
            "sse4.1",
            "sse4.2",
            "popcnt",
            "aes",
            "pclmulqdq",
            "sha",
            "avx",
            "avx2",
            "fma",
            "bmi1",
            "bmi2",
            "avx512f",
            "avx512bw",
            "avx512dq",
            "avx512vl",
            "avx512vnni"
        );
        self.avx2 = self.features.contains(&"avx2");
        self.avx512 = self.features.contains(&"avx512f");

        let max_basic = __cpuid(0).eax;
        let max_extended = __cpuid(0x8000_0000).eax;
        if max_extended >= 0x8000_0004 {
            let mut brand = Vec::with_capacity(48);
            for leaf in 0x8000_0002..=0x8000_0004 {
                let result = __cpuid(leaf);
                for word in [result.eax, result.ebx, result.ecx, result.edx] {
                    brand.extend(word.to_le_bytes());
                }
            }
            let brand = String::from_utf8_lossy(&brand);
            self.model = brand
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .into();
        }

        for leaf in [
            (max_extended >= 0x8000_001d).then_some(0x8000_001d),
            (max_basic >= 4).then_some(4),
        ]
        .into_iter()
        .flatten()
        {
            for subleaf in 0..32 {
                let cache = __cpuid_count(leaf, subleaf);
                let kind = cache.eax & 31;
                let level = ((cache.eax >> 5) & 7) as usize;
                if kind == 0 {
                    break;
                }
                if !matches!(kind, 1 | 3) || !(1..=3).contains(&level) {
                    continue;
                }
                let line = (cache.ebx & 0xfff) + 1;
                let partitions = ((cache.ebx >> 12) & 0x3ff) + 1;
                let ways = (cache.ebx >> 22) + 1;
                let sets = u64::from(cache.ecx) + 1;
                let bytes_per_set = u64::from(line) * u64::from(partitions) * u64::from(ways);
                if let Some(bytes) = bytes_per_set
                    .checked_mul(sets)
                    .and_then(|size| usize::try_from(size).ok())
                {
                    self.caches[level - 1].get_or_insert(Cache {
                        bytes,
                        line: line as usize,
                    });
                }
            }
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    fn detect_arch(&mut self) {
        self.model = std::env::consts::ARCH.into();
    }
}
