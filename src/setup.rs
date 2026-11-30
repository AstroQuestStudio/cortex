//! `cortex setup` : de zéro à « mon agent utilise Cortex » en une commande.
//!
//! 1. indexe le projet courant (ou réutilise l'index déjà fait pour ce dossier),
//! 2. enregistre le serveur MCP dans Claude Code (`claude mcp add`), profil compact par défaut,
//!    et imprime les réglages des autres agents (Cursor, Codex, Gemini CLI, VS Code),
//! 3. installe le skill `cortex` dans `~/.claude/skills`,
//! 4. vérifie que tout répond : lance VRAIMENT le serveur MCP en sous-processus (initialize,
//!    tools/list, un script `cortex_run`) et dit ce qu'il a vu,
//! 5. termine par « essayez : … » avec un exemple tiré du projet.
//!
//! Rien d'interactif, rien d'écrit hors de `~/.cortex` (index) et `~/.claude` (skill + config de
//! Claude Code via sa propre commande) ; chaque étape se saute (`--no-register`, `--no-skill`).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SKILL: &str = include_str!("../skills/cortex/SKILL.md");

pub struct Options {
    pub path: Option<PathBuf>,
    pub name: Option<String>,
    pub full: bool,
    pub no_register: bool,
    pub no_skill: bool,
    pub force: bool,
    pub shortcut: bool,
}

/// Arguments de `cortex mcp` du profil choisi : compact (recommandé) ou tous les outils.
pub fn profil_mcp(full: bool) -> Vec<&'static str> {
    if full {
        vec!["mcp", "--with-run"]
    } else {
        vec!["mcp", "--compact", "--with-find"]
    }
}

