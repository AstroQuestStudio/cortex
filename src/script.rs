//! Mode script (`cortex run` / MCP `cortex_run`) : l'agent envoie UN petit programme déclaratif
//! (JSON) au lieu de N appels d'outils ; seul le résultat utile revient. Voir `docs/RUN.md`.
//!
//! Pas d'exécution de code arbitraire : un tableau d'étapes `{id, tool, args, keep}`, des
//! variables `$<id>.ids[n]` / `.text` / `.lines[n]` / `.files[n]`, un `return` + un `budget`.
//! Les étapes appellent les MÊMES outils que la CLI et le MCP (aucune seconde implémentation) :
//! l'exécuteur est injecté (`Executeur`), en production c'est le dispatcheur MCP, en test un faux.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Nombre maximal d'étapes d'un script.
pub const MAX_ETAPES: usize = 20;
/// Durée maximale d'un script (contrôlée avant chaque étape).
pub const DELAI: Duration = Duration::from_secs(10);
/// Budget de retour par défaut (jetons, ≈ caractères / 4) quand le script n'en donne pas.
pub const BUDGET_DEFAUT: usize = 4000;

/// Réduction de la sortie d'une étape, appliquée dans cet ordre : ids, grep, lines, max_tokens.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Keep {
    pub ids: Option<usize>,
    pub lines: Option<usize>,
    pub grep: Option<String>,
    pub max_tokens: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Etape {
    pub id: String,
    pub tool: String,
    pub args: Value,
    pub keep: Keep,
}

#[derive(Debug, Default)]
pub struct Script {
    pub etapes: Vec<Etape>,
    pub retour: Option<Vec<String>>,
    pub budget: Option<usize>,
    pub allow_write: bool,
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Statut {
    Ok,
    Erreur(String),
    Saute(String),
}

#[derive(Debug, Clone)]
pub struct Resultat {
    pub id: String,
    pub tool: String,
    pub statut: Statut,
    /// Sortie complète de l'outil (sert aux variables).
    pub complet: String,
    /// Sortie après `keep` (ce qui compte pour le retour).
    pub affiche: String,
}

#[derive(Debug)]
pub struct Rapport {
    pub texte: String,
    pub etapes: Vec<Resultat>,
}

/// Appelle un outil MCP (`cortex_find`, …) avec ses arguments.
pub type Executeur<'a> = &'a mut dyn FnMut(&str, &Value) -> Result<String, String>;

// ─── Outils autorisés ───────────────────────────────────────────────────────────────────────

/// (nom court, nom MCP, arguments, une ligne). Sert à la fois d'allowlist et de `help`.
const OUTILS: &[(&str, &str, &str, &str)] = &[
    ("find", "cortex_find", "question", "where is X? ranked ids for a question (FR/EN)"),
    ("ask", "cortex_ask", "question", "find+card+read in one answer under a budget"),
    ("card", "cortex_card", "cible", "signature, role, callers, callees, tests of a symbol"),
    ("outline", "cortex_outline", "cible", "what a file contains (symbols with lines)"),
    ("read", "cortex_read", "cible, contexte?, around?", "exact numbered lines of a symbol or range"),
    ("overview", "cortex_overview", "dossier", "how a folder/module works"),
    ("impact", "cortex_impact", "cible, profondeur?, tests?", "what breaks if I change it; tests:true = tests to run"),
    ("path", "cortex_path", "de, vers", "how A reaches B (call path)"),
    ("changed", "cortex_changed", "", "uncommitted work with callers and tests"),
    ("trace", "cortex_trace", "pile", "error stack to source symbols"),
    ("pack", "cortex_pack", "tache", "minimal context of a task (files, symbols, tests)"),
    ("grep", "cortex_grep", "needle, max?", "exact text with its enclosing symbol"),
    ("peek", "cortex_peek", "file, question?", "the right spot of a big text file"),
    ("files", "cortex_files", "pattern, max?", "files by fragment or glob"),
    ("docs", "cortex_docs", "question, source?", "offline docs of an external library"),
    ("docs_list", "cortex_docs_list", "", "scraped docs available"),
    ("list", "cortex_list", "", "indexed projects"),
    ("registre", "cortex_registre", "mission", "what other agents already read"),
    ("ui", "cortex_ui", "text|testid|aria|id|component", "from what is on screen to the code"),
    ("edit", "cortex_edit", "edits|text", "atomic edits; needs allow_write:true"),
    ("help", "", "", "this list"),
];

/// Alias acceptés pour les arguments (canonique, alias…) par outil MCP.
fn alias_args(mcp: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match mcp {
        "cortex_find" | "cortex_ask" | "cortex_docs" => &[("question", &["q", "query", "text"])],
        "cortex_card" | "cortex_outline" | "cortex_read" | "cortex_impact" => {
            &[("cible", &["id", "target", "symbol", "file", "path"])]
        }
        "cortex_explain" | "cortex_context" => &[("symbol", &["id", "cible", "target"])],
        "cortex_overview" => &[("dossier", &["dir", "folder", "path"])],
        "cortex_path" => &[("de", &["from", "a"]), ("vers", &["to", "b"])],
        "cortex_grep" => &[("needle", &["q", "pattern", "text", "query"])],
        "cortex_files" => &[("pattern", &["q", "glob", "name"])],
        "cortex_pack" => &[("tache", &["task", "q", "question"])],
        "cortex_peek" => &[("file", &["path"])],
        "cortex_trace" => &[("pile", &["stack"])],
        _ => &[],
    }
}

/// Nom MCP d'un outil du script (`find`, `cortex_find`, `docs-list`…). `help` → `Some("")`.
pub fn nom_mcp(tool: &str) -> Option<&'static str> {
    let t = tool.trim().trim_start_matches("cortex_").replace('-', "_");
    let t = match t.as_str() {
        "query" => "find",
        "explain" | "context" => return OUTILS.iter().find(|o| o.0 == "card").map(|o| o.1),
        x => x,
    };
    OUTILS.iter().find(|o| o.0 == t).map(|o| o.1)
}

