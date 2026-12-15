# nl-BE messages for the Tijdsregistratie app. Fallback language; add a locale by adding
# i18n/<locale>/app.ftl. Message ids are checked at compile time by the fl!() macro.

# Shared and employee screens
app-title = Tijdsregistratie
common-loading = Even laden...
nav-staff = Beheer
appearance-title = Weergave
appearance-system = Systeem
appearance-light = Licht
appearance-dark = Donker
action-start = START
action-stop = STOP
action-start-label = Start je dag
action-stop-label = Stop je dag
action-busy-label = Even wachten
action-ok = OK
chip-paired = Gekoppeld
chip-no-device = Geen toestel
chip-not-started = Nog niet gestart
chip-day-off = Vrije dag
chip-started-at = Gestart om { $time }
chip-out-of-zone = Niet op de vestiging
chip-other-site = Andere vestiging
site-default = Standaard: { $site }
welcome-title = Welkom { $name }
welcome-body = Zet de app op je gsm. Zo vind je hem altijd terug.
welcome-install = Installeer de app
welcome-show-steps = Toon de stappen
welcome-continue = Verder
welcome-hint = Op een iPhone zie je 3 korte stappen.
ios-title = Zet de app op je iPhone
ios-step1-before = Tik onderaan op
ios-step1-bold = Deel
ios-step2-before = Kies
ios-step2-bold = Zet op beginscherm
ios-step3-before = Tik op
ios-step3-bold = Voeg toe
ios-after = Open daarna de app via het nieuwe icoon.
ios-done = Klaar
install-hint-title = Zet de app op je gsm
install-hint-body = Dan start je je dag sneller.
install-hint-install = Installeer de app
install-hint-ios = Toon hoe
install-hint-later = Niet nu
key-title = Maak je sleutel aan
key-body = Je gebruikt je vingerafdruk of je gezicht. Een wachtwoord is niet nodig.
key-create = Sleutel aanmaken
key-cancelled = Het is niet gelukt. Tik op de knop om opnieuw te proberen.
key-failed = Er ging iets mis. Probeer opnieuw.
key-unsupported = Dit toestel kan dit niet. Vraag hulp aan je verantwoordelijke.
code-invalid-title = Deze code werkt niet meer.
code-invalid-body = Vraag een nieuwe aan je verantwoordelijke.
location-title = Waarom je locatie?
location-body = Als je start of stopt, kijken we of je op de vestiging bent.
location-promise = We volgen je niet.
location-promise-rest = Tussendoor kijken we niet.
location-ok = Ik begrijp het
location-hint = Daarna vraagt je gsm om toestemming.
home-greeting = Goeiemorgen
home-start-hint = Tik om je dag te starten.
working-elapsed = Je werkt al
working-stop-hint = Tik als je naar huis gaat.
working-break-rule = Na { $after } wordt { $minutes } pauze afgetrokken.
zone-title = Je bent niet op de vestiging
zone-no-location-title = We weten niet waar je bent
zone-saved-at = We hebben je start toch bewaard om { $time }.
zone-saved-stop = We hebben je stop toch bewaard om { $time }.
zone-inaccurate = Je locatie is maar tot op { $accuracy } nauwkeurig.
zone-manager = Je verantwoordelijke ziet dit en kan het nakijken.
stopped-title = Gestopt om { $time }
stopped-started = Gestart
stopped-stopped = Gestopt
stopped-break = Pauze
stopped-worked = Gewerkt
stopped-bye = Tot morgen!
login-title = Aanmelden
login-body = Gebruik je gezicht of vingerafdruk.
login-button = Aanmelden
login-new-phone = Nieuwe gsm? Vraag het aan je verantwoordelijke.
error-retry = Probeer opnieuw
error-network = Het is niet gelukt. Controleer je internet.

# Staff screens
staff-nav-today = Vandaag
staff-nav-people = Mensen
staff-nav-hours = Uren
staff-nav-settings = Instellingen
staff-nav-label = Hoofdmenu
staff-logout = Afmelden
staff-err-generic = Er ging iets mis. Probeer het opnieuw.
staff-confirm = Zeker?
staff-confirm-yes = Ja
staff-confirm-no = Nee
today-title = Vandaag
today-site = Vestiging
today-all-sites = Alle vestigingen
today-working = Aan het werk
today-not-started = Nog niet gestart
today-out-of-zone = Niet op de vestiging
today-not-stopped = Niet gestopt
today-attention = Aandacht nodig
today-attention-empty = Alles in orde, er is niets dat aandacht vraagt.
today-working-empty = Er is nog niemand aan het werk.
today-view = Bekijk
today-show-less = Minder tonen
people-title = Mensen
people-tabs-label = Mensen en berichten
people-tab-overview = Overzicht
people-search = Zoek op naam
people-add = Persoon toevoegen
people-add-name = Naam
people-add-site = Vestiging
people-add-role = Rol
people-add-err-name = Vul een naam in.
people-add-err-school = Kies een vestiging.
people-add-submit = Toevoegen
people-empty = Niemand gevonden.
people-no-sites = Je bent nog aan geen enkele vestiging gekoppeld.
people-all-sites = Alle vestigingen
people-filter = Filter op vestiging
panel-close = Sluiten
panel-device = Toestel
panel-link = Toestel koppelen
panel-revoke = Toestel intrekken
panel-role = Rol
panel-sites = Vestigingen
panel-admin-sites = Beheerders en de personeelsdienst zien alle vestigingen.
panel-role-pick-site = Kies de vestiging
panel-role-confirm = Rol wijzigen
panel-role-cancel = Annuleren
panel-role-site-needed = Kies minstens één vestiging.
panel-role-admin-only = Alleen een beheerder of de personeelsdienst wijzigt de rol.
panel-read-only = Je kan deze persoon niet wijzigen.
panel-deactivate = Deactiveren
panel-activate = Activeren
panel-delete = Verwijderen
panel-delete-explain = { $name } en de gekoppelde toestellen worden voorgoed verwijderd. Dat kan alleen als er nog helemaal geen historiek is (registraties, berichten, exports); anders deactiveer je de persoon.
panel-delete-has-history = { $name } heeft al historiek in de app (bv. registraties, berichten of een export). Deactiveer de persoon in de plaats; alles blijft bewaard.
panel-unlink-site = Koppeling met { $site } verwijderen? Registraties blijven bewaard.
settings-title = Instellingen
settings-nav-label = Onderdelen van de instellingen
settings-org = Organisatie
settings-sites = Vestigingen
settings-appearance = Weergave
chip-linked = Gekoppeld
chip-started = Gestart
chip-missing-stop = Niet gestopt sinds { $since }
chip-active = Actief
chip-inactive = Niet actief
enroll-title = Toestel koppelen
enroll-hint = Laat de medewerker deze code scannen met de camera van de eigen gsm.
enroll-check = Controleer dat de juiste persoon voor je staat.
enroll-qr-label = QR-code om het toestel te koppelen
enroll-starting = We maken een code aan.
enroll-cancel = Annuleren
enroll-new-code = Nieuwe code
enroll-linked = Gekoppeld
enroll-linked-hint = Het toestel is gekoppeld. Je kan dit scherm sluiten.
enroll-close = Klaar
enroll-expired = Deze code werkt niet meer. Vraag een nieuwe aan je verantwoordelijke.
sites-title = Vestigingen
sites-add = Vestiging toevoegen
sites-empty = Er zijn nog geen vestigingen. Voeg er eerst een toe.
sites-edit = Bewerken
sites-activate = Activeren
sites-deactivate = Deactiveren
sites-new-title = Nieuwe vestiging
sites-edit-title = Vestiging bewerken: { $name }
sites-edit-aria = Bewerken: { $name }
sites-radius-label = Straal { $meters } m
sites-saved = Opgeslagen
sites-locate = Gebruik mijn huidige locatie
sites-locating = Even zoeken
sites-located = Locatie ingevuld.
sites-locate-denied = Geen toestemming voor je locatie. Zoek een adres of vul de coördinaten zelf in.
sites-locate-unavailable = We vinden je locatie niet. Zoek een adres of vul de coördinaten zelf in.
sites-coords-adjust = Coördinaten aanpassen
sites-form-name = Naam
sites-form-address = Adres
sites-form-lat = Breedtegraad
sites-form-lng = Lengtegraad
sites-form-radius = Straal (meter)
sites-form-break-minutes = Pauze (minuten)
sites-form-break-after = Pauze na (minuten werk)
sites-form-save = Opslaan
sites-err-name = Vul een naam in.
sites-err-lat = Geef een getal tussen -90 en 90.
sites-err-lng = Geef een getal tussen -180 en 180.
sites-err-radius = Geef een hele straal tussen 10 en 5000 meter.
sites-err-break-minutes = Geef een aantal minuten tussen 0 en 240.
sites-err-break-after = Geef een aantal minuten tussen 0 en 720.
role-employee = Medewerker
role-manager = Verantwoordelijke
role-hr = Personeelsdienst
role-admin = Beheerder
chip-stopped-at = Gestopt om { $time }
chip-out-of-zone-at = Niet op de vestiging om { $time }
today-since = sinds { $time }
today-working-title = Aan het werk ({ $count })
people-no-device-hint = Nog geen toestel. Laat { $name } de QR-code scannen.
enroll-countdown = Nog { $time } geldig
enroll-for = Toestel koppelen voor { $name }

