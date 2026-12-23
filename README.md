# Teachflow (Rust rebuild)

> وكيل استخدام حاسوب عام (General-purpose Computer-Use Agent) — إعادة بناء كاملة بلغة Rust.
> A raw Rust rebuild of Teachflow built around the computer-use loop:
> **Intent Understanding → Goal Definition → Dynamic Planner → World State → Decision Engine → Permission Engine → Computer Controller → Perception Engine → Outcome Evaluation → Replan / Completion.**

The legacy Electron/React/TypeScript app lives in its own repository (`teachflow-legacy`). This repository is a standalone Rust rebuild that keeps the legacy project's protocol ideas, safety rules and chat-bridge selectors, but shares no runtime code with it and runs independently.

**The brain is an ordinary web chat.** Teachflow opens ChatGPT, Gemini, DeepSeek, Claude or another chat page in a small browser window, you sign in once, and that chat steers the task by answering with JSON. No API key is needed. An OpenAI-compatible API is still available as an alternative.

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
    │   │   ├── chat_brain.rs      # ChatBrain: a signed-in web chat in its own window (default)
    │   │   ├── brain.rs           # HttpBrain (OpenAI-compatible), DemoBrain
    │   │   ├── setup.rs           # runtime assembly (brain + computer + engine)
    │   │   ├── server.rs          # Axum local server, JSON API, SSE, embedded static UI
    │   │   └── main.rs            # `teachflow` CLI (serve/run/resume/demo/doctor)
    │   ├── ui/                    # Arabic RTL dark web UI (embedded via include_str!)
    │   │   ├── index.html
    │   │   ├── styles.css
    │   │   └── app.js
    │   └── tests/
    │       ├── engine_tests.rs    # the engine loop with a scripted brain and a mock computer
    │       ├── server_tests.rs    # access, origins, files and keys over real HTTP
    │       └── chat_brain_e2e.rs  # a whole task with a chat page in a real Chrome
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
5. **Permission Engine** — before execution: see [Safety model](#7-safety-model).
6. **Computer Controller** — executes via CDP / files / terminal, or the deterministic mock.
7. **Perception** — re-observes affected tab (DOM snapshot + screenshot), hashes content.
8. **Outcome Evaluation** — checks `expected_outcome`, meaningful progress, stagnation, loop detection; triggers recovery (re-observe, replan, ask user, abort).
9. **Completion Verification** — evidence counts as verified only when it quotes text the engine really read, or when the engine produced it itself. A `finish` that rests on the brain's word is sent back once with a request for quotes; if it comes again, the task ends as "complete, partly unconfirmed" and lists what was not confirmed.
10. **Checkpoint & Recovery** — a checkpoint is written every turn under `<workspace>/.teachflow/checkpoints/`; `resume` continues from it.

---

## 3. Build & test

Requirements: Rust toolchain (stable), Chrome/Chromium for real-browser mode.

```bash
cargo build -p teachflow-app            # CLI binary at target/debug/teachflow
cargo build --release -p teachflow-desktop   # native desktop app binary
cargo test --workspace
./scripts/install-desktop.sh            # build release + install launcher/icons (see §4)
```

Build prerequisites for the desktop app on Linux: GTK 3 (`gtk+-3.0`), WebKitGTK 4.1 (`webkit2gtk-4.1`), and `libsoup-3.0` development packages.

CI (`.github/workflows/ci.yml`) runs all tests on every push with a real Chrome and with bubblewrap, and opens the real desktop window. On a machine without Chrome or bubblewrap the tests that need them are skipped; set `TEACHFLOW_REQUIRE_CHROME=1` or `TEACHFLOW_REQUIRE_SANDBOX=1` to make them fail instead.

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

Defaults on desktop: workspace `~/Teachflow` (override with `TEACHFLOW_WORKSPACE`, `TEACHFLOW_DESKTOP_WORKSPACE` or `--workspace`), the chat as the brain, visible Chrome. To run a task:

1. Launch **Teachflow** from the app grid, write the goal, choose the chat site and press **ابدأ المهمة**.
2. A small window with the chat opens. Sign in there. The task starts by itself once you are in, and the sign-in is remembered (`<workspace>/.teachflow/chrome-profile`).
3. Answer the approval cards that appear in Teachflow.

For a look without any account, choose **عرض تجريبي بلا اتصال** (demo).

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

Runs the deterministic `DemoBrain` against the in-memory `MockComputer`. The shop and its prices are made up, so the demo ends as "complete, partly unconfirmed".

### Environment check

```bash
./target/debug/teachflow doctor --workspace /tmp/teachflow-demo
```

Checks Chrome availability/version, workspace writability, provider configuration, attach port reachability and reports environment variable names (never secret values).

### Local web UI + API

```bash
./target/debug/teachflow serve --workspace /tmp/teachflow-ui --port 4173
# open the link it prints: http://127.0.0.1:4173/?token=...
```

- The link contains a random access token, which becomes a cookie. Without it the UI and the API stay closed. Set `TEACHFLOW_TOKEN` (16 or more letters, digits, `-` or `_`) for a fixed one, and send it as `X-Teachflow-Token` from scripts.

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

### The web chat as the brain (default, no API key)

```bash
./target/debug/teachflow run "Open https://example.com and report the page title"
./target/debug/teachflow run "..." --chat-url https://chat.deepseek.com/
```

1. Teachflow starts Chrome with its own profile and opens the chat in a small separate window.
2. If you are not signed in, it asks you to and waits. It notices the sign-in by itself. If the chat also works signed out, you can choose to continue that way.
3. Every turn it types the state of the task into the chat and reads back one JSON object. Each message has a number that the answer repeats, so an old answer is never taken for a new one.
4. An unusable answer is sent back once for correction, then retried in a new conversation. A new conversation also starts after 12 turns. Nothing is lost, because every message contains the full state.
5. When the free plan runs out of messages, the task pauses instead of failing. Continue when the chat accepts messages again.

The agent itself can never read or touch the chat window or any other page of that site.

Known sites: ChatGPT, Gemini, DeepSeek, Claude. Any other chat page can be tried with its address.

Before you use it:

- **Check the rules of the chat service.** Several services do not allow automated use of their website and may limit or close accounts. Using a separate account is wise.
- **Google may refuse to sign you in** inside a browser that is controlled by a program. If that happens, sign in with e-mail and password, or start your own Chrome with `--remote-debugging-port=9222 --user-data-dir=<folder>`, sign in there, and pass `--attach-port 9222`.
- With `--headless` there is no window to sign in with. Sign in once without it; after that it works.

---

## 5. CLI reference

```
teachflow serve   [shared] [--port <u16>] [--host <ip|localhost>]
teachflow run     <GOAL> [shared] [--url <URL>]... [--tab <TAB_ID>]... [--no-browser] [--resume <FILE>] [--json]
teachflow resume  <CHECKPOINT> [shared] [--url <URL>]... [--tab <TAB_ID>]... [--no-browser] [--json]
teachflow demo    [--goal <GOAL>] [--workspace <DIR>] [--json]
teachflow doctor  [shared]
```

Shared options: `--workspace`, `--provider chat|http|demo`, `--base-url`, `--api-key`, `--model`, `--chat-url`, `--chrome`, `--headless`, `--attach-port`, `--mock`, `--approval-mode automatic|review`, `--publication-budget`, `--max-actions`, `--max-cycles`, `--context-budget`, `--allow-outside-workspace`, `--auto-approve-terminal`, `--cycle-delay-ms`.

Exit codes for `run`/`resume`/`demo`: `0` completed, `2` stopped, `1` failed/error.

### Environment variables

| Variable | Purpose |
|---|---|
| `TEACHFLOW_PROVIDER` | `chat` (default), `http`, `demo` |
| `TEACHFLOW_TOKEN` | Fixed access token for the local server (default: a new random one at every start) |
| `TEACHFLOW_BASE_URL` / `OPENAI_BASE_URL` | OpenAI-compatible base URL (default `https://api.openai.com/v1`) |
| `TEACHFLOW_API_KEY` / `OPENAI_API_KEY` | API key (optional for local endpoints) |
| `TEACHFLOW_MODEL` / `OPENAI_MODEL` | Model name (default `gpt-4o-mini`) |
| `TEACHFLOW_CHAT_URL` | Chat page used as the brain (default `https://chatgpt.com/`) |
| `TEACHFLOW_CHROME` / `CHROME_PATH` | Chrome/Chromium executable |
| `TEACHFLOW_WORKSPACE` | Default workspace directory (desktop default: `~/Teachflow`) |
| `TEACHFLOW_PORT` / `TEACHFLOW_HOST` | `serve` bind address |
| `TEACHFLOW_DESKTOP_PORT` | Preferred port for `teachflow-desktop` (default: random free port on `127.0.0.1`) |
| `TEACHFLOW_DESKTOP_WORKSPACE` | Alternative to `TEACHFLOW_WORKSPACE` for the desktop app |
| `RUST_LOG` | Tracing filter (default `warn,teachflow_app=info,teachflow_computer=info`) |

Note: `--mock` replaces Chrome with the in-memory computer. The chat needs a real browser, so `--mock` without a provider uses the demo brain.

---

## 6. HTTP API (local server)

Every `/api` route needs the access token (cookie or `X-Teachflow-Token` header) and refuses requests from other websites.

| Route | Method | Description |
|---|---|---|
| `/` , `/app.js`, `/styles.css` | GET | Embedded UI |
| `/api/state` | GET | `{ engine: EngineSnapshot \| null, config }` |
| `/api/tasks` | POST | Start task: `{goal, provider?, base_url?, api_key?, model?, chat_url?, url?/urls?, approval_mode?, publication_budget?, max_actions?, max_cycles?, allow_outside_workspace?, auto_approve_terminal?, mock?, headless?, attach_port?, ...}`; `409` if a task is active |
| `/api/tasks/stop` | POST | Request stop of the active task |
| `/api/control/{pause\|resume\|stop\|take\|return}` | POST | Live control |
| `/api/intervene` | POST | `{kind, text}` — instruction / correction / answer / explain / findings / skip_step |
| `/api/approvals` | POST | `{id, approved, note?, nonce}` — nonce is required and must match the current turn |
| `/api/prompts` | POST | `{id, answer, nonce}` |
| `/api/events` | GET | Server-Sent Events (`engine` events, final snapshot on finish) |
| `/api/screenshots/{name}` | GET | Screenshot from `<workspace>/.teachflow/screenshots/` (name validated, no traversal) |
| `/api/files?path=` | GET | Serve a regular file inside the workspace (path resolved via `FileAdapter`, max 20 MB); not Teachflow's own state; HTML and SVG are shown without scripts |

---

## 7. Safety model

The brain only proposes. These rules are checked in code before anything runs.

- **No CAPTCHA/Cloudflare/anti-bot bypass, no stealth flags.** Sign-ins, CAPTCHAs and permission walls are handed to you, and the brain cannot mark them as solved.
- **Secret / OTP fields are always denied**, regardless of approval mode.
- **The brain's site is off-limits** to the agent, in every tab.
- **New sites need approval**, whether they are opened, navigated to, or reached through a link. Sites you name in the goal or as the start address are already allowed.
- **Consequential controls need approval**: buying, ordering, subscribing, confirming, deleting, publishing, sharing access (English, Arabic, French), any button that submits a form that is not a search, and Enter outside a search box. Publications also use up a budget.
- **Every terminal command needs approval** unless you pass `--auto-approve-terminal`. Clearly destructive commands are refused even then. Commands do not see API keys or tokens from the environment, and stopping a command stops everything it started.
- **Terminal sandbox (Linux with bubblewrap)**: approved commands can write only inside the workspace and cannot see the browser profile or key folders such as `~/.ssh`. They can still use the network. Without bubblewrap there is no sandbox; `teachflow doctor` tells you which it is.
- **Files**: only the workspace, unless `--allow-outside-workspace` is on. `.teachflow` (browser profile, checkpoints) is closed to the agent.
- **Web pages are data**: page text, files and command output are marked as untrusted in the prompt. This lowers the risk that a page gives the brain orders; the approvals above are what contains it.
- **Local server**: access token, same-origin and host-name checks, API keys never sent to clients and never to an address other than the one they were saved for.
- **Review mode** additionally puts every changing action behind an approval.

---

## 8. What has been tested

CI runs on every push:

- the unit and engine tests, and the server tests over real HTTP;
- a complete task in a real Chrome with a local chat page as the brain: sign-in, automatic start, an unusable answer and its correction, a link to a new site and its approval, verified completion, and a second start that is still signed in;
- the terminal sandbox with a real bubblewrap;
- the desktop window: it opens, loads the UI with its access token and reports back.

**Not tested: the real ChatGPT, Gemini, DeepSeek and Claude pages.** That needs accounts.

---

## 9. Limitations & remaining work

- **Chat sites change their pages.** Each known site has its own selectors plus general ones as a fallback (`chat_selectors_for_url` in `chat_brain.rs`). If a chat stops working, that is the place to look.
- **A chat is slow**: expect several seconds per step on top of the time the model takes.
- **Screenshots are not sent to the brain**; it works from the text and the controls of a page.
- **DemoBrain / MockComputer** are deterministic development/demo aids, not a substitute for a real LLM on open-ended tasks.
- **Recognising consequential controls** relies on words and on form markup. It errs on the side of asking, but a site can still have a button that does more than it says.
- **Matching quotes proves that the text was on a page**, not that the page is right or that the conclusion follows.
- **Desktop packaging**: the app is a native GTK/WebKit window (`tao` + `wry`) distributed as a binary + `.desktop` launcher + icons via `scripts/install-desktop.sh`; there is no `.deb`/AppImage/Flatpak bundle, code signing, or auto-updater. A desktop session with GTK 3 + WebKitGTK 4.1 is required.
- **Checkpoints** are local JSON files (`latest.json` + `task-<id>.json`) under `.teachflow/checkpoints/`; there is no multi-task queue or database.

---

## 10. Relationship to the original TS app

The legacy Electron/React/TypeScript app lives in a separate repository (`teachflow-legacy`, with `apps/`, `packages/`, etc.). Its protocol ideas, safety rules, and chat-bridge selectors informed this rebuild, but the Rust workspace shares no runtime code with it and runs standalone.
