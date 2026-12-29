# Teachflow (Rust rebuild)

> وكيل استخدام حاسوب عام (General-purpose Computer-Use Agent) — إعادة بناء كاملة بلغة Rust.
> A raw Rust rebuild of Teachflow built around the computer-use loop:
> **Intent Understanding → Goal Definition → Dynamic Planner → World State → Decision Engine → Permission Engine → Computer Controller → Perception Engine → Outcome Evaluation → Replan / Completion.**

The legacy Electron/React/TypeScript app lives in its own repository (`teachflow-legacy`). This repository is a standalone Rust rebuild that keeps the legacy project's protocol ideas, safety rules and chat-bridge selectors, but shares no runtime code with it and runs independently.

**A coding and computer-use agent with a dashboard like OpenCode, Claude Code or Codex.** Projects and sessions, a conversation with every step it takes, the changes as diffs, and permission before commands run.

**The model is an ordinary web chat.** Click the model in the message box and a small browser opens inside the app. Sign in there to ChatGPT, Gemini, DeepSeek, Claude or any other AI chat, once. The browser then goes to the background, and that chat steers the work by answering with JSON. No API key is needed; an OpenAI-compatible API is available as an alternative.

**It can use the computer, and sign in for you.** Ask it to "open the browser and book a table" or "open the calculator and add 2 and 3" and it carries the request out: pages opened and filled like a person would, programs started on Teachflow's own screen, files worked on outside the project. When a site asks for a sign-in, one card offers the saved login, typing it once (it is remembered in an encrypted vault), a new account Teachflow makes for you, or signing in by hand in the panel — after which the task goes on by itself. The password is typed by Teachflow itself; the AI chat steering the task never sees it. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

How it is built: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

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
    │       ├── desktop.rs         # pure rules: does the request want the computer/browser, which site is this
    │       ├── credentials.rs     # sign-in rules: which fields take what, did the sign-in work
    │       ├── diff.rs            # line diffs for the changes the user sees
    │       ├── context.rs         # Context Manager: prompts within a char budget
    │       ├── intervention.rs    # live interventions, approvals, user prompts
    │       └── lib.rs
    ├── teachflow-computer/        # adapters & perception
    │   └── src/
    │       ├── browser.rs         # real Chrome/Chromium via raw CDP (no chromedriver, no stealth)
    │       ├── cdp.rs             # CDP WebSocket client (tokio-tungstenite)
    │       ├── view.rs            # mini browser: pictures of a page out, mouse and keys in
    │       ├── display.rs         # hidden display (Xvfb), so Chrome's windows stay out of the way
    │       ├── perception.rs      # in-page DOM snapshot script, UI elements, observation builder
    │       ├── controller.rs      # ComputerController: routes actions (pages, screen, files, terminal)
    │       ├── screen.rs          # Teachflow's own hidden screen: Xvfb display, pictures, clicks, keys
    │       ├── files.rs           # path safety, read/write/edit/search, what changed since the start
    │       ├── terminal.rs        # workspace terminal jobs (exec/spawn/read/write/kill)
    │       └── mock.rs            # deterministic in-memory computer for tests and offline demo
    ├── teachflow-app/             # orchestration, providers, UI, binary
    │   ├── src/
    │   │   ├── engine.rs          # Engine loop, phases, handoffs, checkpoints, SSE events
    │   │   ├── desk.rs            # sessions, the picked model, the running task
    │   │   ├── hub.rs             # the one browser of the app and its open chats
    │   │   ├── sessions.rs        # conversations and settings on disk
    │   │   ├── chat_brain.rs      # ChatBrain: a signed-in web chat as the model (default)
    │   │   ├── vault.rs           # saved sign-ins: encrypted file, key in the system keyring or a private file
    │   │   ├── signin.rs          # the sign-in flow: find the form, fill it, judge the result
    │   │   ├── brain.rs           # HttpBrain (OpenAI-compatible), DemoBrain
    │   │   ├── setup.rs           # runtime assembly (brain + computer + engine)
    │   │   ├── server.rs          # Axum local server, JSON API, SSE, embedded static UI
    │   │   └── main.rs            # `teachflow` CLI (serve/run/resume/demo/doctor)
    │   ├── ui/                    # the dashboard, plain HTML/CSS/JS (embedded via include_str!)
    │   │   ├── index.html
    │   │   ├── styles.css
    │   │   ├── words.js           # English and Arabic
    │   │   └── app.js
    │   └── tests/
    │       ├── engine_tests.rs    # the engine loop with a scripted brain and a mock computer
    │       ├── server_tests.rs    # access, origins, files and keys over real HTTP
    │       ├── chat_brain_e2e.rs  # a whole task with a chat page in a real Chrome
    │       └── mini_browser_e2e.rs # the dashboard: sign in inside the app, then work in a project
    └── teachflow-desktop/         # native desktop shell (tao + wry / GTK + WebKit)
        ├── src/main.rs            # starts the local server in-process, opens the app window
        └── icons/icon-{32..512}.png
