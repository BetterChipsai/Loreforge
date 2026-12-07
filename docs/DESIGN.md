# Design

## Concept: a field codex at the table

Loreforge gets used in two situations. The DM preps at a desk. Everyone else looks something up, mid-session, on a phone or laptop in a dim room.

The interface should feel like a well-kept field notebook: cool paper, dark ink, a precise hand. It doesn't imitate parchment or play dress-up. Reading comes first.

The one memorable element is **how hidden content looks to the DM**. Anything players can't see carries a *seal*: a wax-coloured margin rule with a small lock and the names of whoever can see it. That is the product's core promise (per-player visibility) made visible. Everything else stays quiet: ink, paper, hairlines.

What we avoid (SPEC §10):
- fake-parchment cream with terracotta
- near-black with a single neon accent
- identical rounded cards with the same soft shadow everywhere
- ALL-CAPS eyebrow labels

We use sentence case everywhere, hairline rules instead of shadows, and square-ish corners (4 px) instead of pill cards.

## Three principles

1. **Answer the table in five seconds.** Put the answer first: title, summary and the infobox's quick facts sit above the fold on a phone. Long-form prose sits in a comfortable measure (65–75 characters). Nothing essential lives behind a hover on touch devices.
2. **Secrets look like secrets, and only to the DM.** The seal (wax colour, lock, audience chips) marks every DM-only or partially shared element in the DM's view, including the effective audience when a container narrows it. Players never see a hint that anything was hidden. Their view is just the text.
3. **Quiet by default.** One chromatic colour carries meaning (Wax = gated), and one functional colour (Verdigris) handles focus and links. Everything else is Ink on Fog. Hierarchy comes from typography and spacing, not boxes and shadows.

## Colour

Six named colours. Semantic tokens map onto them per theme (see `web/src/styles/tokens.css`).

| Name | Light | Dark | Role |
|---|---|---|---|
| **Fog** | `#F2F3F0` | `#13171E` | Page background (in dark mode this becomes "Night") |
| **Chalk** | `#FBFBF9` | `#1B2029` | Raised surfaces: sidebar, infobox, menus, inputs |
| **Ink** | `#1B212B` | `#E6E8E3` | Primary text and primary buttons |
| **Pewter** | `#5A6370` | `#9AA3AE` | Secondary text, captions, icons |
| **Wax** | `#A3324F` | `#E0708C` | The seal: DM-only / partially shared content, audience chips |
| **Verdigris** | `#23706A` | `#6FC2B9` | Focus rings, links on hover, positive states |

Lines and borders:
- Decorative hairlines are Ink at low opacity (`--line`: 14 % light / 16 % dark).
- Control boundaries that identify an interactive element (inputs, secondary buttons) use `--control-border` (`#7F8791` light / `#6B7480` dark). It reaches at least 3:1 against Fog and Chalk, meeting WCAG 1.4.11.

Errors use Wax's shape with a distinct warning icon and text, never colour alone.

Warnings (the `warning` tone of `Alert`) are for something that isn't broken but that the reader must know before going on, above all data leaving the network. They use Wax's border, a heavier left edge and the triangle icon, and stay on the page while the control they warn about is there: never a tooltip, never colour alone. Switching such a thing on asks for a confirmation with a required checkbox, and switching it off asks for nothing.

Secrets are write-only fields: `type="password"`, `autocomplete="off"`, no value shown after saving (at most the last four characters, as text), the field empty again after every save, also after an error, and the secret never in the query cache, the URL or storage.

Contrast (WCAG AA, checked by `web/src/styles/contrast.test.ts`):
- Ink on Fog/Chalk ≥ 12:1.
- Pewter on Fog/Chalk ≥ 4.5:1.
- Wax on Fog/Chalk ≥ 4.5:1.
- Verdigris on Fog/Chalk ≥ 4.5:1.
- The same pairs hold in the dark theme.

## Type

| Role | Face | Notes |
|---|---|---|
| Long-form (article bodies, summaries, prompts in view mode) | **Source Serif 4** (variable) | Optical sizing; generous 1.6 line height |
| UI (navigation, forms, buttons, infobox labels) | **IBM Plex Sans** | Humanist, clear at small sizes, good German glyph coverage |
| Data (in-world dates, stat-like values, ids in admin) | **IBM Plex Mono** | Used sparingly |

All fonts are self-hosted from `@fontsource` packages: no CDN, no external requests.

**Type scale** (ratio 1.2, base 16 px UI / 17 px reading):

| Token | Size | Use |
|---|---|---|
| `text-xs` | 12.5 px | Chips, metadata |
| `text-sm` | 14 px | Secondary UI, captions |
| `text-base` | 16 px | UI default |
| `text-read` | 17 px | Article body (serif) |
| `text-lg` | 19 px | Section headings (h3), infobox title |
| `text-xl` | 23 px | h2 |
| `text-2xl` | 28 px | Page title on phones |
| `text-3xl` | 34 px | Page title on wide screens |

