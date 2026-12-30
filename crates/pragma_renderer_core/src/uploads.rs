//! What waits in the upload belt of the device, and whether it got to the GPU (DECISIONS.md #262).
//!
//! The device submits its uploads whenever it has to: with the commands of a frame, when the belt is full, before
//! something is destroyed. If that fails for want of memory they are gone, and the error comes out of whatever call
//! happened to need the submission, also of one whose errors nobody looks at. So this does not rely on the error: what was
//! uploaded and what waits only grows together, unless something got lost.

use pragma_rhi::{Device, RhiError};

use crate::RenderError;

/// See the module.
#[derive(Debug)]
pub(crate) struct Uploads {
    uploaded: u64,
    total: u64,
    /// How often something was submitted.
    sends: u64,
    /// Lost, and not yet uploaded again.
    due: bool,
    /// Lost, and not yet reported.
    lost: Option<Lost>,
}

/// What was lost since somebody asked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lost {
    pub(crate) bytes: u64,
    /// [`Uploads::sends`] at the first loss and at the last one.
    from: u64,
    to: u64,
}

impl Lost {
    /// Whether an upload may be lost that was made when [`Uploads::sends`] was `sends`.
    pub(crate) const fn has(&self, sends: u64) -> bool {
        self.from <= sends && sends <= self.to
    }
}

/// All bytes that ever went into the belt and were not lost.
pub(crate) fn total(device: &Device) -> u64 {
    let stats = device.upload_stats();
    stats.uploaded.saturating_add(stats.pending)
}

impl Uploads {
    pub(crate) fn new(device: &Device) -> Self {
        Self {
            uploaded: device.upload_stats().uploaded,
            total: total(device),
            sends: 0,
            due: false,
            lost: None,
        }
    }

    /// Looks what became of what waited. Afterwards [`sends`](Self::sends) is another number if all of it, or its
    /// first part, went to the GPU.
    pub(crate) fn look(&mut self, device: &Device) {
        let (uploaded, total) = (device.upload_stats().uploaded, total(device));
        let before = self.sends;
        if uploaded != self.uploaded {
            self.sends = self.sends.saturating_add(1);
        }
        let lost = self.total.saturating_sub(total);
        if lost > 0 {
            self.lose(lost, before);
        }
        (self.uploaded, self.total) = (uploaded, total);
    }

    /// As [`look`](Self::look) after `error`, which may say that uploads are lost: what was uploaded since would hide
    /// it.
    pub(crate) fn look_after(&mut self, device: &Device, error: &RenderError) {
        let known = |uploads: &Self| uploads.lost.map_or(0, |lost| lost.bytes);
        let (before, sends) = (known(self), self.sends);
        self.look(device);
        if let Some(bytes) = lost_by(error) {
            let seen = known(self).saturating_sub(before);
            self.lose(bytes.saturating_sub(seen), sends);
        }
    }

    /// Notes that `bytes` are lost, which went into the belt when `from` was the number of [`sends`](Self::sends) or
    /// later.
    fn lose(&mut self, bytes: u64, from: u64) {
        self.due = true;
        let lost = self.lost.get_or_insert(Lost {
            bytes: 0,
            from,
            to: from,
        });
        lost.bytes = lost.bytes.saturating_add(bytes);
        lost.to = self.sends;
    }

    pub(crate) const fn sends(&self) -> u64 {
        self.sends
    }

    /// Whether something was lost since the last call.
    pub(crate) fn take_due(&mut self) -> bool {
        std::mem::take(&mut self.due)
    }

    /// What could not be done is still to do.
    pub(crate) const fn owe(&mut self) {
        self.due = true;
    }

    /// What was lost since the last call.
    pub(crate) fn take_lost(&mut self) -> Option<Lost> {
        self.lost.take()
    }
}

/// The bytes of the uploads that `error` says are lost.
fn lost_by(error: &RenderError) -> Option<u64> {
    match error {
        RenderError::Rhi(RhiError::UploadsDiscarded { bytes, .. }) => Some(*bytes),
        RenderError::Feature { source, .. } => lost_by(source),
        _ => None,
    }
}
