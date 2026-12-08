//! Reads account lists pasted in or opened from a text file, in whatever shape
//! they come: `user:pass` lines, CSV with a header, `user----pass----region`,
//! labelled blocks (`Username: …` / `Password: …`), or bare lines under a
//! title. Nothing here is sure: every account comes with the reasons it may
//! be wrong, and the import screen shows them all for review before saving.

/// One account found in the text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub username: String,
    pub password: String,
    /// One of the app's region codes, or empty.
    pub region: String,
    pub riot_id: String,
    pub note: String,
    /// Why this may be wrong, for the review list. Empty when it looks fine.
    pub doubts: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    User,
    Pass,
    Region,
    RiotId,
    Email,
    Note,
}

/// Labels in front of a value, longest first within a field so "username"
/// wins over "user". Short ones also match with only a space after them.
const LABELS: &[(&str, Field)] = &[
    ("benutzername", Field::User),
    ("account name", Field::User),
    ("accountname", Field::User),
    ("account id", Field::User),
    ("nutzername", Field::User),
    ("user name", Field::User),
    ("username", Field::User),
    ("benutzer", Field::User),
    ("account", Field::User),
    ("login", Field::User),
    ("user", Field::User),
    ("acc", Field::User),
    ("password", Field::Pass),
    ("passwort", Field::Pass),
    ("kennwort", Field::Pass),
    ("pass", Field::Pass),
    ("pwd", Field::Pass),
    ("pw", Field::Pass),
    ("region", Field::Region),
    ("server", Field::Region),
    ("summoner name", Field::RiotId),
    ("riot id", Field::RiotId),
    ("riotid", Field::RiotId),
    ("ign", Field::RiotId),
    ("e-mail", Field::Email),
    ("email", Field::Email),
    ("mail", Field::Email),
    ("note", Field::Note),
    ("notes", Field::Note),
];

/// Ways people write a region, lowercase. Phrases are matched on whole words.
const REGION_WORDS: &[(&str, &str)] = &[
    ("eu nordic east", "EUNE"),
    ("eu nordic", "EUNE"),
    ("nordic east", "EUNE"),
    ("eu west", "EUW"),
    ("europe west", "EUW"),
    ("north america", "NA"),
    ("latin america north", "LAN"),
    ("latin america south", "LAS"),
    ("euw", "EUW"),
    ("euw1", "EUW"),
    ("eune", "EUNE"),
    ("eun1", "EUNE"),
    ("na", "NA"),
    ("na1", "NA"),
    ("kr", "KR"),
    ("korea", "KR"),
    ("br", "BR"),
    ("br1", "BR"),
    ("brazil", "BR"),
    ("brasil", "BR"),
    ("lan", "LAN"),
    ("la1", "LAN"),
    ("las", "LAS"),
    ("la2", "LAS"),
    ("oce", "OCE"),
    ("oc1", "OCE"),
    ("oceania", "OCE"),
    ("tr", "TR"),
    ("tr1", "TR"),
    ("turkey", "TR"),
    ("türkei", "TR"),
    ("ru", "RU"),
    ("russia", "RU"),
    ("russland", "RU"),
    ("jp", "JP"),
    ("jp1", "JP"),
    ("japan", "JP"),
    ("tw", "TW"),
    ("vn", "VN"),
];

/// Codes that are also everyday words: a region only when they stand alone.
const REGION_ALONE: &[(&str, &str)] = &[("sea", "SEA"), ("me", "ME")];

/// Words in a title that mean the block is some other service's login.
const OTHER_SERVICES: &[&str] = &[
    "netflix", "spotify", "steam", "discord", "amazon", "paypal", "twitch", "ubisoft", "uplay", "origin", "battle.net",
    "blizzard", "epic games", "google", "microsoft", "outlook", "icloud", "root", "admin", "token", "ssh", "ftp",
    "hosting", "vpn", "rotmg",
];

