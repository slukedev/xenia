# Xenia design system

One messenger, five native dialects. The features, words and data are the same everywhere; navigation, shape, density,
type, material and motion are each platform's own. Someone who lives in Messages, Google Messages, Teams, or GNOME's
own apps should find Xenia already familiar.

Code: `src/theme/` (tokens, palettes, motion), `src/ui/` (styled controls over `nsh_base`), `src/ui/gallery.rs`
(every control in every state; shown in place of the app when `XENIA_GALLERY` is set, once the shell asks
`ui::gallery::requested()`). Features use `ui` only: no colors, radii, font sizes or `nsh_base` controls of their own.

## Identity that travels

- **Account color and symbol.** Every account has one of nine colors (red, orange, green, teal, blue, indigo,
  purple, pink, brown, in the core's order) and a symbol. They mark the account everywhere: a small badge on avatars
  when several accounts are signed in, tabs in By Account mode, the tint of my bubbles when Settings says so.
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
