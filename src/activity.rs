//! Journal d'activité : une ligne JSON par appel d'outil (MCP ou CLI), pour que l'humain voie dans
//! `cortex app` ce que fait l'agent. Local (`<cortex_home>/activity.jsonl`), borné (les 500
//! dernières lignes sont gardées au-delà de 512 Ko), désactivable : `CORTEX_NO_ACTIVITY=1`.
//! Jamais de sortie d'outil dans le journal : l'outil, un résumé court de l'argument, la durée, la taille.

use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

const MAX_OCTETS: u64 = 512 * 1024;
const GARDER: usize = 500;

fn fichier() -> PathBuf {
    crate::index::cortex_home().join("activity.jsonl")
}

fn actif() -> bool {
    std::env::var_os("CORTEX_NO_ACTIVITY").is_none_or(|v| v.is_empty() || v == "0")
}

/// Résumé court (≤ 140 caractères) de l'argument principal d'un appel d'outil.
pub fn resume_args(args: &Value) -> String {
    let o = match args.as_object() {
        Some(o) => o,
        None => return String::new(),
    };
    for k in ["question", "q", "cible", "id", "symbol", "needle", "pattern", "dossier", "tache", "file", "de", "pile", "text"] {
        if let Some(s) = o.get(k).and_then(|v| v.as_str()) {
            let mut r: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some(v) = o.get("vers").and_then(|v| v.as_str()) {
                r = format!("{r} → {v}");
            }
            return r.chars().take(140).collect();
        }
    }
    if let Some(s) = o.get("script") {
        let n = s.as_array().map(|a| a.len()).or_else(|| s.get("steps").and_then(|x| x.as_array()).map(|a| a.len())).unwrap_or(0);
        return format!("script ({n} steps)");
    }
    String::new()
}

/// Ajoute une ligne au journal (silencieux en cas d'erreur : le journal ne doit jamais gêner un outil).
/// Identifiants (`S:…`, `F:…`) d'une sortie d'outil, les 24 premiers : les symboles CONSULTÉS, que
/// `cortex app` allume dans la vue Cerveau. Jamais le texte de la sortie.
pub fn ids_consultes(sortie: &str) -> Vec<String> {
    crate::banc_agent::identifiants(sortie).into_iter().take(24).collect()
}

pub fn enregistrer(source: &str, outil: &str, resume: &str, projet: &str, ms: f64, caracteres: usize, ids: &[String]) {
    if !actif() {
        return;
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let ligne = json!({ "t": t, "src": source, "tool": outil, "arg": resume, "project": projet, "ms": (ms * 10.0).round() / 10.0, "chars": caracteres, "ids": ids });
    let f = fichier();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::metadata(&f).is_ok_and(|m| m.len() > MAX_OCTETS) {
        if let Ok(txt) = std::fs::read_to_string(&f) {
            let lignes: Vec<&str> = txt.lines().collect();
            let debut = lignes.len().saturating_sub(GARDER);
            let _ = std::fs::write(&f, lignes[debut..].join("\n") + "\n");
        }
    }
    if let Ok(mut h) = std::fs::OpenOptions::new().create(true).append(true).open(&f) {
        let _ = writeln!(h, "{ligne}");
    }
}

/// Lignes ajoutées depuis l'octet `depuis` (`None` : les `n` dernières). Rend (lignes JSON, nouvel offset).
pub fn lire(depuis: Option<u64>, n: usize) -> (Vec<Value>, u64) {
    let Ok(mut h) = std::fs::File::open(fichier()) else { return (Vec::new(), 0) };
    let taille = h.metadata().map(|m| m.len()).unwrap_or(0);
    let mut tout = String::new();
    let debut = match depuis {
        Some(d) if d <= taille => d,
        _ => 0,
    };
    if h.seek(SeekFrom::Start(debut)).is_err() || h.read_to_string(&mut tout).is_err() {
        return (Vec::new(), taille);
    }
    let mut v: Vec<Value> = tout.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if depuis.is_none() || depuis > Some(taille) {
        let k = v.len().saturating_sub(n);
        v.drain(..k);
    }
    (v, taille)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_consultes_bornes_et_sans_texte() {
        let sortie = "S:a.ts#f fn L1 — role long\nS:b.ts#g fn L2\nnext : card S:a.ts#f\n";
        assert_eq!(ids_consultes(sortie), vec!["S:a.ts#f", "S:b.ts#g"]);
        let beaucoup: String = (0..60).map(|i| format!("S:f.ts#s{i} fn L{i}\n")).collect();
        assert_eq!(ids_consultes(&beaucoup).len(), 24);
    }

    #[test]
    fn resume_des_arguments() {
        assert_eq!(resume_args(&json!({ "question": "où  est\nX" })), "où est X");
        assert_eq!(resume_args(&json!({ "de": "a", "vers": "b" })), "a → b");
        assert_eq!(resume_args(&json!({ "script": [{}, {}] })), "script (2 steps)");
        assert_eq!(resume_args(&json!({})), "");
        assert_eq!(resume_args(&json!({ "question": "x".repeat(500) })).chars().count(), 140);
    }
}
