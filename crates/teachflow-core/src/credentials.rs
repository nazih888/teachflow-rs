//! Signing in without the password ever passing through the model: pure rules.
//!
//! What a form needs, what a saved sign-in or a new account is filled into,
//! and which fields may take what. The browser adapter does the typing; this
//! module decides what goes where, and it can be tested without a browser.

use crate::desktop::{is_login_label, is_sign_up_label};
use crate::types::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a field of a form is used for a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FieldFill {
    User,
    Password,
    Name(String),
    Email,
    /// Nothing Teachflow knows. The user fills it by hand.
    Leave(String),
}

/// What a sign-in to type into a page. The values are secrets: never logged,
/// never part of a session, never shown to the chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignInMaterial {
    /// The site it belongs to (origin). It is never typed anywhere else.
    pub origin: String,
    pub username: String,
    /// May be empty when a login was given as an e-mail address only.
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
    /// Teachflow made this login, so it may choose the user name.
    pub made_up: bool,
}

impl SignInMaterial {
    pub fn full_name(&self) -> String {
        format!("{} {}", self.first_name.trim(), self.last_name.trim()).trim().to_string()
    }
}

/// The user name to type when the form asks for one.
pub fn user_to_type(material: &SignInMaterial, wants_email: bool) -> String {
    if wants_email && !material.email.is_empty() {
        return material.email.clone();
    }
    if !material.username.is_empty() {
        return material.username.clone();
    }
    material.email.clone()
}

fn element<'a>(obs: &'a Observation, id: &str) -> Option<&'a UIElement> {
    obs.element(id)
}

fn says_email(el: &UIElement) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        el.label,
        el.placeholder.as_deref().unwrap_or(""),
        el.identifier.as_deref().unwrap_or(""),
        el.input_type.as_deref().unwrap_or(""),
        el.id
    )
    .to_lowercase();
    el.input_type.as_deref() == Some("email")
        || hay.contains("e-mail")
        || hay.contains("email")
        || hay.contains("بريد")
        || hay.contains("courriel")
}

/// How to fill every field of a login or sign-up form. Keys are element refs.
pub fn plan_sign_in(form: &AuthForm, obs: &Observation, material: &SignInMaterial, sign_up: bool) -> BTreeMap<String, FieldFill> {
    let mut fills = BTreeMap::new();
    let username_asked = form.user_refs.iter().any(|r| {
        element(obs, r).is_some_and(|e| !says_email(e) && e.identifier.as_deref() != Some("full_name"))
    });
    for id in &form.user_refs {
        let Some(el) = element(obs, id) else { continue };
        if sign_up && !material.made_up {
            // The user's own login: use their user name, or their e-mail.
            fills.insert(id.clone(), FieldFill::User);
        } else if sign_up && says_email(el) {
            if material.email.is_empty() {
                fills.insert(id.clone(), FieldFill::Leave("an e-mail address; Teachflow does not invent one, so you have to type it in the browser panel".into()));
            } else {
                fills.insert(id.clone(), FieldFill::Email);
            }
        } else if el.identifier.as_deref() == Some("username") && !username_asked && !material.username.is_empty() && material.made_up {
            fills.insert(id.clone(), FieldFill::User);
        } else {
            fills.insert(id.clone(), FieldFill::User);
        }
    }
    let passwords: Vec<&String> = if sign_up && !form.new_password_refs.is_empty() {
        form.new_password_refs.iter().collect()
    } else if !form.password_refs.is_empty() {
        form.password_refs.iter().collect()
    } else {
        form.new_password_refs.iter().collect()
    };
    for id in passwords {
        fills.insert(id.clone(), FieldFill::Password);
    }
    if sign_up {
        for id in &form.name_refs {
            let Some(el) = element(obs, id) else { continue };
            let name = match el.identifier.as_deref() {
                Some("first_name") => material.first_name.clone(),
                Some("last_name") => material.last_name.clone(),
                _ => material.full_name(),
            };
            if name.is_empty() {
                fills.insert(id.clone(), FieldFill::Leave("your name".into()));
            } else {
                fills.insert(id.clone(), FieldFill::Name(name));
            }
        }
        for id in &form.phone_refs {
            fills.insert(id.clone(), FieldFill::Leave("a phone number; that needs you".into()));
        }
    }
    for id in &form.code_refs {
        fills.insert(id.clone(), FieldFill::Leave("a code that was sent to you; that needs you".into()));
    }
    fills
}

