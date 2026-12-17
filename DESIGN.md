# DESIGN.md

Design guide for the time registration app. Mockups: `docs/design/flows-and-screens.{html,pdf,png}` (original, historical) and `docs/design/screens.figcraft` (the screens as built, FigCraft file; `screens.png` is an overview).
The organisation name and logo in the mockups are placeholders; branding is configurable per deployment.

## 1. Who we design for

- **Employees**: cleaning, technical, kitchen and supervision staff, often with limited digital skills,
  not always Dutch as home language, usually only a smartphone (sometimes old). They use the app twice
  a day for a few seconds.
- **Managers**: site managers (for a school: its principal). Busy, on a laptop or phone, want an overview at
  a glance and no extra admin.
- **Admins**: HR or IT for the whole organisation. Occasional use.

## 2. Principles

1. **One thing per screen.** The employee home screen has one action: START or STOP.
2. **Under 10 seconds, at most 2–3 taps** from opening the app to a confirmed registration.
3. **Always confirm with a time.** "Gestart om 07:42", never just "OK".
4. **Never block the employee for a technical reason.** Out of zone, no location, no network: store,
   flag, explain in one sentence.
5. **No technical words.** No "passkey", "GPS", "sessie", "token", "server" in employee-facing copy.
6. **Respect.** Explain why location is used before asking. Never imply distrust.
7. **Managers get status, not data.** Lists with clear states; details only on demand.

## 3. Copy

- Language: Flemish (nl-BE) first; fr-BE and en later. All strings via the i18n module.
- Register: informal **"je"**.
- Short sentences, everyday words, max ~12 words per sentence on employee screens.
- Sentence case for everything (titles, buttons). Exception: the main action buttons **START** and
  **STOP** in capitals.
- Quotes: “…”. Never low „…” quotes.
- No literal arrow characters in UI text; use icons.
- Times as `07:42`, durations as `7 u 18`, dates as `di 19 nov`.

### Glossary

| Concept | Use | Avoid |
|---|---|---|
| passkey | sleutel | passkey, wachtwoord |
| enroll a device | toestel koppelen | registreren, enrollen |
| linked | gekoppeld | geregistreerd |
| log in | aanmelden | inloggen, sign in |
| start / stop working | starten / stoppen | in- / uitklokken |
| site | vestiging (fixed neutral word) | vestigingsplaats, locatie-ID |
| steering group | sturingsgroep (which school the hours belong to for the payroll processing) | kostenplaats, groep |
| cost centre | kostenplaats (belongs to a vestiging or a groep of vestigingen) | sturingsgroep |
| manager | verantwoordelijke | manager, admin |
| HR role | personeelsdienst | HR, admin |
| admin role | beheerder | admin |
| out of zone | niet op de vestiging | buiten geofence |

### Standard messages

| Situation | Message |
|---|---|
| Started | Gestart om 07:42 |
| Stopped | Gestopt om 15:30 |
| Out of zone | Je bent niet op de vestiging. We hebben je start toch bewaard. Je verantwoordelijke ziet dit. |
| Location denied | We weten niet waar je bent. We hebben je start toch bewaard. |
| Location too coarse | We weten niet waar je bent. We hebben je start toch bewaard. Je locatie is maar tot op 3,0 km nauwkeurig. Zet ‘Exacte locatie’ aan: Instellingen > Privacy en beveiliging > Locatievoorzieningen > Safari-websites. (other phones: Geef je browser toegang tot je exacte locatie (niet ‘bij benadering’) in de instellingen van je toestel.) |
| Offline | Bewaard. We sturen het door zodra je internet hebt. |
| Enrollment code expired | Deze code werkt niet meer. Vraag een nieuwe aan je verantwoordelijke. |
| New phone | Nieuwe gsm? Vraag het aan je verantwoordelijke. |

## 4. Visual language

Colours are Material 3 roles, generated from one seed: the organisation's brand colour
(default `#1e3a8a`, configurable in the settings). Nothing in the CSS hard-codes a colour.

