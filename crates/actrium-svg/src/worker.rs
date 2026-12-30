use super::raster::{Pixels, render};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

#[derive(PartialEq)]
struct Key {
    xml: Box<str>,
    width: u32,
    height: u32,
    align: u8,
}

type Done = Box<dyn FnOnce(Option<&[u8]>) + Send>;
struct Job {
    id: u64,
    key: Option<Key>,
    done: Done,
}
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static WAKE: Condvar = Condvar::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
const BUDGET: usize = 48 * 1024 * 1024;
const MAX_QUEUED: usize = 32;

#[derive(Default)]
struct Cache {
    entries: VecDeque<(Key, Pixels)>,
    bytes: usize,
}

impl Cache {
    // The serial worker owns the LRU. Identical pending requests reuse the first
    // bitmap without holding a cache lock during rendering or callbacks.
    fn get_or_render(&mut self, key: Key) -> Result<Pixels, &'static str> {
        if let Some(i) = self.entries.iter().position(|(k, _)| *k == key) {
            let pair = self.entries.remove(i).ok_or("missing cache entry")?;
            let hit = pair.1.clone();
            self.entries.push_back(pair);
            return Ok(hit);
        }
        let pixels = render(&key.xml, key.width, key.height, key.align)?;
        self.bytes += key.xml.len() + pixels.len();
        self.entries.push_back((key, pixels.clone()));
        while self.bytes > BUDGET || self.entries.len() > 128 {
            let (key, image) = self.entries.pop_front().ok_or("invalid LRU size")?;
            self.bytes -= key.xml.len() + image.len();
        }
        Ok(pixels)
    }
}

fn next_job() -> Option<Job> {
    let queue = QUEUE.lock().ok()?;
    let mut queue = WAKE.wait_while(queue, |q| q.is_empty()).ok()?;
    queue.pop_front()
}

fn run() {
    let mut cache = Cache::default();
    while let Some(job) = next_job() {
        let image = job.key.and_then(|key| {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                cache.get_or_render(key)
            })) {
                Ok(Ok(pixels)) => Some(pixels),
                Ok(Err(reason)) => {
                    log::warn!("SVG rasterization rejected: {reason}");
                    None
                }
                Err(_) => {
                    log::error!("SVG worker failed");
                    cache = Cache::default();
                    None
                }
            }
        });
        (job.done)(image.as_deref());
    }
}

pub(crate) fn submit(xml: &str, width: u32, height: u32, align: u8, done: Done) -> u64 {
    static STARTED: OnceLock<bool> = OnceLock::new();
    if !super::valid_request(xml.len(), width, height, align) {
        return 0;
    }
    if !STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("actrium-svg".into())
            .spawn(run)
            .inspect_err(|e| log::error!("Cannot start SVG renderer: {e}"))
            .is_ok()
    }) {
        return 0;
    }
    let key = Key {
        xml: xml.into(),
        width,
        height,
        align,
    };
    let Ok(mut queue) = QUEUE.lock() else {
        return 0;
    };
    if queue.len() >= MAX_QUEUED {
        return 0;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    queue.push_back(Job {
        id,
        key: Some(key),
        done,
    });
    WAKE.notify_one();
    id
}

pub(crate) fn cancel(id: u64) {
    if id == 0 {
        return;
    }
    if let Ok(mut queue) = QUEUE.lock()
        && let Some(job) = queue.iter_mut().find(|j| j.id == id)
    {
        job.key = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: u32) -> Key {
        Key {
            xml: super::super::tests::SQUARE.into(),
            width: n,
            height: 2,
            align: 1,
        }
    }
    #[test]
    fn bounded_cache_hits_and_evicts() {
        let mut cache = Cache::default();
        let first = cache.get_or_render(key(1)).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &cache.get_or_render(key(1)).unwrap()
        ));
        for n in 2..131 {
            cache.get_or_render(key(n)).unwrap();
        }
        assert_eq!(cache.entries.len(), 128);
        assert!(!std::sync::Arc::ptr_eq(
            &first,
            &cache.get_or_render(key(1)).unwrap()
        ));
    }
}
