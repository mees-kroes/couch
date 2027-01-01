use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::types::{AlignConfig, AlignError, Bytes, Part, ReadError, ReadStats};

/// Maximum size of any single byte-range request (16 MiB).
pub(crate) const MAX_SINGLE_RANGE: u64 = 16 * 1024 * 1024;

/// Blocking range-read wrapper enforcing a single hard deadline, byte budget,
/// concurrency cap (`1` or `2` threads via `std::thread::scope`), and live throughput measurement.
pub(crate) struct BudgetReader<'src, Source: Bytes + ?Sized> {
    source: &'src Source,
    max_bytes: u64,
    max_concurrency: usize,
    bytes_read: AtomicU64,
    requests: AtomicUsize,
    total_size: AtomicU64,
    /// Cumulative wall-clock milliseconds spent transferring windows.
    transfer_bytes: AtomicU64,
    transfer_ms: AtomicU64,
    started: Instant,
    deadline: Instant,
}

impl<'src, Source: Bytes + ?Sized> BudgetReader<'src, Source> {
    pub(crate) fn new(source: &'src Source, config: &AlignConfig) -> Self {
        let now = Instant::now();
        Self {
            source,
            max_bytes: config.max_bytes,
            max_concurrency: config.max_concurrency.clamp(1, 2),
            bytes_read: AtomicU64::new(0),
            requests: AtomicUsize::new(0),
            total_size: AtomicU64::new(0),
            transfer_bytes: AtomicU64::new(0),
            transfer_ms: AtomicU64::new(0),
            started: now,
            deadline: now + config.timeout,
        }
    }