fn sans_prefixe_windows(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").map(String::from).unwrap_or(s)
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// Nom de projet proposé : le nom du dossier, nettoyé (lettres, chiffres, `-`, `_`, `.`).
pub fn nom_par_defaut(root: &Path) -> String {
    let brut = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let n: String = brut.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let n = n.trim_matches('-').to_string();
    if n.is_empty() {
        "project".into()
    } else {
        n
    }
}

/// Projet déjà indexé dont la racine est exactement ce dossier.
fn projet_existant(root: &Path) -> Option<String> {
    let cible = sans_prefixe_windows(root).to_lowercase();
    let mut noms: Vec<String> = std::fs::read_dir(crate::index::cortex_home())
        .ok()?
        .flatten()
        .filter(|e| crate::atlas::is_project_dir(&e.path()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    noms.sort();
    noms.into_iter()
        .find(|n| crate::atlas::project_root(n).map(|r| sans_prefixe_windows(&PathBuf::from(r)).to_lowercase() == cible).unwrap_or(false))
}

/// Commande pour lancer Cortex depuis la config d'un agent : `cortex` si le PATH le trouve (et
/// que c'est CE binaire), sinon le chemin absolu du binaire courant.
pub fn commande_cortex() -> String {
    let exe = std::env::current_exe().ok();
    let nom = if cfg!(windows) { "cortex.exe" } else { "cortex" };
    if let (Some(exe), Some(path)) = (&exe, std::env::var_os("PATH")) {
        let ici = exe.canonicalize().unwrap_or_else(|_| exe.clone());
        for d in std::env::split_paths(&path) {
            let c = d.join(nom);
            if c.is_file() && c.canonicalize().map(|x| x == ici).unwrap_or(false) {
                return "cortex".into();
            }
        }
    }
    exe.map(|e| sans_prefixe_windows(&e)).unwrap_or_else(|| "cortex".into())
}

/// Lance la CLI `claude` (binaire natif, ou `claude.cmd` d'une installation npm sous Windows).
fn lancer_claude(args: &[&str]) -> Option<std::process::Output> {
    match Command::new("claude").args(args).stdin(Stdio::null()).output() {
        Ok(o) => Some(o),
        Err(_) if cfg!(windows) => Command::new("cmd").arg("/C").arg("claude").args(args).stdin(Stdio::null()).output().ok().filter(|o| {
            // `cmd /C` d'une commande introuvable répond 1 avec « n'est pas reconnu »
            o.status.success()
                || !String::from_utf8_lossy(&o.stderr).to_lowercase().contains("pas reconnu")
                    && !String::from_utf8_lossy(&o.stderr).to_lowercase().contains("not recognized")
        }),
        Err(_) => None,
    }
}

enum Enreg {
    Fait,
    Deja,
    Absent,
    Echec(String),
}

fn enregistrer_claude(cmd: &str, profil: &[&str], force: bool) -> Enreg {
    if lancer_claude(&["--version"]).is_none_or(|o| !o.status.success()) {
        return Enreg::Absent;
    }
    let existe = lancer_claude(&["mcp", "get", "cortex"]).is_some_and(|o| o.status.success());
    if existe && !force {
        return Enreg::Deja;
    }
    if existe {
        let _ = lancer_claude(&["mcp", "remove", "cortex", "--scope", "user"]);
    }
    let mut a = vec!["mcp", "add", "--scope", "user", "cortex", "--", cmd];
    a.extend(profil);
    match lancer_claude(&a) {
        Some(o) if o.status.success() => Enreg::Fait,
        Some(o) => Enreg::Echec(format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).trim().to_string()),
        None => Enreg::Absent,
    }
}

/// Installe le skill `cortex` pour Claude Code. `Ok(true)` = écrit ou mis à jour, `Ok(false)` = déjà à jour.
fn installer_skill(home: &Path) -> std::io::Result<(PathBuf, bool)> {
    let dir = home.join(".claude").join("skills").join("cortex");
    let f = dir.join("SKILL.md");
    if std::fs::read_to_string(&f).is_ok_and(|c| c.replace("\r\n", "\n") == SKILL.replace("\r\n", "\n")) {
        return Ok((f, false));
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&f, SKILL)?;
    Ok((f, true))
}

/// Un fichier source typique du projet, pour l'exemple final : le plus court chemin sous `src/`
/// (ou le plus court tout court) parmi les langages courants, hors tests.
fn fichier_exemple(h: &crate::atlas::Handle) -> Option<String> {
    const EXT: &[&str] = &["rs", "ts", "tsx", "js", "jsx", "py", "go", "java", "kt", "cs", "cpp", "c", "lua", "php", "rb"];
    let mut v: Vec<&str> = h
        .file_paths()
        .into_iter()
        .filter(|p| p.rsplit_once('.').is_some_and(|(_, e)| EXT.contains(&e)))
        .filter(|p| !crate::search::is_test_path(p) && !p.contains("node_modules") && !p.contains("vendor/"))
        .collect();
    v.sort_by_key(|p| (!p.starts_with("src/"), p.matches('/').count(), p.len()));
    v.first().map(|s| s.to_string())
}

fn mot_exemple(fichier: &str) -> String {
    let base = fichier.rsplit('/').next().unwrap_or(fichier);
    let stem = base.split('.').next().unwrap_or(base);
    let stem = if matches!(stem, "index" | "main" | "mod" | "lib" | "app" | "__init__") {
        fichier.rsplit('/').nth(1).unwrap_or(stem)
    } else {
        stem
    };
    stem.replace(['_', '-'], " ")
}

/// Lance le serveur MCP du profil choisi en sous-processus et lui parle vraiment.
/// `Ok((noms des outils, ms du script, texte du script))`.
fn verifier_mcp(exe: &Path, profil: &[&str], projet: &str, mot: &str) -> Result<(Vec<String>, u128, String), String> {
    let script = json!([
        { "id": "a", "tool": "find", "args": { "q": mot }, "keep": { "ids": 1 } },
        { "id": "b", "tool": "card", "args": { "id": "$a.ids[0]" }, "keep": { "lines": 4 } },
        { "return": ["a", "b"], "budget": 300 }
    ]);
    let msgs = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"cortex-setup","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"cortex_run","arguments":{"script":script,"project":projet}}}),
    ];
    let mut child = Command::new(exe)
        .args(profil)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start `{} {}`: {e}", exe.display(), profil.join(" ")))?;
    let t0 = Instant::now();
    {
        let mut si = child.stdin.take().ok_or("no stdin")?;
        for m in &msgs {
            writeln!(si, "{m}").map_err(|e| format!("write failed: {e}"))?;
        }
        // EOF : le serveur répond puis s'arrête
    }
    let so = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for l in BufReader::new(so).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let mut outils: Vec<String> = Vec::new();
    let mut texte = String::new();
    let mut ms = 0u128;
    let limite = Instant::now() + Duration::from_secs(60);
    let mut vus = 0;
    while vus < 3 {
        let reste = limite.saturating_duration_since(Instant::now());
        let Ok(l) = rx.recv_timeout(reste) else {
            let _ = child.kill();
            return Err("the MCP server did not answer within 60 s".into());
        };
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        match v["id"].as_i64() {
            Some(1) => vus += 1,
            Some(2) => {
                vus += 1;
                outils = v["result"]["tools"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect())
                    .unwrap_or_default();
            }
            Some(3) => {
                vus += 1;
                ms = t0.elapsed().as_millis();
                texte = v["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
                if texte.is_empty() {
                    texte = v["error"]["message"].as_str().unwrap_or("").to_string();
                }
            }
            _ => {}
        }
    }
    let _ = child.wait();
    Ok((outils, ms, texte))
}

pub fn run(o: Options) -> i32 {
    let mut problemes = 0;
    println!("Cortex setup");
    // 1. Index
    let root = match o.path.clone().unwrap_or_else(|| PathBuf::from(".")).canonicalize() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cortex setup: invalid path: {e}");
            return 2;
        }
    };
    let existant = projet_existant(&root);
    let nom = o.name.clone().or(existant.clone()).unwrap_or_else(|| nom_par_defaut(&root));
    if existant.is_none() {
        if let Some(r) = crate::atlas::project_root(&nom) {
            if sans_prefixe_windows(&PathBuf::from(&r)).to_lowercase() != sans_prefixe_windows(&root).to_lowercase() {
                eprintln!("cortex setup: a project named '{nom}' already exists for {r}. Pick another name: cortex setup --name <Name>");
                return 2;
            }
        }
    }
    let t0 = Instant::now();
    let res = if existant.is_some() {
        crate::atlas::fresh::update_full(&nom, &root).map(|_| ()).map_err(|e| e.to_string())
    } else {
        crate::index::build_index(&nom, &root)
            .map_err(|e| e.to_string())
            .and_then(|(idx, tracked)| crate::atlas::rebuild_full(&nom, &idx, tracked).map_err(|e| e.to_string()))
    };
    if let Err(e) = res {
        eprintln!("cortex setup: indexing failed: {e}");
        return 1;
    }
    let (nf, ns, nl, h) = match crate::atlas::ensure_and_open(&nom) {
        Ok(h) => {
            let (f, s, l) = h.counts();
            (f, s, l, h)
        }
        Err(e) => {
            eprintln!("cortex setup: cannot open the index: {e}");
            return 1;
        }
    };
    if nf == 0 {
        drop(h);
        if existant.is_none() {
            let _ = std::fs::remove_dir_all(crate::index::cortex_home().join(&nom));
            // pas d'index vide qui traîne
        }
        eprintln!(
            "cortex setup: no source file found in {}. Run it from your project folder (or: cortex setup <path>).",
            sans_prefixe_windows(&root)
        );
        return 1;
    }
    println!(
        "[1/4] Index    {nom}: {nf} files, {nl} lines, {ns} symbols in {:.1}s ({}; refreshed on every call)",
        t0.elapsed().as_secs_f64(),
        if existant.is_some() { "already indexed, updated" } else { "new" }
    );
    let fichier = fichier_exemple(&h);
    let mot = fichier.as_deref().map(mot_exemple).unwrap_or_else(|| nom.clone());
    drop(h);

    // 2. Agent
    let cmd = commande_cortex();
    let profil = profil_mcp(o.full);
    let (n_outils, car) =
        crate::mcp::poids_definitions(if o.full { crate::mcp::Profil::CompletEtRun } else { crate::mcp::Profil::CompactEtFind });
    let profil_txt = if o.full {
        format!("full: all {n_outils} tools, about {} tokens of tool definitions", car / 4)
    } else {
        format!("compact: cortex_run + cortex_find, about {} tokens of tool definitions", car / 4)
    };
    let ligne_claude = format!("claude mcp add --scope user cortex -- {cmd} {}", profil.join(" "));
    if o.no_register {
        println!("[2/4] Agent    skipped (--no-register). Claude Code: {ligne_claude}");
    } else {
        match enregistrer_claude(&cmd, &profil, o.force) {
            Enreg::Fait => {
                println!("[2/4] Agent    Claude Code: MCP server \"cortex\" registered for all your projects (profile {profil_txt})")
            }
            Enreg::Deja => println!(
                "[2/4] Agent    Claude Code: MCP server \"cortex\" is already registered (kept; --force to re-register with this profile)"
            ),
            Enreg::Absent => println!("[2/4] Agent    Claude Code not found on this machine. If you use it, run: {ligne_claude}"),
            Enreg::Echec(m) => {
                problemes += 1;
                println!("[2/4] Agent    ! `claude mcp add` failed: {m}\n               Run it yourself: {ligne_claude}");
            }
        }
    }
    // 3. Skill
    if o.no_skill {
        println!("[3/4] Skill    skipped (--no-skill)");
    } else {
        match home().map(|h| installer_skill(&h)) {
            Some(Ok((f, true))) => println!("[3/4] Skill    installed {}", sans_prefixe_windows(&f)),
            Some(Ok((f, false))) => println!("[3/4] Skill    already up to date ({})", sans_prefixe_windows(&f)),
            Some(Err(e)) => {
                problemes += 1;
                println!("[3/4] Skill    ! could not write ~/.claude/skills/cortex/SKILL.md: {e}");
            }
            None => println!("[3/4] Skill    skipped (no home folder found)"),
        }
    }
    // 4. Vérification : le vrai serveur, en sous-processus
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cortex"));
    match verifier_mcp(&exe, &profil, &nom, &mot) {
        Ok((outils, ms, texte)) => {
            let bon = texte.contains("== b card") && !texte.contains("erreur :");
            if bon && outils.iter().any(|t| t == "cortex_run") {
                let liste = if outils.len() > 6 { format!("{} tools", outils.len()) } else { outils.join(", ") };
                println!("[4/4] Check    the MCP server answers: {liste}; a 2-step script ran in {ms} ms");
            } else {
                problemes += 1;
                let extrait: String = texte.lines().take(3).collect::<Vec<_>>().join(" | ");
                println!(
                    "[4/4] Check    ! the server started but the test script did not return what was expected (tools: {}). Got: {extrait}",
                    outils.join(", ")
                );
            }
        }
        Err(e) => {
            problemes += 1;
            println!("[4/4] Check    ! {e}");
        }
    }

    // Raccourci de l'application (option, Windows)
    if o.shortcut {
        println!("[+]   Shortcut  \"Cortex\" app (Start menu and Desktop):");
        if crate::app::installer_raccourcis() != 0 {
            problemes += 1;
        }
    }

    // Fin : essayez
    println!();
    if problemes == 0 {
        println!("Ready. Restart your agent session (the MCP server is loaded when it starts), then try:");
    } else {
        println!("Cortex is installed but {problemes} step(s) above need your attention. Once fixed, restart your agent and try:");
    }
    println!("  In your agent:   \"Use cortex_run to find where {mot} is handled and who calls it.\"");
    println!("  In a terminal:   cortex find \"{mot}\"");
    if let Some(f) = &fichier {
        println!("                   cortex outline {f}");
    }
    println!(
        "  The app:         cortex app   (a window to search your projects and watch your agent; setup --shortcut adds a Start menu icon)"
    );
    if cfg!(windows) {
        println!("  Script mode:     '[{{\"tool\":\"help\"}}]' | cortex run -p {nom} -     (PowerShell)");
    } else {
        println!("  Script mode:     cortex run -p {nom} -e '[{{\"tool\":\"help\"}}]'");
    }
    println!();
    println!("Other agents (same server, same command):");
    let args_json = profil.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(", ");
    println!("  Cursor (~/.cursor/mcp.json) / Gemini CLI (~/.gemini/settings.json):");
    println!("    {{ \"mcpServers\": {{ \"cortex\": {{ \"command\": \"{cmd}\", \"args\": [{args_json}] }} }} }}");
    println!("  Codex CLI (~/.codex/config.toml):");
    println!("    [mcp_servers.cortex]");
    println!("    command = \"{cmd}\"");
    println!("    args = [{args_json}]");
    println!("  VS Code (.vscode/mcp.json):");
    println!("    {{ \"servers\": {{ \"cortex\": {{ \"type\": \"stdio\", \"command\": \"{cmd}\", \"args\": [{args_json}] }} }} }}");
    println!();
    println!("Guide: docs/QUICKSTART.md · Script mode: docs/RUN.md");
    if problemes == 0 {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nom_par_defaut_nettoie() {
        assert_eq!(nom_par_defaut(Path::new("/x/Mon App (v2)")), "Mon-App--v2");
        assert_eq!(nom_par_defaut(Path::new("/x/api_server")), "api_server");
        assert_eq!(nom_par_defaut(Path::new("/")), "project");
    }

    #[test]
    fn profils_mcp() {
        assert_eq!(profil_mcp(false), vec!["mcp", "--compact", "--with-find"]);
        assert_eq!(profil_mcp(true), vec!["mcp", "--with-run"]);
    }

    #[test]
    fn mot_exemple_depuis_un_chemin() {
        assert_eq!(mot_exemple("src/user_session.rs"), "user session");
        assert_eq!(mot_exemple("src/router/index.ts"), "router");
        assert_eq!(mot_exemple("main.py"), "main");
    }

    #[test]
    fn skill_embarque_et_installe_sans_reecrire() {
        assert!(SKILL.starts_with("---\nname: cortex") || SKILL.starts_with("---\r\nname: cortex"));
        let d = std::env::temp_dir().join(format!("cortex-setup-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (f, ecrit) = installer_skill(&d).unwrap();
        assert!(ecrit && f.is_file());
        let (_, ecrit) = installer_skill(&d).unwrap();
        assert!(!ecrit, "déjà à jour : rien à écrire");
        std::fs::write(&f, "vieux").unwrap();
        assert!(installer_skill(&d).unwrap().1, "version différente : mise à jour");
        std::fs::remove_dir_all(&d).ok();
    }
}
