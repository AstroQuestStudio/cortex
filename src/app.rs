//! `cortex app` : l'interface humaine de Cortex, une fenêtre sans barre de navigateur.
//!
//! Un petit serveur HTTP local (std::net, aucune dépendance) sert UN fichier HTML embarqué
//! (`viewer/app.html`) et une API JSON qui appelle directement les fonctions internes des outils
//! (le dispatcheur MCP) : aucun sous-processus, aucune seconde implémentation.
//!
//! Sécurité (voir `docs/APP.md`) : liaison 127.0.0.1 uniquement, port libre aléatoire, jeton
//! aléatoire par lancement, en-tête `Host` vérifié (DNS rebinding), `Origin` vérifié, aucun CORS,
//! CSP à nonce, aucun point d'écriture (GET partout ; le seul POST, `/api/script`, exécute un
//! script en LECTURE SEULE, `edit` refusé quoi que dise le script), tout est embarqué (hors ligne).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HTML: &str = include_str!("../viewer/app.html");
const BRAIN_JS: &str = include_str!("../viewer/brain.js");
const BRAIN_CSS: &str = include_str!("../viewer/brain.css");

/// La page complète : le HTML, plus le moteur de rendu du cerveau et son CSS (blocs dont l'export
/// HTML autonome relit le texte). Aucune URL externe, rien à télécharger.
fn page_html() -> String {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("CORTEX_APP_HTML") {
        // itération sur l'interface (builds de debug seulement) : les trois fichiers sont relus à chaque requête
        let dir = std::path::Path::new(&p).parent().map(|d| d.to_path_buf()).unwrap_or_default();
        if let Ok(h) = std::fs::read_to_string(&p) {
            let js = std::fs::read_to_string(dir.join("brain.js")).unwrap_or_else(|_| BRAIN_JS.to_string());
            let css = std::fs::read_to_string(dir.join("brain.css")).unwrap_or_else(|_| BRAIN_CSS.to_string());
            return h.replace("/*__BRAIN_JS__*/", &js).replace("/*__BRAIN_CSS__*/", &css);
        }
    }
    HTML.replace("/*__BRAIN_JS__*/", BRAIN_JS).replace("/*__BRAIN_CSS__*/", BRAIN_CSS)
}
const ICONE: &[u8] = include_bytes!("../viewer/cortex.ico");

const MAX_EN_TETES: usize = 32 * 1024;
const MAX_CORPS: usize = 64 * 1024;
const MAX_PARAM: usize = 2000;
const NB_THREADS: usize = 4;

/// Un seul appel d'outil à la fois : le contrôle de fraîcheur peut écrire un delta d'atlas.
static MOTEUR: Mutex<()> = Mutex::new(());

fn moteur() -> std::sync::MutexGuard<'static, ()> {
    MOTEUR.lock().unwrap_or_else(|e| e.into_inner())
}

// ─── HTTP minimal ───────────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Requete {
    pub methode: String,
    pub chemin: String,
    pub query: HashMap<String, String>,
    pub en_tetes: HashMap<String, String>,
    pub corps: Vec<u8>,
}

pub struct Reponse {
    pub statut: u16,
    pub type_mime: &'static str,
    pub corps: Vec<u8>,
    pub extra: Vec<(&'static str, String)>,
}

fn raison(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Error",
    }
}

fn texte(statut: u16, t: &str) -> Reponse {
    Reponse { statut, type_mime: "text/plain; charset=utf-8", corps: t.as_bytes().to_vec(), extra: Vec::new() }
}

fn json_rep(statut: u16, v: Value) -> Reponse {
    Reponse { statut, type_mime: "application/json; charset=utf-8", corps: v.to_string().into_bytes(), extra: Vec::new() }
}

fn erreur_json(statut: u16, msg: &str) -> Reponse {
    json_rep(statut, json!({ "ok": false, "error": msg }))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Décodage `%XX` (et `+` = espace si `plus`), UTF-8 tolérant.
pub fn decoder(s: &str, plus: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() && hex_val(b[i + 1]).is_some() && hex_val(b[i + 2]).is_some() => {
                out.push(hex_val(b[i + 1]).unwrap_or(0) * 16 + hex_val(b[i + 2]).unwrap_or(0));
                i += 3;
            }
            b'+' if plus => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Analyse une requête HTTP/1.1 déjà lue en entier (en-têtes + corps). Refuse tout ce qui est
/// ambigu : `Host` absent ou en double, ligne de requête invalide, version autre que HTTP/1.x.
pub fn parse_requete(brut: &[u8]) -> Result<Requete, (u16, &'static str)> {
    let fin = brut.windows(4).position(|w| w == b"\r\n\r\n").ok_or((400, "incomplete request"))?;
    let tete = std::str::from_utf8(&brut[..fin]).map_err(|_| (400, "bad encoding"))?;
    let mut lignes = tete.split("\r\n");
    let premiere = lignes.next().ok_or((400, "empty request"))?;
    let mut p = premiere.split(' ');
    let (methode, cible, version) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
    if methode.is_empty() || !cible.starts_with('/') || !version.starts_with("HTTP/1.") || p.next().is_some() {
        return Err((400, "bad request line"));
    }
    let mut en_tetes: HashMap<String, String> = HashMap::new();
    for l in lignes {
        let (k, v) = l.split_once(':').ok_or((400, "bad header"))?;
        let k = k.trim().to_ascii_lowercase();
        if en_tetes.insert(k.clone(), v.trim().to_string()).is_some() && (k == "host" || k == "content-length") {
            return Err((400, "duplicate header"));
        }
    }
    let (chemin_brut, query_brut) = cible.split_once('?').unwrap_or((cible, ""));
    let mut query = HashMap::new();
    for kv in query_brut.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        query.insert(decoder(k, true), decoder(v, true));
    }
    Ok(Requete { methode: methode.to_string(), chemin: decoder(chemin_brut, false), query, en_tetes, corps: brut[fin + 4..].to_vec() })
}

/// Lit une requête complète (en-têtes bornés, corps borné par `Content-Length`).
fn lire_requete(s: &mut TcpStream) -> Result<Requete, (u16, &'static str)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let fin = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_EN_TETES {
            return Err((413, "headers too large"));
        }
        match s.read(&mut tmp) {
            Ok(0) => return Err((400, "connection closed")),
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return Err((400, "read error")),
        }
    };
    let tete = String::from_utf8_lossy(&buf[..fin]).to_ascii_lowercase();
    let longueur = tete.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
    if longueur > MAX_CORPS {
        return Err((413, "body too large"));
    }
    while buf.len() < fin + longueur {
        match s.read(&mut tmp) {
            Ok(0) | Err(_) => return Err((400, "body truncated")),
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    buf.truncate(fin + longueur);
    parse_requete(&buf)
}

fn ecrire_reponse(s: &mut TcpStream, r: &Reponse) {
    let mut t = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n",
        r.statut,
        raison(r.statut),
        r.type_mime,
        r.corps.len()
    );
    for (k, v) in &r.extra {
        t.push_str(&format!("{k}: {v}\r\n"));
    }
    t.push_str("\r\n");
    let _ = s.write_all(t.as_bytes());
    let _ = s.write_all(&r.corps);
    let _ = s.flush();
}

