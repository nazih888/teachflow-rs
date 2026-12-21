# Teachflow (Rust rebuild)

> وكيل استخدام حاسوب عام (General-purpose Computer-Use Agent) — إعادة بناء كاملة بلغة Rust.
> A raw Rust rebuild of Teachflow built around the computer-use loop:
> **Intent Understanding → Goal Definition → Dynamic Planner → World State → Decision Engine → Permission Engine → Computer Controller → Perception Engine → Outcome Evaluation → Replan / Completion.**

The legacy Electron/React/TypeScript app lives in its own repository (`teachflow-legacy`). This repository is a standalone Rust rebuild that keeps the legacy project's protocol ideas, safety rules and chat-bridge selectors, but shares no runtime code with it and runs independently.

---

## 1. Workspace layout

```
teachflow-rs/
├── Cargo.toml                     # workspace: 4 crates
├── scripts/
│   ├── make_icons.py              # generates the app icon set (PIL)
│   └── install-desktop.sh         # release build + launcher/icons install
└── crates/
    ├── teachflow-core/            # pure domain logic (no I/O)
    │   └── src/
    │       ├── types.rs           # WorldState, TaskSpec, BrainDecision, ComputerAction, ...
    │       ├── world.rs           # world-state transitions, facts, evidence, tabs, blockers
    │       ├── intent.rs          # baseline spec extraction, merge, clarification heuristics
    │       ├── planner.rs         # goal graph, plan updates, current focus
    │       ├── protocol.rs        # JSON protocol for brain responses (normalize + parse)
    │       ├── provider.rs        # BrainProvider trait, ScriptedBrain, mock_analysis
    │       ├── computer.rs        # AgentComputer trait, ComputerResult, Capability
    │       ├── permissions.rs     # Permission Engine: tabs, secrets, publications, budgets
    │       ├── progress.rs        # semantic progress, stagnation, loop detection
    │       ├── recovery.rs        # recovery policy (replan / ask user / abort)
    │       ├── completion.rs      # verified completion evaluation
    │       ├── context.rs         # Context Manager: prompts within a char budget
    │       ├── intervention.rs    # live interventions, approvals, user prompts
    │       └── lib.rs
    ├── teachflow-computer/        # adapters & perception
    │   └── src/
    │       ├── browser.rs         # real Chrome/Chromium via raw CDP (no chromedriver, no stealth)
    │       ├── cdp.rs             # CDP WebSocket client (tokio-tungstenite)
    │       ├── perception.rs      # in-page DOM snapshot script, UI elements, observation builder
    │       ├── controller.rs      # ComputerController: routes actions, enforces workspace flag
    │       ├── files.rs           # workspace path safety, file I/O, artifacts, hashing
    │       ├── terminal.rs        # workspace terminal jobs (exec/spawn/read/write/kill)
    │       └── mock.rs            # deterministic in-memory computer for tests and offline demo
    ├── teachflow-app/             # orchestration, providers, UI, binary
    │   ├── src/
    │   │   ├── engine.rs          # Engine loop, phases, handoffs, checkpoints, SSE events
    │   │   ├── brain.rs           # HttpBrain (OpenAI-compatible), DemoBrain, ChatBrain (experimental)
    │   │   ├── setup.rs           # runtime assembly (brain + computer + engine)
    │   │   ├── server.rs          # Axum local server, JSON API, SSE, embedded static UI
    │   │   └── main.rs            # `teachflow` CLI (serve/run/resume/demo/doctor)
    │   ├── ui/                    # Arabic RTL dark web UI (embedded via include_str!)
    │   │   ├── index.html
    │   │   ├── styles.css
    │   │   └── app.js
    │   └── tests/
    │       └── engine_tests.rs    # 9 end-to-end engine tests
    └── teachflow-desktop/         # native desktop shell (tao + wry / GTK + WebKit)
        ├── src/main.rs            # starts the local server in-process, opens the app window
        └── icons/icon-{32..512}.png
```

Approximately 20k lines of Rust + UI.

---

## 2. Core systems (the five pillars)