pub const DOUBT_NO_PASSWORD: &str = "No password found";
pub const DOUBT_NO_USERNAME: &str = "No username found";
pub const DOUBT_ONE_VALUE: &str = "Only one value: is it the username or the password?";
pub const DOUBT_EMAIL: &str = "The username looks like an email; Riot logins are usernames";
pub const DOUBT_SPACES: &str = "Has spaces: check username and password";
pub const DOUBT_OTHER: &str = "Looks like a login for something other than League";
pub const DOUBT_GUESSED: &str = "Guessed which line is which: check it";

/// What one line of the text looks like.
#[derive(Debug, PartialEq)]
enum Line {
    /// `Label: value`
    Label(Field, String),
    /// Values split by a separator (`:`, `----`, tab, `|`, `;`, `,`). True
    /// when only a space split them, which is a weaker guess.
    Parts(Vec<String>, bool),
    Region(&'static str),
    RiotId(String),
    /// A single value without spaces: a username or password, or a title.
    Word(String),
    /// Anything else: a title or a note.
    Text(String),
}

/// Find all accounts in `text`.
pub fn parse(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut header: Option<Vec<Option<Field>>> = None;
    for block in blocks(text) {
        out.extend(Block::default().run(&block, &mut header));
    }
    out
}

/// Split at blank lines and lines that are only dashes, equals or stars.
fn blocks(text: &str) -> Vec<Vec<&str>> {
    let mut out = vec![Vec::new()];
    for line in text.lines() {
        let t = line.trim();
        let rule = t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '=' | '*' | '_' | '~'));
        if t.is_empty() || rule {
            if !out.last().unwrap().is_empty() {
                out.push(Vec::new());
            }
        } else {
            out.last_mut().unwrap().push(t);
        }
    }
    out.retain(|b| !b.is_empty());
    out
}

#[derive(Default)]
struct Acc {
    user: String,
    pass: String,
    region: String,
    riot: String,
    notes: Vec<String>,
    doubts: Vec<&'static str>,
}

#[derive(Default)]
struct Block {
    out: Vec<Acc>,
    cur: Option<Acc>,
    words: Vec<String>,
    /// Title lines waiting for the account they belong to.
    notes: Vec<String>,
    riot: Option<String>,
    region: Option<&'static str>,
    /// The words run started right after this text line.
    run_after_text: Option<String>,
    other_service: bool,
}

impl Block {
    fn run(mut self, lines: &[&str], header: &mut Option<Vec<Option<Field>>>) -> Vec<Found> {
        let mut prev_text: Option<String> = None;
        for &line in lines {
            let kind = classify(line);
            if self.words.len() == 1 && self.run_after_text.is_none() {
                match kind {
                    // "alpha01" then "Password: …": the word is the username.
                    Line::Label(Field::Pass, _) if self.cur.is_none() => {
                        let mut a = self.start();
                        a.user = self.words.pop().unwrap();
                        self.cur = Some(a);
                    }
                    // "Main" then "alpha01:secret1": the word is a title.
                    Line::Label(Field::User, _) | Line::Parts(..) => {
                        let w = self.words.pop().unwrap();
                        self.notes.push(w);
                    }
                    _ => {}
                }
            }
            if !matches!(kind, Line::Word(_)) {
                self.flush_words();
            }
            match kind {
                Line::Label(Field::User, v) => {
                    self.finish();
                    let (user, rest) = split_value(&v);
                    let mut a = self.start();
                    a.user = user;
                    a.notes.extend(rest);
                    self.cur = Some(a);
                }
                Line::Label(Field::Pass, v) => {
                    if self.cur.as_ref().is_none_or(|a| !a.pass.is_empty()) {
                        self.finish();
                        self.cur = Some(self.start());
                    }
                    self.cur.as_mut().unwrap().pass = v;
                }
                Line::Label(Field::RiotId, v) => self.riot_id(v),
                Line::Label(Field::Region, v) => {
                    if let Some(r) = region_exact(&v) {
                        self.region_line(r);
                    }
                }
                Line::Label(Field::Note, v) => self.note(v),
                Line::Label(Field::Email, _) => {}
                Line::Region(r) => self.region_line(r),
                Line::RiotId(id) => self.riot_id(id),
                Line::Parts(parts, loose) => {
                    self.finish();
                    let fields: Vec<Option<Field>> = parts.iter().map(|p| label_exact(p)).collect();
                    if parts.len() >= 2 && fields.iter().all(Option::is_some) && fields.contains(&Some(Field::User)) {
                        *header = Some(fields);
                        continue;
                    }
                    let a = self.from_parts(parts, loose, header.as_deref());
                    self.out.push(a);
                }
                Line::Word(w) => {
                    let wants_pass = self.cur.as_ref().is_some_and(|a| !a.user.is_empty() && a.pass.is_empty());
                    if wants_pass {
                        self.cur.as_mut().unwrap().pass = w;
                        self.finish();
                    } else {
                        if self.words.is_empty() {
                            self.run_after_text = prev_text.clone();
                        }
                        self.words.push(w);
                    }
                }
                Line::Text(t) => {
                    self.finish();
                    if is_other_service(&t) {
                        self.other_service = true;
                    }
                    self.notes.push(t.clone());
                    prev_text = Some(t);
                    continue;
                }
            }
            prev_text = None;
        }
        self.flush_words();
        self.finish();
        self.done()
    }