```

---

## 2. Core systems (the five pillars)

| Pillar | Implementation |
|---|---|
| **Perception** | `teachflow-computer/src/perception.rs` + `browser.rs`: raw CDP snapshot script extracts visible text, interactive elements (`e1…`), roles, labels, bounds, page state, content hash, and screenshots. |
| **World Model** | `teachflow-core/src/types.rs` + `world.rs`: task spec, goal graph, facts with statuses (`confirmed/inferred/unknown/conflicting/outdated`), evidence, blockers, artifacts, tabs, permissions, execution history, cycle, feedback. |
| **Reasoning** | `teachflow-core/src/intent.rs`, `planner.rs`, `protocol.rs`, `context.rs` + `teachflow-app/src/brain.rs`: intent baseline + brain analysis merge, dynamic plan updates, context-budgeted prompts, strict JSON decision protocol. |
| **Execution** | `teachflow-computer/src/controller.rs`, `browser.rs`, `screen.rs`, `files.rs`, `terminal.rs` + `teachflow-app/src/engine.rs`: permission-gated actions against real Chrome, Teachflow's own screen, workspace files, and terminal. Sign-ins go through `teachflow-app/src/signin.rs` + `vault.rs`. |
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

CI (`.github/workflows/ci.yml`) runs all tests on every push with a real Chrome and with bubblewrap, and opens the real desktop window. On a machine without Chrome or bubblewrap the tests that need them are skipped; set `TEACHFLOW_REQUIRE_CHROME=1`, `TEACHFLOW_REQUIRE_SANDBOX=1` or `TEACHFLOW_REQUIRE_XVFB=1` to make them fail instead.

---

## 4. Quick start

### Download (Linux x64)

Every push builds a download whose name carries its version and build commit — `teachflow-linux-x64-v0.4.0-1a2b3c4`, for example — so a new download is never confused with the previous one. Open the newest green run under **Actions** and take that artifact from **Artifacts** (GitHub asks you to sign in). Then:

```bash
sudo apt install libwebkit2gtk-4.1-0 xvfb bubblewrap   # and Google Chrome or Chromium
NEWEST_ZIP=$(ls -t teachflow-linux-x64*.zip | head -n 1)
echo "Using: $NEWEST_ZIP"
rm -rf teachflow-update && mkdir -p teachflow-update
unzip -o "$NEWEST_ZIP" -d teachflow-update
tar xzf teachflow-update/teachflow-linux-x64-*.tar.gz -C teachflow-update
./teachflow-update/teachflow/teachflow-desktop
./teachflow-update/teachflow/teachflow --version   # prints the exact build tag
```

The same tag (`v0.4.0 · 1a2b3c4`) sits next to the **Teachflow** name in the app's sidebar, so the running app always shows which build it is.

### Using it

1. Click **Choose an AI chat** in the message box. The browser opens inside the app.
2. Pick a chat, or type the address of another one, and sign in there. Teachflow notices when you are in, and the browser goes to the background.
3. Write what you want. **Open folder** chooses the project it works in.
4. Each step appears in the conversation; click one to see its output or its diff. **Changes** shows all changed files, **Plan** the plan.
5. Write while it works to steer it. `Esc` stops it. The next message continues the session.

The button left of the model sets how much it may do by itself: **Automatic** works on files and asks before commands, **Ask first** asks before every change, **Run commands too** does not ask for commands either.

What the extra packages do: `xvfb` lets Chrome run normally without showing windows. Without it Chrome runs in its windowless mode, which some chats refuse; the button at the right of the address bar shows Chrome in a window of its own instead. `bubblewrap` confines terminal commands to the project folder.

### Desktop app from source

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
- opens its own native GTK/WebKit window (built with `tao` + `wry`) titled **Teachflow** with the app icon, taskbar/dock entry (`StartupWMClass=teachflow-desktop`), clipboard support and an English or Arabic UI — no address bar, no browser tab; closing the window stops the server and exits the app,
- navigates only to the local UI origin; `target="_blank"` links open in the system browser via `xdg-open`.

Defaults on desktop: the first project is `~/Teachflow` (override with `TEACHFLOW_WORKSPACE`, `TEACHFLOW_DESKTOP_WORKSPACE` or `--workspace`). Its `.teachflow` folder holds the browser profile with your sign-ins, the sessions and the settings.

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
- The same dashboard as in the desktop app, in your browser. It is embedded in the binary (no Node/asset build).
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

Known sites: ChatGPT, Gemini, DeepSeek, Claude. Any other AI chat website can be a provider too: type its address on the start page (or in the address bar), sign in once, and it works as the brain; it stays in the provider list afterwards. The provider can be changed any time — even mid-task; the running task continues with the new chat. Sign-in pages may offer "Continue with Google" and similar buttons, which Teachflow can press for you. For long tasks, prefer an official API model (Settings → API model; one tap fills in DeepSeek or OpenAI) over a web chat: it is faster, answers in cleaner JSON, and cannot put your web account at risk. Teachflow can also run a model on this computer instead — its own built-in model, inside the app itself: choose **Use the model inside Teachflow** on the start page (or leave the brain unchosen; Teachflow prepares it by itself). The weights (about 1–2 GB, sized for your RAM) download once into Teachflow's own folder and inference runs in-process on your CPU — no other program to install, start or sign in to. Already running Ollama? The Ollama button in Settings — or **Link Ollama on this computer** on the start page — connects in one tap: Teachflow asks the running server which models it has, picks `qwen2.5:3b-instruct` when present, verifies the link, and only then makes it the brain (a dead address says how to start the server instead of failing silently). Want Teachflow to figure out how, then do the work itself? Press **Make a plan** under the message box, say the goal (for example "make a low-poly wooden chair in Blender"), and Teachflow asks the brain for a step-by-step plan plus a ready script when one fits — review both, press **Do it on this PC**, and it executes: for Blender it writes the script to `~/.teachflow/plans/<goal>/`, runs it headless to verify, then opens Blender showing the result (the .blend and a preview PNG land beside the script). Every plan runs the same hundred-step lifecycle Teachflow uses for everything — safety routing, token budgeting, acceptance criteria written before execution and verified against real artifacts afterwards — with an **effort** tier (low → max) that scales the step/token budgets and how strictly results are checked; the full step trace comes back with each plan. Expect minutes per step on a low-end CPU; the learning kernel records every outcome either way. On a local address Teachflow asks the server for strict JSON output, allows long answers time (30 minutes), and keeps the prompt shorter; `teachflow doctor` reports whether the local server answers and which models are downloaded. Expect minutes per step on a low-end CPU with a 3B model; 1.5B answers faster but less reliably (Teachflow retries malformed JSON). Switching provider mid-task works for API/local models too.

### Squeezing a bigger brain onto a small PC

Compression is real, and it has hard limits. The techniques that exist today:

- **Quantization (GGUF)** shrinks weights from 16-bit to 4-bit (`Q4_K_M`, ~4.5 bits/weight) with little quality loss — the sweet spot. `Q2`/`IQ2` squeeze 2-3x further but the answers turn foggy; `Q8` looks perfect and runs about half as fast per token for no visible gain. This is what `ollama pull qwen2.5:3b-instruct` already does.
- **BitNet b1.58 (1.58-bit)** is the newest trick: every weight is only -1, 0 or +1 (ternary), trained that way from the start. Microsoft's 2B model is a ~1.1 GB file using ~1.2 GB RAM total and runs several times faster per token than a same-size 4-bit model through `bitnet.cpp` (or llama.cpp's ternary kernels) — serve it with e.g. `llama-server -m BitNet-b1.58-2B-4T.gguf --alias BitNet-b1.58-2B-4T --port 8080 -c 4096`, then use the BitNet preset in Settings. Catch: it is English-strong with a small 4k context, and plain Transformers get none of the speed — the gain lives in the special kernels, not the file alone. Ollama's ordinary GGUF models are unaffected.
- **Distillation** is how small models got smart: a small model is trained to imitate a big one's answers. That is already baked into Qwen/Phi/Gemma smalls; it cannot be redone on a weak PC.
- **MoE (mixture of experts)** models activate only a few billion of their total weights per token, so a "30B" model can answer at 3B speed — but every weight must still fit in RAM, which rules them out when RAM is small.
- The wall is RAM bandwidth: each token reads (almost) the whole model once, so tokens/second ≈ bandwidth ÷ model size. On a hard disk the cliff is worse: if model + context does not fit in RAM, paging to disk makes it orders of magnitude slower, whatever the format. `teachflow doctor` prints your RAM/CPU/disk and recommends a size. Teachflow also caps local answers (temperature ≤ 0.3, at most 1600 tokens) because every token costs real seconds on a weak CPU.

Two ideas that do not exist yet, honestly: **quantum-logic compression** (no quantum hardware can run LLM inference today, and simulating one on an i3 is slower than the classical way), and a **brand-new programming language** for this (speed comes from hand-written SIMD kernels like GGML/bitnet.cpp, not from language syntax; an interpreted new language would run slower). The practical specialist route is a small coding-trained model (`qwen2.5-coder:1.5b` preset) plus Teachflow's prompt-level skills.

### An AI alive in the network: one brain, many weak machines

A model does not have to live on one machine. Systems like **Exo** and **Mesh LLM** split one model's layers across every nearby computer (automatic discovery on the home network), and **Petals** demonstrated the same idea across the whole internet with volunteer GPUs — a 176B model answering at about a step per second. Teachflow talks to any of them like an ordinary local server: point Settings → API model at the cluster's address (the Exo/Mesh presets, or another PC's LAN/Tailscale address such as `http://192.168.1.50:8080/v1`), and because Teachflow treats private-network addresses as local it asks for strict JSON, allows 30 minutes per answer and keeps replies short. `teachflow doctor` probes the address the same way.