# Staff screens
more-others = { $count ->
    [one] + 1 andere
    *[other] + { $count } anderen
}

# Setup wizard and organisation settings
setup-title = Welkom
setup-progress = Stap { $step } van { $total }
setup-prev = Vorige
setup-next = Volgende
setup-busy = Even wachten
setup-s1-title = Welkom
setup-s1-body = We stellen alles in vijf korte stappen in. Dit is stap 1: de installatiecode.
setup-s1-step-code = Installatiecode
setup-s1-step-org = Je organisatie
setup-s1-step-school = Je eerste vestiging
setup-s1-step-you = Over jou
setup-s1-step-key = Je sleutel
setup-s1-code-label = Installatiecode
setup-s1-code-hint = Je vindt de code in het logboek van de server: zoek “Setup code”.
setup-s1-code-wrong = Deze code werkt niet. Controleer de code of vraag een nieuwe aan.
setup-s2-title = Je organisatie
setup-s2-name = Naam van de organisatie
setup-s2-name-hint = Bijvoorbeeld de naam van je organisatie.
setup-s2-short = Korte naam
setup-s2-short-hint = Die zie je bovenaan in de app.
setup-s2-color = Kleur
setup-s2-color-custom = Eigen kleur
setup-s2-color-hex = Kleurcode
setup-s2-color-hint = De app maakt hier automatisch lichte en donkere tinten van.
setup-s2-timezone = Tijdzone
setup-s3-title = Je eerste vestiging
setup-s3-name = Naam van de vestiging
setup-s3-address = Adres
setup-s3-address-hint = Mag je leeg laten.
setup-s3-coords-adjust = Coördinaten aanpassen
setup-s3-locate = Gebruik mijn huidige locatie
setup-s3-locate-hint = Sta op de vestiging als je dit doet.
setup-s3-locating = Even zoeken
setup-s3-located = Locatie ingevuld.
setup-s3-denied = Geen toestemming voor je locatie. Vul de coördinaten zelf in.
setup-s3-unavailable = We vinden je locatie niet. Vul de coördinaten zelf in.
setup-s3-lat = Breedtegraad
setup-s3-lng = Lengtegraad
setup-s3-radius = Straal in meter
setup-s3-radius-hint = Binnen deze afstand ben je op de vestiging.
setup-s3-break = Pauze in minuten
setup-s3-break-after = Pauze na (minuten werk)
setup-s3-break-after-hint = 360 minuten is 6 uur.
setup-s4-title = Over jou
setup-s4-name = Je naam
setup-s4-body = Jij krijgt toegang om alles te beheren.
setup-s4-manager = Ik ben ook verantwoordelijke van deze vestiging
setup-s4-failed = Er ging iets mis. Probeer opnieuw. Werkt het nog niet, vraag dan een nieuwe code.
setup-s5-title = Maak je sleutel aan
setup-s5-body = Je gebruikt je vingerafdruk of je gezicht. Een wachtwoord is niet nodig.
setup-s5-create = Sleutel aanmaken
setup-s5-retry = Probeer opnieuw
setup-s5-cancelled = Het aanmaken is afgebroken. Probeer het opnieuw.
setup-s5-unsupported = Dit toestel kan geen sleutel aanmaken. Probeer een ander toestel of browser.
setup-s5-failed = Het aanmaken is niet gelukt. Probeer opnieuw.
setup-s5-expired = Je tijd is om. Vraag een nieuwe code in het logboek van de server en begin opnieuw.
setup-s6-title = Klaar
setup-s6-body = Alles staat klaar. Wat nu?
setup-s6-people = Verantwoordelijken en medewerkers toevoegen
setup-s6-people-hint = Koppel daarna hun toestel met een code.
setup-s6-home = Naar het overzicht
setup-org-title = Organisatie
setup-org-save = Bewaren
setup-org-saved = Bewaard
setup-org-failed = Bewaren is niet gelukt. Probeer opnieuw.
setup-org-loading = Even laden...
setup-org-load-failed = Dit lukt niet. Probeer later opnieuw.
setup-color-blue = Blauw
setup-color-teal = Petrol
setup-color-purple = Paars
setup-color-red = Rood
setup-color-orange = Oranje
setup-color-green = Groen
setup-color-slate = Grijs
setup-preview-title = Voorbeeld
setup-preview-light = Licht
setup-preview-dark = Donker
setup-preview-start = START
setup-preview-button = Aanmelden
setup-preview-chip = Gekoppeld
setup-preview-name-fallback = Korte naam
setup-err-hex = Dat is geen kleurcode. Gebruik zes tekens, bijvoorbeeld #1e3a8a.
setup-err-display-name = Vul de naam van de organisatie in (maximaal 100 tekens).
setup-err-short-name = Vul een korte naam in (maximaal 100 tekens).
setup-err-brand-color = Kies een kleur.
setup-err-timezone = Kies een tijdzone.
setup-err-site-name = Vul de naam van de vestiging in (maximaal 100 tekens).
setup-err-address = Het adres is te lang.
setup-err-lat = Vul een breedtegraad in tussen -90 en 90.
setup-err-lng = Vul een lengtegraad in tussen -180 en 180.
setup-err-radius-m = De straal is minstens 10 en hoogstens 5000 meter.
setup-err-break-minutes = De pauze is hoogstens 240 minuten.
setup-err-break-after-minutes = Pauze na is hoogstens 720 minuten.
setup-err-admin-name = Vul je naam in (maximaal 100 tekens).
setup-err-code = Vul de installatiecode in.

