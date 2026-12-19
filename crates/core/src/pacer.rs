//! Decide cuántas conexiones usar: sube mientras acelere y se queda ahí.

use std::time::{Duration, Instant};

pub const MAX_CONNECTIONS: usize = 32;
/// Tiempo para que arranquen las conexiones nuevas antes de medir.
const SETTLE: Duration = Duration::from_millis(300);
const MEASURE: Duration = Duration::from_millis(500);
/// Cada cuánto se vuelve a probar, por si la red o el servidor cambiaron.
const RETRY: Duration = Duration::from_secs(20);
/// Parte de la mejora ideal que justifica conservar las conexiones nuevas.
const WORTH: f64 = 0.2;

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Keep,
    /// Abrir conexiones hasta llegar a este número.
    Grow(usize),
    /// Las últimas no aceleraron: volver a este número.
    Shrink(usize),
}

/// Todo el tiempo entra por parámetro para poder probarlo sin esperas.
pub struct Pacer {
    level: usize,
    /// Nivel y velocidad anteriores al último aumento.
    before: Option<(usize, f64)>,
    changed: Instant,
    mark: Option<(Instant, u64)>,
    resting: bool,
    rest: Duration,
}

impl Pacer {
    pub fn new(level: usize, now: Instant) -> Self {
        Self {
            level,
            before: None,
            changed: now,
            mark: None,
            resting: false,
            rest: RETRY,
        }
    }

    /// Usa todas las conexiones permitidas y todas aportan.
    pub fn at_limit(&self) -> bool {
        self.level >= MAX_CONNECTIONS && self.before.is_none()
    }

    /// `received`: bytes de esta sesión. `left`: los que faltan.
    pub fn tick(&mut self, now: Instant, received: u64, left: u64) -> Step {
        let since = now.duration_since(self.changed);
        if (self.resting && since < self.rest) || since < SETTLE {
            return Step::Keep;
        }
        let Some((from, base)) = self.mark else {
            self.mark = Some((now, received));
            return Step::Keep;
        };
        let elapsed = now.duration_since(from);
        if elapsed < MEASURE {
            return Step::Keep;
        }
        self.mark = None;
        let rate = received.saturating_sub(base) as f64 / elapsed.as_secs_f64();
        self.changed = now;
        self.resting = false;

        if let Some((level, old)) = self.before.take() {
            let ideal = self.level as f64 / level as f64 - 1.0;
            if rate < old * (1.0 + ideal * WORTH) {
                self.level = level;
                self.resting = true;
                self.rest *= 2;
                return Step::Shrink(level);
            }
        }
        // Al final no compensa abrir nada: ya no daría tiempo.
        let nearly_done = rate > 0.0 && left as f64 / rate < 1.5;
        if self.level >= MAX_CONNECTIONS || nearly_done {
            self.resting = true;
            return Step::Keep;
        }
        self.before = Some((self.level, rate));
        self.level = (self.level * 2).min(MAX_CONNECTIONS);
        Step::Grow(self.level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simula 10 s y devuelve el número de conexiones en que se queda.
    fn settle(rate: impl Fn(usize) -> f64) -> usize {
        let start = Instant::now();
        let mut pacer = Pacer::new(8, start);
        let (mut level, mut received) = (8, 0.0);
        for i in 0..100 {
            received += rate(level) * 0.1;
            let now = start + Duration::from_millis(i * 100);
            match pacer.tick(now, received as u64, u64::MAX) {
                Step::Grow(n) | Step::Shrink(n) => level = n,
                Step::Keep => {}
            }
        }
        level
    }

    #[test]
    fn grows_only_while_it_helps() {
        let per_connection = 2e6;
        assert_eq!(settle(|n| n as f64 * per_connection), 32);
        // La línea ya está llena con 8: no se queda con más.
        assert_eq!(settle(|_| 30e6), 8);
        // Tope entre 8 y 16.
        assert_eq!(settle(|n| (n as f64 * per_connection).min(28e6)), 16);
    }

    #[test]
    fn leaves_short_downloads_alone() {
        let start = Instant::now();
        let mut pacer = Pacer::new(8, start);
        let at = |ms| start + Duration::from_millis(ms);
        pacer.tick(at(400), 4_000_000, 9_000_000);
        assert_eq!(pacer.tick(at(1000), 10_000_000, 3_000_000), Step::Keep);
    }
}
