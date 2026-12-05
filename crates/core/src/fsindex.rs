//! 全磁碟檔名索引（類似 Everything）。
//!
//! 記憶體配置（每個節點約 29 位元組 + 名稱本身）：
//! - parent / name_off / first_child / next_sib：u32
//! - flags：u8；size：u64；mtime：u32（unix 秒，0＝未知）
//! - 名稱字串池 pool：`\n名稱\n名稱\n…`，不存完整路徑；路徑需要時沿 parent 組回來
//! - starts / owner：字串池裡每個名稱的起點與所屬節點（改名或刪除時舊名稱標成無主）
//!
//! 搜尋直接把整個字串池切成多塊平行跑正規表示式（multi-line，^ $ 就是檔名的頭尾），
//! 找到的位置用二分搜尋換回節點，再做範圍（子樹）與大小／日期／類型篩選。
use crate::filter::EntryFilter;
use crate::listing::Entry;
use crate::search::{MatchMode, SearchQuery};
use crate::walk::{self, norm_key, RawEnt, WalkOpts};
use rayon::prelude::*;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

pub const NONE: u32 = u32::MAX;
const F_DIR: u8 = 1;
const F_HIDDEN: u8 = 2;
const F_LINK: u8 = 4;
const F_DEAD: u8 = 8;
/// 只有名稱（MFT 快速建立階段），大小與日期未知
const F_NOMETA: u8 = 16;
const F_ROOT: u8 = 32;
const MAGIC: &[u8; 8] = b"FFIDX003";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RootInfo {
    pub path: PathBuf,
    pub node: u32,
    /// NTFS USN Journal 代號與下一個 USN（0 = 沒用 USN）
    pub journal: u64,
    pub usn: i64,
    /// 建立時間（unix 秒）
    pub built_at: i64,
}

#[derive(Default)]
pub struct Index {
    pub roots: Vec<RootInfo>,
    parent: Vec<u32>,
    name_off: Vec<u32>,
    flags: Vec<u8>,
    size: Vec<u64>,
    mtime: Vec<u32>,
    first_child: Vec<u32>,
    next_sib: Vec<u32>,
    pool: Vec<u8>,
    starts: Vec<u32>,
    owner: Vec<u32>,
    live: usize,
    dead_names: usize,
}

fn enc_time(t: i64) -> u32 {
    if t <= 0 {
        0
    } else {
        t.min(u32::MAX as i64) as u32
    }
}
fn dec_time(t: u32) -> i64 {
    if t == 0 {
        i64::MIN
    } else {
        t as i64
    }
}
fn raw_flags(r: &RawEnt) -> u8 {
    (if r.is_dir { F_DIR } else { 0 }) | (if r.hidden { F_HIDDEN } else { 0 }) | (if r.reparse { F_LINK } else { 0 })
}

/// 名稱比較：Windows 不分大小寫。
fn name_eq(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(b)
        } else {
            a.to_lowercase() == b.to_lowercase()
        }
    } else {
        a == b
    }
}

/// 一個資料夾的列舉結果（走訪時收集，之後一次併入索引）。
pub struct DirRec {
    token: u32,
    names: Vec<u8>,
    ents: Vec<(u8, u64, u32, u32)>,
}

pub struct Walked {
    recs: Vec<DirRec>,
    pub items: usize,
    pub dirs: u64,
    pub errors: u64,
}

/// 平行走訪 root，收集所有項目（不持有索引的鎖）。
pub fn collect(root: &Path, opts: &WalkOpts) -> Walked {
    let out: Mutex<Vec<DirRec>> = Mutex::new(Vec::new());
    let (dirs, errors) = walk::par_walk(root, opts, |_, token, ents, toks| {
        let mut names = Vec::with_capacity(ents.iter().map(|e| e.name.len() + 1).sum());
        let mut v = Vec::with_capacity(ents.len());
        for (e, &t) in ents.iter().zip(toks) {
            names.extend(e.name.bytes().map(|b| if b == b'\n' { b'?' } else { b }));
            names.push(b'\n');
            v.push((raw_flags(e), e.size, enc_time(e.mtime), t));
        }
        out.lock().unwrap().push(DirRec { token, names, ents: v });
    });
    let recs = out.into_inner().unwrap();
    let items = recs.iter().map(|r| r.ents.len()).sum();
    Walked { recs, items, dirs, errors }
}

pub struct SearchOut {
    pub ents: Vec<Entry>,
    /// 符合的總數（ents 最多 limit 筆）
    pub total: usize,
    /// 索引內的項目數
    pub scanned: usize,
    pub elapsed: Duration,
}

/// 增量變更（由路徑事件產生；走訪在鎖外完成）。
pub enum Change {
    /// 新增或更新：raw 為該路徑目前狀態；新資料夾附上整個子樹
    Upsert { path: PathBuf, raw: RawEnt, sub: Option<Walked> },
    Remove(PathBuf),
}

