# GameBudz UI spec (GPUI port)

Source: `GameBudz.dc.html`, `Avatar.dc.html`, `Elephant Logo.dc.html`, `assets/*.svg`. All sizes px. Colors use token names (`--bg-1` …); literal colors only where the prototype uses non-token values. No CSS transitions anywhere; states switch instantly. Design rule stated in the file: "Flat fills, 1px borders, one shadow level" (`--shadow`).

## 1. Defaults

| Setting | Default | Options |
|---|---|---|
| Theme | `dark` | dark, light, system ("Match system" in Settings) |
| Accent | `lime` | lime, pink, sky, lilac, amber |
| Space nav layout | `rail` | rail, tabs, switcher |
| Window | 1280×800 | 960×600 (alt) |
| Message density | compact | compact, comfortable |
| Generated avatars | initials | initials, pattern |
| Input mode | push-to-talk, key `V` | voice activity, push-to-talk |
| Echo cancellation / Noise suppression | on / on | |
| Members panel | open | |
| Connection | `p2p` | p2p, relay, connecting, down |

Notes: the bare `[data-theme]` blocks define an amber-ish accent (hue 75), but the `lime` accent block always overrides it since `data-accent="lime"` by default. `Elephant Logo.dc.html` says "pink is the new default accent". That's stale: the prototype default is lime, which matches the lime logo tile.

## 2. Typography

- Sans: **Instrument Sans** (weights 400/500/600/700), fallback system-ui.
- Mono: **JetBrains Mono** (400/500), fallback ui-monospace.
- Base: sans 13px, weight 400, `--text`. Line-height is browser `normal` (about 1.2) unless listed.
- Icons: **Lucide** (lucide-static 0.469.0 icon font). Default icon size = surrounding font size unless given.
- Uppercase labels are typed in caps (no text-transform).

| Style | Font | Size/Weight | LH | Tracking | Color | Used for |
|---|---|---|---|---|---|---|
| display | sans | 24/600 | normal | -0.01em | `--text` | Onboarding headings |
| title | sans | 20/600 | | | `--text` | Settings page titles (Audio, Relays, Appearance) |
| empty-title | sans | 18/600 | | | `--text` | "This is the start of #room" |
| heading | sans | 16/600 | | | `--text` | Modal title |
| body-lg | sans | 14/400 | 1.5 | | `--text-2` | Onboarding subtext |
| message | sans | 14/400 | 20px | | `--text` (pending: `--text-3`) | Message body, composer input |
| name | sans | 14/600 | | | `--text` | Message author, chat header room name, sidebar space name |
| card-title | sans | 14/600 | | | | Onboarding choice cards |
| ui | sans | 13/500 | | | | Room rows, settings tabs, members names, setting row titles, dropdown options (400) |
| ui-strong | sans | 13/600 | | | | User panel name, primary buttons (600) |
| small | sans | 12/400 | | | `--text-2`/`--text-3` | Topic, typing, hints, setting descriptions, voice bar lines, titlebar title, small buttons (toasts and banners are 13) |
| field-label | sans | 12/500 | | | `--text-2` | Form labels |
| caption | sans | 11/400–500 | | | `--text-3` | "Enter to send", day divider (500), activity line, "hold" |
| section-label | sans | 11/600 | | 0.04em | `--text-3` | TEXT / VOICE / ONLINE — n / SETTINGS (CAPS) |
| badge | sans | 11/500 | | | per state | Connection badge |
| count-badge | sans | 10/700 (9/700 in tabs) | | | `--accent-fg` | Mention counts |
| avatar initials | sans | round(size·0.4)/600 | 1 | 0.02em | see Avatar | |
| mono-12 | mono | 12/400 | | | | Tickets (lh 1.55 input / 1.6 modal), relay URLs, keycap in settings, inline `gbz1` |
| mono-11 | mono | 11/400 | | | `--text-3` | Message timestamp (head), voice count, ms/latency, voice header net, volume % |
| mono-10 | mono | 10/400 | | | `--text-3` | Node IDs, voice bar net line, continuation time in gutter (lh 20), tile quality, keycaps, settings footer (lh 1.6), "ESC" |

## 3. Global layout

Window: 1280×800 (alt 960×600), radius 10, 1px `--border-strong`, bg `--bg-2`, `--shadow`, clip children. Column layout: titlebar, then the app row.

**Titlebar**: height 32, bg `--bg-0`, bottom border 1 `--border`, padding 0 12, gap 8, items centered.
- 3 traffic-light placeholders: 11×11 circles, gap 7, `--border-strong`.
- Optional logo mark 18×18, margin-left 8 (see §6).
- Title: flex 1, centered, 12px `--text-3`. Text is "GameBudz — {space name}", or "GameBudz" on onboarding.
- Connection badge at right (§4.14). Hidden on onboarding except while joining.

**App row** (flex row, fills the rest, `position: relative` for overlays):

| Column | Width | Bg | Border |
|---|---|---|---|
| Space rail | 60 | `--bg-0` | right 1 `--border` |
| Room sidebar | 240 (rail layout) / 264 (tabs, switcher) | `--bg-1` | right 1 `--border` |
| Main | flex 1 | `--bg-2` | |
| Members (inside main, right of chat) | 224 | `--bg-1` | left 1 `--border` |

- Widths are content-box: the 1px side border adds to the listed width (rail 61, sidebar 241, members 225 total).
- Header rows (sidebar space header, chat header, voice header) are all **44** high with bottom border 1 `--border`.
- User panel: 52 high.
- **Breakpoint**: the members panel shows only if `membersOpen && windowWidth >= 1100`. At 960 it is hidden and the toggle shows untoggled. There are no other breakpoints.
- Scrollbars: 10 wide, thumb `--bg-active`, radius 8, 3px transparent inset, no track.
- Spacing scale (4px grid): 4, 8, 12, 16, 20, 24, 32, 40.
- Radii: 4 chip · 5 menu item/segment item/small button · 6 button/input/row · 7 segmented container/voice dock button · 8 card/popover/composer · 10 tile/choice card/window/voice dock · 11 rail tile · 12 modal · full (dots).