Honest limits: the network joins the chain — every token crosses machines, so latency counts and a sleeping PC can stall or break the chain (Petals heals this by re-routing around offline nodes and recomputing their cache, at the cost of a pause); on a public swarm your text passes through other people's machines, so use trusted/private swarms for private work; and the cluster's total RAM still has to hold the model. What you gain is the weak-PC promise taken further: several old laptops together can hold and run a brain none of them could alone — no single machine is the brain; the network is.

### Advisor mode: ask the chat for the best plan, then apply it yourself

With **Advisor first** on (Settings), a task that uses a web chat changes shape. Teachflow first turns your goal into one plain question to the chat — *"What is the best way to do this? Give me a step-by-step plan"* — and takes back only the steps. From then on, the execution decisions are made by the API/local model saved in Settings (so the task details stay on this machine), guided at every step by that advisor plan. If no API/local model is saved, the chat itself executes, but still after the same plan-first consultation and with the plan attached to each decision. One honest limit: with a chat-only executor the step-by-step messages still happen — the saving is the single natural planning question instead of a whole-task dump; with a local executor the chat sees exactly one consultation per task. Advisor mode changes what the chat is asked; it does not disguise automation, and heavy automated use of any chat still belongs on an official API.

The dashboard has three themes (Settings → Theme), and skills: instruction files in `~/.teachflow/skills/<name>/SKILL.md` join the planning prompt when a task matches them. Examples ship in `skills/` and are installed automatically — comparing products, researching and summarizing, organizing files, UI design, coding, and decision-making among them — plus a logic-and-reasoning pack: critical thinking, deep root-cause analysis, first principles, Bayesian reasoning, fallacy checking, causal reasoning, Fermi estimation, MECE breakdowns, steelmanning and premortems, systems thinking, argument mapping, counterfactuals, calibrated confidence, self-evaluation, structured-output reliability, discernment nudges, and a skill-authoring skill. The imported ones are condensed adaptations of public GitHub skills — `critical-thinking-discussion` and `deep-resolve` from axot/agent-skills (methods distilled in our own words, as that repo carries no licence file), `discernment-nudge` from anthropics/skills, and `structured-output-reliability`/`llm-as-judge` from cobusgreyling/agent-skills (Apache-2.0); the rest formalize the standard reasoning canon. Every skill is kept short (about 2k characters) so even a small local model can use the two that match a task. A coding pack sits alongside the general coding skill — test-driven development, systematic debugging, verification before completion, code review in both directions, implementation planning, git workflow, secure coding, performance profiling by measurement, API design, documentation and ADRs, and reading codebases — condensed from obra/superpowers and addyosmani/agent-skills (both MIT). Skills form a small linked network: a skill may declare `links:` in its front matter, and linked skills spread into the planning prompt after a primary match — association, the way memory recalls related knowledge — full text while the block stays small, pointers beyond that. The brain also plans against a **workspace map** built locally at task start (every folder and file with types, sizes and first headings, about 6k characters): it can reason about the whole codebase without any file contents being sent to a chat, and reads individual files only when a step needs them. `docs/SKILLS_CATALOG.md` indexes 200+ public skills worth importing next (index only — installing all of them would flood the matcher; import the few your work needs with the authoring-skills skill). In Automatic mode Teachflow does not stop to ask (clarification questions, optional sign-ins and the computer-access question are all answered by continuing); it only pauses where a human is genuinely required, such as a robot check on a page.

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
| `/`, `/app.js`, `/words.js`, `/styles.css` | GET | The dashboard |
| `/api/state` | GET | Sessions, projects, settings, open chats |
| `/api/messages` | POST | `{text, session_id?, folder?}` — starts a task, steers the running one, or answers its question; `409` with `code` `busy` or `choose_model` |
| `/api/sessions/{id}` | GET, DELETE | A session with its turns; `live` is set while a task runs in it |
| `/api/sessions/{id}/changes` | GET | Diffs between the files now and before the session |
| `/api/projects`, `/api/projects/forget` | POST | `{path}` — add a folder, or take it off the list |
| `/api/folders?path=` | GET | Names of the folders inside a folder |
| `/api/model` | POST | `{kind: "chat", url}`, `{kind: "http", base_url, model, api_key?}` or `{kind: "demo"}` |
| `/api/permissions` | POST | `{approval_mode?, auto_approve_terminal?}` |
| `/api/browser/view`, `/hide`, `/page`, `/picture?after=`, `/input`, `/go`, `/separate`, `/chats/{id}` | | The mini browser: choose the page, its address, pictures of it, mouse and keyboard, back and reload, separate window, close a chat |
| `/api/control/{pause\|resume\|stop\|take\|return}` | POST | Live control |
| `/api/approvals` | POST | `{id, approved, note?, nonce}` — nonce is required and must match the current turn |
| `/api/prompts` | POST | `{id, answer, nonce}` |
| `/api/events` | GET | Server-Sent Events: `turn`, `session`, `browser`, `settings` |
| `/api/screenshots/{name}?session=` | GET | Screenshot of a session's project (name validated, no traversal) |
| `/api/files?path=&session=` | GET | A regular file inside a session's project (max 20 MB); not Teachflow's own state; HTML and SVG are shown without scripts |