/// Les arguments d'une étape, avec les alias (`q`, `id`, `from`…) ramenés aux noms MCP.
pub fn normaliser_args(mcp: &str, args: &Value) -> Value {
    let mut a = args.clone();
    if let Some(o) = a.as_object_mut() {
        for (canon, alias) in alias_args(mcp) {
            if !o.contains_key(*canon) {
                if let Some(k) = alias.iter().find(|k| o.contains_key(**k)) {
                    if let Some(v) = o.remove(*k) {
                        o.insert((*canon).to_string(), v);
                    }
                }
            }
        }
    }
    a
}

/// Sortie de `{"tool":"help"}` : la « recherche d'outils ».
pub fn aide() -> String {
    let mut s = String::from("cortex_run tools (script = JSON array of steps {id, tool, args, keep}):\n");
    for (nom, _, args, ligne) in OUTILS.iter().filter(|o| o.0 != "help") {
        s.push_str(&format!("{nom}({args}) {ligne}\n"));
    }
    s.push_str("vars: $<id>.ids[n] | .text | .lines[n] | .files[n]; alias args: q, id, from, to\n");
    s.push_str("keep: {ids:N, grep:\"text\", lines:N, max_tokens:N}; end with {\"return\":[ids],\"budget\":tokens}\n");
    s.push_str("top level: {\"allow_write\":true} for edit, {\"project\":\"P\"} default project; max 20 steps, 10 s\n");
    s
}

// ─── Parseur ────────────────────────────────────────────────────────────────────────────────

