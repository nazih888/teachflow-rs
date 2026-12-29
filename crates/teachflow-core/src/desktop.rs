//! Computer use and sign-in, as pure rules.
//!
//! Two questions are answered here without touching anything:
//!  - does a request need the whole computer rather than the project folder?
//!  - is a page asking for a login, and what kind of form is it showing?
//!
//! The engine, the policy and the browser adapter all use these, so they agree
//! on what counts.

use crate::types::*;

// ---------------------------------------------------------------------------
// Does the request need the computer?
// ---------------------------------------------------------------------------

/// Words in a request that point at the computer itself rather than at a
/// project folder: a program, the screen, a folder of the user.
const COMPUTER_WORDS: &[&str] = &[
    "desktop", "screen", "on my computer", "on my pc", "on the computer", "my computer", "my laptop",
    "my machine", "this computer", "this pc", "my files", "my downloads", "downloads folder",
    "download folder", "documents folder", "pictures folder", "my documents", "my pictures",
    "home folder", "home directory", "start menu", "taskbar", "open the app", "open an app",
    "open the program", "open the application", "launch ", "start the app", "run the app",
    "the calculator", "notepad", "text editor", "file manager", "file explorer", "terminal app",
    "screenshot of the screen", "press the key", "click on the screen", "الكمبيوتر", "الحاسوب",
    "حاسوبي", "جهازي", "سطح المكتب", "الشاشة", "شاشة", "التنزيلات", "مجلد التنزيلات", "برنامج",
    "التطبيق", "الآلة الحاسبة", "الحاسبة", "افتح تطبيق", "افتح برنامج", "على الجهاز", "ملفاتي",
    "مستنداتي", "صوري",
];

/// Programs people name without saying "program". Matched as whole words.
const APP_NAMES: &[&str] = &[
    "calculator", "gedit", "kate", "vlc", "libreoffice", "soffice", "gimp", "inkscape", "firefox",
    "nautilus", "dolphin", "thunar", "evince", "spotify", "discord", "telegram", "obs", "blender",
    "audacity", "shotcut", "mousepad", "pluma", "geany", "code", "gedit", "paint",
];

/// Site names that look like programs but are web pages.
const NOT_APPS: &[&str] = &["vs code extension", "google", "whatsapp web"];

fn has_word(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == word)
}

/// Does this request sound like it needs the computer itself? A hint for the
/// engine, which then asks the user; it grants nothing by itself.
pub fn wants_computer(request: &str) -> bool {
    let lower = request.to_lowercase();
    if COMPUTER_WORDS.iter().any(|w| lower.contains(w)) {
        return true;
    }
    if NOT_APPS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    // "open firefox and …", "start the calculator"
    let opens = ["open ", "launch ", "start ", "run ", "افتح", "شغّل", "شغل", "ابدأ"];
    if !opens.iter().any(|w| lower.contains(w)) {
        return false;
    }
    APP_NAMES.iter().any(|w| has_word(&lower, w))
}

/// Does this request sound like it wants something done on the web?
pub fn wants_browser(request: &str) -> bool {
    let lower = request.to_lowercase();
    [
        "http://", "https://", "www.", "website", "site", "browser", "page", "google", "youtube",
        "search for", "look up", "online", "book ", "website", "موقع", "المتصفح", "متصفح", "صفحة",
        "ابحث في", "يوتيوب", "احجز", "الانترنت", "الإنترنت",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

// ---------------------------------------------------------------------------
// Login and sign-up forms
// ---------------------------------------------------------------------------

const SIGN_UP_WORDS: &[&str] = &[
    "sign up", "signup", "register", "create account", "create an account", "create your account",
    "new account", "join", "get started", "إنشاء حساب", "انشاء حساب", "حساب جديد", "سجّل جديد",
    "اشتراك جديد",
];

const LOGIN_WORDS: &[&str] = &[
    "log in", "login", "log-in", "sign in", "signin", "sign-in", "log on", "continue", "دخول",
    "تسجيل الدخول", "سجّل الدخول", "سجل الدخول",
];

/// Is this label a "make a new account" control?
pub fn is_sign_up_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    let padded = format!(" {lower} ");
    SIGN_UP_WORDS.iter().any(|w| padded.contains(w) || lower.trim() == *w)
        && !lower.contains("sign up to log in")
}

/// Is this label a "log in" control?
pub fn is_login_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    let padded = format!(" {lower} ");
    LOGIN_WORDS.iter().any(|w| padded.contains(w))
}