# Clock, passkey and generic error codes (stable codes from the server)
clock-locating = Locatie zoeken…
clock-sending = Registreren…
clock-blocked = Je bent niet op de vestiging. Starten kan alleen op de vestiging.
clock-no-location = We weten niet waar je bent. Starten kan alleen op de vestiging.
clock-uncertain = Je locatie is niet nauwkeurig genoeg. { locate-howto }
clock-uncertain-ios = Je locatie is niet nauwkeurig genoeg. { locate-howto-ios }
locate-howto = Geef je browser toegang tot je exacte locatie (niet ‘bij benadering’) in de instellingen van je toestel.
locate-howto-ios = Zet ‘Exacte locatie’ aan: Instellingen > Privacy en beveiliging > Locatievoorzieningen > Safari-websites.
clock-already-started = Je dag loopt al.
clock-not-started = Je dag is nog niet gestart.
clock-day-closed = Deze dag is al goedgekeurd. Vraag je directie om hem te heropenen.
token-invalid = Deze code werkt niet meer. Vraag een nieuwe aan je verantwoordelijke.
login-failed = Aanmelden is niet gelukt. Probeer opnieuw.
error-generic = Er ging iets mis. Probeer opnieuw.

address-search-hint = Typ een adres en kies een resultaat.
address-results-label = Gevonden adressen
address-searching = Even zoeken
address-no-results = Geen resultaten
address-search-failed = Zoeken lukt nu niet. Vul de coördinaten zelf in.
address-picked = Adres en coördinaten ingevuld.

# Devices of staff members (several per person) and "Mijn toestellen"
panel-link-more = Nog een toestel koppelen
settings-devices = Mijn toestellen
devices-title = Mijn toestellen
devices-hint = Hier zie je op welke toestellen je aanmeldt. Koppel er een bij, bijvoorbeeld je computer.
devices-link-more = Nog een toestel koppelen
devices-revoke = Intrekken
devices-current = Dit toestel
devices-unknown = Onbekend toestel
person-unknown = Onbekend
devices-linked-on = Gekoppeld op { $date }
devices-last-used = laatst gebruikt op { $date }
devices-never-used = nog niet gebruikt
devices-err-last = Je kan je laatste toestel niet intrekken als je de enige beheerder bent.
enroll-hint-own = Scan deze code met de camera van het toestel dat je wil koppelen.
enroll-expired-own = Deze code werkt niet meer. Maak een nieuwe code.

# Uren: hours per person and day, validation and corrections
sites-form-cost-centre = Kostenplaats
sites-err-cost-centre = Gebruik hoogstens 50 tekens, zonder speciale tekens.
hours-title = Uren
hours-range = { $from } tot { $to }
hours-period = Periode
hours-preset-this-week = Deze week
hours-preset-last-week = Vorige week
hours-preset-this-month = Deze maand
hours-preset-last-month = Vorige maand
hours-preset-custom = Andere periode
hours-from = Van
hours-to = Tot
hours-err-range = Kies een periode van hoogstens 62 dagen, waarbij “van” niet na “tot” komt.
hours-pick-school = Kies een vestiging om de periode te valideren.
hours-empty = Geen uren in deze periode.
hours-total-worked = Gewerkt: { $time }
hours-total-contract = Contract: { $time }
hours-total-deviation = Verschil: { $time }
hours-col-date = Dag
hours-col-start = Start
hours-col-stop = Stop
hours-col-break = Pauze
hours-col-worked = Gewerkt
hours-col-contract = Contract
hours-col-deviation = Verschil
hours-col-flags = Meldingen
hours-col-site = Vestiging
hours-flag-no-location = Geen locatie
hours-flag-missing-stop = Niet gestopt
hours-flag-corrected = Gecorrigeerd
hours-was = (was { $time })
hours-flag-validated = Gevalideerd
hours-issue-missing-stop = { $count ->
    [one] 1 dag niet gestopt
    *[other] { $count } dagen niet gestopt
}
hours-issue-out-of-zone = { $count ->
    [one] 1 dag niet op de vestiging
    *[other] { $count } dagen niet op de vestiging
}
hours-validation-label = Validatie van { $site }
hours-validated-by = Gevalideerd door { $name } op { $date }
hours-partly-validated-by = Deels gevalideerd door { $name } op { $date }
hours-not-validated = Niet gevalideerd
hours-validate = Periode valideren
hours-validate-title = Periode valideren
hours-validate-body = Je valideert de uren van { $from } tot { $to }. Daarna kan niemand ze nog aanpassen, tot de personeelsdienst of een beheerder ze heropent.
hours-validate-no-issues = Er zijn geen open punten.
hours-validate-confirm = Valideren
hours-cancel = Annuleren
hours-reopen = Heropenen
hours-reopen-anyway = Toch heropenen
hours-reopen-exported-reason = Waarom heropen je deze periode?
hours-exported-warning = Deze periode is al geëxporteerd op { $date }. Heropenen kan alleen een beheerder, met een reden.
hours-err-overlap = Een deel van deze periode is al gevalideerd. Heropen die eerst.
hours-kind-start = Gestart
hours-kind-stop = Gestopt
hours-zone-in = Op de vestiging
hours-zone-in-site = Op de vestiging · { $site }
hours-zone-uncertain = Locatie onzeker
hours-corr-replace = { $kind }: { $from } aangepast naar { $time }
hours-corr-replace-unknown = { $kind }: tijd aangepast naar { $time }
hours-corr-add = { $kind }: toegevoegd om { $time }
hours-corr-void = { $kind } om { $time }: ongeldig gemaakt
hours-corr-by = { $name }, { $date } om { $time }
hours-locked = Deze periode is gevalideerd. Heropen ze eerst.
hours-effective = Geldende tijden
hours-recorded = Registraties
location-dir-n = ten noorden van
location-dir-ne = ten noordoosten van
location-dir-e = ten oosten van
location-dir-se = ten zuidoosten van
location-dir-s = ten zuiden van
location-dir-sw = ten zuidwesten van
location-dir-w = ten westen van
location-dir-nw = ten noordwesten van
location-text = { $distance } { $direction } { $site } (straal { $radius }, nauwkeurigheid { $accuracy })
location-text-centre = Op de vestiging { $site } (straal { $radius }, nauwkeurigheid { $accuracy })
location-purged = De locatie is na { $days } dagen gewist.
hours-history = Aanpassingen
hours-none = Geen registraties.
hours-no-corrections = Nog geen aanpassingen.
hours-add = Ontbrekende start/stop toevoegen
hours-replace = Tijd aanpassen
hours-void = Registratie ongeldig maken
hours-void-confirm = Ongeldig maken
hours-void-body = Je maakt de registratie “{ $kind } om { $time }” ongeldig. Ze blijft bewaard in de geschiedenis.
hours-save = Opslaan
hours-saved = Opgeslagen
hours-form-kind = Soort
hours-form-time = Tijdstip
hours-form-reason = Reden
hours-err-time-empty = Kies een tijdstip.
hours-err-time = Dit tijdstip kan niet. Kies een tijdstip op deze dag, niet in de toekomst.
hours-err-same-time = Dit is dezelfde tijd. Kies een andere tijd.
hours-err-reason = Geef een reden van 3 tot 500 tekens.
contract-title = Contract
contract-week = Contracturen per weekdag
contract-total = Samen per week: { $time }
contract-break-hint = Pauze per weekdag, bijvoorbeeld 0:30 of 30. Laat een dag leeg voor de pauze van de vestiging, vul 0:00 in voor geen pauze. Je pauze wordt afgetrokken vanaf de drempel van de vestiging: bij een vestiging zonder drempel vanaf de eerste minuut.
contract-break-day = Pauze { $day }
contract-break-placeholder = Vestiging
contract-err-break = Gebruik uren en minuten, bijvoorbeeld 0:30. Het maximum is 10:00.
contract-save = Contract opslaan
contract-err-time = Gebruik uren en minuten, bijvoorbeeld 7:36. Het maximum is 24:00.
contract-payroll = Personeelsnummer
contract-payroll-save = Personeelsnummer opslaan
contract-err-payroll = Gebruik hoogstens 20 tekens, zonder speciale tekens.
contract-err-taken = Dit personeelsnummer is al in gebruik.
contract-show = Toon personeelsnummer
contract-hide = Verberg personeelsnummer
weekday-mon = Ma
weekday-tue = Di
weekday-wed = Wo
weekday-thu = Do
weekday-fri = Vr
weekday-sat = Za
weekday-sun = Zo