fn nom_valide(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn entier(v: &Value, ctx: &str) -> Result<usize, String> {
    v.as_u64().map(|n| n as usize).ok_or_else(|| format!("{ctx} : entier positif attendu"))
}

fn parse_keep(v: &Value, ctx: &str) -> Result<Keep, String> {
    let o = v.as_object().ok_or_else(|| format!("{ctx} : keep doit être un objet"))?;
    let mut k = Keep::default();
    for (cle, val) in o {
        match cle.as_str() {
            "ids" => k.ids = Some(entier(val, &format!("{ctx} keep.ids"))?),
            "lines" => k.lines = Some(entier(val, &format!("{ctx} keep.lines"))?),
            "max_tokens" => k.max_tokens = Some(entier(val, &format!("{ctx} keep.max_tokens"))?),
            "grep" => {
                k.grep = Some(val.as_str().ok_or_else(|| format!("{ctx} keep.grep : texte attendu"))?.to_string())
            }
            autre => return Err(format!("{ctx} : clé keep inconnue « {autre} » (ids, lines, grep, max_tokens)")),
        }
    }
    Ok(k)
}

/// Lit un script : tableau d'étapes, ou objet `{steps, return, budget, allow_write, project}`,
/// ou texte JSON de l'un des deux (cas du MCP).
pub fn parse_valeur(v: &Value) -> Result<Script, String> {
    if let Some(s) = v.as_str() {
        return parse(s);
    }
    let mut sc = Script::default();
    let (elements, config): (&Vec<Value>, Option<&serde_json::Map<String, Value>>) = match v {
        Value::Array(a) => (a, None),
        Value::Object(o) => match o.get("steps").and_then(|s| s.as_array()) {
            Some(a) => (a, Some(o)),
            None => return Err("script : tableau d'étapes attendu (ou objet avec « steps »)".into()),
        },
        _ => return Err("script : tableau d'étapes attendu".into()),
    };
    let mut configs: Vec<&serde_json::Map<String, Value>> = config.into_iter().collect();
    let mut ids_vus: HashSet<String> = HashSet::new();
    let mut n_etapes = 0usize;
    for (i, el) in elements.iter().enumerate() {
        let o = el.as_object().ok_or_else(|| format!("élément n°{} : objet attendu", i + 1))?;
        if !o.contains_key("tool") {
            // élément de configuration : return / budget / allow_write / project
            for k in o.keys() {
                if !matches!(k.as_str(), "return" | "budget" | "allow_write" | "project") {
                    return Err(format!("élément n°{} : ni « tool » ni « return » (clé « {k} »)", i + 1));
                }
            }
            configs.push(o);
            continue;
        }
        n_etapes += 1;
        let ctx = format!("étape n°{}", n_etapes);
        for k in o.keys() {
            if !matches!(k.as_str(), "id" | "tool" | "args" | "keep") {
                return Err(format!("{ctx} : clé inconnue « {k} » (id, tool, args, keep)"));
            }
        }
        let tool = o["tool"].as_str().ok_or_else(|| format!("{ctx} : « tool » doit être un texte"))?.to_string();
        let id = match o.get("id") {
            Some(x) => x.as_str().ok_or_else(|| format!("{ctx} : « id » doit être un texte"))?.to_string(),
            None => format!("s{n_etapes}"),
        };
        if !nom_valide(&id) {
            return Err(format!("{ctx} : id « {id} » invalide (lettres, chiffres, _)"));
        }
        if !ids_vus.insert(id.clone()) {
            return Err(format!("{ctx} : id « {id} » en double"));
        }
        let args = match o.get("args") {
            None | Some(Value::Null) => json!({}),
            Some(a) if a.is_object() => a.clone(),
            Some(_) => return Err(format!("{ctx} : « args » doit être un objet")),
        };
        let keep = match o.get("keep") {
            None | Some(Value::Null) => Keep::default(),
            Some(k) => parse_keep(k, &ctx)?,
        };
        sc.etapes.push(Etape { id, tool, args, keep });
    }
    if sc.etapes.is_empty() {
        return Err("script vide : au moins une étape (« tool ») est requise".into());
    }
    if sc.etapes.len() > MAX_ETAPES {
        return Err(format!("{} étapes : maximum {MAX_ETAPES}", sc.etapes.len()));
    }
    for c in configs {
        if let Some(r) = c.get("return") {
            let liste: Vec<String> = match r {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a
                    .iter()
                    .map(|x| x.as_str().map(String::from).ok_or_else(|| "return : liste d'ids (textes) attendue".to_string()))
                    .collect::<Result<_, _>>()?,
                _ => return Err("return : liste d'ids attendue".into()),
            };
            for id in &liste {
                if !ids_vus.contains(id) {
                    return Err(format!("return : l'étape « {id} » n'existe pas"));
                }
            }
            sc.retour = Some(liste);
        }
        if let Some(b) = c.get("budget") {
            sc.budget = Some(entier(b, "budget")?);
        }
        if let Some(w) = c.get("allow_write") {
            sc.allow_write = w.as_bool().ok_or("allow_write : booléen attendu")?;
        }
        if let Some(p) = c.get("project") {
            sc.project = Some(p.as_str().ok_or("project : texte attendu")?.to_string());
        }
    }
    Ok(sc)
}

pub fn parse(src: &str) -> Result<Script, String> {
    let v: Value = serde_json::from_str(src.trim()).map_err(|e| format!("script : JSON invalide ({e})"))?;
    if v.is_string() {
        return Err("script : JSON invalide (texte imbriqué)".into());
    }
    parse_valeur(&v)
}

// ─── Extraction (ids, fichiers, lignes) et `keep` ───────────────────────────────────────────

/// Identifiants stables (`S:`, `D:`, `F:`) d'une sortie, dans l'ordre, sans doublon : la même
/// extraction que le banc d'agent.
pub fn identifiants(sortie: &str) -> Vec<String> {
    crate::banc_agent::identifiants(sortie)
}

fn chemin_de_id(id: &str) -> Option<String> {
    let r = id.get(2..)?;
    Some(r.split('#').next().unwrap_or(r).to_string())
}

/// Fichiers cités par une sortie : chemin des ids, plus les lignes qui commencent par un chemin
/// nu (`cortex_files`, `cortex_grep`), sans doublon.
pub fn fichiers(sortie: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut ajoute = |p: String| {
        if !p.is_empty() && !v.contains(&p) {
            v.push(p);
        }
    };
    for l in sortie.lines() {
        let t = l.split_whitespace().next().unwrap_or("");
        if t.starts_with("S:") || t.starts_with("D:") || t.starts_with("F:") {
            if let Some(p) = chemin_de_id(t.trim_end_matches([':', ',', '.', ';'])) {
                ajoute(p);
            }
        } else if (t.contains('/') || t.rsplit_once('.').is_some_and(|(a, e)| !a.is_empty() && e.len() <= 5 && !e.is_empty()))
            && !l.starts_with(' ')
            && !t.ends_with(':')
            && t.chars().all(|c| c.is_alphanumeric() || "/._-\\:".contains(c))
        {
            let sans_ligne = match t.rsplit_once(':') {
                Some((p, n)) if n.chars().all(|c| c.is_ascii_digit() || c == '-') && !p.is_empty() => p,
                _ => t,
            };
            ajoute(sans_ligne.replace('\\', "/"));
        }
    }
    for id in identifiants(sortie) {
        if let Some(p) = chemin_de_id(&id) {
            ajoute(p);
        }
    }
    v
}

fn lignes_non_vides(s: &str) -> Vec<&str> {
    s.lines().filter(|l| !l.trim().is_empty()).collect()
}

/// Applique `keep` : ids, grep, lines, max_tokens, dans cet ordre. Une ligne « … (N lignes
/// omises) » dit ce qui a été retiré.
pub fn appliquer_keep(sortie: &str, k: &Keep) -> String {
    if *k == Keep::default() {
        return sortie.to_string();
    }
    let total = sortie.lines().count();
    let mut lignes: Vec<String> = sortie.lines().map(String::from).collect();
    if let Some(n) = k.ids {
        let tous = identifiants(sortie);
        let exclus: HashSet<String> = tous.into_iter().skip(n).collect();
        if !exclus.is_empty() {
            lignes.retain(|l| identifiants(l).iter().all(|i| !exclus.contains(i)));
        }
    }
    if let Some(m) = &k.grep {
        let m = m.to_lowercase();
        lignes.retain(|l| l.to_lowercase().contains(&m));
    }
    if let Some(n) = k.lines {
        lignes.truncate(n);
    }
    if let Some(n) = k.max_tokens {
        let cap = n * 4;
        let mut acc = 0usize;
        let mut garde = 0usize;
        for l in &lignes {
            let c = l.chars().count() + 1;
            if acc + c > cap {
                break;
            }
            acc += c;
            garde += 1;
        }
        if garde == 0 && !lignes.is_empty() && cap > 1 {
            // une seule ligne dépasse le plafond : on la coupe (seul cas qui coupe une ligne)
            let l: String = lignes[0].chars().take(cap.saturating_sub(1)).collect();
            lignes = vec![format!("{l}…")];
        } else {
            lignes.truncate(garde);
        }
    }
    let retire = total.saturating_sub(lignes.len());
    let mut out = lignes.join("\n");
    if retire > 0 {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("… ({retire} lignes omises)"));
    }
    out
}

