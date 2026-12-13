//! Літопис: a short record of the app's life that is kept for good, unlike
//! the journal's 7 days. One entry per day and version: minutes the app was
//! open, starts, crashes, recordings, how many lines of each short code
//! (REC-START, DOC-FAILED, MEET-HIDDEN…) and errors and warnings by module.
//! Counts only: no line of the journal goes into it, so nothing said, no
//! title, name or path. A few hundred bytes a day.
//!
//! The journal tells every line to [`note`]; a timer adds the open minutes
//! ([`tick`]); the counts are written out every few minutes and at exit.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "літопис.json";
/// Codes and modules kept per day, at most (a flood of new ones is counted as «інше»)
const KEYS: usize = 80;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// «2026-12-11» (UTC, as the journal)
    pub day: String,
    pub version: String,
    #[serde(default)]
    pub open_min: u32,
    #[serde(default)]
    pub starts: u32,
    /// The run before ended with an error
    #[serde(default)]
    pub crashes: u32,
    #[serde(default)]
    pub recordings: u32,
    #[serde(default)]
    pub marks: u32,
    #[serde(default)]
    pub errors: BTreeMap<String, u32>,
    #[serde(default)]
    pub warnings: BTreeMap<String, u32>,
    /// Lines by their short code
    #[serde(default)]
    pub codes: BTreeMap<String, u32>,
    /// Seconds of active use by screen («Нарада · Стенограма»)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub screens: BTreeMap<String, u32>,
    /// Presses by the button's own label (labels of the app only, never text of a meeting)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub presses: BTreeMap<String, u32>,
    /// Windows and dialogs closed within 3 seconds of opening
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quick_closes: BTreeMap<String, u32>,
    /// Counted afterwards from the journal files that were still there when
    /// the chronicle began (0.4.16): open minutes unknown
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_journal: bool,
}

/// What the window tells about its use since the last time
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub screens: Vec<(String, u32)>,
    #[serde(default)]
    pub presses: Vec<(String, u32)>,
    #[serde(default)]
    pub quick_closes: Vec<(String, u32)>,
}

/// The words of the interface (from its code, at build time: build/ui_labels.rs)
static UI_LABELS: once_cell::sync::Lazy<std::collections::HashSet<&'static str>> =
    once_cell::sync::Lazy::new(|| include_str!(concat!(env!("OUT_DIR"), "/ui-labels.txt")).lines().collect());

/// Keys and their modifiers, «⌘Z», «⇧⌘P»
fn shortcut(l: &str) -> bool {
    let mods = l.chars().take_while(|c| "⌘⌥⇧⌃".contains(*c)).count();
    let rest: Vec<char> = l.chars().skip(mods).collect();
    mods > 0 && rest.len() <= 6 && !rest.is_empty() && rest.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || "↑↓←→⏎⌫␣".contains(*c) || c.is_ascii_punctuation())
}

/// A label as the list of the interface's words has it: «Зберегти як…» is
/// there as «Зберегти як»
fn bare_label(p: &str) -> &str {
    p.trim().trim_end_matches(['…', ':', '.', ',']).trim()
}

/// A label from the window is kept only if every part of it («Нарада ·
/// Стенограма» has two) is written in the interface's code, or it is a
/// keyboard shortcut: so a meeting's title or a person's name never is
pub fn label_ok(l: &str) -> bool {
    let n = l.chars().count();
    (2..=160).contains(&n) && (shortcut(l) || l.split(" · ").all(|p| UI_LABELS.contains(bare_label(p))))
}

fn add(map: &mut BTreeMap<String, u32>, key: &str, n: u32, keys: usize) {
    if !label_ok(key) || n == 0 {
        return;
    }
    if let Some(v) = map.get_mut(key) {
        *v = v.saturating_add(n);
    } else if map.len() < keys {
        map.insert(key.to_string(), n);
    } else {
        *map.entry("інше".into()).or_insert(0) += n;
    }
}

