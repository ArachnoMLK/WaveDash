//! A legend's animations sorted automatically: signatures, attacks of both weapons, emotes, stances.
//! Sources: HeroTypes.xml (weapons, powers) and powerTypes.csv (animation of each power), read from Game.swz.
use crate::util::sort_key;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimInfo { pub name: String, pub frames: i64, #[serde(default, skip_serializing_if = "Option::is_none")] pub loop_start: Option<i64>, #[serde(default, skip_serializing_if = "Option::is_none")] pub recovery_start: Option<i64> }
/// Animations of a .anm file, by class ("Animation_Sword.swf/a__1HandRearAnimation"), in file order.
#[derive(Clone, Debug, Default)]
pub struct AnimListing { pub classes: Vec<(String, Vec<AnimInfo>)> }
impl AnimListing {
    pub fn read(v: &serde_json::Value) -> Self {
        let classes = v["classes"].as_object().map(|o| o.iter().map(|(k, a)| (k.clone(), serde_json::from_value(a.clone()).unwrap_or_default())).collect()).unwrap_or_default();
        Self { classes }
    }
    pub fn class(&self, name: &str) -> Option<&Vec<AnimInfo>> { self.classes.iter().find(|(k, _)| k == name).map(|(_, a)| a) }
}

#[derive(Clone, Debug)]
pub struct Hero { pub name: String, pub bio: String, pub weapons: Vec<String>, pub powers: HashMap<String, String> }

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anim { pub name: String, pub label: String, pub anim_class: String, pub frames: i64, #[serde(skip_serializing_if = "Option::is_none")] pub parts: Option<Vec<String>> }
#[derive(Clone, Debug, Serialize)]
pub struct AnimGroup { pub id: String, pub label: String, pub items: Vec<Anim> }

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item { pub name: String, #[serde(default)] pub display: String, #[serde(default)] pub anim_class: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub sequence: Option<Vec<String>> }

pub type Row = HashMap<String, String>;
/// powerTypes.csv, in file order.
#[derive(Default)]
pub struct Powers { pub names: Vec<String>, pub rows: HashMap<String, Row> }
impl Powers {
    pub fn new(rows: impl IntoIterator<Item = (String, Row)>) -> Self {
        let mut p = Self::default();
        for (k, r) in rows { if p.rows.insert(k.clone(), r).is_none() { p.names.push(k) } }
        p
    }
}

/* ---------- Names ---------- */
/// Weapon (HeroTypes name) → animation file.
pub fn weapon_anm(w: &str) -> Option<&'static str> { WEAPON_ANM.iter().find(|(k, _)| *k == w).map(|(_, v)| *v) }
pub const WEAPON_ANM: [(&str, &str); 15] = [
    ("Sword", "Animation_Sword"), ("Spear", "Animation_Spear"), ("Hammer", "Animation_Hammer"), ("Pistol", "Animation_Pistols"),
    ("RocketLance", "Animation_Lance"), ("Katar", "Animation_Katar"), ("Axe", "Animation_Axe"), ("Bow", "Animation_Bow"), ("Fists", "Animation_Fists"),
    ("Scythe", "Animation_Scythe"), ("Cannon", "Animation_Cannon"), ("Orb", "Animation_Orb"), ("Boots", "Animation_Boots"),
    ("Greatsword", "Animation_GreatSword"), ("Chakram", "Animation_Chakram"),
];
/// In-game name of a base weapon (English for languages without their own table).
fn weapon_name<'a>(w: &'a str, lang: &str) -> &'a str {
    if lang == "fr" {
        let fr = match w {
            "Sword" => "Épée", "Spear" => "Lance", "Hammer" => "Marteau", "Pistol" => "Blasters", "RocketLance" => "Lance-roquette", "Katar" => "Katars",
            "Axe" => "Hache", "Bow" => "Arc", "Fists" => "Gantelets", "Scythe" => "Faux", "Cannon" => "Canon", "Orb" => "Orbe", "Boots" => "Bottes",
            "Greatsword" => "Espadon", "Chakram" => "Chakram", _ => "",
        };
        if !fr.is_empty() { return fr }
    }
    match w { "Pistol" => "Blasters", "RocketLance" => "Rocket Lance", "Katar" => "Katars", "Fists" => "Gauntlets", _ => w }
}
/// Labels of the automatic groups (signatures, attacks, stances, emotes): French, otherwise English.
fn group_labels(lang: &str) -> [&'static str; 4] {
    if lang == "fr" { ["Signatures", "Attaques", "Postures", "Emotes & danses"] } else { ["Signatures", "Attacks", "Stances", "Emotes & dances"] }
}

/* ---------- Game files ---------- */
static HERO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<HeroType HeroName="([^"]+)">(.*?)</HeroType>"#).unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(HeroDisplayName|BioName|BaseWeapon[12]|SpecialPower[12](?:_Forward|_Down)?)>([^<]*)</([^>]+)>").unwrap());
/// Simple fields of `<HeroType>` (no need for a full XML parser).
pub fn parse_heroes(xml: &str) -> Vec<Hero> {
    HERO.captures_iter(xml).map(|m| {
        let mut tags: HashMap<String, String> = HashMap::new();
        for t in TAG.captures_iter(&m[2]) { if t[1] == t[3] { tags.entry(t[1].to_string()).or_insert_with(|| t[2].to_string()); } }
        let tag = |k: &str| tags.get(k).cloned().unwrap_or_default();
        let display = tag("HeroDisplayName");
        let first = display.chars().next();
        let bio = match (tag("BioName"), first) {
            (b, _) if !b.is_empty() => b,
            (_, Some(c)) => format!("{c}{}", display[c.len_utf8()..].to_lowercase()),
            _ => m[1].to_string(),
        };
        let weapons = [tag("BaseWeapon1"), tag("BaseWeapon2")].into_iter().filter(|w| !w.is_empty() && w != "--").collect();
        let powers = tags.iter().filter(|(k, v)| k.starts_with("SpecialPower") && !v.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
        Hero { name: m[1].to_string(), bio, weapons, powers }
    }).collect()
}

/// Game CSV: first line ignored, then the header; fields possibly quoted.
pub fn parse_csv(text: &str) -> Vec<Row> {
    let body = text.find('\n').map_or("", |i| &text[i + 1..]);
    let (mut rows, mut row, mut field, mut quoted): (Vec<Vec<String>>, Vec<String>, String, bool) = (vec![], vec![], String::new(), false);
    let mut it = body.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            if c == '"' { if it.peek() == Some(&'"') { field.push('"'); it.next(); } else { quoted = false } } else { field.push(c) }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\n' | '\r' => {
                if c == '\r' && it.peek() == Some(&'\n') { it.next(); }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() { row.push(field); rows.push(row) }
    let mut rows = rows.into_iter();
    let Some(head) = rows.next() else { return vec![] };
    rows.filter(|r| r.len() > 1).map(|r| head.iter().enumerate().map(|(i, h)| (h.clone(), r.get(i).cloned().unwrap_or_default())).collect()).collect()
}

/* ---------- Moves ---------- */
fn add(out: &mut Vec<String>, names: Vec<String>) { for n in names { if !out.contains(&n) { out.push(n) } } }
/// Power → animations played (the power then its `ComboName` follow-ups).
pub fn power_anims(power: &str, powers: &Powers) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = Some(power);
    for _ in 0..8 {
        let Some(row) = cur.filter(|c| !c.is_empty()).and_then(|c| powers.rows.get(c)) else { break };
        for part in row.get("CastAnim").map(String::as_str).unwrap_or("").split(',') {
            let name = part.rsplit(':').next().unwrap_or("").trim();
            if !name.is_empty() { add(&mut out, vec![name.to_string()]) }
        }
        cur = row.get("ComboName").map(String::as_str);
    }
    out
}
/// Follow-ups of the same move (combo, hit, ground variant…), without spilling over the next move (Air → AirSide).
static FOLLOW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(Combo[0-9]*|Hit[0-9]*|Miss|Release|Exhaust|Ground\w*|Far|Near|Forward|BounceRecover)?$").unwrap());
/// Animations of a move: the power's combo chain, then its follow-ups (hit, ground…).
pub fn move_anims(base: &str, powers: &Powers) -> Vec<String> {
    let mut out = power_anims(base, powers);
    for name in &powers.names {
        if name != base && name.strip_prefix(base).is_some_and(|r| FOLLOW.is_match(r)) { add(&mut out, power_anims(name, powers)) }
    }
    out
}

