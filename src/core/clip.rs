//! A recording held in memory: the network fills it while the player reads it (and may skip about
//! in it), and saving writes the same bytes to a file. Also which stretch of time to ask for.

use std::io::{self, Write};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const BLOCK: usize = 1 << 20;
/// More than this is not kept (a clip is a minute or two; 4K cameras send 2 to 3 MB a second).
pub const MAX_BYTES: u64 = 600 << 20;
/// Kept before and after the alert.
const BEFORE_MS: i64 = 5_000;
const AFTER_MS: i64 = 5_000;
/// Length after the start when the end is not known (doorbell rings, older history lines).
const UNKNOWN_MS: i64 = 25_000;
const LONGEST_MS: i64 = 120_000;

/// The recording for an alert that began at `when` and ended at `end`: from, to (ms).
/// None when there is nothing yet to look back at.
pub fn clip_range(when: i64, end: Option<i64>, now: i64) -> Option<(i64, i64)> {
    let from = when - BEFORE_MS;
    let to = end.filter(|e| *e >= when).map(|e| e + AFTER_MS).unwrap_or(when + UNKNOWN_MS);
    let to = to.min(from + LONGEST_MS).min(now);
    (to - from >= BEFORE_MS + 3_000).then_some((from, to))
}

#[derive(Default)]
struct Inner {
    blocks: Vec<Vec<u8>>,
    len: u64,
    total: Option<u64>,
    done: bool,
    error: Option<String>,
    /// The next MP4 box to look at, whether the index came yet, and where the video ends then.
    walk: u64,
    index_seen: bool,
    walked: bool,
    video_end: Option<u64>,
    pieces: bool,
}

impl Inner {
    fn copy(&self, pos: u64, out: &mut [u8]) -> usize {
        if pos >= self.len {
            return 0;
        }
        let b = &self.blocks[(pos / BLOCK as u64) as usize][(pos % BLOCK as u64) as usize..];
        let n = b.len().min(out.len());
        out[..n].copy_from_slice(&b[..n]);
        n
    }

    /// Players skip over the video to see what follows it, which would wait for all of it. When
    /// the index comes before one block of video nothing that matters follows: that is the end.
    fn walk_boxes(&mut self) {
        while !self.walked && self.walk + 16 <= self.len {
            let mut h = [0u8; 16];
            let n = self.copy(self.walk, &mut h);
            if n < 16 {
                self.copy(self.walk + n as u64, &mut h[n..]);
            }
            let size = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64 {
                1 => u64::from_be_bytes(h[8..16].try_into().unwrap()),
                s => s,
            };
            match &h[4..8] {
                b"moov" => self.index_seen = true,
                b"mdat" => {
                    self.walked = true;
                    if self.index_seen && size >= 8 {
                        self.video_end = self.walk.checked_add(size);
                    }
                }
                b"moof" => {
                    // in pieces, each with its own index
                    self.walked = true;
                    self.pieces = true;
                }
                _ => {}
            }
            match self.walk.checked_add(size).filter(|_| size >= 8) {
                Some(w) => self.walk = w,
                None => self.walked = true,
            }
        }
    }
}

#[derive(Default)]
pub struct ClipData {
    inner: Mutex<Inner>,
    more: Condvar,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub len: u64,
    pub total: Option<u64>,
    pub done: bool,
}

/// (Not the video itself.)
impl std::fmt::Debug for ClipData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClipData({} bytes)", self.progress().len)
    }
}

impl ClipData {
    pub fn set_total(&self, total: Option<u64>) {
        self.inner.lock().unwrap().total = total;
    }

    /// Adds what arrived. False when the clip is too big to keep.
    pub fn push(&self, mut data: &[u8]) -> bool {
        let mut i = self.inner.lock().unwrap();
        if i.len + data.len() as u64 > MAX_BYTES {
            return false;
        }
        i.len += data.len() as u64;
        while !data.is_empty() {
            if i.blocks.last().map(|b| b.len() == BLOCK).unwrap_or(true) {
                i.blocks.push(Vec::with_capacity(BLOCK));
            }
            let b = i.blocks.last_mut().unwrap();
            let n = (BLOCK - b.len()).min(data.len());
            b.extend_from_slice(&data[..n]);
            data = &data[n..];
        }
        i.walk_boxes();
        drop(i);
        self.more.notify_all();
        true
    }

    /// Nothing more comes: all of it is here, or `error` says why not.
    pub fn finish(&self, error: Option<String>) {
        let mut i = self.inner.lock().unwrap();
        i.done = true;
        i.error = error;
        drop(i);
        self.more.notify_all();
    }

    pub fn progress(&self) -> Progress {
        let i = self.inner.lock().unwrap();
        Progress { len: i.len, total: i.total, done: i.done }
    }

