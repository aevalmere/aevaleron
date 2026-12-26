# Lane note: liquid-L3 (Aevalsistant's core inside Aevaleron)

Branch rust/liquid, crate src-tauri. This lane ran twice: the first run wrote almost all of it and was stopped mid-edit; the second fixed the one file that did not compile (agents/sound.rs), cleared the lints and formatting in the lane's files, ran the tests and wrote this note.

## What changed

- New: src/agents/cli.rs (command line client), cmd.rs (command pipe, the request, every decision an agent command comes to), holds.rs, worktime.rs, apps.rs, sound.rs; assets/sounds/{marimba,bell,harp,blip}-{done,needs-you}.wav (the Glass pair, done.wav and needs-you.wav, was already there).
- Changed: src/agents/mod.rs (preferences, command handling, countdown, queue, tick thread, tray view, time worked, channels), sessions.rs (reminders, turn length, finding a session by pid or folder, blockers), native.rs (pipe client, process list, do-not-disturb, console output), power.rs (sleep, restart, shutdown behind the `PowerOs` seam; `at_expiry`), ipc.rs (new channels), src/tray.rs (status line, apps, holds, Today, problems, "Cancel the <kind>", tooltip), src/lib.rs (command-line dispatch at the top of run(), agents::on_exit() in the exit path), src/updater.rs (one line in restart(): waits while agents::holds_update()).

## Contract other lanes can rely on