hours-tabs-label = Onderdelen van uren
hours-tab-overview = Overzicht
hours-tab-follow-up = Opvolging
hours-tab-export = Export

export-title = Export voor de loonadministratie
export-intro = Kies een profiel en een periode. Alleen gevalideerde uren worden geëxporteerd.
export-profile = Profiel
export-profile-none = Er is nog geen exportprofiel beschikbaar.
export-period = Periode
export-from = Van
export-to = Tot
export-err-range = Kies een periode van hoogstens 366 dagen, waarbij “van” niet na “tot” komt.
export-schools = Vestigingen
export-all-schools = Alle vestigingen
export-steering-groups = Sturingsgroepen
export-steering-groups-help = Kies sturingsgroepen om de dagen van die groepen te exporteren, ongeacht waar ze gewerkt zijn. Elke vestiging waar zo'n dag gewerkt is, moet die dag gevalideerd hebben.
steering-option = { $code } · { $name }
export-basis = Gebaseerd op
export-basis-registered = Geregistreerde tijd
export-basis-contract = Contracttijd
export-preview = Voorbeeld
export-download = Downloaden
export-busy = Even geduld…
export-preview-count = { $count ->
    [one] 1 rij
    *[other] { $count } rijen
}
export-preview-shown = Hieronder de eerste { $shown } van { $total }.
export-preview-empty = Er zijn geen rijen in deze periode.
export-problems-title = Dit moet eerst nog in orde
export-problem-unvalidated = { $site }: de uren van { $from } tot { $to } zijn nog niet gevalideerd.
export-problem-open-hours = Naar de uren
export-problem-missing-payroll = Deze mensen hebben uren maar nog geen personeelsnummer. Open de persoon om het in te vullen.
export-problem-missing-steering-group = Deze mensen hebben dagen zonder sturingsgroep. Open de persoon om die in te vullen.
export-unassigned = { $count ->
    [one] Eén dag heeft geen sturingsgroep en wordt zonder groep geëxporteerd.
    *[other] { $count } dagen hebben geen sturingsgroep en worden zonder groep geëxporteerd.
}
export-problem-unencodable = Bij deze mensen staat een teken dat het bestandsformaat van dit profiel niet aankan. Open de persoon en pas de naam of het personeelsnummer aan.
export-excluded-today = Dagen vanaf vandaag worden niet meegenomen.
export-err-busy = Er worden al exports gemaakt. Probeer het zo opnieuw.
export-err-too-large = Deze export is te groot. Kies een kortere periode of minder vestigingen.
export-done = “{ $filename }” gedownload · { $count ->
    [one] 1 rij
    *[other] { $count } rijen
} · controlegetal { $checksum }
export-err-download = Het bestand kon niet bewaard worden. Probeer het opnieuw.
export-history-title = Eerdere exports
export-history-empty = Je hebt nog geen exports gemaakt.
export-history-col-date = Gemaakt op
export-history-col-profile = Profiel
export-history-col-period = Periode
export-history-col-schools = Vestigingen
export-history-col-rows = Rijen
export-history-col-by = Door
export-history-col-checksum = Controlegetal
export-history-schools = { $count ->
    [one] 1 vestiging
    *[other] { $count } vestigingen
}
export-history-steering = Sturingsgroepen: { $codes }
export-history-steering-gone = Sturingsgroepen: { $codes } en { $count } verwijderde
export-history-steering-count = { $count ->
    [one] Eén sturingsgroep
    *[other] { $count } sturingsgroepen
}
export-history-via-api = Via de API
export-history-profile-gone = Profiel bestaat niet meer
export-history-at = { $date } om { $time }
export-history-superseded = Vervangen
export-history-superseded-by = Heropend door { $name } op { $date } om { $time }:
export-history-superseded-anon = Heropend op { $date } om { $time }:
export-verify = Controleren
export-verify-ok = Klopt
export-verify-differs = Wijkt af
export-verify-differs-help = Het profiel, de uren of de validatie zijn sinds deze export veranderd.

settings-export = Export
settings-integrations = Integraties