    pub(crate) fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }

    pub(crate) fn requests(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }

    pub(crate) fn remaining_bytes(&self) -> u64 {
        self.max_bytes.saturating_sub(self.bytes_read())
    }

    pub(crate) fn total_size(&self) -> Option<u64> {
        let size = self.total_size.load(Ordering::Relaxed);
        (size > 0).then_some(size)
    }

    pub(crate) fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn remaining_time(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub(crate) fn is_expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Measured aggregate throughput in bytes/sec (conservative 5 MB/s default before enough I/O).
    pub(crate) fn measured_bytes_per_sec(&self) -> f64 {
        let transferred = self.transfer_bytes.load(Ordering::Relaxed);
        let ms = self.transfer_ms.load(Ordering::Relaxed);
        if transferred < 512 * 1024 || ms < 25 {
            // Default assumption matching a ~5 MB/s family relay until real windows are measured.
            5.0 * 1024.0 * 1024.0
        } else {
            let bps = (transferred as f64) / ((ms as f64) / 1000.0);
            bps.clamp(256.0 * 1024.0, 200.0 * 1024.0 * 1024.0)
        }
    }

    /// Estimate how many bytes can safely be fetched before `deadline`, reserving `cpu_reserve`
    /// for parsing and alignment math so we stay strictly inside the hard deadline.
    pub(crate) fn time_budget_bytes(&self, cpu_reserve: Duration) -> u64 {
        let Some(io_rem) = self.remaining_time().checked_sub(cpu_reserve) else {
            return 0;
        };
        let io_secs = io_rem.as_secs_f64();
        let est_f64 = (io_secs * self.measured_bytes_per_sec() * 0.85).max(0.0);
        let remaining = self.remaining_bytes();
        if est_f64 >= remaining as f64 {
            remaining
        } else {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "bounded to [0, remaining]"
            )]
            let est = est_f64 as u64;
            est
        }
    }

    pub(crate) fn stats(&self, windows_read: usize) -> ReadStats {
        ReadStats {
            bytes_read: self.bytes_read(),
            requests: self.requests(),
            windows_read,
            elapsed_ms: self.elapsed_ms(),
        }
    }

    /// Read half-open byte range `[start, start + len)`, enforcing the hard deadline and byte cap.
    pub(crate) fn read_range(&self, start: u64, len: u64) -> Result<Part, AlignError> {
        if len == 0 {
            return Ok(Part {
                bytes: Vec::new(),
                total_size: self.total_size(),
            });
        }
        if self.is_expired() {
            return Err(AlignError::Timeout);
        }

        let mut capped_len = len.min(MAX_SINGLE_RANGE);
        if let Some(total) = self.total_size() {
            if start >= total {
                return Err(AlignError::TruncatedFile(format!(
                    "requested offset {start} at or past file size {total}"
                )));
            }
            capped_len = capped_len.min(total - start);
        }

        let already = self.bytes_read.load(Ordering::Relaxed);
        if already >= self.max_bytes {
            return Err(AlignError::BudgetExceeded {
                max_bytes: self.max_bytes,
            });
        }
        let remaining = self.max_bytes - already;
        if capped_len > remaining {
            return Err(AlignError::BudgetExceeded {
                max_bytes: self.max_bytes,
            });
        }

        let to = start
            .checked_add(capped_len)
            .ok_or_else(|| AlignError::CorruptContainer("byte range overflow".into()))?;

        self.requests.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let part = self.source.read(start, to, self.deadline).map_err(|err| {
            if self.is_expired() && matches!(err, ReadError::Timeout | ReadError::Other(_)) {
                AlignError::Timeout
            } else {
                AlignError::from(err)
            }
        })?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis().max(1)).unwrap_or(u64::MAX);

        let got = part.bytes.len() as u64;
        if got > capped_len {
            return Err(AlignError::RangeUnsupported(format!(
                "source returned {got} bytes, more than requested {capped_len}"
            )));
        }

        let new_total = self
            .bytes_read
            .fetch_add(got, Ordering::Relaxed)
            .saturating_add(got);
        if new_total > self.max_bytes {
            return Err(AlignError::BudgetExceeded {
                max_bytes: self.max_bytes,
            });
        }

        if let Some(total) = part.total_size
            && total > 0
        {
            let _ignored =
                self.total_size
                    .compare_exchange(0, total, Ordering::Relaxed, Ordering::Relaxed);
        }

        // Only update throughput from substantial reads (ignores tiny tail probes).
        if got >= 64 * 1024 {
            self.transfer_bytes.fetch_add(got, Ordering::Relaxed);
            self.transfer_ms.fetch_add(elapsed_ms, Ordering::Relaxed);
        }

        Ok(part)
    }

    /// Fetch multiple `(start, len)` ranges with at most `max_concurrency` (`1` or `2`) threads.
    /// Measures wall-clock batch throughput and stops immediately on fatal errors or deadline expiry.
    pub(crate) fn read_ranges_batched(
        &self,
        ranges: &[(u64, u64)],
    ) -> Vec<Result<Part, AlignError>> {
        let mut results = Vec::with_capacity(ranges.len());
        let mut idx = 0_usize;

        while let Some(&(start_one, len_one)) = ranges.get(idx) {
            if self.is_expired() {
                results.push(Err(AlignError::Timeout));
                break;
            }

            if self.max_concurrency >= 2
                && let Some(&(start_two, len_two)) = ranges.get(idx + 1)
            {
                let batch_started = Instant::now();
                let (res_one, res_two) = std::thread::scope(|scope| {
                    let worker = scope.spawn(|| self.read_range(start_two, len_two));
                    let first = self.read_range(start_one, len_one);
                    let second = match worker.join() {
                        Ok(res) => res,
                        Err(_) => Err(AlignError::ReadFailed(
                            "reader worker thread panicked".into(),
                        )),
                    };
                    (first, second)
                });
                let batch_ms =
                    u64::try_from(batch_started.elapsed().as_millis().max(1)).unwrap_or(u64::MAX);
                let batch_bytes = res_one
                    .as_ref()
                    .map_or(0, |part| part.bytes.len() as u64)
                    .saturating_add(res_two.as_ref().map_or(0, |part| part.bytes.len() as u64));
                // Record aggregate 2-connection wall-clock throughput.
                if batch_bytes >= 128 * 1024 {
                    self.transfer_bytes.store(
                        (self.transfer_bytes.load(Ordering::Relaxed) / 2)
                            .saturating_add(batch_bytes),
                        Ordering::Relaxed,
                    );
                    self.transfer_ms.store(
                        (self.transfer_ms.load(Ordering::Relaxed) / 2).saturating_add(batch_ms),
                        Ordering::Relaxed,
                    );
                }

                let fatal = is_fatal_err(&res_one) || is_fatal_err(&res_two);
                results.push(res_one);
                results.push(res_two);
                idx += 2;
                if fatal {
                    break;
                }
            } else {
                let res_one = self.read_range(start_one, len_one);
                let fatal = is_fatal_err(&res_one);
                results.push(res_one);
                idx += 1;
                if fatal {
                    break;
                }
            }
        }

        results
    }
}

fn is_fatal_err(res: &Result<Part, AlignError>) -> bool {
    matches!(
        res,
        Err(AlignError::Timeout
            | AlignError::BudgetExceeded { .. }
            | AlignError::RangeUnsupported(_))
    )
}