    /// A new account, taking the titles and Riot ID waiting for it.
    fn start(&mut self) -> Acc {
        Acc { notes: std::mem::take(&mut self.notes), riot: self.riot.take().unwrap_or_default(), ..Default::default() }
    }

    fn finish(&mut self) {
        if let Some(a) = self.cur.take() {
            if !a.user.is_empty() || !a.pass.is_empty() {
                self.out.push(a);
            }
        }
    }

    fn region_line(&mut self, r: &'static str) {
        self.region = Some(r);
    }

    fn riot_id(&mut self, id: String) {
        self.finish();
        self.riot = Some(id);
    }

    fn note(&mut self, v: String) {
        match self.cur.as_mut().or(self.out.last_mut()) {
            Some(a) => a.notes.push(v),
            None => self.notes.push(v),
        }
    }

    /// Bare values on their own lines, read once the run ends.
    fn flush_words(&mut self) {
        let words = std::mem::take(&mut self.words);
        let after = self.run_after_text.take();
        match words.len() {
            0 => {}
            1 => {
                // "name - note" on the line above, then the password.
                if let Some((user, rest)) = after.as_deref().and_then(user_with_note) {
                    if self.notes.last().map(String::as_str) == after.as_deref() {
                        self.notes.pop();
                    }
                    let mut a = self.start();
                    a.user = user;
                    a.notes.extend(rest);
                    a.pass = words[0].clone();
                    a.doubts.push(DOUBT_GUESSED);
                    self.out.push(a);
                } else {
                    let mut a = self.start();
                    a.user = words[0].clone();
                    a.doubts.push(DOUBT_ONE_VALUE);
                    self.out.push(a);
                }
            }
            2 => {
                let mut a = self.start();
                a.user = words[0].clone();
                a.pass = words[1].clone();
                self.out.push(a);
            }
            n => {
                // A title word, then pairs.
                let skip = n % 2;
                if skip == 1 {
                    self.notes.push(words[0].clone());
                }
                for pair in words[skip..].chunks(2) {
                    let mut a = self.start();
                    a.user = pair[0].clone();
                    a.pass = pair[1].clone();
                    a.doubts.push(DOUBT_GUESSED);
                    self.out.push(a);
                }
            }
        }
    }