/// The text for one fill, or `None` when the field must stay untouched.
pub fn text_for(fill: &FieldFill, material: &SignInMaterial, field_says_email: bool) -> Option<String> {
    match fill {
        FieldFill::User => Some(user_to_type(material, field_says_email)),
        FieldFill::Password => Some(material.password.clone()),
        FieldFill::Name(name) => Some(name.clone()),
        FieldFill::Email => Some(material.email.clone()),
        FieldFill::Leave(_) => None,
    }
    .filter(|t| !t.is_empty())
}

/// Why the user has to finish this form by hand, if they have to.
pub fn needs_hand(form: &AuthForm, fills: &BTreeMap<String, FieldFill>) -> Option<String> {
    if form.captcha {
        return Some("the page shows a CAPTCHA, which only you can complete".into());
    }
    fills.iter().find_map(|(_, f)| match f {
        FieldFill::Leave(why) => Some(format!("the form asks for {why}")),
        _ => None,
    })
}

/// Does this control belong to the login itself (log in, sign up), so that
/// pressing it is part of a sign-in the user already approved?
/// The provider a "Continue with X" / "Sign in with X" button belongs to,
/// when the label names one Teachflow knows.
pub fn provider_button_name(label: &str) -> Option<&'static str> {
    let lower = label.to_lowercase();
    let sign_inish = [
        "continue", "sign in", "signin", "log in", "login", "with", "using", "باستخدام",
        "المتابعة", "تسجيل", "دخول",
    ]
    .iter()
    .any(|w| lower.contains(w));
    if !sign_inish {
        return None;
    }
    for (word, name) in [
        ("google", "Google"),
        ("جوجل", "Google"),
        ("apple", "Apple"),
        ("آبل", "Apple"),
        ("facebook", "Facebook"),
        ("فيسبوك", "Facebook"),
        ("microsoft", "Microsoft"),
        ("مايكروسوفت", "Microsoft"),
        ("github", "GitHub"),
    ] {
        if lower.contains(word) {
            return Some(name);
        }
    }
    None
}

pub fn is_auth_control(label: &str) -> bool {
    let lower = label.to_lowercase();
    is_login_label(label)
        || is_sign_up_label(label)
        || ["next", "continue with email", "password", "متابعة", "التالي", "suivant"].iter().any(|w| lower.trim() == *w)
}

/// Did the sign-in work? Judged by the page after the form was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInOutcome {
    /// The login form is gone, or the address left the sign-in page.
    SignedIn,
    /// The page still asks; it usually says why.
    Refused,
    /// The page wants something only the user can give (a code, a check).
    NeedsYou,
    /// Not clear yet.
    Unclear,
}

/// A login error the page shows. Returns the words it used, clipped.
pub fn refusal_in_text(text: &str) -> Option<String> {
    const MARKERS: &[&str] = &[
        "incorrect", "invalid", "wrong password", "wrong email", "wrong username", "doesn't match",
        "does not match", "do not match", "not found", "no account", "try again", "didn't recognize",
        "did not recognize", "already exists", "already registered", "taken", "too short",
        "كلمة المرور غير صحيحة", "غير صحيحة", "خطأ في", "غير موجود", "البريد مستخدم",
        "incorrect", "invalide", "mot de passe incorrect", "déjà", "错误", "不正确",
    ];
    for line in text.lines() {
        let lower = line.to_lowercase();
        if line.chars().count() < 300 && MARKERS.iter().any(|m| lower.contains(m)) {
            return Some(line.trim().chars().take(160).collect());
        }
    }
    None
}

