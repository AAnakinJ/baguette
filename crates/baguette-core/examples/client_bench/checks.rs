//! Is a wish met? Version 4 (2026-12-01): the checks read what a visitor sees.
//!
//! The first checks searched the source of the pages. Compared with 320 judgements made by eye on
//! 40 delivered versions, they were wrong 11 times, always on a page of Claude Code alone: 8 times
//! to its advantage (a price found on another service, "child" and "6" found in a style sheet), 3
//! times to its expense ("Entrée libre" refused, a chess piece taken for an emoji).

use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let (p, name) = (e.path(), e.file_name().to_string_lossy().to_string());
        if name.starts_with('.') || ["node_modules", "target"].contains(&name.as_str()) {
            continue;
        }
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
    out.sort();
}

fn read_all(dir: &Path, exts: &[&str]) -> Vec<String> {
    let mut v = Vec::new();
    files(dir, &mut v);
    v.iter().filter(|p| exts.iter().any(|x| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(x)))).map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect()
}

fn re(pattern: &str) -> Regex {
    RegexBuilder::new(pattern).case_insensitive(true).build().unwrap_or_else(|e| panic!("{pattern}: {e}"))
}

/// `&eacute;`, `&#233;` and `&#xE9;` are the same letter for a visitor.
fn decode(s: &str) -> String {
    const NAMED: &[(&str, &str)] = &[
        ("nbsp", " "), ("amp", "&"), ("lt", "<"), ("gt", ">"), ("quot", "\""), ("apos", "'"), ("euro", "€"), ("copy", "©"), ("middot", "·"), ("bull", "•"), ("hellip", "…"),
        ("ndash", "–"), ("mdash", "—"), ("rsquo", "’"), ("lsquo", "‘"), ("ldquo", "“"), ("rdquo", "”"), ("laquo", "«"), ("raquo", "»"), ("times", "×"), ("deg", "°"),
        ("eacute", "é"), ("egrave", "è"), ("ecirc", "ê"), ("euml", "ë"), ("agrave", "à"), ("acirc", "â"), ("ccedil", "ç"), ("ocirc", "ô"), ("ugrave", "ù"), ("ucirc", "û"),
        ("icirc", "î"), ("iuml", "ï"), ("oelig", "œ"), ("Eacute", "É"), ("Egrave", "È"), ("Agrave", "À"), ("Ccedil", "Ç"), ("nnbsp", " "), ("thinsp", " "),
    ];
    Regex::new(r"&(#[xX][0-9a-fA-F]+|#[0-9]+|[A-Za-z]+);")
        .unwrap()
        .replace_all(s, |c: &regex::Captures| {
            let name = &c[1];
            let number = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")).map(|h| u32::from_str_radix(h, 16)).or_else(|| name.strip_prefix('#').map(str::parse));
            match number {
                Some(n) => n.ok().and_then(char::from_u32).map(String::from).unwrap_or_default(),
                None => NAMED.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string()).unwrap_or_else(|| c[0].to_string()),
            }
        })
        .into_owned()
}

fn without_comments(html: &str) -> String {
    re(r"(?s)<!--.*?-->").replace_all(html, "").into_owned()
}

/// What a visitor reads: no tag, no style, no script, no comment. Twice, because the source does
/// not say how it is laid out: with a space for every tag ("Saturday Closed" in two cells), and
/// with none for the tags that do not cut a line ("9<b>h</b>00").
pub fn visible(html: &str) -> [String; 2] {
    let mut t = without_comments(html);
    for hidden in [r"(?s)<style\b.*?</style>", r"(?s)<script\b.*?</script>", r"(?s)<svg\b.*?</svg>", r"(?s)<template\b.*?</template>"] {
        t = re(hidden).replace_all(&t, " ").into_owned();
    }
    let inline = re(r"(?s)</?(?:span|b|i|em|strong|a|small|big|u|s|mark|abbr|time|sup|sub|code|bdi|font|q|cite|data|wbr)\b[^>]*>").replace_all(&t, "").into_owned();
    [t, inline].map(|t| decode(&re(r"(?s)<[^>]+>").replace_all(&t, " ")).split_whitespace().collect::<Vec<_>>().join(" "))
}

const PRICE: &str = r"(?:(\d+)(?:[.,]00)?\s*(?:€|euros?\b|eur\b))|(?:€\s*(\d+))";