Headings in articles use the serif, semibold, and sentence case. There are no letter-spaced capital labels. Group labels use Plex Sans at `text-sm`, medium weight, in Pewter.

## Space, shape, motion

- **Spacing:** a 4 px grid. The reading column caps at `68ch`.
- **Corners:** 4 px radius on controls and 6 px on popovers. No large rounded cards.
- **Elevation:** hairline borders; popovers and menus get a single subtle shadow.
- **Motion:** 120–160 ms ease-out for menus and popovers. Nothing animates on page load. With `prefers-reduced-motion`, transitions (including Leaflet zoom and fade) are disabled.
- **Focus:** a 2 px Verdigris ring with a 2 px offset, always visible for keyboard focus (`:focus-visible`).

## The seal (DM view only)

```
│▌ 🔒 Only you · Mira, Tobin                     ← audience chips in Wax
│▌ The innkeeper is the missing heir. He knows
│▌ the party saw the signet ring…
```

- A 3 px Wax rule on the left edge, a faint Wax-tinted background (6 % light / 10 % dark), a lock icon and chips naming the audience.
- If the effective audience is narrower than the audience that was set, the chip reads "Effectively: Mira (narrowed by page)".
- The same treatment marks gated sheet fields and sections, relations and map pins/layers in the editors.
- Players never receive gated metadata, so the seal simply never renders for them.

## Wireframes

### Page view (wide)

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ Loreforge  [Universe ▾]           [Search… Ctrl K]        [View as ▾] [◐] [☺]│
├───────────────┬──────────────────────────────────────────────┬───────────────┤
│ Articles      │ Regions › The Vale › Emberfall               │ ┌───────────┐ │
│  ▸ Lore       │                                              │ │ portrait  │ │
│  ▸ House rules│ Emberfall                                    │ └───────────┘ │
│ Regions       │ A mining town that never sleeps. (summary)   │ Emberfall     │
│  ▾ The Vale   │                                              │ Town · Vale   │
│    Emberfall  │ Overview ─────────────────────────────────── │ Status Stable │
│ Characters    │ Serif body text at a comfortable measure…    │ Pop. 2,400    │
│ Sessions      │ │▌🔒 Only Mira                                │ Ruler Aldric  │
│ Maps          │ │▌ Secret text shown sealed to the DM…       │ Services …    │
│               │ Architecture ─────────────────────────────── │               │
│               │ …                                            │ On maps (2)   │
│               │ Characters here · Sessions · Referenced by   │               │
└───────────────┴──────────────────────────────────────────────┴───────────────┘
```

On phones the sidebar becomes a drawer, and the infobox moves above the article (portrait, then quick facts).

**The page header** holds, in this order: the title, the kind's subtitle, the summary, the tags, and the page's place on its maps (ADR-138):

```
Grimwood
Forest · The Ember Reach
An old wood the roads go around. (summary)
[Rumours] [Cursed]
◉ Show on map  on The Ember Reach          ← or "▦ Open The Ember Reach"
```

- "Show on map" is a Verdigris link with a pin icon, described by the muted "on {{map}}"; it opens the map fitted to the page's own area or centred on its pin, highlighted. Without a place it reads "Open {{map}}" for a map the page lists or that depicts it, and without either the line isn't there.
- The DM's page tools under the header (the seal line, Edit, Reveal, History, Trash) end with a muted "Not marked on a map yet." and a "Mark it on {{map}}" link to the map editor, for a region or site with a map but no place yet for "Show on map". It is a DM tool, so it is gone under "View as".
- **The maps field** in a region's or site's infobox ("Maps", "Maps and floor plans") reads one map inline and several as a list, in the DM's order, each opening its map on the page's place there. The editor lists them as rows with "Main map" on the first of two or more, a seal where not every player sees the map, move and remove buttons, and below them a select and an "Add map" button.

### Page editor

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ Emberfall · Site            Saved ✓            [Audience: All players ▾] [Done]│
├──────────────────────────────────────────────────────────────────────────────┤
│ Title [Emberfall            ]   Summary [A mining town that…   ] (visible to │
│ Quick facts: Type [Town ▾] Status [Stable ▾] Ruler [@Aldric   ] …  everyone)│
├─ Common │ Settlement │ Structure │ More prompts │ DM ─────────────────────────┤
│ Overview                                            [Audience: inherit ▾]    │
│ ┌──────────────────────────────────────────────────────────────────────────┐ │
│ │ Rich text…  type / for blocks, @ or [[ to link a page                    │ │
│ └──────────────────────────────────────────────────────────────────────────┘ │
│ Sensory impressions — What would a newcomer notice first?  [inherit ▾]       │
│ ┌──────────────────────────────────────────────────────────────────────────┐ │
└──────────────────────────────────────────────────────────────────────────────┘
```

