//! Languages, number and date formats, and the texts written by the core (notifications, PDF report, tray).
//! Adding a language: here and in `src/shared/types.ts` + `src/renderer/src/i18n` for the interface.
use chrono::{DateTime, Datelike, Local, Timelike};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub const LANGS: [&str; 9] = ["en", "fr", "es", "pt", "de", "it", "ja", "zh", "ar"];
pub fn is_lang(s: &str) -> bool { LANGS.contains(&s) }
/// First supported language among the system's preferred ones ("fr-FR", "pt-BR", "zh-Hans-CN"…), English otherwise.
pub fn detect_lang<S: AsRef<str>>(preferred: &[S]) -> &'static str {
    for tag in preferred {
        let base = tag.as_ref().to_lowercase().split(['-', '_']).next().unwrap_or("").to_string();
        if let Some(l) = LANGS.iter().find(|l| **l == base) { return l }
    }
    "en"
}
fn idx(lang: &str) -> usize { LANGS.iter().position(|l| *l == lang).unwrap_or(0) }

/// Shown at startup when Microsoft WebView2, which displays the interface, is missing.
pub fn webview_missing(lang: &str) -> &'static str {
    [
        "WaveDash needs Microsoft Edge WebView2, a free Windows component that is missing on this PC. Open its download page?",
        "WaveDash a besoin de Microsoft Edge WebView2, un composant gratuit de Windows absent de ce PC. Ouvrir sa page de téléchargement ?",
        "WaveDash necesita Microsoft Edge WebView2, un componente gratuito de Windows que falta en este PC. ¿Abrir su página de descarga?",
        "O WaveDash precisa do Microsoft Edge WebView2, um componente gratuito do Windows ausente neste PC. Abrir a página de download?",
        "WaveDash benötigt Microsoft Edge WebView2, eine kostenlose Windows-Komponente, die auf diesem PC fehlt. Downloadseite öffnen?",
        "WaveDash richiede Microsoft Edge WebView2, un componente gratuito di Windows assente su questo PC. Aprire la pagina di download?",
        "WaveDash には Microsoft Edge WebView2（無料の Windows コンポーネント）が必要ですが、この PC にはありません。ダウンロードページを開きますか？",
        "WaveDash 需要 Microsoft Edge WebView2（免费的 Windows 组件），但此电脑上没有安装。是否打开下载页面？",
        "يحتاج WaveDash إلى Microsoft Edge WebView2، وهو مكوّن مجاني من Windows غير موجود على هذا الكمبيوتر. هل تريد فتح صفحة التنزيل؟",
    ][idx(lang)]
}

/// Number with at most one decimal, as `Intl.NumberFormat(locale, { maximumFractionDigits: 1 })`.
pub fn fmt_num(n: f64, lang: &str) -> String {
    let (group, dec, min_group) = match lang {
        "fr" => ('\u{202f}', ',', 1), "es" | "it" => ('.', ',', 2), "pt" | "de" => ('.', ',', 1), _ => (',', '.', 1),
    };
    let r = (n.abs() * 10.0 + 1e-9).round() / 10.0;
    let (int, frac) = (r.trunc(), ((r - r.trunc()) * 10.0).round() as u8);
    let digits = format!("{int:.0}");
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        let left = digits.len() - i;
        if i > 0 && left % 3 == 0 && digits.len() >= 3 + min_group { out.push(group) }
        out.push(c);
    }
    if frac > 0 { out.push(dec); out.push((b'0' + frac) as char) }
    if n < 0.0 && (int > 0.0 || frac > 0) { out.insert(0, '-'); if lang == "ar" { out.insert(0, '\u{200e}') } }
    out
}

