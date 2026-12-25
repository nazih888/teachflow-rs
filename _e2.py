import sys
sys.path.insert(0, '/tmp/tf')
from e import edit

E = 'crates/teachflow-app/src/engine.rs'

METHODS = r'''
    // -- Signing in to a site ----------------------------------------------

    /// The dashboard lends the saved sign-ins.
    pub fn set_vault(&mut self, vault: crate::signin::SharedVault) {
        self.vault = Some(vault);
    }

    /// The user answered the sign-in card.
    pub fn answer_sign_in(&self, answer: SignInAnswer) -> Result<(), String> {
        let pending = self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(pending) = pending else {
            return Err("no site is waiting for a sign-in answer".to_string());
        };
        if !answer.request_id.is_empty() && answer.request_id != pending.id {
            return Err("this sign-in question was already answered".to_string());
        }
        *self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(answer);
        Ok(())
    }

    /// The user answered the card about the computer.
    pub fn answer_computer(&self, request_id: &str, answer: ComputerAnswer) -> Result<(), String> {
        let pending = self.computer_request.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(pending) = pending else {
            return Err("Teachflow is not asking for the computer now".to_string());
        };
        if !request_id.is_empty() && request_id != pending.id {
            return Err("this question was already answered".to_string());
        }
        *self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(answer);
        Ok(())
    }

    /// The user looked at the notice (a page that did not load, a program).
    pub fn clear_notice(&self) {
        self.notice.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// A page that did not load, or a program that was started, is worth a
    /// line in the browser panel.
    fn note_page_notice(&self, action: &ComputerAction, result: &ActionResult) {
        let data = &result.data;
        let notice = match action {
            ComputerAction::OpenTab { .. } | ComputerAction::Navigate { .. } => {
                let details = data.get("details").and_then(|v| v.as_str()).unwrap_or("");
                let address = data
                    .get("url")
                    .and_then(|v| v.as_str())
                    .filter(|u| !u.is_empty())
                    .or_else(|| data.get("requested_url").and_then(|v| v.as_str()))
                    .unwrap_or("");
                let title = data.get("title").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(said) = details.strip_prefix("; the page says: ") {
                    Some(json!({ "kind": "problem", "text": said.trim_matches('"'), "url": address }))
                } else if details.starts_with("; the page is empty") {
                    Some(json!({ "kind": "empty", "text": "", "url": address, "title": title }))
                } else if details.starts_with("; the page is still loading") {
                    Some(json!({ "kind": "loading", "text": "", "url": address, "title": title }))
                } else {
                    self.notice.lock().unwrap_or_else(|p| p.into_inner()).take();
                    None
                }
            }
            ComputerAction::LaunchApp { command, .. } => {
                let on_screen = data.get("on_screen").and_then(|v| v.as_bool()).unwrap_or(false);
                let program = data
                    .get("program")
                    .and_then(|v| v.as_str())
                    .and_then(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()))
                    .unwrap_or_else(|| command.clone());
                Some(json!({ "kind": "program", "text": program, "on_screen": on_screen }))
            }
            _ => None,
        };
        if let Some(notice) = notice {
            *self.notice.lock().unwrap_or_else(|p| p.into_inner()) = Some(notice);
            self.emit("notice", None);
        }
    }

    /// Typing into a login form is Teachflow's job, not the agent's.
    fn login_form_refusal(&self, action: &ComputerAction, world: &WorldState) -> Option<String> {
        let (tab_id, ref_id) = match action {
            ComputerAction::TypeText { tab_id, ref_id, .. } => (tab_id, ref_id),
            _ => return None,
        };
        let seen = world.last_observation.as_ref()?;
        if &seen.tab_id != tab_id {
            return None;
        }
        if signin::login_field(seen, ref_id) {
            return Some(
                "This is a field of a login form, or a secret one. Use sign_in: Teachflow asks the user once and fills it in, and never shows you what was typed."
                    .to_string(),
            );
        }
        None
    }

    fn stop_sign_in_wait(&self) {
        self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = EnginePhase::Running;
        });
        self.emit("sign_in", None);
    }

    /// Ask the sign-in card and wait for it. `None`: the user pressed stop.
    async fn ask_sign_in_card(
        &self,
        request: signin::SignInRequest,
        nonce: &str,
    ) -> Option<SignInAnswer> {
        let prompt = UserPrompt::new(
            format!("Sign in to {} — choose how, or sign in by hand in the browser panel.", request.site),
            "sign_in",
        );
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(nonce.to_string());
            c.prompt_answer = None;
        }
        self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        *self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(request);
        self.with_state(|s| {
            s.pending_prompt = Some(prompt);
            s.turn_nonce = Some(nonce.to_string());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.emit("sign_in", None);
        loop {
            if self.stop_requested() {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                c.prompt_answer = None;
                drop(c);
                self.stop_sign_in_wait();
                return None;
            }
            let typed = self.control.lock().unwrap_or_else(|p| p.into_inner()).prompt_answer.take();
            let chosen = self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
            let answer = match (chosen, typed) {
                (Some(answer), _) => Some(answer),
                (None, Some(words)) => {
                    // The user wrote into the message box instead.
                    let lower = words.to_lowercase();
                    let choice = if ["skip", "without", "لا", "تخط"].iter().any(|w| lower.contains(w)) {
                        "skip"
                    } else if ["done", "signed in", "تم", "دخلت"].iter().any(|w| lower.contains(w)) {
                        "by_hand_done"
                    } else if ["new account", "sign up", "جديد"].iter().any(|w| lower.contains(w)) {
                        "new_account"
                    } else {
                        "by_hand"
                    };
                    Some(SignInAnswer { choice: choice.into(), ..Default::default() })
                }
                (None, None) => None,
            };
            if let Some(answer) = answer {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                drop(c);
                self.stop_sign_in_wait();
                return Some(answer);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// Sign in to what the active tab shows: the saved login without a
    /// question when the user allowed that, otherwise the sign-in card. The
    /// result goes to the agent as a note. `None`: stopped.
    async fn sign_in_step(
        &self,
        world: &mut WorldState,
        tab_hint: Option<String>,
        cycle: u32,
        why: &str,
        from_blocker: bool,
        notes: &mut Vec<String>,
    ) -> Option<()> {
        let refresh = |notes: &mut Vec<String>, reason: &str| {
            world::mark_observations_stale(world, reason);
            if let Ok(tabs) = self.computer.list_tabs().await {
                sync_tabs(world, &tabs, &self.options, false);
            }
            if let Some(tab) = world.active_or_first_tab() {
                let mut scratch = Vec::new();
                if let Ok(obs) = self.observe_tab(world, &tab, cycle, &mut scratch).await {
                    notes.push(format!(
                        "The page is now {} — \\"{}\\".",
                        obs.url,
                        truncate_chars(&obs.title, 80)
                    ));
                }
            }
        };
        let Some(tab_id) = tab_hint.or_else(|| world.active_or_first_tab()) else {
            notes.push("A sign-in was needed, but no page is open. Open the page with open_tab, then sign in.".to_string());
            return Some(());
        };
        let seen = match self.computer.observe(Some(&tab_id), ObserveMode::Compact).await {
            Ok(seen) => seen,
            Err(e) => {
                notes.push(format!("The page could not be read for the sign-in: {e}"));
                return Some(());
            }
        };
        if !seen.url.starts_with("http") {
            notes.push("The open page is not a website, so there is nothing to sign in to.".to_string());
            return Some(());
        }
        let origin = origin_of(&seen.url);
        let site = desktop::site_name(&origin);
        let form = seen.auth_form.clone().or_else(|| {
            teachflow_computer::perception::detect_auth_form(&tab_id, &seen.url, &seen.elements, &seen.state)
        });
        let sign_up = form.as_ref().is_some_and(|f| f.kind == AuthFormKind::SignUp);
        let saved = match &self.vault {
            Some(vault) => signin::saved_for(vault, &origin),
            None => Vec::new(),
        };
        let mut report: Option<SignInReport> = None;
        if let (Some(form), Some(vault)) = (&form, &self.vault) {
            if signin::hand_reason(&seen, form).is_none() && !sign_up {
                // Agreed earlier, in this task, to use this saved login?
                let plan = world.permissions.sign_in_for(&origin).cloned();
                let wanted = plan.as_ref().and_then(|p| p.login_id.clone());
                let sign_in = match wanted {
                    Some(id) => vault.lock().unwrap_or_else(|p| p.into_inner()).get(&id),
                    None if plan.is_some() => signin::first_saved(vault, &origin),
                    None if self.options.allow_sign_in && world.permissions.approval_mode == ApprovalMode::Automatic => {
                        saved.first().and_then(|s| vault.lock().unwrap_or_else(|p| p.into_inner()).get(&s.id))
                    }
                    None => None,
                };
                if let Some(sign_in) = sign_in {
                    if !sign_in.password.is_empty() {
                        self.push_timeline(
                            cycle,
                            "sign_in",
                            format!("Signing in to {site}"),
                            format!("With the saved login of {}.", sign_in.who()),
                            json!({ "origin": origin, "saved": true }),
                        );
                        report = Some(signin::fill_and_send(&self.computer, &seen, form, &sign_in.material(), false).await);
                        if report.as_ref().is_some_and(|r| r.ok) {
                            vault.lock().unwrap_or_else(|p| p.into_inner()).touch(&sign_in.id);
                        }
                    }
                }
            }
        }
        if report.is_none() {
            let asked_in_words = !from_blocker
                && (why.to_lowercase().contains("sign up") || why.to_lowercase().contains("new account"));
            let kind = match (&form, sign_up || asked_in_words) {
                (Some(f), true) if f.kind == AuthFormKind::Login && f.signup_ref.is_some() => AuthFormKind::Either,
                (Some(f), _) => f.kind,
                (None, true) => AuthFormKind::SignUp,
                (None, false) => AuthFormKind::Either,
            };
            let shown_form = form.clone().unwrap_or_else(|| AuthForm {
                tab_id: tab_id.clone(),
                origin: origin.clone(),
                kind,
                user_refs: Vec::new(),
                password_refs: Vec::new(),
                new_password_refs: Vec::new(),
                name_refs: Vec::new(),
                phone_refs: Vec::new(),
                code_refs: Vec::new(),
                submit_ref: None,
                signup_ref: None,
                login_ref: None,
                captcha: seen.state.auth_challenge,
            });
            let request = signin::request_for(
                &format!("si-{}", short_id()),
                &shown_form,
                &seen.url,
                why,
                &saved,
                self.options.allow_sign_up && self.vault.is_some(),
            );
            self.push_timeline(
                cycle,
                "sign_in_requested",
                format!("{site} asks for a sign-in"),
                format!(
                    "Ways offered: {}{}.",
                    if request.can_use_saved { "saved login, " } else { "" },
                    if request.can_type { "type it once, " } else { "" }
                ),
                json!({ "origin": origin, "kind": request.kind }),
            );
            // The user has to see the page to sign in on it.
            let _ = self.computer.bring_to_front_hint(&tab_id).await;
            let nonce = self.new_turn_nonce();
            let answer = self.ask_sign_in_card(request, &nonce).await?;
            if answer.choice == "by_hand_done" {
                let done = signin::signed_in_now(&self.computer, &tab_id).await;
                report = Some(SignInReport {
                    ok: done,
                    outcome: if done { "signed_in_by_hand".into() } else { "still_asking".into() },
                    message: if done {
                        format!("The user says they signed in to {site}, and the page no longer shows a login form. Go on with the task.")
                    } else {
                        format!("{site} still shows a login form. The sign-in did not finish yet; ask the user again with ask_user if it is still needed.")
                    },
                    origin: origin.clone(),
                    who: None,
                    saved: false,
                    url: seen.url.clone(),
                });
            } else if answer.choice == "by_hand" {
                self.push_timeline(
                    cycle,
                    "sign_in_by_hand",
                    format!("The user signs in to {site}"),
                    "In the browser panel. The task goes on when the page lets it.".to_string(),
                    json!({ "origin": origin }),
                );
                let still_open = || !self.stop_requested();
                report = Some(signin::wait_for_hand_sign_in(&self.computer, &tab_id, &origin, still_open).await);
                if self.stop_requested() {
                    return None;
                }
            } else if answer.choice == "skip" {
                report = Some(SignInReport {
                    ok: false,
                    outcome: "skipped".into(),
                    message: format!("The user chose not to sign in to {site}. Go on without an account if the task allows it, or say what cannot be done."),
                    origin: origin.clone(),
                    who: None,
                    saved: false,
                    url: seen.url.clone(),
                });
            } else if let Some(vault) = &self.vault {
                report = Some(
                    signin::carry_out(vault, &self.computer, &tab_id, &seen.url, &answer, self.options.allow_sign_up).await,
                );
                if self.stop_requested() {
                    return None;
                }
            } else {
                report = Some(SignInReport {
                    ok: false,
                    outcome: "no_vault".into(),
                    message: "Saved sign-ins are not available in this run. The user can sign in by hand.".into(),
                    origin: origin.clone(),
                    who: None,
                    saved: false,
                    url: seen.url.clone(),
                });
            }
            // What the user agreed to holds for this site for the rest of the task.
            if let Some(done) = &report {
                let choice = match answer.choice.as_str() {
                    "use_saved" => SignInChoice::UseSaved,
                    "provided" => SignInChoice::Provided,
                    "new_account" => SignInChoice::NewAccount,
                    "by_hand" | "by_hand_done" => SignInChoice::ByHand,
                    _ => SignInChoice::Skip,
                };
                if done.ok || choice == SignInChoice::Skip {
                    if choice != SignInChoice::ByHand {
                        world.permissions.sign_in_grants.retain(|p| !desktop::same_site(&p.origin, &origin));
                        world.permissions.sign_in_grants.push(SignInPlan {
                            origin: origin.clone(),
                            choice,
                            login_id: Some(answer.login_id.clone()).filter(|id| !id.is_empty()).or_else(|| {
                                report.as_ref().and_then(|r| r.who.clone()).and(None)
                            }),
                            label: done.who.clone().unwrap_or_default(),
                        });
                    }
                    if choice == SignInChoice::NewAccount && !world.permissions.sign_up_grants.contains(&origin) {
                        world.permissions.sign_up_grants.push(origin.clone());
                    }
                }
            }
        }
        let Some(report) = report else { return None };
        if report.ok {
            world::authorize_origin(world, &tab_id, &seen.url);
            if let Some(id) = &report.who {
                world.add_evidence(Evidence::new(
                    format!("Signed in to {} as {id}", desktop::site_name(&report.origin)),
                    "sign-in card",
                    true,
                ));
            }
        }
        self.push_timeline(
            cycle,
            if report.ok { "signed_in" } else { "sign_in_failed" },
            if report.ok { format!("Signed in to {site}") } else { format!("Not signed in to {site}") },
            report.message.clone(),
            json!({ "origin": report.origin, "outcome": report.outcome, "account": report.who, "saved": report.saved }),
        );
        notes.push(format!("SIGN-IN RESULT: {}", report.message));
        if !from_blocker && report.outcome == "skipped" {
            world.push_feedback(format!("The user chose not to sign in to {site}."));
        }
        refresh(notes, "a sign-in was handled");
        Some(())
    }

    /// The agent asked for `sign_in` or `sign_up`.
    async fn sign_in_action(
        &self,
        world: &mut WorldState,
        tab_hint: Option<String>,
        cycle: u32,
        why: &str,
        sign_up: bool,
        notes: &mut Vec<String>,
    ) -> SignInOutcomeOfAction {
        let Some(tab_id) = tab_hint.clone().or_else(|| world.active_or_first_tab()) else {
            return SignInOutcomeOfAction::Report(SignInReport {
                ok: false,
                outcome: "no_tab".into(),
                message: "No page is open to sign in to. Open the site with open_tab first.".into(),
                origin: String::new(),
                who: None,
                saved: false,
                url: String::new(),
            });
        };
        if !world.is_authorized_tab(&tab_id) {
            return SignInOutcomeOfAction::Report(SignInReport {
                ok: false,
                outcome: "tab_not_allowed".into(),
                message: "This page is not yours to use (it belongs to the AI chat, or was not opened for this task). Open the site in a new tab with open_tab.".into(),
                origin: String::new(),
                who: None,
                saved: false,
                url: String::new(),
            });
        }
        let url = world
            .environment
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let site_here = desktop::site_name(&origin_of(&url));
        let mentions_sign_up = {
            let lower = why.to_lowercase();
            ["sign up", "signup", "new account", "register", "create an account", "create account", "أنشئ حساب", "حساب جديد"]
                .iter()
                .any(|w| lower.contains(w))
        };
        // The agent is on the right site, but on a page that has no form:
        // say so, and read the page again.
        if !sign_up && !mentions_sign_up {
            if let Some(seen) = world.last_observation.as_ref().filter(|o| o.tab_id == tab_id) {
                let has_form = seen.auth_form.is_some()
                    || teachflow_computer::perception::detect_auth_form(&tab_id, &seen.url, &seen.elements, &seen.state).is_some();
                if !has_form && !seen.state.auth_challenge && !desktop::looks_like_login_url(&seen.url.to_lowercase()) {
                    return SignInOutcomeOfAction::Report(SignInReport {
                        ok: false,
                        outcome: "no_form".into(),
                        message: format!(
                            "The page that was looked at last ({}) has no login form. The browser may be signed in to {site_here} already: go on, or observe the page first and call sign_in again if it shows a login form.",
                            seen.url
                        ),
                        origin: origin_of(&seen.url),
                        who: None,
                        saved: false,
                        url: seen.url.clone(),
                    });
                }
            }
        }
        if world.last_observation.as_ref().is_none_or(|o| o.tab_id != tab_id) {
            // The page was not looked at lately: look, then let the agent decide.
            let mut scratch = Vec::new();
            if self.observe_tab(world, &tab_id, cycle, &mut scratch).await.is_ok() {
                notes.push("The page was read again. If it shows a login form, call sign_in now.".to_string());
                return SignInOutcomeOfAction::Refresh;
            }
        }
        let words = if why.trim().is_empty() {
            "Sign in to go on with the task".to_string()
        } else if sign_up {
            format!("Make an account to go on: {}", why.trim())
        } else {
            why.trim().to_string()
        };
        if self.sign_in_step(world, Some(tab_id), cycle, &words, false, notes).await.is_none() {
            return SignInOutcomeOfAction::Stopped;
        }
        let latest = notes.iter().rev().find_map(|n| n.strip_prefix("SIGN-IN RESULT: ")).map(str::to_string);
        let url_now = world
            .environment
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let origin = origin_of(&url_now);
        let ok = latest
            .as_deref()
            .is_some_and(|m| m.starts_with("Signed in to") || m.starts_with("Made an account") || m.contains("signed in"));
        SignInOutcomeOfAction::Report(SignInReport {
            ok,
            outcome: if ok { "signed_in".into() } else { "not_signed_in".into() },
            message: latest.unwrap_or_else(|| "The sign-in was handled.".to_string()),
            origin,
            who: None,
            saved: false,
            url: url_now,
        })
    }

    // -- The computer itself -----------------------------------------------

    /// Ask the user whether the agent may use the computer. Returns false
    /// when they said no.
    async fn ask_for_computer(
        &self,
        world: &mut WorldState,
        why: &str,
        cycle: u32,
        notes: &mut Vec<String>,
    ) -> Option<bool> {
        let request = ComputerRequest {
            id: format!("cp-{}", short_id()),
            why: why.to_string(),
            goal: world.goal.clone(),
            workspace: self.files.workspace().display().to_string(),
            screen: self.computer.screen().map(|s| s.support()).unwrap_or(ScreenSupport {
                available: false,
                missing: vec!["the computer adapter of this run".into()],
                reason: Some("this run has no screen".into()),
            }),
            home: self.options.home.as_ref().map(|h| h.display().to_string()),
        };
        let prompt = UserPrompt::new(
            "This task needs the computer itself: files outside the project folder, programs and the screen. Allow it?",
            "computer_access",
        );
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(prompt.id.clone());
            c.prompt_answer = None;
        }
        self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        *self.computer_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(request);
        self.with_state(|s| {
            s.pending_prompt = Some(prompt.clone());
            s.turn_nonce = Some(prompt.id.clone());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.push_timeline(
            cycle,
            "computer_requested",
            "Asking for the computer",
            why.to_string(),
            json!({ "workspace": self.files.workspace().display().to_string() }),
        );
        self.emit("computer_request", None);
        let mut typed: Option<String> = None;
        let answer = loop {
            if self.stop_requested() {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                c.prompt_answer = None;
                drop(c);
                self.end_computer_wait();
                return None;
            }
            let chosen = self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
            let words = self.control.lock().unwrap_or_else(|p| p.into_inner()).prompt_answer.take();
            if let Some(chosen) = chosen {
                break chosen;
            }
            if let Some(words) = words {
                typed = Some(words);
                break if said_no(typed.as_deref().unwrap_or("")) { ComputerAnswer::Deny } else { ComputerAnswer::Allow };
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        };
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = None;
            c.prompt_nonce = None;
        }
        self.end_computer_wait();
        let note = typed.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let allowed = answer != ComputerAnswer::Deny;
        if allowed {
            match answer {
                ComputerAnswer::Allow => {
                    world.permissions.computer_granted = true;
                    world.permissions.allow_outside_workspace = true;
                    self.computer.set_allow_outside(true);
                    // The folders the agent may look into, as they really are.
                    for folder in [self.options.home.clone(), std::env::var_os("HOME").map(PathBuf::from)].into_iter().flatten() {
                        let real = std::fs::canonicalize(&folder).unwrap_or(folder);
                        if !world.permissions.private_paths.contains(&real) {
                            world.permissions.private_paths.push(real);
                        }
                        if !world.permissions.private_paths.iter().any(|p| p == &folder) {
                            world.permissions.private_paths.push(folder);
                        }
                    }
                }
                _ => {
                    // Once: for the step that is asked about, not for the task.
                    world.permissions.computer_granted = false;
                    world.permissions.allow_outside_workspace = true;
                    self.computer.set_allow_outside(true);
                }
            }
            if let Some(tool) = world.last_action_for_grant.clone() {
                if !world.permissions.desktop_grants.contains(&tool) {
                    world.permissions.desktop_grants.push(tool);
                }
            }
        } else {
            world.permissions.allow_outside_workspace = self.options.allow_outside_workspace;
            self.computer.set_allow_outside(self.options.allow_outside_workspace);
        }
        if let Some(words) = &note {
            world.push_feedback(format!("The user said about using the computer: {words}"));
        }
        let (title, detail) = match answer {
            ComputerAnswer::Allow => (
                "Computer access allowed",
                "The agent may use files outside the project, programs and the screen for this task.".to_string(),
            ),
            ComputerAnswer::Once => (
                "Computer access allowed once",
                "For this step only. The agent is asked again the next time.".to_string(),
            ),
            ComputerAnswer::Deny => (
                "Computer access denied",
                "The work stays inside the project folder.".to_string(),
            ),
        };
        self.push_timeline(
            cycle,
            if allowed { "computer_granted" } else { "computer_denied" },
            title,
            detail,
            json!({ "answer": answer, "note": note }),
        );
        notes.push(match answer {
            ComputerAnswer::Allow => "The user allowed the computer for this task: folders anywhere, programs and the screen. Say in your final message what was done on the computer.".to_string(),
            ComputerAnswer::Once => "The user allowed the computer for this one step. Do it now; for the next one, set needs_computer again.".to_string(),
            ComputerAnswer::Deny => "The user said no to using the computer. Keep the work inside the project folder and say what could not be done without it.".to_string(),
        });
        if allowed {
            if let Some(screen) = self.computer.screen() {
                let support = screen.support();
                if !support.available {
                    notes.push(format!(
                        "The screen cannot be used on this computer: {}. Programs without a window and files still work.",
                        support.reason.clone().unwrap_or_else(|| "something is missing".into())
                    ));
                }
            }
        }
        Some(allowed)
    }

    fn end_computer_wait(&self) {
        self.computer_request.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = EnginePhase::Running;
        });
        self.emit("computer_answered", None);
    }

    /// A desktop step that waited for "once" is granted for this one step.
    pub fn last_action_grant(&self, world: &mut WorldState, action: &ComputerAction) {
        if let Some(tool) = permissions::desktop_tool(action) {
            world.last_action_for_grant = Some(tool);
        } else {
            world.last_action_for_grant = None;
        }
    }
'''

edit(E, [
    ('    // -- Live controls ------------------------------------------------------\n',
     METHODS + '\n    // -- Live controls ------------------------------------------------------\n'),
])
print('ok')
