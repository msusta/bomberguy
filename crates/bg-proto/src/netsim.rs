//! Network impairment for tests and for `--netsim` debug flags.
//! Wrap the sending side of a UDP socket; both ends should use it for symmetric conditions.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetConditions {
    pub latency: Duration,
    /// Uniform extra delay in `0..=jitter`. Allows reordering.
    pub jitter: Duration,
    /// 0.0..=1.0
    pub loss: f64,
    /// 0.0..=1.0 chance to send a packet twice.
    pub duplicate: f64,
}

impl NetConditions {
    pub fn is_perfect(&self) -> bool {
        self.latency.is_zero() && self.jitter.is_zero() && self.loss <= 0.0 && self.duplicate <= 0.0
    }

    /// Parse "latency_ms,jitter_ms,loss_pct,dup_pct", e.g. "20,10,5,1".
    pub fn parse(s: &str) -> Option<NetConditions> {
        let v: Vec<f64> = s
            .split(',')
            .map(|p| p.trim().parse().ok())
            .collect::<Option<_>>()?;
        if v.len() != 4 {
            return None;
        }
        Some(NetConditions {
            latency: Duration::from_micros((v[0] * 1000.0) as u64),
            jitter: Duration::from_micros((v[1] * 1000.0) as u64),
            loss: v[2] / 100.0,
            duplicate: v[3] / 100.0,
        })
    }
}

struct Pending {
    due: Instant,
    seq: u64,
    bytes: Vec<u8>,
    addr: SocketAddr,
}
impl PartialEq for Pending {
    fn eq(&self, o: &Self) -> bool {
        (self.due, self.seq) == (o.due, o.seq)
    }
}
impl Eq for Pending {}
impl PartialOrd for Pending {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Pending {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.due, self.seq).cmp(&(o.due, o.seq))
    }
}

struct Shared {
    queue: Mutex<BinaryHeap<Reverse<Pending>>>,
    cv: Condvar,
}

/// A UDP sender that applies `NetConditions`. Cloneable; one background thread per instance.
#[derive(Clone)]
pub struct ImpairedSender {
    socket: Arc<UdpSocket>,
    cond: NetConditions,
    shared: Option<Arc<Shared>>,
    rng: Arc<Mutex<u64>>,
    seq: Arc<Mutex<u64>>,
}

impl ImpairedSender {
    pub fn new(socket: Arc<UdpSocket>, cond: NetConditions) -> ImpairedSender {
        let shared = if cond.is_perfect() {
            None
        } else {
            let shared = Arc::new(Shared {
                queue: Mutex::new(BinaryHeap::new()),
                cv: Condvar::new(),
            });
            let s2 = shared.clone();
            let sock = socket.clone();
            std::thread::Builder::new()
                .name("netsim".into())
                .spawn(move || flusher(sock, s2))
                .expect("spawn netsim");
            Some(shared)
        };
        // Distinct per instance (`Instant::now().elapsed()` would be ~0 for all of them,
        // giving every sender in a process the same loss/jitter sequence).
        static INSTANCES: AtomicU64 = AtomicU64::new(0);
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let n = INSTANCES.fetch_add(1, AtomicOrdering::Relaxed);
        let seed = wall ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x2545_f491_4f6c_dd1d;
        ImpairedSender {
            socket,
            cond,
            shared,
            rng: Arc::new(Mutex::new(seed | 1)),
            seq: Arc::new(Mutex::new(0)),
        }
    }

    fn rand01(&self) -> f64 {
        let mut s = self.rng.lock().unwrap();
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        (*s >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn send_to(&self, bytes: &[u8], addr: SocketAddr) -> io::Result<()> {
        let Some(shared) = &self.shared else {
            self.socket.send_to(bytes, addr)?;
            return Ok(());
        };
        if self.rand01() < self.cond.loss {
            return Ok(());
        }
        let copies = if self.rand01() < self.cond.duplicate {
            2
        } else {
            1
        };
        let mut q = shared.queue.lock().unwrap();
        for _ in 0..copies {
            let jitter = self.cond.jitter.mul_f64(self.rand01());
            let mut seq = self.seq.lock().unwrap();
            *seq += 1;
            q.push(Reverse(Pending {
                due: Instant::now() + self.cond.latency + jitter,
                seq: *seq,
                bytes: bytes.to_vec(),
                addr,
            }));
        }
        shared.cv.notify_one();
        Ok(())
    }

    pub fn socket(&self) -> &Arc<UdpSocket> {
        &self.socket
    }
}

fn flusher(sock: Arc<UdpSocket>, shared: Arc<Shared>) {
    let mut q = shared.queue.lock().unwrap();
    loop {
        // Stop when every ImpairedSender clone is gone (only we hold `shared`).
        if Arc::strong_count(&shared) == 1 && q.is_empty() {
            return;
        }
        let now = Instant::now();
        while let Some(Reverse(p)) = q.peek() {
            if p.due > now {
                break;
            }
            let Reverse(p) = q.pop().unwrap();
            let _ = sock.send_to(&p.bytes, p.addr);
        }
        let wait = q
            .peek()
            .map(|Reverse(p)| p.due.saturating_duration_since(now))
            .unwrap_or(Duration::from_millis(50));
        q = shared.cv.wait_timeout(q, wait).unwrap().0;
    }
}