impl Index {
    pub fn new() -> Index {
        Index { pool: vec![b'\n'], ..Default::default() }
    }
    /// 索引內（存活）的項目數，不含根節點。
    pub fn len(&self) -> usize {
        self.live.saturating_sub(self.roots.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn memory_bytes(&self) -> usize {
        self.parent.capacity() * 4
            + self.name_off.capacity() * 4
            + self.flags.capacity()
            + self.size.capacity() * 8
            + self.mtime.capacity() * 4
            + self.first_child.capacity() * 4
            + self.next_sib.capacity() * 4
            + self.pool.capacity()
            + self.starts.capacity() * 4
            + self.owner.capacity() * 4
    }
    pub fn has_root(&self, p: &Path) -> bool {
        let k = norm_key(p);
        self.roots.iter().any(|r| norm_key(&r.path) == k)
    }
    /// 是否有名稱以外的資訊（MFT 快速階段為 false）
    pub fn has_meta(&self) -> bool {
        !self.flags.iter().take(1000).any(|f| f & F_NOMETA != 0)
    }

    fn push_node(&mut self, parent: u32, name: &[u8], flags: u8, size: u64, mtime: u32) -> u32 {
        let id = self.parent.len() as u32;
        let off = self.pool.len() as u32;
        self.pool.extend_from_slice(name);
        self.pool.push(b'\n');
        self.starts.push(off);
        self.owner.push(id);
        self.name_off.push(off);
        self.parent.push(parent);
        self.flags.push(flags);
        self.size.push(size);
        self.mtime.push(mtime);
        self.first_child.push(NONE);
        if parent != NONE {
            let p = parent as usize;
            self.next_sib.push(self.first_child[p]);
            self.first_child[p] = id;
        } else {
            self.next_sib.push(NONE);
        }
        self.live += 1;
        id
    }

    pub fn add_root(&mut self, path: &Path) -> u32 {
        let s = path.to_string_lossy();
        let name = s.trim_end_matches(['\\', '/']);
        let mt = std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).map(crate::util::unix_secs).unwrap_or(i64::MIN);
        let id = self.push_node(NONE, if name.is_empty() { b"/" } else { name.as_bytes() }, F_DIR | F_ROOT, 0, enc_time(mt));
        self.roots.push(RootInfo { path: path.to_path_buf(), node: id, built_at: crate::util::unix_secs(std::time::SystemTime::now()), ..Default::default() });
        id
    }

    pub fn name(&self, id: u32) -> &str {
        let s = self.name_off[id as usize] as usize;
        let e = memchr::memchr(b'\n', &self.pool[s..]).map(|x| s + x).unwrap_or(self.pool.len());
        std::str::from_utf8(&self.pool[s..e]).unwrap_or("")
    }
    pub fn is_dir(&self, id: u32) -> bool {
        self.flags[id as usize] & F_DIR != 0
    }
    fn alive(&self, id: u32) -> bool {
        self.flags[id as usize] & F_DEAD == 0
    }

    pub fn path_of(&self, id: u32) -> PathBuf {
        let mut chain = Vec::with_capacity(16);
        let mut c = id;
        while c != NONE && self.flags[c as usize] & F_ROOT == 0 {
            chain.push(c);
            c = self.parent[c as usize];
        }
        let mut p = self.roots.iter().find(|r| r.node == c).map(|r| r.path.clone()).unwrap_or_default();
        for &n in chain.iter().rev() {
            p.push(self.name(n));
        }
        p
    }

    fn children(&self, dir: u32) -> impl Iterator<Item = u32> + '_ {
        let mut c = self.first_child[dir as usize];
        std::iter::from_fn(move || {
            while c != NONE {
                let x = c;
                c = self.next_sib[x as usize];
                if self.alive(x) {
                    return Some(x);
                }
            }
            None
        })
    }

    pub fn find_child(&self, dir: u32, name: &str) -> Option<u32> {
        self.children(dir).find(|&c| name_eq(self.name(c), name))
    }

    /// 路徑 → 節點（Windows 不分大小寫）。
    pub fn lookup(&self, path: &Path) -> Option<u32> {
        let k = norm_key(path);
        let sep = if cfg!(windows) { '\\' } else { '/' };
        let mut best: Option<(&RootInfo, usize)> = None;
        for r in &self.roots {
            let rk = norm_key(&r.path);
            let ok = k == rk || (k.starts_with(&rk) && k[rk.len()..].starts_with(sep));
            if ok && best.map(|(_, l)| rk.len() > l).unwrap_or(true) {
                best = Some((r, rk.len()));
            }
        }
        let (r, l) = best?;
        let mut cur = r.node;
        for comp in k[l..].split(sep).filter(|c| !c.is_empty()) {
            cur = self.find_child(cur, comp)?;
        }
        Some(cur)
    }

    fn entry_of(&self, id: u32) -> Option<usize> {
        self.starts.binary_search(&self.name_off[id as usize]).ok()
    }

    fn unlink(&mut self, id: u32) {
        let p = self.parent[id as usize];
        if p == NONE {
            return;
        }
        let mut c = self.first_child[p as usize];
        if c == id {
            self.first_child[p as usize] = self.next_sib[id as usize];
            return;
        }
        while c != NONE {
            let n = self.next_sib[c as usize];
            if n == id {
                self.next_sib[c as usize] = self.next_sib[id as usize];
                return;
            }
            c = n;
        }
    }

    /// 刪除節點與整個子樹；回傳刪除數。
    pub fn remove_subtree(&mut self, id: u32) -> usize {
        if !self.alive(id) || self.flags[id as usize] & F_ROOT != 0 {
            return 0;
        }
        self.unlink(id);
        let mut stack = vec![id];
        let mut n = 0;
        while let Some(x) = stack.pop() {
            if !self.alive(x) {
                continue;
            }
            self.flags[x as usize] |= F_DEAD;
            if let Some(e) = self.entry_of(x) {
                self.owner[e] = NONE;
            }
            self.live -= 1;
            self.dead_names += 1;
            n += 1;
            let mut c = self.first_child[x as usize];
            while c != NONE {
                stack.push(c);
                c = self.next_sib[c as usize];
            }
        }
        n
    }

    fn set_meta(&mut self, id: u32, r: &RawEnt) {
        let i = id as usize;
        self.flags[i] = (self.flags[i] & (F_ROOT | F_DEAD)) | raw_flags(r);
        self.size[i] = r.size;
        self.mtime[i] = enc_time(r.mtime);
    }

