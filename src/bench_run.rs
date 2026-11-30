//! `cortex bench-run` : le mode script contre les mêmes étapes en appels séparés.
//!
//! Pour chaque tâche de `bench/run/tasks.json` (étapes multi-outils sur un dépôt public indexé) :
//!   - mode « outils séparés » : chaque étape est un appel, sa sortie COMPLÈTE revient à l'agent ;
//!   - mode « script » : un seul `cortex_run`, avec `keep` + `return` + `budget` du script.
//! On compte appels, caractères et jetons (≈ caractères / 4 : approximation) renvoyés, plus les
//! caractères envoyés, les temps, et si les faits clés (ids) du mode séparé se retrouvent dans la
//! réponse du script. Puis le poids des définitions d'outils par profil. Les nombres sont écrits
//! tels quels dans `bench/results-run/` (jamais retouchés).

use crate::mcp::{self, Profil};
use crate::script::{self, Keep, Script};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Instant;

fn jetons(chars: usize) -> usize {
    chars.div_ceil(4)
}

pub fn run(tasks: &Path, out: &Path) {
    let src = std::fs::read_to_string(tasks).unwrap_or_else(|e| {
        eprintln!("bench-run : « {} » illisible : {e}", tasks.display());
        std::process::exit(2);
    });
    let doc: Value = serde_json::from_str(&src).unwrap_or_else(|e| {
        eprintln!("bench-run : JSON invalide : {e}");
        std::process::exit(2);
    });
    std::fs::create_dir_all(out).ok();
    let mut lignes: Vec<String> = Vec::new();
    let mut taches_json: Vec<Value> = Vec::new();
    let entete = format!(
        "{:<26} {:>5} {:>8} {:>7} | {:>5} {:>8} {:>7} | {:>7} {:>9} {:>6}",
        "task", "calls", "chars", "tokens", "calls", "chars", "tokens", "saved", "facts", "top1"
    );
    lignes.push("cortex bench-run : separate tool calls (left) vs one cortex_run (right). tokens ~ chars/4 (approximation).".into());
    lignes.push(format!("{:<26} {:^23} | {:^23} |", "", "separate tools", "cortex_run"));
    lignes.push(entete);
    let (mut s_calls, mut s_chars, mut r_chars, mut r_calls) = (0usize, 0usize, 0usize, 0usize);
    let (mut faits_ok, mut faits_tot, mut top1_ok, mut n) = (0usize, 0usize, 0usize, 0usize);
    for t in doc["tasks"].as_array().cloned().unwrap_or_default() {
        let id = t["id"].as_str().unwrap_or("?").to_string();
        let mut sv = json!({ "steps": t["steps"], "project": t["project"] });
        sv["return"] = t["return"].clone();
        sv["budget"] = t["budget"].clone();
        let sc: Script = match script::parse_valeur(&sv) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("bench-run : tâche {id} : {e}");
                continue;
            }
        };
        // Mode séparé : mêmes étapes, aucune réduction, tout revient.
        let mut sep = Script { etapes: sc.etapes.clone(), project: sc.project.clone(), ..Script::default() };
        for e in sep.etapes.iter_mut() {
            e.keep = Keep::default();
        }
        let mut exec = |nom: &str, a: &Value| mcp::appeler_outil(nom, a);
        // Passe de chauffe (non mesurée) des deux modes : le premier à passer ne paie pas seul
        // l'ouverture de l'atlas et le contrôle de fraîcheur.
        let _ = script::run(&sep, &mut exec);
        let _ = script::run(&sc, &mut exec);
        let t0 = Instant::now();
        let r_sep = script::run(&sep, &mut exec);
        let ms_sep = t0.elapsed().as_secs_f64() * 1000.0;
        let mut texte_sep = String::new();
        let mut entree_sep = 0usize;
        for (e, r) in sep.etapes.iter().zip(&r_sep.etapes) {
            texte_sep.push_str(&format!("== {} {}\n{}\n", r.id, r.tool, r.complet));
            entree_sep += e.tool.chars().count() + e.args.to_string().chars().count();
        }
        let c_sep = texte_sep.chars().count();
        // Mode script : un seul appel.
        let t1 = Instant::now();
        let r_run = script::run(&sc, &mut exec);
        let ms_run = t1.elapsed().as_secs_f64() * 1000.0;
        let c_run = r_run.texte.chars().count();
        let entree_run = sv.to_string().chars().count();
        // Faits clés : les 3 premiers ids de chaque étape renvoyée, vus en mode séparé.
        let retour: Vec<String> = sc.retour.clone().unwrap_or_default();
        let mut cles: Vec<String> = Vec::new();
        for (e, r) in sep.etapes.iter().zip(&r_sep.etapes) {
            if retour.contains(&e.id) {
                for i in script::identifiants(&r.complet).into_iter().take(3) {
                    if !cles.contains(&i) {
                        cles.push(i);
                    }
                }
            }
        }
        let trouves = cles.iter().filter(|i| r_run.texte.contains(i.as_str())).count();
        let top1 = r_sep.etapes.first().map(|r| script::identifiants(&r.complet)).and_then(|v| v.into_iter().next());
        let top1_ok_t = top1.as_ref().is_some_and(|i| r_run.texte.contains(i.as_str()));
        let attendu_sep = t["expect"].as_array().is_some_and(|a| {
            a.iter().filter_map(|x| x.as_str()).any(|p| r_sep.etapes.first().is_some_and(|r| r.complet.contains(p)))
        });
        let attendu_run =
            t["expect"].as_array().is_some_and(|a| a.iter().filter_map(|x| x.as_str()).any(|p| r_run.texte.contains(p)));
        let nb = sep.etapes.len();
        let gain = if c_sep > 0 { 100.0 * (1.0 - c_run as f64 / c_sep as f64) } else { 0.0 };
        lignes.push(format!(
            "{:<26} {:>5} {:>8} {:>7} | {:>5} {:>8} {:>7} | {:>6.1}% {:>5}/{:<3} {:>6}",
            id,
            nb,
            c_sep,
            jetons(c_sep),
            1,
            c_run,
            jetons(c_run),
            gain,
            trouves,
            cles.len(),
            if top1_ok_t { "yes" } else { "NO" }
        ));
        std::fs::write(out.join(format!("{id}.separate.txt")), &texte_sep).ok();
        std::fs::write(out.join(format!("{id}.script.txt")), &r_run.texte).ok();
        taches_json.push(json!({
            "id": id, "project": t["project"], "question": t["question"], "steps": nb,
            "separate": { "calls": nb, "chars_out": c_sep, "tokens_out_approx": jetons(c_sep), "chars_in_approx": entree_sep, "ms": ms_sep },
            "script": { "calls": 1, "chars_out": c_run, "tokens_out_approx": jetons(c_run), "chars_in": entree_run, "ms": ms_run },
            "saved_pct_chars_out": gain,
            "key_ids": cles, "key_ids_found_in_script": trouves,
            "top1_id": top1, "top1_in_script": top1_ok_t,
            "expected_file_in_find_separate": attendu_sep, "expected_file_in_script_output": attendu_run
        }));
        s_calls += nb;
        s_chars += c_sep;
        r_calls += 1;
        r_chars += c_run;
        faits_ok += trouves;
        faits_tot += cles.len();
        top1_ok += top1_ok_t as usize;
        n += 1;
    }
    let gain_tot = if s_chars > 0 { 100.0 * (1.0 - r_chars as f64 / s_chars as f64) } else { 0.0 };
    lignes.push(format!(
        "{:<26} {:>5} {:>8} {:>7} | {:>5} {:>8} {:>7} | {:>6.1}% {:>5}/{:<3} {:>3}/{}",
        "TOTAL",
        s_calls,
        s_chars,
        jetons(s_chars),
        r_calls,
        r_chars,
        jetons(r_chars),
        gain_tot,
        faits_ok,
        faits_tot,
        top1_ok,
        n
    ));
    lignes.push(String::new());
    lignes.push("tool definitions sent to the model at every session start (chars/4, approximation):".into());
    let mut defs = Vec::new();
    for (nom, p) in [
        ("default profile (cortex mcp)", Profil::Complet),
        ("default + cortex_run (--with-run)", Profil::CompletEtRun),
        ("compact (--compact)", Profil::Compact),
        ("compact + find (--compact --with-find)", Profil::CompactEtFind),
    ] {
        let (nb, ch) = mcp::poids_definitions(p);
        lignes.push(format!("  {:<42} {:>2} tools {:>6} chars {:>5} tokens", nom, nb, ch, jetons(ch)));
        defs.push(json!({ "profile": nom, "tools": nb, "chars": ch, "tokens_approx": jetons(ch) }));
    }
    let texte = lignes.join("\n") + "\n";
    print!("{texte}");
    std::fs::write(out.join("results.txt"), &texte).ok();
    let total = json!({
        "tasks": taches_json,
        "total": { "separate_calls": s_calls, "script_calls": r_calls, "separate_chars_out": s_chars, "script_chars_out": r_chars,
                   "separate_tokens_out_approx": jetons(s_chars), "script_tokens_out_approx": jetons(r_chars),
                   "saved_pct_chars_out": gain_tot, "key_ids_found": faits_ok, "key_ids_total": faits_tot, "top1_ok": top1_ok, "tasks": n },
        "definitions": defs,
        "note": "tokens are chars/4 (approximation). Separate mode returns every full tool output; script mode applies the keep/return/budget of each task."
    });
    std::fs::write(out.join("results.json"), serde_json::to_string_pretty(&total).unwrap_or_default()).ok();
}
