use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use key_pictures::{KeyPictures, Problem, Ranges};

const SAMPLES: &[&str] = &[
    "h264.mkv",
    "h264-faststart.mp4",
    "h264-tailmoov.mp4",
    "hevc10.mkv",
    "hevc10.mp4",
    "av1.mkv",
    "av1.mp4",
    "vp9.webm",
    "vp9.mp4",
];

struct LimitedRanges<'src> {
    data: &'src [u8],
    max_requests: usize,
    max_bytes: u64,
    requests: AtomicUsize,
    bytes: AtomicU64,
}

impl<'src> LimitedRanges<'src> {
    fn new(data: &'src [u8], max_requests: usize, max_bytes: u64) -> Self {
        Self {
            data,
            max_requests,
            max_bytes,
            requests: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
        }
    }
}

impl Ranges for LimitedRanges<'_> {
    fn read(&self, from: u64, len: u64) -> Result<Vec<u8>, Problem> {
        assert!(from.checked_add(len).is_some(), "range overflow");
        assert!(
            len <= 64 * 1024 * 1024,
            "single range request too large: {len}"
        );
        let reqs = self.requests.fetch_add(1, Ordering::Relaxed) + 1;
        assert!(
            reqs <= self.max_requests,
            "exceeded max requests ({reqs} > {})",
            self.max_requests
        );
        let start = usize::try_from(from).unwrap_or(usize::MAX);
        if start >= self.data.len() {
            return Ok(Vec::new());
        }
        let take = usize::try_from(len)
            .unwrap_or(usize::MAX)
            .min(self.data.len() - start);
        let total = self.bytes.fetch_add(take as u64, Ordering::Relaxed) + take as u64;
        assert!(
            total <= self.max_bytes,
            "exceeded max bytes ({total} > {})",
            self.max_bytes
        );
        Ok(self.data.get(start..start + take).unwrap_or(&[]).to_vec())
    }
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        self.0 = state;
        state
    }

    fn gen_range(&mut self, bound: usize) -> usize {
        let bound_u64 = u64::try_from(bound).unwrap_or(1);
        usize::try_from(self.next_u64() % bound_u64).unwrap_or(0)
    }

    fn next_byte(&mut self) -> u8 {
        u8::try_from(self.next_u64() & 0xFF).unwrap_or(0)
    }
}

fn load_samples() -> Vec<Vec<u8>> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("films");
    SAMPLES
        .iter()
        .map(|&name| {
            let Ok(bytes) = std::fs::read(dir.join(name)) else {
                assert!(dir.join(name).exists(), "missing sample {name}");
                return Vec::new();
            };
            bytes
        })
        .collect()
}

fn exercise_variant(bytes: &[u8]) {
    let idx_ranges = LimitedRanges::new(bytes, 200, 64 * 1024 * 1024);
    let Ok(index) = KeyPictures::read(&idx_ranges) else {
        return;
    };
    assert!(!index.is_empty());
    assert!(index.len() <= 200_000);

    let mut prev: Option<u64> = None;
    for pos in 0..index.len() {
        let Some(time) = index.at_ms(pos) else {
            assert!(pos < index.len(), "missing at_ms at {pos}");
            return;
        };
        if let Some(earlier) = prev {
            assert!(time > earlier, "timestamps must be strictly increasing");
        }
        prev = Some(time);
    }

    let _ = index.nearest(0);
    let _ = index.nearest(1000);
    let _ = index.nearest(u64::MAX);

    let last = index.len() - 1;
    for idx in [0, index.len() / 2, last] {
        let pic_ranges = LimitedRanges::new(bytes, 64, 16 * 1024 * 1024);
        if let Ok(pic) = index.one(&pic_ranges, idx) {
            assert!(pic.picture_bytes > 0 && pic.picture_bytes <= 8 * 1024 * 1024);
            assert!(!pic.file.is_empty());
        }
    }
}