    /// 把走訪結果併到 parent 底下（BFS，父節點一定比子節點先建立）。
    pub fn apply_walk(&mut self, parent: u32, w: Walked) {
        let max_tok = w.recs.iter().map(|r| r.token).max().unwrap_or(0) as usize;
        let mut by_tok: Vec<Option<DirRec>> = (0..=max_tok).map(|_| None).collect();
        for r in w.recs {
            let t = r.token as usize;
            by_tok[t] = Some(r);
        }
        self.reserve(w.items, 0);
        let mut q = std::collections::VecDeque::new();
        q.push_back((0u32, parent));
        while let Some((tok, node)) = q.pop_front() {
            let Some(r) = by_tok.get_mut(tok as usize).and_then(|x| x.take()) else { continue };
            let mut s = 0;
            for &(fl, sz, mt, ct) in &r.ents {
                let e = memchr::memchr(b'\n', &r.names[s..]).map(|x| s + x).unwrap_or(r.names.len());
                let id = self.push_node(node, &r.names[s..e], fl, sz, mt);
                s = e + 1;
                if ct != NONE {
                    q.push_back((ct, id));
                }
            }
        }
    }

    fn reserve(&mut self, n: usize, names: usize) {
        self.parent.reserve(n);
        self.name_off.reserve(n);
        self.flags.reserve(n);
        self.size.reserve(n);
        self.mtime.reserve(n);
        self.first_child.reserve(n);
        self.next_sib.reserve(n);
        self.starts.reserve(n);
        self.owner.reserve(n);
        self.pool.reserve(names.max(n * 16));
    }

    /// 建立數個根目錄的索引。progress(根目錄) 在開始每個根目錄時呼叫。
    pub fn build(roots: &[PathBuf], opts: &WalkOpts, progress: &dyn Fn(&Path)) -> Index {
        let mut idx = Index::new();
        for r in roots {
            if opts.cancel.load(Ordering::Relaxed) {
                break;
            }
            progress(r);
            let w = collect(r, opts);
            let id = idx.add_root(r);
            idx.apply_walk(id, w);
        }
        idx
    }

    // ───────────── 搜尋 ─────────────

    fn pool_regex(q: &SearchQuery) -> Result<(regex::bytes::Regex, Option<regex::Regex>), String> {
        let p = q.pattern.trim();
        let ci = !q.case_sensitive;
        let (pat, verify) = match q.mode {
            MatchMode::Regex => {
                let v = regex::RegexBuilder::new(p).case_insensitive(ci).build().map_err(|e| e.to_string())?;
                (p.to_string(), Some(v))
            }
            MatchMode::Substring if p.contains('*') || p.contains('?') => {
                let mut re = String::from("^");
                for c in p.chars() {
                    match c {
                        '*' => re.push_str(".*"),
                        '?' => re.push('.'),
                        c => re.push_str(&regex::escape(&c.to_string())),
                    }
                }
                re.push('$');
                (re, None)
            }
            MatchMode::Substring => (regex::escape(p), None),
        };
        let re = regex::bytes::RegexBuilder::new(&pat)
            .case_insensitive(ci)
            .multi_line(true)
            .unicode(true)
            .size_limit(64 << 20)
            .build()
            .map_err(|e| e.to_string())?;
        Ok((re, verify))
    }

    /// 字串池平行掃描，回傳名稱符合的節點。
    fn scan_pool(&self, re: &regex::bytes::Regex, verify: Option<&regex::Regex>, cancel: &AtomicBool) -> Vec<u32> {
        let pool = &self.pool;
        let n = pool.len();
        let k = (rayon::current_num_threads() * 4).max(1);
        let mut bounds = vec![0usize];
        for i in 1..k {
            let b = n * i / k;
            let b = memchr::memchr(b'\n', &pool[b..]).map(|x| b + x + 1).unwrap_or(n);
            if b > *bounds.last().unwrap() && b < n {
                bounds.push(b);
            }
        }
        bounds.push(n);
        let chunks: Vec<(usize, usize)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
        chunks
            .par_iter()
            .flat_map_iter(|&(a, b)| {
                let hay = &pool[..b];
                let mut pos = a;
                let mut out = Vec::new();
                while pos < b {
                    if out.len() % 4096 == 4095 && cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(m) = re.find_at(hay, pos) else { break };
                    let o = m.start();
                    let ei = self.starts.partition_point(|&s| s as usize <= o).saturating_sub(1);
                    let s = self.starts.get(ei).copied().unwrap_or(0) as usize;
                    let end = memchr::memchr(b'\n', &pool[s..]).map(|x| s + x).unwrap_or(n);
                    let id = self.owner.get(ei).copied().unwrap_or(NONE);
                    if id != NONE && self.flags[id as usize] & F_ROOT == 0 {
                        let ok = verify.map(|v| std::str::from_utf8(&pool[s..end]).map(|nm| v.is_match(nm)).unwrap_or(false)).unwrap_or(true);
                        if ok {
                            out.push(id);
                        }
                    }
                    pos = end.max(o) + 1;
                }
                out
            })
            .collect()
    }

    fn in_scope(&self, id: u32, scope: u32) -> bool {
        let mut c = self.parent[id as usize];
        while c != NONE {
            if c == scope {
                return true;
            }
            c = self.parent[c as usize];
        }
        false
    }

    fn filter_ok(&self, id: u32, f: &EntryFilter) -> bool {
        if f.is_empty() {
            return true;
        }
        let i = id as usize;
        let fl = self.flags[i];
        if fl & F_NOMETA != 0 && (f.min_size.is_some() || f.max_size.is_some() || f.after.is_some() || f.before.is_some()) {
            return false;
        }
        f.matches_parts(self.name(id), fl & F_DIR != 0, self.size[i], dec_time(self.mtime[i]))
    }

    pub fn entry(&self, id: u32) -> Entry {
        let i = id as usize;
        let fl = self.flags[i];
        Entry {
            path: self.path_of(id).into_boxed_path(),
            is_dir: fl & F_DIR != 0,
            size: self.size[i],
            modified: dec_time(self.mtime[i]),
            hidden: fl & F_HIDDEN != 0,
        }
    }

    /// 搜尋名稱。scope 為 None 或空路徑＝全部索引；不在索引範圍內回 Err。
    pub fn search(&self, q: &SearchQuery, scope: Option<&Path>, filter: &EntryFilter, limit: usize, cancel: &AtomicBool) -> Result<SearchOut, String> {
        self.search_impl(q, scope, filter, limit, cancel, false)
    }