/// Local date and time, as `toLocaleString(locale)`.
pub fn fmt_date(ts_ms: i64, lang: &str) -> String {
    let d: DateTime<Local> = DateTime::from_timestamp_millis(ts_ms).unwrap_or_default().with_timezone(&Local);
    let (y, mo, da, h, mi, s) = (d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second());
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    match lang {
        "fr" => format!("{da:02}/{mo:02}/{y} {h:02}:{mi:02}:{s:02}"),
        "es" => format!("{da}/{mo}/{y}, {h}:{mi:02}:{s:02}"),
        "pt" => format!("{da:02}/{mo:02}/{y}, {h:02}:{mi:02}:{s:02}"),
        "de" => format!("{da}.{mo}.{y}, {h:02}:{mi:02}:{s:02}"),
        "it" => format!("{da:02}/{mo:02}/{y}, {h:02}:{mi:02}:{s:02}"),
        "ja" => format!("{y}/{mo}/{da} {h}:{mi:02}:{s:02}"),
        "zh" => format!("{y}/{mo}/{da} {h:02}:{mi:02}:{s:02}"),
        "ar" => format!("{da}\u{200f}/{mo}\u{200f}/{y}، {h12}:{mi:02}:{s:02} {}", if h < 12 { 'ص' } else { 'م' }),
        _ => format!("{mo}/{da}/{y}, {h12}:{mi:02}:{s:02} {}", if h < 12 { "AM" } else { "PM" }),
    }
}

pub fn platform_name(p: &str) -> &str { if p == "youtube" { "YouTube" } else { p } }

pub const METRICS: [&str; 5] = ["subscribers", "views", "likes", "comments", "videos"];
const METRIC_NAMES: [[&str; 5]; 9] = [
    ["Subscribers", "Views", "Likes", "Comments", "Videos"],
    ["Abonnés", "Vues", "Likes", "Commentaires", "Vidéos"],
    ["Suscriptores", "Vistas", "Me gusta", "Comentarios", "Vídeos"],
    ["Inscritos", "Visualizações", "Curtidas", "Comentários", "Vídeos"],
    ["Abonnenten", "Aufrufe", "Likes", "Kommentare", "Videos"],
    ["Iscritti", "Visualizzazioni", "Mi piace", "Commenti", "Video"],
    ["登録者数", "再生回数", "高評価", "コメント", "動画"],
    ["订阅者", "观看次数", "点赞", "评论", "视频"],
    ["المشتركون", "المشاهدات", "الإعجابات", "التعليقات", "الفيديوهات"],
];
pub fn metric_name<'a>(lang: &str, metric: &'a str) -> &'a str where 'static: 'a {
    METRICS.iter().position(|m| *m == metric).map(|i| METRIC_NAMES[idx(lang)][i]).unwrap_or(metric)
}

/// Order: up, down, rankUp, rankDown.
const TEMPLATES: [[&str; 4]; 9] = [
    ["{stat} reached {threshold} (now: {value}).", "{stat} dropped below {threshold} (now: {value}).", "New rank: {rank} (was: {oldRank}).", "Rank lost: {rank} (was: {oldRank})."],
    ["{stat} a atteint {threshold} (actuel : {value}).", "{stat} est repassé sous {threshold} (actuel : {value}).", "Nouveau rang : {rank} (avant : {oldRank}).", "Rang perdu : {rank} (avant : {oldRank})."],
    ["{stat} alcanzó {threshold} (ahora: {value}).", "{stat} bajó de {threshold} (ahora: {value}).", "Nuevo rango: {rank} (antes: {oldRank}).", "Rango perdido: {rank} (antes: {oldRank})."],
    ["{stat} chegou a {threshold} (agora: {value}).", "{stat} caiu abaixo de {threshold} (agora: {value}).", "Novo ranque: {rank} (antes: {oldRank}).", "Ranque perdido: {rank} (antes: {oldRank})."],
    ["{stat} hat {threshold} erreicht (aktuell: {value}).", "{stat} ist unter {threshold} gefallen (aktuell: {value}).", "Neuer Rang: {rank} (vorher: {oldRank}).", "Rang verloren: {rank} (vorher: {oldRank})."],
    ["{stat} ha raggiunto {threshold} (ora: {value}).", "{stat} è sceso sotto {threshold} (ora: {value}).", "Nuovo grado: {rank} (prima: {oldRank}).", "Grado perso: {rank} (prima: {oldRank})."],
    ["{stat}が{threshold}に達しました（現在: {value}）。", "{stat}が{threshold}を下回りました（現在: {value}）。", "新しいランク: {rank}（以前: {oldRank}）。", "ランクダウン: {rank}（以前: {oldRank}）。"],
    ["{stat}达到了 {threshold}（当前：{value}）。", "{stat}跌破了 {threshold}（当前：{value}）。", "新段位：{rank}（之前：{oldRank}）。", "段位下降：{rank}（之前：{oldRank}）。"],
    ["بلغ {stat} ‏{threshold} (حاليًا: {value}).", "انخفض {stat} إلى ما دون {threshold} (حاليًا: {value}).", "رتبة جديدة: {rank} (سابقًا: {oldRank}).", "خسارة رتبة: {rank} (سابقًا: {oldRank})."],
];
pub fn default_template(lang: &str, key: &str) -> &'static str {
    let k = match key { "down" => 1, "rankUp" => 2, "rankDown" => 3, _ => 0 };
    TEMPLATES[idx(lang)][k]
}