/// What kind of form a page shows, judged by what its controls say.
pub fn classify_auth_form(
    url: &str,
    password_fields: usize,
    new_password_fields: usize,
    sign_up_labels: &[&str],
    login_labels: &[&str],
) -> AuthFormKind {
    let lower = url.to_lowercase();
    let address_says_up = ["/sign_up", "/signup", "/register", "/registration", "/join", "/account/new", "/create-account", "/users/new"]
        .iter()
        .any(|p| lower.contains(p));
    let address_says_in = ["/login", "/log-in", "/signin", "/sign-in", "/session", "/accounts/login"]
        .iter()
        .any(|p| lower.contains(p));
    if new_password_fields >= 2 || (address_says_up && password_fields >= 1) {
        return AuthFormKind::SignUp;
    }
    let up = sign_up_labels.iter().any(|l| is_sign_up_label(l));
    let inn = login_labels.iter().any(|l| is_login_label(l));
    if address_says_in || (inn && !up) {
        return if up && password_fields >= 1 { AuthFormKind::Either } else { AuthFormKind::Login };
    }
    if up && password_fields >= 1 {
        return AuthFormKind::Either;
    }
    if password_fields >= 2 {
        return AuthFormKind::SignUp;
    }
    AuthFormKind::Login
}

/// The site part of an origin, without `www.`: `https://www.x.ma` → `x.ma`.
pub fn site_host(origin: &str) -> String {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .map(|h| h.strip_prefix("www.").map(str::to_string).unwrap_or(h))
        .unwrap_or_default()
}

/// Does a saved sign-in for `saved` belong to the site `origin` shows? The
/// same host, or a subdomain of it. Never a site that merely contains the name.
pub fn same_site(saved: &str, origin: &str) -> bool {
    let (a, b) = (site_host(saved), site_host(origin));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// A name for the site, for people: `marrakech-food.ma` → `Marrakech food`.
pub fn site_name(origin: &str) -> String {
    let host = site_host(origin);
    let first = host.split('.').find(|p| !matches!(*p, "com" | "net" | "org" | "co" | "ma" | "io")).unwrap_or(&host);
    let words = first.replace(['-', '_'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => host,
    }
}

/// Is this the sign-in page of a site rather than a page behind it?
pub fn looks_like_login_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    ["/login", "/log-in", "/signin", "/sign-in", "/sign_in", "/sign_in", "/accounts/login", "/session/new", "/users/sign_in"]
        .iter()
        .any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_about_the_computer_are_recognised() {
        for yes in [
            "open the calculator and add 2 and 3",
            "put all photos in my downloads folder in a folder called holiday",
            "on my desktop make a new folder",
            "open firefox and go to youtube",
            "افتح الآلة الحاسبة",
            "رتّب ملفاتي على سطح المكتب",
        ] {
            assert!(wants_computer(yes), "{yes}");
        }
        for no in [
            "fix the login test",
            "open youtube and play lofi music",
            "search for monitors under 300 dollars",
            "add a function that adds two numbers",
            "لخّص هذا الملف",
        ] {
            assert!(!wants_computer(no), "{no}");
        }
        assert!(wants_browser("open youtube and play lofi"));
        assert!(!wants_browser("fix the login test"));
    }

    #[test]
    fn forms_are_told_apart_by_their_address_and_buttons() {
        assert_eq!(classify_auth_form("https://x.ma/login", 1, 0, &["Create account"], &["Log in"]), AuthFormKind::Either);
        assert_eq!(classify_auth_form("https://x.ma/login", 1, 0, &[], &["Log in"]), AuthFormKind::Login);
        assert_eq!(classify_auth_form("https://x.ma/register", 1, 1, &[], &["Sign up"]), AuthFormKind::SignUp);
        assert_eq!(classify_auth_form("https://x.ma/", 2, 2, &[], &[]), AuthFormKind::SignUp);
        assert_eq!(classify_auth_form("https://x.ma/", 1, 0, &["Sign up free"], &[]), AuthFormKind::Either);
        assert!(is_sign_up_label("Create an account") && is_sign_up_label("إنشاء حساب جديد"));
        assert!(is_login_label("Sign in") && !is_login_label("Sign up"));
    }

    #[test]
    fn a_sign_in_belongs_to_its_own_site_only() {
        assert!(same_site("https://www.github.com", "https://github.com/login"));
        assert!(same_site("https://accounts.google.com", "https://www.google.com/signin"));
        assert!(!same_site("https://github.com", "https://evilgithub.com"));
        assert!(!same_site("https://github.com", "https://github.com.evil.io"));
        assert_eq!(site_name("https://www.marrakech-food.ma"), "Marrakech food");
        assert!(looks_like_login_url("https://x.ma/users/sign_in"));
    }
}