| Pillar | Implementation |
|---|---|
| **Perception** | `teachflow-computer/src/perception.rs` + `browser.rs`: raw CDP snapshot script extracts visible text, interactive elements (`e1…`), roles, labels, bounds, page state, content hash, and screenshots. |
| **World Model** | `teachflow-core/src/types.rs` + `world.rs`: task spec, goal graph, facts with statuses (`confirmed/inferred/unknown/conflicting/outdated`), evidence, blockers, artifacts, tabs, permissions, execution history, cycle, feedback. |
| **Reasoning** | `teachflow-core/src/intent.rs`, `planner.rs`, `protocol.rs`, `context.rs` + `teachflow-app/src/brain.rs`: intent baseline + brain analysis merge, dynamic plan updates, context-budgeted prompts, strict JSON decision protocol. |
| **Execution** | `teachflow-computer/src/controller.rs`, `browser.rs`, `files.rs`, `terminal.rs` + `teachflow-app/src/engine.rs`: permission-gated actions against real Chrome, workspace files, and workspace terminal. |
| **Verification** | `teachflow-core/src/completion.rs`, `progress.rs`, `recovery.rs` + engine loop: expected-outcome verification, requirement/evidence checks, anti-loop and stagnation detection, recovery, and refusal of unverified `finish`. |

### Engine loop

1. **Intent Understanding / Goal Definition** — deterministic baseline (`baseline_spec`) + brain analysis, merged so explicit constraints cannot disappear; clarification only when material.
2. **Planning** — `GoalGraph` steps with statuses; brain may replace pending steps, complete, or invalidate them.
3. **World State** — every action updates facts, requirements, deliverables, blockers, evidence, artifacts, tabs and permissions.
4. **Decision** — brain receives the context-managed prompt and returns one JSON decision (one action or state update).
5. **Permission Engine** — before execution: action/loop budget, tab authorization (brain tab always off-limits), secret/OTP fields always denied, review-mode approvals, publication-like actions always require explicit approval and consume a publication budget, prohibited actions, path safety.
6. **Computer Controller** — executes via CDP / files / terminal, or the deterministic mock.
7. **Perception** — re-observes affected tab (DOM snapshot + screenshot), hashes content.
8. **Outcome Evaluation** — checks `expected_outcome`, meaningful progress, stagnation, loop detection; triggers recovery (re-observe, replan, ask user, abort).
9. **Completion Verification** — `finish` is accepted only if completion evaluation says verified complete; otherwise feedback is pushed and the task continues.
10. **Checkpoint & Recovery** — checkpoints saved under `<workspace>/.teachflow/checkpoints/`; `resume` continues from a saved world state.

---

## 3. Build & test

Requirements: Rust toolchain (stable), Chrome/Chromium for real-browser mode.

```bash
cargo build -p teachflow-app            # CLI binary at target/debug/teachflow
cargo build --release -p teachflow-desktop   # native desktop app binary
cargo test --workspace                  # 84 tests (+ desktop crate compiles)
./scripts/install-desktop.sh            # build release + install launcher/icons (see §4)
```

Build prerequisites for the desktop app on Linux: GTK 3 (`gtk+-3.0`), WebKitGTK 4.1 (`webkit2gtk-4.1`), and `libsoup-3.0` development packages.

Test breakdown:

- `teachflow-core`: 50 unit tests
- `teachflow-computer`: 17 unit tests
- `teachflow-app` lib: 8 tests (HTTP brain endpoint resolution/parsing/retry/error handling, demo brain, chat selectors)
- `teachflow-app` integration: 9 engine tests (happy path, premature finish rejection, approval grant with nonce, approval denial, blocker + ask-user handoff, loop escalation to ask-user, checkpoint save/resume, secret field & brain tab denial, publication approval + budget exhaustion)

---

## 4. Quick start

### Desktop app (native window — no browser tab)

```bash
./scripts/install-desktop.sh
```

The installer builds the release binary and installs:

| Item | Path |
|---|---|
| Executable | `~/.local/bin/teachflow-desktop` |
| Launcher (app grid / dock) | `~/.local/share/applications/teachflow.desktop` |
| Desktop shortcut | `~/Desktop/teachflow.desktop` |
| Icons | `~/.local/share/icons/hicolor/{32..512}x{...}/apps/teachflow.png` |

Open it from the GNOME app grid/dock under **Teachflow** (تيتش فلو), or double-click the Desktop icon. The app:

- starts the local Teachflow server in-process on an ephemeral `127.0.0.1` port,
- opens its own native GTK/WebKit window (built with `tao` + `wry`) titled **Teachflow** with the app icon, taskbar/dock entry (`StartupWMClass=teachflow-desktop`), clipboard support and RTL Arabic UI — no address bar, no browser tab; closing the window stops the server and exits the app,
- navigates only to the local UI origin; `target="_blank"` links open in the system browser via `xdg-open`.