/// Main class of a .anm file: the "a__" class with the most content.
pub fn main_class(l: &AnimListing) -> Option<&str> {
    let mut best: Option<&(String, Vec<AnimInfo>)> = None;
    for c in l.classes.iter().filter(|(k, _)| k.contains("/a__")) { if best.is_none_or(|b| c.1.len() > b.1.len()) { best = Some(c) } }
    best.map(|(k, _)| k.as_str())
}

fn clean(n: &str) -> bool { !(n.contains("Swap") || n.contains("_IW") || n.ends_with("UI") || n.ends_with("Po")) }
const SIGS: [(&str, &str); 3] = [("", "NSig"), ("_Forward", "SSig"), ("_Down", "DSig")];
/// Normal attacks, in the order players usually list them: name → power suffix.
const MOVESET: [(&str, &str); 8] = [
    ("NLight", "Neutral"), ("SLight", "Side"), ("DLight", "Down"),
    ("NAir", "Air"), ("SAir", "AirSide"), ("DAir", "AirDown"), ("Recovery", "AirUpHeavy"), ("GP", "GroundPound"),
];
const MOVES: [&str; 17] = ["Ready", "Idle", "Run", "Walk", "Jump", "Fall", "Dodge", "Dash", "Land", "Crouch", "Hit", "Throw", "Ledge", "Wall", "Spawn", "Win", "Lose"];