// ─── Contexte et vérifications ──────────────────────────────────────────────────────────────

pub struct Ctx {
    pub port: u16,
    pub jeton: String,
    pub nonce: String,
    pub projet_defaut: Option<String>,
    pub dernier_appel: AtomicU64,
}

fn maintenant_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn aleatoire_hex(octets: usize) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    while out.len() < octets * 2 {
        let mut h = RandomState::new().build_hasher(); // clés tirées de l'aléa du système, différentes à chaque appel
        h.write_u128(t);
        h.write_u32(std::process::id());
        h.write_usize(out.len());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out.truncate(octets * 2);
    out
}

/// Vrai si `Host` désigne bien ce serveur (contre le DNS rebinding : un nom pointé vers
/// 127.0.0.1 par un site tiers arrive avec SON nom dans `Host`).
pub fn host_valide(host: &str, port: u16) -> bool {
    host == format!("127.0.0.1:{port}") || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
}

/// Comparaison en temps constant (longueur comprise).
fn egaux(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut d = (a.len() != b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        d |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(1);
    }
    d == 0
}

fn jeton_valide(r: &Requete, ctx: &Ctx) -> bool {
    let fourni = r.en_tetes.get("x-cortex-token").or_else(|| r.query.get("t"));
    fourni.is_some_and(|t| egaux(t, &ctx.jeton))
}

fn origine_valide(r: &Requete, ctx: &Ctx) -> bool {
    match r.en_tetes.get("origin") {
        None => true,
        Some(o) => o == &format!("http://127.0.0.1:{}", ctx.port) || o.eq_ignore_ascii_case(&format!("http://localhost:{}", ctx.port)),
    }
}

// ─── Routage ────────────────────────────────────────────────────────────────────────────────

/// Route une requête. Pure vis-à-vis du réseau : testable sans socket.
pub fn router(r: &Requete, ctx: &Ctx) -> Reponse {
    let Some(host) = r.en_tetes.get("host") else { return texte(400, "missing Host") };
    if !host_valide(host, ctx.port) {
        return texte(403, "forbidden host");
    }
    let est_api = r.chemin.starts_with("/api/");
    match (r.methode.as_str(), r.chemin.as_str()) {
        ("GET", "/favicon.ico") => Reponse {
            statut: 200,
            type_mime: "image/x-icon",
            corps: ICONE.to_vec(),
            extra: vec![("Cache-Control", "max-age=86400".into())],
        },
        ("GET", "/") => {
            if !jeton_valide(r, ctx) {
                return texte(403, "forbidden: open the URL printed by `cortex app` (it carries the token)");
            }
            let page = page_html().replace("__NONCE__", &ctx.nonce).replace("__PROJET_DEFAUT__", &projet_js(&ctx.projet_defaut));
            Reponse {
                statut: 200,
                type_mime: "text/html; charset=utf-8",
                corps: page.into_bytes(),
                extra: vec![(
                    "Content-Security-Policy",
                    format!(
                        "default-src 'none'; script-src 'nonce-{}'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
                        ctx.nonce
                    ),
                )],
            }
        }
        ("GET", _) if est_api => {
            if !jeton_valide(r, ctx) || !origine_valide(r, ctx) {
                return erreur_json(403, "forbidden");
            }
            ctx.dernier_appel.store(maintenant_s(), Ordering::Relaxed);
            api_get(&r.chemin, &r.query, ctx)
        }
        ("POST", "/api/script") => {
            if !jeton_valide(r, ctx) || !origine_valide(r, ctx) {
                return erreur_json(403, "forbidden");
            }
            ctx.dernier_appel.store(maintenant_s(), Ordering::Relaxed);
            api_script(&r.corps)
        }
        ("GET", _) => texte(404, "not found"),
        _ => {
            let mut rep = texte(405, "method not allowed: this interface is read-only");
            rep.extra.push(("Allow", "GET".into()));
            rep
        }
    }
}

/// Valeur JSON du projet par défaut, sûre à écrire dans un `<script>` (`<` échappé).
fn projet_js(p: &Option<String>) -> String {
    json!(p).to_string().replace('<', "\\u003c")
}

fn param<'a>(q: &'a HashMap<String, String>, k: &str) -> Option<&'a str> {
    q.get(k).map(|s| s.as_str()).filter(|s| !s.is_empty())
}

/// Appelle un outil (MCP) dans le processus, sous le verrou du moteur. Rend (texte, ms).
fn outil(nom: &str, args: Value) -> Result<(String, f64), String> {
    let _g = moteur();
    let t0 = Instant::now();
    let t = crate::mcp::appeler_outil(nom, &args)?;
    Ok((t, t0.elapsed().as_secs_f64() * 1000.0))
}

fn avec_projet(mut a: Value, q: &HashMap<String, String>) -> Value {
    if let (Some(p), Some(o)) = (param(q, "project"), a.as_object_mut()) {
        o.insert("project".into(), Value::String(p.to_string()));
    }
    a
}