// ─── Variables ──────────────────────────────────────────────────────────────────────────────

enum Dep {
    /// L'étape référencée a échoué ou a été sautée : on saute celle-ci.
    Echec(String),
    /// Référence invalide (étape inconnue, indice hors limites…) : erreur de cette étape.
    Invalide(String),
}

fn resoudre_variable(nom: &str, champ: &str, idx: Option<usize>, res: &HashMap<String, Resultat>) -> Result<String, Dep> {
    let r = res.get(nom).ok_or_else(|| Dep::Invalide(format!("${nom}.{champ} : étape « {nom} » inconnue ou pas encore exécutée")))?;
    if r.statut != Statut::Ok {
        return Err(Dep::Echec(nom.to_string()));
    }
    let hors = |n: usize, len: usize, c: &str| Dep::Invalide(format!("${nom}.{c}[{n}] : seulement {len} élément(s)"));
    match (champ, idx) {
        ("text", None) => Ok(r.complet.clone()),
        ("ids", Some(n)) => {
            let v = identifiants(&r.complet);
            v.get(n).cloned().ok_or_else(|| hors(n, v.len(), "ids"))
        }
        ("files", Some(n)) => {
            let v = fichiers(&r.complet);
            v.get(n).cloned().ok_or_else(|| hors(n, v.len(), "files"))
        }
        ("lines", Some(n)) => {
            let v = lignes_non_vides(&r.complet);
            v.get(n).map(|s| s.to_string()).ok_or_else(|| hors(n, v.len(), "lines"))
        }
        ("text", Some(_)) => Err(Dep::Invalide(format!("${nom}.text n'a pas d'indice"))),
        ("ids" | "files" | "lines", None) => Err(Dep::Invalide(format!("${nom}.{champ} demande un indice : ${nom}.{champ}[0]"))),
        _ => Err(Dep::Invalide(format!("${nom}.{champ} : champ inconnu (ids, text, lines, files)"))),
    }
}

/// Remplace toutes les variables d'un texte. `$$` donne un `$` littéral ; un `$` qui ne forme
/// pas une variable reste tel quel.
fn substituer_texte(s: &str, res: &HashMap<String, Resultat>) -> Result<String, Dep> {
    if !s.contains('$') {
        return Ok(s.to_string());
    }
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '$' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        if c.get(i + 1) == Some(&'$') {
            out.push('$');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < c.len() && (c[j].is_ascii_alphanumeric() || c[j] == '_') {
            j += 1;
        }
        let nom: String = c[i + 1..j].iter().collect();
        if nom.is_empty() || c.get(j) != Some(&'.') {
            out.push('$');
            i += 1;
            continue;
        }
        let mut k = j + 1;
        while k < c.len() && c[k].is_ascii_alphabetic() {
            k += 1;
        }
        let champ: String = c[j + 1..k].iter().collect();
        if !matches!(champ.as_str(), "ids" | "text" | "lines" | "files") {
            out.push('$');
            i += 1;
            continue;
        }
        let mut idx = None;
        if c.get(k) == Some(&'[') {
            let mut m = k + 1;
            while m < c.len() && c[m].is_ascii_digit() {
                m += 1;
            }
            if m > k + 1 && c.get(m) == Some(&']') {
                idx = c[k + 1..m].iter().collect::<String>().parse::<usize>().ok();
                k = m + 1;
            }
        }
        out.push_str(&resoudre_variable(&nom, &champ, idx, res)?);
        i = k;
    }
    Ok(out)
}