**Seed to scheme.** The server turns the seed into a full scheme with the Material `SchemeFidelity`
variant at standard contrast and serves it as `/theme.css` (crate `crates/theme`). Fidelity keeps the
seed recognisable as the primary container; the other roles are derived tones of the same hue. The
sheet defines custom properties `--md-<role>` for light on `:root`, and the dark set both under
`@media (prefers-color-scheme: dark)` and under `:root[data-theme="dark"]`. `data-theme="light"`
forces light. The reference values for the default seed are in `docs/design/m3-scheme.json`.

| Role (`--md-…`) | Use |
|---|---|
| `primary`, `on-primary` | primary buttons, header logo, focus ring |
| `primary-container`, `on-primary-container` | brand accents |
| `secondary-container`, `on-secondary-container` | selected states, icon tiles |
| `tertiary-container`, `on-tertiary-container` | complementary accent |
| `error`, `on-error`, `error-container`, `on-error-container` | failures, destructive actions |
| `surface`, `surface-container-lowest` … `-highest` | app background and card levels |
| `on-surface`, `on-surface-variant` | main and secondary text |
| `outline`, `outline-variant` | borders, dividers |
| `inverse-surface`, `inverse-on-surface` | snackbars, preview frames |
| `ok`, `ok-container`, `on-ok-container` | in zone, "gekoppeld" |
| `warn`, `warn-container`, `on-warn-container` | out of zone, no location, no device |
| `start`, `on-start` / `stop`, `on-stop` | the START and STOP circle |

Status roles (ok, warn, start, stop) start from fixed greens, ambers and reds and are harmonised
towards the seed hue, with the same tone rules as the other roles (container 90/30, on-container
10/90, solid 40/70). Text always uses the matching `on-*` role of its background.

**Light, dark, system.** The default follows the system. Each device can pick Systeem, Licht or
Donker (component `AppearancePicker`); the choice is kept in `localStorage` (`tr-theme`) and applied
as `data-theme` on `<html>` by the app on start, so a device that overrides its system setting can
flash briefly on load.

- Status is never conveyed by colour alone: always an icon and a word as well.
- Status colours keep at least 4.5:1 contrast on their container in light and dark.
- Typography: system font stack. Body 16 px minimum on employee screens; titles 20–24 px; the main
  action label 24 px bold.
- Icons: Lucide, 2 px stroke.
- Radius: 12 px for buttons and cards, full circle for the main action button.

## 5. Components

- **Main action button**: circle, 150 px minimum diameter, green START / red STOP, label in capitals,
  soft shadow. Disabled state with spinner while the location is read (max 10 s; it ends sooner when the reading is accurate to 100 m).
- **Primary button**: full width on mobile, 48 px minimum height, brand colour.
- **Secondary button**: outlined, same size.
- **Status chip**: small pill with icon + word (Gekoppeld, Geen toestel, Gestart, Niet op de vestiging). In the day detail the zone chip names the site ("Op de vestiging · {vestiging}"), with the "Andere vestiging" chip next to it when that is not one of the person's own sites.
- **Notice card**: icon + one or two sentences; used for messages and warnings.
- **Day summary card**: rows Gestart / Gestopt / Pauze / Gewerkt.
- **Modal** (staff screens): every form that edits one thing (a person, a day, a school, a group, a
  contract type, a sturingsgroep, a day off, an export profile, an API key) opens in a native
  `<dialog>`, in three widths (480, 720, 880 px). Header: title, subtitle and a close button
  ("Sluiten"); the body scrolls; the footer stays in view with the primary action on the right and
  the text button "Annuleren" next to it (a person or a day, whose parts save by themselves, has
  only the close button and no footer). Escape, a press on the backdrop and the close button ask first when something is
  unsaved: the footer then reads "Wijzigingen weggooien?" with "Verder bewerken" and "Weggooien",
  never a second dialog. The page behind does not scroll, the focus returns to what opened it, and
  below 600 px the modal is a full-screen sheet. A modal that shows something once (the new API
  key) has no way out but its own button.
