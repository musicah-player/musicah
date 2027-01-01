//! Lock-free sample ring between the decoder thread and the real-time callback.
//!
//! Flushing (seek, new track) cannot clear an SPSC ring from the producer side,
//! so the producer publishes a *discard mark* instead: the index of the first
//! sample that is still valid. Every sample before the mark was committed
//! before the mark was stored, so the consumer can always drop them all at
//! once, without waiting and without racing with new samples written after
//! the flush.
//!
//! All counters are in samples (not frames) and every operation moves whole
//! frames, so counters stay multiples of the channel count.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Counters shared by the writer, the reader and the engine (status, drain).
#[derive(Debug, Default)]
pub struct RingShared {
    /// Producer: samples with an index below this are stale.
    discard_until: AtomicU64,
    /// Producer: total samples committed.
    written_total: AtomicU64,
    /// Consumer: total samples consumed, played or discarded.
    read_total: AtomicU64,
    /// Producer: no more samples will follow for now (end of track).
    end_of_input: AtomicBool,
    /// Real-time callback: buffers that came up short while playing.
    pub underruns: AtomicU64,
    /// Output backend: errors reported by the audio server (xruns, device lost).
    pub output_errors: AtomicU64,
    /// Output backend: the stream is dead (device unplugged) and must be
    /// opened again.
    output_lost: AtomicBool,
}

impl RingShared {
    pub fn read_total(&self) -> u64 {
        self.read_total.load(Ordering::Acquire)
    }

    /// Index of the next sample to be heard: after a flush the consumer may not
    /// have dropped the stale ones yet.
    pub fn next_heard(&self) -> u64 {
        self.read_total()
            .max(self.discard_until.load(Ordering::Acquire))
    }

    pub fn written_total(&self) -> u64 {
        self.written_total.load(Ordering::Acquire)
    }

    /// Reports that the output stream will not play anything any more.
    pub fn set_output_lost(&self) {
        self.output_lost.store(true, Ordering::Release);
    }

    pub fn output_lost(&self) -> bool {
        self.output_lost.load(Ordering::Acquire)
    }

    pub fn end_of_input(&self) -> bool {
        self.end_of_input.load(Ordering::Acquire)
    }

    /// True when the end of input was reached and every sample was consumed.
    pub fn drained(&self) -> bool {
        self.end_of_input() && self.read_total() >= self.written_total()
    }
}

/// Creates a ring holding `capacity_frames` frames of `channels` samples.
pub fn ring(
    capacity_frames: usize,
    channels: usize,
) -> (SampleWriter, SampleReader, Arc<RingShared>) {
    assert!(channels > 0 && capacity_frames > 0);
    let (producer, consumer) = rtrb::RingBuffer::new(capacity_frames * channels);
    let shared = Arc::new(RingShared::default());
    let writer = SampleWriter {
        producer,
        shared: shared.clone(),
        channels,
        written: 0,
    };
    let reader = SampleReader {
        consumer,
        shared: shared.clone(),
        channels,
        read: 0,
        primed: false,
    };
    (writer, reader, shared)
}

/// Producer side, owned by the decoder thread.
pub struct SampleWriter {
    producer: rtrb::Producer<f32>,
    shared: Arc<RingShared>,
    channels: usize,
    written: u64,
}

impl SampleWriter {
    /// Writes as many whole frames from `samples` as fit; returns the number
    /// of samples written. Never blocks.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        let fit = self.producer.slots().min(samples.len());
        let n = fit - fit % self.channels;
        if n == 0 {
            return 0;
        }
        let chunk = self.producer.write_chunk_uninit(n).expect("n <= slots");
        let written = chunk.fill_from_iter(samples[..n].iter().copied());
        debug_assert_eq!(written, n);
        self.written += n as u64;
        self.shared
            .written_total
            .store(self.written, Ordering::Release);
        n
    }

    /// Marks everything written so far as stale. Returns the index of the
    /// first sample that will be played after the flush.
    pub fn flush(&mut self) -> u64 {
        self.shared.end_of_input.store(false, Ordering::Release);
        self.shared
            .discard_until
            .store(self.written, Ordering::Release);
        self.written
    }

    pub fn set_end_of_input(&self, end: bool) {
        self.shared.end_of_input.store(end, Ordering::Release);
    }

    pub fn written_total(&self) -> u64 {
        self.written
    }
}