pub fn judge_sign_in(
    url_before: &str,
    url_after: &str,
    form_after: Option<&AuthForm>,
    page_text: &str,
) -> SignInOutcome {
    if let Some(form) = form_after {
        if form.captcha || !form.code_refs.is_empty() || !form.phone_refs.is_empty() {
            return SignInOutcome::NeedsYou;
        }
        if let Some(_said) = refusal_in_text(page_text) {
            return SignInOutcome::Refused;
        }
        if !crate::desktop::same_site(url_before, url_after) {
            // Handed over to another site to sign in (Google, …): the user's.
            return SignInOutcome::NeedsYou;
        }
        return SignInOutcome::Unclear;
    }
    if crate::desktop::looks_like_login_url(url_after) && !crate::desktop::looks_like_login_url(url_before) {
        return SignInOutcome::Unclear;
    }
    SignInOutcome::SignedIn
}

#[cfg(test)]
mod provider_button_tests {
    use super::provider_button_name;

    #[test]
    fn provider_buttons_are_named() {
        assert_eq!(provider_button_name("Continue with Google"), Some("Google"));
        assert_eq!(provider_button_name("Sign in with Apple"), Some("Apple"));
        assert_eq!(provider_button_name("Log in with GitHub"), Some("GitHub"));
        assert_eq!(provider_button_name("المتابعة باستخدام Google"), Some("Google"));
        assert_eq!(provider_button_name("Continue with Microsoft"), Some("Microsoft"));
        assert_eq!(provider_button_name("Sign in"), None);
        assert_eq!(provider_button_name("Google Maps"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(id: &str, label: &str, kind: Option<&str>, identifier: Option<&str>) -> UIElement {
        UIElement {
            id: id.into(),
            role: "textbox".into(),
            label: label.into(),
            text: String::new(),
            value: None,
            placeholder: None,
            href: None,
            src: None,
            tag: "input".into(),
            input_type: kind.map(str::to_string),
            bounds: Bounds::default(),
            visible: true,
            enabled: true,
            checked: None,
            selected: None,
            expanded: None,
            readonly: false,
            secret: kind == Some("password"),
            identifier: identifier.map(str::to_string),
            region: None,
            context: None,
            sources: vec![],
            confidence: 1.0,
            spatial: SpatialRelations::default(),
        }
    }

    fn obs(elements: Vec<UIElement>) -> Observation {
        Observation {
            id: "o".into(),
            tab_id: "t".into(),
            url: "https://x.ma/login".into(),
            title: "Log in".into(),
            captured_at: chrono::Utc::now(),
            viewport: Viewport::default(),
            scroll: ScrollOffset::default(),
            elements,
            regions: vec![],
            page_type: InterfaceType::Authentication,
            state: PageState::default(),
            text_excerpt: String::new(),
            document_text_length: 0,
            screenshot_path: None,
            screenshot_digest: None,
            content_hash: "h".into(),
            source_channels: vec![],
            accessibility_summary: vec![],
            auth_form: None,
        }
    }

    #[test]
    fn a_login_gets_the_user_and_the_password() {
        let o = obs(vec![field("e1", "Email", Some("email"), Some("email")), field("e2", "Password", Some("password"), None)]);
        let form = AuthForm {
            tab_id: "t".into(),
            origin: "https://x.ma".into(),
            kind: AuthFormKind::Login,
            user_refs: vec!["e1".into()],
            password_refs: vec!["e2".into()],
            new_password_refs: vec![],
            name_refs: vec![],
            phone_refs: vec![],
            code_refs: vec![],
            submit_ref: Some("e3".into()),
            signup_ref: None,
            login_ref: None,
            captcha: false,
            provider_buttons: Vec::new(),
        };
        let material = SignInMaterial {
            origin: "https://x.ma".into(),
            username: "sara".into(),
            email: "sara@mail.com".into(),
            password: "pw".into(),
            ..Default::default()
        };
        let fills = plan_sign_in(&form, &o, &material, false);
        assert_eq!(fills["e1"], FieldFill::User);
        assert_eq!(fills["e2"], FieldFill::Password);
        let says_email = true;
        assert_eq!(text_for(&fills["e1"], &material, says_email).as_deref(), Some("sara@mail.com"));
        assert_eq!(needs_hand(&form, &fills), None);
    }

    #[test]
    fn a_made_up_account_leaves_the_email_to_the_user_and_fills_names() {
        let o = obs(vec![
            field("e1", "Username", None, Some("username")),
            field("e2", "First name", None, Some("first_name")),
            field("e3", "Last name", None, Some("last_name")),
            field("e4", "Email", Some("email"), Some("email")),
            field("e5", "Password", Some("password"), None),
            field("e6", "Confirm password", Some("password"), None),
        ]);
        let form = AuthForm {
            tab_id: "t".into(),
            origin: "https://x.ma".into(),
            kind: AuthFormKind::SignUp,
            user_refs: vec!["e1".into(), "e4".into()],
            password_refs: vec![],
            new_password_refs: vec!["e5".into(), "e6".into()],
            name_refs: vec!["e2".into(), "e3".into()],
            phone_refs: vec![],
            code_refs: vec![],
            submit_ref: None,
            signup_ref: None,
            login_ref: None,
            captcha: false,
            provider_buttons: Vec::new(),
        };
        let material = SignInMaterial {
            origin: "https://x.ma".into(),
            username: "lina.amrani.1a2b3c".into(),
            email: String::new(),
            password: "S3cret!pass".into(),
            first_name: "Lina".into(),
            last_name: "Amrani".into(),
            made_up: true,
        };
        let fills = plan_sign_in(&form, &o, &material, true);
        assert_eq!(fills["e1"], FieldFill::User);
        assert_eq!(fills["e2"], FieldFill::Name("Lina".into()));
        assert_eq!(fills["e3"], FieldFill::Name("Amrani".into()));
        assert!(matches!(fills["e4"], FieldFill::Leave(_)));
        assert_eq!(fills["e5"], FieldFill::Password);
        assert_eq!(fills["e6"], FieldFill::Password);
        assert!(needs_hand(&form, &fills).unwrap().contains("e-mail"));
        // With an e-mail of their own, nothing is left to do by hand.
        let material = SignInMaterial { email: "me@mail.com".into(), ..material };
        let fills = plan_sign_in(&form, &o, &material, true);
        assert_eq!(fills["e4"], FieldFill::Email);
        assert_eq!(needs_hand(&form, &fills), None);
    }

    #[test]
    fn the_result_is_judged_by_the_page() {
        assert_eq!(judge_sign_in("https://x.ma/login", "https://x.ma/account", None, ""), SignInOutcome::SignedIn);
        let mut form = AuthForm {
            tab_id: "t".into(),
            origin: "https://x.ma".into(),
            kind: AuthFormKind::Login,
            user_refs: vec![],
            password_refs: vec!["e2".into()],
            new_password_refs: vec![],
            name_refs: vec![],
            phone_refs: vec![],
            code_refs: vec![],
            submit_ref: None,
            signup_ref: None,
            login_ref: None,
            captcha: false,
            provider_buttons: Vec::new(),
        };
        assert_eq!(judge_sign_in("https://x.ma/login", "https://x.ma/login", Some(&form), "Incorrect password"), SignInOutcome::Refused);
        form.captcha = true;
        assert_eq!(judge_sign_in("https://x.ma/login", "https://x.ma/login", Some(&form), ""), SignInOutcome::NeedsYou);
        assert_eq!(judge_sign_in("https://x.ma/login", "https://accounts.google.com/", Some(&form), ""), SignInOutcome::NeedsYou);
        assert_eq!(refusal_in_text("The password you entered is wrong password\n").as_deref(), Some("The password you entered is wrong password"));
    }
}