- **QR panel**: QR code at least 200 px, name of the person next to it, countdown, cancel.
- **Impersonation banner**: a full-width bar at the top of every screen, in the warning container
  colour of the theme, while an admin looks along as someone ("{beheerder} kijkt mee als {naam} ·
  loopt af om 14:30") with the button "Stoppen met meekijken" (48 px minimum height, outlined). It
  cannot be dismissed; it is the only way back besides the 30 minute limit. Never colour alone: the
  words say it. While looking along the START/STOP button is disabled and says "Meekijken: je kan
  niet starten of stoppen." below it; other buttons stay visible and answer "Dit kan niet terwijl
  je meekijkt." when used.
- **Look-along form** (Mensen, a person's panel, admins only): the button "Meekijken als {voornaam}"
  opens a short form in the person's modal: one sentence of what you will and will not be able to do, a
  required reason ("Waarom kijk je mee?", placeholder "Bv. hulp bij het aanmelden", 5 to 500
  characters), the passkey check when the server asks for it, then "Starten" and "Annuleren".

## 6. Screens

Employee (mobile first):

| Id | Screen | Notes |
|---|---|---|
| E1 | Welkom / installeer de app | opened from the QR code; Android install button |
| E1b | Zet de app op je iPhone | 3 illustrated steps; shown in Safari when not installed |
| E2 | Maak je sleutel aan | passkey registration |
| E3 | Waarom je locatie? | shown once before the browser permission prompt |
| E4 | Startscherm | greeting, site chip, START, optional install hint, optional "Meldingen" card, unread messages as notice cards with "Gelezen" |
| E5 | Bezig | "Gestart om …", elapsed time, STOP, unread messages |
| E6 | Niet op de vestiging | warning after an out-of-zone registration; never blocks. For a reading that was too coarse the title is "We weten niet waar je bent", with the accuracy line and the how-to for this device (iPhone: "Exacte locatie" under Safari-websites; other phones: browser access to the exact location) |
| E6b | Je stopt … vroeger/later dan je contract | after a stop outside the difference margin; "Je verantwoordelijke ziet dit.", optional "Waarom? Dat hoeft niet." field with "Reden bewaren", "OK"; combined with E6 when the stop was also outside the zone; never blocks |
| E7 | Gestopt | day summary, unread messages; optional install hint |
| E8 | Aanmelden | only when the session expired; one button |
| E9 | Mijn uren | own hours of this week and the three before, one week at a time; quiet link at the bottom of E4 and E7 |

Manager (laptop and mobile):

| Id | Screen | Notes |
|---|---|---|
| M1 | Mijn team | per site; status today; "Medewerker toevoegen"; "Koppel toestel" |
| M3b | Contract (person panel) | below "Contracturen per weekdag": a "Pauze" input per weekday in the same h:mm form, empty shows the placeholder "Vestiging" (the break of the school applies), "0:00" means no break that day, maximum 10:00; saved with "Contract opslaan" and covered by the unsaved-changes warning |
| M3 | Opvolging | third tab of Uren, next to Overzicht (and Export for HR and admins); title of the last closed period ("Week van ma 30 nov tot zo 6 dec", "Twee weken van ...", "Maand november"), "Vorige periode" and "Volgende periode" (disabled at the last closed period), the site filter chips as in Overzicht, lists "Te veel" and "Te weinig" (name, Gewerkt, Contract, Verschil chips, largest difference first, difference after the margin per day); empty: "Iedereen zit binnen de marge." |
| M4 | Locatie van een registratie | in the Uren day panel under "Registraties", for a start or stop that is outside the zone or has poor accuracy: a 120 px inline SVG (zone circle, dot in the right direction at scaled distance, accuracy halo, "N" north marker; a far point sits on the edge with an arrow; theme colours only, `role="img"` with the text as `aria-label`) and the text "340 m ten noorden van Basisschool Voorbeeld (straal 150 m, nauwkeurigheid 25 m)"; once the coordinates are purged: "De locatie is na N dagen gewist." (N is the configured retention) |
| M2 | Toestel koppelen | QR panel with countdown; switches to "Gekoppeld" automatically |

Admin:

| Id | Screen | Notes |
|---|---|---|
| A1 | Vestigingen | name, address, map pin + radius, break length, active, signal overrides ("Zoals de organisatie" by default) |
| A2 | Personen en rollen | assign manager to sites, make admin, deactivate |
| A4 | Groepen | Instellingen › Vestigingen, below the list of schools: "Groepen" with a short hint, "Nieuwe groep" (Naam, "Kostenplaats (optioneel)", Opslaan, Annuleren), a list of groups (name, cost centre, the sites in it or "Nog geen vestigingen") with "Bewerken" and "Verwijderen" ("Zeker?"); a group with sites says "Maak de groep eerst leeg." instead. In the site editor a select "Groep" ("Geen groep" first). Vandaag, Uren and Export offer "Groep: {naam}" next to the schools |
| A7 | Sturingsgroepen | Instellingen › Sturingsgroepen (admin only), after Contracttypes: a short intro (what a sturingsgroep is, apart from the vestiging where someone starts and stops), "Nieuwe sturingsgroep" (Code with the hint "Bv. 4 cijfers, zoals je sociaal secretariaat ze gebruikt", Naam, Opslaan, Annuleren), a list (name, code, Actief or Uitgeschakeld) with "Bewerken", "Uitschakelen" or "Inschakelen" and "Verwijderen" ("Zeker?"); a group in use says "In gebruik: zet de sturingsgroep uit in de plaats." instead of Verwijderen and its code cannot change. Errors: "Begin met een letter of cijfer; daarna letters, cijfers of streepjes, samen hoogstens 20.", "Deze code bestaat al.", "Er bestaat al een sturingsgroep met deze naam." |
| A9 | Export per sturingsgroep | Uren › Export, between "Vestigingen" and "Gebaseerd op" (only when the organisation has sturingsgroepen): the chip group "Sturingsgroepen" with a hint (the days of those groups, wherever they were worked; every school worked at on such a day must have validated it), one chip "1234 · naam" per group. Choosing a group clears the schools and the other way round ("Alle vestigingen" is active when neither is chosen). Problems add "Deze mensen hebben dagen zonder sturingsgroep. Open de persoon om die in te vullen." (names open the person panel). A preview with days without a group, where nothing blocks, says "N dagen hebben geen sturingsgroep en worden zonder groep geëxporteerd." The history column "Vestigingen" reads "Sturingsgroepen: 1234, 5678" for such an export. Uren day rows show a neutral chip with the code, its title is the name |
| A10 | Sturingsgroepen van een verantwoordelijke | Mensen › person panel of a manager (HR and admins only), block "Verantwoordelijke van sturingsgroepen" before "Contract": the hint "Ziet en controleert de uren van iedereen in deze sturingsgroepen, ook op andere vestigingen." and one chip "1234 · naam" per group (pressed = responsible). Adding saves at once; taking one away asks "{naam} is dan geen verantwoordelijke meer van {code · naam}. Zeker?" (Ja/Nee, focus on Nee). Mensen has the chip group "Filter op sturingsgroep" (people whose group is that one today); people only reached through a group are read only (no message, device or school block). Uren has the chip group "Sturingsgroepen": the group view hides "Valideren" and says "Je ziet alleen de dagen die bij deze sturingsgroep horen. Valideren doe je per vestiging." plus "Wacht nog op validatie: {vestiging}" |
| A8 | Sturingsgroepen van een persoon | Mensen › person panel, block "Sturingsgroepen" right after "Vestigingen" (not for beheerders and personeelsdienst): the hint "Voor de loonverwerking. Een dag hoort bij de sturingsgroep van de vestiging waar je die dag eerst startte."; a select "Standaard" ("Geen sturingsgroep" or "1234 · naam", hint "Geldt voor vestigingen zonder eigen sturingsgroep en voor dagen zonder registratie.") and one select per vestiging ("Zoals standaard (1234 · naam)" first). Every change asks first with Ja/Nee (focus on Nee): "Uren op {vestiging} vanaf {datum} naar {code · naam}, in plaats van {oud}?" or, when taking it away, "Sturingsgroep {code} weghalen bij {vestiging}? Vanaf {datum} gelden de uren daar voor {standaard}."; it starts today, "Ander begin kiezen" opens a date. A coming change reads "Vanaf {datum}: {code · naam}". 409: "Er zijn al gevalideerde dagen vanaf die datum. Kies een latere datum of laat de periode eerst heropenen." Verantwoordelijken see it read only: "Alleen de personeelsdienst of een beheerder wijzigt de sturingsgroepen." |
| A3 | Vrije dagen | Instellingen, after Vestigingen: list of recent and upcoming days off (date range, omschrijving, "Hele organisatie" or the school), "Vrije dag toevoegen" (Van, Tot en met, Omschrijving, Geldt voor), delete with "Zeker?"; hint that the contract does not count on such a day; Uren shows a neutral chip "Vrije dag" and contract "-", Vandaag lists nobody as "Nog niet gestart" or "Geen start", Mijn uren marks the day "vrije dag" |
| A5 | E-mail | Instellingen › E-mail (admin only), card "Meldingen per e-mail": a checkbox "Meldingen ook per e-mail versturen" (off by default), "SMTP-server", "Beveiliging" (STARTTLS, TLS, "Geen (alleen voor een server op dit toestel)"), "Poort" (follows the security until changed), "Gebruikersnaam (optioneel)", "Wachtwoord" (once stored: "Wachtwoord ingesteld" with the text buttons "Vervangen" and "Verwijderen" on one line (accessible names "Wachtwoord vervangen" and "Wachtwoord verwijderen"); the stored password is never shown), "Afzenderadres", "Naam van de afzender (optioneel)", a hint about SPF and DKIM, the button "Bewaren" ("Bewaard" status) and the secondary "Testmail sturen" which answers in one line (sent to your own address, not filled in yet, no own address yet, or not arrived). Wrong fields get an inline message under them, all at once |
| A0 | Organisatie | name, short name, colour, logo, time zone; "Signalen": from when "Geen start" and "Niet gestopt" count, the margin on the difference and "Opvolging" (Elke week, Om de twee weken, Elke maand; a school may override it in Vestigingen, "Zoals de organisatie" by default) |

First-run setup (only when there is no admin yet; laptop first, works on phone):

| Id | Screen | Notes |
|---|---|---|
| S1 | Welkom | asks the setup code from the server log; explains what follows (5 short steps) |
| S2 | Je organisatie | name, short name, colour swatches, optional logo, time zone |
| S3 | Je eerste vestiging | name, address, "Gebruik mijn huidige locatie" or coordinates, radius, break |
| S4 | Over jou | your name; checkbox "Ik ben ook verantwoordelijke van deze vestiging" |
| S5 | Maak je sleutel aan | passkey on this device |
| S6 | Klaar | next steps: verantwoordelijken toevoegen, medewerkers toevoegen, toestellen koppelen |

Wizard rules: progress indicator ("Stap 2 van 5"), one topic per screen, "Vorige" always available,
sensible defaults pre-filled, nothing saved until S5 succeeds (then everything in one transaction).

## 7. Interaction details

- Shareable state: every filter and view state (period, site, steering group, tab, section,
  selected person or day) is kept in the URL search params, so a link opens the same view and the
  back button restores the previous one. Ids, dates and enum values only; typed search text and
  unsaved input stay out of the URL (see `AGENTS.md`, "URL state").

- Tap START/STOP: button shows a spinner, location is read, then the confirmation appears in the same
  screen. No navigation, no extra confirm dialog.
- Double tap protection: the button is disabled until the server answers or the action is queued.
- Haptic feedback on success where supported.
- Errors are shown in place, in one sentence, with one action ("Probeer opnieuw").
- Missing registrations: "Vandaag" lists a day without a start (from the configured time, only
  with contract time that weekday) as "Geen start sinds 10:00" and a start without a stop (from
  the configured time, or the next day) as "Niet gestopt sinds 08:00" under "Aandacht nodig";
  the "Vandaag" tab shows how many there are. Never colour alone: icon and word, like the other
  chips.

## 8. Accessibility

- WCAG 2.2 AA.
- Tap targets at least 48 × 48 px.
- Works at 200 % text size without horizontal scrolling.
- Screen reader labels on all icon-only elements; the main button announces its state ("Start je dag").
- Respects `prefers-reduced-motion`.
- Works on small (320 px wide) and old devices; no heavy animations or large images.

## 9. PWA

- Standalone display, brand colour as theme colour, maskable icon.
- Install guidance is part of enrollment (E1/E1b), not a separate help page.
- People who skip it get the offer again on E4 and E7 as a compact, dismissible card (Android with an
  install prompt: "Installeer de app"; iOS Safari: "Toon hoe" opens E1b). Only when the app is not
  installed; never on E5 or while a tap is being processed. "Niet nu" hides it for 30 days on that
  device (`localStorage`). The card's button is a secondary (outlined) button, so START stays the
  only primary action on the screen. The card goes away the moment the app is installed, also while
  the page is open; after "Niet nu" and after "Klaar" on E1b, focus moves to START, or on E7 to the
  heading.
- Notifications (Web Push) are offered on E4 in a compact card "Meldingen" under the install hint,
  same look, only when the server has Web Push configured and the browser can do it: "Krijg een
  melding als je vergeet te stoppen." with the secondary button "Meldingen aanzetten"; after
  that "Meldingen staan aan" with the text button "Uitzetten". When the browser blocks them: "Je
  browser blokkeert meldingen. Zet ze aan in de instellingen van je browser." On iPhone and iPad
  outside the installed app: "Installeer de app eerst op je beginscherm om meldingen te krijgen."
  The permission prompt only appears after the tap, never on load. The notice itself reads "Nog
  aan het werk?" / "Je bent om 07:42 gestart en nog niet gestopt. Vergeten te stoppen?" and
  opens the app.
- Staff get the same card in Instellingen, "Mijn toestellen", under the device list, left-aligned
  and as wide as the settings cards, the button at its own width. Managers (also with HR) read
  "Krijg een melding als iemand van je vestiging vroeger of later stopt of vergeet te stoppen, en
  wanneer een opvolgingsperiode afloopt."; HR only "Krijg een melding wanneer een opvolgingsperiode afloopt.";
  somebody who is both reads the manager text ending "... afloopt voor alle vestigingen."; an
  admin without a manager or HR role gets no card (no notices). It is the same subscription
  whatever the roles, one switch per person. The notices read "Vroeger gestopt" / "Later gestopt" with "Jan Peeters
  stopte 25 min vroeger dan het contract." (plus "Er is een reden." when there is one) and open
  Vandaag, "Nog niet gestopt" with "Jan Peeters is om 07:42 gestart en nog niet gestopt." (30
  minutes after the employee's own "Nog aan het werk?" went out; opens Vandaag), and "Opvolging klaar" with "3 mensen werkten te veel of te weinig in de week van ma 2 mrt
  tot zo 8 mrt." which opens Uren, Opvolging (`/beheer/uren?tab=opvolging`).
- When the admin switched the e-mail channel on, the "Meldingen" area gets a second compact card
  "E-mailadres voor meldingen" (same look; on E4 under "Meldingen", for staff in Instellingen, Mijn
  toestellen; for an admin without notices it is the only card there, because the test mail goes to
  that address): "Heb je geen meldingen aan in de app, dan krijg je ze per e-mail op dit adres.", a
  status line ("Niet ingesteld", "Wacht op bevestiging: vul de code in", "Bevestigd"), a field
  "E-mailadres", "Bewaren" (while waiting: "Code opnieuw sturen"), a field "Code uit de e-mail" with
  "Bevestigen" while an address waits for its code, and, once an address is stored, the text button
  "Verwijderen". An
  invalid address says "Dit is geen geldig e-mailadres." under the field. The card is hidden
  while the channel is off and while an admin looks along. There is no per-person switch for the
  channel yet: anybody with an address and without push gets the notices by e-mail.
- Opening the installed app goes straight to E4/E5 when the session is valid.