fn anim(a: &AnimInfo, label: &str, class: &str) -> Anim { Anim { name: a.name.clone(), label: label.into(), anim_class: class.into(), frames: a.frames, parts: None } }
/// A multi-part move: the full chain, then each part.
fn move_items(label: &str, names: &[String], find: impl Fn(&str) -> Option<Anim>) -> Vec<Anim> {
    let parts: Vec<Anim> = names.iter().filter_map(|n| find(n)).collect();
    let Some(first) = parts.first() else { return vec![] };
    if parts.len() == 1 { return vec![Anim { label: label.into(), ..first.clone() }] }
    let whole = Anim { label: label.into(), parts: Some(parts.iter().map(|a| a.name.clone()).collect()), frames: parts.iter().map(|a| a.frames).sum(), ..first.clone() };
    let n = parts.len();
    std::iter::once(whole).chain(parts.into_iter().enumerate().map(|(k, a)| Anim { label: format!("{label} · {}/{n}", k + 1), ..a })).collect()
}

static CAMEL: LazyLock<Regex> = LazyLock::new(|| Regex::new("([a-z])([A-Z])").unwrap());
/// "RobotDance" → "Robot Dance"
pub fn spaced(s: &str) -> String { CAMEL.replace_all(s, "$1 $2").into_owned() }

