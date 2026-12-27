//! Signing in to a site during a task.
//!
//! When the agent reaches a login form, this module does what a person would
//! find easy:
//!  1. look in the saved sign-ins for the site;
//!  2. otherwise ask the user once, in a card: use a saved one, type the
//!     login once (it is remembered), let Teachflow make a new account, sign
//!     in by hand in the browser panel, or go on without;
//!  3. fill the form, send it, and read the page to see whether it worked;
//!  4. tell the agent in plain words, never with the password.
//!
//! The agent never sees or types a password. It asks for `sign_in`; Teachflow
//! does the rest with the computer adapter's own field access.

use crate::vault::{NewSignIn, SignIn, SignInView, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use teachflow_core::computer::AgentComputer;
use teachflow_core::credentials::{
    is_auth_control, judge_sign_in, needs_hand, plan_sign_in, text_for, FieldFill, SignInOutcome,
    SignInMaterial,
};
use teachflow_core::desktop::{looks_like_login_url, same_site, site_name};
use teachflow_core::permissions::submits_a_login;
use teachflow_core::types::*;

/// How long the agent waits for the user to sign in by hand.
const HAND_LIMIT: Duration = Duration::from_secs(600);

/// A question to the user, waiting for the card to be answered.
#[derive(Debug, Clone, Serialize)]
pub struct SignInRequest {
    pub id: String,
    pub origin: String,
    pub site: String,
    pub tab_id: String,
    /// What the page is: a login form, a sign-up form, or both.
    pub kind: AuthFormKind,
    /// Why Teachflow asks: what the agent was doing.
    pub why: String,
    pub can_sign_up: bool,
    pub can_type: bool,
    pub can_use_saved: bool,
    pub saved: Vec<SavedOffer>,
    /// Providers the page offers ("Continue with Google", …), when any.
    pub providers: Vec<String>,
    pub default_choice: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedOffer {
    pub id: String,
    pub label: String,
    pub who: String,
    pub made_up: bool,
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
}

/// What the user answered in the card. The password goes from here into the
/// vault and nowhere else.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SignInAnswer {
    pub request_id: String,
    /// `use_saved`, `provided`, `new_account`, `by_hand`, `provider`, `skip`.
    /// For `provider`, `login_id` carries the provider name (e.g. `Google`).
    pub choice: String,
    pub login_id: String,
    pub username: String,
    pub email: String,
    pub password: String,
    /// Remember the login in the saved sign-ins (the default).
    pub remember: Option<bool>,
}

/// What came of it, in words for the agent and for the conversation.
#[derive(Debug, Clone, Serialize)]
pub struct SignInReport {
    pub ok: bool,
    pub outcome: String,
    /// One plain sentence. Never contains a password.
    pub message: String,
    pub origin: String,
    pub who: Option<String>,
    pub saved: bool,
    pub url: String,
}

impl SignInReport {
    pub fn to_result(&self) -> ActionResult {
        let mut result = if self.ok { ActionResult::ok(self.message.clone()) } else { ActionResult::fail(self.message.clone()) };
        result.data = json!({
            "signed_in": self.ok,
            "outcome": self.outcome,
            "site": self.origin,
            "account": self.who,
            "saved_for_next_time": self.saved,
            "url": self.url,
            "note": "Passwords are handled by Teachflow and never shown to you."
        });
        result
    }
}

/// What the engine asks the user. The engine owns the waiting; this is the
/// data of the question.
pub fn request_for(
    id: &str,
    form: &AuthForm,
    url: &str,
    why: &str,
    saved: &[SignInView],
    can_sign_up: bool,
) -> SignInRequest {
    let site = site_name(&form.origin);
    let offers: Vec<SavedOffer> = saved
        .iter()
        .map(|s| SavedOffer { id: s.id.clone(), label: s.label.clone(), who: who_of(s), made_up: s.made_up, last_used: s.last_used })
        .collect();
    let can_use_saved = !offers.is_empty() && form.kind != AuthFormKind::SignUp;
    let can_type = !form.password_refs.is_empty() || !form.user_refs.is_empty() || !form.code_refs.is_empty() || !form.phone_refs.is_empty();
    let default_choice = if can_use_saved {
        "use_saved"
    } else if !form.captcha && can_type && form.kind != AuthFormKind::SignUp {
        "provided"
    } else if !form.captcha && can_sign_up && form.kind != AuthFormKind::Login {
        "new_account"
    } else {
        "by_hand"
    };
    let mut providers: Vec<String> = Vec::new();
    for button in &form.provider_buttons {
        if !providers.contains(&button.provider) {
            providers.push(button.provider.clone());
        }
    }
    SignInRequest {
        id: id.to_string(),
        origin: form.origin.clone(),
        site,
        tab_id: form.tab_id.clone(),
        kind: form.kind,
        why: why.to_string(),
        can_sign_up: can_sign_up && form.kind != AuthFormKind::Login && !form.captcha,
        can_type: can_type && form.kind != AuthFormKind::SignUp,
        can_use_saved,
        saved: offers,
        providers,
        default_choice: default_choice.to_string(),
        url: url.to_string(),
    }
}

pub fn who_of(sign_in: &SignInView) -> String {
    if !sign_in.email.is_empty() {
        sign_in.email.clone()
    } else if !sign_in.username.is_empty() {
        sign_in.username.clone()
    } else {
        sign_in.label.clone()
    }
}

/// Read the page again. Elements keep their ids while the page stays, and
/// `detect_auth_form` makes a new form of what is there now.
async fn look(computer: &Arc<dyn AgentComputer>, tab_id: &str) -> Option<Observation> {
    computer.observe(Some(tab_id), ObserveMode::Compact).await.ok()
}

fn form_of(observation: &Observation, tab_id: &str) -> Option<AuthForm> {
    observation
        .auth_form
        .clone()
        .or_else(|| teachflow_computer::perception::detect_auth_form(tab_id, &observation.url, &observation.elements, &observation.state))
}

/// Make sure the right form is on the page: a login form to sign in, a
/// sign-up form to make an account. Follows the link between the two.
async fn open_right_form(computer: &Arc<dyn AgentComputer>, tab_id: &str, sign_up: bool) -> Option<Observation> {
    let mut observation = look(computer, tab_id).await?;
    for _ in 0..2 {
        let form = form_of(&observation, tab_id)?;
        let right = if sign_up {
            !form.new_password_refs.is_empty() || form.kind == AuthFormKind::SignUp
        } else {
            !form.password_refs.is_empty() || form.kind == AuthFormKind::Login
        };
        if right {
            return Some(observation);
        }
        let link = if sign_up { form.signup_ref.clone() } else { form.login_ref.clone() };
        let Some(link) = link else { break };
        if computer.execute(&ComputerAction::Click { tab_id: tab_id.to_string(), ref_id: link }).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
        observation = look(computer, tab_id).await?;
    }
    Some(observation)
}

/// Fill the form and send it. Returns what the agent is told.
pub async fn fill_and_send(
    computer: &Arc<dyn AgentComputer>,
    observation: &Observation,
    form: &AuthForm,
    material: &SignInMaterial,
    sign_up: bool,
) -> SignInReport {
    let site = site_name(&form.origin);
    let plan = plan_sign_in(form, observation, material, sign_up);
    let says_email = |ref_id: &str| {
        observation
            .element(ref_id)
            .is_some_and(|e| e.input_type.as_deref() == Some("email") || e.identifier.as_deref() == Some("email"))
    };
    let who = form.user_refs.first().map(|r| text_for(&FieldFill::User, material, says_email(r))).unwrap_or(None);
    let hand = needs_hand(form, &plan);
    if let Some(why) = hand.filter(|_| plan.values().all(|f| matches!(f, FieldFill::Leave(_)))) {
        return SignInReport {
            ok: false,
            outcome: "needs_hand".into(),
            message: format!("{site} asks for {why}. The user has to sign in by hand."),
            origin: form.origin.clone(),
            who: None,
            saved: false,
            url: observation.url.clone(),
        };
    }
    if plan.is_empty() {
        return SignInReport {
            ok: false,
            outcome: "nothing_to_fill".into(),
            message: format!("The form on {site} does not look like one Teachflow can fill. The user has to sign in by hand."),
            origin: form.origin.clone(),
            who: None,
            saved: false,
            url: observation.url.clone(),
        };
    }
    for (ref_id, fill) in &plan {
        let secret = matches!(fill, FieldFill::Password);
        let text = text_for(fill, material, says_email(ref_id));
        if computer.type_secret(&form.tab_id, ref_id, text.as_deref().unwrap_or(""), secret).await.is_err() {
            return SignInReport {
                ok: false,
                outcome: "field_failed".into(),
                message: format!("A field of the form on {site} could not be filled. Look at the page again and try sign_in once more, or ask the user to sign in by hand."),
                origin: form.origin.clone(),
                who: None,
                saved: false,
                url: observation.url.clone(),
            };
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    // Send it with the form's own button, or with Enter in the last field.
    let before_url = observation.url.clone();
    let mut sent = false;
    if let Some(submit) = &form.submit_ref {
        sent = computer.submit_form(&form.tab_id, submit).await.is_ok();
    }
    if !sent {
        if let Some(last) = plan.keys().last() {
            let enter = ComputerAction::Press { tab_id: form.tab_id.clone(), key: "Enter".into() };
            let _ = computer.type_secret(&form.tab_id, last, "", false).await;
            sent = computer.execute(&enter).await.is_ok();
        }
    }
    if !sent {
        return SignInReport {
            ok: false,
            outcome: "not_sent".into(),
            message: format!("The form on {site} could not be sent. The user has to sign in by hand."),
            origin: form.origin.clone(),
            who: None,
            saved: false,
            url: observation.url.clone(),
        };
    }
    judge_after(computer, form, &before_url, &who, sign_up, false).await
}

/// Read the page after a sign-in and say whether it worked. A page that takes
/// its time is looked at a few times.
async fn judge_after(
    computer: &Arc<dyn AgentComputer>,
    form: &AuthForm,
    before_url: &str,
    who: &Option<String>,
    sign_up: bool,
    saved: bool,
) -> SignInReport {
    let site = site_name(&form.origin);
    let mut last: Option<(SignInOutcome, Observation)> = None;
    for pause in [600u64, 900, 1500] {
        tokio::time::sleep(Duration::from_millis(pause)).await;
        let Some(after) = look(computer, &form.tab_id).await else { break };
        let form_after = form_of(&after, &form.tab_id);
        let outcome = judge_sign_in(before_url, &after.url, form_after.as_ref(), &after.text_excerpt);
        let settled = outcome != SignInOutcome::Unclear;
        last = Some((outcome, after));
        if settled {
            break;
        }
    }
    let (outcome, after) = match last {
        Some(found) => found,
        None => {
            return SignInReport {
                ok: false,
                outcome: "unclear".into(),
                message: format!("{site} was sent the form, but the page could not be read afterwards. Look at the page to see whether it worked."),
                origin: form.origin.clone(),
                who: who.clone(),
                saved,
                url: before_url.to_string(),
            }
        }
    };
    let account = who.as_deref().map(|w| format!(" as {w}")).unwrap_or_default();
    let saved_note = if saved { " The login is saved for the next time." } else { "" };
    let (ok, name, message) = match (outcome, sign_up) {
        (SignInOutcome::SignedIn, false) => (true, "signed_in", format!("Signed in to {site}{account}.{saved_note} Go on with the task.")),
        (SignInOutcome::SignedIn, true) => (true, "account_made", format!("Made an account on {site}{account} and signed in to it.{saved_note} Go on with the task.")),
        (SignInOutcome::Refused, false) => (false, "refused", format!("{site} did not accept this login. Tell the user; they can give the right one in the sign-in card.")),
        (SignInOutcome::Refused, true) => (false, "refused", format!("{site} did not accept the new account (the address may be taken, or the site wants more). Tell the user.")),
        (SignInOutcome::NeedsYou, _) => (false, "needs_you", format!("{site} asks for one more step that only the user can do (a code, or a confirmation). Ask the user to finish it in the browser panel.")),
        (SignInOutcome::Unclear, false) => (false, "unclear", format!("The form was sent to {site}, and the page is not clearly signed in yet. Observe the page: if it asks for a code or shows a CAPTCHA, ask the user.")),
        (SignInOutcome::Unclear, true) => (false, "unclear", format!("The sign-up form was sent to {site}, and the page is not clearly signed in yet. Observe the page: it may want the e-mail address confirmed, which only the user can do.")),
    };
    SignInReport { ok, outcome: name.into(), message, origin: form.origin.clone(), who: who.clone(), saved, url: after.url }
}

/// Wait until the user is signed in by hand, or says so. `still_open` answers
/// false when the task was stopped; `said_done` answers true when the user
/// pressed "I am signed in".
pub async fn wait_for_hand_sign_in(
    computer: &Arc<dyn AgentComputer>,
    tab_id: &str,
    origin: &str,
    still_open: impl Fn() -> bool,
    said_done: impl Fn() -> bool,
) -> SignInReport {
    let site = site_name(origin);
    let started = Instant::now();
    let mut saw_form = true;
    let mut last_url = String::new();
    while started.elapsed() < HAND_LIMIT {
        if !still_open() {
            break;
        }
        if said_done() {
            let done = signed_in_now(computer, tab_id).await;
            return SignInReport {
                ok: done,
                outcome: if done { "signed_in_by_hand".into() } else { "still_asking".into() },
                message: if done {
                    format!("The user says they signed in to {site}, and the page no longer shows a login form. Go on with the task.")
                } else {
                    format!("{site} still shows a login form. The sign-in did not finish yet; ask the user with ask_user if it is still needed.")
                },
                origin: origin.to_string(),
                who: None,
                saved: false,
                url: last_url,
            };
        }
        if let Some(observation) = look(computer, tab_id).await {
            last_url = observation.url.clone();
            let form = form_of(&observation, tab_id);
            let lower = observation.url.to_lowercase();
            let on_auth_address = looks_like_login_url(&lower);
            match &form {
                Some(_) => saw_form = true,
                None if saw_form && !on_auth_address => {
                    // The login form is gone and the page left the login
                    // address: the user is in.
                    return SignInReport {
                        ok: true,
                        outcome: "signed_in_by_hand".into(),
                        message: format!("The user signed in to {site}. Go on with the task."),
                        origin: origin.to_string(),
                        who: None,
                        saved: false,
                        url: observation.url,
                    };
                }
                None => {
                    // A login page that has no form we can see (single sign-on).
                    let signed_out_words = ["sign in", "log in", "تسجيل الدخول"];
                    let head: String = observation.text_excerpt.chars().take(400).collect::<String>().to_lowercase();
                    let looks_like_login = signed_out_words.iter().any(|w| head.contains(w));
                    let moved_on = !same_site(origin, &origin_of(&observation.url));
                    if !on_auth_address && !looks_like_login && moved_on {
                        return SignInReport {
                            ok: true,
                            outcome: "signed_in_by_hand".into(),
                            message: format!("The page of {site} moved on to {} after the user signed in. Go on with the task.", observation.url),
                            origin: origin.to_string(),
                            who: None,
                            saved: false,
                            url: observation.url,
                        };
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }
    SignInReport {
        ok: false,
        outcome: "hand_not_done".into(),
        message: format!("The user did not finish signing in to {site}. Ask them whether to wait, or go on without."),
        origin: origin.to_string(),
        who: None,
        saved: false,
        url: last_url,
    }
}

/// Did the user finish signing in by hand? For the "I am signed in" button.
pub async fn signed_in_now(computer: &Arc<dyn AgentComputer>, tab_id: &str) -> bool {
    match look(computer, tab_id).await {
        Some(observation) => form_of(&observation, tab_id).is_none(),
        None => false,
    }
}

/// Something the agent should know about a login form, for its next turn.
pub fn note_for_agent(form: &AuthForm, saved: &[SignInView]) -> String {
    let site = site_name(&form.origin);
    let has = if saved.is_empty() {
        "No login for it is saved yet.".to_string()
    } else {
        format!("{} saved login(s) for it ({}).", saved.len(), saved.iter().map(who_of).collect::<Vec<_>>().join(", "))
    };
    let kind = match form.kind {
        AuthFormKind::Login => "a login form",
        AuthFormKind::SignUp => "a sign-up form",
        AuthFormKind::Either => "a login and sign-up form",
    };
    let providers = if form.provider_buttons.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = form
            .provider_buttons
            .iter()
            .map(|b| format!("Continue with {}", b.provider))
            .collect();
        format!(" The page also offers: {}.", names.join(", "))
    };
    format!("The page shows {kind} for {site}. {has} Use sign_in and Teachflow takes care of it.{providers}")
}

/// Is this control part of a login form? The agent may press it (the user
/// sees it); the fields of a login form are filled by Teachflow alone.
pub fn pressable_login_control(observation: &Observation, ref_id: &str) -> bool {
    let Some(element) = observation.element(ref_id) else { return false };
    let label = if element.label.trim().is_empty() { element.text.clone() } else { element.label.clone() };
    element.role != "textbox" && (is_auth_control(&label) || submits_a_login(element))
}

/// Fields of a login form that the agent must not type into itself.
pub fn login_field(observation: &Observation, ref_id: &str) -> bool {
    let Some(element) = observation.element(ref_id) else { return false };
    let in_form = observation.auth_form.as_ref().is_some_and(|f| {
        [&f.user_refs, &f.password_refs, &f.new_password_refs, &f.name_refs, &f.phone_refs, &f.code_refs]
            .iter()
            .any(|list| list.iter().any(|r| r == ref_id))
    });
    in_form || element.secret || element.input_type.as_deref() == Some("password")
}

/// The vault and what it is used for, as the engine holds it.
pub type SharedVault = Arc<std::sync::Mutex<Vault>>;

/// Saved sign-ins for a site, as the card and the agent's note show them.
pub fn saved_for(vault: &SharedVault, origin: &str) -> Vec<SignInView> {
    vault.lock().unwrap_or_else(|p| p.into_inner()).for_site(origin).iter().map(SignIn::view).collect()
}

/// Click a "Continue with X" button for the user, handing them to that
/// provider's sign-in page. The next sign-in question (for the provider's
/// own page) follows by itself, with saved logins when there are any.
pub async fn click_provider(
    computer: &Arc<dyn AgentComputer>,
    tab_id: &str,
    provider: &str,
) -> SignInReport {
    let fail = |outcome: &str, message: String, origin: String, url: String| SignInReport {
        ok: false,
        outcome: outcome.into(),
        message,
        origin,
        who: None,
        saved: false,
        url,
    };
    let Some(observation) = look(computer, tab_id).await else {
        return fail("no_page", "The page could not be read.".into(), String::new(), String::new());
    };
    let origin = origin_of(&observation.url);
    let site = site_name(&origin);
    let target = form_of(&observation, tab_id).and_then(|form| {
        form.provider_buttons
            .iter()
            .find(|b| b.provider.eq_ignore_ascii_case(provider))
            .map(|b| b.ref_id.clone())
    });
    let Some(ref_id) = target else {
        return fail(
            "provider_not_found",
            format!("The Continue with {provider} button is not on the {site} page any more. Look at the page and try again."),
            origin,
            observation.url.clone(),
        );
    };
    let click = ComputerAction::Click {
        tab_id: tab_id.to_string(),
        ref_id,
    };
    if computer.execute(&click).await.is_err() {
        return fail(
            "provider_failed",
            format!("Teachflow could not press Continue with {provider} on {site}. The user can press it in the browser panel."),
            origin,
            observation.url.clone(),
        );
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let url = look(computer, tab_id).await.map(|o| o.url).unwrap_or_default();
    SignInReport {
        ok: true,
        outcome: "provider_handoff".into(),
        message: format!(
            "Teachflow pressed Continue with {provider} on {site}. Sign in on the {provider} page that opened (a saved {provider} login fills automatically when there is one); Teachflow continues when the browser comes back."
        ),
        origin,
        who: None,
        saved: false,
        url,
    }
}

/// Do what the user chose in the card.
pub async fn carry_out(
    vault: &SharedVault,
    computer: &Arc<dyn AgentComputer>,
    tab_id: &str,
    url: &str,
    answer: &SignInAnswer,
    can_make_accounts: bool,
) -> SignInReport {
    let site = site_name(&origin_of(url));
    let origin = origin_of(url);
    let report = |ok: bool, outcome: &str, message: String, who: Option<String>, saved: bool| SignInReport {
        ok,
        outcome: outcome.into(),
        message,
        origin: origin.clone(),
        who,
        saved,
        url: url.to_string(),
    };
    match answer.choice.as_str() {
        "skip" => report(
            false,
            "skipped",
            format!("The user chose not to sign in to {site}. Go on without an account if the task allows it, or say what cannot be done."),
            None,
            false,
        ),
        "provider" => click_provider(computer, tab_id, &answer.login_id).await,
        "by_hand" => wait_for_hand_sign_in(computer, tab_id, &origin, || true, || false).await,
        "use_saved" => {
            let saved: Vec<SignIn> = {
                let vault = vault.lock().unwrap_or_else(|p| p.into_inner());
                if answer.login_id.is_empty() {
                    vault.for_site(&origin)
                } else {
                    vault.get(&answer.login_id).map(|s| vec![s]).unwrap_or_default()
                }
            };
            let Some(sign_in) = saved.into_iter().next() else {
                return report(false, "no_saved", format!("There is no saved login for {site} any more. Ask the user."), None, false);
            };
            let Some(observation) = open_right_form(computer, tab_id, false).await else {
                return report(false, "no_page", "The page could not be read.".into(), None, false);
            };
            let Some(form) = form_of(&observation, tab_id) else {
                return if !looks_like_login_url(&observation.url.to_lowercase()) {
                    SignInReport { ok: true, outcome: "already_signed_in".into(), message: format!("The browser is signed in to {site} already."), origin, who: Some(sign_in.who()), saved: true, url: observation.url }
                } else {
                    report(false, "no_form", format!("There is no login form on {site} any more."), None, false)
                };
            };
            let outcome = fill_and_send(computer, &observation, &form, &sign_in.material(), false).await;
            if outcome.ok {
                vault.lock().unwrap_or_else(|p| p.into_inner()).touch(&sign_in.id);
            }
            SignInReport { saved: true, ..outcome }
        }
        "provided" => {
            if answer.password.is_empty() || (answer.username.trim().is_empty() && answer.email.trim().is_empty()) {
                return report(false, "incomplete", "The login that was typed is not complete.".into(), None, false);
            }
            let remember = answer.remember.unwrap_or(true);
            let (sign_in, saved) = {
                let vault = vault.lock().unwrap_or_else(|p| p.into_inner());
                let new = NewSignIn {
                    origin: origin.clone(),
                    username: answer.username.trim().to_string(),
                    email: answer.email.trim().to_string(),
                    password: answer.password.clone(),
                    first_name: String::new(),
                    last_name: String::new(),
                    label: String::new(),
                };
                match (remember, vault.add(new)) {
                    (true, Ok(view)) => match vault.get(&view.id) {
                        Some(full) => (full, true),
                        None => (unsaved(&origin, answer), false),
                    },
                    (true, Err(problem)) => {
                        tracing::warn!("the login was not saved: {problem}");
                        (unsaved(&origin, answer), false)
                    }
                    (false, _) => (unsaved(&origin, answer), false),
                }
            };
            let Some(observation) = open_right_form(computer, tab_id, false).await else {
                return report(false, "no_page", "The page could not be read.".into(), None, saved);
            };
            let Some(form) = form_of(&observation, tab_id) else {
                return report(false, "no_form", format!("There is no login form on {site} any more."), Some(sign_in.who()), saved);
            };
            let outcome = fill_and_send(computer, &observation, &form, &sign_in.material(), false).await;
            // A login that the site refused is not kept.
            if outcome.outcome == "refused" && saved {
                vault.lock().unwrap_or_else(|p| p.into_inner()).remove(&sign_in.id);
            }
            SignInReport { saved, ..outcome }
        }
        "new_account" => {
            if !can_make_accounts {
                return report(
                    false,
                    "not_allowed",
                    "Making new accounts is turned off in the settings. The user can sign in by hand.".into(),
                    None,
                    false,
                );
            }
            let email = answer.email.trim().to_string();
            let sign_in = {
                let vault = vault.lock().unwrap_or_else(|p| p.into_inner());
                match vault.make_up(&origin, &email) {
                    Ok(sign_in) => sign_in,
                    Err(problem) => return report(false, "not_saved", problem, None, false),
                }
            };
            let Some(observation) = open_right_form(computer, tab_id, true).await else {
                return report(false, "no_page", "The page could not be read.".into(), None, true);
            };
            let Some(mut form) = form_of(&observation, tab_id) else {
                return report(false, "no_form", format!("There is no sign-up form on {site} any more."), Some(sign_in.who()), true);
            };
            form.origin = origin.clone();
            if form.password_refs.is_empty() && form.new_password_refs.is_empty() {
                // A sign-up in several steps that has not reached the password.
                return report(
                    false,
                    "several_steps",
                    format!("Signing up on {site} takes several steps that Teachflow cannot follow alone. The new login is saved ({}); ask the user to finish the sign-up by hand.", sign_in.username),
                    Some(sign_in.who()),
                    true,
                );
            }
            let outcome = fill_and_send(computer, &observation, &form, &sign_in.material(), true).await;
            if outcome.outcome == "refused" {
                // The user may want to see why; the login stays in the vault.
                return SignInReport { saved: true, ..outcome };
            }
            SignInReport { saved: true, ..outcome }
        }
        other => report(false, "unknown_choice", format!("'{other}' is not a way to sign in."), None, false),
    }
}

fn unsaved(origin: &str, answer: &SignInAnswer) -> SignIn {
    SignIn {
        id: String::new(),
        origin: origin.to_string(),
        label: String::new(),
        username: answer.username.trim().to_string(),
        email: answer.email.trim().to_string(),
        password: answer.password.clone(),
        first_name: String::new(),
        last_name: String::new(),
        made_up: false,
        created_at: chrono::Utc::now(),
        last_used: None,
    }
}

/// The first saved sign-in of a site, for a form that Teachflow may fill
/// without asking (the user allowed sign-ins without questions).
pub fn first_saved(vault: &SharedVault, origin: &str) -> Option<SignIn> {
    vault.lock().unwrap_or_else(|p| p.into_inner()).for_site(origin).into_iter().next()
}

/// The words for the card when the page itself asks the user to do something.
pub fn hand_reason(observation: &Observation, form: &AuthForm) -> Option<&'static str> {
    if form.captcha || observation.state.auth_challenge {
        return Some("the site shows a CAPTCHA");
    }
    if !form.code_refs.is_empty() || (form.password_refs.is_empty() && form.new_password_refs.is_empty()) {
        return Some("the site asks for a code or signs in in a way of its own");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(kind: AuthFormKind) -> AuthForm {
        AuthForm {
            tab_id: "t".into(),
            origin: "https://shop.example".into(),
            kind,
            user_refs: vec!["e1".into()],
            password_refs: vec!["e2".into()],
            new_password_refs: vec![],
            name_refs: vec![],
            phone_refs: vec![],
            code_refs: vec![],
            submit_ref: Some("e3".into()),
            signup_ref: Some("e4".into()),
            login_ref: None,
            captcha: false,
            provider_buttons: Vec::new(),
        }
    }

    #[test]
    fn the_card_offers_what_fits_the_page() {
        let saved = vec![SignInView {
            id: "li-1".into(),
            origin: "https://shop.example".into(),
            label: "Sara".into(),
            username: String::new(),
            email: "sara@mail.com".into(),
            made_up: false,
            created_at: chrono::Utc::now(),
            last_used: None,
        }];
        let login = request_for("q1", &form(AuthFormKind::Login), "https://shop.example/login", "to place the order", &saved, true);
        assert!(login.can_use_saved && login.can_type && !login.can_sign_up);
        assert_eq!(login.default_choice, "use_saved");
        assert_eq!(login.saved[0].who, "sara@mail.com");
        let fresh = request_for("q2", &form(AuthFormKind::Either), "https://shop.example/", "", &[], true);
        assert_eq!(fresh.default_choice, "provided");
        assert!(fresh.can_sign_up && !fresh.can_use_saved);
        let sign_up = request_for("q3", &form(AuthFormKind::SignUp), "https://shop.example/join", "", &saved, true);
        assert!(!sign_up.can_use_saved && !sign_up.can_type && sign_up.can_sign_up);
        let mut locked = form(AuthFormKind::Login);
        locked.captcha = true;
        let captcha = request_for("q4", &locked, "https://shop.example/login", "", &[], true);
        assert_eq!(captcha.default_choice, "by_hand");
    }

    #[test]
    fn a_report_for_the_agent_never_holds_a_password() {
        let report = SignInReport {
            ok: true,
            outcome: "signed_in".into(),
            message: "Signed in to shop.example as sara@mail.com. The login is saved for the next time. Go on with the task.".into(),
            origin: "https://shop.example".into(),
            who: Some("sara@mail.com".into()),
            saved: true,
            url: "https://shop.example/account".into(),
        };
        let result = report.to_result();
        assert!(result.ok);
        assert_eq!(result.data["signed_in"], true);
        assert_eq!(result.data["account"], "sara@mail.com");
    }
}