fn api_get(chemin: &str, q: &HashMap<String, String>, ctx: &Ctx) -> Reponse {
    for v in q.values() {
        if v.len() > MAX_PARAM {
            return erreur_json(400, "parameter too long");
        }
    }
    let rep = |r: Result<(String, f64), String>, items: &dyn Fn(&str) -> Value| match r {
        Ok((t, ms)) => json_rep(200, json!({ "ok": true, "ms": ms, "items": items(&t), "text": t })),
        Err(e) => erreur_json(200, &e),
    };
    let rien = |_: &str| Value::Null;
    match chemin {
        "/api/ping" => json_rep(200, json!({ "ok": true })),
        "/api/projects" => json_rep(200, projets(ctx)),
        "/api/status" => match param(q, "project") {
            Some(p) => statut(p),
            None => erreur_json(400, "project required"),
        },
        "/api/find" => match param(q, "q") {
            Some(t) => rep(outil("cortex_find", avec_projet(json!({ "question": t }), q)), &items_find),
            None => erreur_json(400, "q required"),
        },
        "/api/grep" => match param(q, "q") {
            Some(t) => rep(outil("cortex_grep", avec_projet(json!({ "needle": t, "max": 60, "budget": 3000 }), q)), &items_grep),
            None => erreur_json(400, "q required"),
        },
        "/api/files" => match param(q, "q") {
            Some(t) => rep(outil("cortex_files", avec_projet(json!({ "pattern": t, "max": 80 }), q)), &items_files),
            None => erreur_json(400, "q required"),
        },
        "/api/card" | "/api/read" | "/api/outline" | "/api/impact" | "/api/overview" => {
            let Some(id) = param(q, "id") else { return erreur_json(400, "id required") };
            let (nom, args) = match chemin {
                "/api/card" => ("cortex_card", json!({ "cible": id })),
                "/api/read" => (
                    "cortex_read",
                    json!({ "cible": id, "contexte": q.get("ctx").and_then(|c| c.parse::<u64>().ok()).unwrap_or(0).min(20), "budget": 4000 }),
                ),
                "/api/outline" => ("cortex_outline", json!({ "cible": id })),
                "/api/overview" => ("cortex_overview", json!({ "dossier": id })),
                _ => ("cortex_impact", json!({ "cible": id, "tests": q.get("tests").is_some_and(|t| t == "1") })),
            };
            rep(outil(nom, avec_projet(args, q)), &rien)
        }
        "/api/brain" => match param(q, "project") {
            Some(p) => api_brain(p),
            None => erreur_json(400, "project required"),
        },
        "/api/activity" => {
            let depuis = q.get("since").and_then(|s| s.parse::<u64>().ok());
            let (items, suivant) = crate::activity::lire(depuis, 60);
            json_rep(200, json!({ "ok": true, "items": items, "next": suivant }))
        }
        _ => erreur_json(404, "unknown endpoint"),
    }
}

/// Un seul calcul de cerveau à la fois (il peut durer quelques secondes sur un très gros projet).
static CERVEAU: Mutex<()> = Mutex::new(());

/// `GET /api/brain?project=` : le graphe du projet en binaire compact (voir `brain.rs`), relu du
/// cache de l'index s'il est à jour, recalculé sinon. Le calcul se fait HORS du verrou des outils.
fn api_brain(projet: &str) -> Reponse {
    let h = {
        let _g = moteur();
        match crate::atlas::ensure_and_open(projet) {
            Ok(mut h) => {
                crate::atlas::fresh::refresh(&mut h);
                h
            }
            Err(e) => return erreur_json(200, &format!("project '{projet}': {e}")),
        }
    };
    let _c = CERVEAU.lock().unwrap_or_else(|e| e.into_inner());
    let t0 = Instant::now();
    let cle = h.segments_cle();
    let (blob, cache) = crate::brain::obtenir(projet, &h);
    Reponse {
        statut: 200,
        type_mime: "application/octet-stream",
        corps: blob,
        extra: vec![
            ("X-Brain-Cache", if cache { "hit" } else { "miss" }.into()),
            ("X-Brain-Ms", format!("{:.1}", t0.elapsed().as_secs_f64() * 1000.0)),
            ("X-Brain-Key", cle),
        ],
    }
}

/// `POST /api/script` : exécute un script `cortex_run` en LECTURE SEULE (même si le script dit
/// `allow_write`), rend le texte, le nombre de jetons (≈ caractères / 4) et le détail des étapes.
fn api_script(corps: &[u8]) -> Reponse {
    let Ok(v) = serde_json::from_slice::<Value>(corps) else { return erreur_json(400, "invalid JSON body") };
    let Some(script) = v.get("script") else { return erreur_json(400, "script required") };
    let projet = v.get("project").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(String::from);
    let _g = moteur();
    let t0 = Instant::now();
    match crate::script::lancer_lecture_seule(script, projet) {
        Ok(r) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let chars = r.texte.chars().count();
            let etapes: Vec<Value> = r
                .etapes
                .iter()
                .map(|e| {
                    let (statut, detail) = match &e.statut {
                        crate::script::Statut::Ok => ("ok", String::new()),
                        crate::script::Statut::Erreur(m) => ("error", m.clone()),
                        crate::script::Statut::Saute(m) => ("skipped", m.clone()),
                    };
                    json!({ "id": e.id, "tool": e.tool, "status": statut, "detail": detail, "chars": e.complet.chars().count() })
                })
                .collect();
            json_rep(200, json!({ "ok": true, "ms": ms, "text": r.texte, "chars": chars, "tokens": chars.div_ceil(4), "steps": etapes }))
        }
        Err(e) => erreur_json(200, &e),
    }
}

// ─── Données : projets, fraîcheur, transformation des sorties en lignes ─────────────────────

fn mtime_ms(p: &Path) -> Option<u64> {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

fn normaliser(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches("//?/").trim_end_matches('/').to_lowercase()
}

fn projets(ctx: &Ctx) -> Value {
    let cfg = crate::config::Config::load();
    let home = crate::index::cortex_home();
    let mut liste: Vec<(String, u64)> = Vec::new();
    if let Ok(entrees) = std::fs::read_dir(&home) {
        for e in entrees.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if crate::atlas::is_project_dir(&e.path()) && cfg.is_enabled(&n) {
                let m = mtime_ms(&crate::atlas::atlas_root_for(&n).join("manifest.json")).unwrap_or(0);
                liste.push((n, m));
            }
        }
    }
    liste.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let cwd = std::env::current_dir().map(|c| normaliser(&c.to_string_lossy())).unwrap_or_default();
    let mut defaut: Option<(usize, String)> = None;
    let mut out = Vec::new();
    for (n, m) in &liste {
        let racine = crate::atlas::project_root(n).unwrap_or_default();
        let (fichiers, symboles, lignes) = crate::atlas::Handle::open(n).map(|h| h.counts()).unwrap_or((0, 0, 0));
        let r = normaliser(&racine);
        if !r.is_empty() && (cwd == r || cwd.starts_with(&format!("{r}/"))) && defaut.as_ref().is_none_or(|d| r.len() > d.0) {
            defaut = Some((r.len(), n.clone()));
        }
        out.push(json!({ "name": n, "root": racine.replace('\\', "/").trim_start_matches("//?/"), "files": fichiers, "symbols": symboles, "lines": lignes, "indexed_at": m }));
    }
    let defaut = ctx.projet_defaut.clone().filter(|p| liste.iter().any(|(n, _)| n == p)).or(defaut.map(|d| d.1));
    json!({ "ok": true, "projects": out, "default": defaut })
}