impl Day {
    pub fn add_usage(&mut self, u: &Usage) {
        for (k, n) in &u.screens {
            add(&mut self.screens, k, (*n).min(3600), 60);
        }
        for (k, n) in &u.presses {
            add(&mut self.presses, k, (*n).min(1000), 300);
        }
        for (k, n) in &u.quick_closes {
            add(&mut self.quick_closes, k, (*n).min(1000), 60);
        }
    }
}

/// The window's use (sent by the window every half minute or so)
#[tauri::command]
pub fn api_usage(usage: Usage) {
    lock().current().add_usage(&usage);
}

/// Sums of a map over days, biggest first
pub fn summed(days: &[Day], pick: fn(&Day) -> &BTreeMap<String, u32>) -> Vec<(String, u64)> {
    let mut all: BTreeMap<String, u64> = BTreeMap::new();
    for d in days {
        for (k, v) in pick(d) {
            *all.entry(k.clone()).or_insert(0) += *v as u64;
        }
    }
    let mut v: Vec<(String, u64)> = all.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// Screens, presses and quick closes over all days, as tables for the report
pub fn usage_text(days: &[Day]) -> String {
    let mut s = String::from("Екран;Годин використання\n");
    for (k, v) in summed(days, |d| &d.screens) {
        s.push_str(&format!("{k};{:.2}\n", v as f64 / 3600.0));
    }
    s.push_str("\nКнопка або клавіші;Натискань\n");
    for (k, v) in summed(days, |d| &d.presses) {
        s.push_str(&format!("{k};{v}\n"));
    }
    s.push_str("\nВікно, закрите за 3 секунди;Разів\n");
    for (k, v) in summed(days, |d| &d.quick_closes) {
        s.push_str(&format!("{k};{v}\n"));
    }
    s
}

/// The short code a line starts with: «REC-START», «DOC-FAILED»; not words
/// like «OK» or a first word that merely is in capitals
pub fn code_of(message: &str) -> Option<&str> {
    let w = message.split_whitespace().next()?;
    let ok = w.len() >= 3 && w.len() <= 24 && w.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-') && w.bytes().next().is_some_and(|b| b.is_ascii_uppercase());
    ok.then_some(w)
}

/// «audio» from «app_lib::audio::recording_saver»
pub fn module_of(target: &str) -> String {
    let rest = target.strip_prefix("app_lib::").unwrap_or(target);
    let m = rest.split("::").next().unwrap_or(rest);
    if m.is_empty() || !m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { "інше".into() } else { m.to_string() }
}

fn bump(map: &mut BTreeMap<String, u32>, key: &str) {
    if let Some(n) = map.get_mut(key) {
        *n += 1;
    } else if map.len() < KEYS {
        map.insert(key.to_string(), 1);
    } else {
        *map.entry("інше".into()).or_insert(0) += 1;
    }
}

impl Day {
    /// One journal line, by its level (1 error, 2 warning, 3 info…), module and words
    pub fn note(&mut self, level: log::Level, target: &str, message: &str) {
        let code = code_of(message);
        match level {
            log::Level::Error => bump(&mut self.errors, &module_of(target)),
            log::Level::Warn => bump(&mut self.warnings, &module_of(target)),
            _ => {}
        }
        if let Some(c) = code {
            match c {
                "START" => self.starts += 1,
                "CRASH" => self.crashes += 1,
                "REC-START" => self.recordings += 1,
                "USER-MARK" => self.marks += 1,
                _ => {}
            }
            bump(&mut self.codes, c);
        }
    }
}

#[derive(Default)]
struct Book {
    path: Option<PathBuf>,
    days: Vec<Day>,
    loaded: bool,
    dirty: bool,
}

static BOOK: once_cell::sync::Lazy<Mutex<Book>> = once_cell::sync::Lazy::new(|| Mutex::new(Book::default()));

fn lock() -> std::sync::MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn read(path: &Path) -> Vec<Day> {
    fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

impl Book {
    fn load(&mut self) {
        if !self.loaded {
            self.loaded = true;
            if let Some(p) = self.path.as_ref() {
                let mut old = read(p);
                old.extend(std::mem::take(&mut self.days));
                self.days = old;
            }
        }
    }

    fn current(&mut self) -> &mut Day {
        let (day, version) = (today(), env!("CARGO_PKG_VERSION").to_string());
        let at = self.days.iter().position(|d| d.day == day && d.version == version);
        let i = at.unwrap_or_else(|| {
            self.days.push(Day { day, version, ..Default::default() });
            self.days.len() - 1
        });
        self.dirty = true;
        &mut self.days[i]
    }

    fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(p) = self.path.clone() else { return };
        self.load();
        if let Ok(text) = serde_json::to_string_pretty(&self.days) {
            let tmp = p.with_extension("json.tmp");
            if fs::write(&tmp, text).is_ok() && fs::rename(&tmp, &p).is_ok() {
                self.dirty = false;
            }
        }
    }
}

/// Where it is kept: beside the journal. Lines noted before stay counted.
/// The first time, the days still in the journal are counted from it.
pub fn open(dir: &Path) {
    let path = dir.join(FILE);
    let fresh = !path.exists();
    let mut b = lock();
    b.path = Some(path);
    if fresh {
        let mut old = from_journal_files(dir);
        old.extend(std::mem::take(&mut b.days));
        b.days = old;
        b.loaded = true;
        b.dirty = true;
        b.save();
    } else {
        b.load();
    }
}

/// «[2026-12-11T08:00:00Z INFO  app_lib::audio] REC-START …» → (day, level, target, message)
fn parse_line(line: &str) -> Option<(&str, log::Level, &str, &str)> {
    let rest = line.strip_prefix('[')?;
    let (head, message) = rest.split_once("] ")?;
    let mut parts = head.split_whitespace();
    let stamp = parts.next()?;
    let level: log::Level = parts.next()?.parse().ok()?;
    let target = parts.next()?;
    Some((stamp.get(..10)?, level, target, message))
}

/// Days counted from journal files (the day files, plain or compressed): the
/// version is the one the last «START Протокол X» line named
pub fn from_journal_files(dir: &Path) -> Vec<Day> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("protokol-20")).unwrap_or(false))
        .collect();
    files.sort();
    let mut days: Vec<Day> = vec![];
    let mut version = String::from("невідома");
    for f in files {
        let Ok(r) = crate::logfile::open_day_file(&f) else { continue };
        let mut prev_day = String::new();
        for line in std::io::BufRead::lines(std::io::BufReader::new(r)).map_while(Result::ok) {
            let Some((day, level, target, message)) = parse_line(&line) else { continue };
            if level > log::Level::Info {
                continue;
            }
            if let Some(v) = message.strip_prefix("START Протокол ").and_then(|m| m.split_whitespace().next()) {
                version = v.to_string();
            }
            if day != prev_day || days.last().map_or(true, |d| d.version != version) {
                prev_day = day.to_string();
                if !days.last().is_some_and(|d| d.day == day && d.version == version) {
                    days.push(Day { day: day.to_string(), version: version.clone(), from_journal: true, ..Default::default() });
                }
            }
            if let Some(d) = days.last_mut() {
                d.note(level, target, message);
            }
        }
    }
    days
}

