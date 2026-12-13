//! «Робота з нарадами» in the report about the app: for every recording
//! since the first one, how much work it took after the recording. Numbers
//! and times only: a meeting is «Нарада N» in the order it was recorded,
//! never its title, words or people.
//!
//! The time spent is found from the moments the database already keeps:
//! a line checked, a span read, a change in the history of changes, a line
//! split or joined. Moments closer than [`GAP_MIN`] minutes belong to one
//! sitting; a sitting counts from its first moment to its last plus one
//! minute (the first line took time to read too). So it is an estimate, and
//! the report says so.

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

/// Moments further apart than this start a new sitting
pub const GAP_MIN: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sittings {
    pub count: usize,
    /// Active time, seconds
    pub secs: i64,
    pub first: Option<DateTime<Utc>>,
    pub last: Option<DateTime<Utc>>,
}

/// Sittings from the moments of work on one meeting, in any order
pub fn sittings(mut times: Vec<DateTime<Utc>>) -> Sittings {
    times.sort();
    let (Some(&first), Some(&last)) = (times.first(), times.last()) else { return Sittings::default() };
    let gap = chrono::Duration::minutes(GAP_MIN);
    let mut out = Sittings { count: 1, secs: 0, first: Some(first), last: Some(last) };
    let mut start = first;
    let mut prev = first;
    for &t in &times[1..] {
        if t - prev > gap {
            out.secs += (prev - start).num_seconds() + 60;
            out.count += 1;
            start = t;
        }
        prev = t;
    }
    out.secs += (prev - start).num_seconds() + 60;
    out
}

fn parse(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S%.f").ok().map(|n| n.and_utc()))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meeting {
    pub n: usize,
    /// The recording's folder on this Mac (to find its own journal; never written into the report)
    pub folder: Option<String>,
    pub recorded: Option<DateTime<Utc>>,
    /// Length of the transcript, seconds
    pub secs: f64,
    pub meet: bool,
    pub lines: i64,
    pub read: i64,
    pub heard: i64,
    pub edited: i64,
    pub marked: i64,
    /// Checked by «Позначити все перевіреним» (until 0.4.1)
    pub all: i64,
    /// Lines whose text differs from what was recognised
    pub changed: i64,
    pub speaker_by_hand: i64,
    pub excluded: i64,
    pub splits: i64,
    pub joins: i64,
    pub voices: i64,
    pub work: Sittings,
    /// Documents made for it (one per template), the newest update
    pub documents: i64,
    pub document_at: Option<DateTime<Utc>>,
    /// Seconds the newest document took to write, and its state
    pub document_secs: Option<f64>,
    pub document_state: Option<String>,
    pub approved: bool,
    /// Words of the lines checked by hand, and of them changed (as the
    /// learning report counts them, for every meeting)
    pub words: i64,
    pub words_changed: i64,
    /// From the recording's own journal (since 0.4.4; `None` without one):
    /// times a document was started for it, and of them written to the end
    pub document_runs: Option<(i64, i64)>,
}

impl Meeting {
    pub fn checked(&self) -> i64 {
        self.read + self.heard + self.edited + self.marked + self.all
    }
    /// Minutes of work per hour of recording
    pub fn per_hour(&self) -> Option<f64> {
        (self.secs >= 60.0 && self.work.secs > 0).then(|| self.work.secs as f64 / 60.0 / (self.secs / 3600.0))
    }
}

fn hm(secs: i64) -> String {
    let m = (secs + 30) / 60;
    if m >= 60 { format!("{} год {:02} хв", m / 60, m % 60) } else { format!("{m} хв") }
}

fn local(t: Option<DateTime<Utc>>) -> String {
    t.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "—".into())
}