### Map view

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ ← The Vale        Map of the Vale              [Find a pin or area…]  [Edit]│
├───────────────────────────────────────────────────────────────┬──────────────┤
│   ░░░░░░░░░░░░░░░░                                            │ Floors       │
│   ░ ●Emberfall    ░        ▲Old Tower                         │ (•) Surface  │
│   ░  [■ Grimwood] ░◆ Crossing                                 │ ( ) Mines    │
│   ░░░░░░░░░░░░░░░░                                            │ Overlays     │
│   [+]                                                         │ [x] Borders ▭│
│   [−]              ●Hollow Pass                               │ Groups       │
│                                                               │ [x] Towns    │
│                                                               │ [ ] Rumours  │
└───────────────────────────────────────────────────────────────┴──────────────┘
```

On phones the legend becomes a bottom sheet. Pins are at least 32 px touch targets.

**Areas** (ADR-134, ADR-135) mark whole regions as polygons, rectangles or circles:
- A translucent fill (18 %) with a solid 2 px outline, in the area's own colour or else its group's, from the pin palette.
- A label chip at the area's label point: the dark label of a pin with a colour dot in front, at least a 32 px target. With the label hidden, the chip is just the dot. Screen readers hear the label and the kind ("Port Emberly, area"), so a chip isn't taken for a pin with the same label.
- Areas lie under every pin, larger ones under smaller ones, so a town inside a kingdom stays clickable.
- A click on the fill or the chip does what a pin does: it opens the linked page or map, or a popover with the area's own label and description at the point clicked. From the keyboard, the chip is the button; the chips come before the pins, largest area first.
- Highlighted (a deep link, a search match): a bolder outline and fill, and a Verdigris ring on the chip. Selected (in the editor): a Wax ring.
- The seal, in DM views only: a dashed outline in the area's colour and the dashed Wax ring on the chip, as on pins.
- The legend's **Groups** switch a group's pins and areas together. The search finds both and marks each with its kind.

### Map editor

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ Editing map · The Vale                     Saved ✓ [Preview as player] [View]│
├──────────────────────────────────────────────────────┬───────────────────────┤
│ (•) Surface ( ) Mines  [◉ Pin][⬠ Polygon][▭ Rect][○] │ Pins and areas │ Map …│
│ ┌──────────────────────────────────────────────────┐ │ Edit area  ← All pins │
│ │   ░░░░░░░░░░●                                    │ │ Label [Grimwood     ] │
│ │   ░ [■ Grimwood] ◦                               │ │ Colour ■■■■■■■■       │
│ │   ●░░░░░◦░░░░●            ┼                      │ │ Opens (•) A page      │
│ │                                                  │ │ Shape                 │
│ └──────────────────────────────────────────────────┘ │ Move by → [  ] ↓ [  ] │
│ 3 corners set. Click to add more. To finish, …       │ Who can see this area │
│ [Place a point in the centre] [Remove last point]    │                       │
│ [Finish shape] [Cancel shape]                        │                       │
└──────────────────────────────────────────────────────┴───────────────────────┘
```

- **Tools** above the map, as radio tiles: Pin (the default), Polygon, Rectangle and Circle. With a shape tool the cursor is a crosshair, a Verdigris cross marks the map's centre, and the drawing bar under the map says what to do next and offers the keyboard's buttons. The shape so far is dashed in Verdigris and follows the pointer; the points set are white dots, and the first corner of a polygon that can be closed is a larger filled one.
- **Area fills let clicks through** in the editor, so a pin can go inside an area. An area is chosen by its label chip or from the list; the selected one has a Wax ring on its chip and a bolder outline.
- **Edit handles** on the open area, above everything: white dots ringed in Verdigris at its corners (squares on a rectangle), smaller hollow ones in the middle of a polygon's edges, which add a corner when dragged, and a filled one on a circle's edge for its radius. The label chip moves the whole area. Every handle is a 24 px target.
- **The side panel** lists pins and areas in two sections under one search ("Pins and areas on Surface"), with checkboxes for bulk changes to both. An area's panel mirrors a pin's, with a colour but no icon, "Create page from area" (a region), and the shape as numbers, the keyboard's way to edit it, including "Move by".

## Copy

- Sentence case and plain active verbs: "Reveal to all players", "Save changes", "Invite a player".
- Errors say what happened and how to fix it: "This invite link has expired. Ask your DM for a new one."
- Empty states invite the next action: "No regions yet. Create the first one to start mapping your world."
- All copy lives in `web/src/i18n/locales/{en,de}`. German is written natively, not machine-literal.