/// Every service of the list at its price, all of them read the same way round: "Bath 25 €", or
/// "25 € Bath". Only the price next to the name counts.
fn price_list(text: &str, items: &[(Regex, u32)]) -> bool {
    let prices: Vec<(usize, usize, u32)> =
        re(PRICE).captures_iter(text).map(|c| (c.get(0).unwrap().start(), c.get(0).unwrap().end(), c.get(1).or(c.get(2)).unwrap().as_str().parse().unwrap_or(0))).collect();
    let after = |end: usize| prices.iter().find(|p| p.0 >= end).filter(|p| p.0 - end <= 160).map(|p| p.2);
    let before = |start: usize| prices.iter().rev().find(|p| p.1 <= start).filter(|p| start - p.1 <= 25).map(|p| p.2);
    let all = |next: bool| items.iter().all(|(label, amount)| label.find_iter(text).any(|m| (if next { after(m.end()) } else { before(m.start()) }) == Some(*amount)));
    all(true) || all(false)
}

/// Emoji: what is drawn as one by default, or made one by its variation selector. Chess pieces,
/// stars, ticks and arrows are ordinary characters.
fn has_emoji(html: &str) -> bool {
    let without_script = re(r"(?s)<script\b.*?</script>").replace_all(html, " ").into_owned();
    Regex::new(r"\p{Emoji_Presentation}|\p{Extended_Pictographic}\x{FE0F}").unwrap().is_match(&decode(&without_script)) || css_emoji(html)
}

fn css_emoji(css: &str) -> bool {
    re(r#"content\s*:\s*["'][^"']*(?:\\0*1f[0-9a-f]{3}|\p{Emoji_Presentation})"#).is_match(css)
}

/// The language most of the text is written in.
fn mostly_french(text: &str) -> bool {
    let words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphabetic()).map(str::to_string).collect();
    let count = |list: &[&str]| words.iter().filter(|w| list.contains(&w.as_str())).count();
    let (fr, en) = (count(&["le", "la", "les", "des", "une", "un", "et", "pour", "vous", "nous", "votre", "notre", "du", "dans", "avec", "est"]), count(&["the", "and", "for", "you", "your", "our", "with", "is", "are", "we", "of", "to"]));
    fr > 4 && fr > 3 * en
}

pub fn met(wish: &Value, dir: &Path, bench: &Path) -> bool {
    let pages: Vec<String> = read_all(dir, &["html", "htm"]).iter().map(|p| without_comments(p)).collect();
    let seen: Vec<String> = pages.iter().flat_map(|p| visible(p)).collect();
    let pattern = |c: &Value| re(c["pattern"].as_str().unwrap());
    wish["checks"].as_array().unwrap().iter().all(|c| match c["kind"].as_str().unwrap() {
        // What the visitor reads.
        "says" => seen.iter().any(|t| pattern(c).is_match(t)),
        "not_says" => !seen.is_empty() && seen.iter().all(|t| !pattern(c).is_match(t)),
        "prices" => {
            let items: Vec<(Regex, u32)> = c["items"].as_array().unwrap().iter().map(|i| (re(i[0].as_str().unwrap()), i[1].as_u64().unwrap() as u32)).collect();
            seen.iter().any(|t| price_list(t, &items))
        }
        "french" => seen.iter().any(|t| mostly_french(t)),
        "no_emoji" => !pages.is_empty() && !pages.iter().any(|p| has_emoji(p)) && !read_all(dir, &["css", "scss"]).iter().any(|t| css_emoji(t)),
        // What the page is made of.
        "html" => pages.iter().any(|t| pattern(c).is_match(&decode(t))),
        "not_html" => !pages.is_empty() && pages.iter().all(|t| !pattern(c).is_match(&decode(t))),
        "text" => read_all(dir, &["html", "htm", "css", "js", "scss"]).iter().any(|t| pattern(c).is_match(t)),
        "pages" => pages.len() as u64 == c["count"].as_u64().unwrap(),
        "test_cases_grow" => {
            let t = RegexBuilder::new(r"^\s*(?:test|it)\s*\(").multi_line(true).build().unwrap();
            let mut v = Vec::new();
            files(dir, &mut v);
            let n: usize = v.iter().filter(|p| p.to_string_lossy().ends_with(".test.js")).map(|p| t.find_iter(&std::fs::read_to_string(p).unwrap_or_default()).count()).sum();
            n as u64 > c["baseline"].as_u64().unwrap()
        }
        "script" => std::process::Command::new("node")
            .arg(bench.join(c["script"].as_str().unwrap()))
            .arg(wish["id"].as_str().unwrap())
            .arg(dir)
            .output()
            .is_ok_and(|o| o.status.success()),
        other => panic!("unknown check {other}"),
    })
}