fn statut(projet: &str) -> Reponse {
    let _g = moteur();
    let mut h = match crate::atlas::ensure_and_open(projet) {
        Ok(h) => h,
        Err(e) => return erreur_json(200, &format!("project '{projet}': {e}")),
    };
    let s = crate::atlas::fresh::refresh(&mut h);
    let (fichiers, symboles, lignes) = h.counts();
    json_rep(
        200,
        json!({
            "ok": true, "project": projet, "root": h.root().replace('\\', "/").trim_start_matches("//?/"),
            "files": fichiers, "symbols": symboles, "lines": lignes, "key": h.segments_cle(),
            "checked": s.checked, "examined": s.examined, "refreshed": s.refreshed, "check_ms": s.check_ms, "update_ms": s.update_ms,
            "read_only": s.read_only,
            "indexed_at": mtime_ms(&crate::atlas::atlas_root_for(projet).join("manifest.json")),
        }),
    )
}

fn lignes_vers_id(t: &str) -> (Option<String>, &str) {
    // `[projet] reste` quand plusieurs projets sont interrogés
    if let Some(r) = t.strip_prefix('[') {
        if let Some((p, reste)) = r.split_once("] ") {
            return (Some(p.to_string()), reste);
        }
    }
    (None, t)
}

/// `find` : une ligne `[projet] S:chemin#nom genre L12-40 — rôle` devient un objet.
pub fn items_find(sortie: &str) -> Value {
    let mut v = Vec::new();
    for l in sortie.lines() {
        let (projet, reste) = lignes_vers_id(l);
        let reste = reste.trim_start();
        let Some(id) = reste.split_whitespace().next() else { continue };
        if !(id.starts_with("S:") || id.starts_with("D:") || id.starts_with("F:")) {
            continue;
        }
        let apres = reste[id.len()..].trim_start();
        let (meta, role) = match apres.split_once(" — ") {
            Some((m, r)) => (m, r),
            None => (apres, ""),
        };
        let mut genre = String::new();
        let mut lignes = String::new();
        let mut modif = false;
        for tok in meta.split_whitespace() {
            if tok == "✎" {
                modif = true;
            } else if tok.starts_with('L') && tok[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
                lignes = tok[1..].to_string();
            } else if genre.is_empty() {
                genre = tok.to_string();
            }
        }
        let (chemin, nom) = match id[2..].split_once('#') {
            Some((c, n)) => (c, n),
            None => (&id[2..], ""),
        };
        let debut = lignes.split('-').next().and_then(|n| n.parse::<u64>().ok());
        v.push(json!({ "id": id, "project": projet, "kind": genre, "path": chemin, "name": nom, "lines": lignes, "line": debut, "role": role, "dirty": modif }));
    }
    Value::Array(v)
}

/// `grep` : blocs `F:fichier` / ` S:symbole` / `  L12: texte`.
pub fn items_grep(sortie: &str) -> Value {
    let mut v = Vec::new();
    let (mut fichier, mut symbole, mut projet): (String, Option<String>, Option<String>) = (String::new(), None, None);
    for l in sortie.lines() {
        let (p, reste) = lignes_vers_id(l);
        if let Some(f) = reste.strip_prefix("F:") {
            fichier = f.to_string();
            symbole = None;
            projet = p;
        } else if let Some(s) = reste.strip_prefix(" S:") {
            symbole = Some(format!("S:{s}"));
        } else if let Some(r) = reste.strip_prefix("  L") {
            if let Some((n, t)) = r.split_once(": ") {
                if let Ok(n) = n.parse::<u64>() {
                    v.push(json!({ "path": fichier, "id": symbole, "project": projet, "line": n, "text": t }));
                }
            }
        }
    }
    Value::Array(v)
}

/// `files` : un chemin par ligne, `[projet]` devant s'il y a plusieurs projets.
pub fn items_files(sortie: &str) -> Value {
    let mut v = Vec::new();
    for l in sortie.lines() {
        let (p, reste) = lignes_vers_id(l);
        let chemin = reste.trim().trim_start_matches("F:");
        if chemin.is_empty() || chemin.starts_with('(') || chemin.starts_with('…') {
            continue;
        }
        v.push(json!({ "project": p, "path": chemin }));
    }
    Value::Array(v)
}

// ─── Serveur ────────────────────────────────────────────────────────────────────────────────

pub struct Serveur {
    pub port: u16,
    pub jeton: String,
    pub ctx: Arc<Ctx>,
    arret: Arc<AtomicBool>,
    fils: Vec<std::thread::JoinHandle<()>>,
}

impl Serveur {
    /// Démarre sur 127.0.0.1 (`port` = 0 : un port libre aléatoire) avec `NB_THREADS` fils.
    pub fn demarrer(port: u16, projet_defaut: Option<String>) -> std::io::Result<Serveur> {
        let ecouteur = TcpListener::bind(("127.0.0.1", port))?;
        let port = ecouteur.local_addr()?.port();
        let jeton = aleatoire_hex(16);
        let ctx = Arc::new(Ctx { port, jeton: jeton.clone(), nonce: aleatoire_hex(12), projet_defaut, dernier_appel: AtomicU64::new(0) });
        let arret = Arc::new(AtomicBool::new(false));
        let mut fils = Vec::new();
        for _ in 0..NB_THREADS {
            let (l, ctx, arret) = (ecouteur.try_clone()?, ctx.clone(), arret.clone());
            fils.push(std::thread::spawn(move || {
                for flux in l.incoming() {
                    if arret.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Ok(mut s) = flux {
                        servir(&mut s, &ctx);
                    }
                }
            }));
        }
        Ok(Serveur { port, jeton, ctx, arret, fils })
    }

    pub fn arreter(self) {
        self.arret.store(true, Ordering::Relaxed);
        for _ in 0..self.fils.len() * 2 {
            let _ = TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], self.port)), Duration::from_millis(200));
        }
        for f in self.fils {
            let _ = f.join();
        }
    }
}

fn servir(s: &mut TcpStream, ctx: &Ctx) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    let rep = match lire_requete(s) {
        Ok(r) => router(&r, ctx),
        Err((code, msg)) => texte(code, msg),
    };
    ecrire_reponse(s, &rep);
}

// ─── Fenêtre sans barre de navigateur ───────────────────────────────────────────────────────