    /// 範圍內所有檔案（內容搜尋用，取代逐層走訪）。
    pub fn list_files(&self, scope: Option<&Path>, filter: &EntryFilter, limit: usize, cancel: &AtomicBool) -> Result<SearchOut, String> {
        let q = SearchQuery { pattern: String::new(), mode: MatchMode::Substring, case_sensitive: false };
        self.search_impl(&q, scope, filter, limit, cancel, true)
    }

    fn search_impl(&self, q: &SearchQuery, scope: Option<&Path>, filter: &EntryFilter, limit: usize, cancel: &AtomicBool, files_only: bool) -> Result<SearchOut, String> {
        let t0 = Instant::now();
        let scope_id = match scope {
            Some(p) if !p.as_os_str().is_empty() => Some(self.lookup(p).ok_or_else(|| "這個位置不在索引範圍內".to_string())?),
            _ => None,
        };
        let cands: Vec<u32> = if q.pattern.trim().is_empty() {
            (0..self.parent.len() as u32).into_par_iter().filter(|&i| self.flags[i as usize] & (F_DEAD | F_ROOT) == 0).collect()
        } else {
            let (re, verify) = Self::pool_regex(q)?;
            self.scan_pool(&re, verify.as_ref(), cancel)
        };
        let mut hits: Vec<u32> = cands
            .into_par_iter()
            .filter(|&id| {
                (!files_only || !self.is_dir(id)) && scope_id.map(|s| self.in_scope(id, s)).unwrap_or(true) && self.filter_ok(id, filter)
            })
            .collect();
        let total = hits.len();
        hits.truncate(limit);
        let ents: Vec<Entry> = hits.par_iter().map(|&id| self.entry(id)).collect();
        Ok(SearchOut { ents, total, scanned: self.len(), elapsed: t0.elapsed() })
    }

    // ───────────── 增量更新 ─────────────

    /// 依路徑目前狀態產生變更（在鎖外呼叫：只讀鎖檢查、走訪不持有鎖）。
    pub fn plan(lock: &RwLock<Index>, path: &Path, opts: &WalkOpts) -> Option<Change> {
        if opts.is_excluded(path) {
            return None;
        }
        match walk::stat_raw(path) {
            Some(raw) => {
                let known = lock.read().ok()?.lookup(path).is_some();
                let sub = if raw.is_dir && !raw.reparse && !known { Some(collect(path, opts)) } else { None };
                Some(Change::Upsert { path: path.to_path_buf(), raw, sub })
            }
            None => Some(Change::Remove(path.to_path_buf())),
        }
    }

    /// 套用變更；回傳是否有改到東西。
    pub fn apply(&mut self, ch: Change) -> bool {
        match ch {
            Change::Remove(p) => match self.lookup(&p) {
                Some(id) => self.remove_subtree(id) > 0,
                None => false,
            },
            Change::Upsert { path, raw, sub } => {
                let Some(parent) = path.parent() else { return false };
                let Some(pid) = self.lookup(parent) else { return false };
                if !self.is_dir(pid) {
                    return false;
                }
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if let Some(id) = self.find_child(pid, &name) {
                    let was_dir = self.is_dir(id);
                    let actual = self.name(id) != name;
                    if was_dir == raw.is_dir && !actual {
                        self.set_meta(id, &raw);
                        if let Some(w) = sub {
                            // 資料夾原本就在：子樹以各自的事件為準，但若目前是空的就補上
                            if self.first_child[id as usize] == NONE {
                                self.apply_walk(id, w);
                            }
                        }
                        return true;
                    }
                    // 類型改變或大小寫不同的改名：重建
                    self.remove_subtree(id);
                }
                let nm: Vec<u8> = name.bytes().map(|b| if b == b'\n' { b'?' } else { b }).collect();
                let id = self.push_node(pid, &nm, raw_flags(&raw), raw.size, enc_time(raw.mtime));
                if let Some(w) = sub {
                    self.apply_walk(id, w);
                }
                true
            }
        }
    }

    /// 一次處理多個變動路徑（父資料夾先處理）；回傳實際變更數。
    pub fn refresh_paths(lock: &RwLock<Index>, paths: &[PathBuf], opts: &WalkOpts) -> usize {
        let mut v: Vec<&PathBuf> = paths.iter().collect();
        v.sort_by_key(|p| p.as_os_str().len());
        v.dedup();
        let mut n = 0;
        for p in v {
            if let Some(ch) = Self::plan(lock, p, opts) {
                if let Ok(mut g) = lock.write() {
                    if g.apply(ch) {
                        n += 1;
                    }
                }
            }
        }
        if let Ok(mut g) = lock.write() {
            g.maybe_compact();
        }
        n
    }

    /// 比對每個資料夾的修改時間，補上離線期間（或監看緩衝溢位時）的變動。
    /// NTFS 在資料夾內新增／刪除／改名時會更新資料夾的修改時間；只改檔案內容不會，所以檔案大小可能稍舊。
    pub fn reconcile(lock: &RwLock<Index>, opts: &WalkOpts) -> usize {
        let dirs: Vec<(u32, PathBuf, u32)> = {
            let Ok(g) = lock.read() else { return 0 };
            (0..g.parent.len() as u32)
                .filter(|&i| g.flags[i as usize] & (F_DIR | F_DEAD | F_LINK) == F_DIR)
                .map(|i| (i, g.path_of(i), g.mtime[i as usize]))
                .collect()
        };
        let pool = rayon::ThreadPoolBuilder::new().num_threads(opts.threads.max(1)).build();
        let check = || -> Vec<PathBuf> {
            dirs.par_iter()
                .filter(|(_, p, mt)| {
                    if opts.cancel.load(Ordering::Relaxed) {
                        return false;
                    }
                    match std::fs::metadata(p).and_then(|m| m.modified()) {
                        Ok(t) => enc_time(crate::util::unix_secs(t)) != *mt,
                        Err(_) => true,
                    }
                })
                .map(|(_, p, _)| p.clone())
                .collect()
        };
        let changed = match &pool {
            Ok(pl) => pl.install(check),
            Err(_) => check(),
        };
        let mut n = 0;
        for d in &changed {
            if opts.cancel.load(Ordering::Relaxed) {
                break;
            }
            n += Self::resync_dir(lock, d, opts);
        }
        n
    }

