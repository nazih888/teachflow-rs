import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

S = 'crates/teachflow-app/src/setup.rs'
apply(S, [
    ('''    /// The folder with the signed-in browser profile.
    pub private_dir: Option<PathBuf>,
}''', '''    /// The folder with the signed-in browser profile.
    pub private_dir: Option<PathBuf>,
    /// Saved sign-ins, and the screen that tasks share.
    pub vault: Option<SharedVault>,
    pub screen: Option<Arc<teachflow_computer::ScreenDesk>>,
}'''),
    ('''    let mut controller = ComputerController::new(borrowed.browser.clone(), files.clone()).borrow_browser();
    if let Some(dir) = borrowed.private_dir {
        controller = controller.hide_from_terminal(dir);
    }
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let engine = Arc::new(Engine::new(options, brain.clone(), computer.clone(), files.clone()));''',
     '''    let mut controller = ComputerController::new(borrowed.browser.clone(), files.clone()).borrow_browser();
    if let Some(dir) = borrowed.private_dir {
        controller = controller.hide_from_terminal(dir);
    }
    if let Some(screen) = borrowed.screen {
        controller = controller.use_screen(screen);
    }
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(options, brain.clone(), computer.clone(), files.clone());
    if let Some(vault) = borrowed.vault {
        engine.set_vault(vault);
    }
    let engine = Arc::new(engine);'''),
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
            browser: None,''',
     '''        let mut engine = Engine::new(
            options,
            brain.clone(),
            computer.clone(),
            files.clone(),
        );
        engine.set_vault(vault.clone().unwrap_or_else(in_memory_vault));
        let engine = Arc::new(engine);
        return Ok(Runtime {
            engine,
            computer,
            brain,
            browser: None,'''),
    ('''    let controller = ComputerController::new(Some(browser.clone()), files.clone());
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let engine = Arc::new(Engine::new(
        options,
        brain.clone(),
        computer.clone(),
        files.clone(),
    ));
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: Some(browser),''',
     '''    let controller = ComputerController::new(Some(browser.clone()), files.clone());
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(
        options,
        brain.clone(),
        computer.clone(),
        files.clone(),
    );
    engine.set_vault(vault.unwrap_or_else(in_memory_vault));
    let engine = Arc::new(engine);
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: Some(browser),'''),
])

D = 'crates/teachflow-app/src/desk.rs'
apply(D, [
    ('''        if request.mock || request.brain.kind == BrainProviderKind::Demo {
            return build_runtime(request).await.map_err(|e| format!("{e:#}"));
        }
        let borrowed = self.hub.lend(&start.session_id, chat).await?;
        build_borrowing_runtime(request, borrowed).map_err(|e| format!("{e:#}"))''',
     '''        if request.mock || request.brain.kind == BrainProviderKind::Demo {
            return build_runtime(request, Some(self.vault.clone())).await.map_err(|e| format!("{e:#}"));
        }
        let mut borrowed = self.hub.lend(&start.session_id, chat).await?;
        // The same display as the browser's, so that programs and pages
        // share one screen that the dashboard can show.
        if let Some(browser) = &borrowed.browser {
            let _ = self.screen.use_display_of(browser).await;
        }
        borrowed.screen = Some(self.screen.clone());
        borrowed.vault = Some(self.vault.clone());
        build_borrowing_runtime(request, borrowed).map_err(|e| format!("{e:#}"))'''),
    ('''        let screen = teachflow_computer::screen_support();
        let (on_screen, programs) = match self.engine() {
            Some(_) => (true, Vec::<String>::new()),
            None => (false, Vec::<String>::new()),
        };
        let _ = (on_screen, programs);
''', '''        let screen = teachflow_computer::screen_support();
'''),
])

M = 'crates/teachflow-app/src/main.rs'
apply(M, [
    ('    let runtime = build_runtime(request).await?;\n    let engine = runtime.spawn();\n    Ok(drive(engine, json_out).await)',
     '    let runtime = build_runtime(request, None).await?;\n    let engine = runtime.spawn();\n    Ok(drive(engine, json_out).await)'),
    ('    let runtime = build_runtime(request).await?;\n    let engine = runtime.spawn();\n    Ok(drive(engine, args.json).await)',
     '    let runtime = build_runtime(request, None).await?;\n    let engine = runtime.spawn();\n    Ok(drive(engine, args.json).await)'),
    ('''    options.allow_outside_workspace = shared.allow_outside_workspace;
    options.auto_approve_terminal = shared.auto_approve_terminal;''',
     '''    options.allow_outside_workspace = shared.allow_outside_workspace;
    options.auto_approve_terminal = shared.auto_approve_terminal;
    options.work_scope = if shared.allow_outside_workspace {
        teachflow_core::types::WorkScope::Computer
    } else {
        teachflow_core::types::WorkScope::Project
    };
    options.home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if let Some(home) = &options.home {
        options.private_paths.push(home.join(teachflow_core::permissions::STATE_DIR));
    }'''),
])
print('ok')