Defaults on desktop: workspace `~/Teachflow` (override with `TEACHFLOW_WORKSPACE`, `TEACHFLOW_DESKTOP_WORKSPACE` or `--workspace`), provider `demo`, `mock=false`, visible Chrome. To run a real task:

1. Launch **Teachflow** from the app grid.
2. For a first check without API keys, keep provider **تجريبي (demo)** and press **ابدأ المهمة** — the in-memory computer runs the loop to verified completion.
3. For real browsing, choose provider **HTTP** in the form, keep the default base URL (or your OpenAI-compatible endpoint), enter the model and API key, then press **ابدأ المهمة** — a visible Chrome window opens with the workspace's dedicated profile (`<workspace>/.teachflow/chrome-profile`).
4. The **استخدام الحاسوب الوهمي** checkbox starts unchecked on desktop, so switching the provider to HTTP/chat does not silently stay on the mock computer.

Desktop flags: same shared options as the CLI plus `--port <u16>` (`TEACHFLOW_DESKTOP_PORT`, default random), `--devtools` (WebKit Inspector) and `--smoke-test` (renders the UI, reports the DOM state over IPC as `DESKTOP_SMOKE_OK {...}` and exits — diagnostics).

```bash
~/.local/bin/teachflow-desktop --workspace /tmp/tf-desktop --provider http \
  --base-url https://api.openai.com/v1 --model gpt-4o-mini
~/.local/bin/teachflow-desktop --smoke-test --workspace /tmp/tf-desktop-smoke
```

If you change sources, rerun `./scripts/install-desktop.sh` to rebuild and reinstall.

### Offline demo (no Chrome, no API key)

```bash
./target/debug/teachflow demo \
  --workspace /tmp/teachflow-demo \
  --goal "Compare monitors under \$300 and recommend the best one"
```

Runs the deterministic `DemoBrain` against the in-memory `MockComputer` and produces a verified-complete result.

### Environment check

```bash
./target/debug/teachflow doctor --workspace /tmp/teachflow-demo
```

Checks Chrome availability/version, workspace writability, provider configuration, attach port reachability and reports environment variable names (never secret values).

### Local web UI + API

```bash
./target/debug/teachflow serve --mock --workspace /tmp/teachflow-ui --port 4173
# open http://127.0.0.1:4173
```

- Binds to `127.0.0.1` by default (override with `--host` / `TEACHFLOW_HOST`).
- The UI is Arabic RTL, embedded in the binary (no Node/asset build).
- Features: goal form, provider/approval/budget settings, live phase/cycle/status, plan + requirements + deliverables, facts/blockers/evidence, artifacts/authorized tabs/screenshots, timeline, approval card, user-prompt card, live controls (pause/resume/take/return/stop), interventions (instruction/correction/answer/explain/findings/skip_step), SSE updates.
- API keys are never echoed back (`BrainSettings::public_view`).

### Real Chrome with an OpenAI-compatible endpoint

```bash
export TEACHFLOW_API_KEY=sk-...            # or pass --api-key
./target/debug/teachflow run "Open https://example.com and report the page title" \
  --provider http \
  --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini \
  --workspace /tmp/teachflow-run \
  --headless \
  --url https://example.com
```

- `--headless` is optional; omit it for a visible Chrome window.
- `--attach-port 9222` attaches to an already-running Chrome with remote debugging enabled instead of launching one; existing tabs are then authorized.
- Without `--url`, the agent starts from the blank/attached tabs and can open tabs itself (`open_tab`).
- Interactive approvals/prompts are read from stdin (`y`/`نعم` to approve, optional note after a space; empty line confirms a handoff).

### Resume from a checkpoint

```bash
./target/debug/teachflow resume /tmp/teachflow-run/.teachflow/checkpoints/latest.json \
  --provider http --base-url ... --model ... --workspace /tmp/teachflow-run
```

### Experimental web-chat provider (no API key)

```bash
./target/debug/teachflow run "..." --provider chat --chat-url https://chatgpt.com/ --headless
```

Opens the chat page in a dedicated **brain tab** that is excluded from agent actions, sends prompts through the page UI, and reads assistant replies via CDP. It launches Chrome with a dedicated workspace profile (`.teachflow/chrome-profile`), so sign in manually the first time in that window — the session persists across runs in the same workspace; you can also use `--attach-port` to attach to a Chrome started with remote debugging. Sign-in and CAPTCHA are user handoff points. This provider is experimental and was not validated against live third-party chat sites in this environment (selectors mirror the legacy `chat-bridge.ts`).