---

## 7. Safety model

The brain only proposes. These rules are checked in code before anything runs.

- **No CAPTCHA/Cloudflare/anti-bot bypass, no stealth flags.** Sign-ins, CAPTCHAs and permission walls are handed to you, and the brain cannot mark them as solved.
- **Secret / OTP fields are always denied**, regardless of approval mode.
- **The brain's site is off-limits** to the agent, in every tab, and so is every sign-in window it opens.
- **New sites need approval**, whether they are opened, navigated to, or reached through a link. Sites you name in the goal or as the start address are already allowed.
- **Consequential controls need approval**: buying, ordering, subscribing, confirming, deleting, publishing, sharing access (English, Arabic, French), any button that submits a form that is not a search, and Enter outside a search box. Publications also use up a budget.
- **Every terminal command needs approval** unless you pass `--auto-approve-terminal`. Clearly destructive commands are refused even then. Commands do not see API keys or tokens from the environment, and stopping a command stops everything it started.
- **Terminal sandbox (Linux with bubblewrap)**: approved commands can write only inside the workspace and cannot see the browser profile or key folders such as `~/.ssh`. They can still use the network. Without bubblewrap there is no sandbox; `teachflow doctor` tells you which it is.
- **Files**: only the project folder, unless `--allow-outside-workspace` is on. `.teachflow` (browser profile, sessions, checkpoints) is closed to the agent from every project.
- **Mini browser**: what you type there goes straight to Chrome. It is not stored, logged or shown to the brain. While the agent uses a page, your clicks are held back until you pause it or take over.
- **Web pages are data**: page text, files and command output are marked as untrusted in the prompt. This lowers the risk that a page gives the brain orders; the approvals above are what contains it.
- **Local server**: access token, same-origin and host-name checks, API keys never sent to clients and never to an address other than the one they were saved for.
- **Review mode** additionally puts every changing action behind an approval.

---

## 8. What has been tested

CI runs on every push:

- the unit and engine tests, and the server tests over real HTTP;
- a complete task in a real Chrome with a local chat page as the brain: sign-in, automatic start, an unusable answer and its correction, a link to a new site and its approval, verified completion, and a second start that is still signed in;
- the dashboard with a real Chrome on a hidden display: signing in through a popup window inside the panel, a file changed in a project, its diff, a follow-up question, and a restart that is still signed in;
- the terminal sandbox with a real bubblewrap;
- the desktop window: it opens, loads the UI with its access token and reports back.

**Not tested: the real ChatGPT, Gemini, DeepSeek and Claude pages.** That needs accounts.

---

## 9. Limitations & remaining work

- **Chat sites change their pages.** Each known site has its own selectors plus general ones as a fallback (`chat_selectors_for_url` in `chat_brain.rs`). If a chat stops working, that is the place to look.
- **One task runs at a time.** Other sessions can be read meanwhile.
- **Changes** lists files that were written or edited directly. Files changed by a terminal command are not in it.
- **Google sign-in** may refuse a browser that is controlled by a program. Signing in with e-mail and password avoids that. Check whether the terms of your chat allow automated use.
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
