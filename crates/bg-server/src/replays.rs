//! Replay recording on a background thread so disk stalls never touch the tick loop.

use bg_proto::Frame;
use bg_proto::replay::ReplayWriter;
use bg_sim::MatchConfig;
use crossbeam_channel::Sender;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

enum Msg {
    Frame(Frame),
}

pub struct Recorder {
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
    path: PathBuf,
}

impl Recorder {
    /// Create `dir/<UTC timestamp>.bgr` and start the writer thread.
    pub fn start(dir: &Path, server_name: &str, config: &MatchConfig) -> anyhow::Result<Recorder> {
        std::fs::create_dir_all(dir)?;
        let now = crate::util::unix_now();
        let stamp = crate::util::utc_timestamp(now);
        let mut path = dir.join(format!("{stamp}.bgr"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stamp}-{n}.bgr"));
            n += 1;
        }
        let file = File::create_new(&path)?;
        let mut writer = ReplayWriter::new(file, server_name, now, config)?;
        let (tx, rx) = crossbeam_channel::unbounded::<Msg>();
        let p2 = path.clone();
        let thread = std::thread::Builder::new()
            .name("bg-replay".into())
            .spawn(move || {
                let mut ok = true;
                while let Ok(Msg::Frame(f)) = rx.recv() {
                    if ok && let Err(e) = writer.push(&f) {
                        log::error!("replay {}: write failed: {e}", p2.display());
                        ok = false;
                    }
                }
                if let Err(e) = writer.finish() {
                    log::error!("replay {}: finish failed: {e}", p2.display());
                }
            })?;
        log::info!("recording replay to {}", path.display());
        Ok(Recorder {
            tx: Some(tx),
            thread: Some(thread),
            path,
        })
    }

    pub fn push(&self, frame: &Frame) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Msg::Frame(frame.clone()));
        }
    }

    /// Flush and close the file. Blocks until written.
    pub fn finish(mut self) {
        self.close();
    }

    fn close(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
            log::info!("replay saved to {}", self.path.display());
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}
