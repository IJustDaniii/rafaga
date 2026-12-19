use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::time::Instant;

/// Límite de velocidad compartido por todas las conexiones de todas las descargas.
#[derive(Debug)]
pub struct RateLimiter {
    /// Bytes por segundo; 0 significa sin límite.
    rate: AtomicU64,
    next_slot: Mutex<Instant>,
}

impl RateLimiter {
    pub fn new(bytes_per_second: u64) -> Self {
        Self {
            rate: AtomicU64::new(bytes_per_second),
            next_slot: Mutex::new(Instant::now()),
        }
    }

    pub fn set_rate(&self, bytes_per_second: u64) {
        self.rate.store(bytes_per_second, Ordering::Relaxed);
        *self.next_slot.lock() = Instant::now();
    }

    pub fn is_active(&self) -> bool {
        self.rate.load(Ordering::Relaxed) > 0
    }

    pub async fn acquire(&self, bytes: u64) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let wait_until = {
            let mut next = self.next_slot.lock();
            let slot = (*next).max(Instant::now());
            *next = slot + Duration::from_secs_f64(bytes as f64 / rate as f64);
            slot
        };
        tokio::time::sleep_until(wait_until).await;
    }
}