/// Consumer side, owned by the real-time callback. Never allocates or blocks.
pub struct SampleReader {
    consumer: rtrb::Consumer<f32>,
    shared: Arc<RingShared>,
    channels: usize,
    read: u64,
    /// At least one valid sample was read since the start or the last flush.
    primed: bool,
}

impl SampleReader {
    /// Drops stale samples (written before the last flush). Returns true if
    /// anything was dropped.
    pub fn discard_stale(&mut self) -> bool {
        let mark = self.shared.discard_until.load(Ordering::Acquire);
        if self.read >= mark {
            return false;
        }
        let n = ((mark - self.read) as usize).min(self.consumer.slots());
        if let Ok(chunk) = self.consumer.read_chunk(n) {
            chunk.commit_all();
        }
        self.read += n as u64;
        self.primed = false;
        self.shared.read_total.store(self.read, Ordering::Release);
        true
    }

    /// Copies up to `out.len()` valid samples (whole frames) into `out` and
    /// returns how many were copied. The rest of `out` is left untouched.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.discard_stale();
        let fit = self.consumer.slots().min(out.len());
        let n = fit - fit % self.channels;
        if n == 0 {
            return 0;
        }
        let chunk = self.consumer.read_chunk(n).expect("n <= slots");
        let (a, b) = chunk.as_slices();
        out[..a.len()].copy_from_slice(a);
        out[a.len()..n].copy_from_slice(b);
        chunk.commit_all();
        self.read += n as u64;
        self.primed = true;
        self.shared.read_total.store(self.read, Ordering::Release);
        n
    }

    /// Valid samples ready to be read (stale ones excluded).
    pub fn available(&self) -> usize {
        let mark = self.shared.discard_until.load(Ordering::Acquire);
        let stale = mark.saturating_sub(self.read) as usize;
        self.consumer.slots().saturating_sub(stale)
    }

    /// Samples written before the last flush are still to be dropped.
    pub fn has_stale(&self) -> bool {
        self.read < self.shared.discard_until.load(Ordering::Acquire)
    }

    pub fn primed(&self) -> bool {
        self.primed
    }

    pub fn shared(&self) -> &RingShared {
        &self.shared
    }

    pub fn channels(&self) -> usize {
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_drops_exactly_the_stale_samples() {
        let (mut w, mut r, shared) = ring(8, 2);
        assert_eq!(w.write(&[1.0, 1.0, 2.0, 2.0, 3.0, 3.0]), 6);
        let mut out = [0.0; 2];
        assert_eq!(r.read(&mut out), 2);
        assert_eq!(out, [1.0, 1.0]);

        // Flush, then new samples arrive before the consumer runs again.
        assert_eq!(w.flush(), 6);
        assert_eq!(w.write(&[9.0, 9.0]), 2);
        assert_eq!(r.available(), 2);

        let mut out = [0.0; 4];
        assert_eq!(r.read(&mut out), 2);
        assert_eq!(&out[..2], &[9.0, 9.0]);
        assert_eq!(shared.read_total(), 8);
        assert_eq!(shared.written_total(), 8);
    }

    #[test]
    fn writes_and_reads_whole_frames_only() {
        let (mut w, mut r, _) = ring(2, 2);
        // 5 samples offered, only 2 whole frames fit.
        assert_eq!(w.write(&[1.0, 2.0, 3.0, 4.0, 5.0]), 4);
        assert_eq!(w.write(&[6.0, 7.0]), 0);
        let mut out = [0.0; 3];
        assert_eq!(r.read(&mut out), 2);
    }

    #[test]
    fn priming_and_drain() {
        let (mut w, mut r, shared) = ring(4, 1);
        assert!(!r.primed());
        w.write(&[1.0, 2.0]);
        let mut out = [0.0; 4];
        r.read(&mut out);
        assert!(r.primed());
        w.flush();
        r.discard_stale();
        assert!(r.primed(), "nothing was stale, priming is kept");
        w.write(&[3.0]);
        w.flush();
        r.discard_stale();
        assert!(!r.primed(), "stale samples dropped: wait for new data");
        w.set_end_of_input(true);
        assert!(shared.drained());
    }
}
