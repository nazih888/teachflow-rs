# Teachflow dashboard: architecture

Teachflow looks and works like OpenCode, Claude Code or Codex: projects and
sessions on one side, a conversation in the middle, a message box with a model
picker under it, and a panel for the changes. It is also a computer-use agent,
so the same window can carry out ordinary tasks on the computer and in the
browser.

Two things are different.

1. Those tools reach a model through an API key. Here, picking a model opens
   **a small browser inside the app**. You sign in to an ordinary AI chat
   there, the browser goes to the background, and that chat steers the work by
   answering with JSON.
2. When a task meets a site that wants a sign-in, you do not have to know
   anything about passwords or accounts. Teachflow finds the sign-in form,
   fills in what you saved for that site (or makes up a fresh login for it),
   asks you once, and remembers it.

## The window

```
┌───────────────┬───────────────────────────────────┬──────────────────────────┐
│ Teachflow     │ Book a table for two on Friday    │ Browser │ Changes 2 │ Plan│
│ + New session ├───────────────────────────────────┼──────────────────────────┤
│               │ ▌ book a table for two on friday  │                          │
│ my-app        │                                   │   the mini browser:      │
│  ● Fix the …  │ I will look for restaurants.      │   sign in to the chat,   │
│    Book a …   │ Open page   marrakech-food.ma      │   watch the agent work,  │
│               │ Click       Restaurants            │   or sign in to a site   │
│ website       │ Type        Friday                 │   by hand                │
│    New logo   │ 🔒 Sign in  marrakech-food.ma      │                          │
│               │                                   │                          │
│               │ The table is booked for 20:00.    │                          │
│               ├───────────────────────────────────┤                          │
│               │ Ask for anything…              ↑  │                          │
│ settings      │ Automatic ▾   ● ChatGPT ▾   my-app│                          │
└───────────────┴───────────────────────────────────┴──────────────────────────┘
```

| In OpenCode, Claude Code, Codex | In Teachflow |
|---|---|
| Projects and sessions | The same. A session belongs to a project folder and can be continued |
| Conversation with tool lines | The same: text, then `Run`, `Read`, `Edit`, `Open page`, `Click`, `Look at screen`…, each one opens to show its output or its diff |
| Permission mode | `Automatic`, `Ask first`, or `Run commands too` |
| Model picker | Opens **the mini browser** instead of a list; the model is the chat you sign in to there |
| Review panel | `Changes`: every file the session changed, as a diff |
| Todo list | `Plan` |
| Message while it works | Goes to the running task as an instruction. `Esc` stops the task |
| **Computer use** | Not in those tools. `Work on` in the message box chooses `Project folder` or `This computer`, and the agent can then open pages, click, type and work with files and programs outside any project |
| **Sign-in** | Not in those tools. A key button in the browser panel opens your saved sign-ins; when a task meets a login, Teachflow offers to fill it or to make a new one |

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

## Computer use

What you ask decides what the agent touches:

| You ask for | What happens |
|---|---|
| "fix the login test" | The coding agent works in the project folder: read, search, edit, run |
| "open youtube and play …", "find a flight and …", "fill this form" | The agent opens its own browser pages and uses them like a person: open, click, type, choose, scroll, upload, download. You can watch every step in the browser panel and take over at any time |
| "open the calculator and add 2 and 3", "put all the photos of Downloads in a folder called holiday" | The agent works on **this computer**: it starts programs, looks at the screen, clicks and types there, and works with files outside the project |

The scope picker in the message box (`Project folder` / `This computer`) shows and changes this; it applies to the next task:

| Choice | Meaning |
|---|---|
| `Project folder` (default) | Files and commands stay inside the project. Opening sites and following links is ordinary work and does not ask; anything sensitive still does |
| `This computer` | Files and commands may go outside the project. Programs can be started and the screen can be used |

When a request clearly needs the computer ("on my desktop", "open the app",
"in Downloads", the names of programs), Teachflow proposes `This computer` and
asks once, in the conversation, before the first such step. The agent itself
can only ask for it; you are the one who grants it.

**Working on a page.** The agent sees each page as a numbered list of the
things that can be used (links, buttons, fields) plus the text, and acts on
those numbers. After every action it looks again, so it works from what is
really on the page, not from a guess. Typing is by real key events and
pasting, so pages built like Google's sign-in forms accept it.

**Working on the computer.** There are two ways, tried in this order:

| Way | Needs | What the agent gets |
|---|---|---|
| The screen | Linux with `Xvfb`, `xdotool`, `scrot` | A picture of the screen with a numbered grid, the mouse position and the focused window. It clicks by number, types, presses keys and starts programs. Only windows that Teachflow started on its hidden display exist there, so your own windows are never touched |
| Programs and files | Anywhere | Start a program, run a command, read, copy, move and list files, with your permission |

Every step is a line in the conversation with its picture or output. Things
that are hard to take back need you: paying, sending, posting, deleting, and
every command unless you chose `Run commands too`.

## Signing in to a site during a task

```
 the agent meets a page that wants a login
        │
        ▼
 does a saved sign-in fit this site? ── yes ──► the card offers it (or uses it
        │ no                                        straight away, when you allowed that)
        ▼                                            │
        ▼                                            ▼
 "x.ma wants a login. What shall I do?"       the agent fills the form itself
  ○ Use my login: you type it once in         (never shown to the chat that
    this card, it is saved for next time        steers the work, never logged)
  ○ Make a new one: Teachflow fills the
    sign-up form with a name and a strong
    password it made up, and saves them
  ○ Sign in by hand: the page opens in the
    browser panel and you type there
        │
        ▼
 signed in ──► the task goes on. The browser profile keeps the session, and
               the sign-in is in your saved sign-ins, so the next task just uses it
```

What this is built on:

