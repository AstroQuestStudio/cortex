//! « Cerveau » : le graphe visible du code d'un projet indexé.
//!
//! - nœuds = les symboles (fonctions, classes, types…) hors imports et titres de docs ;
//! - arêtes = les appels RÉSOLUS de l'atlas (jamais d'arête devinée), dédoublonnés ;
//! - regroupement = dossier > fichier > symboles ; la mise en page est calculée ICI (multi-cœurs,
//!   rayon) : chaque dossier est empaqueté par forces à partir de ses enfants (sous-dossiers et
//!   fichiers : non-recouvrement, ressorts entre enfants qui s'appellent, gravité), du plus profond
//!   vers la racine ; puis les symboles sont posés en tournesol dans le disque de leur fichier.
//! - le résultat est un blob BINAIRE compact (tableaux typés prêts pour le GPU), mis en cache dans
//!   le dossier de l'index du projet (`brain-v1.bin`), invalidé quand l'atlas change.
//!
//! Les positions n'ont de sens que par grappes (qui est proche de quoi) : c'est un dessin, pas une
//! mesure. Les NOMBRES (symboles, liens, temps) sont les vrais.

use crate::atlas::Handle;
use crate::symbol::SymbolKind;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

pub const VERSION: u32 = 1;
/// Version de l'algorithme de mise en page : fait partie de la clé du cache (changer la mise en page invalide les caches).
const MISE_EN_PAGE: u32 = 3;
const GOLDEN: f32 = 2.399_963_2;

pub struct Brain {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    pub node_file: Vec<u32>,
    pub kind: Vec<u8>,
    pub rank: Vec<u8>,
    pub name: Vec<String>,
    pub edges: Vec<[u32; 2]>,
    pub files: Vec<BFile>,
    pub folders: Vec<BFolder>,
    pub total_symbols: u32,
    pub total_files: u32,
    pub hidden: u32,
    pub extract_ms: f32,
    pub layout_ms: f32,
}

pub struct BFile {
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub folder: u32,
    pub n: u32,
}

pub struct BFolder {
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub parent: u32,
    pub depth: u8,
    pub n: u32,
}

/// Code de genre côté GPU/page : 0 fonction, 1 méthode, 2 classe/composant, 3 struct, 4 interface,
/// 5 enum, 6 type, 7 constante, 8 autre.
pub fn code_genre(k: SymbolKind) -> u8 {
    match k {
        SymbolKind::Function | SymbolKind::Hook => 0,
        SymbolKind::Method => 1,
        SymbolKind::Class | SymbolKind::Component => 2,
        SymbolKind::Struct => 3,
        SymbolKind::Interface => 4,
        SymbolKind::Enum => 5,
        SymbolKind::Type => 6,
        SymbolKind::Const => 7,
        _ => 8,
    }
}

fn affiche(k: SymbolKind) -> bool {
    !matches!(k, SymbolKind::Import | SymbolKind::Export | SymbolKind::Heading)
}

// ─── Extraction depuis l'atlas ──────────────────────────────────────────────────────────────

struct FichierBrut {
    path: String,
    g: u32,
    /// (g du symbole, nom, genre, rang d'homonymie)
    symboles: Vec<(u32, String, u8, u8)>,
}

fn extraire_fichier(h: &Handle, path: &str, g: u32) -> FichierBrut {
    let tous = h.symbols_of(g);
    let mut vus: HashMap<&str, u32> = HashMap::new();
    let mut symboles = Vec::new();
    for r in &tous {
        let k = r.kind();
        if k == SymbolKind::Heading {
            continue;
        }
        let nom = r.name();
        let c = vus.entry(nom).or_insert(0);
        *c += 1;
        if !affiche(k) || nom.is_empty() {
            continue;
        }
        symboles.push((r.g, nom.replace(['\n', '\r'], " "), code_genre(k), (*c).min(255) as u8));
    }
    FichierBrut { path: path.to_string(), g, symboles }
}