## 4. Components

### 4.1 Space rail (layout = rail)
Column, items centered, gap 10, padding 12 0.
1. Logo `gamebudz-icon-pair.svg` 38×38 (title "GameBudz").
2. Divider 24×1 `--border`.
3. Space tiles 40×40, radius 11, no border, initials (§4.15 rule) 13/600, centered.
   - Active: bg `oklch(0.58 0.1 {spaceHue})`, fg `#fff`, outline 2 `--accent` at offset 2. Effectively a 2px ring with a 2px gap. Use a 48×48 ring box with radius 15, or a border on a wrapper.
   - Inactive: bg `--bg-3`, fg `--text-2`, outline transparent.
   - Hover: brightness ×1.12 (approximate with `--bg-hover` for inactive tiles).
   - Mention badge (inactive tiles with mentions): absolute right -5, bottom -5, min-width 16, h16, padding 0 4, radius 8, `--accent` bg, `--accent-fg`, 10/700, ring 2 `--bg-0` (box-shadow spread).
   - Unread dot (inactive, no mentions): absolute right -3, top -3, 8×8 circle `--text`, ring 2 `--bg-0`.
4. "Create or join a space": 40×40, radius 11, 1px **dashed** `--border-strong`, transparent, `plus` 18 `--text-3`. Hover: `--accent-text` icon and `--accent` border. GPUI has no dashed borders, so use a solid `--border-strong` border or draw dashes.

Sample spaces (hue): Radiant Wombats (35, active), Thursday Raid (225, 2 mentions), Mid or Feed (150, unread).