---

## 5. CLI reference

```
teachflow serve   [shared] [--port <u16>] [--host <ip|localhost>]
teachflow run     <GOAL> [shared] [--url <URL>]... [--tab <TAB_ID>]... [--no-browser] [--resume <FILE>] [--json]
teachflow resume  <CHECKPOINT> [shared] [--url <URL>]... [--tab <TAB_ID>]... [--no-browser] [--json]
teachflow demo    [--goal <GOAL>] [--workspace <DIR>] [--json]
teachflow doctor  [shared]
```

Shared options: `--workspace`, `--provider demo|http|chat`, `--base-url`, `--api-key`, `--model`, `--chat-url`, `--chrome`, `--headless`, `--attach-port`, `--mock`, `--approval-mode automatic|review`, `--publication-budget`, `--max-actions`, `--max-cycles`, `--context-budget`, `--allow-outside-workspace`, `--cycle-delay-ms`.

Exit codes for `run`/`resume`/`demo`: `0` completed, `2` stopped, `1` failed/error.

### Environment variables

| Variable | Purpose |
|---|---|
| `TEACHFLOW_PROVIDER` | `demo` (default), `http`, `chat` |
| `TEACHFLOW_BASE_URL` / `OPENAI_BASE_URL` | OpenAI-compatible base URL (default `https://api.openai.com/v1`) |
| `TEACHFLOW_API_KEY` / `OPENAI_API_KEY` | API key (optional for local endpoints) |
| `TEACHFLOW_MODEL` / `OPENAI_MODEL` | Model name (default `gpt-4o-mini`) |
| `TEACHFLOW_CHAT_URL` | Chat page for the experimental chat provider (default `https://chatgpt.com/`) |
| `TEACHFLOW_CHROME` / `CHROME_PATH` | Chrome/Chromium executable |
| `TEACHFLOW_WORKSPACE` | Default workspace directory (desktop default: `~/Teachflow`) |
| `TEACHFLOW_PORT` / `TEACHFLOW_HOST` | `serve` bind address |
| `TEACHFLOW_DESKTOP_PORT` | Preferred port for `teachflow-desktop` (default: random free port on `127.0.0.1`) |
| `TEACHFLOW_DESKTOP_WORKSPACE` | Alternative to `TEACHFLOW_WORKSPACE` for the desktop app |
| `RUST_LOG` | Tracing filter (default `warn,teachflow_app=info,teachflow_computer=info`) |

Note: the default provider is `demo` (mock computer) unless `--provider http`/`chat` is passed; `serve --mock` forces the mock computer. `teachflow-desktop` leaves `mock` off by default (pass `--mock` to force it), so choosing the `http` or `chat` provider in the desktop UI uses real Chrome.

---

## 6. HTTP API (local server)

| Route | Method | Description |
|---|---|---|
| `/` , `/app.js`, `/styles.css` | GET | Embedded UI |
| `/api/state` | GET | `{ engine: EngineSnapshot \| null, config }` |
| `/api/tasks` | POST | Start task: `{goal, provider?, base_url?, api_key?, model?, chat_url?, url?/urls?, approval_mode?, publication_budget?, max_actions?, max_cycles?, allow_outside_workspace?, mock?, headless?, attach_port?, ...}`; `409` if a task is active |
| `/api/tasks/stop` | POST | Request stop of the active task |
| `/api/control/{pause\|resume\|stop\|take\|return}` | POST | Live control |
| `/api/intervene` | POST | `{kind, text}` — instruction / correction / answer / explain / findings / skip_step |
| `/api/approvals` | POST | `{id, approved, note?, nonce}` — nonce must match the current turn |
| `/api/prompts` | POST | `{id, answer, nonce}` |
| `/api/events` | GET | Server-Sent Events (`engine` events, final snapshot on finish) |
| `/api/screenshots/{name}` | GET | Screenshot from `<workspace>/.teachflow/screenshots/` (name validated, no traversal) |
| `/api/files?path=` | GET | Serve a regular file inside the workspace (path resolved via `FileAdapter`, max 20 MB) |

---

## 7. Safety model