fn substituer(v: &Value, res: &HashMap<String, Resultat>) -> Result<Value, Dep> {
    Ok(match v {
        Value::String(s) => Value::String(substituer_texte(s, res)?),
        Value::Array(a) => Value::Array(a.iter().map(|x| substituer(x, res)).collect::<Result<_, _>>()?),
        Value::Object(o) => {
            let mut n = serde_json::Map::new();
            for (k, x) in o {
                n.insert(k.clone(), substituer(x, res)?);
            }
            Value::Object(n)
        }
        autre => autre.clone(),
    })
}

// ─── Exécution ──────────────────────────────────────────────────────────────────────────────

/// Exécute un script. Une étape en erreur ne fait pas échouer le script ; celles qui en
/// dépendent sont sautées.
pub fn run(script: &Script, exec: Executeur) -> Rapport {
    run_avec_delai(script, exec, DELAI)
}

pub fn run_avec_delai(script: &Script, exec: Executeur, delai: Duration) -> Rapport {
    let debut = Instant::now();
    let mut res: HashMap<String, Resultat> = HashMap::new();
    let mut ordre: Vec<String> = Vec::new();
    for e in &script.etapes {
        let fin = |statut: Statut, complet: String, affiche: String| Resultat {
            id: e.id.clone(),
            tool: e.tool.clone(),
            statut,
            complet,
            affiche,
        };
        let r = if debut.elapsed() > delai {
            fin(Statut::Saute(format!("délai de {} s dépassé", delai.as_secs())), String::new(), String::new())
        } else {
            executer_etape(script, e, &res, &mut *exec, &fin)
        };
        ordre.push(e.id.clone());
        res.insert(e.id.clone(), r);
    }
    let etapes: Vec<Resultat> = ordre.iter().filter_map(|i| res.remove(i)).collect();
    let texte = rendre(script, &etapes);
    Rapport { texte, etapes }
}

fn executer_etape(
    script: &Script,
    e: &Etape,
    res: &HashMap<String, Resultat>,
    exec: Executeur,
    fin: &dyn Fn(Statut, String, String) -> Resultat,
) -> Resultat {
    let Some(mcp) = nom_mcp(&e.tool) else {
        let msg = format!("erreur : outil inconnu « {} » ({{\"tool\":\"help\"}} liste les outils)", e.tool);
        return fin(Statut::Erreur(msg.clone()), msg.clone(), msg);
    };
    if mcp.is_empty() {
        let a = aide();
        return fin(Statut::Ok, a.clone(), appliquer_keep(&a, &e.keep));
    }
    if mcp == "cortex_edit" && !script.allow_write {
        let msg = "erreur : écriture refusée (le script doit déclarer \"allow_write\":true)".to_string();
        return fin(Statut::Erreur(msg.clone()), msg.clone(), msg);
    }
    let args = match substituer(&e.args, res) {
        Ok(a) => a,
        Err(Dep::Echec(dep)) => {
            let msg = format!("sautée : dépend de l'étape « {dep} » (erreur ou sautée)");
            return fin(Statut::Saute(msg.clone()), String::new(), msg);
        }
        Err(Dep::Invalide(m)) => {
            let msg = format!("erreur : {m}");
            return fin(Statut::Erreur(msg.clone()), msg.clone(), msg);
        }
    };
    let mut args = normaliser_args(mcp, &args);
    if let (Some(p), Some(o)) = (&script.project, args.as_object_mut()) {
        if !o.contains_key("project") && !matches!(mcp, "cortex_docs" | "cortex_docs_list" | "cortex_list" | "cortex_peek") {
            o.insert("project".into(), Value::String(p.clone()));
        }
    }
    match exec(mcp, &args) {
        Ok(sortie) => {
            let affiche = appliquer_keep(&sortie, &e.keep);
            fin(Statut::Ok, sortie, affiche)
        }
        Err(m) => {
            let msg = format!("erreur : {m}");
            fin(Statut::Erreur(msg.clone()), msg.clone(), msg)
        }
    }
}

