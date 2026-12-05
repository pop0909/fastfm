//! 背景載入快取（縮圖、真實圖示、詳細資料欄位共用）：
//! - 只替「這一格看得到的項目」排隊；每格開始時丟掉上一格排隊但還沒開始的請求（捲走就取消）。
//! - 背景執行緒數固定；每條執行緒開始時可做初始化（例如 STA COM）。
//! - 依項目數與位元組數設上限，超過時淘汰最久沒用到的（上一格還看得到的不淘汰）。
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{mpsc, Arc, Condvar, Mutex};

enum Slot<V> {
    Pending,
    Ready(V, usize, u64),
    Failed(u64),
}

type Queue<K> = Arc<(Mutex<Vec<K>>, Condvar)>;
pub type Loader<K, R> = Arc<dyn Fn(&K) -> Option<R> + Send + Sync>;

pub struct AsyncCache<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static, V> {
    map: HashMap<K, Slot<V>>,
    order: VecDeque<K>,
    bytes: usize,
    pub cap_items: usize,
    pub cap_bytes: usize,
    queue: Queue<K>,
    rx: mpsc::Receiver<(K, Option<R>)>,
    tx: mpsc::Sender<(K, Option<R>)>,
    threads: usize,
    started: bool,
    loader: Loader<K, R>,
    init: fn(),
    frame: u64,
    repaint: Option<Arc<dyn Fn() + Send + Sync>>,
    /// 統計：實際載入次數
    pub loads: Arc<std::sync::atomic::AtomicUsize>,
}

fn noop() {}