- **The agent recognises a login or sign-up form by itself**: a password
  field, an e-mail or user name field, a "log in" or "sign up" button. It
  reports the site instead of guessing.
- **A small vault** holds the sign-ins under `<home>/.teachflow/vault`, one
  encrypted file that only you can read. The key sits in the system keyring
  when there is one (GNOME Keyring, KWallet) and in a private file otherwise.
- **The card in the conversation is the approval.** Allowing it once lets the
  agent use that sign-in on that site for the rest of the task. Nothing is
  filled into another site, and a page that only pretends to be the site (a
  different address) never gets it.
- **The sign-ins never go to the AI chat.** The chat only ever sees
  `filled the password field` — never what was typed. The same holds for
  passwords you type by hand in the browser panel.
- **CAPTCHAs and codes are yours.** A "verify you are human" box or a code
  sent by e-mail or SMS is never solved by Teachflow. The page comes forward
  and you do that one step; the rest of the sign-up continues by itself.

This is what people mean by "Skyline"-style sign-in in OpenAI's agents, done
locally and for every site: the agent proposes, you approve once, the password
manager does the typing.

## Saved sign-ins

The key button in the browser panel opens them.

```
 Sign-ins                                         [ + Add ]
 ┌────────────────────────────────────────────────────────────┐
 │ marrakech-food.ma        sara@mail.com     used today   ✎  🗑 │
 │ github.com               nazih             3 days ago   ✎  🗑 │
 └────────────────────────────────────────────────────────────┘
 saved in ~/.teachflow/vault, encrypted
```

- Add and remove by hand, for any site. Passwords are never shown in the list.
- A sign-in made during a task lands here by itself, with a note that
  Teachflow made it.
- **The agent can never read this folder**, from any project folder, by any
  command or file action; the vault is decrypted in the app only, at the
  moment of filling.
- A password is never part of a session file, a log, a screenshot or a
  message to the chat.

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
     ├──────► vault.rs       saved sign-ins, encrypted; signin.rs decides
     │                       what to offer for a site and fills the form
     │
     └──────► engine.rs      the loop: ask the brain → check permission → act →
                 │           look at the result → ask again
                 ▼
              pages (browser.rs) · screen (screen.rs) · files · terminal
```

**`hub.rs`: the browser outlives the task.** Before, every task started its own
Chrome and closed it at the end. Now the app has one, and each task borrows it.
That is what lets the chat, and every site you signed in to, stay signed in
and ready between messages.

**`view.rs`: a real browser, shown inside the app.** AI chats refuse to be put in
a frame, so the dashboard cannot embed them directly. Instead, Chrome sends
pictures of the page to the panel, and the panel sends your mouse and keyboard
back. Sign-in windows that the chat opens appear in the same place. The panel
also shows the pages the agent works on, so you can watch, and take over when
a site wants *you* to do something.

**`signin.rs` and `vault.rs`: sign-in without knowing about passwords.** The
engine reports "this site wants a login"; the dashboard shows one card with
the choices; your answer goes to `signin.rs`, which fetches the saved sign-in
or makes a new one and fills the form through the browser adapter, field by
field, without the values ever passing through the engine's state.

**`screen.rs`: the screen.** A hidden second display of Teachflow's own
(`Xvfb`), where the browser already runs, can also hold the programs the agent
starts for you. Pictures come from `scrot`, clicks and keys go through
`xdotool`, and the same mini browser panel shows the screen, so you can watch
and take over. Windows that you opened yourself on your real screen are not
part of this.

**Where Chrome runs.** It must not put windows on your screen, but it must be an
ordinary Chrome. On Linux it runs on a hidden second display (`Xvfb`). Without
Xvfb it runs in Chrome's own windowless mode, which some chats do not accept.
*Open in a separate window* switches to a normal visible window.

**`sessions.rs`: conversations.** One file per session under
`<home>/.teachflow/sessions`. The next message in a session starts a new task
that knows what was asked, answered and changed before, including which site
the agent signed in to.

## What does not change

- The chat only *proposes*. The engine decides what is allowed, and shows you
  every terminal command before it runs.
- The agent can never touch the chat pages, the browser profile or the saved
  sign-ins, from any project folder.
- What you type in the mini browser goes straight to Chrome. It is not logged,
  stored, or shown to the chat that steers the work.
- Nothing is filled into a password field without your approval in the card,
  and only on the site the card named.

## The desktop app

`teachflow-desktop` is the dashboard in a window of its own: a native window
with its own icon and taskbar entry, no browser bar. It starts the local
server on a free loopback port, opens the window on it, and closes Chrome
properly when you close the window, so sign-ins are saved.

| System | Desktop app |
|---|---|
| Linux | `teachflow-desktop`: GTK/WebKit window. The download contains it, with an installer that adds it to the app grid |
| Windows, macOS | Not built yet. The same dashboard works in a browser through `teachflow serve` where the command line builds |

Building the download is a GitHub Actions job (`Linux download`): it builds
the desktop window and the command line, packs them, and a second job unpacks
the result on a clean machine and opens the window there.

## Limits

- One task runs at a time. Other sessions can be read meanwhile.
- `Changes` knows the files the agent wrote or edited itself, not those a terminal
  command changed.
- A signed-in chat page is made for people. When a site changes its page, the
  selectors in `chat_brain.rs` may need an update.
- An API key is still possible, as the second kind of model in the list.
- The screen needs Linux with `Xvfb`, `xdotool`, `scrot` and `openbox`. Without them the
  agent still uses pages, files and commands, and says so when you ask for
  something on the screen.
- A site that insists on a phone number, an e-mail link or a CAPTCHA needs you
  for that step.
- A new login can be refused by a site that does not accept made-up accounts;
  then Teachflow offers to use your own login instead.