profiles-title = Exportprofielen
profiles-intro = Een profiel bepaalt de indeling van het bestand voor je loonadministratie. Maak een nieuw profiel of vertrek van een kopie van een meegeleverd profiel.
profiles-shipped = Meegeleverd
profiles-custom = Eigen profiel
profiles-inactive = Uitgeschakeld
profiles-copy = Kopie maken
profiles-edit = Bewerken
profiles-deactivate = Uitschakelen
profiles-new-title = Nieuw profiel
profiles-edit-title = Profiel bewerken
profiles-name = Naam
profiles-toml = Instellingen van het profiel
profiles-toml-placeholder = Of plak hier de instellingen van het profiel.
profiles-file-pick = Bestand kiezen
profiles-file-loaded = Bestand geladen: { $file }
profiles-err-file-large = Dit bestand is te groot (hoogstens 64 kB).
profiles-err-file-read = Dit bestand kon niet gelezen worden. Kies een tekstbestand in UTF-8.
profiles-save = Bewaren
profiles-saved = Bewaard
profiles-err-name = Geef een naam van 1 tot 100 tekens.
profiles-err-toml = Dit profiel kan niet bewaard worden. Controleer de instellingen.
profiles-problems-title = Het profiel klopt nog niet
profile-shipped-generic-csv-name = Algemeen CSV-bestand
profile-shipped-generic-csv-description = Alle velden, één rij per persoon per dag. Puntkomma als scheidingsteken, decimale komma, UTF-8.
profile-shipped-generic-xlsx-name = Algemeen Excel-bestand
profile-shipped-generic-xlsx-description = Alle velden, één rij per persoon per dag, op één werkblad.
profile-problem-unsupported-version = Deze versie van het profiel (profile_version { $found }) wordt niet ondersteund. Gebruik { $expected }.
profile-problem-empty-name = Geef het profiel een naam (name).
profile-problem-no-columns = Voeg minstens één kolom toe met [[columns]].
profile-problem-bad-separator = De separator moet één ASCII-teken zijn, geen aanhalingsteken en geen nieuwe regel. Nu: “{ $found }”.
profile-problem-bad-decimal-separator = De decimal_separator moet “,” of “.” zijn. Nu: “{ $found }”.
profile-problem-separators-equal = De separator en de decimal_separator moeten verschillen.
profile-problem-encoding-only-csv = De codering windows-1252 kan alleen bij een CSV-bestand.
profile-problem-bom-only-utf8 = Een bom kan alleen bij utf-8.
profile-problem-bad-sheet-name = “{ $found }” is geen geldige naam voor een werkblad (sheet_name). Gebruik 1 tot 31 tekens, zonder [ ] : * ? / of \.
profile-problem-field-not-per-period = Kolom { $column } “{ $header }”: het veld “{ $field }” kan niet bij granularity per_period.
profile-problem-bad-date-pattern = Kolom “{ $field }”: “{ $pattern }” is geen geldig datumpatroon.
profile-problem-bad-time-pattern = Kolom “{ $field }”: “{ $pattern }” is geen geldig tijdpatroon.
profile-problem-bad-duration-format = Kolom “{ $field }”: “{ $format }” is geen geldige duurnotatie. Kies minutes, hours_decimal, hours_decimal(0..6) of hh:mm.
profile-problem-format-not-allowed = Kolom “{ $field }” heeft geen opmaak (format), maar je gaf “{ $format }”.
profile-problem-code-column-needs-worked = Een kolom met het veld “code” heeft de sectie [codes] nodig, met een code bij worked.
profile-problem-empty-code-mapping = Een code in [codes] mag niet leeg zijn.
profile-problem-parse = De tekst van het profiel kan niet gelezen worden.
profile-problem-missing-code = Het profiel heeft geen code voor “{ $kind }”. Vul die aan in [codes].
profile-problem-unencodable = Een waarde past niet in de codering van het profiel ({ $encoding }).
profile-problem-format = Een waarde kan niet opgemaakt worden.
profiles-help-title = Hoe werkt een profiel?
profiles-help-format = Een profiel is een tekst in TOML. Elke regel is een instelling, bijvoorbeeld separator = ";".
profiles-help-columns = Onder [[columns]] kies je de kolommen: een titel (header), het veld (field) en eventueel een opmaak (format).
profiles-help-codes = Onder [codes] zet je codes om naar die van je loonadministratie.
profiles-help-errors = Bij het bewaren zie je alle fouten samen. Een profiel dat niet klopt, wordt niet bewaard.
profiles-help-docs = Alle opties staan in docs/export-profiles.md in de bronbestanden van de app.

integrations-title = Integraties
integrations-intro = Met een API-sleutel koppelt een ander programma, zoals je loonpakket, aan deze app. Een sleutel geeft toegang tot persoonsgegevens. Deel hem alleen met wie het nodig heeft.
integrations-docs = API-documentatie
integrations-openapi = OpenAPI-bestand
integrations-keys = API-sleutels
integrations-empty = Je hebt nog geen API-sleutels.
integrations-prefix = Begint met { $prefix }
integrations-all-schools = Alle vestigingen
integrations-created-on = Aangemaakt op { $date }
integrations-last-used = Laatst gebruikt op { $date }
integrations-never-used = Nog niet gebruikt
integrations-expires = Verloopt op { $date }
integrations-never-expires = Verloopt nooit
integrations-status-active = Actief
integrations-status-revoked = Ingetrokken
integrations-status-expired = Verlopen
integrations-revoke = Intrekken
integrations-create = Sleutel aanmaken
integrations-create-title = Nieuwe API-sleutel
integrations-name = Naam
integrations-scopes = Wat mag de sleutel?
integrations-scope-people-read = Mensen lezen
integrations-scope-people-read-help = Namen, personeelsnummers en vestigingen van mensen bekijken.
integrations-scope-people-write = Mensen bijwerken
integrations-scope-people-write-help = Mensen aanmaken en bijwerken via hun personeelsnummer, bijvoorbeeld vanuit je personeelspakket.
integrations-people-write-warning = Met deze rechten kan een ander programma medewerkers toevoegen, wijzigen en deactiveren.
integrations-scope-hours-read = Uren lezen
integrations-scope-hours-read-help = Uren per dag en de validatie van periodes bekijken.
integrations-scope-export-read = Exports downloaden
integrations-scope-export-read-help = Bestanden voor de loonadministratie ophalen.
integrations-scope-export-profiles-write = Exportprofielen beheren
integrations-scope-export-profiles-write-help = Exportprofielen aanmaken en aanpassen. Kan geen uren of mensen lezen.
integrations-sites = Vestigingen
integrations-sites-help = Kies geen vestiging om alle vestigingen toe te laten.
integrations-expiry = Geldig voor
integrations-expiry-30 = 30 dagen
integrations-expiry-90 = 90 dagen
integrations-expiry-365 = 1 jaar
integrations-expiry-never = Onbeperkt
integrations-err-name = Geef een naam van 1 tot 100 tekens.
integrations-err-scopes = Kies minstens één recht.
integrations-created-title = Je sleutel is klaar
integrations-created-warning = Bewaar deze sleutel nu. Je ziet hem niet meer.
integrations-key-label = Sleutel
integrations-copy = Kopiëren
integrations-copied = Gekopieerd
integrations-done = Ik heb de sleutel bewaard
profiles-copy-name = { $name } (kopie)

reauth-prompt = Bevestig even dat jij het bent.
reauth-confirm = Bevestigen
reauth-failed = Bevestigen is niet gelukt.

# --- export feedback ---
export-download-need-preview = Maak eerst een voorbeeld van deze keuzes.
export-download-no-rows = Er zijn geen gevalideerde uren in deze periode.

# --- location purge ---
location-purge-last = Laatst opgeruimd op { $date } om { $time }: { $count ->
    [one] 1 locatie
    *[other] { $count } locaties
}, { $notes ->
    [one] 1 toelichting
    *[other] { $notes } toelichtingen
} en { $messages ->
    [one] 1 bericht
    *[other] { $messages } berichten
}.
location-purge-never = Locaties, toelichtingen en berichten zijn nog niet opgeruimd.

# --- clock note ---
clock-note-label = Wil je dit uitleggen? Dat hoeft niet.
clock-note-placeholder = Bv. uitstap met de klas
clock-note-save = Uitleg bewaren
clock-note-saved = Je uitleg is bewaard.
clock-note-failed = Bewaren lukte niet. Probeer het opnieuw.