    /// 重新列舉一個資料夾（不遞迴），把差異套用到索引。
    pub fn resync_dir(lock: &RwLock<Index>, dir: &Path, opts: &WalkOpts) -> usize {
        let Some(raw_dir) = walk::stat_raw(dir) else {
            return Self::refresh_paths(lock, &[dir.to_path_buf()], opts);
        };
        let Ok(list) = walk::read_dir_fast(dir) else { return 0 };
        let (known, missing): (Vec<String>, Vec<PathBuf>) = {
            let Ok(g) = lock.read() else { return 0 };
            let Some(id) = g.lookup(dir) else { return 0 };
            let names: Vec<String> = g.children(id).map(|c| g.name(c).to_string()).collect();
            let missing = names.iter().filter(|n| !list.iter().any(|e| name_eq(&e.name, n))).map(|n| dir.join(n)).collect();
            (names, missing)
        };
        let mut n = 0;
        let mut changes: Vec<Change> = missing.into_iter().map(Change::Remove).collect();
        for e in list {
            let p = dir.join(&e.name);
            if opts.is_excluded(&p) {
                continue;
            }
            let is_new = !known.iter().any(|k| name_eq(k, &e.name));
            let sub = if is_new && e.is_dir && !e.reparse { Some(collect(&p, opts)) } else { None };
            changes.push(Change::Upsert { path: p, raw: e, sub });
        }
        if let Ok(mut g) = lock.write() {
            for c in changes {
                if g.apply(c) {
                    n += 1;
                }
            }
            if let Some(id) = g.lookup(dir) {
                g.set_meta(id, &raw_dir);
            }
            g.maybe_compact();
        }
        n
    }

    /// 刪除或改名累積的廢名稱超過四分之一時重整字串池。
    fn maybe_compact(&mut self) {
        if self.dead_names > 4096 && self.dead_names * 4 > self.starts.len() {
            let mut buf = Vec::new();
            if self.write_to(&mut buf).is_ok() {
                if let Ok(mut x) = Index::read_from(&buf) {
                    std::mem::swap(self, &mut x);
                }
            }
        }
    }

    // ───────────── 存檔／載入 ─────────────

    /// 緊湊格式：每個節點 flags(1) + varint(與父節點的距離) + varint(大小) + 修改時間(4)，最後接名稱字串池。
    pub fn write_to(&self, w: &mut dyn Write) -> std::io::Result<()> {
        let n = self.parent.len();
        let mut map = vec![NONE; n];
        let mut cnt = 0u32;
        let mut pool_len = 1u64;
        for i in 0..n {
            if self.flags[i] & F_DEAD == 0 && (self.parent[i] == NONE || map[self.parent[i] as usize] != NONE) {
                map[i] = cnt;
                cnt += 1;
                pool_len += self.name(i as u32).len() as u64 + 1;
            }
        }
        w.write_all(MAGIC)?;
        let roots: Vec<&RootInfo> = self.roots.iter().filter(|r| map[r.node as usize] != NONE).collect();
        w.write_all(&(roots.len() as u32).to_le_bytes())?;
        for r in roots {
            let s = r.path.to_string_lossy();
            w.write_all(&(s.len() as u32).to_le_bytes())?;
            w.write_all(s.as_bytes())?;
            w.write_all(&map[r.node as usize].to_le_bytes())?;
            w.write_all(&r.journal.to_le_bytes())?;
            w.write_all(&r.usn.to_le_bytes())?;
            w.write_all(&r.built_at.to_le_bytes())?;
        }
        w.write_all(&(cnt as u64).to_le_bytes())?;
        let mut buf = Vec::with_capacity(1 << 20);
        for i in 0..n {
            let ni = map[i];
            if ni == NONE {
                continue;
            }
            buf.push(self.flags[i] & !F_DEAD);
            let p = self.parent[i];
            put_varint(&mut buf, if p == NONE { 0 } else { (ni - map[p as usize]) as u64 });
            put_varint(&mut buf, self.size[i]);
            buf.extend_from_slice(&self.mtime[i].to_le_bytes());
            if buf.len() > (1 << 20) - 32 {
                w.write_all(&buf)?;
                buf.clear();
            }
        }
        w.write_all(&buf)?;
        buf.clear();
        w.write_all(&pool_len.to_le_bytes())?;
        buf.push(b'\n');
        for i in 0..n {
            if map[i] != NONE {
                buf.extend_from_slice(self.name(i as u32).as_bytes());
                buf.push(b'\n');
                if buf.len() > 1 << 20 {
                    w.write_all(&buf)?;
                    buf.clear();
                }
            }
        }
        w.write_all(&buf)
    }

