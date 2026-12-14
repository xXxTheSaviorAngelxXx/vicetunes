//! Connection to the app's mappings (runner role) with retry.

use std::time::{Duration, Instant};
use vphone_proto::{FrameReader, InputWriter, Names};

const RETRY: Duration = Duration::from_secs(1);

/// Holds whichever of the two mappings could be opened and retries the missing ones once a second.
pub struct Link {
    names: Names,
    pub frames: Option<FrameReader>,
    pub input: Option<InputWriter>,
    last_try: Option<Instant>,
}

impl Link {
    pub fn new(names: Names) -> Link {
        Link {
            names,
            frames: None,
            input: None,
            last_try: None,
        }
    }

    /// Try to open missing mappings if a second has passed since the last try.
    pub fn maintain(&mut self) {
        if self.frames.is_some() && self.input.is_some() {
            return;
        }
        let now = Instant::now();
        if self.last_try.is_some_and(|t| now.duration_since(t) < RETRY) {
            return;
        }
        self.last_try = Some(now);
        self.try_open();
    }

    /// Try to open missing mappings now.
    pub fn try_open(&mut self) {
        if self.input.is_none() {
            match InputWriter::open(&self.names) {
                Ok(w) => {
                    log::info!("opened input mapping {}", self.names.input);
                    self.input = Some(w);
                }
                Err(e) if e.is_not_found() => {}
                Err(e) => log::warn!("input mapping: {e}"),
            }
        }
        if self.frames.is_none() {
            match FrameReader::open(&self.names) {
                Ok(r) => {
                    log::info!("opened frame mapping {}", self.names.fb);
                    if self.input.is_none() {
                        log::warn!("frame mapping exists but input mapping does not: the app violated the creation order (protocol 1)");
                    }
                    self.frames = Some(r);
                }
                Err(e) if e.is_not_found() => {}
                Err(e) => log::warn!("frame mapping: {e}"),
            }
        }
    }
}