    fn from_parts(&mut self, parts: Vec<String>, loose: bool, header: Option<&[Option<Field>]>) -> Acc {
        let mut a = self.start();
        if loose {
            a.doubts.push(DOUBT_GUESSED);
        }
        if let Some(h) = header.filter(|h| h.len() == parts.len()) {
            for (p, f) in parts.into_iter().zip(h) {
                match f {
                    Some(Field::User) => a.user = p,
                    Some(Field::Pass) => a.pass = p,
                    Some(Field::Region) => a.region = region_exact(&p).unwrap_or_default().to_string(),
                    Some(Field::RiotId) => a.riot = p,
                    Some(Field::Email) | None => {}
                    Some(Field::Note) => a.notes.push(p),
                }
            }
            return a;
        }
        let mut rest = Vec::new();
        for p in parts {
            if let Some(r) = region_exact(&p).filter(|_| a.region.is_empty()) {
                a.region = r.into();
            } else if let Some(id) = riot_id(&p).filter(|_| a.riot.is_empty()) {
                a.riot = id;
            } else {
                rest.push(p);
            }
        }
        let mut rest = rest.into_iter();
        a.user = rest.next().unwrap_or_default();
        let pass = rest.next().unwrap_or_default();
        // "user:pass - note": the note rides on the password.
        let (pass, note) = split_value(&pass);
        a.pass = pass;
        a.notes.extend(note);
        a.notes.extend(rest);
        a
    }

    fn done(mut self) -> Vec<Found> {
        // Titles after the last account describe it ("30+ level").
        if !self.notes.is_empty() {
            if let Some(last) = self.out.last_mut() {
                last.notes.append(&mut self.notes);
            }
        }
        let riot = self.riot.take();
        if let (Some(id), Some(last)) = (riot, self.out.last_mut()) {
            if last.riot.is_empty() {
                last.riot = id;
            }
        }
        let other = self.other_service;
        let region = self.region;
        // A region in the block's title ("Main accounts euw") counts for the
        // accounts under it that name none themselves.
        let title_region = self.out.first().and_then(|a| region_in_text(&a.notes.join(" ")));
        self.out
            .into_iter()
            .map(|mut a| {
                let note = a.notes.join(" · ");
                if a.region.is_empty() {
                    a.region = region.or_else(|| region_in_text(&note)).or(title_region).unwrap_or_default().to_string();
                }
                if a.pass.is_empty() && !a.doubts.contains(&DOUBT_ONE_VALUE) {
                    a.doubts.push(DOUBT_NO_PASSWORD);
                }
                if a.user.is_empty() {
                    a.doubts.push(DOUBT_NO_USERNAME);
                }
                if is_email(&a.user) {
                    a.doubts.push(DOUBT_EMAIL);
                }
                if a.user.contains(char::is_whitespace) || a.pass.contains(char::is_whitespace) {
                    a.doubts.push(DOUBT_SPACES);
                }
                if other || is_other_service(&note) {
                    a.doubts.push(DOUBT_OTHER);
                }
                a.doubts.dedup();
                Found {
                    username: a.user,
                    password: a.pass,
                    region: a.region,
                    riot_id: a.riot,
                    note: shorten(&note, 80),
                    doubts: a.doubts,
                }
            })
            .collect()
    }
}