pub fn legend_groups(hero: &Hero, powers: &Powers, listings: &HashMap<String, AnimListing>, emotes: &AnimListing, lang: &str) -> Vec<AnimGroup> {
    let mut groups = vec![];
    let [l_sigs, l_attacks, l_stances, l_emotes] = group_labels(lang);
    let find = |file: &str, name: &str| listings.get(file)?.classes.iter().find_map(|(cls, l)| l.iter().find(|a| a.name == name).map(|a| anim(a, name, cls)));

    // Signatures: for each weapon, neutral / side / down (with their follow-ups).
    let mut sigs = vec![];
    for (i, w) in hero.weapons.iter().enumerate() {
        let Some(file) = weapon_anm(w) else { continue };
        for (suffix, dir) in SIGS {
            let Some(power) = hero.powers.get(&format!("SpecialPower{}{suffix}", i + 1)) else { continue };
            sigs.extend(move_items(&format!("★ {dir} · {}", weapon_name(w, lang)), &move_anims(power, powers), |n| find(file, n)));
        }
    }
    if !sigs.is_empty() { groups.push(AnimGroup { id: "sigs".into(), label: l_sigs.into(), items: sigs }) }

    // Normal attacks and stances of each weapon (main class of the file).
    for w in &hero.weapons {
        let Some(l) = weapon_anm(w).and_then(|f| listings.get(f)) else { continue };
        let Some(cls) = main_class(l) else { continue };
        let class = l.class(cls).unwrap();
        let all: Vec<&AnimInfo> = class.iter().filter(|a| clean(&a.name)).collect();
        // Named moves (NLight, SAir, Recovery…) from powerTypes, then the rest of the attack animations.
        let prefix = if w == "RocketLance" { "Lance" } else { w };
        let mut items: Vec<Anim> = vec![];
        for (label, suffix) in MOVESET {
            items.extend(move_items(label, &move_anims(&format!("{prefix}{suffix}"), powers), |n| class.iter().find(|a| a.name == n).map(|a| anim(a, n, cls))));
        }
        let named = items.len();
        for a in &all {
            let Some(rest) = a.name.strip_prefix("Attack") else { continue };
            if !a.name.starts_with("AttackSpecial") && !items[..named].iter().any(|x| x.name == a.name) { items.push(anim(a, rest, cls)) }
        }
        groups.push(AnimGroup { id: format!("atk-{w}"), label: format!("{l_attacks} {}", weapon_name(w, lang)), items });
        let moves: Vec<Anim> = all.iter().filter(|a| a.frames > 1 && MOVES.iter().any(|m| a.name.starts_with(m))).map(|a| anim(a, &a.name, cls)).collect();
        if !moves.is_empty() { groups.push(AnimGroup { id: format!("mv-{w}"), label: format!("{l_stances} {}", weapon_name(w, lang)), items: moves }) }
    }

    // Emotes and dances (shared by all legends).
    if let Some(cls) = main_class(emotes) {
        let mut items: Vec<Anim> = emotes.class(cls).unwrap().iter().filter(|a| a.name.starts_with("Taunt") && clean(&a.name)).map(|a| anim(a, &spaced(&a.name[5..]), cls)).collect();
        items.sort_by_cached_key(|a| sort_key(&a.label));
        groups.push(AnimGroup { id: "emotes".into(), label: l_emotes.into(), items });
    }
    groups
}

/* ---------- Effects ---------- */
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(.*?[A-Za-z_])([0-9]+)$").unwrap());
pub fn symbol_name(n: &str) -> String { n.strip_prefix("a_").unwrap_or(n).to_string() }
/// Symbols of an SFX; numbered ones of the same family (Sparkle01, Sparkle02…) form a single effect played in sequence.
pub fn effect_items(file: &str, symbols: &[String]) -> Vec<Item> {
    let mut families: Vec<(String, Vec<(u64, String)>)> = vec![];
    let single = |n: &str| Item { name: n.into(), display: symbol_name(n), anim_class: format!("{file}/{n}"), sequence: None };
    let mut list = vec![];
    for name in symbols {
        match NUMBERED.captures(name) {
            Some(m) => {
                let part = (m[2].parse().unwrap_or(u64::MAX), name.clone());
                match families.iter_mut().find(|f| f.0 == m[1]) { Some(f) => f.1.push(part), None => families.push((m[1].into(), vec![part])) }
            }
            None => list.push(single(name)),
        }
    }
    for (prefix, mut parts) in families {
        if parts.len() < 2 { list.push(single(&parts[0].1)); continue }
        parts.sort_by_key(|p| p.0);
        let mid = &parts[parts.len() / 2].1;          // thumbnail: a frame from the middle, more telling than the first
        list.push(Item { display: symbol_name(&prefix), anim_class: format!("{file}/{mid}"), sequence: Some(parts.iter().map(|p| p.1.clone()).collect()), name: prefix });
    }
    list.sort_by_cached_key(|x| sort_key(&x.display));
    list
}