/// Chemins usuels d'Edge puis de Chrome (Windows, macOS, Linux).
pub fn navigateurs_candidats() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        for k in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(b) = env(k) {
                v.push(b.join("Microsoft/Edge/Application/msedge.exe"));
            }
        }
        for k in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(b) = env(k) {
                v.push(b.join("Google/Chrome/Application/chrome.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        v.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
        v.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        v.push("/Applications/Chromium.app/Contents/MacOS/Chromium".into());
    } else {
        for n in ["microsoft-edge", "google-chrome", "google-chrome-stable", "chromium", "chromium-browser"] {
            if let Some(p) = std::env::var_os("PATH") {
                for d in std::env::split_paths(&p) {
                    v.push(d.join(n));
                }
            }
        }
    }
    v
}

/// Arguments du navigateur en mode application. Le profil est dédié et sans synchronisation : sans
/// `--disable-sync`, Edge y connecte tout seul le compte Windows de la personne et affiche « Nous
/// synchronisons maintenant vos données de navigation » (corrigé en 1.0.1, vérifié sur un profil neuf).
fn args_fenetre(url: &str, profil: &std::path::Path) -> Vec<String> {
    vec![
        format!("--app={url}"),
        format!("--user-data-dir={}", profil.display()),
        "--window-size=1360,860".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-sync".to_string(),
        "--disable-features=msImplicitSignin,msEdgeSyncConsent,msEdgeSigninConsent".to_string(),
    ]
}

fn lancer_fenetre(url: &str) -> Option<std::process::Child> {
    let exe = navigateurs_candidats().into_iter().find(|p| p.is_file())?;
    // Profil dédié : une instance à part, donc un processus qui vit autant que la fenêtre.
    let profil = crate::index::cortex_home().join("app-profile");
    std::process::Command::new(exe)
        .args(args_fenetre(url, &profil))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

#[cfg(windows)]
fn detacher_console() {
    extern "system" {
        fn FreeConsole() -> i32;
    }
    // SAFETY: appel sans argument d'une fonction Win32 documentée ; sans effet s'il n'y a pas de console.
    unsafe {
        FreeConsole();
    }
}

#[cfg(not(windows))]
fn detacher_console() {}

pub struct Options {
    pub port: u16,
    pub projet: Option<String>,
    pub no_open: bool,
    pub arriere_plan: bool,
}

/// Lance l'application. Rend le code de sortie du processus.
pub fn run(o: Options) -> i32 {
    let srv = match Serveur::demarrer(o.port, o.projet.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cortex app: cannot listen on 127.0.0.1:{} ({e}). Try another --port.", o.port);
            return 1;
        }
    };
    let mut url = format!("http://127.0.0.1:{}/?t={}", srv.port, srv.jeton);
    if let Some(p) = &o.projet {
        url.push_str(&format!("&p={}", p.replace(' ', "%20")));
    }
    println!("Cortex app → {url}");
    println!("(read-only, local to this machine; close the window or press Ctrl+C to stop)");
    let _ = std::io::stdout().flush();
    if o.arriere_plan {
        detacher_console();
    }
    if o.no_open {
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
    let debut = Instant::now();
    match lancer_fenetre(&url) {
        Some(mut enfant) => {
            let _ = enfant.wait();
            if debut.elapsed() > Duration::from_secs(3) {
                srv.arreter();
                return 0;
            }
            // Le navigateur a passé la main à une instance existante : on attend que la page se taise.
        }
        None => crate::open_browser(&url),
    }
    // Navigateur par défaut (ou instance existante) : on s'arrête quand la page ne répond plus.
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let vu = srv.ctx.dernier_appel.load(Ordering::Relaxed);
        let calme = if vu == 0 { debut.elapsed().as_secs() > 180 } else { maintenant_s().saturating_sub(vu) > 300 };
        if calme {
            srv.arreter();
            return 0;
        }
    }
}

// ─── Raccourcis Windows ─────────────────────────────────────────────────────────────────────

/// Guillemets PowerShell simples : `'` doublé.
fn ps_litteral(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Script PowerShell qui crée un raccourci `.lnk` (WScript.Shell).
pub fn script_raccourci(lnk: &Path, cible: &Path, arguments: &str, icone: &Path, travail: &Path) -> String {
    format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath={}; $s.Arguments={}; $s.WorkingDirectory={}; $s.IconLocation={}; $s.WindowStyle=7; $s.Description='Cortex: search your indexed code'; $s.Save()",
        ps_litteral(&lnk.to_string_lossy()),
        ps_litteral(&cible.to_string_lossy()),
        ps_litteral(arguments),
        ps_litteral(&travail.to_string_lossy()),
        ps_litteral(&icone.to_string_lossy()),
    )
}

fn powershell(script: &str) -> Result<String, String> {
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run PowerShell: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// Écrit l'icône embarquée dans le dossier de données de Cortex et rend son chemin.
pub fn ecrire_icone(dossier: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dossier)?;
    let f = dossier.join("cortex.ico");
    std::fs::write(&f, ICONE)?;
    Ok(f)
}

/// Dossiers où poser les raccourcis (Bureau et menu Démarrer de l'utilisateur), tels que Windows
/// les connaît (redirection OneDrive comprise).
pub fn dossiers_raccourcis() -> Result<Vec<PathBuf>, String> {
    let sortie = powershell("[Environment]::GetFolderPath('Desktop'); [Environment]::GetFolderPath('Programs')")?;
    let v: Vec<PathBuf> = sortie.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
    if v.is_empty() {
        Err("Windows did not give the Desktop / Start menu folders".into())
    } else {
        Ok(v)
    }
}

/// Crée `Cortex.lnk` (cible = `exe`, argument `app --background`) dans chaque dossier.
pub fn creer_raccourcis(dossiers: &[PathBuf], exe: &Path, icone: &Path) -> Result<Vec<PathBuf>, String> {
    let mut faits = Vec::new();
    for d in dossiers {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        let lnk = d.join("Cortex.lnk");
        let travail = exe.parent().unwrap_or(Path::new("."));
        powershell(&script_raccourci(&lnk, exe, "app --background", icone, travail))?;
        if !lnk.is_file() {
            return Err(format!("the shortcut was not created: {}", lnk.display()));
        }
        faits.push(lnk);
    }
    Ok(faits)
}

/// Retire `Cortex.lnk` des dossiers donnés ; rend ceux qui ont été retirés.
pub fn retirer_raccourcis(dossiers: &[PathBuf]) -> Vec<PathBuf> {
    dossiers.iter().map(|d| d.join("Cortex.lnk")).filter(|f| f.is_file() && std::fs::remove_file(f).is_ok()).collect()
}

/// `cortex app --install`.
pub fn installer_raccourcis() -> i32 {
    if !cfg!(windows) {
        eprintln!("cortex app --install: shortcuts are Windows-only for now (Linux and macOS: run `cortex app` from a terminal or a launcher of your own).");
        return 1;
    }
    let icone = match ecrire_icone(&crate::index::cortex_home()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("cortex app --install: cannot write the icon: {e}");
            return 1;
        }
    };
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cortex.exe"));
    match dossiers_raccourcis().and_then(|d| creer_raccourcis(&d, &exe, &icone)) {
        Ok(f) => {
            for l in f {
                println!("shortcut created: {}", l.display());
            }
            0
        }
        Err(e) => {
            eprintln!("cortex app --install: {e}");
            1
        }
    }
}

