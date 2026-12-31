//! Local tick clock. Runs at `TICK_HZ * rate` with `rate` in `[1 - MAX_SKEW, 1 + MAX_SKEW]`.
//!
//! Players steer the clock with the server-reported `lead` (how early our newest input
//! arrived, in ticks). Spectators steer it toward the estimated current server tick.

use bg_sim::TICK_HZ;
use std::time::Instant;

pub(crate) const MAX_SKEW: f64 = 0.05;
/// Rate change per tick of error. Error >= 2.5 ticks uses the full skew.
const GAIN: f64 = 0.02;
pub(crate) const SNAP_TICKS: f64 = 30.0;
/// A player whose lead is off by more than this for `FAR_SAMPLES` consecutive reports
/// snaps instead of slewing at 5% (which would take > 2.5 s and drop inputs meanwhile).
pub(crate) const LEAD_SNAP_TICKS: f64 = 8.0;
const FAR_SAMPLES: u32 = 4;
pub(crate) const DEFAULT_TARGET_LEAD: f64 = 2.0;
pub(crate) const MAX_TARGET_LEAD: f64 = 6.0;
const LEAD_ALPHA: f64 = 0.1;
const DEV_ALPHA: f64 = 0.05;
/// Target decay per lead sample when stable (~0.12 ticks/s at 60 samples/s).
const TARGET_DECAY: f64 = 0.002;

#[derive(Clone, Debug)]
pub(crate) struct Clock {
    running: bool,
    tick_f: f64,
    rate: f64,
    last: Option<Instant>,
    base_target: f64,
    pub target_lead: f64,
    lead_ema: Option<f64>,
    lead_dev: f64,
    spec_err: Option<f64>,
    /// Consecutive lead reports further than `LEAD_SNAP_TICKS` from the target.
    far: u32,
    /// Lead reports describe inputs sent before the last snap until the server acks this tick.
    hold_until_ack: Option<u32>,
    /// Initial alignment from `server_tick` done.
    pub synced: bool,
}

/// Result of a clock correction that jumped the local tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Snap {
    pub from: u32,
    pub to: u32,
}

impl Clock {
    pub fn new(base_target: f64) -> Clock {
        Clock {
            running: false,
            tick_f: 0.0,
            rate: 1.0,
            last: None,
            base_target,
            target_lead: base_target,
            lead_ema: None,
            lead_dev: 0.0,
            spec_err: None,
            far: 0,
            hold_until_ack: None,
            synced: false,
        }
    }

    pub fn running(&self) -> bool {
        self.running
    }

    /// (Re)start at a fractional tick. The next `server_tick` report re-aligns it.
    pub fn start(&mut self, now: Instant, tick_f: f64) {
        self.running = true;
        self.tick_f = tick_f.max(0.0);
        self.rate = 1.0;
        self.last = Some(now);
        self.lead_ema = None;
        self.spec_err = None;
        self.far = 0;
        self.hold_until_ack = None;
        self.synced = false;
    }

    pub fn stop(&mut self) {
        self.running = false;
    }

    /// Mark the clock as needing a fresh alignment (after StateSync or reconnect).
    pub fn resync(&mut self) {
        self.synced = false;
    }

    pub fn advance(&mut self, now: Instant) {
        if !self.running {
            return;
        }
        if let Some(last) = self.last
            && now > last
        {
            let dt = (now - last).as_secs_f64();
            self.tick_f += dt * TICK_HZ as f64 * self.rate;
        }
        self.last = Some(now);
    }