fn classify(line: &str) -> Line {
    let line = line.trim_start_matches(['-', '*', '•', '>', ' ', '\t']).trim();
    if line.is_empty() {
        return Line::Text(String::new());
    }
    // Chinese shop deliveries: 账号 account, 密码 password, 邮箱 email.
    if let Some(v) = cjk_label(line) {
        return v;
    }
    if let Some((f, v)) = label(line) {
        match f {
            Field::Region if region_exact(&v).is_none() => {}
            Field::RiotId if riot_id(&v).is_none() => {}
            _ => return Line::Label(f, v),
        }
    }
    if let Some(r) = region_exact(line) {
        return Line::Region(r);
    }
    if line.contains("://") || line.to_lowercase().starts_with("www.") {
        return Line::Text(line.into());
    }
    if let Some(id) = riot_id(line) {
        return Line::RiotId(id);
    }
    if let Some(parts) = split_parts(line) {
        return Line::Parts(parts, false);
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.len() == 1 {
        return if line.ends_with(':') { Line::Text(line.trim_end_matches(':').into()) } else { Line::Word(line.into()) };
    }
    // "name passw0rd": two values split by a space. The second must look like
    // a password, so "steam tristan" or "poghead euw" stay titles.
    if words.len() == 2
        && words.iter().all(|w| w.chars().count() >= 3 && !w.ends_with(':'))
        && words[1].chars().any(|c| !c.is_alphabetic())
        && region_exact(words[0]).is_none()
        && region_exact(words[1]).is_none()
    {
        return Line::Parts(words.iter().map(|w| w.to_string()).collect(), true);
    }
    Line::Text(line.trim_end_matches(':').trim().into())
}

/// `Label<sep>value`, the label from [`LABELS`].
fn label(line: &str) -> Option<(Field, String)> {
    let lower = line.to_lowercase();
    for &(name, field) in LABELS {
        if !lower.starts_with(name) || !line.is_char_boundary(name.len()) {
            continue;
        }
        let rest = &line[name.len()..];
        let next = rest.chars().next()?;
        let sep = matches!(next, ':' | '：' | '=' | '/' | '-' | '|');
        if !sep && !next.is_whitespace() {
            continue;
        }
        let value = rest.trim_start_matches([':', '：', '=', '/', '-', '|', ' ', '\t']).trim();
        if value.is_empty() {
            continue;
        }
        return Some((field, value.into()));
    }
    None
}

/// A whole cell that is just a label, for CSV headers.
fn label_exact(s: &str) -> Option<Field> {
    let s = s.trim().trim_end_matches(':').to_lowercase();
    LABELS.iter().find(|(name, _)| *name == s).map(|&(_, f)| f)
}

fn cjk_label(line: &str) -> Option<Line> {
    let (key, value) = line.split_once([':', '：'])?;
    let value = value.trim();
    let field = if key.contains("邮箱") || key.contains("网址") || key.contains("邮件") {
        Field::Email
    } else if key.contains("账号") || key.contains("帐号") || key.contains("账户") {
        Field::User
    } else if key.contains("密码") {
        Field::Pass
    } else if key.contains("服务器") || key.contains("区服") {
        Field::Region
    } else {
        return None;
    };
    (!value.is_empty()).then(|| Line::Label(field, value.into()))
}

/// Split a line of values. Each separator is tried in turn; it counts when
/// it gives at least two values without spaces.
fn split_parts(line: &str) -> Option<Vec<String>> {
    let clean = |parts: Vec<&str>| -> Option<Vec<String>> {
        let parts: Vec<String> = parts.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        (parts.len() >= 2 && parts.iter().filter(|p| !p.contains(char::is_whitespace)).count() >= 2).then_some(parts)
    };
    if line.contains('\t') {
        if let Some(p) = clean(line.split('\t').collect()) {
            return Some(p);
        }
    }
    if line.contains("--") {
        let parts: Vec<&str> = line.split("--").map(|p| p.trim_matches('-')).collect();
        if let Some(p) = clean(parts) {
            return Some(p);
        }
    }
    for sep in ["||", "|", ";", ","] {
        if line.contains(sep) {
            if let Some(p) = clean(line.split(sep).collect()) {
                return Some(p);
            }
        }
    }
    // user:pass, only split at the first colon (passwords may have more).
    let (user, pass) = line.split_once(':')?;
    let user = user.trim();
    let pass = pass.trim();
    let ok = user.chars().count() >= 3
        && !user.contains(char::is_whitespace)
        && user.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '@'))
        && !pass.is_empty();
    ok.then(|| vec![user.into(), pass.into()])
}

/// "value - note" or "value / note": the first word, and the rest as a note.
fn split_value(v: &str) -> (String, Option<String>) {
    let v = v.trim();
    match v.split_once(char::is_whitespace) {
        Some((first, rest)) => {
            let rest = rest.trim().trim_start_matches(['-', '/', '|', '(']).trim().trim_end_matches(')').trim();
            (first.into(), (!rest.is_empty()).then(|| rest.into()))
        }
        None => (v.into(), None),
    }
}