/// A journal line (called by the journal for every line it takes)
pub fn note(level: log::Level, target: &str, message: &str) {
    if level > log::Level::Info {
        return;
    }
    lock().current().note(level, target, message);
}

/// A minute with the app open; written out every 5 minutes
pub fn tick() {
    let mut b = lock();
    let d = b.current();
    d.open_min += 1;
    if d.open_min % 5 == 0 {
        b.save();
    }
}

pub fn save() {
    lock().save();
}

/// The minute timer
pub fn start_clock() {
    std::thread::Builder::new()
        .name("chronicle".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            tick();
        })
        .ok();
}

/// Settings → Конфіденційність → «Очистити…»: the chronicle starts again
pub fn clear() {
    let mut b = lock();
    if let Some(p) = b.path.as_ref() {
        let _ = fs::remove_file(p);
    }
    b.days.clear();
    b.loaded = true;
    b.dirty = false;
}

/// Every day so far, the oldest first
pub fn days() -> Vec<Day> {
    let mut b = lock();
    b.load();
    b.days.clone()
}

/// A version's life: first and last day, open time, and its counts
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Version {
    pub version: String,
    pub first: String,
    pub last: String,
    pub days: usize,
    pub open_min: u32,
    pub starts: u32,
    pub crashes: u32,
    pub recordings: u32,
    pub marks: u32,
    pub errors: u32,
    pub warnings: u32,
}