fn hours_between(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> String {
    match (a, b) {
        (Some(a), Some(b)) if b >= a => {
            let m = (b - a).num_minutes();
            if m < 120 { format!("{m} хв") } else if m < 48 * 60 { format!("{} год", m / 60) } else { format!("{} дн", m / 60 / 24) }
        }
        _ => "—".into(),
    }
}

/// Documents started and written to the end, from a recording's own journal
/// (the lines `summary::service` writes; each new document for the meeting
/// is one more start)
pub fn document_runs(journal: &str) -> (i64, i64) {
    let started = journal.lines().filter(|l| l.contains("Starting background processing for meeting_id")).count();
    let saved = journal.lines().filter(|l| l.contains("Summary saved successfully")).count();
    (started as i64, saved as i64)
}

/// A share in per cent with one decimal and a decimal comma (as a table in
/// Ukrainian opens it), empty for nothing to divide
fn pct1(part: i64, whole: i64) -> String {
    if whole > 0 { format!("{:.1}", part as f64 * 100.0 / whole as f64).replace('.', ",") } else { String::new() }
}

/// One line a meeting, separated by «;» so it opens as a table too
pub fn table(meetings: &[Meeting]) -> String {
    let mut s = String::from(
        "Нарада;Записано;Тривалість, хв;Meet;Рядків;Перевірено;прочитано;прослухано;виправлено;позначено;усі одразу;Змінено текст;Спікер вручну;Не включено;Розрізано;Злито;Голосів;Сидінь;Робота, хв;Хв на годину запису;Від запису до першої дії;Від запису до останньої дії;Документів;Документ, с;Документ, стан;Затверджено;Слів у перевірених рядках;Змінено слів;Змінено слів, %;Документ починали, разів;Документ дописано, разів\n",
    );
    for m in meetings {
        s.push_str(&format!(
            "Нарада {};{};{:.0};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{:.0};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            m.n,
            local(m.recorded),
            m.secs / 60.0,
            if m.meet { "так" } else { "ні" },
            m.lines,
            m.checked(),
            m.read,
            m.heard,
            m.edited,
            m.marked,
            m.all,
            m.changed,
            m.speaker_by_hand,
            m.excluded,
            m.splits,
            m.joins,
            m.voices,
            m.work.count,
            m.work.secs as f64 / 60.0,
            m.per_hour().map(|x| format!("{x:.0}")).unwrap_or_default(),
            hours_between(m.recorded, m.work.first),
            hours_between(m.recorded, m.work.last),
            m.documents,
            m.document_secs.map(|x| format!("{x:.0}")).unwrap_or_default(),
            m.document_state.clone().unwrap_or_default(),
            if m.approved { "так" } else { "ні" },
            m.words,
            m.words_changed,
            pct1(m.words_changed, m.words),
            m.document_runs.map(|r| r.0.to_string()).unwrap_or_default(),
            m.document_runs.map(|r| r.1.to_string()).unwrap_or_default(),
        ));
    }
    s
}

/// Totals over a group of meetings, for the summary page
pub fn totals(title: &str, meetings: &[&Meeting]) -> String {
    if meetings.is_empty() {
        return format!("{title}: нарад немає\n");
    }
    let secs: f64 = meetings.iter().map(|m| m.secs).sum();
    let work: i64 = meetings.iter().map(|m| m.work.secs).sum();
    let lines: i64 = meetings.iter().map(|m| m.lines).sum();
    let checked: i64 = meetings.iter().map(|m| m.checked()).sum();
    let changed: i64 = meetings.iter().map(|m| m.changed).sum();
    let by_hand: i64 = meetings.iter().map(|m| m.speaker_by_hand).sum();
    let meet = meetings.iter().filter(|m| m.meet).count();
    let with_doc = meetings.iter().filter(|m| m.documents > 0).count();
    let approved = meetings.iter().filter(|m| m.approved).count();
    let worked: Vec<f64> = meetings.iter().filter_map(|m| m.per_hour()).collect();
    let mut s = format!("{title}\n");
    s.push_str(&format!("  Нарад: {} (у Meet: {meet}), запису: {}\n", meetings.len(), hm(secs as i64)));
    s.push_str(&format!("  Роботи з ними (приблизно): {}", hm(work)));
    if secs >= 60.0 && work > 0 {
        s.push_str(&format!(", {:.0} хв на годину запису", work as f64 / 60.0 / (secs / 3600.0)));
    }
    s.push('\n');
    if !worked.is_empty() {
        let mut w = worked.clone();
        w.sort_by(|a, b| a.total_cmp(b));
        s.push_str(&format!("  Хв на годину запису по нарадах: найменше {:.0}, середина {:.0}, найбільше {:.0}\n", w[0], w[w.len() / 2], w[w.len() - 1]));
    }
    if lines > 0 {
        s.push_str(&format!(
            "  Рядків: {lines}, перевірено {:.0}%, текст змінено в {:.0}%, спікера змінено вручну в {:.0}%\n",
            checked as f64 * 100.0 / lines as f64,
            changed as f64 * 100.0 / lines as f64,
            by_hand as f64 * 100.0 / lines as f64
        ));
    }
    let words: i64 = meetings.iter().map(|m| m.words).sum();
    let words_changed: i64 = meetings.iter().map(|m| m.words_changed).sum();
    if words > 0 {
        s.push_str(&format!("  Слів у перевірених рядках: {words}, змінено {}%\n", pct1(words_changed, words)));
    }
    s.push_str(&format!("  З документом: {with_doc}, затверджено: {approved}\n"));
    let runs: Vec<(i64, i64)> = meetings.iter().filter_map(|m| m.document_runs).filter(|r| r.0 > 0).collect();
    if !runs.is_empty() {
        let started: i64 = runs.iter().map(|r| r.0).sum();
        let saved: i64 = runs.iter().map(|r| r.1).sum();
        let again = runs.iter().filter(|r| r.0 > 1).count();
        s.push_str(&format!("  Документ починали {started} разів для {} нарад, дописано {saved}; більше одного разу для {again} нарад\n", runs.len()));
    }
    s
}

async fn times(pool: &SqlitePool, sql: &str, id: &str) -> Vec<DateTime<Utc>> {
    sqlx::query_scalar::<_, Option<String>>(sql).bind(id).fetch_all(pool).await.unwrap_or_default().into_iter().flatten().filter_map(|t| parse(&t)).collect()
}

/// Every meeting in the database, the oldest first
pub async fn meetings(pool: &SqlitePool) -> Vec<Meeting> {
    let rows: Vec<(String, String, Option<String>, String)> =
        sqlx::query_as("SELECT id, created_at, folder_path, COALESCE(status, 'draft') FROM meetings ORDER BY created_at").fetch_all(pool).await.unwrap_or_default();
    let mut out = Vec::with_capacity(rows.len());
    for (i, (id, created, folder, status)) in rows.into_iter().enumerate() {
        let mut m = Meeting { n: i + 1, recorded: parse(&created), approved: status == "approved", ..Default::default() };
        m.folder = folder.filter(|f| !f.is_empty());
        m.meet = m.folder.as_ref().is_some_and(|f| std::path::Path::new(f).join(crate::meet::frames::FOLDER_FILE).exists());
        if let Ok(row) = sqlx::query_as::<_, (i64, Option<f64>, i64, i64, i64, i64, i64, i64, i64)>(
            "SELECT COUNT(*), MAX(audio_end_time),
                COALESCE(SUM(review_kind = 'read'), 0), COALESCE(SUM(review_kind = 'heard'), 0), COALESCE(SUM(review_kind = 'edited'), 0),
                COALESCE(SUM(review_kind = 'marked'), 0), COALESCE(SUM(review_kind = 'all'), 0),
                COALESCE(SUM(original_transcript IS NOT NULL AND original_transcript <> transcript), 0), COALESCE(SUM(speaker_manual), 0)
             FROM transcripts WHERE meeting_id = ?",
        )
        .bind(&id)
        .fetch_one(pool)
        .await
        {
            (m.lines, _, m.read, m.heard, m.edited, m.marked, m.all, m.changed, m.speaker_by_hand) = row;
            m.secs = row.1.unwrap_or(0.0);
        }
        m.excluded = sqlx::query_scalar("SELECT COUNT(*) FROM segment_exclusions WHERE meeting_id = ?").bind(&id).fetch_one(pool).await.unwrap_or(0);
        if let Ok((s, j)) = sqlx::query_as::<_, (i64, i64)>("SELECT COALESCE(SUM(kind = 'split'), 0), COALESCE(SUM(kind = 'merge'), 0) FROM segment_edits WHERE meeting_id = ?").bind(&id).fetch_one(pool).await {
            (m.splits, m.joins) = (s, j);
        }
        m.voices = sqlx::query_scalar("SELECT COUNT(*) FROM meeting_speakers WHERE meeting_id = ?").bind(&id).fetch_one(pool).await.unwrap_or(0);
        let mut t = times(pool, "SELECT reviewed_at FROM transcripts WHERE meeting_id = ? AND review_kind IS NOT 'all'", &id).await;
        t.extend(times(pool, "SELECT created_at FROM segment_reviews WHERE meeting_id = ? AND kind IS NOT 'all'", &id).await);
        t.extend(times(pool, "SELECT created_at FROM edit_journal WHERE meeting_id = ?", &id).await);
        t.extend(times(pool, "SELECT created_at FROM segment_edits WHERE meeting_id = ?", &id).await);
        m.work = sittings(t);
        if let Ok((n, at)) = sqlx::query_as::<_, (i64, Option<String>)>("SELECT COUNT(*), MAX(updated_at) FROM document_variants WHERE meeting_id = ?").bind(&id).fetch_one(pool).await {
            m.documents = n;
            m.document_at = at.as_deref().and_then(parse);
        }
        if let Ok(Some((state, secs))) = sqlx::query_as::<_, (String, Option<f64>)>("SELECT status, processing_time FROM summary_processes WHERE meeting_id = ?").bind(&id).fetch_optional(pool).await {
            m.document_state = Some(state);
            m.document_secs = secs.filter(|s| *s > 0.0);
        }
        // Words as the learning report counts them, on the lines checked by
        // hand and kept in the transcript
        let checked = crate::speakers::lines::CHECKED_BY_HAND;
        let left_out = crate::speakers::lines::excluded_ids(pool, &id).await.unwrap_or_default();
        let rows: Vec<(String, Option<String>, Option<String>)> =
            sqlx::query_as(&format!("SELECT id, transcript, original_transcript FROM transcripts WHERE meeting_id = ? AND {checked}")).bind(&id).fetch_all(pool).await.unwrap_or_default();
        let lines: Vec<(String, Option<String>)> = rows.into_iter().filter(|(l, ..)| !left_out.contains(l)).map(|(_, now, heard)| (now.unwrap_or_default(), heard)).collect();
        let (words, changed) = crate::learning::corrected::count(&lines);
        (m.words, m.words_changed) = (words as i64, changed as i64);
        if let Some(folder) = m.folder.clone() {
            let journal = std::path::Path::new(&folder).join(crate::logfile::MEETING_FILE);
            m.document_runs = tokio::task::spawn_blocking(move || std::fs::read(&journal).ok().map(|b| document_runs(&String::from_utf8_lossy(&b)))).await.ok().flatten();
        }
        out.push(m);
    }
    out
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    Some(v[v.len() / 2])
}

/// Things worth a look, in plain words, from the numbers alone. Each says
/// what was counted; none is a verdict.
pub fn hints(meetings: &[Meeting], days: &[crate::chronicle::Day]) -> Vec<String> {
    let mut out = vec![];
    let since = Utc::now() - chrono::Duration::days(30);
    let (recent, older): (Vec<&Meeting>, Vec<&Meeting>) = meetings.iter().partition(|m| m.recorded.is_some_and(|t| t >= since));
    let rate = |ms: &[&Meeting]| median(ms.iter().filter_map(|m| m.per_hour()).collect());
    if let (Some(a), Some(b)) = (rate(&older), rate(&recent)) {
        if older.len() >= 3 && recent.len() >= 3 {
            let word = if b < a * 0.9 { "менше" } else if b > a * 1.1 { "більше" } else { "приблизно стільки ж" };
            out.push(format!("На годину запису за 30 днів іде {b:.0} хв роботи (середина), раніше {a:.0} хв: {word}."));
        }
    }
    let lines: i64 = meetings.iter().map(|m| m.lines).sum();
    if lines >= 200 {
        let by_hand: i64 = meetings.iter().map(|m| m.speaker_by_hand).sum();
        let changed: i64 = meetings.iter().map(|m| m.changed).sum();
        if by_hand * 10 >= lines {
            out.push(format!("Спікера змінено вручну в {:.0}% рядків: розпізнавання спікерів забирає помітну частину роботи.", by_hand as f64 * 100.0 / lines as f64));
        }
        out.push(format!("Текст змінено в {:.0}% рядків.", changed as f64 * 100.0 / lines as f64));
    }
    let untouched = recent.iter().filter(|m| m.lines > 0 && m.work.count == 0).count();
    if untouched > 0 {
        out.push(format!("Нарад за 30 днів без жодної перевірки чи правки: {untouched} з {}.", recent.len()));
    }
    if let Some(d) = median(recent.iter().filter_map(|m| Some((m.work.last? - m.recorded?).num_minutes() as f64 / 60.0)).collect()) {
        if d >= 24.0 {
            out.push(format!("Від запису до останньої правки минає {:.0} дн (середина за 30 днів).", d / 24.0));
        }
    }
    let many = recent.iter().filter(|m| m.work.count >= 4).count();
    if many > 0 {
        out.push(format!("Нарад за 30 днів, до яких поверталися 4 і більше разів: {many}."));
    }
    for v in crate::chronicle::by_version(days) {
        if v.crashes > 0 {
            out.push(format!("Версія {}: падінь {} за {} дн роботи.", v.version, v.crashes, v.days));
        }
    }
    let code = |c: &str| days.iter().filter_map(|d| d.codes.get(c)).sum::<u32>();
    if code("DOC-FAILED") > 0 {
        out.push(format!("Документ не вдалося створити {} раз(и).", code("DOC-FAILED")));
    }
    if let Some((k, n)) = crate::chronicle::summed(days, |d| &d.quick_closes).into_iter().next().filter(|(_, n)| *n >= 3) {
        out.push(format!("«{k}» закривали протягом 3 секунд {n} раз(и): можливо, відкривається випадково або не те, що очікували."));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(min: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-01T08:00:00Z").unwrap().with_timezone(&Utc) + chrono::Duration::minutes(min)
    }

    #[test]
    fn moments_close_together_make_one_sitting() {
        let s = sittings(vec![at(5), at(0), at(3)]);
        assert_eq!((s.count, s.secs), (1, 6 * 60));
        assert_eq!((s.first, s.last), (Some(at(0)), Some(at(5))));
    }

    #[test]
    fn a_long_pause_starts_a_new_sitting() {
        let s = sittings(vec![at(0), at(4), at(4 + GAP_MIN + 1), at(4 + GAP_MIN + 3)]);
        assert_eq!((s.count, s.secs), (2, (4 + 1 + 2 + 1) * 60));
    }

    #[test]
    fn no_moments_no_work() {
        assert_eq!(sittings(vec![]), Sittings::default());
    }

    #[test]
    fn database_and_rfc_times_are_read() {
        assert_eq!(parse("2026-12-01T08:00:00+00:00"), Some(at(0)));
        assert_eq!(parse("2026-12-01 08:00:00.000"), Some(at(0)));
        assert_eq!(parse("x"), None);
    }

    #[test]
    fn minutes_per_hour_of_recording() {
        let m = Meeting { secs: 1800.0, work: Sittings { count: 1, secs: 45 * 60, ..Default::default() }, ..Default::default() };
        assert_eq!(m.per_hour(), Some(90.0));
        let t = totals("Усього", &[&m]);
        assert!(t.contains("90 хв на годину запису"), "{t}");
    }

    #[test]
    fn hints_speak_of_speakers_by_hand_and_quick_closes() {
        let m = Meeting { n: 1, lines: 300, speaker_by_hand: 60, changed: 30, ..Default::default() };
        let mut d = crate::chronicle::Day::default();
        d.quick_closes.insert("Спікери".into(), 4);
        let h = hints(&[m], &[d]);
        assert!(h.iter().any(|x| x.contains("20% рядків")), "{h:?}");
        assert!(h.iter().any(|x| x.contains("«Спікери»")), "{h:?}");
    }

    #[test]
    fn document_starts_and_ends_are_counted_from_the_journal() {
        let j = "08:00 INFO Starting background processing for meeting_id: a\n08:12 INFO Summary saved successfully for meeting_id: a\n09:00 INFO Starting background processing for meeting_id: a\n";
        assert_eq!(document_runs(j), (2, 1));
        let m = Meeting { n: 1, words: 1000, words_changed: 44, document_runs: Some((2, 1)), ..Default::default() };
        let t = totals("Усього", &[&m]);
        assert!(t.contains("змінено 4,4%"), "{t}");
        assert!(t.contains("Документ починали 2 разів для 1 нарад, дописано 1; більше одного разу для 1 нарад"), "{t}");
        assert!(table(&[m]).lines().nth(1).unwrap().ends_with(";1000;44;4,4;2;1"));
    }

    #[test]
    fn the_table_has_no_titles_only_numbers() {
        let m = Meeting { n: 3, lines: 10, read: 7, ..Default::default() };
        let t = table(&[m]);
        assert!(t.lines().nth(1).unwrap().starts_with("Нарада 3;"));
        assert_eq!(t.lines().next().unwrap().split(';').count(), t.lines().nth(1).unwrap().split(';').count());
    }
}
