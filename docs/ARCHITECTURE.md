# Teachflow dashboard: architecture

Teachflow looks and works like OpenCode, Claude Code or Codex: projects and
sessions on one side, a conversation in the middle, a message box with a model
picker under it, and a panel for the changes.

One thing is different. Those tools reach a model through an API key. Here,
picking a model opens **a small browser inside the app**. You sign in to an
ordinary AI chat there, the browser goes to the background, and that chat steers
the work by answering with JSON.

## The window

```
┌───────────────┬───────────────────────────────────┬──────────────────────────┐
│ Teachflow     │ Fix the login test                │ Browser │ Changes 2 │ Plan│
│ + New session ├───────────────────────────────────┼──────────────────────────┤
│               │ ▌ the login test fails, fix it    │                          │
│ my-app        │                                   │   the mini browser:      │
│  ● Fix the …  │ I will run the test first.        │   sign in to the chat,   │
│    Add a page │ Run    cargo test login           │   or watch the agent     │
│               │ Edit   src/login.rs       +2 −1   │   work on a page         │
│ website       │                                   │                          │
│    New logo   │ The test passes now.              │                          │
│               ├───────────────────────────────────┤                          │
│               │ Ask for anything…              ↑  │                          │
│ settings      │ Automatic ▾   ● ChatGPT ▾   my-app│                          │
└───────────────┴───────────────────────────────────┴──────────────────────────┘
```

| In OpenCode, Claude Code, Codex | In Teachflow |
|---|---|
| Projects and sessions | The same. A session belongs to a project folder and can be continued |
| Conversation with tool lines | The same: text, then `Run`, `Read`, `Edit`, `Write`, `Open page`…, each one opens to show its output or its diff |
| Permission mode | `Automatic`, `Ask first`, or `Run commands too` |
| Model picker | Opens **the mini browser** instead of a list; the model is the chat you sign in to there |
| Review panel | `Changes`: every file the session changed, as a diff |
| Todo list | `Plan` |
| Message while it works | Goes to the running task as an instruction. `Esc` stops the task |

## Picking a model

```
click the model ─► the mini browser opens in the app ─► pick a chat ─► its page
                   (start page: ChatGPT, Gemini,                          │
                    DeepSeek, Claude, any address)                        │ you sign in
                                                                          ▼
      ● ready ◄── noticed by itself, the panel closes, the chat goes on behind it
```

A chat has one of these states, shown as a dot next to its name:

| State | Meaning |
|---|---|
| `opening` | The page is loading |
| `sign_in` | The chat has no message box yet: sign in |
| `guest` | It works without an account, but usually stops after a few messages |
| `challenge` | The site wants to check that you are human; only you can do that |
| `ready` | It can be the brain |
| `closed` | Pick it again to reopen it |

The sign-in lives in Teachflow's own browser profile, so it is still there the
next time. Teachflow opens the last chat again by itself.

## The parts

```
 dashboard (HTML/JS)
     │  JSON + events + pictures of the page + your clicks and keys
     ▼
 server.rs ──► sessions.rs   what was said and done, one file per session
     │
     ├──────► desk.rs        the picked model, the settings, the running task
     │
     ├──────► hub.rs         ONE browser for the whole app, one window per chat
     │          │
     │          ├─► chat_brain.rs   asks the chat, reads the JSON answer
     │          └─► view.rs         the mini browser: picture out, input in
     │
     └──────► engine.rs      the loop: ask the brain → check permission → act →
                 │           look at the result → ask again
                 ▼
              files · terminal · web pages
```

**`hub.rs`: the browser outlives the task.** Before, every task started its own
Chrome and closed it at the end. Now the app has one, and each task borrows it.
That is what lets the chat stay signed in and ready between messages.

**`view.rs`: a real browser, shown inside the app.** AI chats refuse to be put in
a frame, so the dashboard cannot embed them directly. Instead, Chrome sends
pictures of the page to the panel, and the panel sends your mouse and keyboard
back. Sign-in windows that the chat opens appear in the same place. The panel also shows the pages the agent works on, so you can watch, and
take over when a site wants *you* to do something.

**Where Chrome runs.** It must not put windows on your screen, but it must be an
ordinary Chrome. On Linux it runs on a hidden second display (`Xvfb`). Without
Xvfb it runs in Chrome's own windowless mode, which some chats do not accept.
*Open in a separate window* switches to a normal visible window.

**`sessions.rs`: conversations.** One file per session under
`<home>/.teachflow/sessions`. The next message in a session starts a new task
that knows what was asked, answered and changed before.

## What does not change

- The chat only *proposes*. The engine decides what is allowed, and shows you
  every terminal command before it runs.
- The agent can never touch the chat pages or the browser profile, from any
  project folder.
- What you type in the mini browser goes straight to Chrome. It is not logged,
  stored, or shown to the chat that steers the work.

## Limits

- One task runs at a time. Other sessions can be read meanwhile.
- `Changes` knows the files the agent wrote or edited itself, not those a terminal
  command changed.
- A signed-in chat page is made for people. When a site changes its page, the
  selectors in `chat_brain.rs` may need an update.
- An API key is still possible, as the second kind of model in the list.
