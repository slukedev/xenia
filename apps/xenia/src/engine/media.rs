//! Avatar pictures for people, rooms and accounts. The core fetches them (Matrix keeps them in
//! its media cache on disk); they are decoded on a worker thread at the size they show at, kept
//! in memory up to a byte budget, and asked for once however many rows show the same one. A
//! request nobody waits for any more (its rows scrolled away) is dropped.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountInfo, ConversationSummary, Person};

use super::AppStore;
use crate::ui::Avatar;

/// Decoded avatars kept in memory: a few hundred rows' worth at 3x.
const MEMORY_BUDGET: usize = 24 * 1024 * 1024;
/// Avatars that failed this session are not asked for again, up to this many.
const FAILED_LIMIT: usize = 512;
/// Avatar sources larger than this on a side are refused before decoding.
const MAX_SIDE: u32 = 4_096;
const MAX_ALLOC: u64 = 128 * 1024 * 1024;

/// Where an avatar's picture comes from: an address the account's network gave (`mxc://` on
/// Matrix, a JID handle on XMPP), loaded through that account.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AvatarSource {
    pub account: AccountId,
    pub url: String,
}

impl AvatarSource {
    /// `None` without a picture.
    pub fn new(account: &AccountId, url: Option<&str>) -> Option<Self> {
        let url = url?.trim();
        (!url.is_empty()).then(|| Self { account: account.clone(), url: url.to_owned() })
    }

    pub fn of_conversation(summary: &ConversationSummary) -> Option<Self> {
        Self::new(&summary.account_id, summary.avatar_url.as_deref())
    }

    pub fn of_person(account: &AccountId, person: &Person) -> Option<Self> {
        Self::new(account, person.avatar_url.as_deref())
    }

    /// The account's own picture.
    pub fn of_account(account: &AccountInfo) -> Option<Self> {
        Self::new(&account.id, account.avatar_url.as_deref())
    }
}

/// Values kept up to a budget of bytes, the least recently used going first.
pub(crate) struct ByteLru<K, V> {
    budget: usize,
    used: usize,
    tick: u64,
    entries: HashMap<K, (V, usize, u64)>,
}

impl<K: Eq + Hash + Clone, V: Clone> ByteLru<K, V> {
    pub(crate) fn new(budget: usize) -> Self {
        Self { budget, used: 0, tick: 0, entries: HashMap::new() }
    }

    /// The value, now the most recently used.
    pub(crate) fn get(&mut self, key: &K) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        self.entries.get_mut(key).map(|(value, _, used)| {
            *used = tick;
            value.clone()
        })
    }

    /// Keeps `value` of `bytes`, dropping the least recently used until it fits. One larger than
    /// the whole budget is not kept.
    pub(crate) fn insert(&mut self, key: K, value: V, bytes: usize) {
        if let Some((_, old, _)) = self.entries.remove(&key) {
            self.used -= old;
        }
        if bytes > self.budget {
            return;
        }
        while self.used + bytes > self.budget {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, (_, _, t))| *t).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((_, size, _)) = self.entries.remove(&oldest) {
                self.used -= size;
            }
        }
        self.tick += 1;
        self.used += bytes;
        self.entries.insert(key, (value, bytes, self.tick));
    }

    #[cfg(test)]
    fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn used(&self) -> usize {
        self.used
    }
}

/// Who waits for each request in flight, so one key is fetched once.
struct InFlight<K, W> {
    next: u64,
    waiting: HashMap<K, Vec<(u64, W)>>,
}

impl<K: Eq + Hash + Clone, W> Default for InFlight<K, W> {
    fn default() -> Self {
        Self { next: 0, waiting: HashMap::new() }
    }
}

impl<K: Eq + Hash + Clone, W> InFlight<K, W> {
    /// Adds a waiter for `key`: its id, and whether it is the first (the one to start the fetch).
    fn join(&mut self, key: K, waiter: W) -> (u64, bool) {
        self.next += 1;
        let id = self.next;
        let list = self.waiting.entry(key).or_default();
        list.push((id, waiter));
        (id, list.len() == 1)
    }

    /// Takes waiter `id` away. True when nobody waits for `key` any more: its fetch can stop.
    fn leave(&mut self, key: &K, id: u64) -> bool {
        let Some(list) = self.waiting.get_mut(key) else { return false };
        list.retain(|(i, _)| *i != id);
        if list.is_empty() {
            self.waiting.remove(key);
            true
        } else {
            false
        }
    }

    /// The fetch for `key` ended: everyone who waited for it.
    fn finish(&mut self, key: &K) -> Vec<W> {
        self.waiting.remove(key).map(|list| list.into_iter().map(|(_, w)| w).collect()).unwrap_or_default()
    }