    /// How the file is laid out, for the log: it can only play while it loads when its index is
    /// not at the end.
    pub fn layout(&self) -> &'static str {
        let i = self.inner.lock().unwrap();
        match (i.walked, i.pieces, i.index_seen) {
            (_, true, _) => "in pieces",
            (true, _, true) => "index first",
            (true, _, false) => "index last",
            _ => "not known",
        }
    }

    pub fn total(&self) -> Option<u64> {
        let i = self.inner.lock().unwrap();
        i.total.or(i.done.then_some(i.len))
    }

    /// Wakes readers so that they look at their `cancelled` again.
    pub fn wake(&self) {
        let _i = self.inner.lock().unwrap();
        self.more.notify_all();
    }

    /// Reads at `pos`, waiting for data that has not arrived. Some(0) at the end, None when cancelled.
    pub fn read(&self, pos: u64, out: &mut [u8], cancelled: &dyn Fn() -> bool) -> Option<usize> {
        let mut i = self.inner.lock().unwrap();
        loop {
            if cancelled() {
                return None;
            }
            if pos < i.len {
                return Some(i.copy(pos, out));
            }
            if i.done || i.total.or(i.video_end).map(|t| pos >= t).unwrap_or(false) {
                return Some(0);
            }
            i = self.more.wait_timeout(i, Duration::from_millis(500)).unwrap().0;
        }
    }

    /// Writes the whole clip, waiting for the rest of it. Fails if the rest never came.
    pub fn write_to(&self, w: &mut dyn Write) -> io::Result<u64> {
        let mut buf = vec![0u8; BLOCK];
        let mut pos = 0u64;
        loop {
            match self.read(pos, &mut buf, &|| false) {
                Some(0) | None => break,
                Some(n) => {
                    w.write_all(&buf[..n])?;
                    pos += n as u64;
                }
            }
        }
        match self.inner.lock().unwrap().error.clone() {
            Some(e) => Err(io::Error::other(e)),
            None => Ok(pos),
        }
    }
}

/// An MP4 starts with an "ftyp" box; an error page does not.
pub fn looks_like_mp4(start: &[u8]) -> bool {
    start.len() >= 8 && matches!(&start[4..8], b"ftyp" | b"styp" | b"moov" | b"moof")
}

/// "1:05"
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn ranges() {
        let now = 1_000_000_000;
        let w = now - 600_000;
        assert_eq!(clip_range(w, Some(w + 12_000), now), Some((w - 5_000, w + 17_000)));
        assert_eq!(clip_range(w, None, now), Some((w - 5_000, w + 25_000)));
        // an end before the start is not believed
        assert_eq!(clip_range(w, Some(w - 1), now), Some((w - 5_000, w + 25_000)));
        // very long alerts: the first two minutes
        assert_eq!(clip_range(w, Some(w + 500_000), now), Some((w - 5_000, w + 115_000)));
        // still going on: up to now, or live when it only just began
        assert_eq!(clip_range(now - 10_000, None, now), Some((now - 15_000, now)));
        assert_eq!(clip_range(now - 1_000, None, now), None);
    }

    #[test]
    fn reads_while_it_arrives() {
        let c = Arc::new(ClipData::default());
        let all: Vec<u8> = (0..BLOCK * 2 + 777).map(|i| (i * 7 % 251) as u8).collect();
        let (c2, all2) = (c.clone(), all.clone());
        let t = std::thread::spawn(move || {
            for part in all2.chunks(99_991) {
                assert!(c2.push(part));
                std::thread::sleep(Duration::from_millis(1));
            }
            c2.finish(None);
        });
        // ahead of what is there: waits for it
        let mut b = [0u8; 10];
        let at = BLOCK * 2 + 100;
        assert_eq!(c.read(at as u64, &mut b, &|| false), Some(10));
        assert_eq!(b, all[at..at + 10]);
        let mut out = vec![];
        assert_eq!(c.write_to(&mut out).unwrap(), all.len() as u64);
        t.join().unwrap();
        assert!(out == all);
        assert_eq!(c.read(all.len() as u64 + 5, &mut b, &|| false), Some(0));
        assert_eq!(c.total(), Some(all.len() as u64));
    }

    #[test]
    fn end_of_the_video() {
        let mp4 = |parts: &[(&[u8; 4], usize)]| -> Vec<u8> {
            parts.iter().flat_map(|(t, n)| [&(*n as u32 + 8).to_be_bytes()[..], &t[..], &vec![7u8; *n]].concat()).collect()
        };
        let mut b = [0u8; 4];
        let end_known = |all: Vec<u8>, have: usize| {
            let c = ClipData::default();
            for p in all[..have].chunks(5) {
                c.push(p);
            }
            let r = c.inner.lock().unwrap().video_end;
            r.map(|e| e as usize == all.len())
        };
        // the index first: the end is known long before it arrives
        assert_eq!(end_known(mp4(&[(b"ftyp", 16), (b"moov", 100), (b"mdat", 5000)]), 200), Some(true));
        // the index last, or the video in pieces: not known
        assert_eq!(end_known(mp4(&[(b"ftyp", 16), (b"mdat", 5000), (b"moov", 100)]), 200), None);
        assert_eq!(end_known(mp4(&[(b"ftyp", 16), (b"moov", 100), (b"moof", 50), (b"mdat", 5000)]), 300), None);
        // garbage does not trip it
        assert_eq!(end_known(vec![0xff; 400], 400), None);
        assert_eq!(end_known(vec![0; 400], 400), None);
        let c = ClipData::default();
        c.push(&mp4(&[(b"ftyp", 16), (b"moov", 100), (b"mdat", 5000)])[..200]);
        assert_eq!(c.read(5140, &mut b, &|| false), Some(0));
    }

    #[test]
    fn cancel_and_errors() {
        let c = ClipData::default();
        c.push(b"abc");
        let mut b = [0u8; 4];
        assert_eq!(c.read(3, &mut b, &|| true), None);
        c.finish(Some("gone".into()));
        assert_eq!(c.read(0, &mut b, &|| false), Some(3));
        assert_eq!(c.write_to(&mut vec![]).unwrap_err().to_string(), "gone");
        assert!(looks_like_mp4(b"\0\0\0\x18ftypisom") && !looks_like_mp4(b"{\"error\":1}"));
        assert_eq!(clock(65.9), "1:05");
    }
}