# --- early or late stop ---
stop-dev-early-title = Je stopt { $duration } vroeger dan je contract
stop-dev-late-title = Je stopt { $duration } later dan je contract
stop-dev-early-line = Je stopt { $duration } vroeger dan je contract.
stop-dev-late-line = Je stopt { $duration } later dan je contract.
stop-dev-manager = Je verantwoordelijke ziet dit.
stop-dev-reason-label = Waarom? Dat hoeft niet.
stop-dev-reason-placeholder = Bv. dokter, oudercontact
stop-dev-reason-save = Reden bewaren
stop-dev-reason-saved = Je reden is bewaard.
chip-stopped-early = { $duration } vroeger gestopt
chip-stopped-late = { $duration } later gestopt

# --- enrollment code ---
enroll-code-label = Geen camera? Typ deze code:
enroll-code-hint = Ga op het toestel dat je wil koppelen naar { $address } en typ daar de code.
enroll-copy-link = Link kopiëren
enroll-link-copied = Link gekopieerd
enroll-code-title = Heb je een code?
enroll-code-body = Typ de code die naast de QR-code staat. Hoofdletters, spaties en streepjes maken niet uit.
enroll-code-field = Code
enroll-code-submit = Verder
enroll-code-invalid = Deze code klopt niet of werkt niet meer. Kijk hem na of vraag een nieuwe.
enroll-code-rate-limited = Te veel pogingen. Probeer het over enkele minuten opnieuw.

# --- free text ---
free-text-too-short = Schrijf minstens 3 tekens.
free-text-too-long = Hou het onder 500 tekens.
free-text-invalid = Deze tekst bevat tekens die we niet kunnen bewaren. Typ hem gewoon opnieuw.

# --- free text display ---
free-text-note-label = Uitleg:

# --- internal messages: the cards on the employee day screens ---
msg-from-at = { $name }, { $date } om { $time }
msg-new-count = { $count ->
    [one] Je hebt 1 nieuw bericht
    *[other] Je hebt { $count } nieuwe berichten
}
msg-read = Gelezen
msg-read-of = Gelezen: bericht van { $name }

# --- internal messages: "Berichten" next to Mensen ---
msg-view = Berichten
msg-compose-title = Nieuw bericht
msg-audience = Aan
msg-to-person = Eén persoon
msg-to-site = Eén vestiging
msg-to-all = Iedereen
msg-to-all-hint = Iedereen in deze organisatie krijgt dit bericht.
msg-person-label = Persoon
msg-person-change = Wijzigen
msg-body-label = Bericht
msg-char-count = { $used } / { $max }
msg-send = Versturen
msg-sent = Verstuurd.
msg-err-person = Kies een persoon.
msg-err-site = Kies een vestiging.
msg-pick-site = Kies een vestiging
msg-err-empty = Schrijf een bericht.
msg-err-long = Je bericht is te lang.
msg-send-person = Bericht sturen
msg-sent-list = Verzonden berichten
msg-sent-empty = Je hebt nog geen berichten verstuurd.
msg-to-name = Aan { $name }
msg-to-everyone = Aan iedereen
msg-by = { $name }, { $date } om { $time }
msg-read-count = { $read } van { $total } gelezen
msg-withdraw = Intrekken
msg-withdrawn = Ingetrokken op { $date } om { $time }
msg-purged = Deze tekst is niet meer bewaard.

# --- contract types (lastenboek 6.7) ---
contract-type-title = Contracttypes
contract-type-intro = Welke soorten contract komen voor in je organisatie, bijvoorbeeld contractueel, flexi-job of student? Je kiest ze daarna per persoon in het blok “Contract”. De code kan mee in een export.
contract-type-empty = Er zijn nog geen contracttypes. Voeg er eerst een toe.
contract-type-add = Toevoegen
contract-type-new-title = Nieuw contracttype
contract-type-edit-title = Contracttype bewerken
contract-type-code = Code
contract-type-code-placeholder = Bijv. contractueel
contract-type-name = Naam
contract-type-save = Opslaan
contract-type-edit = Bewerken
contract-type-deactivate = Uitschakelen
contract-type-activate = Inschakelen
contract-type-active = Actief
contract-type-inactive = Uitgeschakeld
contract-type-err-code = Vul een code in van hoogstens 20 letters, cijfers, underscores of koppeltekens, die begint met een letter of cijfer.
contract-type-err-name = Vul een naam in van hoogstens 60 tekens, zonder speciale tekens.
contract-type-err-taken = Deze code bestaat al.
contract-type-err-load = Het lukt niet om de contracttypes te laden. Probeer het opnieuw.
contract-type-label = Soort contract
contract-type-none = Geen
contract-type-inactive-option = { $name } (uitgeschakeld)

# --- my hours (employee) ---
my-hours-title = Mijn uren
my-hours-link = Mijn uren
my-hours-weeks-label = Weken
my-hours-this-week = Deze week
my-hours-last-week = Vorige week
my-hours-earlier = Week ervoor
my-hours-later = Week erna
my-hours-week-range = { $from } – { $to }
my-hours-day-times = { $start } – { $stop }
# A day row ends in its duration, which is written apart so that it never breaks inside.
my-hours-day-with-times = { $date } · { $times } ·
my-hours-day-without-times = { $date } ·
my-hours-totals = Gewerkt { $worked } · contract { $contract } · verschil { $difference }
my-hours-so-far = (tot vandaag)
my-hours-mark-corrected = aangepast
my-hours-mark-no-start = geen start
my-hours-mark-missing-stop = niet gestopt
my-hours-mark-running = bezig
my-hours-mark-out-of-zone = buiten de vestiging
my-hours-mark-day-off = vrije dag
my-hours-empty = Geen uren in deze week.
my-hours-back = Terug

# --- signals for missing registrations (Vandaag, Uren, Instellingen) ---
signal-title = Signalen
signal-intro = Vanaf wanneer krijgt een dag zonder start of zonder stop aandacht?
signal-missing-start = Geen start sinds { $time }
signal-missing-start-after = Geen start na
signal-missing-start-hint = Iemand met contracturen die dan nog niet gestart is, krijgt aandacht.
signal-missing-stop-after = Niet gestopt na
signal-missing-stop-hint = Na zoveel tijd zonder stop krijgt de dag aandacht. Gebruik uren en minuten, bijvoorbeeld 12:00.
signal-off = Uit
signal-off-name = Startsignaal uit
signal-inherit = Zoals de organisatie
signal-own = Zelf instellen
signal-start-time-name = Geen start na, tijdstip
signal-stop-after-name = Niet gestopt na, uren en minuten
signal-stop-placeholder = 12:00
signal-margin = Marge op het verschil (minuten)
signal-margin-hint = Een dag die zoveel minuten of minder afwijkt van het contract telt als op tijd. Gewerkte uren en de export blijven exact.
signal-margin-name = Marge op het verschil, minuten
follow-up-setting = Opvolging
follow-up-setting-hint = Hoe vaak kijk je terug naar te veel en te weinig uren per persoon? Een vestiging mag een eigen keuze hebben.
follow-up-week = Elke week
follow-up-two-weeks = Om de twee weken
follow-up-month = Elke maand
follow-up-nav = Periode kiezen
follow-up-previous = Vorige periode
follow-up-next = Volgende periode
follow-up-title-week = Week van { $from } tot { $to }
follow-up-title-two-weeks = Twee weken van { $from } tot { $to }
follow-up-title-month = Maand { $month }
follow-up-over = Te veel
follow-up-over-hint = Meer gewerkt dan het contract, na de marge.
follow-up-under = Te weinig
follow-up-under-hint = Minder gewerkt dan het contract, na de marge.
follow-up-empty = Iedereen zit binnen de marge.
signal-site-hint = Zoals de organisatie: deze vestiging volgt de waarden bij Organisatie.
signal-err-start-time = Kies een tijdstip, bijvoorbeeld 09:30.
signal-err-stop-after = Gebruik uren en minuten, bijvoorbeeld 12:00. Minstens 1 minuut, hoogstens 24:00.
signal-err-margin = Gebruik een geheel aantal minuten, van 0 tot 60.
signal-flag-missing-start = Geen start
signal-issue-missing-start = { $count ->
    [one] 1 dag zonder start
    *[other] { $count } dagen zonder start
}
signal-badge = , { $count ->
    [one] 1 signaal
    *[other] { $count } signalen
}