/// "name - note": a line that starts with a username and adds a note.
fn user_with_note(t: &str) -> Option<(String, Option<String>)> {
    let (first, rest) = t.split_once(" - ")?;
    let first = first.trim();
    (first.chars().count() >= 3 && !first.contains(char::is_whitespace) && region_exact(first).is_none())
        .then(|| (first.into(), Some(rest.trim().to_string()).filter(|r| !r.is_empty())))
}

fn words_of(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The whole of `s` names a region ("EUW", "EU West", "Russia:").
fn region_exact(s: &str) -> Option<&'static str> {
    let joined = words_of(s).join(" ");
    REGION_WORDS.iter().chain(REGION_ALONE).find(|(w, _)| *w == joined).map(|&(_, r)| r)
}

/// A region named anywhere in a title or note ("poghead euw").
fn region_in_text(s: &str) -> Option<&'static str> {
    let padded = format!(" {} ", words_of(s).join(" "));
    REGION_WORDS.iter().find(|(w, _)| padded.contains(&format!(" {w} "))).map(|&(_, r)| r)
}

/// "Name#TAG" or "Name #TAG", the name 3–16 characters, the tag 2–5.
fn riot_id(s: &str) -> Option<String> {
    let (name, tag) = s.trim().split_once('#')?;
    let name = name.trim();
    let tag = tag.trim();
    let name_len = name.chars().count();
    let ok = (3..=16).contains(&name_len)
        && (2..=5).contains(&tag.chars().count())
        && tag.chars().all(char::is_alphanumeric)
        && !name.contains([':', '#', '|', ';', '\t']);
    ok.then(|| format!("{name}#{tag}"))
}

fn is_email(s: &str) -> bool {
    s.split_once('@').is_some_and(|(a, b)| {
        !a.is_empty() && b.rsplit_once('.').is_some_and(|(d, tld)| !d.is_empty() && tld.len() >= 2 && tld.chars().all(char::is_alphabetic))
    })
}

fn is_ip(s: &str) -> bool {
    s.split(|c: char| !(c.is_ascii_digit() || c == '.')).any(|w| {
        let parts: Vec<&str> = w.split('.').collect();
        parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3)
    })
}