    #[cfg(test)]
    fn is_pending(&self, key: &K) -> bool {
        self.waiting.contains_key(key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    source: AvatarSource,
    size_px: u32,
}

struct Avatars {
    memory: ByteLru<Key, ImageSrc>,
    in_flight: InFlight<Key, Signal<Option<ImageSrc>>>,
    tasks: HashMap<Key, Spawned<()>>,
    /// Pictures that couldn't be had: for good when the file didn't decode, until the time
    /// given when it didn't load (the network or the server may come back).
    failed: HashMap<Key, Option<Instant>>,
}

/// How long a picture that didn't load waits before it is asked for again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// Whether a failure noted as `until` still stands.
fn still_failed(until: Option<&Option<Instant>>) -> bool {
    match until {
        None => false,
        Some(None) => true,
        Some(Some(at)) => Instant::now() < *at,
    }
}

thread_local! {
    static AVATARS: RefCell<Avatars> = RefCell::new(Avatars {
        memory: ByteLru::new(MEMORY_BUDGET),
        in_flight: InFlight::default(),
        tasks: HashMap::new(),
        failed: HashMap::new(),
    });
}

fn avatars<R>(f: impl FnOnce(&mut Avatars) -> R) -> R {
    AVATARS.with(|a| f(&mut a.borrow_mut()))
}

/// The pixel side an avatar of `points` is decoded at on this screen.
fn pixel_side(points: f32) -> u32 {
    let scale = untracked(pixel_ratio).clamp(1.0, 4.0);
    ((points * scale).ceil() as u32).clamp(16, 512)
}

impl AppStore {
    /// `source`'s picture at `points`: already there when it is in memory, else once it loads;
    /// `None` meanwhile and when it can't be had. Call while building the avatar: when its owner
    /// goes (the row recycled) it stops waiting, and the load stops when nothing else waits.
    pub fn avatar_picture(&self, source: &AvatarSource, points: f32) -> Signal<Option<ImageSrc>> {
        let key = Key { source: source.clone(), size_px: pixel_side(points) };
        let shown = signal(None);
        let (known, failed) = avatars(|a| (a.memory.get(&key), still_failed(a.failed.get(&key))));
        if let Some(src) = known {
            shown.set(Some(src));
            return shown;
        }
        if failed {
            return shown;
        }
        let (id, first) = avatars(|a| a.in_flight.join(key.clone(), shown));
        let leaving = key.clone();
        cleanup(move || {
            let task = avatars(|a| if a.in_flight.leave(&leaving, id) { a.tasks.remove(&leaving) } else { None });
            if let Some(task) = task {
                task.cancel();
            }
        });
        if first {
            let task = self.fetch_avatar(key.clone());
            avatars(|a| a.tasks.insert(key, task));
        }
        shown
    }

    fn fetch_avatar(&self, key: Key) -> Spawned<()> {
        let (account, url, size_px) = (key.source.account.clone(), key.source.url.clone(), key.size_px);
        let reply = self.call_for(account.clone(), move |m| async move { m.load_avatar(account, url, size_px).await });
        // Under no owner: it belongs to every row waiting for it, and the last one to go
        // cancels it.
        Owner::detached().run(move || {
            spawn(async move {
                // A file that doesn't decode never will; a load that failed may work later.
                let (decoded, retry) = match reply.await {
                    Ok(bytes) => (blocking(move || decode_avatar(&bytes, size_px)).await.ok().flatten(), None),
                    Err(_) => (None, Some(Instant::now() + RETRY_AFTER)),
                };
                let picture = decoded.map(|(w, h, px)| (ImageSrc::rgba(w, h, px), (w * h * 4) as usize));
                let waiters = avatars(|a| {
                    a.tasks.remove(&key);
                    match &picture {
                        Some((src, bytes)) => a.memory.insert(key.clone(), src.clone(), *bytes),
                        None if a.failed.len() < FAILED_LIMIT => {
                            a.failed.insert(key.clone(), retry);
                        }
                        None => {}
                    }
                    a.in_flight.finish(&key)
                });
                if let Some((src, _)) = picture {
                    for waiter in waiters {
                        waiter.try_set(Some(src.clone()));
                    }
                }
            })
        })
    }
}

impl Avatar {
    /// Shows `source`'s picture over the initials once it loads (`ui::Avatar::load_picture`).
    /// Without a source, or outside an app with a store (previews), the initials stay.
    pub fn source(self, source: Option<AvatarSource>) -> Self {
        let (Some(source), Some(store)) = (source, use_context::<AppStore>()) else { return self };
        self.load_picture(move |points| store.avatar_picture(&source, points))
    }
}

/// At most this many images decode at once in the process, so a burst of large ones can't
/// claim several hundred megabytes together.
const DECODES_AT_ONCE: usize = 2;

static DECODING: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());

/// A place among the decodes running at once, held until dropped. Blocks a worker thread, never
/// the UI thread.
pub(crate) struct DecodeSlot(());

impl DecodeSlot {
    pub(crate) fn wait() -> Self {
        let (count, freed) = &DECODING;
        let mut running = count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while *running >= DECODES_AT_ONCE {
            running = freed.wait(running).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *running += 1;
        Self(())
    }
}

impl Drop for DecodeSlot {
    fn drop(&mut self) {
        let (count, freed) = &DECODING;
        let mut running = count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *running = running.saturating_sub(1);
        freed.notify_one();
    }
}

/// Decodes `bytes` and crops it to a square of `side` pixels, as an avatar fills its shape.
/// Within bounds, so a hostile file can't take the memory. Runs on a worker thread.
pub fn decode_avatar(bytes: &[u8], side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let _slot = DecodeSlot::wait();
    let limits = || {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_ALLOC);
        limits
    };
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits());
    let decoded = reader.decode().ok()?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return None;
    }
    let side = side.min(decoded.width().max(decoded.height())).max(1);
    let square = decoded.resize_to_fill(side, side, image::imageops::FilterType::Triangle);
    let rgba = square.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_did_not_load_is_asked_for_again_later() {
        assert!(!still_failed(None));
        // It didn't decode: for good.
        assert!(still_failed(Some(&None)));
        // It didn't load: until its time comes.
        assert!(still_failed(Some(&Some(Instant::now() + RETRY_AFTER))));
        assert!(!still_failed(Some(&Some(Instant::now() - Duration::from_secs(1)))));
    }

    #[test]
    fn decodes_wait_for_a_place() {
        let running = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let most = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let (running, most) = (running.clone(), most.clone());
                std::thread::spawn(move || {
                    let _slot = DecodeSlot::wait();
                    let now = running.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    most.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            let _ = t.join();
        }
        assert!(most.load(std::sync::atomic::Ordering::SeqCst) <= DECODES_AT_ONCE);
    }

    #[test]
    fn the_cache_stays_within_its_budget_dropping_the_least_recent() {
        let mut lru = ByteLru::new(100);
        lru.insert("a", 1, 40);
        lru.insert("b", 2, 40);
        assert_eq!(lru.get(&"a"), Some(1));
        lru.insert("c", 3, 40);
        assert!(lru.used() <= 100);
        assert!(lru.contains(&"a"), "a was used last, so b goes");
        assert!(!lru.contains(&"b"));
        assert!(lru.contains(&"c"));
    }

    #[test]
    fn one_larger_than_the_budget_is_not_kept() {
        let mut lru = ByteLru::new(100);
        lru.insert("a", 1, 60);
        lru.insert("huge", 2, 101);
        assert!(!lru.contains(&"huge"));
        assert!(lru.contains(&"a"));
        assert_eq!(lru.used(), 60);
    }

    #[test]
    fn replacing_a_value_counts_its_bytes_once() {
        let mut lru = ByteLru::new(100);
        lru.insert("a", 1, 60);
        lru.insert("a", 2, 70);
        assert_eq!(lru.used(), 70);
        assert_eq!(lru.len(), 1);
        assert_eq!(lru.get(&"a"), Some(2));
    }

    #[test]
    fn many_inserts_never_pass_the_budget() {
        let mut lru = ByteLru::new(1_000);
        for i in 0..500 {
            lru.insert(i, i, 7 + i % 13);
            assert!(lru.used() <= 1_000);
        }
        assert!(lru.contains(&499));
    }

    #[test]
    fn the_same_key_is_fetched_once_for_every_waiter() {
        let mut flight = InFlight::default();
        let (a, first_a) = flight.join("mxc://x", 'a');
        let (_, first_b) = flight.join("mxc://x", 'b');
        let (_, first_c) = flight.join("mxc://y", 'c');
        assert!(first_a);
        assert!(!first_b, "a second row joins the fetch in flight");
        assert!(first_c);
        assert!(!flight.leave(&"mxc://x", a), "b still waits");
        assert_eq!(flight.finish(&"mxc://x"), vec!['b']);
        assert!(!flight.is_pending(&"mxc://x"));
    }

    #[test]
    fn the_last_waiter_leaving_stops_the_fetch() {
        let mut flight = InFlight::default();
        let (a, _) = flight.join(1, ());
        let (b, _) = flight.join(1, ());
        assert!(!flight.leave(&1, a));
        assert!(flight.leave(&1, b));
        assert!(!flight.is_pending(&1));
        assert!(flight.finish(&1).is_empty(), "a late answer reaches nobody");
        let (_, first) = flight.join(1, ());
        assert!(first, "a row coming back starts again");
    }

    #[test]
    fn a_picture_is_cropped_to_a_square_of_the_size_shown() {
        let mut png = Vec::new();
        let wide = image::RgbaImage::from_pixel(300, 100, image::Rgba([10, 20, 30, 255]));
        wide.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap_or_default();
        let (w, h, px) = decode_avatar(&png, 64).unwrap_or_default();
        assert_eq!((w, h), (64, 64));
        assert_eq!(px.len(), 64 * 64 * 4);
        assert_eq!(&px[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn junk_is_no_picture() {
        assert!(decode_avatar(b"not an image", 64).is_none());
    }
}