- **No CAPTCHA/Cloudflare/anti-bot bypass, no stealth or undetectable-automation flags.** Authentication, CAPTCHA and permission walls are explicit handoff points (`blocker:*` or `ask_user:*` prompts).
- **Secret / OTP fields are always denied** by the Permission Engine, regardless of approval mode.
- **Brain tab is always off-limits**: the chat-provider tab is marked `is_brain_tab` and unauthorized; it can never be the active tab.
- **Runtime permission checks** before every executed action: action budget, tab authorization, origin changes require re-authorization, prohibited actions from the task spec.
- **Review mode** gates every mutating action behind a nonce-bound approval.
- **Publication-like actions** (post/publish/send/reply/comment/share/tweet and Arabic equivalents, plus purchase/payment keywords) always require explicit approval even in Automatic mode and consume a bounded publication budget.
- **Path safety**: workspace-relative file access; outside-workspace access only when `--allow-outside-workspace` / `allow_outside_workspace` is enabled; terminal likewise.
- **Local-only by default**: server binds to `127.0.0.1`, API keys are never serialized back to clients, static UI is embedded, screenshot/file endpoints reject traversal.
- **No silent success**: `finish` is rejected unless the Completion Engine verifies requirements, deliverables, blockers and evidence.

---

## 8. Verified smoke tests

- `cargo test --workspace` → 84 passed, 0 failed.
- Offline demo → Completed (verified complete: 3/3 requirements, 2 deliverables, 11 evidence, 5 cycles, 3 actions).
- `doctor` → all checks passed (Google Chrome 153 detected).
- `serve --mock` + curl: static UI 200; `POST /api/tasks` runs to `verified_complete`; `/api/state` reflects completion; SSE stream emits events and final snapshot; `/api/files` serves workspace files and rejects traversal/outside paths (400) and missing files (404); bad requests return 400/409 as expected.
- Real Chrome headless smoke: `run --provider http --headless` against a local page with a local mock OpenAI-compatible endpoint → observed page via raw CDP, captured screenshot, completed with verified completion (2/2 requirements, 1 deliverable, 1 artifact, 2 cycles); `resume` from the saved checkpoint completed successfully.
- Desktop app: `install-desktop.sh` built the release binary and installed the launcher/icons/Desktop shortcut. Under X11/XWayland `xwininfo` reports a window titled `Teachflow` (1366x699 maximized, `WM_CLASS` `teachflow-desktop`). `teachflow-desktop --smoke-test` (both `target/debug` and the installed `~/.local/bin/teachflow-desktop`) exits 0 with `DESKTOP_SMOKE_OK {"title":"Teachflow — وكيل استخدام حاسوب عام","direction":"rtl","phase":"جاهز",...}`. A demo task started through the desktop app's own local server (`POST /api/tasks` on its ephemeral port) reached `completed` / `verified_complete` with `mock=false` and provider `demo`.

---

## 9. Limitations & remaining work

- **ChatBrain** (web-chat provider) is experimental: it depends on third-party page selectors and was not exercised against live ChatGPT/Gemini/Claude/DeepSeek pages here. It uses a dedicated workspace Chrome profile (`.teachflow/chrome-profile`); sign in manually the first time, and login/CAPTCHA are user handoffs.
- **Real-browser validation** was done against a local page in headless Chrome, not on live public sites; the desktop window itself was verified via DOM/IPC probe and window-manager inspection (compositor screenshots were blocked in this environment).
- **DemoBrain / MockComputer** are deterministic development/demo aids, not a substitute for a real LLM on open-ended tasks.
- **Publication detection** is heuristic (keyword/token based on action + purpose + element context); it is deliberately conservative, so some benign actions in review mode may require approval.
- **Desktop packaging**: the app is a native GTK/WebKit window (`tao` + `wry`) distributed as a binary + `.desktop` launcher + icons via `scripts/install-desktop.sh`; there is no `.deb`/AppImage/Flatpak bundle, code signing, or auto-updater. A desktop session with GTK 3 + WebKitGTK 4.1 is required.
- **Checkpoints** are local JSON files (`latest.json` + `task-<id>.json`) under `.teachflow/checkpoints/`; there is no multi-task queue or database.

---

## 10. Relationship to the original TS app

The legacy Electron/React/TypeScript app lives in a separate repository (`teachflow-legacy`, with `apps/`, `packages/`, etc.). Its protocol ideas, safety rules, and chat-bridge selectors informed this rebuild, but the Rust workspace shares no runtime code with it and runs standalone.
