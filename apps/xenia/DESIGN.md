# Xenia design system

One messenger, five native dialects. The features, words and data are the same everywhere; navigation, shape, density,
type, material and motion are each platform's own. Someone who lives in Messages, Google Messages, Teams, or GNOME's
own apps should find Xenia already familiar.

Code: `src/theme/` (tokens, palettes, motion), `src/ui/` (styled controls over `nsh_base`), `src/ui/gallery.rs`
(every control in every state; shown in place of the app when `XENIA_GALLERY` is set, once the shell asks
`ui::gallery::requested()`). Features use `ui` only: no colors, radii, font sizes or `nsh_base` controls of their own.

## Identity that travels

- **Account color and symbol.** Every account has one of nine colors (red, orange, green, teal, blue, indigo,
  purple, pink, brown, in the core's order) and a symbol. They mark the account everywhere: a badge on avatars
  when several accounts are signed in (42 % of the avatar, its symbol at 62 %, `ui::badged_avatar`), tabs in By Account mode, the tint of my bubbles when Settings says so.
- **People and rooms.** People are circles; rooms are rounded squares (25 % of the side) so a group reads as a group at
  a glance. Photo, else initials on Messages-style gray (people) or the room's own color (rooms).
- **My bubbles** take the account or chosen color, always with white text at 4.5:1 or better (7:1 with Increase
  Contrast): a fill too light darkens until it reads. Received bubbles are the platform's neutral.
- **Room badge.** `#` beside a room's name, a globe for public rooms. Unread is a filled dot, mentions a count.

## Platforms

`theme::Platform` is chosen once at start from `os()`: `Ios`, `MacOs`, `Android` (`Material`), `Windows` (`Fluent`),
`Linux` (`Adwaita`). Web follows the desktop dialect of its host idiom (Adwaita shapes, system font). Size classes then
choose compact or regular structure inside each dialect.

### iOS 27 (Liquid Glass)

- **Navigation.** One `NavStack`. The list has a large title that folds inline on scroll, a search field under it,
  the account switcher (avatar) leading and compose trailing on glass. By Account mode adds a floating glass tab bar,
  one tab per account (its symbol, its color when selected). Conversation pushes; edge swipe back always works.
  Sheets with detents for new message, settings, room details. iPad regular width: split view, list and conversation.
- **Lists.** Plain list for conversations (full bleed, separators inset to the text). Settings use inset grouped
  sections on `grouped-background`, 26pt radius cards.
- **Controls.** Capsule buttons, glass for floating chrome, system switch (51x31), segmented control with one sliding
  thumb. Swipe actions on rows (pin, mute, archive leading; delete trailing), long press for the context menu.
- **Haptics.** Selection on segment, tab and switch changes; light impact on send and swipe commit; success
  notification on verification.

### macOS 27

- **Navigation.** Three columns: sidebar (accounts, folders), conversation list, conversation; an inspector for
  details. Unified toolbar on glass with filter, compose, search; the window draws its own title row
  (`title_bar_insets` for the traffic lights). Full application menu with shortcuts.
- **Density.** Body 13, rows 28 (sidebar) and 56 (conversations), controls 22 / 28, popovers and menus anchored to
  their trigger, hover on everything pressable, focus ring in the accent color.
- **Selection.** Sidebar and list selection is one rounded fill (8pt) inset from the edges, accent when the list
  has focus.

### Android (Material 3 Expressive)

- **Navigation.** Top app bar (search bar on the list, title and actions in a conversation) and a FAB (extended
  "Start chat" that shrinks to an icon on scroll). Window size classes: compact uses a navigation bar for accounts
  in By Account mode, medium a navigation rail, expanded a rail plus list-detail. Predictive back: the page shrinks
  and follows the finger, then returns or leaves.
- **Surfaces.** Tonal elevation (`surface-container` levels), no hairlines between conversation rows. Settings are
  Material lists in rounded groups (segmented list, 28 outer, 4 inner).
- **Controls.** Pill buttons (filled, tonal, outlined, text), 48dp targets, switch 52x32 with a thumb that grows when
  checked, connected button group as the segmented control, snackbars for undo.
- **Haptics.** Through the system: impact on long press and swipe commit, selection on toggles.

### Windows 11 (Fluent 2)

- **Navigation.** `NavigationView` pane on the left (accounts, folders) that collapses to icons, a list column and
  the conversation; the title bar is the app's (Mica under it, caption buttons from `title_bar_insets`). Back button
  in the title row when a page is pushed.
- **Surfaces.** Mica window backdrop (`layer` tokens over it), cards with 1pt stroke and 8pt radius for groups and
  settings, 4pt controls, accent fill for primary, subtle (transparent) buttons in toolbars.
- **Selection.** List rows get a subtle fill and a 3x16 accent pill inside the row's rounded fill, the NavigationView
  way. It is drawn inside the item's own fill, never as a border on one side of a container.
- **Focus.** Two-ring focus: 2pt outer in `focus-outer`, 1pt inner in `focus-inner`.

### Linux (GNOME, libadwaita)

- **Navigation.** `AdwNavigationSplitView`: sidebar list and content, each under its own header bar (flat, window
  controls at the end, title centered). Narrow windows collapse to a navigation stack with back arrows; the header
  bar owns search and the primary menu.
- **Surfaces.** Boxed lists (12pt radius, 1pt `card-shade` border, rows separated by hairlines) for settings,
  `.navigation-sidebar` style list (6pt rounded selection) for conversations, pill buttons for suggested actions.
- **Controls.** 34pt buttons with 6pt radius, flat in header bars, `suggested-action` blue, `destructive-action` red.
  Switch 48x26. `AdwToast` at the bottom center.

## Typography

System faces only; nothing is bundled. If the named family is missing the platform falls back to its UI font.

| Role | iOS (SF Pro) | macOS (SF Pro) | Android (Roboto Flex) | Windows (Segoe UI Variable) | GNOME (Adwaita Sans) |
|---|---|---|---|---|---|
| display | 34 bold | 26 bold | 32 regular (headline L) | 28 semibold (title) | 26 heavy (title-1) |
| title | 22 bold | 17 bold | 22 regular (title L) | 20 semibold (subtitle) | 20 bold (title-2) |
| headline | 17 semibold | 13 bold | 16 medium (title M) | 14 semibold (body strong) | 15 bold (heading) |
| body | 17 | 13 | 16 (body L) | 14 | 15 |
| callout | 16 | 12 | 14 (body M) | 14 | 15 |
| subhead | 15 | 11 | 14 medium (label L) | 12 | 13 |
| footnote | 13 | 10 | 12 (body S) | 12 | 12 (caption) |
| caption | 12 | 10 | 11 medium (label S) | 12 | 12 |

Line heights follow each platform (iOS +5 at body, Material 24 for body L, Fluent 20 for body). Tabular figures for
times and counts. Text scales with the user's setting; display text caps at 1.5x.

## Spacing, density, radii

- **Spacing** is one 4pt scale for all: 2, 4, 8, 12, 16, 20, 24, 32. Page margin 16 (20 on iOS regular width, 24 on
  Windows pages, 12 in GNOME boxed lists).
- **Targets.** 44pt iOS, 48dp Android; desktop controls 28 (macOS 22 small), Windows 32, GNOME 34.

| Radius token | iOS | macOS | Android | Windows | GNOME |
|---|---|---|---|---|---|
| `radius-control` | full | 7 | full | 4 | 6 |
| `radius-field` | 12 | 7 | 4 (filled, top) / full (search) | 4 | 6 |
| `radius-card` | 26 | 12 | 28 / 4 inner | 8 | 12 |
| `radius-popup` | 22 | 12 | 16 | 8 | 12 |
| `radius-sheet` | 38 | 16 | 28 | 8 | 18 |
| `radius-row` | 0 | 8 | 28 / 4 | 4 | 6 |
| `radius-bubble` | 18 | 14 | 20 / 4 | 6 / 2 | 16 / 4 |

## Materials

- **Apple:** Liquid Glass (`glass_effect(Regular)`) for floating chrome (tab bar, toolbar groups, the compose capsule,
  jump-to-latest), with `backdrop_blur` fallback; solid grouped backgrounds for settings. Never glass on glass.
- **Android:** tonal surfaces only (`surface-container-lowest` to `-highest`); no blur.
- **Windows:** Mica on the window (`layer` is a translucent wash over it); Acrylic look (`popover` with blur) for
  flyouts and menus.
- **GNOME:** opaque. Header bars share the window color; sidebars `sidebar` shade; no blur.

## Messages

| | Shape | Runs | Mine | Theirs |
|---|---|---|---|---|
| Apple | 18pt rounded, tail on the last of a run at the outer bottom corner | 2pt apart, tail only on last | account tint, white | `bubble-in` gray |
| Android | 20pt pill-ish | inner corners 4pt toward the sender's edge on joined sides | tint, white | `surface-container-high` |
| Windows | 6pt, joined corners 2pt | 2pt apart | `bubble-out` (tint wash in light, tint in dark) | `card` with stroke |
| GNOME | 16pt, joined corners 4pt | 2pt apart | tint, white | `card` |

Sender name above the first bubble of a run in groups (in the person's color on Android and GNOME, muted elsewhere);
avatar beside the last. Delivery marks: clock (sending), check (sent), double check (read), warning (failed, red, with
Retry).

## States

- **Hover** (desktop only): `hover` wash, 120ms in. Never moves or grows anything.
- **Pressed:** buttons scale 0.97 (icon buttons 0.95) on the soft settle and deepen the wash; rows deepen to `pressed`.
  Android adds the ripple; Apple dims glass controls.
- **Selected:** one fill per list, `selection` (sidebar, list) or `primary` text in tabs. Same fill whether pressed or
  open. Never a one-sided border.
- **Focus:** ring outside the control, 2pt (`ring`), radius = control radius + 2. Windows adds the 1pt inner ring.
  Shown for keyboard focus only.
- **Disabled:** 40 % opacity, no hover or press. **Loading:** spinner in place of the leading icon, label stays, 70 %
  opacity, presses refused.

## Icons

One family, **Phosphor** (MIT, `src/ui/icons/PHOSPHOR-LICENSE`), drawn from SVG paths in `src/ui/icons/glyphs.rs`,
colored by `currentColor` from tokens. Regular weight for chrome, Fill for selected tabs and status (Apple and Material
both fill the active destination). Why one family: SF Symbols and Segoe Fluent Icons cannot be bundled, Material
Symbols and Adwaita icons would need four families kept in step, and Phosphor's regular weight sits close to SF
Symbols' and Fluent's stroke. Sizes: 16 (desktop inline), 20 (desktop toolbar, mobile inline), 24 (mobile bars), 28
(empty states 48). Account symbols stored as SF Symbol names map to Phosphor in `Icon::from_symbol`.

## Palettes

Raw values live only in `src/theme/palettes/*.json` (shadcn `cssVars`, light and dark) and the `*-contrast.json`
overlays applied when Increase Contrast is on. Roles beyond shadcn's: `grouped-background`, `layer`, `hover`,
`pressed`, `selection`, `selection-foreground`, `separator`, `bubble-in`, `bubble-in-foreground`, `bubble-out`,
`link`, `success`, `warning`, `unread`, `focus-outer`, `focus-inner`, `glass-tint`, `scrim`, `skeleton`, and the nine
`person-0` to `person-8`.

- **Apple:** system colors (`systemBlue` accent, Messages gray bubbles, `systemGroupedBackground`).
- **Android:** a Material 3 baseline scheme generated from Xenia blue (#0B57D0 primary), tonal surfaces; dynamic color
  is a later step.
- **Windows:** Fluent neutral ramp, accent `#005FB8` / `#60CDFF`.
- **GNOME:** Adwaita palette: accent `#3584e4`, window `#fafafb` / `#222226`, cards white / `#36363a`.

Increase Contrast darkens secondary text to at least 7:1, strokes to 3:1, and makes `separator` and `border` solid.
NSH 0.8 reports no system contrast setting, so the overlay follows the app's own Accessibility setting
(`theme::set_contrast`) until it does.

## Motion tokens

`theme::motion_tokens()` returns the current platform's set, already zero when Reduce Motion is on.

| Token | Apple | Android | Windows | GNOME | For |
|---|---|---|---|---|---|
| `instant` | 120 | 100 | 83 | 100 | hover, color |
| `fast` | 180 | 200 | 167 | 150 | press, control state |
| `base` | 250 | 300 | 250 | 250 | selection slide, glyph swap, leave |
| `slow` | 350 | 450 | 333 | 300 | open menu, dialog, sheet |
| `slower` | 500 | 600 | 500 | 450 | list wave, page |
| enter easing | spring 0.35 bounce 0 | emphasized decelerate (0.05,0.7,0.1,1) | (0,0,0,1) decelerate | ease-out-cubic | |
| move easing | spring snappy | emphasized (0.2,0,0,1) | (0.55,0.55,0,1) point-to-point | ease-in-out-cubic | |
| exit easing | ease-in, faster | emphasized accelerate (0.3,0,0.8,0.15) | (1,0,1,1) accelerate | ease-in-cubic | |
| press | 0.97 spring stiff | ripple + 0.98 | 0.98 | none, wash | |
| spring (structure) | 500 / 45 / 1 | 380 / 34 (spatial default) | none (curves) | 600 / 50 | sheets, swipes |
| spring (playful) | 300 / 18 | 700 / 24 (expressive fast spatial) | n/a | 400 / 22 | reaction pop |

Distances 4 / 8 / 16 / 24; enter scale 0.96 (Apple, GNOME), 0.92 (Material), 0.95 (Fluent). Leaving is faster than
entering. Everything runs on the UI thread at the display's rate; nothing loops unless visible and live.

## Motion inventory template

Write one per screen before its code; verify each line in the running app.

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Press and hover on each control | transition, `.active` / `.hover` | `instant`, `fast`, press scale | wash only |
| Glyph or label that changes | motion swap (scale 0.25, fade) | `base` | cross-fade |
| Selection that moves | one animated indicator | `base`, move easing | jump |
| Content arriving or leaving | motion enter / exit, capped stagger | `slower`, enter easing, 8pt | fade |
| Surface open / close | popup starting / ending style, dialog motion | `slow` in, `base` out | fade |
| Layout change by the user | `animate_layout` | `base` | jump |
| Drag, swipe, throw released | spring with velocity | structure spring | settle at once |
| Loading | skeleton pulse, spinner | 1.6s pulse, paused off screen | still skeleton |
| Live | typing dots, recording level | 1.2s loop, paused when idle | static dots |

### Inventory: `ui` controls

| Change | Motion |
|---|---|
| Button press | scale 0.97 (icon 0.95), `fast`, soft settle; wash deepens |
| Button loading | spinner fades in over the icon slot, label dims to 70 %, `base` |
| Switch toggle | thumb slides, track color, `base` move easing; Material thumb grows 16 to 24 |
| Segmented / Tabs | one indicator slides to the selection, `base` |
| Menu / Popover open | grows from the trigger's corner from 0.96, slides 4pt, `slow`; leaves `base` |
| Dialog | scrim fades, card rises 8pt from 0.97, `slow` |
| Sheet | platform sheet; Apple and Android spring, desktops ease-out `slow` |
| Toast | rises 16pt in from the bottom, `slow`; leaves down and fades `base` |
| Skeleton | slow pulse while loading, fades out as content fades in, `base` |
| Message bubble arrives | rises 8pt and fades, `slow`, enter easing; mine also scales from 0.96 |
| Swipe row | follows the finger, springs open or closed with release velocity |
| Badge count | pop 1.0 to 1.15 and back, playful spring |
| Reduced motion | all of the above become fades or instant; spinner keeps turning |

## Shell, lists and search

Structure per size class (`horizontal_size_class()`): compact is one stack on every platform (the list, then the
conversation pushed over it); regular shows the dialect's columns. A window resized across 600pt keeps what is open:
the selection and the routes live in `shell::Nav`, outside the layout that shows them.

| Dialect | Regular | Compact |
|---|---|---|
| iOS / iPadOS | sidebar of sources, the list, the conversation | stack; By Account adds the floating glass tab bar |
| macOS | three columns: sidebar, list, conversation; toolbar over list and conversation | stack in the window |
| Android | navigation rail (By Account) or none, list, detail | stack; navigation bar in By Account; predictive back |
| Windows | NavigationView pane (collapses to icons below 1000pt), list, conversation; title row is the app's | stack with a back button in the title row |
| GNOME | split view: sidebar under its header bar, content under its own | stack with back arrows in the header bar |

Search: a command palette over the window on the desktops (`mod+k`), a pushed search page on phones. New Message
opens search too: its People results start a direct chat. Settings open in a window of their own on the desktops
(`mod+,`) and as a page over the app on phones (iOS page sheet, full screen elsewhere).

Keys: the menu bar carries them on macOS and Windows; on Linux they are bound directly. `mod` is Command on Apple
keyboards and Control elsewhere: `mod+n` New Message, `mod+k` and `mod+f` search, `mod+,` Settings, `mod+1` to `mod+9`
the sidebar's sources, `shift+mod+u` read or unread, `shift+mod+k` mark all read, `mod+i` details, `ctrl+tab` and
`ctrl+shift+tab` next and previous conversation, and the sidebar on `ctrl+mod+s` (Mac) or `f9` (elsewhere).

### Inventory: shell

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Phase changes (launching to welcome or ready, failure) | motion enter on the new root | `slow`, enter easing, fade | fade |
| Push / pop a conversation (compact) | native stack transition; edge swipe and Android predictive back follow the finger | platform | platform (cross-fade) |
| Select a conversation (regular) | row selection fill moves via `moves_colors`; detail cross-fades in | `instant` fill, `base` fade | fill swaps, fade |
| Sidebar selection | the selected item's fill (Windows pill) fades in, the previous fades out | `base`, move easing | jump |
| Sidebar show / hide, Windows pane collapse / expand | column widths animate with `animate_layout` | `base`, ease in-out | jump |
| Compact / regular switch on resize | structure rebuilds; nothing animates while the window is dragged | none | none |
| Palette open / close | scrim fades, card rises 8pt from 0.97 | `slow` in, `base` out | fade |
| Settings | desktop: a window of its own (the system's); phones: page rises 24pt and fades in | `slow` | fade |
| Tab bar (By Account) selection | selected tab's fill and label color move | `base` | swap |
| Account pages swipe | paged scroll follows the finger, snaps with velocity | native paging | native |

### Inventory: conversation lists

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Row press / hover | wash on press, hover fill on desktops | `instant` | wash only |
| Loading | skeleton rows in the real row's shape pulse; fade out as rows fade in | 1.6s pulse, `base` | still skeleton |
| Rows arrive, leave, reorder | virtualized `list` keyed by conversation; position kept by key | native list | instant |
| Unread dot appears / goes | dot scales 0.5 to 1 and fades | `fast`, enter easing | fade |
| Mention mark, muted bell, pin state | glyph swap fade | `base` | swap |
| Swipe actions | row follows the finger, springs open or shut with release velocity; light impact on commit | structure spring | settle at once |
| Context menu | grows from the press point from 0.96 | `slow` in, `base` out | fade |
| Filter chosen | chips fade in under the header; filter glyph swaps to filled | `base` | swap |
| Category button selected | the chosen capsule widens and shows its name, others shrink to icons | `base`, move easing | jump |
| Connection notice | banner fades and rises 4pt; leaves faster | `base` in, `fast` out | fade |
| Archive / leave / mark read from a menu | row leaves at once (pending change), comes back if the server refuses | native list | instant |

### Inventory: search

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Results arrive | sections fade in; rows keep their cells by key so typing never flashes | `base` fade | instant |
| Searching | spinner in the field after 400ms only (a fast search never flashes it) | spinner | spinner |
| Highlight moves (palette) | row focus fill | `instant` | swap |
| Clear | field empties, results return to suggestions | `base` fade | instant |
| Palette open / close | as dialogs | `slow` in, `base` out | fade |

## Accounts, settings and security

Settings follow each platform's own settings app. iOS: grouped pages pushed in a stack inside the Settings sheet,
large title on the first page. Android: Material settings, a list of icon rows in tonal segmented groups, pages pushed
with predictive back. macOS: a Settings window whose toolbar holds the panes (General, Accounts, Organize,
Notifications, Privacy); Accounts is a list beside the selected account's page, reordered by drag. Windows: a settings
page with a navigation list on the left and cards on the right, a breadcrumb title over deeper pages. GNOME: a
preferences dialog with a view switcher over its pages and boxed lists, subpages slide in with a back arrow.

Sign-in is one form per network: the address (or server and username), the password, then the server's own line
under the fields, which checks the server while you type (debounced 450 ms for Matrix, 400 ms for XMPP, off the UI
thread) and says who you are about to send your password to.

### Inventory: welcome and sign-in

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Welcome appears | logo, title and button enter in a capped stagger, rising 8pt | `slower`, enter easing | fade |
| Choose a network | page pushes (stack) or the form replaces the chooser | platform push; `base` cross-fade | fade |
| Server check runs | spinner fades in after the debounce, in the status glyph's place | `base` | spinner |
| Server check answers | glyph swaps (spinner to check or warning), message fades and rises 4pt | `base`, glyph swap | swap |
| Sign In pressed | button shows its spinner, label dims; fields disable | `base` | spinner |
| Sign-in fails | error line fades in under the fields; error haptic on phones | `base` | fade |
| Sign-in succeeds | the flow closes (sheet or page) | `slow` | fade |
| Create Account field errors | message under the field fades in, field border takes the destructive color | `base`, `instant` | fade |

### Inventory: settings

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Open a page | native stack push (phones), pane content cross-fade and 8pt rise (desktops) | platform, `base` | fade |
| Pane switcher selection (macOS toolbar, GNOME switcher, Windows nav) | selection fill moves to the chosen pane | `base`, move easing | jump |
| Toggle a switch | thumb slides, footer text cross-fades to the new wording | `base` | swap |
| Choose appearance | segmented indicator slides; the whole app recolors through the theme | `base` | jump |
| Increase Contrast | tokens swap; colors move via each control's `moves_colors` | `instant` | swap |
| Pick an account color or symbol | the ring moves to the chosen swatch; the hero avatar recolors | `base`, `instant` | swap |
| Reorder accounts | dragged row lifts (shadow, 1.02), others make room with `animate_layout`; on phones Move Up / Down in the row menu | `base`, structure spring | jump |
| Account removed | confirmation dialog, then the page pops and the row leaves | `slow` dialog, platform pop | fade |
| Category added / deleted | row enters / leaves with `animate_layout` | `base` | jump |
| Copied (recovery key, contact link) | label swaps to Copied with a check, swaps back after 2s | `base` glyph swap | swap |

### Inventory: security

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Verification sheet opens | platform sheet (phones), dialog card rises 8pt from 0.97 (desktops) | `slow` | fade |
| Verification step changes | title and message cross-fade; artwork swaps with scale 0.9 and fade | `base` | fade |
| Emoji appear | seven tiles enter in a capped stagger (30ms each), rising 4pt | `slower`, enter easing | fade |
| Verified | check glyph scales in from 0.6 on the structure spring; success haptic | spring | fade |
| Stopped / mismatch | warning glyph swaps in; error haptic | `base` | swap |
| Backup status changes | hero glyph and subtitle cross-fade; the section below swaps | `base` | swap |
| New recovery key | key card enters rising 8pt; Copy swaps to Copied | `slower` | fade |
| Device trust changes | badge cross-fades between Verified, Not Verified, Not Trusted | `base` | swap |
| Loading devices | skeleton rows pulse until the list arrives | 1.6s pulse | still skeleton |

## Conversation

One timeline, one composer, the details beside or over them. The timeline is a bottom-anchored virtualized
`list` keyed by row id; diffing and rich-text preparation run on a worker and land in order, newest wins. Details
are an inspector at 900pt and wider on the desktops, a sheet elsewhere; the shell may also push
`conversation_details` as a page.

### Inventory: conversation

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| A new message arrives at the end | bubble rises 8pt and fades; mine also scales from 0.96 | `slow`, enter easing | fade |
| Older history loads above | rows insert above the viewport; the visible row keeps its place; header spinner fades | none for rows, `base` spinner | same |
| Following the end | list follows new rows when within 120pt of the end | native scroll, animated | jump |
| Scroll to latest (button, Alt+Mod+Down, send) | animated `scroll_to_end` | native scroll | jump |
| Jump-to-latest button shows / hides | glass circle scales from 0.9 and fades; unread badge pops | `base`, playful spring for the badge | fade |
| Typing indicator | three dots pulse in turn while someone types, line fades in and out; nothing runs while idle | 1.2s loop, `base` fade | still dots |
| Reply quote jump | list scrolls to the original, its row gets the Selection wash that fades out | native scroll, `slow` fade | jump, wash fades |
| Reaction pill press | wash on press, fill and border move to the selected tone | `instant` | swap |
| Hover actions (desktops) | the action bar fades in over the bubble's corner while hovered | `fast` | appears |
| Message menu (phones) | backdrop blurs and fades, the message and reactions rise into place, actions under it | `slow`, enter easing; medium impact | fade |
| Context / More menu (desktops) | grows from the pointer or trigger from 0.96 | `slow` in, `base` out | fade |
| Reply / edit banner | banner fades and rises 4pt above the field; leaves faster | `base` in, `fast` out | fade |
| Send button appears | scales in from the field's end as text is typed | `base`, enter easing | fade |
| Composer grows | field height follows its lines up to 180pt, then scrolls | layout | same |
| Mention suggestions | list fades in over the field | `base` | fade |
| Staged attachments | chips fade in above the field | `base` | fade |
| Media viewer | dark backdrop fades, the image rises from 0.97 | `slow` | fade |
| Inspector shows / hides | pane slides in from the trailing edge, timeline narrows | `base`, move easing | jump |
| Delete / leave / encryption confirms | `ui` dialog | `slow` | fade |
| Reduced motion | every row above falls back to its last column; no scroll animation | | |

## New Message

From, To and an optional group name as Mail lays out its header, the suggestions under them, the first message at
the bottom. iOS presents it as a large page sheet, Android as a full-screen dialog with a close button, the Mac as a
sheet under the title bar with the action by the message, Windows as a content dialog with its band of buttons,
GNOME as an Adwaita dialog with Cancel and the action in its header bar. Avatars everywhere load their pictures
through the engine's avatar cache and keep their initials underneath.

### Inventory: New Message

| Change | Tool | Tokens | Reduce motion |
|---|---|---|---|
| Opens | iOS page sheet; Android page rises 24pt; Mac card slides down 24pt under the title bar; Windows and GNOME card rises 8pt from 0.97; scrim fades | `slow`, enter easing; scrim `base` | fade |
| Closes (Cancel, Escape, back, opened) | dialog leaves | platform | instant |
| A token is added | grows in from 0.96 and fades where its words were | `fast`, enter easing; selection haptic | fade |
| Backspace selects a token | fill and ink move to the accent; its remove button appears | `fast`, move easing | swap |
| A token is removed | leaves at once; the field moves after the tokens | none | same |
| Group name row (second person) | fades in under To | `base` | fade |
| Suggestions show, words change | list fades in; rows keyed by person, so they keep their place | `fast` | fade |
| Highlight (arrows, desktops) | Selection wash moves with the row | `instant` | same |
| Directory searching | spinner fades in beside the To line after the 250ms pause | `fast` | spinner keeps turning |
| Note under the To line | fades in | `fast` | fade |
| Action title Open / Create / Send | label swaps; spinner while it goes; disabled dims | `fast` | swap |
| Send fails | error line fades in and nudges left and right; error haptic | `slow`, move easing | fade, no nudge |
| Avatar picture arrives | cross-fades in over the initials, which stay under it; none when it was in memory | `base`, enter easing | instant |
| Idle | nothing runs | | |