    pub fn read_from(d: &[u8]) -> Result<Index, String> {
        let mut r = Rd { d, p: 0 };
        if r.take(8)? != MAGIC {
            return Err("索引檔版本不符".into());
        }
        let nroots = r.u32()? as usize;
        let mut roots = Vec::with_capacity(nroots);
        for _ in 0..nroots {
            let l = r.u32()? as usize;
            let path = PathBuf::from(String::from_utf8_lossy(r.take(l)?).into_owned());
            roots.push(RootInfo { path, node: r.u32()?, journal: r.u64()?, usn: r.u64()? as i64, built_at: r.u64()? as i64 });
        }
        let n = r.u64()? as usize;
        if n > d.len() {
            return Err("索引檔損壞".into());
        }
        let mut idx = Index { roots, ..Default::default() };
        idx.parent.reserve_exact(n);
        idx.flags.reserve_exact(n);
        idx.size.reserve_exact(n);
        idx.mtime.reserve_exact(n);
        for i in 0..n {
            let fl = r.u8()?;
            let dp = r.varint()?;
            let sz = r.varint()?;
            let mt = r.u32()?;
            idx.flags.push(fl);
            idx.parent.push(if dp == 0 { NONE } else { (i as u64).checked_sub(dp).ok_or("索引檔損壞")? as u32 });
            idx.size.push(sz);
            idx.mtime.push(mt);
        }
        let pl = r.u64()? as usize;
        idx.pool = r.take(pl)?.to_vec();
        if idx.pool.first() != Some(&b'\n') {
            return Err("索引檔損壞".into());
        }
        idx.starts.reserve_exact(n);
        for p in memchr::memchr_iter(b'\n', &idx.pool) {
            if p + 1 < idx.pool.len() {
                idx.starts.push(p as u32 + 1);
            }
        }
        if idx.starts.len() != n {
            return Err("索引檔損壞（名稱數不符）".into());
        }
        idx.name_off = idx.starts.clone();
        idx.owner = (0..n as u32).collect();
        idx.first_child = vec![NONE; n];
        idx.next_sib = vec![NONE; n];
        for i in (0..n).rev() {
            let p = idx.parent[i];
            if p != NONE {
                idx.next_sib[i] = idx.first_child[p as usize];
                idx.first_child[p as usize] = i as u32;
            }
        }
        idx.live = n;
        Ok(idx)
    }

    /// 存檔（先寫暫存檔再改名）；回傳檔案大小。
    pub fn save(&self, file: &Path) -> std::io::Result<u64> {
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = file.with_extension("tmp");
        {
            let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
            self.write_to(&mut w)?;
            w.flush()?;
        }
        std::fs::rename(&tmp, file)?;
        Ok(std::fs::metadata(file)?.len())
    }

    pub fn load(file: &Path) -> Result<Index, String> {
        let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
        let mut d = Vec::with_capacity(f.metadata().map(|m| m.len() as usize).unwrap_or(0));
        f.read_to_end(&mut d).map_err(|e| e.to_string())?;
        Self::read_from(&d)
    }

