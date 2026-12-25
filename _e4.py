import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

apply('crates/teachflow-app/src/sessions.rs', [
    ('''    /// Folders the user opened.
    pub projects: Vec<String>,
}''', '''    /// Folders the user opened.
    pub projects: Vec<String>,
    /// "project" (the default) or "computer".
    pub work_scope: Option<WorkScope>,
    /// Sign in to sites without a question when a login is saved.
    pub allow_sign_in: Option<bool>,
    /// Make new accounts on sites that ask for one, after the user agreed.
    pub allow_sign_up: Option<bool>,
    /// Sites the user signed in to by hand. The browser profile keeps them;
    /// this list is what the user can see and forget.
    pub hand_sign_ins: Vec<HandSignIn>,
    /// The user turned off the system keyring for the saved sign-ins.
    pub keyring: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandSignIn {
    pub origin: String,
    pub at: DateTime<Utc>,
}'''),
    ('use teachflow_core::types::ApprovalMode;', 'use teachflow_core::types::{ApprovalMode, WorkScope};'),
])

D = 'crates/teachflow-app/src/desk.rs'
apply(D, [
    ('''struct Settings {
    saved: Preferences,''', '''struct Settings {
    saved: Preferences,'''),
    ('''pub struct Desk {
    home: PathBuf,
    defaults: ServerDefaults,
    store: SessionStore,
    pub hub: Arc<BrowserHub>,
    events: broadcast::Sender<ServerEvent>,
    settings: Mutex<Settings>,
    active: Mutex<Option<Active>>,
}''', '''pub struct Desk {
    home: PathBuf,
    defaults: ServerDefaults,
    store: SessionStore,
    pub hub: Arc<BrowserHub>,
    events: broadcast::Sender<ServerEvent>,
    settings: Mutex<Settings>,
    active: Mutex<Option<Active>>,
    /// Saved sign-ins, shared by every task.
    vault: crate::signin::SharedVault,
}'''),
    ('''        Arc::new(Self {
            store: SessionStore::open(&home),
            home,
            defaults,
            hub,
            events,
            settings: Mutex::new(Settings { saved, api_key }),
            active: Mutex::new(None),
        })''', '''        let vault: crate::signin::SharedVault = Arc::new(Mutex::new(if defaults.mock {
            crate::vault::Vault::in_memory()
        } else {
            crate::vault::Vault::open(&home, saved.keyring.unwrap_or(true))
        }));
        Arc::new(Self {
            store: SessionStore::open(&home),
            home,
            defaults,
            hub,
            events,
            settings: Mutex::new(Settings { saved, api_key }),
            active: Mutex::new(None),
            vault,
        })'''),
    # ---- settings view
    ('''            "approval_mode": settings.saved.approval_mode.unwrap_or(options.approval_mode),
            "auto_approve_terminal":
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal),
        })
    }''', '''            "approval_mode": settings.saved.approval_mode.unwrap_or(options.approval_mode),
            "auto_approve_terminal":
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal),
            "work_scope": settings.saved.work_scope.unwrap_or(options.work_scope),
            "allow_sign_in": settings.saved.allow_sign_in.unwrap_or(options.allow_sign_in),
            "allow_sign_up": settings.saved.allow_sign_up.unwrap_or(options.allow_sign_up),
            "sign_ins": self.sign_in_view(&settings.saved),
        })
    }

    /// What the user sees of the saved sign-ins. Passwords are never part of it.
    fn sign_in_view(&self, saved: &Preferences) -> Value {
        let vault = self.vault.lock().unwrap_or_else(|p| p.into_inner());
        json!({
            "saved": vault.list(),
            "hand": saved.hand_sign_ins,
            "key_place": vault.key_place(),
            "problem": vault.problem(),
            "path": vault.path().display().to_string(),
        })
    }'''),
    ('''    pub fn change_permissions(&self, mode: Option<ApprovalMode>, run_commands: Option<bool>) {
        let mut settings = self.settings();
        settings.saved.approval_mode = mode.or(settings.saved.approval_mode);
        settings.saved.auto_approve_terminal = run_commands.or(settings.saved.auto_approve_terminal);
        settings.saved.save(&self.home);
        drop(settings);
        self.emit("settings", self.settings_view());
    }''', '''    pub fn change_permissions(
        &self,
        mode: Option<ApprovalMode>,
        run_commands: Option<bool>,
        work_scope: Option<WorkScope>,
        allow_sign_in: Option<bool>,
        allow_sign_up: Option<bool>,
    ) {
        let mut settings = self.settings();
        settings.saved.approval_mode = mode.or(settings.saved.approval_mode);
        settings.saved.auto_approve_terminal = run_commands.or(settings.saved.auto_approve_terminal);
        settings.saved.work_scope = work_scope.or(settings.saved.work_scope);
        settings.saved.allow_sign_in = allow_sign_in.or(settings.saved.allow_sign_in);
        settings.saved.allow_sign_up = allow_sign_up.or(settings.saved.allow_sign_up);
        settings.saved.save(&self.home);
        drop(settings);
        self.emit("settings", self.settings_view());
    }

    // -- Saved sign-ins -----------------------------------------------------

    pub fn sign_ins(&self) -> Value {
        let settings = self.settings();
        self.sign_in_view(&settings.saved)
    }

    /// Add a login, or change one. The password goes straight into the vault.
    pub fn save_sign_in(&self, id: Option<&str>, new: crate::vault::NewSignIn) -> Result<Value, Refusal> {
        let vault = self.vault.lock().unwrap_or_else(|p| p.into_inner());
        let saved = match id {
            Some(id) => vault.change(id, new),
            None => vault.add(new),
        }
        .map_err(|e| Refusal { code: "bad_sign_in", message: e })?;
        drop(vault);
        self.emit("settings", self.settings_view());
        Ok(json!(saved))
    }

    pub fn delete_sign_in(&self, id: &str) -> Result<(), Refusal> {
        let removed = self.vault.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        if !removed {
            return refuse("unknown", "this sign-in is not saved any more");
        }
        self.emit("settings", self.settings_view());
        Ok(())
    }

    /// The user signed in to `address` by hand. The browser remembers it; the
    /// list shows it so that it can be forgotten.
    pub fn note_hand_sign_in(&self, address: &str) {
        let origin = crate::vault::origin_for(address).unwrap_or_else(|_| address.trim().to_string());
        if !origin.starts_with("http") {
            return;
        }
        let mut settings = self.settings();
        settings.saved.hand_sign_ins.retain(|h| h.origin != origin);
        settings.saved.hand_sign_ins.push(crate::sessions::HandSignIn { origin, at: chrono::Utc::now() });
        settings.saved.save(&self.home);
        drop(settings);
        self.emit("settings", self.settings_view());
    }

    /// Forget a sign-in that was made by hand: its cookies leave the browser.
    pub async fn forget_hand_sign_in(&self, origin: &str) -> Result<(), Refusal> {
        let mut settings = self.settings();
        let before = settings.saved.hand_sign_ins.len();
        settings.saved.hand_sign_ins.retain(|h| h.origin != origin);
        let known = settings.saved.hand_sign_ins.len() != before;
        settings.saved.save(&self.home);
        drop(settings);
        if !known {
            return refuse("unknown", "this sign-in is not in the list");
        }
        if let Some(browser) = self.hub.browser().await {
            browser.forget_site(origin).await;
        }
        self.emit("settings", self.settings_view());
        Ok(())
    }

    /// Open a site in the browser panel, for the user to look at or sign in.
    pub async fn open_page(&self, address: &str) -> Result<Value, Refusal> {
        if self.defaults.mock {
            return refuse("no_browser", "this Teachflow runs without a browser (--mock)");
        }
        let view = self
            .hub
            .open_page(address)
            .await
            .map_err(|e| Refusal { code: "bad_address", message: e })?;
        Ok(json!(view.info()))
    }

    /// What can be done on this computer: the screen, the folders.
    pub async fn computer_view(&self) -> Value {
        let screen = teachflow_computer::screen_support();
        let (on_screen, programs) = match self.engine() {
            Some(_) => (true, Vec::<String>::new()),
            None => (false, Vec::<String>::new()),
        };
        let _ = (on_screen, programs);
        let scope = {
            let settings = self.settings();
            settings.saved.work_scope.unwrap_or(self.defaults.options.work_scope)
        };
        json!({
            "screen": screen,
            "work_scope": scope,
            "home": std::env::var("HOME").ok(),
        })
    }'''),
    # ---- prepare
    ('''            let settings = self.settings();
            options.approval_mode = settings.saved.approval_mode.unwrap_or(options.approval_mode);
            options.auto_approve_terminal =
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal);
        }
        options.goal.clone_from(&start.prompt);''', '''            let settings = self.settings();
            options.approval_mode = settings.saved.approval_mode.unwrap_or(options.approval_mode);
            options.auto_approve_terminal =
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal);
            options.work_scope = settings.saved.work_scope.unwrap_or(options.work_scope);
            options.allow_sign_in = settings.saved.allow_sign_in.unwrap_or(options.allow_sign_in);
            options.allow_sign_up = settings.saved.allow_sign_up.unwrap_or(options.allow_sign_up);
        }
        // Teachflow's own folder holds the browser profile and the saved
        // sign-ins; no task reaches into it, wherever the project is.
        let state = self.home.join(STATE_DIR);
        let mut private = vec![state.clone()];
        if let Ok(real) = state.canonicalize() {
            private.push(real);
        }
        options.private_paths.extend(private);
        options.home = std::env::var_os("HOME").map(PathBuf::from);
        options.goal.clone_from(&start.prompt);'''),
    ('''        let borrowed = self.hub.lend(&start.session_id, chat).await?;
        build_borrowing_runtime(request, borrowed).map_err(|e| format!("{e:#}"))
    }''', '''        let mut borrowed = self.hub.lend(&start.session_id, chat).await?;
        // The same display as the browser's, so that programs and pages
        // share one screen that the dashboard can show.
        if let Some(browser) = &borrowed.browser {
            let _ = self.screen.use_display_of(browser).await;
        }
        borrowed.screen = Some(self.screen.clone());
        borrowed.vault = Some(self.vault.clone());
        build_borrowing_runtime(request, borrowed).map_err(|e| format!("{e:#}"))
    }'''),
    ('''    vault: crate::signin::SharedVault,\n}''', '''    vault: crate::signin::SharedVault,\n    /// Teachflow's own screen, shared by every task.\n    screen: Arc<teachflow_computer::ScreenDesk>,\n}'''),
    ('''            active: Mutex::new(None),\n            vault,\n        })''', '''            active: Mutex::new(None),\n            vault,\n            screen: Arc::new(teachflow_computer::ScreenDesk::new(
                home.join(STATE_DIR),
                std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| home.clone()),
            )),
        })'''),
    ('''        if request.mock || request.brain.kind == BrainProviderKind::Demo {
            return build_runtime(request).await.map_err(|e| format!("{e:#}"));
        }''', '''        if request.mock || request.brain.kind == BrainProviderKind::Demo {
            let mut runtime = build_runtime(request).await.map_err(|e| format!("{e:#}"))?;
            if runtime.browser.is_none() {
                let engine = Arc::get_mut(&mut runtime.engine).map(|e| {
                    e.set_vault(self.vault.clone());
                });
                let _ = engine;
            }
            return Ok(runtime);
        }'''),
])
print('ok')