/// `cortex app --uninstall`.
pub fn desinstaller_raccourcis() -> i32 {
    if !cfg!(windows) {
        eprintln!("cortex app --uninstall: nothing to remove (shortcuts are Windows-only for now).");
        return 0;
    }
    match dossiers_raccourcis() {
        Ok(d) => {
            let retires = retirer_raccourcis(&d);
            if retires.is_empty() {
                println!("no Cortex shortcut found");
            }
            for l in retires {
                println!("shortcut removed: {}", l.display());
            }
            let _ = std::fs::remove_file(crate::index::cortex_home().join("cortex.ico"));
            0
        }
        Err(e) => {
            eprintln!("cortex app --uninstall: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenetre_sans_synchronisation_ni_premier_lancement() {
        let a = args_fenetre("http://127.0.0.1:5000/?t=x", std::path::Path::new("profil"));
        assert!(a.contains(&"--app=http://127.0.0.1:5000/?t=x".to_string()));
        assert!(a.contains(&"--disable-sync".to_string()), "sans cela, Edge propose de synchroniser le compte Windows");
        assert!(a.contains(&"--no-first-run".to_string()));
        assert!(a.iter().any(|x| x.starts_with("--user-data-dir=")));
    }
    use crate::atlas::tests::clean;

    fn ctx(port: u16) -> Ctx {
        Ctx { port, jeton: "secret123".into(), nonce: "nonce456".into(), projet_defaut: None, dernier_appel: AtomicU64::new(0) }
    }

    fn requete(methode: &str, cible: &str, host: Option<&str>, extra: &[(&str, &str)], corps: &str) -> Requete {
        let mut brut = format!("{methode} {cible} HTTP/1.1\r\n");
        if let Some(h) = host {
            brut.push_str(&format!("Host: {h}\r\n"));
        }
        for (k, v) in extra {
            brut.push_str(&format!("{k}: {v}\r\n"));
        }
        brut.push_str(&format!("Content-Length: {}\r\n\r\n{corps}", corps.len()));
        parse_requete(brut.as_bytes()).unwrap()
    }

    fn corps_json(r: &Reponse) -> Value {
        serde_json::from_slice(&r.corps).unwrap()
    }

    #[test]
    fn parse_requete_decode_et_refuse_l_ambigu() {
        let r = parse_requete(b"GET /api/find?q=o%C3%B9+est%20X&project=P HTTP/1.1\r\nHost: 127.0.0.1:1\r\n\r\n").unwrap();
        assert_eq!((r.methode.as_str(), r.chemin.as_str()), ("GET", "/api/find"));
        assert_eq!(r.query["q"], "où est X");
        assert_eq!(r.query["project"], "P");
        assert!(parse_requete(b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n").is_err(), "Host en double");
        assert!(parse_requete(b"GET relatif HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_requete(b"GET / SPDY/3\r\n\r\n").is_err());
        assert!(parse_requete(b"GET / HTTP/1.1\r\nsans-deux-points\r\n\r\n").is_err());
        assert!(parse_requete(b"GET / HTTP/1.1\r\nHost: a").is_err(), "incomplète");
    }

    #[test]
    fn verification_du_host() {
        assert!(host_valide("127.0.0.1:5000", 5000));
        assert!(host_valide("localhost:5000", 5000));
        assert!(host_valide("LocalHost:5000", 5000));
        assert!(!host_valide("127.0.0.1:5001", 5000), "autre port");
        assert!(!host_valide("127.0.0.1", 5000), "sans port");
        assert!(!host_valide("evil.example:5000", 5000), "DNS rebinding");
        assert!(!host_valide("localhost.evil.example:5000", 5000));
        assert!(!host_valide("127.0.0.1:5000.evil.example", 5000));
    }

    #[test]
    fn jeton_obligatoire_et_host_verifie() {
        let c = ctx(5000);
        let h = Some("127.0.0.1:5000");
        assert_eq!(router(&requete("GET", "/", h, &[], ""), &c).statut, 403, "sans jeton");
        assert_eq!(router(&requete("GET", "/?t=faux", h, &[], ""), &c).statut, 403, "mauvais jeton");
        let ok = router(&requete("GET", "/?t=secret123", h, &[], ""), &c);
        assert_eq!(ok.statut, 200);
        let page = String::from_utf8(ok.corps.clone()).unwrap();
        assert!(page.contains("nonce456") && !page.contains("__NONCE__"));
        let csp = &ok.extra.iter().find(|(k, _)| *k == "Content-Security-Policy").unwrap().1;
        assert!(
            csp.contains("script-src 'nonce-nonce456'") && csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'")
        );
        // bon jeton mais mauvais Host (DNS rebinding) : refusé
        assert_eq!(router(&requete("GET", "/?t=secret123", Some("evil.example:5000"), &[], ""), &c).statut, 403);
        assert_eq!(router(&requete("GET", "/?t=secret123", None, &[], ""), &c).statut, 400);
        // l'API exige le jeton (en-tête ou paramètre) et une Origin locale
        assert_eq!(router(&requete("GET", "/api/ping", h, &[], ""), &c).statut, 403);
        assert_eq!(router(&requete("GET", "/api/ping", h, &[("X-Cortex-Token", "secret123")], ""), &c).statut, 200);
        assert_eq!(router(&requete("GET", "/api/ping?t=secret123", h, &[], ""), &c).statut, 200);
        let mauvaise = [("X-Cortex-Token", "secret123"), ("Origin", "http://evil.example")];
        assert_eq!(router(&requete("GET", "/api/ping", h, &mauvaise, ""), &c).statut, 403, "Origin étrangère");
        let bonne = [("X-Cortex-Token", "secret123"), ("Origin", "http://127.0.0.1:5000")];
        assert_eq!(router(&requete("GET", "/api/ping", h, &bonne, ""), &c).statut, 200);
        assert_eq!(router(&requete("GET", "/api/inconnu", h, &[("X-Cortex-Token", "secret123")], ""), &c).statut, 404);
    }

    #[test]
    fn aucun_point_d_ecriture_et_pas_de_cors() {
        let c = ctx(5000);
        let h = Some("127.0.0.1:5000");
        let t = [("X-Cortex-Token", "secret123")];
        for m in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "HEAD"] {
            for chemin in ["/", "/api/find?q=x", "/api/projects", "/api/status?project=p", "/api/activity", "/nimporte"] {
                let r = router(&requete(m, chemin, h, &t, ""), &c);
                assert_eq!(r.statut, 405, "{m} {chemin}");
            }
        }
        // jamais d'en-tête CORS, ni sur la page ni sur l'API ni sur les refus
        for r in [
            router(&requete("GET", "/?t=secret123", h, &[], ""), &c),
            router(&requete("GET", "/api/ping", h, &t, ""), &c),
            router(&requete("GET", "/api/ping", h, &[], ""), &c),
            router(&requete("OPTIONS", "/api/ping", h, &t, ""), &c),
        ] {
            assert!(r.extra.iter().all(|(k, _)| !k.to_ascii_lowercase().starts_with("access-control")));
        }
        // POST /api/script exige aussi le jeton
        assert_eq!(router(&requete("POST", "/api/script", h, &[], "{}"), &c).statut, 403);
    }

    #[test]
    fn extraction_des_lignes_de_find_grep_files() {
        let f = items_find("[bench-hono] S:src/utils/cookie.ts#parse fn L109-144 — Parse cookies.\nS:a.ts#x~2 const L3 ✎\nF:src/a.ts typescript\nnext : card S:src/utils/cookie.ts#parse\n");
        let a = f.as_array().unwrap();
        assert_eq!(a.len(), 3, "{f}");
        assert_eq!(a[0]["project"], "bench-hono");
        assert_eq!(
            (a[0]["name"].as_str(), a[0]["path"].as_str(), a[0]["lines"].as_str()),
            (Some("parse"), Some("src/utils/cookie.ts"), Some("109-144"))
        );
        assert_eq!(a[0]["line"], 109);
        assert_eq!(a[0]["role"], "Parse cookies.");
        assert_eq!(a[1]["dirty"], true);
        assert_eq!(a[1]["name"], "x~2");
        let g = items_grep("F:src/a.ts\n S:src/a.ts#f\n  L5: let x = 1\n  L9: x += 1\nF:b.md\n  L2: texte: avec deux-points\n… limit\nnext : read S:src/a.ts#f\n");
        let g = g.as_array().unwrap();
        assert_eq!(g.len(), 3);
        assert_eq!((g[0]["path"].as_str(), g[0]["id"].as_str(), g[0]["line"].as_u64()), (Some("src/a.ts"), Some("S:src/a.ts#f"), Some(5)));
        assert_eq!(g[2]["id"], Value::Null);
        assert_eq!(g[2]["text"], "texte: avec deux-points");
        let fi = items_files("[p] src/a.ts\nF:src/b.ts\n(no file matches 'x')\n");
        assert_eq!(fi.as_array().unwrap().len(), 2);
    }

    #[test]
    fn script_en_lecture_seule_meme_avec_allow_write() {
        let c = ctx(5000);
        let h = Some("127.0.0.1:5000");
        let cible = std::env::temp_dir().join(format!("cortex-app-ecriture-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&cible);
        let script = json!({
            "script": { "allow_write": true, "steps": [ { "id": "w", "tool": "edit", "args": { "edits": [ { "file": cible.to_string_lossy(), "create": "écrit !" } ] } } ] }
        });
        let r = router(&requete("POST", "/api/script", h, &[("X-Cortex-Token", "secret123")], &script.to_string()), &c);
        let j = corps_json(&r);
        assert_eq!(r.statut, 200, "{j}");
        assert!(j["text"].as_str().unwrap().contains("allow_write"), "{j}");
        assert_eq!(j["steps"][0]["status"], "error");
        assert!(!cible.exists(), "le script a écrit un fichier");
    }

    fn projet(tag: &str) -> (String, PathBuf) {
        let name = format!("cortex-test-app-{tag}");
        clean(&name);
        let dir = std::env::temp_dir().join(format!("cortex-app-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ts"), "export function alpha() { return beta() }\nexport function beta() { return 1 }\n").unwrap();
        let (idx, tracked) = crate::index::build_index(&name, &dir).unwrap();
        crate::atlas::rebuild_full(&name, &idx, tracked).unwrap();
        (name, dir)
    }

    fn http(port: u16, methode: &str, cible: &str, jeton: Option<&str>, corps: &str) -> (u16, String, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut req = format!("{methode} {cible} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
        if let Some(t) = jeton {
            req.push_str(&format!("X-Cortex-Token: {t}\r\n"));
        }
        req.push_str(&format!("Content-Length: {}\r\n\r\n{corps}", corps.len()));
        s.write_all(req.as_bytes()).unwrap();
        let mut brut = Vec::new();
        let _ = s.read_to_end(&mut brut);
        let t = String::from_utf8_lossy(&brut).to_string();
        let (tete, corps) = t.split_once("\r\n\r\n").unwrap_or((&t, ""));
        let code = tete.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (code, tete.to_string(), corps.to_string())
    }

    /// Bout en bout : un vrai serveur sur un port libre, un vrai index, l'API interrogée en HTTP.
    #[test]
    fn serveur_de_bout_en_bout() {
        let (name, dir) = projet("e2e");
        let srv = Serveur::demarrer(0, None).unwrap();
        let (port, t) = (srv.port, srv.jeton.clone());
        assert_ne!(port, 0);
        // page : sans jeton refusée, avec jeton servie (hors ligne : aucune ressource externe)
        assert_eq!(http(port, "GET", "/", None, "").0, 403);
        let (code, tete, page) = http(port, "GET", &format!("/?t={t}"), None, "");
        assert_eq!(code, 200);
        assert!(tete.to_ascii_lowercase().contains("content-security-policy"));
        assert!(!page.contains("http://") && !page.contains("https://"), "la page ne doit appeler aucun hôte externe");
        assert_eq!(http(port, "GET", "/favicon.ico", None, "").0, 200);
        // projets
        let (c, _, b) = http(port, "GET", "/api/projects", Some(&t), "");
        let j: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(c, 200);
        assert!(
            j["projects"].as_array().unwrap().iter().any(|p| p["name"] == name.as_str() && p["files"] == 1 && p["symbols"] == 2),
            "{j}"
        );
        // statut / fraîcheur
        let (_, _, b) = http(port, "GET", &format!("/api/status?project={name}"), Some(&t), "");
        let j: Value = serde_json::from_str(&b).unwrap();
        assert_eq!((j["ok"].as_bool(), j["files"].as_u64(), j["symbols"].as_u64()), (Some(true), Some(1), Some(2)), "{j}");
        assert!(j["check_ms"].is_number() && j["indexed_at"].is_number());
        // find : de vrais résultats structurés, avec le temps du moteur
        let (_, _, b) = http(port, "GET", &format!("/api/find?q=alpha&project={name}"), Some(&t), "");
        let j: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(j["ok"], true, "{j}");
        assert!(j["ms"].as_f64().unwrap() >= 0.0);
        let item = &j["items"][0];
        assert_eq!((item["name"].as_str(), item["path"].as_str()), (Some("alpha"), Some("a.ts")), "{j}");
        let id = item["id"].as_str().unwrap().to_string();
        let enc = id.replace('#', "%23");
        // card, read, impact, outline, grep, files
        let (_, _, b) = http(port, "GET", &format!("/api/card?id={enc}&project={name}"), Some(&t), "");
        assert!(b.contains("sig") && b.contains("beta"), "{b}");
        let (_, _, b) = http(port, "GET", &format!("/api/read?id={enc}&project={name}"), Some(&t), "");
        assert!(b.contains("return beta()"), "{b}");
        let (_, _, b) = http(port, "GET", &format!("/api/impact?id={enc}&project={name}&tests=1"), Some(&t), "");
        assert!(corps_vers_json(&b)["ok"] == true, "{b}");
        let (_, _, b) = http(port, "GET", &format!("/api/outline?id=a.ts&project={name}"), Some(&t), "");
        assert!(b.contains("alpha") && b.contains("beta"), "{b}");
        let (_, _, b) = http(port, "GET", &format!("/api/grep?q=return+beta&project={name}"), Some(&t), "");
        assert_eq!(corps_vers_json(&b)["items"][0]["line"], 1, "{b}");
        let (_, _, b) = http(port, "GET", &format!("/api/files?q=a.ts&project={name}"), Some(&t), "");
        assert_eq!(corps_vers_json(&b)["items"][0]["path"], "a.ts", "{b}");
        // cerveau : blob binaire (nœuds, arêtes), calculé puis relu du cache
        let (c, tete, blob) = http_octets(port, &format!("/api/brain?project={name}"), &t);
        assert_eq!(c, 200);
        assert!(tete.to_ascii_lowercase().contains("application/octet-stream") && tete.contains("X-Brain-Cache: miss"), "{tete}");
        let h = crate::brain::lire_entete(&blob).expect("en-tête du cerveau");
        assert_eq!((h.noeuds, h.aretes, h.fichiers), (2, 1, 1), "{h:?}");
        let (_, tete2, blob2) = http_octets(port, &format!("/api/brain?project={name}"), &t);
        assert!(tete2.contains("X-Brain-Cache: hit"), "{tete2}");
        assert!(crate::brain::lire_entete(&blob2).unwrap().depuis_cache);
        assert_eq!(&blob[crate::brain::TAILLE_ENTETE..], &blob2[crate::brain::TAILLE_ENTETE..], "le cache rend les mêmes tableaux");
        assert_eq!(http(port, "GET", "/api/brain", Some(&t), "").0, 400, "projet requis");
        // script : texte, jetons, étapes
        let corps = json!({ "project": name, "script": [
            { "id": "a", "tool": "find", "args": { "q": "alpha" }, "keep": { "ids": 1 } },
            { "id": "b", "tool": "card", "args": { "id": "$a.ids[0]" } },
            { "return": ["b"] } ] });
        let (c, _, b) = http(port, "POST", "/api/script", Some(&t), &corps.to_string());
        let j = corps_vers_json(&b);
        assert_eq!(c, 200);
        assert!(j["text"].as_str().unwrap().contains("== b card"), "{j}");
        assert_eq!(j["tokens"].as_u64().unwrap(), (j["chars"].as_u64().unwrap()).div_ceil(4));
        assert_eq!(j["steps"].as_array().unwrap().len(), 2);
        // refus : mauvais jeton, mauvaise méthode
        assert_eq!(http(port, "GET", "/api/projects", Some("faux"), "").0, 403);
        assert_eq!(http(port, "POST", "/api/find?q=x", Some(&t), "").0, 405);
        srv.arreter();
        std::fs::remove_dir_all(&dir).ok();
        clean(&name);
    }

    /// Comme `http`, mais corps binaire.
    fn http_octets(port: u16, cible: &str, jeton: &str) -> (u16, String, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(s, "GET {cible} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Cortex-Token: {jeton}\r\nConnection: close\r\n\r\n").unwrap();
        let mut brut = Vec::new();
        let _ = s.read_to_end(&mut brut);
        let fin = brut.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
        let tete = String::from_utf8_lossy(&brut[..fin]).to_string();
        let code = tete.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (code, tete, brut[fin + 4..].to_vec())
    }

    #[test]
    fn la_page_porte_le_moteur_du_cerveau_pour_l_export_autonome() {
        let page = page_html();
        assert!(page.contains("id=\"brain-js\"") && page.contains("id=\"brain-css\"") && page.contains("window.CortexBrain"));
        assert!(!page.contains("__BRAIN_JS__") && !page.contains("__BRAIN_CSS__"));
        // le source du moteur est recopié dans une balise <script> de la page exportée : jamais de </script> dedans
        assert!(!BRAIN_JS.to_lowercase().contains("</script"));
    }

    fn corps_vers_json(b: &str) -> Value {
        serde_json::from_str(b).unwrap_or_else(|e| panic!("JSON invalide ({e}): {b}"))
    }

    #[test]
    fn jeton_aleatoire_long_et_different() {
        let (a, b) = (aleatoire_hex(16), aleatoire_hex(16));
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn script_powershell_echappe_les_apostrophes() {
        let s = script_raccourci(
            Path::new("C:/o'brien/Cortex.lnk"),
            Path::new("C:/x/cortex.exe"),
            "app --background",
            Path::new("C:/x/c.ico"),
            Path::new("C:/x"),
        );
        assert!(s.contains("'C:/o''brien/Cortex.lnk'"), "{s}");
        assert!(s.contains("$s.Arguments='app --background'") && s.contains("IconLocation='C:/x/c.ico'"));
    }

    #[test]
    fn icone_ecrite_dans_le_dossier_de_donnees() {
        let d = std::env::temp_dir().join(format!("cortex-app-ico-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let f = ecrire_icone(&d).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), ICONE);
        assert_eq!(&ICONE[..4], &[0, 0, 1, 0], "en-tête ICO");
        std::fs::remove_dir_all(&d).ok();
    }

    /// Création puis suppression d'un raccourci dans un FAUX dossier (jamais le vrai Bureau).
    #[cfg(windows)]
    #[test]
    fn raccourci_cree_puis_retire_dans_un_faux_dossier() {
        let base = std::env::temp_dir().join(format!("cortex-app-lnk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (bureau, menu) = (base.join("Desktop"), base.join("Programs"));
        let icone = ecrire_icone(&base.join("data")).unwrap();
        let exe = std::env::current_exe().unwrap();
        let faits = creer_raccourcis(&[bureau.clone(), menu.clone()], &exe, &icone).unwrap();
        assert_eq!(faits.len(), 2);
        assert!(bureau.join("Cortex.lnk").is_file() && menu.join("Cortex.lnk").is_file());
        let retires = retirer_raccourcis(&[bureau.clone(), menu.clone()]);
        assert_eq!(retires.len(), 2);
        assert!(!bureau.join("Cortex.lnk").exists());
        assert!(retirer_raccourcis(&[bureau]).is_empty(), "rien à retirer la 2e fois");
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn candidats_navigateur_non_vides() {
        assert!(!navigateurs_candidats().is_empty());
    }
}
