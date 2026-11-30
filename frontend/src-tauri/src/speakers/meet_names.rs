//! Google Meet accounts and the saved people behind them.
//!
//! A meeting's voice that came from a Meet participant keeps the account's
//! name (`meeting_speakers.meet_name`). Once the secretary confirms who it is
//! (by naming the voice in «Спікери», by «Прив'язати позначені», or by hand in
//! Налаштування → Пам'ять), the account is linked to that person
//! (`meet_accounts`) and later meetings name it at once. An account several
//! people speak from (a shared device) is not linked to anyone.

use std::collections::HashMap;

use anyhow::Result;
use log::info;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use tauri::{AppHandle, Runtime};

use super::commands::{model_id, models_dir, pool, profiles, rename_with, ME_LABEL};
use super::embedding::cosine;
use super::profiles::{from_blob, VoiceProfile, NAME_SIMILARITY, UNSURE_SIMILARITY};

/// Where a voice's shown name came from
pub const VOICE: &str = "voice";
pub const LINK: &str = "meet_link";
pub const LINK_DOUBT: &str = "meet_link_doubt";
pub const SAME_NAME: &str = "meet_same_name";
pub const MEET: &str = "meet";

/// Names for the voices of a meeting that came from Meet participants.
/// `known`: names found by voice (changed in place). Returns where each name
/// came from, and the names offered for confirmation («Name (?)»).
///
/// The name on a participant's tile says more than a voice heard through
/// Meet: an account not linked yet is never named by voice alone. It is
/// offered as the saved person whose name its tile shows (in either script)
/// or as the tile's own name, until the secretary confirms it once; from then
/// on the link names it at once.
pub async fn resolve(
    pool: &SqlitePool,
    known: &mut [Option<String>],
    meet_names: &[Option<String>],
    shared: &[bool],
    centroids: &[Vec<f32>],
    profiles: &[VoiceProfile],
) -> (HashMap<usize, &'static str>, HashMap<usize, String>) {
    let links: HashMap<String, String> = sqlx::query_as::<_, (String, String)>("SELECT meet_name, person FROM meet_accounts WHERE person IS NOT NULL AND shared = 0")
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        // The name typed in a person's card may differ in case from the tile
        .map(|(m, p)| (account_key(&m), p))
        .collect();
    let people = person_names(pool).await;
    resolve_with(&links, &people, known, meet_names, shared, centroids, profiles)
}