days-off-title = Vrije dagen
days-off-intro = Op een vrije dag telt het contract niet: er komen geen meldingen en geen tekort. Wie toch werkt, krijgt die uren gewoon.
days-off-empty = Er zijn geen vrije dagen gepland.
days-off-add = Vrije dag toevoegen
days-off-from = Van
days-off-to = Tot en met
days-off-label = Omschrijving
days-off-label-placeholder = Bv. kerstvakantie
days-off-scope = Geldt voor
days-off-scope-all = Hele organisatie
days-off-save = Opslaan
days-off-delete = Verwijderen
days-off-range = { $from } t.e.m. { $to }
days-off-err-dates = Kies een geldige datum. De laatste dag valt niet voor de eerste en de periode is hoogstens een jaar.
days-off-err-label = Vul een omschrijving in van 2 tot 80 tekens, zonder speciale tekens.

notifications-title = Meldingen
notifications-body = Krijg een melding als je vergeet te stoppen.
notifications-body-staff = Krijg een melding als iemand van je vestiging vroeger of later stopt of vergeet te stoppen, en wanneer een opvolgingsperiode afloopt.
notifications-body-staff-hr = Krijg een melding als iemand van je vestiging vroeger of later stopt of vergeet te stoppen, en wanneer een opvolgingsperiode afloopt voor alle vestigingen.
notifications-body-hr = Krijg een melding wanneer een opvolgingsperiode afloopt.
notifications-enable = Meldingen aanzetten
notifications-on = Meldingen staan aan
notifications-disable = Uitzetten
notifications-blocked = Je browser blokkeert meldingen. Zet ze aan in de instellingen van je browser.
notifications-install-first = Installeer de app eerst op je beginscherm om meldingen te krijgen.
notifications-failed = Meldingen aanzetten is niet gelukt. Probeer het opnieuw.
push-forgot-stop-title = Nog aan het werk?
push-forgot-stop-body = Je bent om { $start } gestart en nog niet gestopt. Vergeten te stoppen?
push-forgot-stop-manager-title = Nog niet gestopt
push-forgot-stop-manager-body = { $name } is om { $start } gestart en nog niet gestopt.
push-stop-early-title = Vroeger gestopt
push-stop-late-title = Later gestopt
push-stop-early-body = { $name } stopte { $duration } vroeger dan het contract.
push-stop-late-body = { $name } stopte { $duration } later dan het contract.
push-stop-reason = Er is een reden.
push-follow-up-title = Opvolging klaar
push-follow-up-body = { $count ->
    [one] 1 persoon werkte te veel of te weinig in { $period }.
    *[other] { $count } mensen werkten te veel of te weinig in { $period }.
}
push-period-week = de week van { $from } tot { $to }
push-period-two-weeks = de twee weken van { $from } tot { $to }
push-period-month = { $month }

# --- impersonation: an admin looks along as someone (view-only) ---
impersonation-banner = { $admin } kijkt mee als { $name } · loopt af om { $time }
impersonation-stop = Stoppen met meekijken
impersonation-view-only = Dit kan niet terwijl je meekijkt.
impersonation-clock-disabled = Meekijken: je kan niet starten of stoppen.
impersonation-open = Meekijken als { $name }
impersonation-hint = Je ziet de app zoals { $name } die ziet. Je kan niets wijzigen. Het meekijken stopt na 30 minuten en wordt bijgehouden.
impersonation-reason = Waarom kijk je mee?
impersonation-reason-placeholder = Bv. hulp bij het aanmelden
impersonation-reason-invalid = Geef een reden van 5 tot 500 tekens, zonder verborgen of stuurtekens.
impersonation-submit = Starten
impersonation-cancel = Annuleren

# Groepen van vestigingen
groups-title = Groepen
groups-intro = Een groep brengt vestigingen samen, bijvoorbeeld de campussen van een school of een regio. Je kan overzichten en de export per groep bekijken.
groups-add = Nieuwe groep
groups-empty = Er zijn nog geen groepen.
groups-no-sites = Nog geen vestigingen
groups-delete = Verwijderen
groups-new-title = Nieuwe groep
groups-edit-title = Groep bewerken
groups-cost-centre = Kostenplaats (optioneel)
groups-err-name = Geef de groep een naam van hoogstens 100 tekens, zonder speciale tekens.
groups-err-taken = Er bestaat al een groep met deze naam.
groups-err-not-empty = Maak de groep eerst leeg.
sites-form-group = Groep
sites-form-no-group = Geen groep
group-filter-label = Groepen
group-filter-entry = Groep: { $name }

# E-mail: meldingen ook per e-mail
mail-open-app = Open de app: { $url }
mail-code-subject = Je bevestigingscode
mail-code-body =
    Je code om je e-mailadres te bevestigen is:

    { $code }

    Hij is { $minutes } minuten geldig. Heb je dit niet aangevraagd, dan kan je deze mail negeren.