impl<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static, V> AsyncCache<K, R, V> {
    pub fn new(threads: usize, cap_items: usize, cap_bytes: usize, loader: Loader<K, R>) -> Self {
        let (tx, rx) = mpsc::channel();
        AsyncCache {
            map: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            cap_items,
            cap_bytes,
            queue: Arc::new((Mutex::new(Vec::new()), Condvar::new())),
            rx,
            tx,
            threads,
            started: false,
            loader,
            init: noop,
            frame: 0,
            repaint: None,
            loads: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
    pub fn with_init(mut self, f: fn()) -> Self {
        self.init = f;
        self
    }
    pub fn set_repaint(&mut self, f: Arc<dyn Fn() + Send + Sync>) {
        self.repaint = Some(f);
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        for _ in 0..self.threads {
            let q = self.queue.clone();
            let tx = self.tx.clone();
            let loader = self.loader.clone();
            let init = self.init;
            let rp = self.repaint.clone();
            let loads = self.loads.clone();
            std::thread::spawn(move || {
                init();
                loop {
                    let k = {
                        let (m, cv) = &*q;
                        let mut g = m.lock().unwrap();
                        while g.is_empty() {
                            g = cv.wait(g).unwrap();
                        }
                        g.pop().unwrap()
                    };
                    loads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let r = loader(&k);
                    if tx.send((k, r)).is_err() {
                        return;
                    }
                    if let Some(f) = &rp {
                        f();
                    }
                }
            });
        }
    }

    /// 每格開始：取消沒開始的請求、收下完成的結果（convert 在主執行緒把結果變成 V，並回報大小）
    pub fn begin_frame(&mut self, mut convert: impl FnMut(&K, R) -> Option<(V, usize)>) {
        self.frame += 1;
        let dropped: Vec<K> = std::mem::take(&mut *self.queue.0.lock().unwrap());
        for k in dropped {
            if matches!(self.map.get(&k), Some(Slot::Pending)) {
                self.map.remove(&k);
            }
        }
        while let Ok((k, r)) = self.rx.try_recv() {
            let slot = match r.and_then(|r| convert(&k, r)) {
                Some((v, sz)) => {
                    self.bytes += sz;
                    Slot::Ready(v, sz, self.frame)
                }
                None => Slot::Failed(self.frame),
            };
            if let Some(Slot::Ready(_, old, _)) = self.map.insert(k.clone(), slot) {
                self.bytes -= old;
            }
            self.order.push_back(k);
        }
        self.evict();
    }

    fn evict(&mut self) {
        let mut guard = self.order.len();
        while (self.order.len() > self.cap_items || self.bytes > self.cap_bytes) && guard > 0 {
            guard -= 1;
            let Some(k) = self.order.pop_front() else { break };
            let used_now = match self.map.get(&k) {
                Some(Slot::Ready(_, _, f)) | Some(Slot::Failed(f)) => *f + 1 >= self.frame,
                _ => false,
            };
            if used_now {
                self.order.push_back(k);
                continue;
            }
            if let Some(Slot::Ready(_, sz, _)) = self.map.remove(&k) {
                self.bytes -= sz;
            }
        }
    }

    /// 取得；沒有就排隊（回 None）
    pub fn get(&mut self, k: &K) -> Option<&V> {
        let frame = self.frame;
        match self.map.get_mut(k) {
            None => {
                self.start();
                self.map.insert(k.clone(), Slot::Pending);
                let (m, cv) = &*self.queue;
                m.lock().unwrap().push(k.clone());
                cv.notify_one();
                None
            }
            Some(Slot::Ready(_, _, f)) | Some(Slot::Failed(f)) => {
                *f = frame;
                match self.map.get(k) {
                    Some(Slot::Ready(v, _, _)) => Some(v),
                    _ => None,
                }
            }
            Some(Slot::Pending) => None,
        }
    }

    pub fn is_failed(&self, k: &K) -> bool {
        matches!(self.map.get(k), Some(Slot::Failed(_)))
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.bytes = 0;
        self.queue.0.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn wait_ready(c: &mut AsyncCache<u32, u32, u32>, k: u32) -> Option<u32> {
        for _ in 0..200 {
            c.begin_frame(|_, r| Some((r, 100)));
            if let Some(v) = c.get(&k) {
                return Some(*v);
            }
            if c.is_failed(&k) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn loads_once_and_caches() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let mut c: AsyncCache<u32, u32, u32> = AsyncCache::new(1, 100, 1 << 20, Arc::new(move |k| {
            c2.fetch_add(1, Ordering::SeqCst);
            if *k == 7 { None } else { Some(k * 10) }
        }));
        assert_eq!(c.get(&3), None);
        assert_eq!(wait_ready(&mut c, 3), Some(30));
        for _ in 0..5 {
            c.begin_frame(|_, r| Some((r, 100)));
            assert_eq!(c.get(&3), Some(&30));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "同一個 key 只載入一次");
        assert_eq!(wait_ready(&mut c, 7), None);
        assert!(c.is_failed(&7));
        c.begin_frame(|_, r| Some((r, 100)));
        c.get(&7);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "失敗也記住，不重試");
    }

    #[test]
    fn scrolled_away_requests_are_cancelled() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let gate = Arc::new(Mutex::new(()));
        let g2 = gate.clone();
        let mut c: AsyncCache<u32, u32, u32> = AsyncCache::new(1, 1000, 1 << 30, Arc::new(move |k| {
            let _g = g2.lock().unwrap();
            c2.fetch_add(1, Ordering::SeqCst);
            Some(*k)
        }));
        let lock = gate.lock().unwrap();
        // 第一格：排 50 個（執行緒卡在第一個）
        for k in 0..50 {
            c.get(&k);
        }
        std::thread::sleep(Duration::from_millis(30));
        // 第二格：使用者捲走了，沒再要求 → 排隊中的全部取消
        c.begin_frame(|_, r| Some((r, 1)));
        drop(lock);
        std::thread::sleep(Duration::from_millis(60));
        c.begin_frame(|_, r| Some((r, 1)));
        assert!(calls.load(Ordering::SeqCst) <= 2, "捲走後不應繼續載入：{}", calls.load(Ordering::SeqCst));
        // 被取消的之後再看到會重新排隊
        assert_eq!(wait_ready(&mut c, 40), Some(40));
    }

    #[test]
    fn lru_caps_bytes_and_keeps_visible() {
        let mut c: AsyncCache<u32, u32, u32> = AsyncCache::new(2, 10_000, 1000, Arc::new(|k| Some(*k)));
        for k in 0..30 {
            wait_ready(&mut c, k);
        }
        assert!(c.bytes() <= 1000, "位元組上限：{}", c.bytes());
        // 這一格正在用的 29 不會被淘汰
        c.begin_frame(|_, r| Some((r, 100)));
        assert_eq!(c.get(&29), Some(&29));
        // 每一格都看得到 29（像真的 UI 一樣每格都要求），同時捲動載入新的
        for k in 100..120 {
            for _ in 0..200 {
                c.begin_frame(|_, r| Some((r, 100)));
                assert!(c.get(&29).is_some(), "看得到的項目被淘汰了");
                if c.get(&k).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        c.begin_frame(|_, r| Some((r, 100)));
        assert_eq!(c.get(&29), Some(&29));
        assert!(c.bytes() <= 1100);
    }
}