/// Construit le cerveau d'un projet : extraction, mise en page, tout en mémoire.
pub fn construire(h: &Handle) -> Brain {
    let t0 = Instant::now();
    let fichiers_g: Vec<(u32, String)> = h.live_files().map(|r| (r.g, r.name().to_string())).collect();
    let total_files = fichiers_g.len() as u32;
    let bruts: Vec<FichierBrut> = fichiers_g.par_iter().map(|(g, p)| extraire_fichier(h, p, *g)).collect();
    // Les fichiers sans symbole affiché ne sont pas dessinés.
    let bruts: Vec<FichierBrut> = bruts.into_iter().filter(|f| !f.symboles.is_empty()).collect();
    let next_id = h.v().next_id as usize;
    let mut fichier_de_g = vec![u32::MAX; next_id];
    let mut noeud_de_g = vec![u32::MAX; next_id];
    let mut n_total = 0usize;
    for (fi, f) in bruts.iter().enumerate() {
        fichier_de_g[f.g as usize] = fi as u32;
        for (g, ..) in &f.symboles {
            noeud_de_g[*g as usize] = n_total as u32;
            n_total += 1;
        }
    }
    let mut name = Vec::with_capacity(n_total);
    let mut kind = Vec::with_capacity(n_total);
    let mut rank = Vec::with_capacity(n_total);
    let mut node_file = Vec::with_capacity(n_total);
    let mut gs = Vec::with_capacity(n_total);
    for (fi, f) in bruts.iter().enumerate() {
        for (g, nom, k, rg) in &f.symboles {
            name.push(nom.clone());
            kind.push(*k);
            rank.push(*rg);
            node_file.push(fi as u32);
            gs.push(*g);
        }
    }
    // Arêtes : appels résolus entre symboles affichés, sans doublon ni boucle.
    let edges: Vec<[u32; 2]> = (0..n_total)
        .into_par_iter()
        .flat_map_iter(|i| {
            let mut cibles: Vec<u32> = h
                .calls_raw(gs[i])
                .iter()
                .filter_map(|&t| noeud_de_g.get(t as usize).copied().filter(|&n| n != u32::MAX && n as usize != i))
                .collect();
            cibles.sort_unstable();
            cibles.dedup();
            cibles.into_iter().map(move |t| [i as u32, t])
        })
        .collect();
    // Arêtes de fichier à fichier (appels + imports) : la matière de la mise en page.
    let mut poids: HashMap<(u32, u32), u32> = HashMap::new();
    for e in &edges {
        let (a, b) = (node_file[e[0] as usize], node_file[e[1] as usize]);
        if a != b {
            *poids.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    for (fi, f) in bruts.iter().enumerate() {
        for &t in h.imports_raw(f.g) {
            if let Some(&fj) = fichier_de_g.get(t as usize) {
                if fj != u32::MAX && fj as usize != fi {
                    *poids.entry(((fi as u32).min(fj), (fi as u32).max(fj))).or_insert(0) += 1;
                }
            }
        }
    }
    let (_, total_symbols, _) = h.counts();
    let hidden = total_symbols.saturating_sub(n_total) as u32;
    let extract_ms = t0.elapsed().as_secs_f32() * 1000.0;

    // Mise en page.
    let t1 = Instant::now();
    let chemins: Vec<&str> = bruts.iter().map(|f| f.path.as_str()).collect();
    let comptes: Vec<u32> = bruts.iter().map(|f| f.symboles.len() as u32).collect();
    let mut aretes_f: Vec<(u32, u32, u32)> = poids.into_iter().map(|((a, b), w)| (a, b, w)).collect();
    aretes_f.sort_unstable();
    let lay = mise_en_page(&chemins, &comptes, &aretes_f);
    // Symboles en tournesol dans le disque de leur fichier.
    let mut x = vec![0f32; n_total];
    let mut y = vec![0f32; n_total];
    let mut debut = 0usize;
    for (fi, f) in bruts.iter().enumerate() {
        let n = f.symboles.len();
        let (cx, cy, r) = (lay.fx[fi], lay.fy[fi], lay.fr[fi]);
        let phase = (hash_str(&f.path) % 6283) as f32 / 1000.0;
        for k in 0..n {
            let rho = r * 0.94 * (((k as f32) + 0.5) / n as f32).sqrt();
            let a = k as f32 * GOLDEN + phase;
            x[debut + k] = cx + rho * a.cos();
            y[debut + k] = cy + rho * a.sin();
        }
        debut += n;
    }
    let files: Vec<BFile> = bruts
        .iter()
        .enumerate()
        .map(|(i, f)| BFile {
            path: f.path.clone(),
            x: lay.fx[i],
            y: lay.fy[i],
            r: lay.fr[i],
            folder: lay.fdossier[i],
            n: f.symboles.len() as u32,
        })
        .collect();
    let layout_ms = t1.elapsed().as_secs_f32() * 1000.0;
    Brain {
        x,
        y,
        node_file,
        kind,
        rank,
        name,
        edges,
        files,
        folders: lay.dossiers,
        total_symbols: total_symbols as u32,
        total_files,
        hidden,
        extract_ms,
        layout_ms,
    }
}

fn hash_str(s: &str) -> u32 {
    let mut h = 2166136261u32;
    for b in s.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    h
}

// ─── Mise en page ───────────────────────────────────────────────────────────────────────────

pub struct Disposition {
    pub fx: Vec<f32>,
    pub fy: Vec<f32>,
    pub fr: Vec<f32>,
    pub fdossier: Vec<u32>,
    pub dossiers: Vec<BFolder>,
}

fn rayon_fichier(n: u32) -> f32 {
    0.75 * (n as f32).sqrt() + 1.0
}

/// Empaquetage par forces d'un ensemble de disques (les enfants d'un dossier) : non-recouvrement,
/// ressorts entre disques liés par des appels, gravité vers l'origine (qui les serre). Séquentiel et
/// déterministe ; `pos` est à la fois le point de départ et le résultat.
fn empaqueter(r: &[f32], debut: &[usize], adj: &[(u32, f32)], pos: &mut [(f32, f32)]) {
    let m = r.len();
    if m < 2 {
        return;
    }
    let rm = (r.iter().sum::<f32>() / m as f32).max(0.5);
    let mut rs: Vec<f32> = r.to_vec();
    rs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let r95 = rs[((m as f32 * 0.95) as usize).min(m - 1)].max(1.0);
    let geants: Vec<u32> = (0..m as u32).filter(|&i| r[i as usize] > r95 * 1.5).collect();
    let petit = m <= 48;
    let cell = r95 * 2.0 + 2.0;
    let tours = if m > 20_000 {
        60
    } else if m > 3_000 {
        90
    } else if m > 300 {
        130
    } else {
        200
    };
    let gap = 1.0f32;
    let gravite = 0.05f32;
    let mut nxt = vec![(0f32, 0f32); m];
    for t in 0..tours {
        let cool = 1.0 - t as f32 / tours as f32;
        let pas_max = rm * (0.15 + 0.85 * cool) + 0.2;
        let mut cases: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        if !petit {
            for i in 0..m as u32 {
                if r[i as usize] <= r95 * 1.5 {
                    let (x, y) = pos[i as usize];
                    cases.entry(((x / cell).floor() as i32, (y / cell).floor() as i32)).or_default().push(i);
                }
            }
        }
        for i in 0..m {
            let (px, py) = pos[i];
            let (mut dx, mut dy) = (0f32, 0f32);
            let mut repousse = |j: usize| {
                if j == i {
                    return;
                }
                let (ex, ey) = (px - pos[j].0, py - pos[j].1);
                let d2 = ex * ex + ey * ey;
                let mini = r[i] + r[j] + gap;
                if d2 < mini * mini {
                    let d = d2.sqrt();
                    let (ux, uy) =
                        if d > 1e-4 { (ex / d, ey / d) } else { (((i * 7 + j) % 13) as f32 - 6.0, ((i + j * 5) % 11) as f32 - 5.0) };
                    let n = (ux * ux + uy * uy).sqrt().max(1e-4);
                    let f = (mini - d) * 0.5;
                    dx += ux / n * f;
                    dy += uy / n * f;
                }
            };
            if petit {
                for j in 0..m {
                    repousse(j);
                }
            } else {
                if r[i] <= r95 * 1.5 {
                    let (cx, cy) = ((px / cell).floor() as i32, (py / cell).floor() as i32);
                    for ax in -1..=1 {
                        for ay in -1..=1 {
                            if let Some(v) = cases.get(&(cx + ax, cy + ay)) {
                                for &j in v {
                                    repousse(j as usize);
                                }
                            }
                        }
                    }
                } else {
                    for j in 0..m {
                        repousse(j);
                    }
                }
                for &g in &geants {
                    if r[i] <= r95 * 1.5 {
                        repousse(g as usize);
                    }
                }
            }
            for &(j, lw) in &adj[debut[i]..debut[i + 1]] {
                let j = j as usize;
                let (ex, ey) = (pos[j].0 - px, pos[j].1 - py);
                let d = (ex * ex + ey * ey).sqrt().max(1e-4);
                let cible = r[i] + r[j] + gap;
                if d > cible {
                    let f = (d - cible) * 0.10 * lw.min(4.0);
                    dx += ex / d * f;
                    dy += ey / d * f;
                }
            }
            dx -= px * gravite;
            dy -= py * gravite;
            let n = (dx * dx + dy * dy).sqrt();
            if n > pas_max {
                dx *= pas_max / n;
                dy *= pas_max / n;
            }
            nxt[i] = (px + dx, py + dy);
        }
        pos.copy_from_slice(&nxt);
    }
}

/// Mise en page hiérarchique : chaque dossier est empaqueté (par forces) à partir de ses enfants,
/// du plus profond vers la racine ; puis les positions relatives sont composées de haut en bas.
/// Déterministe, et indépendante du nombre de fils (les dossiers d'un même niveau sont indépendants).
pub fn mise_en_page(chemins: &[&str], comptes: &[u32], aretes: &[(u32, u32, u32)]) -> Disposition {
    let nf = chemins.len();
    // Arbre des dossiers (le parent est toujours créé avant ses enfants).
    let mut index: HashMap<String, u32> = HashMap::new();
    let mut dossiers: Vec<BFolder> = vec![BFolder { path: String::new(), x: 0.0, y: 0.0, r: 0.0, parent: u32::MAX, depth: 0, n: 0 }];
    index.insert(String::new(), 0);
    let mut fdossier = vec![0u32; nf];
    for (i, p) in chemins.iter().enumerate() {
        let dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let mut courant = 0u32;
        if !dir.is_empty() {
            let mut acc = String::new();
            for seg in dir.split('/') {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(seg);
                courant = match index.get(&acc) {
                    Some(&d) => d,
                    None => {
                        let d = dossiers.len() as u32;
                        dossiers.push(BFolder {
                            path: acc.clone(),
                            x: 0.0,
                            y: 0.0,
                            r: 0.0,
                            parent: courant,
                            depth: dossiers[courant as usize].depth.saturating_add(1),
                            n: 0,
                        });
                        index.insert(acc.clone(), d);
                        d
                    }
                };
            }
        }
        fdossier[i] = courant;
    }
    let nd = dossiers.len();
    let fr: Vec<f32> = comptes.iter().map(|&n| rayon_fichier(n)).collect();
    // Enfants de chaque dossier : fichiers (id = indice) puis sous-dossiers (id = nf + indice).
    let mut enfants: Vec<Vec<u32>> = vec![Vec::new(); nd];
    for (i, &d) in fdossier.iter().enumerate() {
        enfants[d as usize].push(i as u32);
    }
    for (d, dos) in dossiers.iter().enumerate().skip(1) {
        let p = dos.parent as usize;
        enfants[p].push((nf + d) as u32);
    }
    let mut local = vec![0u32; nf + nd];
    for e in &enfants {
        for (k, &c) in e.iter().enumerate() {
            local[c as usize] = k as u32;
        }
    }
    // Arêtes agrégées au dossier qui est l'ancêtre commun le plus bas : (dossier, a, b, poids).
    let mut agr: Vec<(u32, u32, u32, f32)> = Vec::with_capacity(aretes.len());
    for &(a, b, w) in aretes {
        let (mut x, mut y) = (fdossier[a as usize] as usize, fdossier[b as usize] as usize);
        let (mut ca, mut cb) = (a, b);
        while dossiers[x].depth > dossiers[y].depth {
            ca = (nf + x) as u32;
            x = dossiers[x].parent as usize;
        }
        while dossiers[y].depth > dossiers[x].depth {
            cb = (nf + y) as u32;
            y = dossiers[y].parent as usize;
        }
        while x != y {
            ca = (nf + x) as u32;
            cb = (nf + y) as u32;
            x = dossiers[x].parent as usize;
            y = dossiers[y].parent as usize;
        }
        if ca != cb {
            let (la, lb) = (local[ca as usize], local[cb as usize]);
            agr.push((x as u32, la.min(lb), la.max(lb), (1.0 + w as f32).ln()));
        }
    }
    agr.sort_by(|p, q| (p.0, p.1, p.2).cmp(&(q.0, q.1, q.2)));
    let mut fusion: Vec<(u32, u32, u32, f32)> = Vec::with_capacity(agr.len());
    for e in agr {
        match fusion.last_mut() {
            Some(l) if (l.0, l.1, l.2) == (e.0, e.1, e.2) => l.3 += e.3,
            _ => fusion.push(e),
        }
    }
    let mut plage: Vec<(usize, usize)> = vec![(0, 0); nd];
    {
        let mut i = 0;
        while i < fusion.len() {
            let d = fusion[i].0 as usize;
            let mut j = i;
            while j < fusion.len() && fusion[j].0 as usize == d {
                j += 1;
            }
            plage[d] = (i, j);
            i = j;
        }
    }
    // Du plus profond au plus haut : un niveau à la fois, les dossiers d'un niveau en parallèle.
    let max_depth = dossiers.iter().map(|d| d.depth).max().unwrap_or(0);
    let mut rayon_d = vec![0f32; nd];
    let mut rel: Vec<(f32, f32)> = vec![(0.0, 0.0); nf + nd]; // position relative au centre du dossier parent
    let mut nsym = vec![0u32; nd];
    for niveau in (0..=max_depth).rev() {
        let ids: Vec<usize> = (0..nd).filter(|&d| dossiers[d].depth == niveau).collect();
        let resultats: Vec<(usize, Vec<(f32, f32)>, f32, u32)> = ids
            .par_iter()
            .map(|&d| {
                let ch = &enfants[d];
                let m = ch.len();
                let rr: Vec<f32> = ch.iter().map(|&c| if (c as usize) < nf { fr[c as usize] } else { rayon_d[c as usize - nf] }).collect();
                let n_sym: u32 = ch.iter().map(|&c| if (c as usize) < nf { comptes[c as usize] } else { nsym[c as usize - nf] }).sum();
                // départ : tournesol, les plus gros au centre
                let mut ordre: Vec<usize> = (0..m).collect();
                ordre.sort_by(|&a, &b| rr[b].partial_cmp(&rr[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
                let mut pos = vec![(0f32, 0f32); m];
                let mut cumul = 0f32;
                let phase = (hash_str(&dossiers[d].path) % 6283) as f32 / 1000.0;
                for (k, &i) in ordre.iter().enumerate() {
                    let a = std::f32::consts::PI * (rr[i] + 1.0) * (rr[i] + 1.0);
                    let rho = ((cumul + a / 2.0) / std::f32::consts::PI).sqrt() * 1.25;
                    cumul += a;
                    let th = k as f32 * GOLDEN + phase;
                    pos[i] = (rho * th.cos(), rho * th.sin());
                }
                // voisinage (CSR) des arêtes agrégées de ce dossier
                let (a0, a1) = plage[d];
                let mut deg = vec![0usize; m + 1];
                for e in &fusion[a0..a1] {
                    deg[e.1 as usize] += 1;
                    deg[e.2 as usize] += 1;
                }
                let mut debut = vec![0usize; m + 1];
                for i in 0..m {
                    debut[i + 1] = debut[i] + deg[i];
                }
                let mut cur = debut.clone();
                let mut adj = vec![(0u32, 0f32); debut[m]];
                for e in &fusion[a0..a1] {
                    adj[cur[e.1 as usize]] = (e.2, e.3);
                    cur[e.1 as usize] += 1;
                    adj[cur[e.2 as usize]] = (e.1, e.3);
                    cur[e.2 as usize] += 1;
                }
                empaqueter(&rr, &debut, &adj, &mut pos);
                // recentrer sur le centre de masse (pondéré par l'aire) et mesurer le rayon englobant
                let (mut sx, mut sy, mut sw) = (0f64, 0f64, 0f64);
                for i in 0..m {
                    let w = (rr[i] * rr[i]) as f64;
                    sx += pos[i].0 as f64 * w;
                    sy += pos[i].1 as f64 * w;
                    sw += w;
                }
                let (cx, cy) = if sw > 0.0 { ((sx / sw) as f32, (sy / sw) as f32) } else { (0.0, 0.0) };
                let mut rayon = 1.0f32;
                for i in 0..m {
                    pos[i] = (pos[i].0 - cx, pos[i].1 - cy);
                    rayon = rayon.max((pos[i].0 * pos[i].0 + pos[i].1 * pos[i].1).sqrt() + rr[i]);
                }
                (d, pos, rayon, n_sym)
            })
            .collect();
        for (d, pos, rayon, n_sym) in resultats {
            rayon_d[d] = rayon;
            nsym[d] = n_sym;
            for (k, &c) in enfants[d].iter().enumerate() {
                rel[c as usize] = pos[k];
            }
        }
    }
    // Composition descendante : positions absolues.
    let mut centre = vec![(0f32, 0f32); nd];
    for d in 1..nd {
        let p = dossiers[d].parent as usize;
        let r = rel[nf + d];
        centre[d] = (centre[p].0 + r.0, centre[p].1 + r.1);
    }
    let mut fx = vec![0f32; nf];
    let mut fy = vec![0f32; nf];
    for i in 0..nf {
        let c = centre[fdossier[i] as usize];
        fx[i] = c.0 + rel[i].0;
        fy[i] = c.1 + rel[i].1;
    }
    for d in 0..nd {
        dossiers[d].x = centre[d].0;
        dossiers[d].y = centre[d].1;
        dossiers[d].r = rayon_d[d];
        dossiers[d].n = nsym[d];
    }
    Disposition { fx, fy, fr, fdossier, dossiers }
}

// ─── Format binaire ─────────────────────────────────────────────────────────────────────────

fn pousse_f32(v: &mut Vec<u8>, a: &[f32]) {
    for x in a {
        v.extend_from_slice(&x.to_le_bytes());
    }
}
fn pousse_u32(v: &mut Vec<u8>, a: &[u32]) {
    for x in a {
        v.extend_from_slice(&x.to_le_bytes());
    }
}
fn pousse_u8(v: &mut Vec<u8>, a: &[u8]) {
    v.extend_from_slice(a);
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

pub const TAILLE_ENTETE: usize = 64;
/// Octet (offset) du drapeau « servi depuis le cache » dans l'en-tête.
pub const OFFSET_CACHE: usize = 44;

impl Brain {
    /// Sérialise : en-tête de 64 octets puis les tableaux (alignés sur 4 octets), voir `docs/APP.md`.
    pub fn serialiser(&self) -> Vec<u8> {
        let (n, e, f, d) = (self.x.len(), self.edges.len(), self.files.len(), self.folders.len());
        let mut chaines = String::new();
        for fi in &self.files {
            chaines.push_str(&fi.path);
            chaines.push('\n');
        }
        for fo in &self.folders {
            chaines.push_str(&fo.path);
            chaines.push('\n');
        }
        for nm in &self.name {
            chaines.push_str(nm);
            chaines.push('\n');
        }
        let mut v: Vec<u8> = Vec::with_capacity(TAILLE_ENTETE + n * 14 + e * 8 + chaines.len() + 64 * (f + d));
        v.extend_from_slice(b"CBRN");
        for x in [VERSION, n as u32, e as u32, f as u32, d as u32, self.total_symbols, self.hidden] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v.extend_from_slice(&self.extract_ms.to_le_bytes());
        v.extend_from_slice(&self.layout_ms.to_le_bytes());
        v.extend_from_slice(&(chaines.len() as u32).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes()); // 44 : servi depuis le cache ?
        v.extend_from_slice(&self.total_files.to_le_bytes());
        v.resize(TAILLE_ENTETE, 0);
        pousse_f32(&mut v, &self.x);
        pousse_f32(&mut v, &self.y);
        pousse_u32(&mut v, &self.node_file);
        pousse_u8(&mut v, &self.kind);
        pousse_u8(&mut v, &self.rank);
        for ed in &self.edges {
            v.extend_from_slice(&ed[0].to_le_bytes());
            v.extend_from_slice(&ed[1].to_le_bytes());
        }
        pousse_f32(&mut v, &self.files.iter().map(|x| x.x).collect::<Vec<_>>());
        pousse_f32(&mut v, &self.files.iter().map(|x| x.y).collect::<Vec<_>>());
        pousse_f32(&mut v, &self.files.iter().map(|x| x.r).collect::<Vec<_>>());
        pousse_u32(&mut v, &self.files.iter().map(|x| x.folder).collect::<Vec<_>>());
        pousse_u32(&mut v, &self.files.iter().map(|x| x.n).collect::<Vec<_>>());
        pousse_f32(&mut v, &self.folders.iter().map(|x| x.x).collect::<Vec<_>>());
        pousse_f32(&mut v, &self.folders.iter().map(|x| x.y).collect::<Vec<_>>());
        pousse_f32(&mut v, &self.folders.iter().map(|x| x.r).collect::<Vec<_>>());
        pousse_u32(&mut v, &self.folders.iter().map(|x| x.parent).collect::<Vec<_>>());
        pousse_u8(&mut v, &self.folders.iter().map(|x| x.depth).collect::<Vec<_>>());
        pousse_u32(&mut v, &self.folders.iter().map(|x| x.n).collect::<Vec<_>>());
        v.extend_from_slice(chaines.as_bytes());
        v
    }
}

/// Résumé lu dans l'en-tête d'un blob (tests, journaux).
#[derive(Debug, PartialEq)]
pub struct Entete {
    pub noeuds: u32,
    pub aretes: u32,
    pub fichiers: u32,
    pub dossiers: u32,
    pub symboles_total: u32,
    pub depuis_cache: bool,
}

pub fn lire_entete(b: &[u8]) -> Option<Entete> {
    if b.len() < TAILLE_ENTETE || &b[..4] != b"CBRN" {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    if u(4) != VERSION {
        return None;
    }
    Some(Entete {
        noeuds: u(8),
        aretes: u(12),
        fichiers: u(16),
        dossiers: u(20),
        symboles_total: u(24),
        depuis_cache: u(OFFSET_CACHE) == 1,
    })
}

// ─── Cache dans le dossier de l'index ───────────────────────────────────────────────────────

fn chemin_cache(projet: &str) -> PathBuf {
    crate::index::cortex_home().join(projet).join(format!("brain-v{VERSION}.bin"))
}

/// Le blob du cerveau d'un projet : relu du cache si l'atlas n'a pas changé (`cle` = segments de
/// l'atlas), sinon recalculé puis réécrit. Rend (blob, depuis_cache).
pub fn obtenir(projet: &str, h: &Handle) -> (Vec<u8>, bool) {
    let cle = format!("{}|layout{}", h.segments_cle(), MISE_EN_PAGE);
    let f = chemin_cache(projet);
    if let Ok(mut b) = std::fs::read(&f) {
        // [8 octets longueur de clé][clé][blob]
        if b.len() > 8 {
            let kl = u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8])) as usize;
            if b.len() >= 8 + kl && &b[8..8 + kl] == cle.as_bytes() && lire_entete(&b[8 + kl..]).is_some() {
                let mut blob = b.split_off(8 + kl);
                blob[OFFSET_CACHE..OFFSET_CACHE + 4].copy_from_slice(&1u32.to_le_bytes());
                return (blob, true);
            }
        }
    }
    let cerveau = construire(h);
    let blob = cerveau.serialiser();
    let mut fichier = Vec::with_capacity(blob.len() + cle.len() + 8);
    fichier.extend_from_slice(&(cle.len() as u64).to_le_bytes());
    fichier.extend_from_slice(cle.as_bytes());
    fichier.extend_from_slice(&blob);
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, &fichier).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
    (blob, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disposition_test() -> Disposition {
        let chemins = ["src/a.rs", "src/b.rs", "src/sub/c.rs", "lib/d.rs", "lib/e.rs", "README.rs"];
        let comptes = [10u32, 4, 30, 6, 6, 2];
        let aretes = [(0u32, 1u32, 3u32), (1, 2, 1), (3, 4, 5), (0, 3, 1)];
        mise_en_page(&chemins, &comptes, &aretes)
    }

    #[test]
    fn la_mise_en_page_est_finie_deterministe_et_sans_chevauchement_dur() {
        let a = disposition_test();
        let b = disposition_test();
        assert_eq!(a.fx, b.fx);
        assert_eq!(a.fy, b.fy);
        assert!(a.fx.iter().chain(a.fy.iter()).all(|v| v.is_finite()));
        for i in 0..a.fx.len() {
            for j in i + 1..a.fx.len() {
                let d = ((a.fx[i] - a.fx[j]).powi(2) + (a.fy[i] - a.fy[j]).powi(2)).sqrt();
                assert!(d > 0.5 * (a.fr[i] + a.fr[j]), "fichiers {i} et {j} superposés (d = {d})");
            }
        }
    }

    #[test]
    fn les_dossiers_regroupent_leurs_fichiers() {
        let d = disposition_test();
        let noms: Vec<&str> = d.dossiers.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(noms, vec!["", "src", "src/sub", "lib"]);
        assert_eq!(d.dossiers[0].n, 58);
        assert_eq!(d.dossiers[1].n, 44, "src = a + b + sub/c");
        assert_eq!(d.fdossier, vec![1, 1, 2, 3, 3, 0]);
        // chaque fichier est dans le disque de son dossier
        for i in 0..d.fx.len() {
            let f = &d.dossiers[d.fdossier[i] as usize];
            let dist = ((d.fx[i] - f.x).powi(2) + (d.fy[i] - f.y).powi(2)).sqrt();
            assert!(dist <= f.r + 1e-3);
        }
    }

    #[test]
    fn format_binaire_et_en_tete() {
        let b = Brain {
            x: vec![1.0, 2.0],
            y: vec![3.0, 4.0],
            node_file: vec![0, 0],
            kind: vec![0, 2],
            rank: vec![1, 1],
            name: vec!["alpha".into(), "Beta".into()],
            edges: vec![[0, 1]],
            files: vec![BFile { path: "a.ts".into(), x: 0.0, y: 0.0, r: 2.0, folder: 0, n: 2 }],
            folders: vec![BFolder { path: String::new(), x: 0.0, y: 0.0, r: 2.0, parent: u32::MAX, depth: 0, n: 2 }],
            total_symbols: 3,
            total_files: 1,
            hidden: 1,
            extract_ms: 1.5,
            layout_ms: 2.5,
        };
        let blob = b.serialiser();
        assert_eq!(
            lire_entete(&blob),
            Some(Entete { noeuds: 2, aretes: 1, fichiers: 1, dossiers: 1, symboles_total: 3, depuis_cache: false })
        );
        assert_eq!(blob.len() % 4, (blob.len() - TAILLE_ENTETE) % 4);
        // les positions sont à l'offset 64, en f32 petit-boutiste
        assert_eq!(f32::from_le_bytes(blob[64..68].try_into().unwrap()), 1.0);
        assert_eq!(f32::from_le_bytes(blob[72..76].try_into().unwrap()), 3.0);
        assert!(blob.ends_with(b"a.ts\n\nalpha\nBeta\n"), "{:?}", String::from_utf8_lossy(&blob[blob.len() - 20..]));
        assert!(lire_entete(&blob[..10]).is_none());
        let mut faux = blob.clone();
        faux[0] = b'X';
        assert!(lire_entete(&faux).is_none());
    }

    #[test]
    fn de_bout_en_bout_sur_un_vrai_atlas() {
        use crate::atlas::tests::clean;
        let name = "cortex-test-brain-atlas";
        clean(name);
        let dir = std::env::temp_dir().join(format!("cortex-brain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        std::fs::write(
            dir.join("src/a.ts"),
            "import { gamma } from './sub/c'\nexport function alpha() { return beta() + gamma() }\nexport function beta() { return 1 }\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/sub/c.ts"), "export function gamma() { return 2 }\nexport const DELTA = 3\n").unwrap();
        std::fs::write(dir.join("README.md"), "# Titre\n\ntexte\n").unwrap();
        let (idx, tracked) = crate::index::build_index(name, &dir).unwrap();
        crate::atlas::rebuild_full(name, &idx, tracked).unwrap();
        let h = crate::atlas::ensure_and_open(name).unwrap();
        let b = construire(&h);
        let mut noms: Vec<&str> = b.name.iter().map(|s| s.as_str()).collect();
        noms.sort();
        assert_eq!(noms, vec!["alpha", "beta", "gamma"], "imports et titres de docs non dessinés");
        // appels résolus : alpha -> beta (même fichier) et alpha -> gamma (fichier importé)
        let id = |n: &str| b.name.iter().position(|x| x == n).unwrap() as u32;
        let mut aretes = b.edges.clone();
        aretes.sort();
        let mut attendu = vec![[id("alpha"), id("beta")], [id("alpha"), id("gamma")]];
        attendu.sort();
        assert_eq!(aretes, attendu);
        assert_eq!(b.files.len(), 2, "le README sans symbole dessiné n'a pas de disque");
        assert!(b.hidden >= 1, "l'import ou le titre de doc ne sont pas dessinés : {}", b.hidden);
        assert!(b.x.iter().chain(b.y.iter()).all(|v| v.is_finite()));
        // blob + cache : la 2e lecture vient du cache et rend les mêmes tableaux
        let (blob1, c1) = obtenir(name, &h);
        let (blob2, c2) = obtenir(name, &h);
        assert!(!c1 && c2);
        assert_eq!(lire_entete(&blob1).unwrap().noeuds, 3);
        assert_eq!(blob1[TAILLE_ENTETE..], blob2[TAILLE_ENTETE..]);
        std::fs::remove_dir_all(&dir).ok();
        clean(name);
    }

    #[test]
    fn genres() {
        assert_eq!(code_genre(SymbolKind::Function), 0);
        assert_eq!(code_genre(SymbolKind::Component), 2);
        assert_eq!(code_genre(SymbolKind::Const), 7);
        assert!(!affiche(SymbolKind::Import) && !affiche(SymbolKind::Heading) && affiche(SymbolKind::Method));
    }
}