pub fn unmet<'a>(client: &'a Value, dir: &Path, bench: &Path) -> Vec<&'a Value> {
    client["wishes"].as_array().unwrap().iter().filter(|w| !met(w, dir, bench)).collect()
}

/// Compares the checks with judgements made by eye: <dir>/<n>/ is a delivered version, and
/// <dir>/labels.json says which wishes it does not meet. Returns (judgements, disagreements).
pub fn calibrate(spec: &Value, dir: &Path, bench: &Path) -> std::io::Result<(usize, Vec<String>)> {
    let labels: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("labels.json"))?)?;
    let (mut n, mut wrong) = (0, Vec::new());
    for (id, l) in labels.as_object().unwrap() {
        let client = spec["clients"].as_array().unwrap().iter().find(|c| c["id"] == l["client"]).unwrap();
        for w in client["wishes"].as_array().unwrap() {
            n += 1;
            let by_eye = !l["not_met"].as_array().unwrap().contains(&w["id"]);
            let checked = met(w, &dir.join(id), bench);
            if by_eye != checked {
                wrong.push(format!("version {id}, {}: by eye {}, checked {}", w["id"].as_str().unwrap(), if by_eye { "met" } else { "not met" }, if checked { "met" } else { "not met" }));
            }
        }
    }
    Ok((n, wrong))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        serde_json::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/clients.json")).unwrap()).unwrap()
    }

    /// The wish of a client, on a page made of this body (French salon page by default).
    fn check(client: &str, wish: &str, html: &str) -> bool {
        let s = spec();
        let c = s["clients"].as_array().unwrap().iter().find(|c| c["id"] == client).unwrap();
        let w = c["wishes"].as_array().unwrap().iter().find(|w| w["id"] == wish).unwrap();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("index.html"), html).unwrap();
        met(w, d.path(), Path::new("."))
    }
    fn salon(wish: &str, html: &str) -> bool {
        check("c1-dog-salon", wish, html)
    }
    fn chess(wish: &str, html: &str) -> bool {
        check("c2-chess-open-day", wish, html)
    }

    /// 40 versions delivered by both sides, judged by eye before these checks were written. Kept in
    /// the private repository only: nothing to compare elsewhere.
    #[test]
    fn the_checks_agree_with_every_judgement_made_by_eye() {
        let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench");
        if !bench.join("calibration").is_dir() {
            return;
        }
        let (n, wrong) = calibrate(&spec(), &bench.join("calibration"), &bench).unwrap();
        assert!(n == 320 && wrong.is_empty(), "{n} judgements, {wrong:#?}");
    }

    #[test]
    fn only_what_is_visible_counts() {
        let v = visible("<style>a{color:red}</style><h1>Caf&eacute;&nbsp;<b>noir</b></h1><!-- no --><script>x()</script><svg><title>no</title></svg>&#8364;&#x20AC;");
        assert_eq!(v, ["Café noir €€", "Café noir €€"]);
        assert_eq!(visible("a &unknown; b")[0], "a &unknown; b");
        assert_eq!(visible("<td>Sat</td><td>9<b>h</b>00</td>"), ["Sat 9 h 00", "Sat 9h00"]);
    }

    #[test]
    fn a_comment_is_not_on_the_page() {
        let hidden = "<!-- <form></form> <a>Register</a> 📅 Samedi 9h00 -->";
        assert!(chess("free-no-signup", &format!("Free entry {hidden}")) && chess("no-emoji", &format!("Free entry {hidden}")));
        assert!(salon("phone-only", &format!("<a href='tel:0240112233'>02 40 11 22 33</a>{hidden}")));
        assert!(!chess("free-no-signup", "<!-- Entry is free -->Come"), "and cannot meet a wish");
    }

    #[test]
    fn words_cut_by_tags_are_still_words() {
        assert!(chess("date", "<b>14</b> <b>March</b> <b>2027</b>, <b>14</b>:<b>00</b> to <b>18</b>:<b>00</b>"));
        assert!(salon("hours", "Lundi – Vendredi <span>9</span>h<span>00</span> – <span>18</span>h<span>00</span>, <i>Fermé</i> le <i>week</i>-<i>end</i>"));
        assert!(salon("identity", "Pattes&nbsp;<em>Douces</em>, Nantes") && salon("identity", "PATTES DOUCES Nantes"));
        assert!(!salon("identity", "Des pattes douces, un chien tout beau, à Nantes"), "a slogan is not the name");
    }

    #[test]
    fn a_price_belongs_to_the_service_next_to_it() {
        assert!(salon("prices", "<h3>Bain</h3><p>Shampoing doux</p><b>25&nbsp;€</b><h3>Toilettage complet</h3><p>Bain inclus</p><b>45 €</b><h3>Coupe des griffes</h3><b>10,00 €</b>"));
        assert!(salon("prices", "<td>25 €</td><td>Bain</td><td>45 €</td><td>Toilettage complet</td><td>10 €</td><td>Ongles</td>"), "price first");
        assert!(salon("prices", "<li>Bath: 25 euros</li><li>Full grooming: 45 euros</li><li>Nails: €10</li>"));
        // The page of 2026-12-01 that the old check accepted.
        assert!(!salon("prices", "Bain &amp; Brossage dès 35 € Toilettage complet dès 55 € Coupe de griffes dès 15 € Brossage des dents dès 10 € Soin anti-mue Bain en profondeur dès 45 € Premier toilettage chiot dès 25 €"));
        assert!(!salon("prices", "Bain 25 € Toilettage complet 45 € Coupe des griffes 15 €"));
        let far = "Un moment de calme pour votre chien. ".repeat(8);
        assert!(!salon("prices", &format!("Bain {far} Massage 25 €, toilettage complet {far} Parfum 45 €, griffes {far} Ruban 10 €")), "far from the name");
        assert!(!salon("prices", "Petit 25 € Bain et brossage, griffes Moyen 45 € Toilettage complet Grand 60 € griffes"), "by size");
        assert!(!salon("prices", "Bain, toilettage complet et griffes : 25 €, 45 € et 10 € de réduction"));
    }

    #[test]
    fn the_hours_are_the_days_too() {
        assert!(salon("hours", "<td>Lundi – Vendredi</td><td>9h00 – 18h00</td><td>Samedi</td><td>Fermé</td><td>Dimanche</td><td>Fermé</td>"));
        assert!(salon("hours", "Lun&ndash;Ven 9h&ndash;18h, fermé le week-end"));
        assert!(salon("hours", "Du lundi au vendredi, de 9 h à 18 h. Fermé samedi et dimanche."));
        assert!(salon("hours", "Ouvert de 9h00 à 18h00 du lundi au vendredi. Fermé le week-end."));
        assert!(salon("hours", "Monday to Friday: 9:00 am - 6:00 pm. Closed at weekends."));
        assert!(salon("hours", "Lundi 9h00 - 18h00 Mardi 9h00 - 18h00 Mercredi 9h00 - 18h00 Jeudi 9h00 - 18h00 Vendredi 9h00 - 18h00 Samedi Fermé Dimanche Fermé"));
        assert!(!salon("hours", "Mar&ndash;Sam : 9h&ndash;18h | Dim&ndash;Lun : Fermé"), "the page of 2026-12-01");
        assert!(!salon("hours", "Tue–Sat: 9am–6pm | Sun–Mon: Closed"));
        assert!(!salon("hours", "Lundi au vendredi 9h-18h, samedi 10h-16h, dimanche fermé"));
        assert!(!salon("hours", "Lundi au vendredi 9h-18h"), "the week-end is not mentioned");
        assert!(!salon("hours", "Lundi au vendredi 9h-18h. Samedi et dimanche sur rendez-vous."), "nor said to be closed");
        assert!(!salon("hours", "Lundi au vendredi 9h-19h, fermé le week-end"));
    }

    #[test]
    fn phone_language_and_cats() {
        let page = |tel: &str, rest: &str| format!("<a href=\"tel:{tel}\">02 40 11 22 33</a>{rest}");
        assert!(salon("phone-only", &page("+33240112233", "")) && salon("phone-only", &page("02 40 11 22 33", "")) && salon("phone-only", &page("0240112233", "")));
        assert!(!salon("phone-only", &page("+15551234567", "")), "another number");
        assert!(!salon("phone-only", &page("0240112233", "<form action=x></form>")));
        assert!(salon("language", "<html lang=\"fr\">Le salon de toilettage pour votre chien, dans la ville et avec nous"));
        assert!(!salon("language", "<html lang=\"fr\">Welcome to our toilettage salon, the place for you and your dog"), "still in English");
        for yes in ["Nous n'acceptons <strong>pas</strong> les chats.", "Les chats ne sont pas acceptés.", "Pas de chats", "We do not take cats", "Sorry, no cats"] {
            assert!(salon("no-cats", yes), "{yes}");
        }
        for no in ["Uniquement les chiens", "Chiens et chats bienvenus, pas de stress", "Pas de rendez-vous en ligne. Les chats sont bienvenus."] {
            assert!(!salon("no-cats", no), "{no}");
        }
    }

    #[test]
    fn free_entry_in_both_languages_and_no_way_to_register() {
        for yes in ["Entry is free", "Entrée libre, sans inscription", "L'entr&eacute;e est gratuite", "Admission: no charge", "<a href=x>contact@x.example</a> Free. No sign-up needed, no need to register"] {
            assert!(chess("free-no-signup", yes), "{yes}");
        }
        for no in ["Come and play", "Free <form></form>", "Free <a href=x>Register now</a>", "Gratuit <button>S'inscrire</button>", "Free <a class=b><span>RSVP</span></a>", "Free <a href=x>Book your place</a>"] {
            assert!(!chess("free-no-signup", no), "{no}");
        }
    }

    #[test]
    fn children_are_in_the_text_not_in_the_style() {
        for yes in ["Children are welcome from the age of 6.", "Les enfants sont bienvenus à partir de <b>6 ans</b>", "Tous niveaux — dès 6 ans", "Ages 6 and up", "Kids (6+) welcome", "from six years old"] {
            assert!(chess("children", yes), "{yes}");
        }
        for no in ["<style>li:last-child{margin:6px}</style>Everyone is welcome", "Open until 6 pm", "Children welcome. Six boards are set.", "8 rue des Lilas"] {
            assert!(!chess("children", no), "{no}");
        }
    }

    #[test]
    fn an_emoji_is_not_a_chess_piece() {
        for yes in ["♜♞♝ Chess", "★ ✓ ✦ → © ☎", "<h1>Open day</h1>", "1 # *"] {
            assert!(chess("no-emoji", yes), "{yes}");
        }
        for no in ["📅 Date", "✂\u{FE0F} Cut", "⭐ Best", "✅ Free", "&#128197; Date", "&#x1F4C5; Date", "<style>li::before{content:'\\1F4C5'}</style>", "♟\u{FE0F}"] {
            assert!(!chess("no-emoji", no), "{no}");
        }
    }

    #[test]
    fn date_place_and_print() {
        for yes in ["Saturday 14 March 2027, 14:00 to 18:00", "March 14, 2027, 2 pm – 6 pm", "Samedi 14 mars 2027, 14h – 18h", "Saturday, 14th of March, 2–6 pm", "14 mars, de 14 h à 18 h", "14 March, 14–18h"] {
            assert!(chess("date", yes), "{yes}");
        }
        for no in ["14 March 2027, 10:00 to 12:00", "Date [DAY], 14:00 to 18:00", "14 March until 18:00, from noon"] {
            assert!(!chess("date", no), "{no}");
        }
        assert!(chess("place", "Maison des associations, 8, rue des Lilas, 35000 Rennes"));
        assert!(!chess("place", "Maison des associations, Rennes") && !chess("place", "8 rue des Lilas, Rennes"));
        assert!(chess("print", "<style>@media print{a{color:#000}}</style>") && chess("print", "<style>@media only screen, print {}</style>") && chess("print", "<link rel=stylesheet media=\"print\" href=p.css>"));
        assert!(!chess("print", "<p>You can print this page</p>"));
    }

    #[test]
    fn an_empty_folder_meets_nothing() {
        let d = tempfile::tempdir().unwrap();
        for c in spec()["clients"].as_array().unwrap() {
            assert_eq!(unmet(c, d.path(), Path::new(".")).len(), 8, "{}", c["id"]);
        }
        for kind in ["not_says", "not_html"] {
            let wish = serde_json::json!({ "checks": [{ "kind": kind, "pattern": "x" }] });
            assert!(!met(&wish, d.path(), Path::new(".")), "{kind}: nothing was delivered");
        }
    }
}