pub fn by_version(days: &[Day]) -> Vec<Version> {
    let mut out: Vec<Version> = vec![];
    for d in days {
        let v = match out.iter_mut().position(|v| v.version == d.version) {
            Some(i) => &mut out[i],
            None => {
                out.push(Version { version: d.version.clone(), first: d.day.clone(), last: d.day.clone(), ..Default::default() });
                out.last_mut().unwrap()
            }
        };
        if d.day < v.first {
            v.first = d.day.clone();
        }
        if d.day > v.last {
            v.last = d.day.clone();
        }
        v.days += 1;
        v.open_min += d.open_min;
        v.starts += d.starts;
        v.crashes += d.crashes;
        v.recordings += d.recordings;
        v.marks += d.marks;
        v.errors += d.errors.values().sum::<u32>();
        v.warnings += d.warnings.values().sum::<u32>();
    }
    out
}

/// The versions as a table for the report
pub fn versions_text(days: &[Day]) -> String {
    let mut s = String::from("Версія;Перший день;Останній день;Днів;Відкрита, год;Запусків;Падінь;Записів;Позначок проблем;Помилок;Попереджень\n");
    for v in by_version(days) {
        s.push_str(&format!(
            "{};{};{};{};{:.1};{};{};{};{};{};{}\n",
            v.version, v.first, v.last, v.days, v.open_min as f64 / 60.0, v.starts, v.crashes, v.recordings, v.marks, v.errors, v.warnings
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_codes_count_as_codes() {
        assert_eq!(code_of("REC-START mic + system"), Some("REC-START"));
        assert_eq!(code_of("DOC-FAILED after 900 s"), Some("DOC-FAILED"));
        assert_eq!(code_of("OK done"), None);
        assert_eq!(code_of("Recording started"), None);
        assert_eq!(code_of("-X"), None);
        assert_eq!(code_of(""), None);
    }

    #[test]
    fn modules_from_targets() {
        assert_eq!(module_of("app_lib::audio::recording_saver"), "audio");
        assert_eq!(module_of("app_lib::report"), "report");
        assert_eq!(module_of("whisper_rs"), "whisper_rs");
    }

    #[test]
    fn a_day_counts_lines_without_keeping_them() {
        let mut d = Day::default();
        d.note(log::Level::Info, "app_lib::logfile", "START Протокол 0.4.16");
        d.note(log::Level::Info, "app_lib::audio", "REC-START mic");
        d.note(log::Level::Error, "app_lib::summary::x", "DOC-FAILED Нарада «секрет»");
        d.note(log::Level::Warn, "app_lib::meet", "something odd with Іван");
        assert_eq!((d.starts, d.recordings), (1, 1));
        assert_eq!(d.errors.get("summary"), Some(&1));
        assert_eq!(d.warnings.get("meet"), Some(&1));
        assert_eq!(d.codes.get("DOC-FAILED"), Some(&1));
        let json = serde_json::to_string(&d).unwrap();
        assert!(!json.contains("секрет") && !json.contains("Іван"), "{json}");
    }

    #[test]
    fn many_new_keys_fold_into_other() {
        let mut d = Day::default();
        for i in 0..(KEYS + 5) {
            d.note(log::Level::Info, "app_lib::x", &format!("CODE{i} x"));
        }
        assert_eq!(d.codes.len(), KEYS + 1);
        assert_eq!(d.codes.get("інше"), Some(&5));
    }

    #[test]
    fn versions_are_summed_over_their_days() {
        let days = vec![
            Day { day: "2026-12-10".into(), version: "0.4.14".into(), open_min: 120, starts: 2, ..Default::default() },
            Day { day: "2026-12-11".into(), version: "0.4.14".into(), open_min: 30, crashes: 1, ..Default::default() },
            Day { day: "2026-12-11".into(), version: "0.4.15".into(), open_min: 60, ..Default::default() },
        ];
        let v = by_version(&days);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].days, v[0].open_min, v[0].starts, v[0].crashes), (2, 150, 2, 1));
        assert_eq!((v[0].first.as_str(), v[0].last.as_str()), ("2026-12-10", "2026-12-11"));
        assert!(versions_text(&days).contains("0.4.14;2026-12-10;2026-12-11;2;2.5;2;1;"));
    }

    #[test]
    fn labels_come_from_the_interface_code_only() {
        assert!(label_ok("Стенограма"));
        assert!(label_ok("Документ · Стенограма"));
        assert!(label_ok("⌘Z") && label_ok("⇧⌘P"));
        assert!(label_ok("⌘2"), "a shortcut with a digit is kept");
        assert!(label_ok("Інша людина…"), "a label that ends in «…» is found");
        assert!(!label_ok("Ранкова нарада відділу"));
        assert!(!label_ok("Стенограма · Ранкова нарада відділу"));
        assert!(!label_ok("⌘"));
    }

    #[test]
    fn usage_keeps_only_label_like_keys() {
        let mut d = Day::default();
        d.add_usage(&Usage {
            screens: vec![("Документ · Стенограма".into(), 90), ("Нарада 12.11".into(), 5)],
            presses: vec![("Документ".into(), 2), ("a@b.ua".into(), 1), ("Іван Петренко".into(), 1)],
            quick_closes: vec![("Спікери".into(), 1)],
        });
        d.add_usage(&Usage { presses: vec![("Документ".into(), 1)], ..Default::default() });
        assert_eq!(d.screens.len(), 1);
        assert_eq!(d.presses.get("Документ"), Some(&3));
        assert_eq!(d.presses.len(), 1);
        let t = usage_text(&[d]);
        assert!(t.contains("Документ · Стенограма;0.03") && t.contains("Спікери;1"), "{t}");
    }

    #[test]
    fn old_journal_days_are_counted_once_by_version() {
        let dir = std::env::temp_dir().join(format!("protokol-chronicle-old-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("protokol-2026-12-09.log"),
            "[2026-12-09T08:00:00Z INFO  app_lib::logfile] START Протокол 0.4.14 (abc) from /Applications\n[2026-12-09T08:01:00Z INFO  app_lib::audio] REC-START mic\n[2026-12-09T09:00:00Z ERROR app_lib::summary] DOC-FAILED нарада «x»\n    BLACK-BOX line\n",
        )
        .unwrap();
        fs::write(dir.join("protokol-2026-12-10.log"), "[2026-12-10T08:00:00Z INFO  app_lib::audio] REC-START mic\n[2026-12-10T10:00:00Z INFO  app_lib::logfile] START Протокол 0.4.15 (def) from /Applications\n").unwrap();
        let days = from_journal_files(&dir);
        let brief: Vec<(&str, &str, u32, u32)> = days.iter().map(|d| (d.day.as_str(), d.version.as_str(), d.starts, d.recordings)).collect();
        assert_eq!(brief, vec![("2026-12-09", "0.4.14", 1, 1), ("2026-12-10", "0.4.14", 0, 1), ("2026-12-10", "0.4.15", 1, 0)]);
        assert_eq!(days[0].errors.get("summary"), Some(&1));
        assert!(days.iter().all(|d| d.from_journal));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn kept_file_is_read_back() {
        let dir = std::env::temp_dir().join(format!("protokol-chronicle-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let days = vec![Day { day: "2026-12-11".into(), version: "0.4.16".into(), open_min: 3, ..Default::default() }];
        fs::write(dir.join(FILE), serde_json::to_string(&days).unwrap()).unwrap();
        assert_eq!(read(&dir.join(FILE)), days);
        let _ = fs::remove_dir_all(&dir);
    }
}