    /// 索引檔位置：%LOCALAPPDATA%\fastfm\index\files.idx（可用 FASTFM_INDEX_DIR 覆寫）。
    pub fn default_file() -> PathBuf {
        if let Some(d) = std::env::var_os("FASTFM_INDEX_DIR") {
            return PathBuf::from(d).join("files.idx");
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
            .unwrap_or_else(std::env::temp_dir);
        base.join("fastfm").join("index").join("files.idx")
    }

    /// 以 MFT 列舉結果建立（只有名稱與屬性）。recs：(檔案參照號, 父參照號, 名稱, 屬性)。
    pub fn add_root_from_mft(&mut self, root: &Path, root_frn: u64, recs: Vec<(u64, u64, String, u32)>, excludes: &[String]) {
        let rid = self.add_root(root);
        let mut order: Vec<u32> = (0..recs.len() as u32).collect();
        order.sort_unstable_by_key(|&i| recs[i as usize].1);
        let kids = |frn: u64| -> &[u32] {
            let a = order.partition_point(|&i| recs[i as usize].1 < frn);
            let b = order.partition_point(|&i| recs[i as usize].1 <= frn);
            &order[a..b]
        };
        self.reserve(recs.len(), 0);
        let mut q = std::collections::VecDeque::new();
        q.push_back((root_frn, rid, root.to_path_buf()));
        while let Some((frn, node, path)) = q.pop_front() {
            for &i in kids(frn) {
                let (f, _, ref name, attrs) = recs[i as usize];
                if f == frn {
                    continue;
                }
                let is_dir = attrs & 0x10 != 0;
                let reparse = attrs & 0x400 != 0;
                let fl = (if is_dir { F_DIR } else { 0 }) | (if attrs & 2 != 0 { F_HIDDEN } else { 0 }) | (if reparse { F_LINK } else { 0 }) | F_NOMETA;
                let child_path = path.join(name);
                if is_dir && !excludes.is_empty() && excludes.contains(&norm_key(&child_path)) {
                    continue;
                }
                let nm: Vec<u8> = name.bytes().map(|b| if b == b'\n' { b'?' } else { b }).collect();
                let id = self.push_node(node, &nm, fl, 0, 0);
                if is_dir && !reparse {
                    q.push_back((f, id, child_path));
                }
            }
        }
    }

    pub fn root_info_mut(&mut self, root: &Path) -> Option<&mut RootInfo> {
        let k = norm_key(root);
        self.roots.iter_mut().find(|r| norm_key(&r.path) == k)
    }
}

fn put_varint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push((v as u8) | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}

struct Rd<'a> {
    d: &'a [u8],
    p: usize,
}
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.p + n > self.d.len() {
            return Err("索引檔被截斷".into());
        }
        let s = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        let mut s = 0;
        loop {
            let b = self.u8()?;
            v |= ((b & 0x7f) as u64) << s;
            if b < 0x80 {
                return Ok(v);
            }
            s += 7;
            if s > 63 {
                return Err("索引檔損壞".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    struct T {
        _d: tempfile::TempDir,
        r: PathBuf,
        k: AtomicBool,
        c: AtomicU64,
        ex: Vec<String>,
    }
    impl T {
        fn new() -> T {
            let d = tempfile::tempdir().unwrap();
            let r = d.path().to_path_buf();
            T { _d: d, r, k: AtomicBool::new(false), c: AtomicU64::new(0), ex: vec![] }
        }
        fn opts(&self) -> WalkOpts<'_> {
            WalkOpts { excludes: &self.ex, cancel: &self.k, counter: &self.c, threads: 4, meta: true }
        }
        fn mk(&self, rel: &str, data: &str) {
            let p = self.r.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
        }
        fn build(&self) -> Index {
            Index::build(&[self.r.clone()], &self.opts(), &|_| {})
        }
    }
    fn q(p: &str) -> SearchQuery {
        SearchQuery { pattern: p.into(), mode: MatchMode::Substring, case_sensitive: false }
    }
    fn names(i: &Index, p: &str, scope: Option<&Path>) -> Vec<String> {
        let mut v: Vec<String> = i.search(&q(p), scope, &EntryFilter::default(), 1000, &AtomicBool::new(false)).unwrap().ents.iter().map(|e| e.name().into_owned()).collect();
        v.sort();
        v
    }
    fn sample(t: &T) {
        t.mk("專案/src/main.rs", "fn main(){}");
        t.mk("專案/README.md", "hi");
        t.mk("文件/吳家族譜.docx", "x");
        t.mk("文件/Report.TXT", "12345");
        t.mk("文件/report2.md", "");
        t.mk("文件/舊/MAIN.RS.bak", "");
        t.mk("相片/IMG_0001.JPG", &"x".repeat(5000));
        for i in 0..300 {
            t.mk(&format!("logs/f{}.log", i), "");
        }
    }

    #[test]
    fn build_search_chinese_case_wildcard_regex_scope() {
        let t = T::new();
        sample(&t);
        let i = t.build();
        assert_eq!(i.len(), 300 + 7 + 6); // 檔案 + 資料夾（專案 src 文件 舊 相片 logs）
        assert_eq!(names(&i, "吳", None), vec!["吳家族譜.docx"]);
        assert_eq!(names(&i, "家族", None), vec!["吳家族譜.docx"]);
        assert_eq!(names(&i, "REPORT", None), vec!["Report.TXT", "report2.md"]);
        assert_eq!(names(&i, "main.rs", None), vec!["MAIN.RS.bak", "main.rs"]);
        // 萬用字元是完整比對
        assert_eq!(names(&i, "*.rs", None), vec!["main.rs"]);
        assert_eq!(names(&i, "?ain.r?", None), vec!["main.rs"]);
        assert_eq!(names(&i, "f1?.log", None).len(), 10);
        let rq = SearchQuery { pattern: r"^report\d".into(), mode: MatchMode::Regex, case_sensitive: false };
        let r = i.search(&rq, None, &EntryFilter::default(), 100, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.ents.len(), 1);
        assert!(r.ents[0].path.ends_with("文件/report2.md"));
        // 大小寫敏感
        let cs = SearchQuery { pattern: "Report".into(), mode: MatchMode::Substring, case_sensitive: true };
        assert_eq!(i.search(&cs, None, &EntryFilter::default(), 100, &AtomicBool::new(false)).unwrap().total, 1);
        // 子樹限定（不含範圍本身）
        assert_eq!(names(&i, "main", Some(&t.r.join("專案"))), vec!["main.rs"]);
        assert_eq!(names(&i, "文件", Some(&t.r.join("文件"))), Vec::<String>::new());
        assert_eq!(names(&i, "文件", Some(&t.r)), vec!["文件"]);
        assert!(i.search(&q("x"), Some(Path::new("/不存在的地方")), &EntryFilter::default(), 10, &AtomicBool::new(false)).is_err());
        // 上限與總數
        let r = i.search(&q(".log"), None, &EntryFilter::default(), 50, &AtomicBool::new(false)).unwrap();
        assert_eq!((r.ents.len(), r.total), (50, 300));
        // 路徑、大小正確
        let r = i.search(&q("IMG_"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap();
        assert_eq!(&*r.ents[0].path, t.r.join("相片/IMG_0001.JPG").as_path());
        assert_eq!(r.ents[0].size, 5000);
        assert!(r.ents[0].modified > 1_600_000_000);
        // lookup 與 path_of 互逆
        let id = i.lookup(&t.r.join("文件/舊/MAIN.RS.bak")).unwrap();
        assert_eq!(i.path_of(id), t.r.join("文件/舊/MAIN.RS.bak"));
    }

    #[test]
    fn filters_with_index() {
        use crate::filter::KindCat;
        let t = T::new();
        sample(&t);
        let i = t.build();
        let k = AtomicBool::new(false);
        let f = EntryFilter { min_size: Some(1000), ..Default::default() };
        let r = i.search(&q(""), None, &f, 100, &k).unwrap();
        assert_eq!(r.ents.len(), 1);
        let f = EntryFilter { kind: Some(KindCat::Image), ..Default::default() };
        assert_eq!(i.search(&q(""), None, &f, 100, &k).unwrap().total, 1);
        let f = EntryFilter { dirs_only: true, ..Default::default() };
        assert_eq!(i.search(&q(""), None, &f, 100, &k).unwrap().total, 6);
        let f = EntryFilter { kind: Some(KindCat::Document), ..Default::default() };
        let r = i.search(&q("吳"), None, &f, 100, &k).unwrap();
        assert_eq!(r.total, 1);
        let f = EntryFilter { after: Some(crate::util::unix_secs(std::time::SystemTime::now()) + 86400), ..Default::default() };
        assert_eq!(i.search(&q(""), None, &f, 100, &k).unwrap().total, 0);
        // 內容搜尋用的檔案清單
        let r = i.list_files(Some(&t.r.join("專案")), &EntryFilter::default(), 100, &k).unwrap();
        assert_eq!(r.total, 2);
    }

    #[test]
    fn save_load_roundtrip_compact() {
        let t = T::new();
        sample(&t);
        let mut i = t.build();
        // 刪掉一些，確認存檔會壓縮掉
        let id = i.lookup(&t.r.join("logs")).unwrap();
        i.remove_subtree(id);
        let f = t.r.join("idx/files.idx");
        let bytes = i.save(&f).unwrap();
        let l = Index::load(&f).unwrap();
        assert_eq!(l.len(), i.len());
        assert_eq!(l.len(), 12);
        assert_eq!(l.roots.len(), 1);
        assert_eq!(l.roots[0].path, t.r);
        assert_eq!(names(&l, "吳", None), vec!["吳家族譜.docx"]);
        assert_eq!(names(&l, "main", Some(&t.r.join("專案"))), vec!["main.rs"]);
        let r = l.search(&q("IMG"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.ents[0].size, 5000);
        assert!(bytes < 1000, "檔案很小：{}", bytes);
        // 截斷的檔案要回錯誤而不是當掉
        let d = std::fs::read(&f).unwrap();
        assert!(Index::read_from(&d[..d.len() - 3]).is_err());
        assert!(Index::read_from(b"garbage").is_err());
    }

    #[test]
    fn incremental_add_delete_rename_move_modify() {
        let t = T::new();
        sample(&t);
        let lock = RwLock::new(t.build());
        let o = t.opts();
        let n0 = lock.read().unwrap().len();
        // 新增檔案與含子樹的新資料夾
        t.mk("新資料夾/深/新檔.txt", "abc");
        t.mk("文件/新增.txt", "");
        let changed = Index::refresh_paths(&lock, &[t.r.join("文件/新增.txt"), t.r.join("新資料夾")], &o);
        assert_eq!(changed, 2);
        {
            let i = lock.read().unwrap();
            assert_eq!(i.len(), n0 + 4);
            assert_eq!(names(&i, "新檔", None), vec!["新檔.txt"]);
        }
        // 刪除
        std::fs::remove_file(t.r.join("文件/Report.TXT")).unwrap();
        Index::refresh_paths(&lock, &[t.r.join("文件/Report.TXT")], &o);
        assert_eq!(names(&lock.read().unwrap(), "report", None), vec!["report2.md"]);
        // 檔案改名（舊路徑 + 新路徑）
        std::fs::rename(t.r.join("文件/report2.md"), t.r.join("文件/總結.md")).unwrap();
        Index::refresh_paths(&lock, &[t.r.join("文件/report2.md"), t.r.join("文件/總結.md")], &o);
        assert_eq!(names(&lock.read().unwrap(), "report", None), Vec::<String>::new());
        assert_eq!(names(&lock.read().unwrap(), "總結", None), vec!["總結.md"]);
        // 資料夾搬移：子樹路徑要跟著變
        std::fs::rename(t.r.join("專案"), t.r.join("文件/專案搬家")).unwrap();
        Index::refresh_paths(&lock, &[t.r.join("專案"), t.r.join("文件/專案搬家")], &o);
        {
            let i = lock.read().unwrap();
            let r = i.search(&q("main.rs"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap();
            let paths: Vec<PathBuf> = r.ents.iter().map(|e| e.path.to_path_buf()).collect();
            assert!(paths.contains(&t.r.join("文件/專案搬家/src/main.rs")));
            assert!(!paths.iter().any(|p| p.starts_with(t.r.join("專案"))));
            assert_eq!(names(&i, "main", Some(&t.r.join("文件/專案搬家"))), vec!["main.rs"]);
        }
        // 修改大小
        std::fs::write(t.r.join("文件/總結.md"), "x".repeat(777)).unwrap();
        Index::refresh_paths(&lock, &[t.r.join("文件/總結.md")], &o);
        let i = lock.read().unwrap();
        let r = i.search(&q("總結"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.ents[0].size, 777);
        // 範圍外的路徑忽略
        drop(i);
        assert_eq!(Index::refresh_paths(&lock, &[PathBuf::from("/definitely/not/here.txt")], &o), 0);
    }

    #[test]
    fn reconcile_catches_offline_changes() {
        let t = T::new();
        sample(&t);
        let f = t.r.join("../idx-reconcile.idx");
        t.build().save(&f).unwrap();
        // 「離線」期間的變動；等一秒讓資料夾時間一定不同
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::remove_file(t.r.join("文件/report2.md")).unwrap();
        t.mk("文件/離線新增.txt", "");
        t.mk("新目錄/a/b.txt", "");
        std::fs::remove_dir_all(t.r.join("logs")).unwrap();
        let lock = RwLock::new(Index::load(&f).unwrap());
        let n = Index::reconcile(&lock, &t.opts());
        assert!(n >= 4, "changed {}", n);
        let i = lock.read().unwrap();
        assert_eq!(names(&i, "report", None), vec!["Report.TXT"]);
        assert_eq!(names(&i, "離線", None), vec!["離線新增.txt"]);
        assert_eq!(names(&i, "b.txt", None), vec!["b.txt"]);
        assert_eq!(names(&i, ".log", None).len(), 0);
        let fresh = t.build();
        assert_eq!(i.len(), fresh.len());
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn mft_assembly_and_compaction() {
        let mut i = Index::new();
        let root = PathBuf::from("/vol");
        // 5 是根目錄；100 是資料夾，101 在裡面；200 的父節點不存在（系統檔）要丟掉
        let recs = vec![
            (100, 5, "Users".to_string(), 0x10),
            (101, 100, "吳.txt".to_string(), 0x20),
            (102, 5, "pagefile.sys".to_string(), 0x26),
            (200, 999, "orphan".to_string(), 0),
        ];
        i.add_root_from_mft(&root, 5, recs, &[]);
        assert_eq!(i.len(), 3);
        let r = i.search(&q("吳"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap();
        assert_eq!(&*r.ents[0].path, Path::new("/vol/Users/吳.txt"));
        assert!(!i.has_meta());
        // 大小篩選對沒有大小資訊的項目不成立
        let f = EntryFilter { min_size: Some(1), ..Default::default() };
        assert_eq!(i.search(&q(""), None, &f, 10, &AtomicBool::new(false)).unwrap().total, 0);
        // 大量刪除後自動壓縮字串池
        let mut big = Index::new();
        let rid = big.add_root(Path::new("/b"));
        for k in 0..10000 {
            big.push_node(rid, format!("n{}", k).as_bytes(), 0, 0, 0);
        }
        for k in 0..6000u32 {
            big.remove_subtree(k + 1);
        }
        big.maybe_compact();
        assert_eq!(big.len(), 4000);
        assert_eq!(big.dead_names, 0);
        assert_eq!(big.search(&q("n9999"), None, &EntryFilter::default(), 10, &AtomicBool::new(false)).unwrap().total, 1);
    }
}