fn is_other_service(s: &str) -> bool {
    let padded = format!(" {} ", s.to_lowercase().split(|c: char| !(c.is_alphanumeric() || c == '.')).collect::<Vec<_>>().join(" "));
    is_ip(s) || s.contains("://") || OTHER_SERVICES.iter().any(|w| padded.contains(&format!(" {w} ")))
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.into();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Found {
        let found = parse(text);
        assert_eq!(found.len(), 1, "{found:#?}");
        found.into_iter().next().unwrap()
    }

    #[test]
    fn colon_lines() {
        let f = parse("Mains euw\nalpha01:secret1\nbravo02:secret2 - lots of champs\n");
        assert_eq!(f[1].region, "EUW", "the title's region counts for the whole block");
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].username.as_str(), f[0].password.as_str()), ("alpha01", "secret1"));
        assert_eq!(f[1].password, "secret2");
        assert_eq!(f[1].note, "lots of champs");
        assert!(f[0].doubts.is_empty());
    }

    #[test]
    fn csv_with_header() {
        let f = parse("Region,Username,Password\nEUW,alpha01,secret1\nKR,bravo02,secret2");
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].region, "EUW");
        assert_eq!(f[1].username, "bravo02");
        assert_eq!(f[1].region, "KR");
    }

    #[test]
    fn dashes_with_region_and_note() {
        let f = one("alpha01----secret1----EU West----extra");
        assert_eq!(f.username, "alpha01");
        assert_eq!(f.password, "secret1");
        assert_eq!(f.region, "EUW");
        assert_eq!(f.note, "extra");
    }

    #[test]
    fn labelled_block() {
        let f = one("Server: RU\nLogin: alpha01\nPassword: secret1");
        assert_eq!((f.username.as_str(), f.password.as_str(), f.region.as_str()), ("alpha01", "secret1", "RU"));
        let f = one("account id alpha01\npassword secret1");
        assert_eq!(f.password, "secret1");
        let f = one("USER/alpha01\nPASS/secret1");
        assert_eq!(f.username, "alpha01");
    }

    #[test]
    fn two_accounts_in_one_block() {
        let f = parse("eune\nAccount: alpha01\nPassword: secret1\nAccount: bravo02 / Konami\nPassword: secret2");
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|a| a.region == "EUNE"));
        assert_eq!(f[1].username, "bravo02");
        assert_eq!(f[1].note, "Konami");
    }

    #[test]
    fn title_then_values() {
        let f = one("Main acc euw\nalpha01\nsecret1");
        assert_eq!((f.username.as_str(), f.password.as_str()), ("alpha01", "secret1"));
        assert_eq!(f.region, "EUW");
        assert_eq!(f.note, "Main acc euw");
        // A label for the user, the password bare below it.
        let f = one("Jungle only:\nUser:alpha01\nsecret1");
        assert_eq!(f.password, "secret1");
        assert_eq!(f.note, "Jungle only");
    }

    #[test]
    fn riot_id_region_and_trailing_notes() {
        let f = one("Some Name #TAG\n\talpha01\n    secret1\n    EUW\n    30+ level");
        assert_eq!(f.riot_id, "Some Name#TAG");
        assert_eq!(f.region, "EUW");
        assert_eq!(f.note, "30+ level");
    }

    #[test]
    fn name_with_note_then_password() {
        let f = one("alpha01 - old smurf eune\nsecret1");
        assert_eq!((f.username.as_str(), f.password.as_str()), ("alpha01", "secret1"));
        assert_eq!(f.region, "EUNE");
        assert!(f.doubts.contains(&DOUBT_GUESSED));
    }

    #[test]
    fn space_pair_under_title() {
        let f = one("rank 1 ru riven\nalpha01 Secret99");
        assert_eq!((f.username.as_str(), f.password.as_str()), ("alpha01", "Secret99"));
        assert_eq!(f.region, "RU");
    }

    #[test]
    fn doubts() {
        assert!(one("lonevalue").doubts.contains(&DOUBT_ONE_VALUE));
        assert!(one("someone@example.com\nsecret1").doubts.contains(&DOUBT_EMAIL));
        assert!(one("Netflix\nsomeone@example.com\nsecret1").doubts.contains(&DOUBT_OTHER));
        assert!(one("Login: alpha01\nPw: same as before").doubts.contains(&DOUBT_SPACES));
    }

    #[test]
    fn lone_word_before_an_account() {
        let f = one("Main-eune\nalpha01----secret1");
        assert_eq!((f.username.as_str(), f.note.as_str(), f.region.as_str()), ("alpha01", "Main-eune", "EUNE"));
        let f = one("Main\nAccountname: alpha01\npassword: secret1");
        assert_eq!((f.username.as_str(), f.note.as_str()), ("alpha01", "Main"));
        let f = one("alpha01\nPassword: secret1");
        assert_eq!((f.username.as_str(), f.password.as_str()), ("alpha01", "secret1"));
    }

    #[test]
    fn chat_lines_and_urls_are_not_accounts() {
        assert!(parse("<21:01:43> \"Someone\": hello there").is_empty());
        assert!(parse("see https://example.com/page for more").is_empty());
    }

    #[test]
    fn chinese_shop_delivery() {
        let f = one("商品信息:League of Legends-Brazil\nLOL-游戏账号:alpha01\nLOL-游戏密码:secret1\nLOL-绑定邮箱:x@mail.example");
        assert_eq!((f.username.as_str(), f.password.as_str()), ("alpha01", "secret1"));
        assert_eq!(f.region, "BR");
    }
}