/// Texte de retour : les étapes demandées (+ celles en erreur ou sautées, une ligne chacune),
/// tronquées au budget étape par étape, jamais au milieu d'une ligne.
fn rendre(script: &Script, etapes: &[Resultat]) -> String {
    let par_id: HashMap<&str, &Resultat> = etapes.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut a_rendre: Vec<&Resultat> = match &script.retour {
        Some(l) => l.iter().filter_map(|i| par_id.get(i.as_str()).copied()).collect(),
        None => etapes.iter().collect(),
    };
    for r in etapes {
        if r.statut != Statut::Ok && !a_rendre.iter().any(|x| x.id == r.id) {
            a_rendre.push(r);
        }
    }
    let budget = script.budget.unwrap_or(BUDGET_DEFAUT);
    let cap = budget * 4;
    let mut out = String::new();
    let mut omises: Vec<String> = Vec::new();
    let mut coupe = false;
    for r in a_rendre {
        if coupe {
            omises.push(r.id.clone());
            continue;
        }
        let entete = format!("== {} {}", r.id, r.tool);
        let corps: Vec<&str> = r.affiche.lines().collect();
        let taille = |n: usize| -> usize {
            entete.chars().count() + 1 + corps.iter().take(n).map(|l| l.chars().count() + 1).sum::<usize>()
        };
        let deja = out.chars().count();
        if deja + taille(corps.len()) <= cap {
            out.push_str(&entete);
            out.push('\n');
            for l in &corps {
                out.push_str(l);
                out.push('\n');
            }
            continue;
        }
        coupe = true;
        let mut n = 0;
        while n < corps.len() && deja + taille(n + 1) <= cap {
            n += 1;
        }
        if n == 0 {
            omises.push(r.id.clone());
            continue;
        }
        out.push_str(&entete);
        out.push('\n');
        for l in &corps[..n] {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(&format!("… ({} lignes omises)\n", corps.len() - n));
        omises.push(format!("{} (partielle)", r.id));
    }
    if !omises.is_empty() {
        out.push_str(&format!("[budget {budget} jetons atteint : étapes tronquées ou omises : {}]\n", omises.join(", ")));
    }
    out
}

/// Point d'entrée commun CLI/MCP : parse + exécute avec le vrai dispatcheur d'outils.
pub fn lancer(v: &Value, allow_write: Option<bool>, project: Option<String>) -> Result<Rapport, String> {
    let mut sc = parse_valeur(v)?;
    if let Some(w) = allow_write {
        sc.allow_write = sc.allow_write || w;
    }
    if sc.project.is_none() {
        sc.project = project;
    }
    let mut exec = |nom: &str, args: &Value| crate::mcp::appeler_outil(nom, args);
    Ok(run(&sc, &mut exec))
}

/// Comme `lancer`, mais JAMAIS en écriture : `allow_write` du script est ignoré (`cortex app`).
pub fn lancer_lecture_seule(v: &Value, project: Option<String>) -> Result<Rapport, String> {
    let mut sc = parse_valeur(v)?;
    sc.allow_write = false;
    if sc.project.is_none() {
        sc.project = project;
    }
    let mut exec = |nom: &str, args: &Value| crate::mcp::appeler_outil(nom, args);
    Ok(run(&sc, &mut exec))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Faux = Vec<(String, Value)>;

    fn jetons(s: &str) -> usize {
        s.chars().count().div_ceil(4)
    }

    fn faux_outil(appels: &mut Faux, nom: &str, args: &Value) -> Result<String, String> {
        appels.push((nom.to_string(), args.clone()));
        match nom {
            "cortex_find" => Ok("S:src/a.rs#alpha fn L1-5 — premier\nS:src/b.rs#beta fn L7-9 — second\nS:src/c.rs#gamma fn L2\nnext : card S:src/a.rs#alpha".into()),
            "cortex_card" => Ok(format!(
                "{} fn L1-5\nsig: pub fn alpha()\nrole: fait alpha\ncalls 2: S:src/b.rs#beta, S:src/d.rs#delta\ncalled by 1: S:src/e.rs#eps\nnext : read S:src/a.rs#alpha",
                args["cible"].as_str().unwrap_or("?")
            )),
            "cortex_files" => Ok("src/x.rs\nsrc/y/z.rs\nF:src/w.rs".into()),
            "cortex_boom" => Err("boom".into()),
            _ => Err(format!("outil de test inconnu {nom}")),
        }
    }

    fn lancer_faux(src: &str) -> (Rapport, Faux) {
        let sc = parse(src).unwrap();
        let mut appels: Faux = Vec::new();
        let mut ex = |n: &str, a: &Value| faux_outil(&mut appels, n, a);
        let r = run(&sc, &mut ex);
        (r, appels)
    }

    #[test]
    fn parse_tableau_et_objet() {
        let s = parse(r#"[{"id":"a","tool":"find","args":{"q":"x"},"keep":{"ids":1}},{"return":["a"],"budget":600}]"#).unwrap();
        assert_eq!(s.etapes.len(), 1);
        assert_eq!(s.retour, Some(vec!["a".to_string()]));
        assert_eq!(s.budget, Some(600));
        assert_eq!(s.etapes[0].keep.ids, Some(1));
        let o = parse(r#"{"steps":[{"tool":"list"}],"allow_write":true,"project":"P"}"#).unwrap();
        assert!(o.allow_write);
        assert_eq!(o.project.as_deref(), Some("P"));
        assert_eq!(o.etapes[0].id, "s1");
        // texte JSON imbriqué (MCP)
        assert!(parse_valeur(&Value::String(r#"[{"tool":"list"}]"#.into())).is_ok());
    }

    #[test]
    fn parse_erreurs_claires() {
        assert!(parse("pas du json").unwrap_err().contains("JSON invalide"));
        assert!(parse("[]").unwrap_err().contains("vide"));
        assert!(parse(r#"[{"tool":"find","id":"a"},{"tool":"find","id":"a"}]"#).unwrap_err().contains("en double"));
        assert!(parse(r#"[{"tool":"find","id":"a b"}]"#).unwrap_err().contains("invalide"));
        assert!(parse(r#"[{"tool":"find","oops":1}]"#).unwrap_err().contains("clé inconnue"));
        assert!(parse(r#"[{"tool":"find","keep":{"zzz":1}}]"#).unwrap_err().contains("keep inconnue"));
        assert!(parse(r#"[{"tool":"find","keep":{"lines":-2}}]"#).unwrap_err().contains("entier"));
        assert!(parse(r#"[{"tool":"find","id":"a"},{"return":["b"]}]"#).unwrap_err().contains("n'existe pas"));
        let trop: Vec<Value> = (0..21).map(|i| json!({"id": format!("e{i}"), "tool":"list"})).collect();
        assert!(parse(&Value::Array(trop).to_string()).unwrap_err().contains("maximum 20"));
    }

    #[test]
    fn variables_ids_text_lines_files() {
        let (r, appels) = lancer_faux(
            r#"[{"id":"a","tool":"find","args":{"q":"x"}},
                {"id":"b","tool":"card","args":{"id":"$a.ids[1]"}},
                {"id":"c","tool":"card","args":{"id":"avant $a.lines[2] après $a.files[2]"}},
                {"id":"d","tool":"files","args":{"q":"src"}},
                {"id":"e","tool":"card","args":{"id":"$d.files[2]"}}]"#,
        );
        assert!(r.etapes.iter().all(|e| e.statut == Statut::Ok), "{:?}", r.etapes);
        assert_eq!(appels[0].1["question"], "x"); // alias q -> question
        assert_eq!(appels[1].1["cible"], "S:src/b.rs#beta");
        assert_eq!(appels[2].1["cible"], "avant S:src/c.rs#gamma fn L2 après src/c.rs");
        assert_eq!(fichiers("src/x.rs\nsrc/y/z.rs\nF:src/w.rs"), vec!["src/x.rs", "src/y/z.rs", "src/w.rs"]);
        assert_eq!(appels[4].1["cible"], "src/w.rs");
        assert_eq!(substituer_texte("prix $$5 et $HOME", &HashMap::new()).ok().unwrap(), "prix $5 et $HOME");
    }

    #[test]
    fn erreur_isolee_et_dependants_sautes() {
        let (r, _) = lancer_faux(
            r#"[{"id":"a","tool":"boom"},{"id":"b","tool":"find","args":{"q":"x"}},
                {"id":"c","tool":"card","args":{"id":"$a.ids[0]"}},
                {"id":"d","tool":"card","args":{"id":"$b.ids[9]"}},
                {"id":"e","tool":"card","args":{"id":"$d.ids[0]"}},
                {"id":"f","tool":"card","args":{"id":"$b.ids[0]"}}]"#,
        );
        let st: Vec<&Statut> = r.etapes.iter().map(|e| &e.statut).collect();
        assert!(matches!(st[0], Statut::Erreur(m) if m.contains("outil inconnu")));
        assert_eq!(st[1], &Statut::Ok);
        assert!(matches!(st[2], Statut::Saute(m) if m.contains("« a »")));
        assert!(matches!(st[3], Statut::Erreur(m) if m.contains("seulement 3")));
        assert!(matches!(st[4], Statut::Saute(m) if m.contains("« d »")));
        assert_eq!(st[5], &Statut::Ok);
        assert!(r.texte.contains("== c card") && r.texte.contains("sautée : dépend"), "{}", r.texte);
    }

    #[test]
    fn erreur_de_l_outil_ne_casse_pas_le_script() {
        let sc = parse(r#"[{"id":"a","tool":"find","args":{"q":"x"}},{"id":"b","tool":"card","args":{"id":"$a.ids[0]"}}]"#).unwrap();
        let mut ex = |n: &str, _: &Value| -> Result<String, String> {
            if n == "cortex_find" {
                Err("pas d'index".into())
            } else {
                Ok("x".into())
            }
        };
        let r = run(&sc, &mut ex);
        assert!(r.texte.contains("erreur : pas d'index"), "{}", r.texte);
        assert!(r.texte.contains("sautée"), "{}", r.texte);
    }

    #[test]
    fn keep_ids_lines_grep_max_tokens() {
        let s = "S:a#x fn L1\nS:b#y fn L2\nS:c#z fn L3\nnext : card S:a#x";
        let k = |ids, lines, grep: Option<&str>, mt| Keep { ids, lines, grep: grep.map(String::from), max_tokens: mt };
        let o = appliquer_keep(s, &k(Some(1), None, None, None));
        assert_eq!(o, "S:a#x fn L1\nnext : card S:a#x\n… (2 lignes omises)");
        let o = appliquer_keep(s, &k(None, Some(2), None, None));
        assert_eq!(o, "S:a#x fn L1\nS:b#y fn L2\n… (2 lignes omises)");
        let o = appliquer_keep(s, &k(None, None, Some("FN L3"), None));
        assert_eq!(o, "S:c#z fn L3\n… (3 lignes omises)");
        // 6 jetons = 24 caractères : deux lignes de 12 caractères au plus
        let o = appliquer_keep(s, &k(None, None, None, Some(6)));
        assert_eq!(o, "S:a#x fn L1\nS:b#y fn L2\n… (2 lignes omises)");
        // une ligne unique trop longue est coupée
        let o = appliquer_keep(&"x".repeat(100), &k(None, None, None, Some(5)));
        assert_eq!(o.chars().count(), 20 - 1 + 1);
        // rien à retirer : pas de marqueur
        assert_eq!(appliquer_keep(s, &k(Some(10), Some(10), None, None)), s);
        assert_eq!(appliquer_keep(s, &Keep::default()), s);
    }

    #[test]
    fn keep_agit_sur_le_retour_pas_sur_les_variables() {
        let (r, appels) = lancer_faux(
            r#"[{"id":"a","tool":"find","args":{"q":"x"},"keep":{"ids":1}},
                {"id":"b","tool":"card","args":{"id":"$a.ids[1]"}},{"return":["a"]}]"#,
        );
        assert_eq!(appels[1].1["cible"], "S:src/b.rs#beta", "variables sur la sortie complète");
        assert!(!r.texte.contains("beta") && r.texte.contains("alpha"), "{}", r.texte);
        assert!(!r.texte.contains("== b"), "b non demandée : absente");
    }

    #[test]
    fn budget_tronque_par_etape_et_le_dit() {
        let long = (0..50).map(|i| format!("S:f.rs#g{i} fn L{i}")).collect::<Vec<_>>().join("\n");
        let sc = parse(r#"[{"id":"a","tool":"find"},{"id":"b","tool":"find"},{"id":"c","tool":"find"},{"return":["a","b","c"],"budget":60}]"#).unwrap();
        let mut ex = |_: &str, _: &Value| -> Result<String, String> { Ok(long.clone()) };
        let r = run(&sc, &mut ex);
        assert!(r.texte.chars().count() <= 60 * 4 + 200, "{}", r.texte.len());
        assert!(r.texte.contains("lignes omises"), "{}", r.texte);
        assert!(r.texte.contains("[budget 60 jetons atteint") && r.texte.contains("c"), "{}", r.texte);
        // jamais de ligne coupée : chaque ligne de corps est une ligne entière de la source
        for l in r.texte.lines().filter(|l| l.starts_with("S:")) {
            assert!(long.lines().any(|x| x == l), "ligne coupée : {l}");
        }
        // assez de budget : rien n'est dit
        let ok = parse(r#"[{"id":"a","tool":"find"},{"return":["a"],"budget":5000}]"#).unwrap();
        let r = run(&ok, &mut ex);
        assert!(!r.texte.contains("budget"), "{}", r.texte);
    }

    #[test]
    fn ecriture_refusee_sans_allow_write() {
        let (r, appels) = lancer_faux(r#"[{"id":"w","tool":"edit","args":{"text":"@ f"}}]"#);
        assert!(appels.is_empty());
        assert!(r.texte.contains("allow_write"), "{}", r.texte);
        let sc = parse(r#"{"allow_write":true,"steps":[{"id":"w","tool":"edit","args":{"text":"@ f"}}]}"#).unwrap();
        let mut vus = Vec::new();
        let mut ex = |n: &str, _: &Value| -> Result<String, String> {
            vus.push(n.to_string());
            Ok("ok".into())
        };
        run(&sc, &mut ex);
        assert_eq!(vus, vec!["cortex_edit"]);
    }

    #[test]
    fn help_outils_inconnus_et_refus_de_recursion() {
        let (r, appels) = lancer_faux(r#"[{"id":"h","tool":"help","keep":{"lines":3}},{"id":"r","tool":"run"},{"id":"w","tool":"web_fetch"}]"#);
        assert!(appels.is_empty());
        assert!(r.texte.contains("cortex_run tools") && r.texte.contains("find(question)"));
        assert!(r.texte.matches("outil inconnu").count() == 2, "{}", r.texte);
        assert_eq!(nom_mcp("cortex_find"), Some("cortex_find"));
        assert_eq!(nom_mcp("docs-list"), Some("cortex_docs_list"));
        assert_eq!(nom_mcp("query"), Some("cortex_find"));
        assert!(jetons(&aide()) < 500, "help court : {}", jetons(&aide()));
    }

    #[test]
    fn delai_depasse_saute_les_etapes() {
        let sc = parse(r#"[{"id":"a","tool":"find"},{"id":"b","tool":"find"}]"#).unwrap();
        let mut ex = |_: &str, _: &Value| -> Result<String, String> {
            std::thread::sleep(Duration::from_millis(30));
            Ok("S:a#b".into())
        };
        let r = run_avec_delai(&sc, &mut ex, Duration::from_millis(10));
        assert_eq!(r.etapes[0].statut, Statut::Ok);
        assert!(matches!(&r.etapes[1].statut, Statut::Saute(m) if m.contains("délai")), "{:?}", r.etapes[1].statut);
    }

    #[test]
    fn projet_par_defaut_injecte() {
        let sc = parse(r#"{"project":"P","steps":[{"id":"a","tool":"find","args":{"q":"x"}},{"id":"b","tool":"list"}]}"#).unwrap();
        let mut vus: Vec<Value> = Vec::new();
        let mut ex = |_: &str, a: &Value| -> Result<String, String> {
            vus.push(a.clone());
            Ok("x".into())
        };
        run(&sc, &mut ex);
        assert_eq!(vus[0]["project"], "P");
        assert!(vus[1].get("project").is_none());
    }
}
