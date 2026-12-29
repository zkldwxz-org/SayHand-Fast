# SayHand settings

For the user's own AI or agent: read this first, then edit `settings.toml` in the same folder. Every update writes this file anew, so do not edit it.

## How to change something

1. Ask the user what they want to achieve. Do not change many things at once.
2. Change only the line in question and keep all others, with their comments. If a setting is not in the file, add it under its `[...]` section.
3. A setting that starts with `# ` is not in use. It counts once the `# ` is gone.
4. SayHand reads the file again by itself once it is saved; if it is working, it finishes first. After a mistake the top of the screen says what is wrong. Correct it and save again.
5. Tell the user which line you changed, and what it was before.

What not to do:

- Never write an API key into `settings.toml`, and do not ask the user to send you one. They enter it themselves in the settings window under Account.
- Do not edit the files in `defaults\`. They only serve to compare with what the user has changed.
- `ask_first` and `[budget]` are about safety and cost. Change them only when the user clearly asks for it.

If something is broken: "Restore defaults" in the settings window. The files as they were go to `backup-<time>\`; the connected accounts and the chosen model stay.

## What to change for what

| Wanted | Change |
|---|---|
| Start earlier | lower `[live] act_gate` and `ask_every_ms` |
| Wait until I have finished | `act_gate` up to 0.8, `ask_every_ms = 0`, `pause_ms = 1200` |
| Cheaper (GPT) | `[provider.openai] tier = "default"`, which is "Normal" in the settings window: half the price per token, may be slower |
| Faster tail latency (DeepSeek) | `[provider.deepseek] twice = true`: send every screenshot request twice and take the quicker answer, at about twice the cost |
| More careful, even if slower | `effort` of the model in use to `low` or higher |
| A limit per day | `[budget] daily_usd` |
| Ignore what others say | raise `[live] gate` (just talk, GPT) or `deepseek_gate` (just talk, DeepSeek) |
| It does not react to me | lower the same one |
| Certain names are misheard | put them into `[transcribe.openai] keywords` |
| Do not go on by itself after I touched the mouse | `[session] go_on_s = 0` |
| Do not record what I did with it | `[memory] keep_days = 0` |
| Lines are broken when it draws | raise `[mouse] stroke_ms` |

Wishes such as "talk less", "ask me more often" or which browser to use do not belong here. They go under Preferences in the settings window, or the user simply tells SayHand.

## All settings

Defaults are in brackets.

### [app]

- `language` (`"auto"`): the language of the interface and of what it writes to the user. `auto` follows Windows, `zh`, `en`.

### [memory]

Preferences and history are kept on this PC only, in `%USERPROFILE%\.sayhand`.

- `keep_days` (7): how many days the history is kept. 0 records nothing. Preferences are not affected and never expire.

### [model]

- `provider` (`"openai"`): which model works. `openai`, `deepseek`, or the name of a custom `[provider.<name>]`.
- `session` (true): keep one conversation going. false: every request explains everything anew, slower and more expensive.
- `quick` (GPT false, DeepSeek true): open apps with a separate request without a screenshot, about 0.5 s faster.
- `film` (true): the model may look at what appeared and vanished a moment ago. Kept in memory only, up to 96 MB.
- `max_parallel` (GPT 1, DeepSeek 3): how many requests may run at once while the user is speaking.
- `hedge_ms` (8000): when a request shows no activity for so many milliseconds, send another one and take the quicker answer. 0 turns it off.

### [provider.openai] and [provider.deepseek]

- `auth` (`"api_key"`): GPT only. `chatgpt` uses a ChatGPT plan; the user signs in in the settings window first.
- `model` (`"gpt-6.1-terra"`, `"deepseek-flash"`): the model. It must be able to see images.
- `effort` (`"none"`): how long it thinks before each step. GPT: `none`, `low`, `medium`, `high`. DeepSeek: `none`, `low`, `high`, `max`. Higher is slower.
- `think` (`"medium"`, `"high"`): how long it thinks before the first step when that needs a plan. `none` turns it off.
- `tier` (`"fast"`): GPT only. `fast` is "Fast" in the settings window and `default` is "Normal". The only difference is whether requests ask for the fast mode.
- `small_height` (600, 0): size of the screenshots, as the height of a 16:9 picture. 0: the largest size the model takes.
- `keep_tokens` (32000, 48000): drop old screenshots when the conversation gets longer than this. DeepSeek is sent the whole conversation every time, so more makes every step slower, and less makes it forget what it has read.
- `url`, `key_env`: the address of the service, and the name of the key. `key_env` is a name, not the key itself.
- `live` (`""`): how to talk. `""`: hold a key. `"gpt-live-1.2"`: just talk, a speech model of OpenAI listens all the time, USD 0.05 per minute, needs an OpenAI key. `"deepseek"`: just talk, for DeepSeek only, nothing is sent while nobody speaks.
- `transcribe` (`"openai"`, `"deepseek"`): who writes down what is said. Not used with `live = "gpt-live-1.2"`.

DeepSeek only:

- `show_press` (true): after a click that changed nothing, attach an enlarged picture of that spot.
- `ahead` (false): think about the first step while it is still being decided whether the user has said enough.
- `second_look` (true): look at an enlarged picture before clicking something narrow, such as an icon; about 1 s more.
- `twice` (false): send every request with a screenshot twice at the same time and take the quicker answer, at about twice the cost. Also disables the automatic re-ask after a screen finishes settling (`ask_afresh`).
- `plain_after_ms` (0): if nothing has happened after so long, ask again without thinking. 0 turns it off.
- `halves` (false): attach enlarged left and right halves of the screen every time.

`preset` from earlier versions means nothing any more and can be deleted.

### A model of your own

Choose any name and write `[provider.<name>]` with `api = "openai"` or `"deepseek"` for the protocol. What you leave out is taken from that protocol's defaults. `price = { input = , cached = , written = , output = }` is in USD per million tokens and only serves to estimate the cost. Then set `[model] provider` to that name. Its prompts are in `prompts\<name>\`.

### [live]

When it starts to act. "Just talk" means: only when `live` is not empty.

- `watch` (false): just talk, GPT: stream the screen to the speech model as well, USD 0.02 per minute more.
- `decide` (`"gpt-6-luna"`): the model that decides whether to plan before the first step.
- `gate` (0.6): just talk, GPT: how sure it has to be that the user means it, 0 to 1.
- `deepseek_gate` (0.5): the same with `live = "deepseek"`.
- `act_gate` (GPT 0.6, DeepSeek 0.3): just talk, GPT: how sure it has to be that something can be done now, 0 to 1.
- `ask_every_ms` (GPT 2000, DeepSeek 1000): while the user is speaking, check at least this often whether something can be done. 0: not by the clock; otherwise 500 to 60000.
- `pause_ms` (700): check after a pause of this length, 200 to 10000.
- `open_apps` (false), `open_gate` (0.8): let the speech model say which app to open, and how sure it has to be. This sends the names of the apps in the start menu to OpenAI.
- `open_task` (true): while a task is going on, everything that is said goes to the model. false: `gate` always decides.
- `task_talk_s` (120): after so many seconds of talk that has nothing to do with the task, `gate` decides again. 0: never.
- `task_quiet_s` (600): after so many seconds of silence a task with a name is over. 0: never.

### [transcribe.openai] and [transcribe.deepseek]

- `streaming_model` (`"gpt-live-transcribe"`): writes while the user speaks. `""`: write at every pause instead.
- `streaming_delay` (`"low"`): `minimal`, `low`, `medium`, `high`, `xhigh`. Less is quicker and mishears more.
- `model` (`"gpt-transcribe"`): writes down a whole recording when the other one fails.
- `languages` (`["zh", "en"]`): the languages that are spoken. `[]`: detect.
- `keywords` (`[]`): names to spell correctly, such as `["DaVinci Resolve"]`.
- `usd_per_hour`: only to estimate the cost.

### [mouse]

- `speed` (`"fast"`): how fast the pointer moves, `fast` or `slow`.
- `size` (20): size of the pointer, 12 to 64.
- `rest_s` (4.0): after so many idle seconds the pointer returns to the ball.
- `still_ms` (50): the user's mouse has to be still for so long before it is borrowed.
- `patience_ms` (2000): give up on a click if the mouse is not free for so long.
- `stroke_ms` (60): the least time for each short piece of a line when it draws, 20 to 120.

### [screen]

- `stop_button` (true): show the task and a stop button at the top of the screen. SayHand always shows them when it was opened with a double-click.
- `jpeg_quality` (85): quality of the screenshots, 1 to 100.
- `fps` (30): how often the screen is captured on this PC, 1 to 60 times a second.
- `quiet_ms` (150), `first_change_ms` (350), `max_settle_ms` (1500): waiting for the screen after a step: how long it has to be still, how long to wait for the first change, and at most.

### [session]

- `ask_first` (true): ask the user before sending, deleting or paying.
- `go_on_s` (3.0): after the user touched mouse or keyboard, carry on once they have been still for so many seconds. 0: wait for their words.
- `task_clear_s` (45): a task without a name is over after so many idle seconds.
- `wait_screen_s` (600): while waiting for the screen to change, look again after so many seconds at the latest.
- `away_s` (1800): disconnect after so many seconds without speech or input. 0: never.

### [hotkeys]

- `talk` (`"f8"`): the key to hold while talking. One key: `f1` to `f24`, `insert`, `home`, `end`, `pageup`, `pagedown`, `pause`, `scrolllock`, `printscreen`, `menu`, `right_ctrl`, `right_alt`, `mouse4`, `mouse5` (the side buttons). Or modifiers together: `ctrl+alt`, `ctrl+win`, `alt+shift` and so on.
- `toggle` (`"ctrl+alt+shift+f9"`): start or pause.
- `confirm` (`"ctrl+alt+shift+enter"`): confirm a step that cannot be undone.

Pressing Esc twice always stops it. That cannot be changed.

### [audio]

- `microphone` (`""`): part of the name of the microphone. Empty: the default one of Windows.

### [budget]

These go by the estimated cost, not by the bill.

- `daily_usd` (0.0), `total_usd` (0.0): stop at so many USD per day, and in all. 0: no limit.

### [log]

- `dir` (`"logs"`): where the logs are, relative to `settings.toml`.
- `text` (false): write what was said and typed into the log.
- `thoughts` (false): write what DeepSeek thinks into the log. That includes what is on the screen.
- `keep_days` (14): how many days logs are kept. 0: for ever.
- `max_total_mb` (200): delete the oldest logs beyond so many MB. 0: no limit.

## Prompts

`prompts\openai\`, `prompts\deepseek\` and `prompts\live\` hold everything the models are told. They can be edited; that takes effect after "Quit" on the tray icon and a new start. An update never overwrites a file that was edited; the new one is in `defaults\prompts\`. For personal wishes the preferences are enough, so there is rarely a reason to edit the prompts.
