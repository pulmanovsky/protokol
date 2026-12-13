//! The words of the app's own interface, for the report about the app: a
//! button, screen or dialog is kept in it only under a name that is written
//! in the interface's code (`../src`), so nothing typed or recorded by a
//! person (a meeting's title, a name) can pass as a label.

use std::path::Path;

fn cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn keep(out: &mut Vec<String>, s: &str) {
    let t = s.trim().trim_end_matches(['…', ':', '.', ',']).trim();
    let n = t.chars().count();
    if (2..=80).contains(&n) && cyrillic(t) && !t.chars().any(|c| c.is_ascii_digit() || c == '\n' || c == '$' || c == '{' || c == '}' || c == '<' || c == '>') {
        out.push(t.to_string());
    }
}

/// Quoted strings and the text between tags, from one file
pub fn from_source(text: &str, out: &mut Vec<String>) {
    let b: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '\'' || c == '"' || c == '`' {
            let mut j = i + 1;
            let mut s = String::new();
            while j < b.len() && b[j] != c && b[j] != '\n' {
                if b[j] == '\\' && j + 1 < b.len() {
                    j += 1;
                }
                s.push(b[j]);
                j += 1;
            }
            keep(out, &s);
            i = j + 1;
        } else if c == '>' {
            let mut j = i + 1;
            // JSX text often starts on the line after its tag
            while j < b.len() && b[j].is_whitespace() {
                j += 1;
            }
            let mut s = String::new();
            while j < b.len() && b[j] != '<' && b[j] != '{' && b[j] != '\n' && b[j] != '>' {
                s.push(b[j]);
                j += 1;
            }
            keep(out, &s);
            i = j;
        } else {
            i += 1;
        }
    }
}

fn walk(dir: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "ts" || x == "tsx") {
            if let Ok(t) = std::fs::read_to_string(&p) {
                from_source(&t, out);
            }
        }
    }
}

pub fn write() {
    let src = Path::new("../src");
    println!("cargo:rerun-if-changed=../src");
    let mut out = vec![];
    walk(src, &mut out);
    out.sort();
    out.dedup();
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("ui-labels.txt");
    std::fs::write(dest, out.join("\n")).unwrap();
}