#[test]
fn hostile_truncations_across_all_samples() {
    let samples = load_samples();
    let mut total_variants = 0_usize;

    for data in &samples {
        for cut in 0..64.min(data.len()) {
            exercise_variant(&data[..cut]);
            total_variants += 1;
        }
        let step = (data.len() / 220).max(1);
        let mut cut = 64;
        while cut < data.len() {
            exercise_variant(&data[..cut]);
            total_variants += 1;
            cut += step;
        }
        for back in 1..=32.min(data.len()) {
            exercise_variant(&data[..data.len() - back]);
            total_variants += 1;
        }
    }
    assert!(total_variants >= 2000);
    println!("hostile truncations checked: {total_variants}");
}

#[test]
fn hostile_byte_flips_fixed_seed() {
    const HOSTILE_WORDS: &[[u8; 4]] = &[
        [0x00, 0x00, 0x00, 0x00],
        [0x00, 0x00, 0x00, 0x01],
        [0x7F, 0xFF, 0xFF, 0xFF],
        [0x80, 0x00, 0x00, 0x00],
        [0xFF, 0xFF, 0xFF, 0xFF],
    ];
    const HOT_TAGS: &[&[u8]] = &[
        b"moov",
        b"stsd",
        b"stts",
        b"stss",
        b"stsc",
        b"stsz",
        b"stco",
        &[0x16, 0x54, 0xAE, 0x6B], // Tracks
        &[0x1C, 0x53, 0xBB, 0x6B], // Cues
        &[0x11, 0x4D, 0x9B, 0x74], // SeekHead
        &[0x1F, 0x43, 0xB6, 0x75], // Cluster
    ];

    let samples = load_samples();
    let mut rng = Rng(0xC00C_4E5C_E4E5_2026);
    let mut total_variants = 0_usize;

    for data in &samples {
        let mut buf = data.clone();

        // Targeted mutations right inside container headers, sample tables, Tracks, Cues and Clusters.
        for &tag in HOT_TAGS {
            if let Some(base) = data.windows(tag.len()).position(|win| win == tag) {
                for delta in 0..48_usize {
                    let pos = base + delta;
                    if pos >= buf.len() {
                        break;
                    }
                    for byte_val in [0x00_u8, 0xFF_u8] {
                        buf.copy_from_slice(data);
                        buf[pos] = byte_val;
                        exercise_variant(&buf);
                        total_variants += 1;
                    }
                }
                if base + 20 <= buf.len() {
                    for word in HOSTILE_WORDS {
                        for off in [0_usize, 4, 8, 12, 16] {
                            buf.copy_from_slice(data);
                            buf[base + off..base + off + 4].copy_from_slice(word);
                            exercise_variant(&buf);
                            total_variants += 1;
                        }
                    }
                }
            }
        }

        // 500 random variants per sample across headers, tails, and full file.
        for round in 0..500_usize {
            buf.copy_from_slice(data);
            let mode = round % 5;
            match mode {
                0 | 1 => {
                    let pos = if mode == 0 {
                        rng.gen_range(buf.len().min(8192))
                    } else {
                        let tail = buf.len().min(4096);
                        buf.len() - tail + rng.gen_range(tail)
                    };
                    let bit = 1_u8 << rng.gen_range(8);
                    buf[pos] ^= bit;
                }
                2 => {
                    let flips = 2 + rng.gen_range(5);
                    for _ in 0..flips {
                        let pos = rng.gen_range(buf.len());
                        buf[pos] = rng.next_byte();
                    }
                }
                3 => {
                    if buf.len() >= 4 {
                        let pos = rng.gen_range(buf.len() - 3);
                        let word = HOSTILE_WORDS[rng.gen_range(HOSTILE_WORDS.len())];
                        buf[pos..pos + 4].copy_from_slice(&word);
                    }
                }
                _ => {
                    let pos = rng.gen_range(buf.len().min(16384));
                    buf[pos] = if round.is_multiple_of(2) { 0xFF } else { 0x00 };
                }
            }
            exercise_variant(&buf);
            total_variants += 1;
        }
    }
    assert!(total_variants >= 8000);
    println!("hostile byte-flip variants checked: {total_variants}");
}