    pub fn tick(&self) -> u32 {
        self.tick_f.max(0.0) as u32
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn lead(&self) -> f64 {
        self.lead_ema.unwrap_or(0.0)
    }

    /// Fraction of the current tick elapsed at `now` (extrapolated from the last advance).
    pub fn alpha(&self, now: Instant) -> f32 {
        if !self.running {
            return 1.0;
        }
        let mut t = self.tick_f;
        if let Some(last) = self.last
            && now > last
        {
            t += (now - last).as_secs_f64() * TICK_HZ as f64 * self.rate;
        }
        let a = t - self.tick_f.floor();
        a.clamp(0.0, 1.0) as f32
    }

    fn set_tick(&mut self, tick_f: f64) -> Option<Snap> {
        let from = self.tick();
        self.tick_f = tick_f.max(0.0);
        self.rate = 1.0;
        let to = self.tick();
        (from != to).then_some(Snap { from, to })
    }

    /// Server tick report (from every Frames packet). `rtt_ticks` is the round trip in ticks.
    /// Players are aligned once (then steered by `on_lead`); spectators are steered here.
    pub fn on_server_tick(
        &mut self,
        server_tick: u32,
        rtt_ticks: f64,
        player: bool,
    ) -> Option<Snap> {
        if !self.running {
            return None;
        }
        if player {
            if self.synced {
                return None;
            }
            self.synced = true;
            // Input for tick L sent now arrives one RTT after `server_tick` was current.
            let desired = server_tick as f64 + rtt_ticks + self.target_lead;
            let snap = self.set_tick(desired);
            self.lead_ema = None;
            self.hold_until_ack = Some(self.tick() + 1);
            return snap;
        }
        let desired = server_tick as f64 + rtt_ticks / 2.0;
        let err = desired - self.tick_f;
        if !self.synced || err.abs() > SNAP_TICKS {
            self.synced = true;
            self.spec_err = None;
            return self.set_tick(desired);
        }
        let e = match self.spec_err {
            None => err,
            Some(prev) => prev + LEAD_ALPHA * (err - prev),
        };
        self.spec_err = Some(e);
        self.rate = 1.0 + (GAIN * e).clamp(-MAX_SKEW, MAX_SKEW);
        None
    }

    /// Lead report from the server. `input_ack` = the server's highest received input tick.
    pub fn on_lead(&mut self, lead: i16, input_ack: u32) -> Option<Snap> {
        if !self.running {
            return None;
        }
        if let Some(h) = self.hold_until_ack {
            if input_ack < h {
                return None;
            }
            self.hold_until_ack = None;
        }
        let s = lead as f64;
        let off = (self.target_lead - s).abs();
        self.far = if off > LEAD_SNAP_TICKS {
            self.far + 1
        } else {
            0
        };
        if off > SNAP_TICKS || self.far >= FAR_SAMPLES {
            self.far = 0;
            let snap = self.set_tick(self.tick_f + self.target_lead - s);
            self.lead_ema = None;
            self.hold_until_ack = Some(self.tick() + 1);
            return snap;
        }
        let ema = match self.lead_ema {
            None => s,
            Some(e) => {
                let ne = e + LEAD_ALPHA * (s - e);
                self.lead_dev += DEV_ALPHA * ((s - ne).abs() - self.lead_dev);
                ne
            }
        };
        self.lead_ema = Some(ema);
        let wanted =
            (self.base_target + 2.0 * self.lead_dev).clamp(self.base_target, MAX_TARGET_LEAD);
        if wanted > self.target_lead {
            self.target_lead += (wanted - self.target_lead) * 0.2;
        } else {
            self.target_lead = (self.target_lead - TARGET_DECAY).max(wanted);
        }
        let err = self.target_lead - ema;
        self.rate = 1.0 + (GAIN * err).clamp(-MAX_SKEW, MAX_SKEW);
        None
    }

    /// One of our inputs reached the server too late: ask for more headroom.
    pub fn on_late_input(&mut self) {
        self.target_lead = (self.target_lead + 0.5).min(MAX_TARGET_LEAD);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn advances_at_60hz() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 0.0);
        c.advance(t0 + Duration::from_millis(500));
        assert_eq!(c.tick(), 30);
        let a = c.alpha(t0 + Duration::from_millis(508));
        assert!(a > 0.4 && a < 0.6, "{a}");
    }

    #[test]
    fn player_initial_sync_and_hold() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 0.0);
        let s = c.on_server_tick(100, 1.0, true).unwrap();
        assert_eq!(s.to, 103);
        // Reports for inputs sent before the snap are ignored.
        assert!(c.on_lead(-100, 50).is_none());
        assert_eq!(c.tick(), 103);
        assert!(c.on_lead(2, 104).is_none());
        assert!((c.rate() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn rate_follows_lead_error() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 10.0);
        c.on_lead(0, 10);
        assert!(c.rate() > 1.0);
        let mut c = Clock::new(2.0);
        c.start(t0, 10.0);
        c.on_lead(10, 10);
        assert!((c.rate() - (1.0 - MAX_SKEW)).abs() < 1e-9);
    }

    #[test]
    fn simulated_loop_converges() {
        // Server at exactly 60 Hz; our clock starts 5 ticks too late, crystal 1% slow.
        let mut c = Clock::new(2.0);
        let t0 = Instant::now();
        c.start(t0, 0.0);
        c.synced = true;
        let mut local = -5.0f64;
        let mut lead_hist = Vec::new();
        for server_tick in 0..600u32 {
            local += c.rate() * 0.99;
            let lead = (local.floor() as i64 - server_tick as i64) as i16;
            c.on_lead(lead, local as u32);
            lead_hist.push(lead);
        }
        let tail = &lead_hist[400..];
        assert!(tail.iter().all(|&l| (1..=3).contains(&l)), "{tail:?}");
    }

    #[test]
    fn persistent_lead_error_snaps_but_single_outlier_does_not() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 100.0);
        c.synced = true;
        // One hiccup (e.g. a delayed packet) only slews.
        assert!(c.on_lead(-10, 100).is_none());
        assert!(c.on_lead(2, 100).is_none());
        // A persistent offset of 12 ticks snaps after FAR_SAMPLES reports.
        let mut snapped = None;
        for _ in 0..FAR_SAMPLES {
            snapped = snapped.or(c.on_lead(-10, 100));
        }
        let s = snapped.expect("snap");
        assert!(s.to >= s.from + 11, "{s:?}");
    }

    #[test]
    fn jitter_raises_target() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 0.0);
        for i in 0..300 {
            c.on_lead(if i % 2 == 0 { -1 } else { 5 }, 1000);
        }
        assert!(c.target_lead > 3.0, "{}", c.target_lead);
        assert!(c.target_lead <= MAX_TARGET_LEAD);
    }

    #[test]
    fn spectator_tracks_server() {
        let t0 = Instant::now();
        let mut c = Clock::new(2.0);
        c.start(t0, 0.0);
        c.on_server_tick(500, 2.0, false);
        assert_eq!(c.tick(), 501);
        c.on_server_tick(503, 2.0, false);
        assert!(c.rate() > 1.0);
        c.on_server_tick(600, 2.0, false);
        assert_eq!(c.tick(), 601);
    }
}