mail-test-subject = Testmail
mail-test-body = Dit is een testmail. Als je dit leest, kan de app meldingen per e-mail versturen.
settings-email = E-mail
email-title = Meldingen per e-mail
email-intro = Stuur meldingen ook per e-mail naar mensen die ze niet als melding in de app krijgen en een e-mailadres hebben. De mails zijn kort en bevatten alleen tekst en een link naar de app.
email-enabled = Meldingen ook per e-mail versturen
email-host = SMTP-server
email-port = Poort
email-security = Beveiliging
email-security-starttls = STARTTLS (poort 587)
email-security-tls = TLS (poort 465)
email-security-none = Geen (alleen voor een server op dit toestel)
email-username = Gebruikersnaam (optioneel)
email-password = Wachtwoord
email-password-set = Wachtwoord ingesteld
email-password-replace = Wachtwoord vervangen
email-password-remove = Wachtwoord verwijderen
email-password-replace-short = Vervangen
email-password-remove-short = Verwijderen
email-password-new = Nieuw wachtwoord
email-password-removing = Het wachtwoord wordt verwijderd zodra je bewaart.
email-password-keep = Wachtwoord toch houden
email-from-address = Afzenderadres
email-from-name = Naam van de afzender (optioneel)
email-hint-deliverability = Zorg dat de beheerder van je maildomein SPF en DKIM instelt, anders belanden de mails vaak in de spam.
email-err-host = Geef een geldige servernaam, bijvoorbeeld smtp.example.org.
email-err-port = Geef een poort van 1 tot 65535.
email-err-security = Geen beveiliging is alleen toegelaten voor localhost.
email-err-from-address = Geef een geldig afzenderadres.
email-err-from-name = Gebruik hoogstens 200 tekens op één regel.
email-err-username = Gebruik hoogstens 200 tekens op één regel.
email-err-password = Geef een wachtwoord van hoogstens 200 tekens op één regel.
email-test = Testmail sturen
email-test-sent = Testmail verstuurd naar je eigen e-mailadres.
email-test-not-configured = Vul de server en het afzenderadres in en bewaar eerst.
email-test-no-address = Zet de e-mailmeldingen aan, bewaar, en voeg dan je eigen e-mailadres toe en bevestig het met de code uit de e-mail.
email-test-too-soon = Wacht even: je kan hoogstens om de 30 seconden een testmail sturen.
email-test-failed = De testmail is niet aangekomen. Controleer de server, de poort en de aanmeldgegevens.
email-address-title = E-mailadres voor meldingen
email-address-body = Heb je geen meldingen aan in de app, dan krijg je ze per e-mail op dit adres. We sturen eerst een code om het adres te bevestigen.
email-address-label = E-mailadres
email-address-save = Bewaren
email-address-saved = Bewaard
email-address-remove = Verwijderen
email-address-state-none = Niet ingesteld
email-address-state-pending = Wacht op bevestiging: vul de code in
email-address-state-verified = Bevestigd
email-address-code-label = Code uit de e-mail
email-address-code-confirm = Bevestigen
email-address-code-resend = Code opnieuw sturen
email-address-code-sent = We stuurden een code naar dit adres. Hij is 30 minuten geldig.
email-address-code-not-sent = De code kon niet verstuurd worden. Probeer het later opnieuw.
email-address-limit = Je vroeg vandaag al drie codes aan. Probeer het morgen opnieuw.
email-address-channel-off = Meldingen per e-mail staan nog niet aan.
email-address-code-wrong = Deze code klopt niet.
email-address-code-expired = De code is verlopen of bestaat niet. Vraag een nieuwe aan.
email-address-code-locked = Te veel pogingen. Vraag een nieuwe code aan.
email-address-confirmed = Je e-mailadres is bevestigd.
email-address-invalid = Dit is geen geldig e-mailadres.

discard-title = Niet-opgeslagen wijzigingen
discard-body = Je hebt wijzigingen aangebracht die nog niet opgeslagen zijn. Wil je de pagina verlaten zonder op te slaan?
discard-confirm = Wijzigingen weggooien
discard-keep = Verder bewerken
modal-cancel = Annuleren
modal-discard-question = Wijzigingen weggooien?
modal-discard = Weggooien

steering-title = Sturingsgroepen
steering-intro = Een sturingsgroep bepaalt bij welke school de uren horen voor de loonverwerking, bijvoorbeeld de code van je sociaal secretariaat. Dit staat los van de vestiging waar iemand start en stopt.
steering-empty = Er zijn nog geen sturingsgroepen. Voeg er eerst een toe.
steering-add = Nieuwe sturingsgroep
steering-new-title = Nieuwe sturingsgroep
steering-edit-title = Sturingsgroep bewerken
steering-code = Code
steering-code-hint = Bv. 4 cijfers, zoals je sociaal secretariaat ze gebruikt
steering-name = Naam
steering-save = Opslaan
steering-edit = Bewerken
steering-deactivate = Uitschakelen
steering-activate = Inschakelen
steering-delete = Verwijderen
steering-active = Actief
steering-inactive = Uitgeschakeld
steering-in-use = In gebruik: zet de sturingsgroep uit in de plaats.
steering-err-code = Begin met een letter of cijfer; daarna letters, cijfers of streepjes, samen hoogstens 20.
steering-err-name = Vul een naam in van hoogstens 100 tekens, zonder speciale tekens.
steering-err-code-taken = Deze code bestaat al.
steering-err-name-taken = Er bestaat al een sturingsgroep met deze naam.
steering-err-code-in-use = Deze code is al in gebruik. Maak een nieuwe sturingsgroep en zet de mensen over.
steering-inactive-option = { $name } (uitgeschakeld)
steering-panel-title = Sturingsgroepen
steering-panel-hint = Voor de loonverwerking. Een dag hoort bij de sturingsgroep van de vestiging waar je die dag eerst startte.
steering-panel-default = Standaard
steering-panel-default-hint = Geldt voor vestigingen zonder eigen sturingsgroep en voor dagen zonder registratie.
steering-none = Geen sturingsgroep
steering-none-inline = geen sturingsgroep
steering-as-default = Zoals standaard ({ $group })
steering-as-default-inline = zoals standaard
steering-confirm-change = Uren op { $site } vanaf { $date } naar { $group }, in plaats van { $old }?
steering-confirm-change-default = Standaard vanaf { $date } naar { $group }, in plaats van { $old }?
steering-confirm-remove = Sturingsgroep { $code } weghalen bij { $site }? Vanaf { $date } gelden de uren daar voor { $default }.
steering-confirm-remove-default = Standaard sturingsgroep { $code } weghalen? Vanaf { $date } horen de uren zonder eigen sturingsgroep bij geen sturingsgroep.
steering-other-start = Ander begin kiezen
steering-start-label = Begindatum
steering-coming = Vanaf { $date }: { $group }
steering-read-only = Alleen de personeelsdienst of een beheerder wijzigt de sturingsgroepen.
steering-err-validated = Er zijn al gevalideerde dagen vanaf die datum. Kies een latere datum of laat de periode eerst heropenen.
steering-err-start = Kies een geldige begindatum, hoogstens een jaar geleden of vooruit.
people-steering-filter = Filter op sturingsgroep
people-all-steering = Alle sturingsgroepen
hours-steering-filter = Sturingsgroepen
hours-steering-note = Je ziet alleen de dagen die bij deze sturingsgroep horen. Valideren doe je per vestiging.
hours-steering-waiting = Wacht nog op validatie: { $sites }
steering-managed-title = Verantwoordelijke van sturingsgroepen
steering-managed-hint = Ziet en controleert de uren van iedereen in deze sturingsgroepen, ook op andere vestigingen.
steering-managed-empty = Er zijn nog geen sturingsgroepen om uit te kiezen.
steering-managed-group = Verantwoordelijke van { $group }
steering-managed-remove = { $name } is dan geen verantwoordelijke meer van { $group }. Zeker?
steering-managed-err-inactive = Deze sturingsgroep is uitgeschakeld en kan niet meer gekozen worden.

# Nieuwe versie en "Over"
version-new = Er is een nieuwe versie. Herlaad om ze te gebruiken.
version-reload = Herladen
settings-about = Over
about-version = Versie
about-changelog = Wijzigingen (changelog)
about-source = Broncode