### 4.2 Alternate space nav (secondary)
- **Tabs**: a row at the top of the sidebar, padding 10 10 0, gap 6, wraps. Tiles are 30×30, radius 8, 11/600, outline offset 1. Mention badge sits top-right -4: 14h, min-width 14, 9/700, radius 7, ring `--bg-1`. Dot: 7px at top-right -2. Add button 30×30 radius 8, `plus` 15.
- **Switcher**: the sidebar header becomes a button (flex 1, h32, padding 0 6, margin-left -4, radius 6). Hover or open: `--bg-hover`. Contents: a 22×22 radius 6 space tile (10/700 #fff), the name 14/600, a 6px `--accent` dot if other spaces are unread, and `chevrons-up-down` 14 `--text-3`.
  - Dropdown: absolute left/right 8, top 46. Bg `--bg-2`, 1 `--border-strong`, radius 8, `--shadow`, padding 4, gap 2.
  - Header "Spaces" 11/500 `--text-3`, padding 6 8 4.
  - Rows 32h, padding 0 8, gap 8, radius 5 (active `--bg-active`). Each row: 20×20 radius 5 tile (9/700) · name 13 · mention badge or a 6px `--text-2` dot · `check` `--accent-text` if active.
  - Then a 1px divider (margin 2 0) and a "Create or join a space" row (`plus`, `--text-2`).
- The titlebar logo mark shows in tabs/switcher layouts.

### 4.3 Sidebar header (rail/tabs)
44h, padding 0 8 0 10, gap 8. Space name 14/600, ellipsis, flex 1. Invite button 28×28 radius 6, `user-plus` 16, `--text-2`; hover `--bg-hover` + `--text`.

### 4.4 Room list
Scroll area: padding 12 8, column gap 1.
- Section header: "TEXT" / "VOICE" section-label, space-between, with a `plus` 13 at right (`--text-3`). Padding 0 6 6 (TEXT) and 16 6 6 (VOICE).
- **Text room row**: 28h, padding 0 8, gap 8, radius 6, 13px. Contents: `hash` 15 `--text-3` · name (ellipsis) · trailing indicator.

| State | Bg | Fg | Weight | Trailing |
|---|---|---|---|---|
| Read | transparent | `--text-3` | 500 | none |
| Unread | transparent | `--text` | 600 | 6×6 `--text` dot |
| Unread + mentions | transparent | `--text` | 600 | count badge (min-width 16, h16, padding 0 4, radius 8, `--accent`/`--accent-fg`, 10/700) |
| Active | `--bg-active` | `--text` | 500 | none |
| Hover | `--bg-hover` | `--text` | | |

Opening a room clears its unread and mention state.

- **Voice room row**: 28h, padding 0 8, gap 8, radius 6, 13/500. Contents: `volume-2` 15 · name · participant count (mono 11 `--text-3`, only if > 0).
  - Joined (I'm in it): icon `--ok`, fg `--text`, bg `--bg-active` only while the voice screen is open.
  - Not joined: icon and fg `--text-3`.
  - Hover: `--bg-hover`/`--text`.
  - Clicking joins the room, opens the voice screen, and toasts "Joined {room}" (info) if it is a new room.
- **Voice participant row** (under its voice room): 26h, padding 0 8 0 30, gap 8, radius 6, hover `--bg-hover`.
  - Contents: Avatar 18 (speaking ring) · name 13 (`--text` if speaking, else `--text-2`, ellipsis) · `mic-off` 12 `--danger-text` if muted · `headphone-off` 12 `--danger-text` if deafened.
  - "Me" is listed first. My mic-off shows only when muted and not deafened.
  - Right-click (not on self) opens the user context menu (§4.13).

Sample rooms: text = general, dota-drafts (unread), wow-raid-plans (1 mention), clips, memes; voice = lounge (me, Mags, Rook, Ozzy[muted]), dota stack (Pilfer, Junebug[deafened]), raid comms (empty).

### 4.5 Voice bar (sidebar, while in a voice room)
Above the user panel. Top border 1 `--border`, padding 10 10 8, column gap 8.
- Row 1 (gap 8): an info column (flex 1, gap 2) followed by two 28×28 radius 6 buttons.
  - Status line: 7px dot + label, 12/600, both in the state color. "Voice connected" `--ok` · "Reconnecting voice" `--accent-text` (connecting) · "Voice interrupted" `--danger-text` (down).
  - Second line, 12 `--text-2`, ellipsis: "{room} " then "· {space}" in `--text-3`.
  - Third line, mono 10 `--text-3`: the net string (§5.6).
  - Button "Open voice room": `layout-grid` 15, `--text-2`, hover `--bg-hover`.
  - Button "Disconnect": `phone-off` 15, `--danger-text`, hover `--danger-soft`.
- Row 2, PTT strip: 26h, padding 0 8, gap 8, radius 6, 1px border, 12/500. Contents: icon 13 · label (flex 1) · when idle in PTT mode, "hold" (11 `--text-3`) plus a keycap.
- Keycap: min-width 18, h18, padding 0 5, radius 4, 1px `--border-strong` with a 2px bottom border, bg `--bg-1`, mono 10 `--text`, text = key ("V").

| PTT state | Icon | Label | Bg | Fg | Border |
|---|---|---|---|---|---|
| Muted or deafened | `mic-off` | Mic muted | `--danger-soft` | `--danger-text` | transparent |
| PTT holding key | `mic` | Transmitting | `--accent-soft` | `--accent-text` | `--accent` |
| PTT idle | `keyboard` | Push to talk (+ hold [V]) | `--bg-3` | `--text-2` | `--border` |
| VA sending | `audio-lines` | Voice activity · sending | `--accent-soft` | `--accent-text` | `--accent` |
| VA idle | `audio-lines` | Voice activity | `--bg-3` | `--text-2` | `--border` |

### 4.6 User panel (sidebar bottom)
52h, bg `--bg-0`, top border 1 `--border`, padding 0 8 0 10, gap 8.
- Avatar 30 with status online, speaking ring when I transmit, surface `--bg-0`.
- Text column (flex 1, gap 1, padding-left 2): name 13/600 ellipsis, then node ID in mono 10 `--text-3` (format `xxxx…xxxx`).
- Three buttons, 28×28 radius 6, icon 16, hover `--bg-hover`:

| Button | Normal | Active state |
|---|---|---|
| Mute microphone | `mic`, transparent, `--text-2` | `mic-off`, `--danger-soft` bg, `--danger-text` (shown when muted OR deafened) |
| Deafen | `headphones`, transparent, `--text-2` | `headphone-off`, `--danger-soft`, `--danger-text` |
| Settings | `settings`, `--text-2` (hover `--text`) | |

Logic: Deafen toggles deaf. Mute while deafened clears both deaf and mute. Otherwise Mute toggles mute.

### 4.7 Chat header
44h, padding 0 8 0 16, gap 10.
- Room info: `hash` 17 `--text-3` · room name 14/600.
- If the room has a topic: a 1×16 `--border` divider, then the topic (12 `--text-3`, ellipsis, flex 1).
- Spacer.
- Buttons 30×30 radius 6, icon 16:
  - `user-plus` (Invite): `--text-2`, hover `--bg-hover`/`--text`.
  - `users` (Members toggle): `--bg-active`/`--text` when the panel is visible, else transparent/`--text-2`.

### 4.8 Messages
Scroll list: padding 12 0 8. Auto-scrolls to the bottom when the room changes, a message is added, or the screen changes.
- **Day divider**: row gap 12, padding 4 16 8. Two flex-1 1px `--border` lines around "Today" (11/500 `--text-3`).
- **Row**: flex row, gap 12, full width. Contents: gutter (36 wide, centered) + content column (flex 1, gap 2).
- **Grouping**: a message is a continuation if the previous message is from the same author. There is no time window.
- **Head row**:
  - Gutter: Avatar 32 with padding-top 2.
  - Content: name line (baseline aligned, gap 8) with the name 14/600 and the time mono 11 `--text-3` ("21:08").
  - Body below it.
- **Continuation row**: the gutter shows the time (mono 10, line-height 20) in `--text-3` on hover, transparent otherwise.
- **Body**: 14px, line-height 20, wraps anywhere, keeps newlines.
  - Mention tokens `@word`: bg `--accent-soft`, fg `--accent-text`, weight 600, radius 4, padding 0 3.
- **Row padding** (top, horizontal, bottom):

| | Compact (default) | Comfortable |
|---|---|---|
| Head (not first) | 10 16 1 | 18 16 3 |
| Head (first in list) | 2 16 1 | 4 16 3 |
| Continuation | 1 16 1 | 3 16 3 |

- **Row bg**: `--accent-soft` if the message mentions me (this beats hover), else `--bg-hover-soft` on hover, else transparent.
- **Image attachment** (placeholder): margin-top 6, 360×200 (max 100% width), radius 8, 1 `--border`. The mock fills it with 135° stripes alternating `--bg-3`/`--bg-1` every 10px; in GPUI use `--bg-3` or the real image.
  - A caption chip sits bottom-left with 10 inset: mono 11 `--text-2`, bg `--bg-1`, padding 3 6, radius 4, 1 `--border`. Example: "screenshot · dota 2 draft".
- **Pending message** (sent while down or connecting): body in `--text-3`, plus a line (gap 5, 11 `--text-3`) with `clock` and "Queued. Will send when connected." It clears when the connection returns to p2p or relay.
- **Empty room**: padding 24 16, column gap 6.
  - 40×40 radius 10 `--bg-3` box with `hash` 20 `--text-3`.
  - "This is the start of #{room}" 18/600, margin-top 6.
  - "Nothing here yet. Messages stay on your friends' devices, not on a server." 13 `--text-2`.

### 4.9 Typing indicator
Fixed 22h row between the list and the composer (always reserved). Padding 0 18, gap 8, 12 `--text-3`.
- Three 4×4 `--text-3` dots, gap 3, opacity 1 / 0.7 / 0.4 (static in the mock; animate optionally).
- Text: "**Rook** is typing…", where the name is 600 `--text-2`.

### 4.10 Composer
Wrapper padding 0 16 16. Box: min-height 42, padding 0 6, gap 4, radius 8, 1 `--border`, bg `--bg-3`, items centered.
- Attach button 30×30 radius 6, `plus` 17, `--text-2`, hover `--bg-hover`/`--text`. Title "Attach image".
- Input: flex 1, h40, no border, 14px, placeholder "Message #{room}" in `--text-3`.
- "Enter to send": 11 `--text-3`, padding 0 4.
- Send button 30×30 radius 6, `arrow-up` 16. Bg `--accent`/fg `--accent-fg` when the text is non-empty, else transparent/`--text-3`.
- Enter sends. Shift+Enter does not send.

### 4.11 Members panel
224 wide, bg `--bg-1`, left border, padding 12 8, vertical scroll.
- Group header: "ONLINE — 6" / "IDLE — 2" / "OFFLINE — 3" (section-label), padding 8 8 4.
- Row: padding 5 8, gap 10, radius 6, hover `--bg-hover`.
  - Avatar 26 with status dot; offline rows dim the avatar to opacity 0.45.
  - Text column: name 13/500 (`--text`; offline `--text-3`), then activity 11 `--text-3` ellipsis if present.
- Sample data:
  - Online: Tusker ("In voice · lounge"), Mags ("Dota 2 · Turbo"), Rook ("Dota 2 · Ranked"), Ozzy ("Dota 2 · Ranked"), Pilfer ("In voice · dota stack"), Junebug ("World of Warcraft").
  - Idle: Kestrel ("World of Warcraft · Mythic+"), Vex.
  - Offline: Bramble, Nori, Hollis.

### 4.12 Connection banners (top of main column, above the chat/voice header)
- **Down**:
  - Container: padding 8 12 8 16, gap 10, bg `--danger-soft`, bottom border `--border`.
  - Content: `wifi-off` 16 `--danger-text` · text 13: "**All relays unreachable.**" (600) + " You're offline. Messages will be sent when a connection is back." (`--text-2`).
  - Ghost button "Relay settings": 26h, padding 0 10, radius 6, 12px `--text-2`, hover `--bg-hover`. Opens Settings › Relays.
  - Button "Retry": 26h, padding 0 10, radius 6, 1 `--border-strong`, bg `--bg-2`, 12/600, `refresh-cw` 12, gap 6.
- **Connecting**:
  - Container: padding 6 16, gap 10, bg `--bg-1`, bottom border, 12 `--text-2`.
  - Content: spinning `loader-circle` 13 `--accent-text` · "Connecting via relay " + `relay-eu1.gamebudz.net` (mono, `--text`) + "…" · spacer · "Messages will queue until connected" (`--text-3`).

### 4.13 User context menu (right-click a voice participant or tile, never self)
- Full-window transparent click-catcher. Menu at the cursor, clamped to x ≤ W−250, y ≤ H−230.
- Menu: 240 wide, radius 8, 1 `--border-strong`, bg `--bg-2`, `--shadow`, padding 4.
- Header (padding 8, gap 10): Avatar 28 · name (13/600) over node ID (mono 10 `--text-3`).
- Volume block (padding 6 8 10, gap 6): "User volume" (12 `--text-2`) with the value at right (mono 11, "100%"), then the slider (§4.17).
- 1px `--border` divider, margin 2 0.
- Items 30h, padding 0 8, gap 10, radius 5, 13px, hover `--bg-hover`:
  - `volume-x` (`--text-3`) "Mute for me", with `check` `--accent-text` when active.
  - `copy` "Copy node ID". Toasts "Node ID copied".
- Esc or an outside click closes it.

### 4.14 Connection badge (titlebar)
h20, padding 0 8, radius 10, gap 6, 11/500, icon 12.

| State | Icon | Label | Bg | Fg |
|---|---|---|---|---|
| p2p | `arrow-left-right` | Direct P2P | `--ok-soft` | `--ok` |
| relay | `radio-tower` | Via relay · eu1 | `--bg-3` | `--text-2` |
| connecting | `loader-circle` (spinning) | Connecting | `--accent-soft` | `--accent-text` |
| down | `wifi-off` | Offline | `--danger-soft` | `--danger-text` |

### 4.15 Avatar (`Avatar.dc.html`)
Rounded square. Inputs: label, hue, size `s`, speaking, muted, deafened, status, pattern, surface (default `--bg-1`), dim.
- Box `s×s`, radius `round(s·0.28)`. Bg `oklch(0.58 0.1 h)`, fg `oklch(0.97 0.02 h)`. Clips its content.
- **Initials**: trim, split on whitespace, take the first char of each word, keep the first 2, uppercase. Font `round(s·0.4)`/600, letter-spacing 0.02em, line-height 1. An empty label renders as "?".
- **Hue**: the stated rule is "derived from a hash of the node ID". The mock uses fixed per-user hues; a new space gets `FNV-1a32(name) % 360` (offset basis 2166136261, prime 16777619). The onboarding shuffle button picks a random hue 0–359.
- **Pattern mode** (Settings › Generated avatars › Pattern): replaces the initials with a 4×4 grid filling 64% of the box, centered.
  - Seed: start at `seed=7`, then for each char `seed = (seed*31 + code) mod 2^32`.
  - Cell (r,c): `cc = c<2 ? c : 3-c` (mirrored). The cell is on if `(seed >> (r*2+cc)) & 1`.
  - On color `oklch(0.9 0.07 h)`; off cells are transparent.
- **Speaking**: 2px `--accent` outline at offset 2 (ring outside the box). Otherwise none, but reserve the space.
- **Muted/deafened badge**: circle of size `bs = max(12, round(s·0.42))` at right/bottom offset `-round(bs·0.3)`. Bg `--danger`, white icon (`headphone-off` if deafened, else `mic-off`) at font `round(bs·0.62)`, ring 2 in the surface color.
- **Status dot** (hidden when the badge shows): size `ss = max(8, round(s·0.32))` at right/bottom offset `-round(ss·0.25)`, ring 2 in the surface color.
  - online: fill `--ok`, no border.
  - idle: fill `--bg-1` + 2px `--accent` border.
  - offline: fill `--bg-1` + 2px `--text-3` border.
- **Dim**: opacity 0.45 (offline members).

Precomputed (JS `Math.round`, .5 rounds up):

| s | radius | font | status dot / offset | badge / icon / offset | Used in |
|---|---|---|---|---|---|
| 18 | 5 | 7 | – | – | sidebar voice participants |
| 26 | 7 | 10 | 8 / -2 | – | members |
| 28 | 8 | 11 | 9 / -2 | – | context menu |
| 30 | 8 | 12 | 10 / -3 | – | user panel (surface `--bg-0`) |
| 32 | 9 | 13 | – | – | message head |
| 40 | 11 | 16 | – | – | onboarding name step |
| 72 | 20 | 29 | – | 30 / 19 / -9 | voice tiles (surface `--bg-1`) |

### 4.16 Buttons

| Variant | Height | Padding | Radius | Bg | Border | Fg | Weight | Hover |
|---|---|---|---|---|---|---|---|---|
| Primary | 32 (36 in modal/onboarding) | 0 14 (0 16 onboarding) | 6 | `--accent` | none | `--accent-fg` | 600 | `--accent-hover` |
| Secondary | 32/36 | 0 14 | 6 | `--bg-3` | 1 `--border-strong` | `--text` | 600 | `--bg-hover` |
| Outline "Back" | 36 | 0 14 | 6 | transparent | 1 `--border` | `--text` | 400 | `--bg-hover` |
| Ghost | 32 | 0 14 | 6 | transparent | none | `--text-2` | 500 | `--bg-hover` + `--text` |
| Danger | 32 (36 voice dock) | 0 14 | 6 (7 dock) | `--danger` | none | `#fff` | 600 | brightness ×1.1 |
| Disabled | 32 | 0 14 | 6 | `--bg-3` | none | `--text-3` | 600 | none (not-allowed) |
| Small | 24 | 0 8 | 5 | `--bg-3` | 1 `--border` | `--text`, 12px | 400 | `--bg-hover` |
| Icon | 28×28 (30×30 header/composer) | – | 6 | transparent | none | `--text-2`, icon 16 | | `--bg-hover` (+ `--text`) |
| Icon danger-active | 28×28 | – | 6 | `--danger-soft` | | `--danger-text` | | |
| Icon toggled | 28×28 | – | 6 | `--bg-active` | | `--text` | | |

Buttons with icons use gap 6–8 between icon and label. Primary actions show the Disabled style until their input is valid.

**Segmented control**: container padding 2, gap 2, 1 `--border`, radius 7, bg `--bg-0` (settings) or `--bg-1` (prototype toolbar). Items radius 5: selected `--bg-active`/`--text`, others transparent/`--text-3`. Item heights: 26, padding 0 10, 12px in settings rows; 28, padding 0 12, 13/500 with icon + gap 6 for Input mode.

**Toggle switch**: 34×20, radius 10. Knob 16×16 circle at top 2, left 2 (off) or 16 (on). On: track `--accent`, knob `--accent-fg`. Off: track `--bg-active`, knob `--text-2`.

### 4.17 Inputs
- **Text input**: h32, padding 0 10, radius 6, 1 `--border-strong`, bg `--bg-3`, 13px.
  - Focus: border `--accent`. Error: border `--danger`.
  - Onboarding variant: h36, padding 0 12, 14px.
  - Relay URL input: bg `--bg-2`, mono 12.
- **Textarea** (ticket): 5 rows, padding 10 12, radius 6, bg `--bg-0`, mono 12, line-height 1.55, breaks anywhere, not resizable.
  - Border: `--border-strong` when empty, `--ok` when valid, `--danger` when invalid.
- **Select/dropdown trigger**: h32, padding 0 10, gap 8, radius 6, 1 `--border-strong` (`--accent` when open), bg `--bg-3`. Contents: leading icon `--text-3` · value (ellipsis) · `chevron-down` `--text-3`.
- **Dropdown popup**: 58 below the label top (directly under the trigger), full width. Padding 4, radius 8, 1 `--border-strong`, bg `--bg-2`, `--shadow`.
  - Options 30h, padding 0 8, radius 5, 13px, hover `--bg-hover`. The selected option shows `check` `--accent-text` at right.
- **Slider** (volume): 16h hit area.
  - Track: 4h, radius 2, `--bg-active`, filled `--accent` to `vol/2 %` (range 0–200%, default 100%).
  - Center tick at 50%: 1×10 `--text-3`, top 3.
  - Knob: 12×12 circle `--text` with a 2px border in the surface color (`--bg-2`), centered on the fill end.
  - Drag sets `round(p·200)`.

### 4.18 Modal (invite)
- Scrim: covers the whole window including the titlebar, `--scrim`, z above everything except the context menu and toasts. Clicking the scrim closes the modal.
- Panel: width 480 (max window − 48), radius 12, 1 `--border-strong`, bg `--bg-1`, `--shadow`, padding 20, column gap 16.
- Header row (gap 12, align top):
  - Title "Invite to {space}" 16/600, with "Anyone with this ticket can join. Send it to friends privately." (13 `--text-2`, lh 1.5) below it, gap 4.
  - Close button 28×28 radius 6, `x` 16 `--text-3`.
- Ticket block (gap 6):
  - Label row (space-between, 12/500 `--text-2`): "Invite ticket" · "192 chars" (mono 11 `--text-3`).
  - Ticket box: padding 10 12, radius 8, 1 `--border` (`--ok` after copying), bg `--bg-0`, mono 12, lh 1.6, breaks anywhere, max-height 100 with scroll. Clicking copies.
- Actions (gap 8, both flex 1, h36):
  - Primary `copy` 15 "Copy ticket". After copying: `check` "Copied".
  - Secondary `send` 15 "Share via Telegram".
- Footer: padding-top 12, top border, 12 `--text-3`, space-between.
  - Left: "Expires in 7 days · up to 10 uses".
  - Right: a text button `refresh-cw` 12 "New ticket" (`--text-2`, hover `--text`, gap 6).
- Ticket format: `gbz1` + 188 chars from `[a-z2-7]` (base32).

### 4.19 Toasts
- Stack: bottom-right of the window, right 16, bottom 76. Column, gap 8, right-aligned, not clickable.
- Toast: h36, padding 0 14 0 12, gap 10, radius 8, 1 `--border-strong`, bg `--bg-2`, `--shadow`, 13px.
- Icon 15 by kind:
  - ok: `circle-check` `--ok`
  - info: `info` `--accent-text`
  - err: `circle-alert` `--danger-text`
- Auto-dismiss after 2600 ms. No enter/exit animation.

Strings:
- ok: "Invite ticket copied", "Node ID copied", "Relay connected", "Joined Radiant Wombats".
- info: "Opening Telegram…", "New ticket. The previous one no longer works.", "Joined {voice room}", "Relay removed", "Reconnected via relay-eu1", "Switched to direct P2P".
- err (example): "relay.tusker.home is unreachable".

## 5. Screens

### 5.1 Main (A)
Rail · sidebar (Radiant Wombats; #general active; voice bar for lounge; user panel Tusker) · chat (#general, topic "Everything else. Be nice to the support player.") · members.
- Typing row: "Rook is typing…".
- Messages: Mags 21:02 ×2, Ozzy 21:03, Rook 21:04, Pilfer 21:06 + image, Junebug 21:06, Kestrel 21:08 ×2, Mags 21:09 "@Tusker you tanking tonight or are we pugging one?". The last one is a mention row.
- Other topics:
  - dota-drafts: "Draft theory, mostly regret"
  - wow-raid-plans: "Thursday 21:45 · Heroic, then keys"
  - clips: "Highlights and lowlights"
  - memes: none
- Spaces other than Radiant Wombats: text rooms general and off-topic, one voice room "voice".
- Light variant (A · Light) is the same screen with theme light.

### 5.2 Voice room focused (B)
Replaces the chat and members in the main column. The sidebar stays, with the joined voice row active.
- **Header**: 44h, padding 0 12 0 16, gap 10. `volume-2` 17 `--ok` · room name 14/600 · "{n} connected" 12 `--text-3` · spacer · net string (mono 11 `--text-3`).
- **Tile grid**: scrolls, padding 16, gap 12, columns auto-fill with min 230 (equal widths), rows fixed 190, top aligned.
  - Column count = `floor((W_main − 32 + 12) / (230 + 12))`, with the leftover width split equally. At 1280 the main column is about 978 wide → 3 columns of about 307. At 960 it is about 658 → 2 columns.
- **Tile**: radius 10, 1 border (`--accent` when speaking, else `--border`), bg `--bg-1`, Avatar 72 centered (speaking ring, muted/deaf badge, surface `--bg-1`).
  - Top-right (10,10), gap 5, mono 10 `--text-3`: 7px quality dot + text.
    - Others: "{ms} ms". Dot: good `--ok`, fair `--accent`, poor `--danger`.
    - Me: "P2P" / "relay" / "—".
    - When down: dot `--danger`, text "—".
  - Bottom-left (10,10) name chip: h22, padding 0 8, radius 6, bg `--bg-2`, 1 `--border`, 12/500, gap 6.
    - Name, plus "(you)" (`--text-3`, 400) for me.
    - `volume-x` 12 `--danger-text` if muted-for-me.
  - Hover (others only): the chip is replaced by a volume bar (left/right/bottom 10, h30, padding 0 10, gap 10, radius 6, bg `--bg-2`, 1 `--border-strong`): `volume-2` 14 `--text-2` · slider · value (mono 11 `--text-2`, 34 wide, right aligned).
  - Right-click opens the context menu.
  - Sample: Tusker (P2P), Mags (18 ms, good), Rook (87 ms, fair, volume 130%), Ozzy (31 ms, muted).
- **Control dock**: centered, wrapper padding 0 16 16. Container padding 6, gap 6, radius 10, bg `--bg-1`, 1 `--border`.
  - Mic button 40×36, radius 7, icon 17. Bg `--bg-3`/fg `--text-2`, or `--danger-soft`/`--danger-text` when active. Hover brightness ×1.15.
  - Deafen button: same as mic.
  - PTT pill: h36, padding 0 12, radius 7, gap 8, 12/500, same states as §4.5. Shows a keycap but no "hold" text.
  - 1×24 `--border` divider, margin 0 4.
  - Danger "Leave" button: `phone-off` 15, h36, padding 0 14, gap 8.
  - Leaving returns to Main and hides the voice bar.

### 5.3 Onboarding (C)
Replaces the app row (the titlebar stays, title "GameBudz", logo mark 18 shown, badge hidden). Bg `--bg-2`.
- Layout: centered column, width 440 (max 100% − 48), gap 20.
- Top row (space-between): logo 72×72 + step label (mono 11 `--text-3`). The label reads "step 1 of 2" on step 1 and "step 2 of 2" on steps 2–4.
- Text blocks: heading (display) over body-lg, gap 6.

| Step | Heading / body | Controls |
|---|---|---|
| 1 Name | "Welcome to GameBudz" / "Pick a name your friends will see. There is no account and no email. Your identity is a key stored on this device." | Label "Display name". Row (gap 12): Avatar 40 (live from name+hue) · input (h36, placeholder "e.g. Tusker", max 24 chars, autofocus) · 36×36 radius 6 `--bg-3` button with `shuffle` 15 ("New avatar colour"). Hint 12 `--text-3`: "Your avatar is generated from your name. You can change both later." Full-width primary "Continue" (h36), enabled when the trimmed name is ≥ 2 chars; Enter also continues. |
| 2 Choose | "Hi, {name}" / "Start a new space for your group, or join one a friend already made." | 2-column grid, gap 12, of cards: padding 16, radius 10, 1 `--border`, bg `--bg-1`, column gap 10, left-aligned. Card hover: `--accent` border + `--bg-3`. Card contents: a 32×32 radius 8 icon box, title 14/600, description 12 `--text-2` lh 1.45. **Create a space**: box `--accent`/`--accent-fg` with `plus` 18; "Set up rooms and invite friends with a ticket." **Join with invite ticket**: box `--bg-active`/`--text` with `ticket` 18; "Paste the ticket a friend sent you." Below: text button `arrow-left` "Back" (h28, padding 0 8, margin-left -8, `--text-3` → hover `--text`). |
| 3 Create | "Name your space" / "We'll add #general and a voice lounge to start." | Input (h36, placeholder "e.g. Thursday Raid"). Row (space-between): outline "Back", primary "Create space" (enabled at ≥ 2 chars). Creating adds the space, goes to Main, and opens the Invite modal. |
| 4 Join | "Join with a ticket" / "Tickets start with `gbz1` and contain everything needed to find your friends." | Label row: "Invite ticket" + small button `clipboard` "Paste". Ticket textarea (placeholder "gbz1…"). Valid: `circle-check` `--ok` 12px "Valid ticket · Radiant Wombats · 11 members". Invalid (non-empty): `circle-alert` `--danger-text` "That doesn't look like a GameBudz ticket. Check that you copied all of it." Row: "Back" + primary "Join space". While joining it shows a spinning `loader-circle` and "Connecting via relay…", the titlebar badge shows Connecting, and after 1.5 s it goes to Main with the toast "Joined Radiant Wombats". |

- Ticket validity: strip whitespace, then match `^gbz1[a-z2-7]{40,}$`.
- Back from step 3/4 goes to step 2; back from step 2 goes to step 1.
- The rail's "+" opens onboarding at step 2.

### 5.4 Invite (D)
Main screen with the invite modal (§4.18) open. Opened from the sidebar header `user-plus`, the chat header `user-plus`, or after creating a space.

### 5.5 Settings (E)
Full overlay over the app row (covers rail, sidebar and main; titlebar stays), bg `--bg-2`.
- **Close**: Esc or the close button returns to the previous screen (main or voice).
- **Left nav**: 200 wide, bg `--bg-1`, right border, padding 20 10, column gap 2.
  - Header "SETTINGS" (section-label, padding 0 8 8).
  - Tabs 30h, padding 0 10, gap 10, radius 6, 13/500, icon 15. Active: `--bg-active`/`--text`. Others: `--text-2`, hover `--bg-hover`/`--text`. Tabs: `mic` Audio · `radio-tower` Relays · `palette` Appearance.
  - Spacer, then the footer (mono 10 `--text-3`, lh 1.6, padding 0 10): "GameBudz 0.9.2" / "node {id}".
- **Content**: scrolls. Close button absolute at top 16, right 16, column gap 3: 30×30 circle with 1 `--border-strong` and `x` 15, then "ESC" (mono 10). Color `--text-3`, hover `--text`.
- Inner column: max-width 620, padding 28 64 40 40, gap 28. Page title is the title style.
- **Setting row pattern**: row with gap 16. Left column (flex 1, gap 2): title 13/500 over description 12 `--text-3`. Control at right.
- **Card pattern**: radius 8, 1 `--border`, bg `--bg-1`. Rows have padding 12 14, separated by 1 `--border`.

**Audio**
1. A 2-column grid (gap 16) of dropdowns.
   - "Input device" (icon `mic`): MacBook Pro Microphone, **Shure MV7 (USB)**, AirPods Pro, System default.
   - "Output device" (icon `headphones`): **Beyerdynamic DT 770 (USB DAC)**, MacBook Pro Speakers, AirPods Pro, System default.
2. "Input mode" label + segmented control: `audio-lines` Voice activity | `keyboard` Push to talk. Gap 10.
3. Meter block (gap 8).
   - Label row (baseline, space-between):
     - Label: "Input level & sensitivity" (VA) or "Input level" (PTT).
     - Status, 12px: VA shows "Sending" (`--accent-text`) or "Below threshold" (`--text-3`). PTT shows "Sending" or "Hold V to send".
   - Meter: a 22h area containing 40 equal segments (gap 2, height 10, radius 2).
     - Unlit segments: `--bg-active`.
     - Lit in PTT: `--ok`.
     - Lit in VA: `--text-3` below the threshold, `--accent` at or above it.
   - VA only: a threshold marker (4 wide, full 22h, radius 2, `--text`, ring 2 `--bg-2`), draggable between 5–95%.
   - VA only: caption "Drag the marker. Sound quieter than the marker is not sent. Threshold {dB}". The dB value is mono `--text-2`, `round(-60 + t·60)`; default t = 0.38 gives −37 dB.
4. PTT only, card row: "Push-to-talk key" / "Works while GameBudz is in the background." and a keycap button.
   - Keycap button: min-width 96, h32, padding 0 12, radius 6, 1 border + 2 bottom (`--border-strong`, `--accent` while recording), bg `--bg-0`, mono 12.
   - Label "V". While recording it reads "Press a key…" in `--accent-text`. The next keypress sets the key (Space shows as "Space").
5. Card with two toggle rows:
   - "Echo cancellation" / "Stops your speakers from feeding back into your mic."
   - "Noise suppression" / "Filters keyboard clicks and fans."

**Relays**
- Title "Relays" + 13 `--text-2` lh 1.5: "GameBudz connects to friends directly when it can. Relays help peers find each other and carry traffic when a direct connection isn't possible." Gap 6.
- Card. Rows 44h, padding 0 8 0 14, gap 12, bottom border. Each row: 8px dot · URL (mono 12, ellipsis) · status 12 · remove button.
  - Status: "Connected · {ms} ms" (`--text-3`, dot `--ok`) / "Unreachable" (`--danger-text`, dot `--danger`) / "Checking…" (dot `--accent`).
  - Remove button: 28×28, `trash-2` 14 `--text-3`, hover `--danger-soft`/`--danger-text`.
  - Rows: `https://relay-eu1.gamebudz.net` 24 ms · `https://relay-us1.gamebudz.net` 118 ms · `https://relay.tusker.home:4433` Unreachable. When offline, every row shows Unreachable.
- Add row (padding 10, gap 8):
  - URL input, placeholder "https://relay.example.com".
  - Primary/disabled `plus` "Add relay" (h32, padding 0 14).
  - Valid URLs match `^(https?|wss?)://[^\s/]+\.[^\s]+$`.
  - A new relay shows "Checking…", then after 1.3 s Connected + toast "Relay connected".
- Footer 12 `--text-3`: "Changes apply to all spaces on this device."

**Appearance**
- "Theme" label + a 3-column grid (gap 12) of cards: padding 8, radius 10, bg `--bg-1`, column gap 8.
  - Border: 1 `--border`; selected = 1 `--accent` border + 1 `--accent` outline (2px total).
  - Preview: 70h, radius 6, 1 `--border`, three columns.
    - Column 1: 16% width.
    - Column 2: 30% width, padding 8 6, gap 4, with two 5h radius-2 bars at 80% and 60% width.
    - Column 3: flex 1, padding 8, bottom-aligned, gap 4, with a 70% bar and a 24×8 `--accent` chip.
  - Label 13/500, padding 0 2.
  - Cards (col1 / col2 / col3 / bar color):
    - **Dark**: dark `--bg-0` / dark `--bg-1` / dark `--bg-2` / dark `--border-strong`.
    - **Light**: light `--bg-0` / `--bg-1` / `--bg-2` / `--border-strong`.
    - **Match system**: dark `--bg-0` / light `--bg-1` / light `--bg-2` / `oklch(0.6 0.008 70)`.
- Setting rows (segmented controls):
  - "Message density" / "Spacing between message groups." → Compact | Comfortable
  - "Generated avatars" / "How people without a picture are drawn. Nothing is uploaded." → Initials | Pattern
  - "Space navigation" / "Rail, tabs above rooms, or a single switcher menu." → Rail | Tabs | Switcher

### 5.6 Connection states (F)

| | p2p | relay | connecting | down |
|---|---|---|---|---|
| Titlebar badge | Direct P2P | Via relay · eu1 | Connecting (spin) | Offline |
| Net string (voice bar, voice header) | "Direct P2P · 24 ms" | "Via relay-eu1 · 61 ms" | "Connecting via relay…" | "No route · retrying" |
| Main banner | – | – | Connecting banner | Down banner |
| Voice bar label | Voice connected | Voice connected | Reconnecting voice | Voice interrupted |
| Sent messages | normal | normal | queued (pending) | queued (pending) |
| Tile quality | ms | ms | ms | "—", danger dot |

Retry: connecting → after 1.6 s relay + toast "Reconnected via relay-eu1". Returning to p2p/relay clears all pending flags.

## 6. Logo
- The app uses **only `assets/gamebudz-icon-pair.svg`** (two cut-paper elephants on a lime tile; viewBox 128×128, built-in rounded tile rx 28 = 22%). It is a full-color, self-contained tile.
  - Rail: 38×38, top of rail.
  - Titlebar: 18×18, margin-left 8 after the traffic lights. Shown only in tabs/switcher layouts and on onboarding; hidden in rail layout because the rail already shows it.
  - Onboarding: 72×72 at top-left of the card. The components page note says "64 onboarding", but the actual markup uses 72.
  - Components page extras: 144 showcase. Lockup = 32 icon + "GameBudz" 18/700 −0.01em, gap 10. Mono lockup = 24 icon + "gamebudz" mono 14/500, gap 8. Stated minimum size 18.
- **No light/dark variants**: the same file is shown on both dark and light backgrounds.
- Logo palette (non-token, literal): tile `#b0cf45`, dots `#d4e98f`, floor `#f6f3ea`, ink `#17140f`.
- Unused alternates: `gamebudz-icon.svg` (single head on the lime tile; `Elephant Logo.dc.html` labels it "used in the prototype", which is stale) and `gamebudz-icon-side.svg`. The explorations page suggests a simpler mark (head tile, 2a) for 16–20 px tray/favicon use, because the pair "reads well from 56px up".
- GPUI note: the SVGs use `feTurbulence` + `feDisplacementMap` (rough edges) and many fills. Render them as a full-color image (`img()` / rasterize via resvg, or ship pre-rendered PNGs @1x/@2x), not with `svg()`, which renders a single-color mask.

## 7. Interactions & animation
- **Spinner**: `loader-circle` rotates 360° per 1 s, linear, infinite. Used in the connecting badge, the connecting banner, and the Join button.
- **Hover**: rows, buttons and tiles switch fill or text color instantly (values above). Message rows get `--bg-hover-soft` and show the gutter time.
- **Speaking**: the ring and tile border toggle live. The mock randomizes speakers every 700 ms; muted users never speak. Me speaking = in voice, not muted, and (PTT key held, or VA level > threshold).
- **PTT**: holding the key (default V) while focus is not in a text field sets Transmitting. Releasing it ends.
- **Esc priority**: context menu → invite modal → settings → switcher dropdown.
- **Room switch** clears unread and mention state for that room. **Space switch** leaves voice/settings and goes to main. Each space remembers its last room.
- **Sending** while online: the mock simulates a reply (typing indicator after 0.9 s, reply at 2.6 s). Offline sends are queued.
- **Toasts**: 2.6 s auto-dismiss.
- **Input meter**: animates (about 110 ms ticks) while Settings › Audio is open or while VA is on in voice.
- **Context menu**: opens on right-click of a voice participant or tile (not self). Its slider drags horizontally.