### Command line (client mode, src/agents/cli.rs)
Runs before anything else in run(), opens no window, exits with the code. Exit codes: 0 done, 1 when the reply starts with "Refused" or "Not shown", 2 for a bad command (usage text on stderr) or when the app is not running ("Aevaleron is not running." / "Aevaleron did not answer.").
- `--awake <30m|2h|1h30m|45|on> [reason]`: "Keeping the computer awake for 2h 0m (reason)." / "Keeping the computer awake until you run --awake off." / "Refused: agents may not keep this computer awake (Aevaleron settings)."
- `--awake off`: "Released." / "Nothing to release."
- `--sleep | --restart | --shutdown`: "<Title> unless the user cancels." / "Refused: agents may not <verb> this computer (Aevaleron settings)." / "Refused: a <kind> is already pending." / "Refused: still busy: a, b."
- `--notify <title> [detail] [--needs-you]`: "Shown." / "Not shown: notifications are off (Aevaleron settings)." / "Not shown: the user is already looking at it."
- `--status`: "Aevaleron <version>: <reason or idle>[, agent watching off|, keep-awake off]. Notify: <always|if needed|agent decides|never>[. A <kind> is pending]."
- `--agent <id>` and `--needs-you` may stand anywhere. Durations: 1 minute to 24 h.
- `--uninstall-agents` is dispatched in lib.rs to crate::agents::uninstall::run() (lane L4's, present and compiling).

### Command pipe (src/agents/cmd.rs)
`\\.\pipe\aevaleron.agents.<lowercase username>.cmd`, message mode, one JSON request, one text reply, 2 s client timeout, 1 MB request cap. Served beside the hook pipe from agents::setup. Request (camelCase): {cmd:"agent", action:"awake|release|sleep|restart|shutdown|notify|status", minutes, reason, title, detail, needsYou, agent, pwd, host, hwnd, pid, pidStart}.

### Preferences (store object "agents", camelCase; set through agents:set)
Existing keys unchanged. New keys and defaults: notifyAway false; minTurn 0 (0..3 = any, 1, 5, 15 min); remind false; remindAfter 1 (0..2 = 2, 5, 10 min); soundStyle 0 (0..4 Glass, Marimba, Bell, Harp, Blip); volume 2 (0..4 Quiet, Soft, Normal, Loud, Max); watchApps [{name:"blender",label:"Blender",on:true}]; watchAppsOn true; agentAwake true; agentSleep true; agentPower false; agentDecides false; agentGuide true; freebuff true. Internal, not writable from a page: lidSaved, offered, takenOver. Numbers out of range are clamped. The four notify modes are three switches: agents:get returns `notifyMode` (0 always, 1 if needed, 2 agent decides, 3 never) and agents:set {notifyMode: n} writes it, by setting notifyDone, notifyNeedsYou and agentDecides (always = done on, needs-you on; if needed = done off; agent decides = done off and agentDecides on; never = both off).
Preferences are parsed once per change (a cache in agents::prefs()), not per tick.

### Time worked (store key "agentsTime")
{"day":"yyyy-mm-dd","today":{"agent:<id>":secs,"app:<name>":secs},"total":{...}}. Credited on each sweep, 60 s cap per step, rolled over at the day change, saved every minute, when the tick thread ends, on sleep and on exit. A change another part of the app makes to the stored value (takeover) is merged, not overwritten.

### Channels (src/agents/ipc.rs)
- agents:get -> {prefs, agents:[{id,name,found,on,connected,note,error}], aevalsistant, chatProblem, hasLid, notifyMode, notifyModes[4], soundStyles[5], volumes[5], time, and the live part: working, awake, screenOn, status, reason, sessions:[{session,label,status,canJump}], moreSessions, openApps:[{name,label,since}], holds:[{key,label,reason,since,until,left}], countdown:{kind,due,label}|null, today, problems:[text]}.
- agents:set {key: value, ...} -> same as agents:get. With {"do": verb, ...} it runs one of the actions below under this channel's name.
- agents:apps {background?: bool} -> {apps:[{name,label,windowed,watched}]}; windowed apps first, background processes only with background:true.
- agents:watch {name, label?, on?, remove?} -> same as agents:get.
- agents:time -> {day, todayText, totalText, rows:[{key,label,kind:"agent"|"app",today,total}]} (seconds).
- agents:time-reset -> the same, emptied.
- agents:release {key} -> {ok}. agents:cancel -> {ok} (calls off a countdown). agents:chime {needsYou?, style?, volume?} -> {ok} (for trying a style or volume).
- agents:dismiss now dismisses only the card that is up; queued needs-you cards show next.
- Card payload (agents:card event) gained: action ("open" | "settings" | "cancel"), power ({kind, due} for a countdown card, else null), fromAgent, queued (needs-you cards waiting under this one). A click on a card whose action is "cancel" calls off the countdown (agents:open handles it).

### Events sent to Settings
agents:state (the agents:get payload, after hooks or chats change) and agents:live (the live part only, when the tray is brought up to date).

### Behaviour
- Holds: keyed by pid and start time, else by folder; timed or open-ended with a 24 h cap; dropped when the pid dies, by --awake off, from the tray, or agents:release. They count for keep-awake, screen and lid, and block a sleep, restart or shutdown asked by someone else.
- Sleep 15 s, restart and shutdown 60 s countdown card; cancelled by a click or the tray's "Cancel the <kind>"; blockers and the settings gates are checked again at expiry. OS calls go through power::PowerOs (power::Windows in the app, a fake in tests).
- Notify rules: Prefs::wants, minTurn (finished cards only), notifyAway (no card when that session's window is in front), reminders every remindAfter while a session still needs you.
- Watched apps: apps::matches (name equals the process stem, or the stem starts with the name followed by one of - _ . or a space, so "blender" matches blender-launcher but not blenderbot); an open watched app counts as activity.
- Chimes: newer cuts off the last (one PlaySound per process); silent while Windows reports busy, full screen or presenting; none for info cards.
- Tick thread ("agents-tick") exists only while there is something to look after: 250 ms while a card or countdown is up, 5 s while something is active, 15 s while sessions are known or apps are watched, otherwise it ends and agents::kick() starts it again. With agents.enabled off and no card, no thread runs.
- Updates: updater::restart waits while agents::holds_update() (a busy session or a card up); agents calls updater::idle when both are over.
- Exit: agents::on_exit() restores the lid setting, lets go of the power request and saves the time worked.
- Tray: agents::tray_view() -> TrayView {status, rows, more, apps, holds, today, problems, cancel, tip}; menu ids agents-today, agents-cancel, and hold rows that release on click.

## Verified, and how

- `cargo-env.ps1 <worktree> check --all-targets --color never`: finished, exit 0.
- `cargo-env.ps1 <worktree> clippy --all-targets --color never`: exit 0, no warning in this lane's files (remaining warnings: store/mod.rs:585, selftest/shots.rs, specs.rs take_over unused, which belong to other lanes). The wrapper cannot pass `-- -D warnings` (PowerShell rejects the bare `--`), so warnings were read from the output instead.
- `cargo-env.ps1 <worktree> test --color never --lib agents::`: 143 passed, 0 failed (covers duration parsing, hold expiry, blockers, notify rules, app match rule, time credit and rollover, volume scaling, the command pipe round trip on uniquely named pipes, the queue, the load and tick decisions).
- `cargo-env.ps1 <worktree> test --color never --lib tray::`: 15 passed, 0 failed.
- rustfmt (edition 2021) over each of this lane's files by stdin, so other lanes' modules were not touched.

## Not verified

- Nothing was run as an app: the command-line client against a live Aevaleron, the countdown card on screen, real sleep, restart and shutdown, chime playback and the tray menu were never exercised by hand. The decisions are covered by unit tests; the Win32 calls behind them are not.
- The full test suite was not run, only agents:: and tray::.
- Idle cost was reasoned from the Load tests, not measured.
- `cargo fmt --all --check` still reports other lanes' files (glass/*, chats.rs, specs.rs, freebuff.rs, guide.rs, takeover.rs, uninstall.rs, selftest/shots.rs, shell/platform.rs, shell/sys.rs, ui/glass.rs).

## Requests

- Settings lane: build controls for the new keys above and the picker on agents:apps / agents:watch; the notify choice writes notifyMode.
- Card lane: draw `action`, `power` (a countdown to `due`, epoch ms), `fromAgent` and `queued` from the card payload.
- Integration: the wrapper script should accept `--` so clippy can run with -D warnings.