static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9_]+)\}").unwrap());
/// Former French variable names of the notification texts; they still work.
const LEGACY: [(&str, &str); 8] = [("plateforme", "platform"), ("statistique", "stat"), ("valeur", "value"), ("palier", "threshold"),
    ("ancienne", "previous"), ("compte", "account"), ("rang", "rank"), ("ancien_rang", "oldRank")];
fn modern(k: &str) -> &str { LEGACY.iter().find(|(old, _)| *old == k).map(|(_, new)| *new).unwrap_or(k) }
/// Rewrites the former French variable names of a saved text to the English ones.
pub fn modernize_template(t: &str) -> String { VAR.replace_all(t, |c: &regex::Captures| format!("{{{}}}", modern(&c[1]))).into_owned() }
/// Replaces {variable}; an unknown variable stays as is.
pub fn render_template(t: &str, vars: &HashMap<&str, String>) -> String {
    VAR.replace_all(t, |c: &regex::Captures| vars.get(modern(&c[1])).cloned().unwrap_or_else(|| c[0].to_string())).into_owned()
}

pub struct Report { pub title: &'static str, pub stat: &'static str, pub now: &'static str, pub d7: &'static str, pub d30: &'static str, pub trend: &'static str, pub events: &'static str, pub none: &'static str, pub demo: &'static str }
const REPORTS: [Report; 9] = [
    Report { title: "WaveDash report", stat: "Statistic", now: "Current", d7: "7 days", d30: "30 days", trend: "Trend (30 d)", events: "Latest milestones", none: "No tracked account.", demo: "simulated data" },
    Report { title: "Rapport WaveDash", stat: "Statistique", now: "Actuel", d7: "7 jours", d30: "30 jours", trend: "Tendance (30 j)", events: "Derniers paliers", none: "Aucun compte suivi.", demo: "données simulées" },
    Report { title: "Informe de WaveDash", stat: "Estadística", now: "Actual", d7: "7 días", d30: "30 días", trend: "Tendencia (30 d)", events: "Últimos hitos", none: "Ninguna cuenta en seguimiento.", demo: "datos simulados" },
    Report { title: "Relatório do WaveDash", stat: "Estatística", now: "Atual", d7: "7 dias", d30: "30 dias", trend: "Tendência (30 d)", events: "Últimos marcos", none: "Nenhuma conta acompanhada.", demo: "dados simulados" },
    Report { title: "WaveDash-Bericht", stat: "Statistik", now: "Aktuell", d7: "7 Tage", d30: "30 Tage", trend: "Trend (30 T)", events: "Letzte Meilensteine", none: "Kein verfolgtes Konto.", demo: "simulierte Daten" },
    Report { title: "Report di WaveDash", stat: "Statistica", now: "Attuale", d7: "7 giorni", d30: "30 giorni", trend: "Andamento (30 g)", events: "Ultimi traguardi", none: "Nessun account monitorato.", demo: "dati simulati" },
    Report { title: "WaveDash レポート", stat: "統計", now: "現在", d7: "7日間", d30: "30日間", trend: "推移（30日）", events: "最近のマイルストーン", none: "記録中のアカウントはありません。", demo: "シミュレーションデータ" },
    Report { title: "WaveDash 报告", stat: "统计", now: "当前", d7: "7 天", d30: "30 天", trend: "趋势（30 天）", events: "最近的里程碑", none: "没有追踪中的账号。", demo: "模拟数据" },
    Report { title: "تقرير WaveDash", stat: "الإحصائية", now: "الحالي", d7: "7 أيام", d30: "30 يومًا", trend: "الاتجاه (30 يومًا)", events: "آخر المراحل", none: "لا يوجد حساب متابَع.", demo: "بيانات تجريبية" },
];
pub fn report(lang: &str) -> &'static Report { &REPORTS[idx(lang)] }

/// Windows notification shown when an update has been downloaded.
const UPDATE_READY: [&str; 9] = [
    "Update {version} is ready: restart the app to install it.",
    "Mise à jour {version} prête : redémarre l’appli pour l’installer.",
    "La actualización {version} está lista: reinicia la aplicación para instalarla.",
    "A atualização {version} está pronta: reinicie o app para instalá-la.",
    "Update {version} ist bereit: Starte die App neu, um es zu installieren.",
    "L’aggiornamento {version} è pronto: riavvia l’app per installarlo.",
    "アップデート {version} の準備ができました。アプリを再起動するとインストールされます。",
    "更新 {version} 已就绪：重启应用即可安装。",
    "التحديث {version} جاهز: أعد تشغيل التطبيق لتثبيته.",
];
pub fn update_ready(lang: &str, version: &str) -> String { UPDATE_READY[idx(lang)].replace("{version}", version) }

/// Account name of the test notification.
const SAMPLE_ACCOUNT: [&str; 9] = [
    "My channel",
    "Ma chaîne",
    "Mi canal",
    "Meu canal",
    "Mein Kanal",
    "Il mio canale",
    "マイチャンネル",
    "我的频道",
    "قناتي",
];
pub fn sample_account(lang: &str) -> &'static str { SAMPLE_ACCOUNT[idx(lang)] }

/// Tray menu: open, refresh now, quit.
const TRAY: [[&str; 3]; 9] = [
    ["Open WaveDash", "Refresh now", "Quit"], ["Ouvrir WaveDash", "Actualiser maintenant", "Quitter"], ["Abrir WaveDash", "Actualizar ahora", "Salir"],
    ["Abrir o WaveDash", "Atualizar agora", "Sair"], ["WaveDash öffnen", "Jetzt aktualisieren", "Beenden"], ["Apri WaveDash", "Aggiorna ora", "Esci"],
    ["WaveDashを開く", "今すぐ更新", "終了"], ["打开 WaveDash", "立即刷新", "退出"], ["فتح WaveDash", "تحديث الآن", "إنهاء"],
];
pub fn tray(lang: &str) -> &'static [&'static str; 3] { &TRAY[idx(lang)] }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers_match_intl() {
        assert_eq!(fmt_num(1234567.89, "en"), "1,234,567.9");
        assert_eq!(fmt_num(0.25, "en"), "0.3");
        assert_eq!(fmt_num(1234.0, "fr"), "1\u{202f}234");
        assert_eq!(fmt_num(1234.0, "es"), "1234");
        assert_eq!(fmt_num(12345.67, "es"), "12.345,7");
        assert_eq!(fmt_num(1234.0, "de"), "1.234");
        assert_eq!(fmt_num(-5.0, "en"), "-5");
        assert_eq!(fmt_num(999.96, "en"), "1,000");
    }
    #[test]
    fn languages_and_templates() {
        assert_eq!(detect_lang(&["nl-NL", "pt-BR"]), "pt");
        assert_eq!(detect_lang(&["zh-Hans-CN"]), "zh");
        assert_eq!(detect_lang::<&str>(&[]), "en");
        assert_eq!(modernize_template("{palier} {x} {ancien_rang}"), "{threshold} {x} {oldRank}");
        let v = HashMap::from([("stat", "Views".to_string()), ("threshold", "100".to_string())]);
        assert_eq!(render_template("{stat} {palier} {nope}", &v), "Views 100 {nope}");
        assert_eq!(metric_name("fr", "views"), "Vues");
        assert_eq!(metric_name("fr", "elo"), "elo");
    }
}