/// A legend's internal name in its effects: AttackSpecialMonk2… for Wu Shang (Monk), without catching MonkeyKing.
pub fn hero_effect(hero: &str, symbol: &str) -> bool {
    let name: String = hero.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    symbol.match_indices(&name).any(|(i, _)| !symbol[i + name.len()..].starts_with(|c: char| c.is_ascii_lowercase()))
}

/* ---------- Exports ---------- */
const MAX_DURATION: f64 = 300.0;
pub fn export_fps(opts: &serde_json::Value) -> i64 {
    let f = opts["fps"].as_f64().filter(|f| *f != 0.0).unwrap_or(24.0);
    (f + 0.5).floor().clamp(1.0, 60.0) as i64
}
/// Frame sequence of an export: the selection (or everything), then repeated up to the requested duration according to the
/// loop mode (same rules as `exportSequence` in src/shared/studio.ts, which the interface uses for its counter).
pub fn export_sequence(count: usize, opts: &serde_json::Value, loop_start: Option<usize>, loop_end: Option<usize>) -> Vec<usize> {
    let picked: Vec<usize> = opts["frames"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|x| x as usize)).filter(|i| *i < count).collect()).unwrap_or_default();
    let all = picked.is_empty();
    let base = if all { (0..count).collect() } else { picked };
    let duration = opts["duration"].as_f64().unwrap_or(0.0).clamp(0.0, MAX_DURATION);
    let mode = opts["loop"].as_str().unwrap_or("");
    if duration == 0.0 || mode == "off" || base.is_empty() { return base }
    let target = ((duration * export_fps(opts) as f64 + 0.5).floor() as usize).max(1);
    let Some(start) = loop_start.filter(|s| all && mode == "game" && *s < count) else { return base.iter().copied().cycle().take(target).collect() };
    // Like in game: the intro once, the loop repeated, then the end of the animation to finish cleanly. As in the game,
    // the ending can start from any frame of the loop: the requested duration is matched to the frame.
    let end = loop_end.filter(|e| *e > start && *e <= count).unwrap_or(count);
    let (intro, part, outro) = (&base[..start], &base[start..end], &base[end..]);
    if target <= intro.len() + outro.len() { return base[..target].to_vec() }
    intro.iter().copied().chain(part.iter().copied().cycle().take(target - intro.len() - outro.len())).chain(outro.iter().copied()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn names(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }
    fn powers(v: &[(&str, &str, &str)]) -> Powers { Powers::new(v.iter().map(|(n, c, k)| (n.to_string(), HashMap::from([("CastAnim".into(), c.to_string()), ("ComboName".into(), k.to_string())])))) }
    fn listing(v: &[(&str, &[(&str, i64)])]) -> AnimListing { AnimListing { classes: v.iter().map(|(k, a)| (k.to_string(), a.iter().map(|(n, f)| AnimInfo { name: n.to_string(), frames: *f, loop_start: None, recovery_start: None }).collect())).collect() } }
    fn hero(name: &str, p: &[(&str, &str)]) -> Hero { Hero { name: name.into(), bio: name.into(), weapons: names(&["Sword"]), powers: p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() } }

    #[test]
    fn hero_types() {
        let hs = parse_heroes(r#"<HeroTypes><HeroType HeroName="Template"><BioName>T</BioName></HeroType>
<HeroType HeroName="Ninja"><HeroDisplayName>HATTORI</HeroDisplayName><BaseWeapon1>Sword</BaseWeapon1><SpecialPower1>SwordSmashNeutralNinja</SpecialPower1>
<SpecialPower1_Forward>SwordSmashSideNinja</SpecialPower1_Forward><BaseWeapon2>Spear</BaseWeapon2><BioName>Hattori</BioName></HeroType>
<HeroType HeroName="Bot"><HeroDisplayName>BOT</HeroDisplayName><BaseWeapon1>--</BaseWeapon1></HeroType></HeroTypes>"#);
        let h = hs.iter().find(|x| x.name == "Ninja").unwrap();
        assert_eq!((h.bio.as_str(), h.weapons.clone(), h.powers["SpecialPower1_Forward"].as_str()), ("Hattori", names(&["Sword", "Spear"]), "SwordSmashSideNinja"));
        let bot = hs.iter().find(|x| x.name == "Bot").unwrap();
        assert_eq!((bot.bio.as_str(), bot.weapons.len()), ("Bot", 0));
    }

    #[test]
    fn game_csv() {
        let rows = parse_csv("junk line\r\nPowerName,CastAnim,ComboName\r\nA,\"L:One,L:Two\",B\r\nB,\"say \"\"hi\"\"\",\r\n");
        assert_eq!(json!(rows), json!([{ "PowerName": "A", "CastAnim": "L:One,L:Two", "ComboName": "B" }, { "PowerName": "B", "CastAnim": "say \"hi\"", "ComboName": "" }]));
    }

    #[test]
    fn power_chain_never_loops() {
        let p = powers(&[("A", "L:AttackSpecialNinja2Charge", "B"), ("B", "L:AttackSpecialNinja2", "A")]);
        assert_eq!(power_anims("A", &p), names(&["AttackSpecialNinja2Charge", "AttackSpecialNinja2"]));
        assert!(power_anims("unknown", &p).is_empty());
    }

    #[test]
    fn groups_of_a_legend() {
        let sword = listing(&[
            ("Animation_Sword.swf/a__1HandRearAnimation", &[("AttackSpecialNinja3", 30), ("AttackSpecialNinja1", 20), ("AttackCombo1", 12), ("AttackCombo1_SwapPatrick", 12), ("Ready", 40)]),
            ("Animation_Sword.swf/a_SFXSmoke", &[("Ready", 3)]),
        ]);
        let emotes = listing(&[("Animation_Emote.swf/a__EmoteAnimation", &[("TauntRobotDance", 69), ("TauntBreakdance", 41), ("TauntBreakdanceSwapSpongebob", 41)])]);
        assert_eq!(main_class(&sword), Some("Animation_Sword.swf/a__1HandRearAnimation"));
        let p = powers(&[("SwordSmashNeutralNinja", "L:AttackSpecialNinja3", ""), ("SwordSmashSideNinja", "L:AttackSpecialNinja1", "")]);
        let g = legend_groups(&hero("Ninja", &[("SpecialPower1", "SwordSmashNeutralNinja"), ("SpecialPower1_Forward", "SwordSmashSideNinja")]), &p, &HashMap::from([("Animation_Sword".into(), sword)]), &emotes, "en");
        let by = |id: &str| &g.iter().find(|x| x.id == id).unwrap().items;
        assert_eq!(by("sigs").iter().map(|a| (a.label.as_str(), a.name.as_str())).collect::<Vec<_>>(), [("★ NSig · Sword", "AttackSpecialNinja3"), ("★ SSig · Sword", "AttackSpecialNinja1")]);
        assert_eq!(by("atk-Sword").iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["AttackCombo1"]);
        assert_eq!(by("mv-Sword").iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Ready"]);
        assert_eq!(by("emotes").iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Breakdance", "Robot Dance"]);
    }

    #[test]
    fn named_moves() {
        let p = powers(&[
            ("SwordNeutral", "AttackCombo1", "SwordNeutralCombo"), ("SwordNeutralCombo", "AttackCombo2", "SwordNeutralMiss"), ("SwordNeutralHit", "AttackCombo3", ""),
            ("SwordNeutralMiss", "", ""), ("SwordAir", "AttackAirUpShorter", ""), ("SwordAirSide", "AttackAirSide", ""),
            ("SwordGroundPound", "L:AttackAirDownHeavy", "SwordGroundPoundCombo"), ("SwordGroundPoundHit", "AttackAirDownHeavyHit", ""), ("SwordGroundPoundCombo", "AttackAirDownHeavyHitGround", ""),
        ]);
        assert_eq!(move_anims("SwordNeutral", &p), names(&["AttackCombo1", "AttackCombo2", "AttackCombo3"]));
        assert_eq!(move_anims("SwordAir", &p), names(&["AttackAirUpShorter"]));
        assert_eq!(move_anims("SwordGroundPound", &p), names(&["AttackAirDownHeavy", "AttackAirDownHeavyHitGround", "AttackAirDownHeavyHit"]));
        let sword = listing(&[("Animation_Sword.swf/a__1HandRearAnimation", &[("AttackCombo1", 9), ("AttackCombo2", 10), ("AttackCombo3", 18), ("AttackAirUpShorter", 14), ("AttackOdd", 5)])]);
        let g = legend_groups(&hero("Knight", &[]), &p, &HashMap::from([("Animation_Sword".into(), sword)]), &AnimListing::default(), "en");
        let a = &g.iter().find(|x| x.id == "atk-Sword").unwrap().items;
        assert_eq!(a.iter().map(|x| x.label.as_str()).collect::<Vec<_>>(), ["NLight", "NLight · 1/3", "NLight · 2/3", "NLight · 3/3", "NAir", "Odd"]);
        assert_eq!((a[0].parts.clone().unwrap().len(), a[0].frames), (3, 37));
    }

    #[test]
    fn effects() {
        let items = effect_items("SFX_X.swf", &names(&["a_Glow", "DragonFireALL10", "DragonFireALL2", "DragonFireALL1", "Sparkle01", "Lone7"]));
        let by = |n: &str| items.iter().find(|x| x.name == n).unwrap();
        assert_eq!(by("DragonFireALL").sequence, Some(names(&["DragonFireALL1", "DragonFireALL2", "DragonFireALL10"])));
        assert_eq!(by("DragonFireALL").anim_class, "SFX_X.swf/DragonFireALL2");
        assert_eq!(by("Sparkle01").sequence, None);
        assert_eq!((by("a_Glow").display.as_str(), items.len()), ("Glow", 4));
        assert!(hero_effect("Monk", "a_SFXAttackSpecialMonkNeutral2_IW") && hero_effect("Monk", "a_FFXAttackSpecialMonk2_IW_SwapAang"));
        assert!(!hero_effect("Monk", "a_Jaw_MonkeyKing"));
    }

    #[test]
    fn export_durations() {
        // "The Reads": 50 frames; intro 0-16, loop 17-40, ending 41-49 (the book is thrown); 10 s at 24 fps = 240 frames.
        let game = json!({ "fps": 24, "duration": 10, "loop": "game" });
        let seq = export_sequence(50, &game, Some(17), Some(41));
        assert_eq!(seq.len(), 240);
        assert_eq!(seq[..42], (0..41).chain([17]).collect::<Vec<_>>()[..]);
        assert_eq!(seq[231..], [41, 42, 43, 44, 45, 46, 47, 48, 49]);
        assert!(seq[17..231].iter().all(|i| (17..41).contains(i)));
        assert_eq!(export_sequence(50, &game, Some(17), None).len(), 240);
        assert_eq!(export_sequence(4, &json!({ "fps": 2, "duration": 5, "loop": "all" }), Some(2), None), [0, 1, 2, 3, 0, 1, 2, 3, 0, 1]);
        assert_eq!(export_sequence(4, &json!({ "fps": 2, "duration": 5, "loop": "off" }), Some(2), None), [0, 1, 2, 3]);
        assert_eq!(export_sequence(4, &json!({ "fps": 2, "duration": 2, "loop": "game", "frames": [1, 3] }), Some(2), None), [1, 3, 1, 3]);
        assert_eq!(export_sequence(4, &json!({ "fps": 2 }), None, None), [0, 1, 2, 3]);
        assert_eq!(export_sequence(10, &json!({ "fps": 60, "duration": 99999, "loop": "all" }), None, None).len(), 300 * 60);
    }
}