/// The names of the saved people (with a voice or not), for matching tiles
async fn person_names(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT name FROM voice_profiles WHERE name NOT IN (SELECT name FROM hidden_speaker_names WHERE forgotten = 1)
         UNION SELECT person FROM meet_accounts WHERE person IS NOT NULL",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// [`resolve`] once the links (by [`account_key`]) and the saved names are read
pub fn resolve_with(
    links: &HashMap<String, String>,
    people: &[String],
    known: &mut [Option<String>],
    meet_names: &[Option<String>],
    shared: &[bool],
    centroids: &[Vec<f32>],
    profiles: &[VoiceProfile],
) -> (HashMap<usize, &'static str>, HashMap<usize, String>) {
    let mut source: HashMap<usize, &'static str> = HashMap::new();
    let mut suggested: HashMap<usize, String> = HashMap::new();
    let mut linked_here: Vec<String> = Vec::new();
    for k in 0..known.len() {
        let meet = meet_names.get(k).cloned().flatten();
        let by_voice = known[k].is_some();
        let Some(m) = meet else {
            if by_voice {
                source.insert(k, VOICE);
            }
            continue;
        };
        if shared.get(k).copied().unwrap_or(false) {
            // Several people speak from this account: only their voices name them
            if by_voice {
                source.insert(k, VOICE);
            }
            continue;
        }
        if let Some(person) = links.get(&account_key(&m)) {
            let centroid = centroids.get(k).map(|c| c.as_slice()).unwrap_or(&[]);
            let similarity = profiles.iter().find(|p| &p.name == person).filter(|p| !centroid.is_empty() && p.embedding.len() == centroid.len()).map(|p| cosine(centroid, &p.embedding));
            if similarity.is_some_and(|s| s < UNSURE_SIMILARITY) {
                // Someone else at that device: the name waits for confirmation
                known[k] = None;
                suggested.insert(k, person.clone());
                source.insert(k, LINK_DOUBT);
            } else {
                known[k] = Some(person.clone());
                source.insert(k, LINK);
                linked_here.push(person.clone());
            }
            continue;
        }
        // A new account: the saved person its tile names, or the tile's
        // name; a voice names it only together with its tile
        let by_name = person_by_name(&m, people);
        match (known[k].as_deref(), by_name) {
            (Some(n), Some(p)) if n == p => {
                source.insert(k, VOICE);
            }
            (_, Some(p)) => {
                known[k] = None;
                suggested.insert(k, p);
                source.insert(k, SAME_NAME);
            }
            (_, None) => {
                known[k] = None;
                suggested.insert(k, m);
                source.insert(k, MEET);
            }
        }
    }
    // A person a linked account names is not also another voice of the call
    for k in 0..known.len() {
        if source.get(&k) == Some(&VOICE) && known[k].as_deref().is_some_and(|n| linked_here.iter().any(|p| p == n.trim_end_matches('?'))) {
            known[k] = None;
            source.remove(&k);
        }
    }
    (source, suggested)
}

/// An account's name as links are looked up: case, spaces and the marks
/// Meet adds to a tile («(Ви)», «(презентує)») do not matter
pub fn account_key(meet_name: &str) -> String {
    let mut s = meet_name.trim().to_string();
    // A trailing «(…)» is Meet's, not the person's
    while s.ends_with(')') {
        match s.rfind('(') {
            Some(i) if i > 0 => s = s[..i].trim_end().to_string(),
            _ => break,
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A word of a name as it sounds, written in Latin letters the same way
/// for Cyrillic and Latin spellings («Тестовий», «Testovyi», «Testovy»)
pub fn sound_key(word: &str) -> String {
    let mut latin = String::new();
    for c in word.to_lowercase().chars() {
        let t: &str = match c {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "h",
            'ґ' => "g",
            'д' => "d",
            'е' | 'ё' | 'э' => "e",
            'є' => "ie",
            'ж' => "zh",
            'з' => "z",
            'и' | 'ы' => "y",
            'і' | 'ї' | 'й' => "i",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "kh",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "shch",
            'ю' => "iu",
            'я' => "ia",
            'ь' | 'ъ' | '\'' | '’' | 'ʼ' | '`' => "",
            c if c.is_ascii_alphabetic() => {
                latin.push(c);
                continue;
            }
            // Letters with marks (é, ö…) and anything else: dropped
            _ => "",
        };
        latin.push_str(t);
    }
    // Spellings that differ for the same sound
    let mut s = latin;
    // (digits stand for sounds written with two letters, so later steps keep them)
    for (from, to) in [("shch", "4"), ("sch", "4"), ("kh", "h"), ("zh", "2"), ("ch", "3"), ("sh", "5"), ("ts", "6"), ("tz", "6"), ("ck", "k"), ("c", "6"), ("ph", "f"), ("w", "v"), ("x", "ks"), ("q", "k"), ("g", "h"), ("y", "i"), ("j", "i")] {
        s = s.replace(from, to);
    }
    // Doubled letters («ii» of «-ський» as «-sky», «nn»)
    let mut out = String::new();
    for c in s.chars() {
        if out.ends_with(c) {
            continue;
        }
        out.push(c);
    }
    out
}

fn name_tokens(name: &str) -> Vec<String> {
    name.split(|c: char| c.is_whitespace() || c == '-' || c == '.' || c == ',')
        .map(sound_key)
        .filter(|w| w.chars().count() >= 2)
        .collect()
}

/// Edit distance between two short keys
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (row[j] + 1).min(row[j - 1] + 1).min(prev + usize::from(a[i - 1] != b[j - 1]));
            prev = cur;
        }
    }
    row[b.len()]
}

fn same_word(a: &str, b: &str) -> bool {
    a == b || (a.chars().count().min(b.chars().count()) >= 5 && distance(a, b) <= 1)
}

/// The saved person a tile's name names: the same name in any case or
/// script, or every word of the saved name among the tile's words
/// («Тестовий» ← «Petro Testovyi»). None when no one or several people fit.
/// A short name («Тест») is not guessed from a full name: such an account
/// is named once by hand and linked.
pub fn person_by_name(meet_name: &str, people: &[String]) -> Option<String> {
    let key = account_key(meet_name);
    if let Some(p) = people.iter().find(|p| p.trim().to_lowercase() == key) {
        return Some(p.clone());
    }
    let tile = name_tokens(&key);
    if tile.is_empty() {
        return None;
    }
    let fits: Vec<&String> = people
        .iter()
        .filter(|p| {
            let words = name_tokens(p);
            // A first name alone is too common to tell people apart
            let enough = words.len() >= 2 || words.iter().any(|w| w.chars().count() >= 5);
            enough && !words.is_empty() && words.iter().all(|w| tile.iter().any(|t| same_word(t, w)))
        })
        .collect();
    match fits.as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// Remembers the accounts a recording heard
pub async fn seen(pool: &SqlitePool, meet_names: &[Option<String>], shared: &[bool]) {
    let mut accounts: HashMap<String, bool> = HashMap::new();
    for (k, m) in meet_names.iter().enumerate() {
        if let Some(m) = m {
            *accounts.entry(m.clone()).or_default() |= shared.get(k).copied().unwrap_or(false);
        }
    }
    let now = chrono::Utc::now().to_rfc3339();
    for (m, sh) in accounts {
        let _ = sqlx::query(
            "INSERT INTO meet_accounts (meet_name, shared, last_seen) VALUES (?, ?, ?)
             ON CONFLICT(meet_name) DO UPDATE SET last_seen = excluded.last_seen, shared = MAX(shared, excluded.shared)",
        )
        .bind(&m)
        .bind(sh as i64)
        .bind(&now)
        .execute(pool)
        .await;
    }
}

/// Links an account to a person (None: unlinks it)
pub async fn link(pool: &SqlitePool, meet_name: &str, person: Option<&str>) -> Result<()> {
    let meet_name = meet_name.trim();
    if meet_name.is_empty() {
        return Ok(());
    }
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO meet_accounts (meet_name, person, shared, linked_at) VALUES (?, ?, 0, ?)
         ON CONFLICT(meet_name) DO UPDATE SET person = excluded.person, linked_at = excluded.linked_at, shared = CASE WHEN excluded.person IS NULL THEN shared ELSE 0 END",
    )
    .bind(meet_name)
    .bind(person)
    .bind(person.map(|_| now))
    .execute(pool)
    .await?;
    info!("Meet account {}", if person.is_some() { "linked to a person" } else { "unlinked" });
    Ok(())
}

/// A meeting's voice was named: its Meet account (if one person's) is that person now
pub async fn on_named(pool: &SqlitePool, meeting_id: &str, label: &str, name: &str) {
    if label == ME_LABEL || name == ME_LABEL || name.ends_with('?') {
        return;
    }
    let meet: Option<String> = sqlx::query_scalar("SELECT meet_name FROM meeting_speakers WHERE meeting_id = ? AND label = ?")
        .bind(meeting_id)
        .bind(label)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten();
    let Some(meet) = meet else { return };
    let shared: Option<i64> = sqlx::query_scalar("SELECT shared FROM meet_accounts WHERE meet_name = ?").bind(&meet).fetch_optional(pool).await.ok().flatten();
    if shared == Some(1) {
        return;
    }
    if link(pool, &meet, Some(name)).await.is_ok() {
        let _ = sqlx::query("UPDATE meeting_speakers SET name_source = ? WHERE meeting_id = ? AND label = ?").bind(LINK).bind(meeting_id).bind(label).execute(pool).await;
    }
}

/// An account whose voice was joined to a named person's: linked to them
/// (unless several people speak from it)
pub async fn link_account_of(pool: &SqlitePool, meet_name: &str, name: &str) {
    if name == ME_LABEL || name.ends_with('?') {
        return;
    }
    let shared: Option<i64> = sqlx::query_scalar("SELECT shared FROM meet_accounts WHERE meet_name = ?").bind(meet_name).fetch_optional(pool).await.ok().flatten();
    if shared != Some(1) {
        let _ = link(pool, meet_name, Some(name)).await;
    }
}

/// People renamed or joined in «Збережені люди»: their accounts follow
pub async fn person_renamed(pool: &SqlitePool, from: &str, to: &str) {
    let _ = sqlx::query("UPDATE meet_accounts SET person = ? WHERE person = ?").bind(to).bind(from).execute(pool).await;
}

/// People forgotten: their accounts are no one's again
pub async fn people_forgotten(pool: &SqlitePool, names: &[String]) {
    for n in names {
        let _ = sqlx::query("UPDATE meet_accounts SET person = NULL, linked_at = NULL WHERE person = ?").bind(n).execute(pool).await;
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetAccount {
    pub meet_name: String,
    pub person: Option<String>,
    pub shared: bool,
    pub linked_at: Option<String>,
    pub last_seen: Option<String>,
    /// Not linked yet: the saved person whose voice the account's last voice
    /// is like (None: no one in memory is like it)
    pub voice_like: Option<String>,
}

pub async fn accounts(pool: &SqlitePool) -> Result<Vec<MeetAccount>> {
    let rows = sqlx::query("SELECT meet_name, person, shared, linked_at, last_seen FROM meet_accounts ORDER BY person IS NULL, LOWER(meet_name)").fetch_all(pool).await?;
    Ok(rows
        .iter()
        .map(|r| MeetAccount {
            meet_name: r.get("meet_name"),
            person: r.get("person"),
            shared: r.get::<i64, _>("shared") != 0,
            linked_at: r.get("linked_at"),
            last_seen: r.get("last_seen"),
            voice_like: None,
        })
        .collect())
}

/// The accounts, with a hint for those not linked yet: whose voice the
/// account's voice in its latest meeting is like
pub async fn accounts_with_hints(pool: &SqlitePool, model: &str) -> Result<Vec<MeetAccount>> {
    let mut list = accounts(pool).await?;
    if list.iter().all(|a| a.person.is_some() || a.shared) {
        return Ok(list);
    }
    let people = profiles(pool, model).await;
    for a in list.iter_mut().filter(|a| a.person.is_none() && !a.shared) {
        let blob: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT s.centroid FROM meeting_speakers s JOIN meetings m ON m.id = s.meeting_id
             WHERE s.meet_name = ? ORDER BY m.created_at DESC LIMIT 1",
        )
        .bind(&a.meet_name)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        let centroid = blob.map(|b| from_blob(&b)).unwrap_or_default();
        a.voice_like = closest(&centroid, &people).into_iter().next().filter(|(_, s)| *s >= UNSURE_SIMILARITY).map(|(n, _)| n);
    }
    Ok(list)
}

/// One row of «Прив'язати облікові записи Google Meet до людей у пам'яті»
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCandidate {
    pub meet_name: String,
    /// The voice's label in this meeting and the name it is shown with
    pub label: String,
    pub shown: String,
    pub speech_seconds: f64,
    /// The person offered
    pub person: Option<String>,
    /// voice (голос збігся), name (ім'я і голос збіглися), maybe (голос
    /// схожий), none (збігу немає), shared (кілька людей)
    pub reason: String,
    /// Ticked at first
    pub checked: bool,
}

/// Saved people closest to a voice, most similar first
pub fn closest(centroid: &[f32], profiles: &[VoiceProfile]) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = profiles
        .iter()
        .filter(|p| !centroid.is_empty() && p.embedding.len() == centroid.len())
        .map(|p| (p.name.clone(), cosine(centroid, &p.embedding)))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// The offer for one account: the saved person its tile names (unless the
/// voice is against it), else a voice like a saved person's. A voice alone
/// is never ticked at first, and a person already linked to another account
/// is not offered by voice (Meet tells people by their tiles).
pub fn offer(meet_name: &str, centroid: &[f32], profiles: &[VoiceProfile], people: &[String], linked: &[String]) -> (Option<String>, &'static str, bool) {
    let near: Vec<(String, f32)> = closest(centroid, profiles);
    let sim_of = |name: &str| near.iter().find(|(n, _)| n == name).map(|(_, s)| *s);
    if let Some(p) = person_by_name(meet_name, people) {
        if !sim_of(&p).is_some_and(|s| s < UNSURE_SIMILARITY) {
            return (Some(p), "name", true);
        }
    }
    match near.iter().find(|(n, _)| !linked.contains(n)) {
        Some((best, s)) if *s >= NAME_SIMILARITY => (Some(best.clone()), "voice", false),
        Some((best, s)) if *s >= UNSURE_SIMILARITY => (Some(best.clone()), "maybe", false),
        _ => (None, "none", false),
    }
}

pub async fn link_candidates(pool: &SqlitePool, model: &str, meeting_id: &str) -> Result<Vec<LinkCandidate>> {
    let voices = profiles(pool, model).await;
    let people = person_names(pool).await;
    let linked: Vec<String> = sqlx::query_scalar("SELECT DISTINCT person FROM meet_accounts WHERE person IS NOT NULL").fetch_all(pool).await.unwrap_or_default();
    let rows = sqlx::query(
        "SELECT s.label, s.name, s.suggested, s.centroid, s.speech_seconds, s.meet_name, a.person, COALESCE(a.shared, 0) AS shared
         FROM meeting_speakers s LEFT JOIN meet_accounts a ON a.meet_name = s.meet_name
         WHERE s.meeting_id = ? AND s.meet_name IS NOT NULL ORDER BY s.speech_seconds DESC",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::new();
    let mut listed: Vec<String> = Vec::new();
    for r in rows {
        let meet_name: String = r.get("meet_name");
        let person: Option<String> = r.get("person");
        if person.is_some() || listed.contains(&meet_name) {
            continue;
        }
        listed.push(meet_name.clone());
        let label: String = r.get("label");
        let name: Option<String> = r.get("name");
        let suggested: Option<String> = r.get("suggested");
        let shown = name.clone().or_else(|| suggested.as_deref().map(super::names::unconfirmed)).unwrap_or_else(|| label.clone());
        let speech_seconds: f64 = r.get::<Option<f64>, _>("speech_seconds").unwrap_or(0.0);
        if r.get::<i64, _>("shared") != 0 {
            out.push(LinkCandidate { meet_name, label, shown, speech_seconds, person: None, reason: "shared".into(), checked: false });
            continue;
        }
        let centroid = from_blob(r.get::<Vec<u8>, _>("centroid").as_slice());
        let (person, reason, checked) = offer(&meet_name, &centroid, &voices, &people, &linked);
        out.push(LinkCandidate { meet_name, label, shown, speech_seconds, person, reason: reason.into(), checked });
    }
    Ok(out)
}

/// Remembers one more meeting of a person's voice (as naming a voice does)
async fn remember_voice(pool: &SqlitePool, model: &str, meeting_id: &str, label: &str, person: &str) -> Result<()> {
    let centroid: Option<Vec<u8>> = sqlx::query_scalar("SELECT centroid FROM meeting_speakers WHERE meeting_id = ? AND label = ?").bind(meeting_id).bind(label).fetch_optional(pool).await?;
    let centroid = centroid.map(|b| from_blob(&b)).unwrap_or_default();
    if centroid.is_empty() || !super::commands::voice_recognition_on(pool).await {
        return Ok(());
    }
    super::commands::save_voice(pool, model, person, &centroid).await
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequest {
    pub meet_name: String,
    pub person: String,
}

/// «Прив'язати позначені»: each account's voice in this meeting gets the
/// person's name, the account is linked and the voice remembered
pub async fn link_in_meeting(pool: &SqlitePool, model: &str, meeting_id: &str, links: &[LinkRequest]) -> Result<usize> {
    let mut done = 0;
    for l in links {
        let person = l.person.trim();
        if person.is_empty() {
            continue;
        }
        let rows = sqlx::query("SELECT label, name, suggested FROM meeting_speakers WHERE meeting_id = ? AND meet_name = ?").bind(meeting_id).bind(&l.meet_name).fetch_all(pool).await?;
        for r in rows {
            let label: String = r.get("label");
            let name: Option<String> = r.get("name");
            let suggested: Option<String> = r.get("suggested");
            if name.as_deref() == Some(person) {
                // Already shown so (found by voice): only the voice is remembered
                remember_voice(pool, model, meeting_id, &label, person).await?;
            } else {
                let shown = name.or_else(|| suggested.as_deref().map(super::names::unconfirmed)).unwrap_or_else(|| label.clone());
                rename_with(pool, model, meeting_id, &shown, person).await?;
            }
        }
        link(pool, &l.meet_name, Some(person)).await?;
        let _ = sqlx::query("UPDATE meeting_speakers SET name_source = ? WHERE meeting_id = ? AND meet_name = ?").bind(LINK).bind(meeting_id).bind(&l.meet_name).execute(pool).await;
        done += 1;
    }
    Ok(done)
}

/// A voice of a meeting next to the saved people, for its card in «Спікери»
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceMatch {
    pub name: String,
    pub similarity: f32,
    /// high, medium, low
    pub level: String,
}

pub fn level_of(similarity: f32) -> &'static str {
    if similarity >= NAME_SIMILARITY {
        "high"
    } else if similarity >= UNSURE_SIMILARITY {
        "medium"
    } else {
        "low"
    }
}

pub async fn voice_matches(pool: &SqlitePool, model: &str, meeting_id: &str, label: &str) -> Result<Vec<VoiceMatch>> {
    let centroid: Option<Vec<u8>> = sqlx::query_scalar("SELECT centroid FROM meeting_speakers WHERE meeting_id = ? AND (label = ? OR name = ?)")
        .bind(meeting_id)
        .bind(label)
        .bind(label)
        .fetch_optional(pool)
        .await?;
    let centroid = centroid.map(|b| from_blob(&b)).unwrap_or_default();
    let people = profiles(pool, model).await;
    Ok(closest(&centroid, &people).into_iter().map(|(name, similarity)| VoiceMatch { level: level_of(similarity).into(), name, similarity }).collect())
}

fn model_of<R: Runtime>(app: &AppHandle<R>) -> String {
    models_dir(app).map(|d| model_id(&d)).unwrap_or_else(|| "emb".into())
}

#[tauri::command]
pub async fn get_meet_accounts<R: Runtime>(app: AppHandle<R>) -> Result<Vec<MeetAccount>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    accounts_with_hints(&pool, &model_of(&app)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_meet_account<R: Runtime>(app: AppHandle<R>, meet_name: String, person: Option<String>) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    let person = person.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    link(&pool, &meet_name, person.as_deref()).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_meet_link_candidates<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<Vec<LinkCandidate>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    link_candidates(&pool, &model_of(&app), &meeting_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn link_meet_accounts<R: Runtime>(app: AppHandle<R>, meeting_id: String, links: Vec<LinkRequest>) -> Result<usize, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    link_in_meeting(&pool, &model_of(&app), &meeting_id, &links).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_speaker_voice_matches<R: Runtime>(app: AppHandle<R>, meeting_id: String, label: String) -> Result<Vec<VoiceMatch>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    voice_matches(&pool, &model_of(&app), &meeting_id, &label).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, v: Vec<f32>) -> VoiceProfile {
        VoiceProfile { name: name.into(), embedding: v, meetings: 3, role: None }
    }

    #[test]
    fn offers_follow_tile_name_then_voice() {
        let people = vec![person("Перший", vec![1.0, 0.0, 0.0]), person("Другий", vec![0.0, 1.0, 0.0]), person("Третій", vec![0.0, 0.0, 1.0])];
        let names: Vec<String> = people.iter().map(|p| p.name.clone()).chain(["Петро Тестовий".to_string()]).collect();
        // A sure voice alone is offered, not ticked
        assert_eq!(offer("Інна Зразкова", &[0.95, 0.31, 0.0], &people, &names, &[]), (Some("Перший".into()), "voice", false));
        // ...and not at all when that person has an account of their own
        assert_eq!(offer("Інна Зразкова", &[0.95, 0.31, 0.0], &people, &names, &["Перший".into()]), (None, "none", false));
        // The same name and the voice agrees
        assert_eq!(offer("Другий", &[0.1, 0.99, 0.0], &people, &names, &[]), (Some("Другий".into()), "name", true));
        // The same name, the voice says nothing either way
        assert_eq!(offer("другий", &[], &people, &names, &[]), (Some("Другий".into()), "name", true));
        // The same name in Latin letters
        assert_eq!(offer("Petro Testovyi", &[], &people, &names, &[]), (Some("Петро Тестовий".into()), "name", true));
        // The same name, but the voice is someone else's: the voice is offered
        assert_eq!(offer("Другий", &[0.99, 0.1, 0.0], &people, &names, &[]), (Some("Перший".into()), "voice", false));
        // A similar voice only
        assert_eq!(offer("Олена Тестова", &[0.55, 0.5, 0.6], &people, &names, &[]), (Some("Третій".into()), "maybe", false));
        // No one
        assert_eq!(offer("Інша Особа", &[-0.5, -0.5, 0.3], &people, &names, &[]), (None, "none", false));
        assert_eq!(level_of(0.7), "high");
        assert_eq!(level_of(0.55), "medium");
    }

    #[test]
    fn tile_names_match_saved_names_in_either_script() {
        let people: Vec<String> = ["Петро Тестовий", "Олександр Зразковський", "Шевчук", "Ганна", "Тест", "Іван Коваль", "Іван Ковальчук"].iter().map(|s| s.to_string()).collect();
        assert_eq!(person_by_name("Petro Testovyi", &people).as_deref(), Some("Петро Тестовий"));
        assert_eq!(person_by_name("petro testovy (Ви)", &people).as_deref(), Some("Петро Тестовий"));
        assert_eq!(person_by_name("Oleksandr Zrazkovsky", &people).as_deref(), Some("Олександр Зразковський"));
        assert_eq!(person_by_name("Alexander Zrazkovskiy", &people), None, "a first name spelt otherwise is a different word");
        assert_eq!(person_by_name("Mykola Shevchuk", &people).as_deref(), Some("Шевчук"));
        assert_eq!(person_by_name("Mykola Schewtschuk", &people), None);
        assert_eq!(person_by_name("ПЕТРО ТЕСТОВИЙ", &people).as_deref(), Some("Петро Тестовий"));
        // A first name alone tells no one apart; a short name is not guessed
        assert_eq!(person_by_name("Hanna Prykladna", &people), None);
        assert_eq!(person_by_name("Taras Testenko", &people), None);
        // Two people fit: no one is offered
        assert_eq!(person_by_name("Ivan Koval Kovalchuk", &people), None);
        assert_eq!(person_by_name("Ivan Koval", &people).as_deref(), Some("Іван Коваль"));
        assert_eq!(sound_key("Ковальчук"), sound_key("Kovalchuk"));
        assert_eq!(sound_key("Зразковський"), sound_key("Zrazkovsky"));
        assert_eq!(sound_key("Григорій"), sound_key("Hryhorii"));
        assert_eq!(account_key("  Petro   Testovyi (Presenting) "), "petro testovyi");
    }

    fn resolve_one(links: &[(&str, &str)], people: &[&str], voice: Option<&str>, tile: &str) -> (Option<String>, Option<&'static str>, Option<String>) {
        let links: HashMap<String, String> = links.iter().map(|(m, p)| (account_key(m), p.to_string())).collect();
        let people: Vec<String> = people.iter().map(|s| s.to_string()).collect();
        let mut known = vec![voice.map(String::from)];
        let (source, suggested) = resolve_with(&links, &people, &mut known, &[Some(tile.into())], &[false], &[vec![]], &[]);
        (known[0].clone(), source.get(&0).copied(), suggested.get(&0).cloned())
    }

    #[test]
    fn a_new_account_is_never_named_by_voice_alone() {
        // The voice is like someone else's: the tile's name is offered, not the voice's
        assert_eq!(resolve_one(&[], &["Тест", "Зразок"], Some("Зразок"), "Taras Testenko"), (None, Some(MEET), Some("Taras Testenko".into())));
        assert_eq!(resolve_one(&[], &["Тест", "Зразок"], Some("Зразок?"), "Taras Testenko"), (None, Some(MEET), Some("Taras Testenko".into())));
        // Once linked (named by hand once), the account names its person at once
        assert_eq!(resolve_one(&[("Taras Testenko", "Тест")], &["Тест", "Зразок"], Some("Зразок"), "taras testenko (Ви)"), (Some("Тест".into()), Some(LINK), None));
        // The tile names a saved person: offered; with the voice agreeing: named
        assert_eq!(resolve_one(&[], &["Петро Тестовий", "Зразок"], Some("Зразок"), "Petro Testovyi"), (None, Some(SAME_NAME), Some("Петро Тестовий".into())));
        assert_eq!(resolve_one(&[], &["Петро Тестовий"], Some("Петро Тестовий"), "Petro Testovyi"), (Some("Петро Тестовий".into()), Some(VOICE), None));
    }

    #[test]
    fn a_linked_person_is_not_also_another_voice() {
        let links: HashMap<String, String> = [(account_key("Taras Testenko"), "Тест".to_string())].into_iter().collect();
        let mut known = vec![Some("Зразок".to_string()), Some("Тест".to_string())];
        let (source, _) = resolve_with(&links, &[], &mut known, &[Some("Taras Testenko".into()), None], &[false, false], &[vec![], vec![]], &[]);
        assert_eq!(known, vec![Some("Тест".to_string()), None]);
        assert_eq!(source.get(&0), Some(&LINK));
        assert_eq!(source.get(&1), None);
    }
}
