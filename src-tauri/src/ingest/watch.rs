use serde::Serialize;
use std::cell::RefCell;

/// How far the check of a card has got.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PlanProgress {
    /// `reading` while the card is walked, then `comparing` with the library.
    pub phase: String,
    pub files_done: usize,
    /// 0 while reading, when it is not known yet.
    pub files_total: usize,
    pub current_file: String,
    /// Bytes read so far to compare this clip in full, otherwise 0.
    pub bytes_read: u64,
    /// Bytes there are to read, counting the library's copy if it is needed.
    pub file_size: u64,
}

/// Lets a long check report where it is, and be stopped.
///
/// Checking a card that was ingested before reads every clip in full, which can
/// take as long as copying it. Silent, that is indistinguishable from a hang.
pub struct Watch<'a> {
    report: Box<dyn Fn(&PlanProgress) + Send + 'a>,
    stopped: Box<dyn Fn() -> bool + Send + 'a>,
    now: RefCell<PlanProgress>,
}

impl<'a> Watch<'a> {
    pub fn new(
        report: impl Fn(&PlanProgress) + Send + 'a,
        stopped: impl Fn() -> bool + Send + 'a,
    ) -> Self {
        Watch { report: Box::new(report), stopped: Box::new(stopped), now: RefCell::default() }
    }

    /// Reports to nobody and never stops.
    pub fn none() -> Self {
        Self::new(|_| {}, || false)
    }

    /// An error once the check should stop.
    pub fn check(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if (self.stopped)() {
            return Err("The check was stopped".into());
        }
        Ok(())
    }

    pub fn reading(&self, files_done: usize, file: &str) {
        self.set(PlanProgress {
            phase: "reading".to_string(),
            files_done,
            current_file: file.to_string(),
            ..Default::default()
        });
    }

    pub fn comparing(&self, files_done: usize, files_total: usize, file: &str, bytes_read: u64, file_size: u64) {
        self.set(PlanProgress {
            phase: "comparing".to_string(),
            files_done,
            files_total,
            current_file: file.to_string(),
            bytes_read,
            file_size,
        });
    }

    /// The library's copy has to be read as well as the card's. On a network
    /// drive that can be the slower half, so it must not sit at 100%.
    pub fn expect_more(&self, bytes: u64) {
        self.now.borrow_mut().file_size += bytes;
    }

    /// Count more of the current file as read. False when the read should stop.
    pub fn read_more(&self, bytes: u64) -> bool {
        self.now.borrow_mut().bytes_read += bytes;
        (self.report)(&self.now.borrow());
        !(self.stopped)()
    }

    fn set(&self, progress: PlanProgress) {
        *self.now.borrow_mut() = progress;
        (self.report)(&self.now.borrow());
    }
}
