import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

apply('crates/teachflow-app/src/lib.rs', [
    ('pub mod sessions;\npub mod setup;', 'pub mod sessions;\npub mod setup;\npub mod signin;\npub mod vault;'),
])

H = 'crates/teachflow-app/src/hub.rs'
apply(H, [
    ('''    pub fn hide(&self) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).take();
    }''', '''    pub fn hide(&self) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// The browser, when it is running. Tasks look at the screen it shares.
    pub async fn browser(&self) -> Option<Arc<BrowserAdapter>> {
        self.inner.lock().await.browser.clone()
    }

    /// Open a page for the user to look at and sign in on, and show it in
    /// the panel. A page that shows the same site is used again.
    pub async fn open_page(self: &Arc<Self>, address: &str) -> Result<Arc<LiveView>, String> {
        let url = chat_address(address)?;
        let wanted = origin_of(&url);
        let existing = {
            let browser = self.inner.lock().await.browser.clone();
            match browser {
                Some(browser) => browser
                    .list_tabs()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .find(|t| !t.is_brain_tab && origin_of(&t.url) == wanted && wanted != "null")
                    .map(|t| t.id),
                None => None,
            }
        };
        let tab = match existing {
            Some(tab) => tab,
            None => {
                let mut inner = self.inner.lock().await;
                self.change(|v| {
                    v.busy = true;
                    v.error = None;
                });
                let opened = match self.ensure_browser(&mut inner).await {
                    Ok(browser) => browser.open_tab(&url, None).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                self.change(|v| {
                    v.busy = false;
                    v.error = opened.as_ref().err().cloned();
                });
                opened?.id
            }
        };
        let view = self.show(&tab).await?;
        // The agent may work in this page right after; it starts out empty.
        Ok(view)
    }'''),
])

S = 'crates/teachflow-app/src/setup.rs'
apply(S, [
    ('''use crate::engine::{Engine, EngineOptions};''', '''use crate::engine::{Engine, EngineOptions};
use crate::signin::SharedVault;'''),
    ('''    /// The folder with the signed-in browser profile.
    pub private_dir: Option<PathBuf>,
}''', '''    /// The folder with the signed-in browser profile.
    pub private_dir: Option<PathBuf>,
    /// Saved sign-ins, and the folder that holds them.
    pub vault: Option<SharedVault>,
}'''),
    ('''    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let engine = Arc::new(Engine::new(options, brain.clone(), computer.clone(), files.clone()));
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: borrowed.browser,''',
     '''    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(options, brain.clone(), computer.clone(), files.clone());
    if let Some(vault) = borrowed.vault {
        engine.set_vault(vault);
    }
    let engine = Arc::new(engine);
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: borrowed.browser,'''),
    ('''        let engine = Arc::new(Engine::new(
            options,
            brain.clone(),
            computer.clone(),
            files.clone(),
        ));
        return Ok(Runtime {
            engine,
            computer,
            brain,
            browser: None,
            workspace,
            files,
        });''', '''        let mut engine = Engine::new(
            options,
            brain.clone(),
            computer.clone(),
            files.clone(),
        );
        engine.set_vault(Arc::new(std::sync::Mutex::new(crate::vault::Vault::in_memory())));
        let engine = Arc::new(engine);
        return Ok(Runtime {
            engine,
            computer,
            brain,
            browser: None,
            workspace,
            files,
        });'''),
    ('''    let controller = ComputerController::new(Some(browser.clone()), files.clone());
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let engine = Arc::new(Engine::new(
        options,
        brain.clone(),
        computer.clone(),
        files.clone(),
    ));''', '''    let mut controller = ComputerController::new(Some(browser.clone()), files.clone());
    if let Some(dir) = &options.checkpoint_dir {
        // The sign-ins of a command-line run live in memory only.
        let _ = dir;
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let state = home.join(teachflow_core::permissions::STATE_DIR);
        controller = controller.hide_from_terminal(state.clone());
    }
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(
        options,
        brain.clone(),
        computer.clone(),
        files.clone(),
    );
    engine.set_vault(Arc::new(std::sync::Mutex::new(crate::vault::Vault::in_memory())));
    let engine = Arc::new(engine);'''),
])
print('ok')
