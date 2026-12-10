# InfinityDesk – Plan

Lebendes Dokument, das wir gemeinsam schreiben. Status je Punkt: ✅ entschieden · 💬 offen · 💡 Idee

## 1. Vision

Ein eigener Wayland-Compositor / Window Manager, inspiriert von niri (Freiheit in vertikal + horizontal), aber mit
einer **großen, begrenzten 2D-Fläche**, auf der Fenster frei platziert werden können.
Fenster lassen sich wie bei Windows Snap **aneinander andocken** und bilden so **Cluster**, die auf der Fläche "schweben".

Skizze: Mehrere Cluster (2er-Gruppen, 2×2-Block, Einzelfenster) verteilt auf einer großen Fläche; blaue Punkte = Ecken/Andockpunkte der Fenster.

## Arbeitsweise

- **Pyro:** Design, Verhalten, Bedienung, Entscheidungen, Anleitung. Rust-Vorkenntnisse minimal, Smithay neu.
- **Claude:** schreibt den Code, entscheidet Architektur im Detail, erklärt kurz was und warum, hält den Code lesbar.
- Kleine, lauffähige Schritte: nach jedem Schritt etwas, das man ausprobieren und beurteilen kann.

## 2. Kernkonzepte

- ✅ **Canvas**: sehr große, aber begrenzte Fläche (nicht wirklich unendlich). Größe 60000×36000 logische px, konfigurierbar (Pyro 22.11.2026: 20000×12000 war viel zu klein, mindestens doppelt, eher dreifach)
- ✅ **Viewport**: der Monitor zeigt einen Ausschnitt des Canvas.
- ✅ **Fenster**: frei platzier- und skalierbar.
- ✅ **Cluster**: Gruppe aneinander angedockter Fenster, als Ganzes verschiebbar.
- ✅ **Freie Ansicht**: normalerweise betrachtet man die Fläche frei aus jeder Position, nichts rastet ein.
- ✅ **Cluster-Fokus über Vorlagen (Mod+R)**: will man ein Cluster richtig benutzen, ordnet man es per Vorlage so an, dass es genau einen Bildschirm füllt (wie Snap-Layouts in Windows 11). Mod+R öffnet ein Menü in der Bildschirmmitte mit kleinen Bildern der Vorlagen: ganzer Bildschirm, Hälfte|Hälfte, zwei Drittel|Drittel, Hälfte|zwei Viertel, zwei Viertel|Hälfte, drei Spalten, Viertel|Hälfte|Viertel (für Ultrawide), vier Viertel.
  - Klick auf einen Platz = das aktive Fenster kommt dorthin, die übrigen Fenster des Clusters in die Plätze, die ihrer jetzigen Lage am nächsten sind. Tasten 1–8 = Vorlage mit ganz automatischer Zuordnung. Esc oder Klick daneben schließt.
  - Vorlagen mit weniger Plätzen als das Cluster Fenster hat sind ausgegraut.
  - Freie Plätze bleiben frei; die nächsten neuen Fenster füllen sie der Reihe nach (nur wenn der Platz gerade auf dem Bildschirm und nicht von einem anderen Fenster belegt ist).
  - Die Vorlage beginnt an der linken oberen Ecke des Clusters; die Ansicht springt hin (1:1). Danach bleibt die Ansicht frei (kein gesperrter Modus).
  - Verworfen: Mod+F springt nur mit dem Cluster in die Bildschirmecke (zu wenig: man will das Cluster gleich passend anordnen).
- ✅ **Vollbild (Mod+F)**: das aktive Fenster liegt bildschirmfüllend über allem, auch über Leisten. Sein Platz im Cluster und die Fläche darunter bleiben, Schieben/Zoomen/Ränder sind aus. Mod+F nochmal = zurück an den alten Platz und zur alten Ansicht. Programme können es auch selbst anfordern (F11, Video-Vollbild). Neue Fenster anderer Programme öffnen dahinter und wollen Aufmerksamkeit (`urgent`), Dialoge des Vollbild-Programms davor; das Vollbild bleibt (Pyro, 10.12.2026; vorher beendete jedes neue Fenster das Vollbild).
- ✅ **Culling**: nur sichtbare Fenster werden gerendert (eingebaut mit dem Zoom).

## 3. Technik

- ✅ **Rust + Smithay** (Smithay = Rust-Bibliothek mit Bausteinen für Wayland-Compositoren; niri nutzt dasselbe, viel Referenzcode).
- Alternative: wlroots (C).
- Entwicklung zunächst **genestet** (Compositor läuft als Fenster in der bestehenden Session, via winit), damit niri nicht kaputtgeht.

## 4. Datenmodell (Entwurf)

- `Canvas { size, viewport }`
- `Window { id, rect (Canvas-Koordinaten), cluster_id }`
- `Cluster`: Graph aus Fenstern und gemeinsamen Kanten (kein starres Raster, damit L-Formen und 2×2 möglich sind)

## 5. Andocken / Snapping

- ✅ Einrasten an Kanten innerhalb von 15 px **auf dem Bildschirm** (gilt bei jedem Zoom gleich): **Andocken** (Kante an Kante) und **Ausrichten** (bündige Ober-/Seitenkanten, ergibt saubere Ecken).
- ✅ **Keine versetzten Verbindungen:** Beim Andocken richtet sich das Fenster immer bündig am Nachbarn aus (nebeneinander: Ober- **oder** Unterkanten, untereinander: linke **oder** rechte Kanten, je nachdem welches Paar näher ist). So docken auch unterschiedlich große Fenster an und es entstehen saubere Ecken. Angedockt wird nur, wenn diese Kanten schon nah sind (höchstens 60 px auf dem Bildschirm), sonst würde das Fenster weit springen.
- ~~**Einstellung `match_size`**~~ (entfernt 21.11.2026, ersetzt durch Punkt 5b): Standard aus = Fenster behalten beim Andocken ihre Größe (unterschiedlich große Fenster dürfen aneinander docken). An = ein einzeln angedocktes Fenster übernimmt die Höhe (nebeneinander) bzw. Breite (untereinander) des Nachbarn, das Cluster wird ein sauberes Raster. In der Lua-Config: `desk.snapping { match_size = true }`.
  - ✅ Ein Platz, an dem schon ein Fenster liegt, wird nicht angedockt (keine überlappenden Fenster).
  - ✅ **Überschießen wird verziehen:** Schiebt man ein Fenster zu weit, schon über den Nachbarn, dockt es trotzdem an dessen Kante an (bis 60 px tief, Bildschirm). Beim Heranziehen bleibt es bei 15 px.
  - ✅ Schnell vorbeiziehen (über 1000 px/s) rastet nicht ein, damit nichts kurz hin- und herspringt. Beim Loslassen wird immer eingerastet.
- ✅ Zieht man ein Fenster, bewegt sich sein **ganzes Cluster**. Lässt man los und das Cluster berührt andere Fenster, werden sie zu einem Cluster verbunden.
- ✅ Nur Ecke-an-Ecke zählt nicht als angedockt, es braucht eine gemeinsame Kante.
- ✅ Resize einer geteilten Kante (eingebaut: **Alt + Rechtsziehen**, es bewegen sich die Kanten nächst zum Mauszeiger; auch Ziehen am Fensterrand des Programms), zwei Modi:
  - ✅ **Am Fensterrand ziehen** (ohne Alt): eigene Greifzone, 10 px außerhalb und 5 px innerhalb des Fensters (Bildschirm-Pixel). Rückmeldung: Resize-Pfeile als Mauszeiger, und die Kanten, die sich bewegen werden (auch die der Nachbarn), leuchten blau.
  - ~~**Kanten rasten beim Resize ein**~~ (entfernt 21.11.2026 mit Punkt 5b, Schritt 2) (wie in PowerPoint): Die gezogene Kante rastet innerhalb von 15 px (Bildschirm) bündig an Kanten anderer sichtbarer Fenster ein, z.B. Unterkante an Unterkante.
  - **Standard:** Nachbarn im Cluster wachsen/schrumpfen mit (der Viewport ist nur ein Bildschirm, daher nicht einfach wegschieben).
  - **Mit Shift (o. ä.) gehalten:** nur das gezogene Fenster ändert seine Größe, das Nachbarfenster (und alles dahinter) wird verschoben.
  - ✅ "Verschoben" gilt für alles, was auf der anderen Seite der Kante im Cluster hängt. Das Cluster bleibt zusammen, wird nur größer/kleiner.
- ✅ Fenster aus dem Cluster lösen: **Alt+Klick, 0,3 s stillhalten (blauer Puls-Ring), dann ziehen** = nur dieses Fenster. Sofort ziehen = ganzes Cluster.
  - Ausprobiert und verworfen: Ruck (zu empfindlich), Schütteln, gegen Widerstand ziehen (ging, aber schlechter). Doppelklick + Ziehen übersprungen.
- ✅ **Mehrere Fenster gemeinsam lösen:** Fenster markieren (blauer Rahmen) mit Alt+Shift+Klick oder per Auswahlrahmen (Alt+Shift+Ziehen auf leerer Fläche). Halten + Ziehen auf ein markiertes Fenster löst alle markierten Fenster dieses Clusters zusammen heraus; sie bleiben untereinander verbunden. Klick auf leere Fläche hebt die Markierung auf.
- ✅ Orangener Punkt in der Skizze: ohne Bedeutung (Artefakt vom Zeichenprogramm).

## 5b. Feste Fenstergrößen im 2×2-Raster (entschieden 21.11.2026)

Ersetzt die freien Fenstergrößen aus Punkt 5 (`match_size`, freies Resize, Ausrichten unterschiedlich großer Fenster). Ziel: Fenster sitzen immer genau im Bildschirm, nichts ragt angeschnitten heraus.

- ✅ Ein Bildschirm ist ein 2×2-Raster. Breite und Höhe eines Fensters sind je **halb oder ganz** (für jeden Monitor berechnet): Viertel, linke/rechte Hälfte, obere/untere Hälfte, ganzer Bildschirm.
- ✅ **Lücken** zwischen den Fenstern und zum Bildschirmrand wie in niri, einstellbar (`desk.layout { gaps = 16 }`). Die Größen ziehen die Lücken ab, sodass 2×2 Fenster mit Lücken genau einen Bildschirm füllen.
- ✅ **Freie Cluster:** Cluster schweben weiter frei auf der Fläche, innerhalb eines Clusters liegen die Fenster im Raster. Bewusst **kein** großes Raster über die ganze Fläche: die Freiheit, Cluster überall hinzulegen, bleibt (Pyro).
- ✅ **Ansicht rastet ein, wenn sie schon fast passt** (wie das Andocken, nur für die "Kamera"): Beim Loslassen (Maus, Touchpad), nur bei 1:1, rutscht sie das letzte Stück, wenn ein Cluster schon beinahe genau im Bildschirm sitzt (Stellen in halben Bildschirm-Schritten des Clusters, höchstens etwa ein Zehntel des Bildschirms entfernt). Weiter weg bleibt sie, wo sie losgelassen wurde; herausgezoomt immer frei. Verworfen: immer einrasten (nimmt die Freiheit).
- ✅ Größe ändern (Rand ziehen, Mod+Shift+Pfeile) wechselt zwischen halb und ganz.
- ✅ Vorlagen (Mod+R) nur noch die, die ins 2×2-Raster passen; Drittel-Vorlagen fallen weg.
- ✅ Liegt im Bildschirm-Bereich einer Vorlage schon ein anderes Cluster, **rückt es als Ganzes nach rechts bzw. unten weg**, bis es frei liegt (Pyro, 21.11.2026; vorher überdeckten sich die Fenster). Eingebaut: kürzerer Weg von beiden; was ein gerücktes Cluster trifft, rückt mit; danach liegen die Fenster eine Lücke hinter der Kante (also wieder im Raster des nächsten Bildschirms). Dialoge bleiben, wo sie sind. Nie über den Rand der Fläche hinaus.
- ✅ Dialoge bleiben frei schwebend in der Mitte.
- ✅ Schritt 1 eingebaut (21.11.2026): Lücken (Standard 16 px), neue Fenster halbe Breite × ganze Höhe, frei in der linken Bildschirmhälfte, Andocken und Vorlagen mit Lücke, `match_size` entfernt. Die Größe wird beim Öffnen aus dem Bildschirm berechnet (ändert sich der Bildschirm danach, behalten offene Fenster ihre Größe). Noch frei: Größe ändern (Schritt 2), Ansicht einrasten (Schritt 3).
- ✅ Schritt 2 eingebaut (21.11.2026): Größe ändern springt zwischen halb und ganz, sobald die Kante über die halbe Strecke gezogen ist (Mod+Shift+Pfeil: rechts/unten macht halb zu ganz, links/oben ganz zu halb). **Nachbarn geben Platz ab oder nehmen ihn, wenn sie dabei zwischen halb und ganz bleiben; sonst rücken sie samt allem dahinter zur Seite** (wie in niri; Pyro einverstanden). Mit Shift rückt wie bisher immer alles. Geht beides nicht (z.B. Mindestgröße eines Programms), passiert nichts. Das Einrasten der gezogenen Kante an fremden Kanten ist weg (bringt mit festen Größen nichts). Vorlagen: ganzer Bildschirm, Hälfte | Hälfte, Hälfte | zwei Viertel, zwei Viertel | Hälfte, vier Viertel (Tasten 1–5, eine Reihe im Menü).
- ✅ **Größe ändern folgt der Maus** (Pyro, 22.11.2026: das Springen bei der halben Strecke sah aus, als würde sich die zweite Hälfte hinein- oder herausteleportieren). Beim Ziehen folgt die Kante (samt Nachbarn) stufenlos dem Zeiger, aber nur zwischen der jetzigen und der anderen Rastergröße. Beim Loslassen gleitet sie zur näheren (über die halbe Strecke: die andere, sonst zurück). Mod+Shift+Pfeil gleitet genauso. Das Programm bekommt dabei jedes Bild eine neue Größe (wie beim Ziehen). Verworfen: Springen mit Gleiten, Vorschau-Rahmen.
- ✅ Schritt 3 eingebaut (21.11.2026): Ansicht rastet ein, wenn ein Schwenk endet (Ziehen auf leerer Fläche loslassen, Drei-Finger-Wischen endet, Finger beim Zwei-Finger-Scrollen gehoben; nicht beim Mausrad und nicht bei den Tasten). Nur bei 1:1. Pro Achse die nächste Stelle, an der ein sichtbares Fenster genau im 2×2-Raster sitzt (eine Lücke vom Rand, in halben Bildschirm-Schritten), höchstens ein Zehntel des Bildschirms entfernt; Stellen, an denen das Fenster nicht mehr zu sehen wäre, zählen nicht. Dialoge zählen nicht. Die Ansicht springt (keine Animation); falls das zu hart wirkt, kann sie später gleiten. → Gleitet seit 22.11.2026 (siehe Animationen).

## 6. Navigation

- ✅ Pan **und** Zoom, damit man sich schnell einen Überblick über die ganze Fläche verschaffen kann.
- ✅ **Zoom-Grenze rein:** maximal 1:1 (Zoomfaktor 1.0, Fenster in ihrer normalen Pixelgröße). Man kann also nie in ein Fenster "hineinzoomen". Das passt sich an die Display-Auflösung an (bei 1920×1080 ist 1:1 die Grenze), damit man nicht auf wenige Pixel eines Fensters zoomen kann.
- ✅ **Zoom-Grenze raus:** so weit, dass die ganze Canvas-Fläche auf den Bildschirm passt.
- ✅ **Tastatur-Bedienung** (17.11.2026, von Pyro ausgewählt; Mod = Alt genestet, später Super; alles per `desk.bind` änderbar). ✅ Was Mod ist, ist einstellbar (22.11.2026, wie niri: `desk.input { mod_key = "Super", mod_key_nested = "Alt" }`, auch "Ctrl"). "Mod" bleibt in den Kürzeln stehen und wird erst beim Tastendruck aufgelöst; passen zwei Belegungen, gewinnt die spätere (die eigene Config vor den eingebauten). Keine Workspaces: InfinityDesk hat ein eigenes Konzept und muss sich nicht an andere Fenstermanager halten.
  - Mod+Pfeile: Fokus zum nächsten Fenster in der Richtung, auch ins nächste Cluster; die Ansicht rückt mit.
  - Mod+Strg+Pfeile: aktives Fenster mit dem Nachbarn im Cluster tauschen (Plätze tauschen, Größen gehen mit).
  - Mod+Shift+Pfeile: Größe ändern, seit Schritt 2 von Punkt 5b zwischen halb und ganz (vorher in Schritten von 10 % des Bildschirms). Es bewegt sich immer nur die rechte bzw. untere Kante, und zwar in Pfeilrichtung: → und ↓ machen größer, ← und ↑ kleiner (Pyro, nach dem ersten Test; vorher wanderte je nach Nachbar mal die linke/obere Kante, und ↑ hieß größer). Nachbarn gehen mit wie beim Ziehen.
  - Mod+Strg+Shift+Pfeile: Ansicht verschieben · Mod+Minus/Plus: zoomen um die Bildschirmmitte · Mod+C: aktives Cluster in die Mitte.
  - Mod+Tab und Mod+O: Übersicht (alle Fenster passen auf den Bildschirm; Mod+O, weil niri Alt+Tab genestet für sich behält). Nochmal Mod+Tab: zurück, oder zum Fenster, das in der Übersicht gewählt wurde (Klick oder Pfeile).
  - Alt+Tab: zuletzt benutzte Fenster. Alt halten, jedes Tab geht eins weiter zurück, die Ansicht fährt hin (die Fläche ist die Vorschau); Loslassen wählt. Genestet fängt niri Alt+Tab ab (und Mod+Tab wären dieselben Tasten); zum Ausprobieren `desk.bind("Ctrl+Tab", desk.recent_windows)`. 💬 Eigene Vorschau-Leiste nur, wenn sie beim Ausprobieren fehlt.
  - Mod+R: Vorlagen-Menü (war Mod+W; Super+W ist bei Pyro Firefox) · Mod+Leertaste: Launcher (war Mod+D).
- ✅ **Touchpad-Gesten** (18.11.2026, von Pyro ausgewählt; gelten überall, auch über Fenstern, Programme bekommen sie nicht; aus bei Ziehen und Vollbild):
  - Pinch: zoomen um den Mauszeiger.
  - Drei Finger wischen: Ansicht verschieben, der Inhalt folgt den Fingern.
  - Vier Finger hoch: Übersicht · runter: zurück (wie niri).
  - Scrollen (zwei Finger oder Mausrad) auf leerer Fläche: Ansicht verschieben. Über Fenstern scrollt es im Programm. Eine Mausrad-Raste verschiebt 60 px.
  - Genestet behält niri die Drei- und Vier-Finger-Gesten für sich; zum Ausprobieren die eigenständige Sitzung.
- ✅ **Maus-Bedienung ist final** (Pyro, 21.11.2026) und ✅ in der Config belegbar (22.11.2026, über `desk.bind` wie Tasten, Namen wie in niri: `desk.bind("Mod+MouseRight", desk.drag_resize)`; Aktionen `drag_move`, `drag_resize`, `drag_select` für Maustasten und `scroll_zoom` für `Scroll`. Ohne Modifikator wirken sie nur auf leerer Fläche, über Fenstern bekommt das Programm den Klick. Fest bleiben: Greifzone am Rand, Scrollen auf leerer Fläche, Klick in der Übersicht):
  - Linksziehen auf leerer Fläche: Fläche verschieben (Pan)
  - Alt + Mausrad: zoomen (um den Mauszeiger herum)
  - Alt + Linksziehen auf einem Fenster: Cluster verschieben
  - Alt + Rechtsziehen: Größe ändern, Nachbarn im Cluster passen sich an · mit Shift: Rest des Clusters rückt mit
  - Alt + Linksklick, kurz stillhalten, dann ziehen: Fenster aus dem Cluster lösen (markierte Fenster gemeinsam)
  - Alt + Shift + Klick: Fenster markieren · Alt + Shift + Ziehen auf leerer Fläche: Auswahlrahmen
  - Tastatur: siehe oben. Dazu Mod+F Vollbild, Mod+T und Mod+Enter Terminal (kitty, vorher alacritty), Mod+Q Fenster schließen (wie niri). Mod = Alt im genesteten Betrieb, später Super
  - (Super ist im genesteten Betrieb von niri belegt, daher Alt. In der eigenständigen Sitzung werden alle Alt-Kürzel zu Super-Kürzeln, so will es Pyro.)

## 6b. Hintergrund

- 💡 Ebenen von hinten nach vorne: **Hintergrund** (fest am Bildschirm) → **Canvas** (Raster + Fenster, bewegt sich beim Pan) → ggf. Leisten obendrauf.
- ✅ `layer-shell`-Protokoll ist eingebaut (für fuzzel). Damit sollten auch swaybg/swww (Wallpaper) und Waybar (Leiste) funktionieren.
- ✅ Hintergrund ist **fest** (Pyro, 17.11.2026). Das macht ein Wallpaper-Programm wie `awww` oder `swaybg` über layer-shell; InfinityDesk muss dafür nichts zeichnen. (awww brauchte das Protokoll `wp_viewporter`, ist eingebaut.) Parallax verworfen.

## 6c. Veröffentlichung & Konfiguration

- ✅ Das Repo wird veröffentlicht; andere sollen InfinityDesk nutzen und anpassen können.
- ✅ Konfiguration per **Lua** (z. B. `~/.config/infinitydesk/init.lua`), über die Rust-Bibliothek `mlua`.
- 💡 Ausbaustufen:
  1. ✅ **Einstellungen** (eingebaut): Tastatur (xkb-Belegung, Wiederholrate), Canvas-Größe, Raster-Abstand, Snap-Schwellwert, Lücken (`desk.layout { gaps = 16 }`), Haltezeit der Lös-Geste, Farben (Hintergrund, Raster, Akzent). Gelesen beim Start und **neu geladen, sobald die Datei gespeichert wird** (einmal pro Sekunde wird nachgesehen); Tippfehler, falsche Typen und Werte außerhalb des Bereichs sind Fehler (mit Einstellung, Datei und Zeile im Log), dann gelten beim Start die Standardwerte, im laufenden Betrieb bleiben die bisherigen. Wird die Fläche kleiner, rücken Cluster außerhalb als Ganzes herein. Lua 5.4 ist in die Binary eingebaut (`mlua`, vendored). `INFINITYDESK_CONFIG` zeigt auf eine andere Datei (zum Testen). Touchpad (`desk.input { touchpad = { tap, natural_scroll, dwt, accel_speed, accel_profile } }`, nur eigenständig; Standard wie bei Pyro in niri: Tippen, natürliches Scrollen, aus beim Tippen, Beschleunigung 0). Maus (`desk.input { mouse = { natural_scroll, left_handed, accel_speed, accel_profile } }`, nur eigenständig, 21.11.2026; Standard wie libinput, Pyros Werte aus niri (flach, 0.45) gehören in Pyros eigene Config). Noch nicht: Zoom-Verhalten.
  2. ✅ **Tastenbelegung** (eingebaut): `desk.bind("Mod+Return", desk.spawn("alacritty"))`, `desk.unbind("Mod+Tab")`. Die eingebauten Kürzel (siehe Punkt 6) bleiben, eigene gehen vor oder kommen dazu. Modifikatoren Mod/Super/Alt/Ctrl/Shift, Tasten als xkb-Namen; "Shift+Q" meint die Q-Taste. Aktionen: `desk.spawn("Befehlszeile")` (über `sh -c`, also mit Argumenten), `desk.close_window`, `desk.fullscreen`, `desk.layout_menu`, `desk.focus/swap/resize/pan("left"|"right"|"up"|"down")`, `desk.zoom_in`, `desk.zoom_out`, `desk.center`, `desk.overview`, `desk.recent_windows`. Lua-Funktionen als Aktion erst mit Stufe 4.
     ✅ **Maus-Bedienung:** belegbar über `desk.bind` (Punkt 6).
  3. ✅ **Fensterregeln** (22.11.2026, Pyros Auswahl): `desk.window_rule { match = { app_id = "…", title = "…" }, width = "half"/"full", height = "half"/"full", open_fullscreen = true, dock = false }`. Erkennung über reguläre Ausdrücke wie in niri (Suche, `^…$` für genau); alle passenden Regeln zählen, spätere gewinnen. `dock = false`: frei in der Bildschirmmitte in eigener Größe (wie ein Dialog), nimmt keinen freien Vorlagen-Platz. `open_fullscreen`: zuerst normal platziert, Mod+F führt dorthin zurück. Größen gelten nicht für Dialoge. Nicht gewählt (Pyro): fester Platz auf der Fläche je Programm; "in Cluster Z" auch nicht.
  4. **Ereignisse & Skripting:** Lua-Funktionen, die auf Ereignisse reagieren (Fenster geöffnet, Cluster gebildet …).
     - Pyro (22.11.2026): alle Ereignisse („mit Lua theoretisch auf alles reagieren, so viel Freiheit wie möglich“) und alle Fähigkeiten: Funktionen auf Tasten, Aktionen ausführen, Fenster abfragen und steuern, Befehle von außen. Vorbilder angesehen: Hyprland (Lua-Config mit `hl.on`, `hl.dispatch`, Wächter mit Zeitlimit, `hyprctl eval`) und niri (`niri msg`, JSON über `$NIRI_SOCKET`, Ereignis-Strom mit vollem Zustand vorab).
     - Ausnahme: keine Ereignisse pro Bild oder pro Mausbewegung (Lua-Aufrufe hunderte Male pro Sekunde würden das Zeichnen bremsen).
     - ✅ Schritt 1 (22.11.2026): Lua-Zustand bleibt geladen (beim Neuladen ersetzt). `desk.on("window.open", f)` gibt eine Nummer zurück, `desk.off(nummer)`. Ereignisse: window.open/close/focus/title/fullscreen, cluster.dock/undock, view.overview, config.reloaded, desk.start; Fenster als Tabelle `{ id, app_id, title }`. Funktionen auf Tasten (`desk.bind("Mod+G", function() … end)`), `desk.run(aktion)` führt sofort aus (wie `hl.dispatch`). Ereignisse werden gesammelt und zwischen zwei Runden der Ereignisschleife verteilt, nur wenn jemand zuhört; mehr als 32 Runden sich gegenseitig auslösender Ereignisse werden abgebrochen. Wächter: 100 ms pro Aufruf, 1,5 s fürs Laden. `print` schreibt ins Log. Funktionen nur auf Tasten, nicht auf Maustasten.
     - ✅ Schritt 2 (22.11.2026): Fenster als Tabelle `{ id, app_id, title, x, y, width, height, focused, fullscreen }` (auch in den Ereignissen). `desk.windows()`, `desk.focused()`, `desk.focus_window(id)` (Ansicht rückt mit), `desk.close(id)`, `desk.move(id, x, y)` (der ganze Cluster gleitet, bleibt im Canvas; beendet Vollbild nur, wenn es den Cluster betrifft). Rückgabe false, wenn das Fenster weg ist. Wie `desk.run` nur in Funktionen von `desk.on`/`desk.bind`, nicht beim Laden der Config (dann gibt es noch keine Fenster). Verschieben kann Fenster überlappen lassen, wie Ziehen mit der Maus. Timer erst, wenn jemand sie braucht.
     - Schritt 3: Befehle von außen.
       - ✅ 3a (22.11.2026): `infinitydesk msg eval '<lua>'` (wie `hyprctl eval`). Unix-Socket `$XDG_RUNTIME_DIR/infinitydesk.<wayland-N>.sock`, Pfad für gestartete Programme in `$INFINITYDESK_SOCKET` (wie `$NIRI_SOCKET`). Sicherheit: nur in `$XDG_RUNTIME_DIR` (Ordner nur für den Benutzer; fehlt die Variable, gibt es keinen Socket statt eines Ausweichens nach /tmp), Socket mit Rechten 0600. Keine zusätzliche Prüfung des Gegenübers (SO_PEERCRED bräuchte in Rust eine Zusatzbibliothek; niri verlässt sich ebenso auf den Ordner). Der Code läuft im geladenen Lua-Zustand wie eine Tastenfunktion (gleiche Fähigkeiten, gleiches Zeitlimit, `desk` ist schon da), die Rückgabewerte kommen als JSON zurück, eine Zeile pro Wert; Fehler auf stderr mit Exit-Code 1. Die Anfrage wird ohne Blockieren gelesen. Eigene kleine JSON-Ausgabe statt serde (Tabellen 1..n werden Listen, sonst Objekte).
       - ✅ 3b (22.11.2026): `infinitydesk msg events` (wie niris Event-Stream). Eine JSON-Zeile pro Ereignis, dieselben Ereignisse und Fenster-Felder wie `desk.on`: `{"event":…,"windows":[…],"on":…}`. Zuerst der Zustand: eine `state`-Zeile mit allen Fenstern, dann `view.overview` (offen oder nicht), damit Leisten mit demselben Code beides lesen. Ereignisse werden auch ohne Lua-Zuhörer gesammelt, sobald ein Programm zuschaut. Ein Programm, das nicht mehr liest (Puffer voll oder beendet), wird fallen gelassen, statt InfinityDesk aufzuhalten.
     - ✅ (22.11.2026) Testbetrieb gebaut: `infinitydesk --headless` (gedachter Bildschirm 1920×1080, nichts wird gezeichnet, Programme bekommen 60-mal pro Sekunde ihr Bild-Signal) und `tests/headless.rs`: jeder Test startet InfinityDesk in einem eigenen Ordner (eigenes `XDG_RUNTIME_DIR`), öffnet Test-Fenster (ein kleines Wayland-Programm im Test, zeichnet in der bestellten Größe, schließt auf Wunsch) und prüft über `infinitydesk msg`. Läuft mit `cargo test`, also auch in der GitHub-CI. Nicht abgedeckt: Maus und Tastatur (es gibt keine Eingabegeräte; Aktionen gehen über `desk.run`), Zeichnen und Gefühl. Die erste Runde: Fenster in Hälften, Ereignis-Reihenfolge, Vollbild hin und zurück, `desk.move`, `desk.close`, Endlosschleife, Ereignis-Strom.
     - Ursprünglich (Pyro, 22.11.2026): **Testbetrieb ohne Bildschirm** wie bei niri (Headless-Backend, Test-Clients) und Hyprland (`hyprtester` mit HEADLESS-Monitoren, gesteuert über `hyprctl`). Die Tests steuern InfinityDesk über `infinitydesk msg`, so kann Claude Ende-zu-Ende testen, ohne Pyros Desktop zu brauchen. Pyro testet dann nur noch Gefühl (Maus, Animationen) und Hardware.
- ✅ **GitHub-CI** (Pyro, 22.11.2026): Jeder Push wird geprüft (Formatierung, Clippy-Warnungen als Fehler, Tests), wie bei niri und Hyprland.
- ✅ **Fast alles Wichtige einstellbar, wie in Hyprland** (Pyro, 21.11.2026). Dieses Repo ist die **Basis** mit allgemeinen Standardwerten; Pyros eigene Einstellungen kommen später in eine eigene Lua-Config in einem eigenen Dotfiles-Repo. Geplant (ungefähr in dieser Reihenfolge): ✅ Maus, ✅ Autostart (`desk.spawn_at_startup("…")`, wie niri; nur beim Start, nicht beim Neuladen), ✅ Umgebungsvariablen für gestartete Programme (`desk.env { NAME = "wert" }`, wie Hyprland `env`; `WAYLAND_DISPLAY` setzt immer InfinityDesk), ✅ Zeiger-Thema und -Größe, ✅ XWayland, ✅ Maus-Belegung, ✅ Monitore (22.11.2026: `desk.output { name, mode = "BxH@Hz", scale, transform }`, ohne Namen für jeden Monitor; Skalierung auch gebrochen wie 1,5, Programme bekommen sie über wp-fractional-scale; alles wirkt sofort, auch Auflösung und Drehung. Genestet zählt nur die Skalierung. Position kommt mit mehreren Monitoren), Fensterregeln (Stufe 3). Dazu kleine Verhaltens-Werte, wo sie fehlen: ✅ Zoom-Geschwindigkeit (`desk.canvas { zoom_speed = 1.0 }`), ✅ Mausrad-Schwenk (`wheel_pan = 60`), ✅ Einrasten der Ansicht an/aus (`desk.snapping { view = true }`), 22.11.2026.
- ✅ **Ein universeller Baukasten** (Pyro, 22.11.2026): InfinityDesk soll eine Grundlage sein, auf der jeder sein eigenes Setup aufbaut. Also allgemeine, einstellbare Mechanismen mit vernünftigen Standardwerten statt Zuschnitt auf einen Rechner. Reihenfolge danach (Pyros Auswahl): Mod-Taste einstellbar, Monitor-Einstellungen, Animationen, Ereignisse & Skripting.
  - ✅ Animationen, Schritt 1 (22.11.2026): Die Ansicht gleitet, wenn ein Befehl sie versetzt (Fokus, Tauschen, Größe per Taste, Zentrieren, Übersicht, Alt+Tab, Vorlagen, Vollbild, neues Fenster, Einrasten nach dem Schwenken, Schwenken/Zoomen per Taste). 250 ms, zum Ende langsamer (kubisch), `desk.animation { duration_ms }`, 0 = springt. Beim Zoomen wächst die gezeigte Fläche gleichmäßig, damit nichts seitlich ausschwenkt. Der nächste Befehl rechnet vom Ziel aus und gleitet von dort, wo die Ansicht gerade ist. Von Hand (Ziehen, Rad, Touchpad) folgt die Ansicht sofort und hält ein Gleiten an. 
  - ✅ Animationen, Schritt 2 (22.11.2026): Fenster gleiten, wenn ein Befehl sie versetzt (Tauschen, Nachbarn rücken beim Größenwechsel, Vorlagen, andere Cluster weichen aus, Andocken beim schnellen Loslassen), gleiche Dauer und Kurve. Nur das Bild gleitet (Versatz beim Zeichnen), Andocken, Klicks und Fokus nutzen sofort den neuen Platz. Der Ausgleich, mit dem eine festgehaltene rechte/untere Kante bei neuer Größe stehen bleibt, ist sofort; Ziehen von Hand ebenso (Greifen beendet ein Gleiten). Größenwechsel selbst gleiten seit 22.11.2026 auch (siehe 5b: das Programm bekommt jedes Bild eine neue Größe).
- ✅ **Leichter Umstieg von niri/Hyprland:** gleiche Begriffe, Struktur und (wo sinnvoll) gleiche Standardtasten wie dort, nur in Lua.
- 💡 Zielbild (Entwurf, Namen noch nicht final):

  ```lua
  -- ~/.config/infinitydesk/init.lua
  local desk = require("infinitydesk")

  desk.input {
    keyboard = { xkb = { layout = "de", options = "caps:escape" }, repeat_delay = 200, repeat_rate = 25 },
    touchpad = { tap = true, natural_scroll = true },
  }

  desk.canvas { width = 60000, height = 36000, grid = { spacing = 100 } }
  desk.layout { gaps = 16 }
  desk.snapping { threshold = 15, hold_ms = 300 }

  desk.bind("Mod+Return", desk.spawn("kitty"))
  desk.bind("Mod+Q", desk.close_window)

  desk.window_rule { match = { app_id = "firefox" }, open_at = { x = 1000, y = 500 } }

  desk.on("window_opened", function(window) --[[ eigene Logik ]] end)
  ```
- 💡 Später evtl. ein Konverter, der eine niri-Config (KDL) einliest und eine `init.lua` erzeugt.
- 💡 Referenz: *Pinnacle* ist ebenfalls ein Smithay-Compositor mit Lua-Konfiguration.
- 💡 Neu geladen werden ohne Neustart (Hot-Reload), wenn möglich.
- ✅ Code, Kommentare, Logs, README und Doku auf **Englisch** (öffentliches Repo). Dieser Plan bleibt unser deutsches Arbeitsdokument.

## 6d. Optik (Pyro, 22.11.2026)

Pyros Auswahl: keine Titelleisten, Rahmen ums aktive Fenster, abgerundete Ecken (Radius in der Config, 0 = eckig). Schatten nicht.
- ✅ **Keine Titelleisten** (xdg-decoration): Programme, die es können (kitty, alacritty, Qt), lassen ihre Titelleiste weg; InfinityDesk zeichnet auch keine, so wirken Cluster wie aus einem Guss. Schließen mit Mod+Q. Zusätzlich gelten alle Fenster als „gekachelt“, dann lassen GTK-Programme Schatten und runde Ecken weg. `desk.layout { titlebars = true }` lässt jedes Programm selbst entscheiden. Gilt für Fenster, die nach dem Ändern aufgehen. GTK-Programme behalten ihre Kopfleiste (sie ist bei GTK Teil des Programms).
- ✅ **Rahmen ums aktive Fenster** (`desk.layout { border = 3 }`, Farbe `desk.colors { border = "#b8bcc84d" }`, 0 = kein Rahmen; Pyro 22.11.2026: voll deckend war zu präsent, jetzt 30 %): liegt außen ums Fenster (in der Lücke), gleich breit bei jedem Zoom, gleitet mit dem Fenster. Er liegt direkt hinter seinem Fenster, also unter Fenstern davor. Hellgrau statt Akzentblau, damit markierte Fenster (blau) unterscheidbar bleiben. Im Vollbild kein Rahmen.
- ✅ **Abgerundete Ecken** (`desk.layout { corner_radius = 0 }`, Standard eckig): Radius in Canvas-Pixeln, wird also beim Herauszoomen mitverkleinert. Die Fenster werden auf der Grafikkarte rund abgeschnitten (eigener Shader, rechnet über die Projektion des Bildes, stimmt daher auch auf gedrehten und gespiegelten Bildschirmen; genestet geprüft mit gespiegelt, normal und 90°). Dabei fällt auch alles außerhalb des Fensters weg (Schatten der Programme), Menüs nicht. Rahmen und Markierungen folgen den runden Ecken. Vollbild bleibt eckig (und kann dann direkt auf den Bildschirm). Nach dem Neuladen der Config wird einmal alles neu gezeichnet, damit geänderte Ecken sofort stimmen.

## 7. Roadmap

1. ✅ Minimaler Compositor (genestet, winit), zeigt Wayland-Clients an
2. ✅ Fenster auf dem Canvas platzieren, Viewport verschieben
3. ✅ Snapping + Cluster
4. ✅ Zoom + Culling · ✅ Cluster-Resize · ✅ Cluster-Fokus (Vorlagen, Mod+R) · ✅ Vollbild (Mod+F)
5. ✅ Lua-Konfiguration (Einstellungen, Tastenbelegung; Maus-Belegung mit Punkt 6)
6. Bedienung festlegen (Standard-Belegung), Hintergrund / layer-shell, Feinschliff
7. Standalone-Betrieb (eigener Login-Eintrag, ohne niri darunter), README, Veröffentlichung
8. ✅ Mehrere Monitore (Schritte in 7b; Test auf echter Hardware offen)
9. **Schnittstellen für Alltagsprogramme** (Pyro, 23.11.2026; wie Hyprland und niri): InfinityDesk bietet nur die Standard-Protokolle an, die Programme selbst wählt jeder in seiner eigenen Config (Pyro in einem eigenen Repo, z. B. `desk.bind("Mod+L", desk.spawn("hyprlock"))`). Smithay bringt die meisten fertig mit. Ungefähr nach Wichtigkeit:
   - ✅ Bildschirm sperren (ext-session-lock; hyprlock, swaylock; 25.11.2026, mit swaylock genestet geprüft). Stürzt das Sperrprogramm ab, bleibt der Bildschirm schwarz gesperrt; ein neues kann übernehmen (andere Konsole: `WAYLAND_DISPLAY=wayland-1 swaylock`). Tastenkürzel gehen gesperrt nicht, nur der Konsolenwechsel
   - ✅ Screenshots und Aufnahmen (wlr-screencopy; grim, hyprshot, wf-recorder; 9.12.2026, genestet mit grim und wf-recorder geprüft). Nur über geteilten Speicher, noch nicht über GPU-Puffer (für Aufnahmen in hoher Auflösung schneller; erst, wenn es zu langsam ist). Gesperrt sieht man nur die Sperre. Mauszeiger im Bild nur eigenständig (ungetestet). ext-image-copy-capture erst, wenn ein Programm es braucht
   - ✅ Fenster außerhalb der Ansicht (und hinter der Sperre) dürfen nur etwa einmal pro Sekunde ein neues Bild malen (wie niri und anvil; aus dem Code-Review 9.12.2026, ohne Bildschirm getestet). Sonst malt ein Video weit weg auf dem Canvas ständig weiter
   - ✅ Leerlauf und Bildschirm aus (ext-idle-notify, idle-inhibit; hypridle, swayidle; Videoplayer verhindern es, solange sie zu sehen sind; 25.11.2026, ohne Bildschirm getestet). Aktion `desk.screens_off`: aus bis zur nächsten Eingabe (nur eigenständig, auf echter Hardware noch ungetestet). Auch Programme in der Sandbox sehen den Leerlauf (Code-Review 9.12.2026, entschieden wie niri): Chat-Programme (oft Flatpak) setzen damit „abwesend“; verraten wird nur „so lange keine Eingabe“
   - ✅ Mittelklick-Einfügen und Zwischenablage-Verlauf (primary-selection, ext- und wlr-data-control; cliphist; 25.11.2026)
   - Bildschirm teilen (xdg-desktop-portal-wlr über wlr-screencopy; 9.12.2026 vorbereitet, **ungetestet**): eigenständig meldet InfinityDesk `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE` (und `DISPLAY`) an D-Bus und systemd (`dbus-update-activation-environment --systemd`, wie niri/Hyprland; genestet nie, das gehört der Host-Sitzung); `resources/infinitydesk-portals.conf` wählt wlr für ScreenCast/Screenshot, gtk sonst; `install.sh` installiert beides. Testen: eigenständig in Firefox „Bildschirm teilen“ (z. B. webrtc-Testseite) oder OBS
   - ✅ Mauszeiger festhalten für Spiele und 3D-Programme (pointer-constraints, relative-pointer; 9.12.2026, ohne Bildschirm getestet): nur solange das Fenster auch die Tastatur hat (Alt+Tab kommt immer raus, wie niri), nicht beim Fenster-Ziehen; im Bereich: erst beide Achsen, dann eine. Genestet gibt es keine reinen Bewegungen (der Host liefert nur Positionen). Hinweis des Programms, wo der Zeiger nach dem Loslassen stehen soll, noch nicht
   - ✅ Fensterliste für Leisten und Docks (wlr-foreign-toplevel-management; 25.11.2026, ohne Bildschirm getestet) Abgleich bei jedem Schleifendurchlauf, gemessen 9.12.2026 (Release): 10 µs bei 50 Fenstern + 1 Taskleiste, ohne Taskleiste ~0; „nur nach Änderungen“ erst, wenn es stört
   - ✅ Fokus-Anfragen (xdg-activation; 9.12.2026, ohne Bildschirm getestet): nur mit einer frischen Eingabe des Programms, das die Tastatur hat (wie anvil/niri); sonst will das Fenster nur Aufmerksamkeit (`urgent` und Ereignis `window.urgent` für Leisten, weg sobald es den Fokus hat; 9.12.2026; wie niri)
   - ✅ Explizite Synchronisation (linux-drm-syncobj; 9.12.2026, aus dem Code-Review): Programme sagen, wann ihre GPU ein Bild fertig hat; InfinityDesk übernimmt es erst dann (Smithay gibt den Puffer frei, sobald ihn niemand mehr braucht). Ohne das flackern auf NVIDIA Spiele, Chrome/Electron und X11-Programme. Nur eigenständig und wenn die Grafikkarte es kann (Log: `Explicit sync: on`); Pyros Treiber 620 kann es. **Ungetestet** (geht nur eigenständig): ein Spiel, Chrome/VS Code/Discord und ein X11-Programm auf Flackern prüfen, `WAYLAND_DEBUG=1 <programm> 2>&1 | grep syncobj` zeigt, ob es genutzt wird. Auf implizite Sync (warten, bis ein dmabuf lesbar ist) wird weiter nicht gewartet; erst, wenn es ohne NVIDIA ruckelt
   - ✅ Bild-Zeitpunkt (presentation-time; 9.12.2026, aus dem Code-Review): Programme hören, wann ihr Bild auf dem Bildschirm war; Videoplayer und Spiele takten danach. Eigenständig mit dem Zeitpunkt, den die Grafikkarte beim Bildwechsel meldet (**ungetestet**), genestet direkt nach dem Abgeben ans Host-Fenster (mit mpv im unsichtbaren KWin geprüft: 76 von 77 Bildern gemeldet, das letzte lief beim Beenden noch), ohne Bildschirm im Bildtakt. Nur was auf dem Monitor zu sehen ist; Fenster außer Sicht hören erst etwas, wenn sie wieder zu sehen sind (oder ihr Bild durch ein neues ersetzt wurde: „verworfen“)
   - ✅ Dialoge anderer Programme (xdg-foreign; 9.12.2026, ohne Bildschirm getestet; aus dem Code-Review): der Dateidialog eines Portals (Firefox, Flatpak) nennt das Fenster, zu dem er gehört, und öffnet als dessen Dialog in der Mitte. Wird das Elternfenster erst nach dem Öffnen genannt, bleibt der Dialog, wo er ist
   - ✅ Monitore per Werkzeug (wlr-output-management; 9.12.2026, ohne Bildschirm getestet): Auflösung, Skalierung, Drehung, Lage. Wirkt wie ein weiteres `desk.output`, bis die Config neu geladen wird (wie niri/Hyprland; dauerhaft gehört es in die Config). Genestet/headless nur Skalierung und Lage. Monitor ausschalten über dieses Protokoll scheitert; dafür ✅ output-power-management (9.12.2026, ohne Bildschirm getestet): einzelne Monitore aus/an, bleibt aus, bis ein Programm ihn wieder anschaltet (Eingaben wecken ihn nicht, wie sway); die Sperre wartet nicht auf ihn; eigenständig ungetestet. **Auflösung wechseln eigenständig ungetestet**
   - ✅ Nachtlicht (wlr-gamma-control; wlsunset, Dux Shell; 9.12.2026). Nur eigenständig, die Grafikkarte stellt die Farbkurve; nach dem Konsolenwechsel wird sie neu gesetzt. **Auf echter Hardware ungetestet** (ohne Bildschirm nur geprüft, dass das Protokoll sauber „geht nicht“ sagt)
   - ✅ Eingabemethoden (text-input v3, input-method v2; fcitx5, ibus; 9.12.2026, ohne Bildschirm getestet): Programme sagen, wo getippt wird, die Eingabemethode macht aus Tasten Text (z. B. Japanisch) und zeigt ihre Auswahl unter der Schreibmarke (kein Platz darunter: darüber; rechts nicht über den Rand). Tastenkürzel gehen weiter. Tasten, die sie nicht braucht, gibt sie über ihre virtuelle Tastatur zurück; die gehen direkt ans Programm (sonst liefen sie im Kreis, wie niri/sway). Nicht in der Sandbox (sieht alle Tasten). Während der Sperre gehen alle Tasten an jedem Griff vorbei an die Sperre (aus dem Code-Review 9.12.2026: sonst hätte eine Eingabemethode das Passwort mitgelesen). **Ungetestet:** die Auswahl auf dem Bildschirm (kein fcitx5 installiert; Lage nur als reine Rechnung getestet)
   - ✅ Grafiktablett (tablet-v2; 9.12.2026, ohne Bildschirm mit einem künstlichen Stift getestet): Programme, die Stifte verstehen (Krita, GIMP, GTK/Qt), bekommen den Stift mit Druck und Neigung und behalten ihn, solange die Spitze aufliegt (auch über andere Fenster hinweg). Für alle anderen ist der Stift die Maus: Spitze links, untere Stifttaste rechts, obere Mitte (wie sway). Der Zeiger folgt dem Stift; das Tablett deckt den Monitor ab, auf dem der Zeiger ist. InfinityDesk prüft jeden Druck mit der Spitze zuerst selbst (Ränder, Mod+Ziehen, Menüs, Übersicht); zieht es selbst, verliert das Programm den Stift. Sperre: das Programm verliert den Stift (wie die gehaltene Leiste, `a3b401f`). Smithays eigener Griff beim Aufsetzen sperrt sich bei rev 33323a9 selbst (gleiche Sperre zweimal in `TabletToolInnerHandle::set_grab`, seit `4d80d1c5`), InfinityDesk friert ein; deshalb ein eigener Standard-Griff ohne ihn, das Festhalten macht `pen_held`. Beim nächsten Smithay-Update prüfen, ob es behoben ist. Nicht gebaut: Tasten am Tablett selbst (Pads; Smithay kann sie nicht), eigene Zeigerbilder für den Stift, Tablett auf einen Bereich oder Monitor festlegen (bei Bedarf in `desk.input`). **Eigenständig ungetestet** (kein Tablett hier)
   - ✅ Touchscreen (wl_touch; 9.12.2026, ohne Bildschirm mit einem künstlichen Touchscreen getestet): ein Finger bleibt bei dem, was er zuerst berührt hat, bis er sich hebt. Programme bekommen alle Finger (für eigene Gesten wie Zoomen im Browser); ein Finger auf einem Fenster oder einer Leiste aktiviert es wie ein Klick. Ein Finger auf der leeren Fläche schwenkt die Ansicht (wie Ziehen mit der Maus, rastet beim Loslassen ein); Hintergrund und Desktop-Widgets bekommen keine Finger. In der Übersicht und im Vorlagen-Menü wählt Antippen. Der Touchscreen deckt den Monitor ab, auf dem der Zeiger ist. Sperre: alle Finger werden den Programmen weggenommen (cancel). Smithay bricht nur Finger ab, die seit dem letzten Abschluss (frame) ein Ereignis hatten; deshalb merkt sich InfinityDesk die Finger auf Programmen (`fingers`) und schickt jedem vor dem Abbruch eine Bewegung an Ort und Stelle. Nicht gebaut: Zwei-Finger-Zoom und -Schwenken auf der leeren Fläche, Mod + Finger zum Verschieben, Touchscreen fest einem Monitor zuordnen oder gedreht (bei Bedarf). **Eigenständig ungetestet** (kein Touchscreen hier)
10. **Version 0.1**: Lua-Schnittstelle ab da stabil (nur ergänzen; Umbenennen oder Entfernen nur angekündigt), Installation (installiertes `infinitydesk` statt Build-Ordner), README für Fremde. Danach baut Pyro sein eigenes Setup in einem eigenen Repo darauf auf.
    Pyros Entscheidungen (9.12.2026):
    - ✅ Fensterfunktionen vor dem Einfrieren einheitlich benannt (`05b34c8`): `desk.window_focus(id)`, `desk.window_close(id)`, `desk.window_move(id, x, y)` (wie die Ereignisse `window.focus` …)
    - Erscheint erst **nach Pyros Test der eigenständigen Sitzung** (Liste unten); gefundene Fehler werden vorher behoben
    - README für Fremde mit 2–3 Bildern, die Claude im unsichtbaren KWin aufnimmt (Ordner `docs/`)
    - Veröffentlichung als Git-Tag `v0.1.0` und GitHub-Release mit kurzen Notizen (was geht, was ungetestet ist, Stabilitätsversprechen); Pyro pusht und klickt selbst
    - Installation gibt es schon (`install.sh`, Session-Eintrag, Portale)

    **Testliste für Pyro (eigenständig, über den Login-Bildschirm):**
    - [ ] Start, Mod+Enter, tippen, Fenster ziehen/andocken, Mod+Shift+E; Log `~/.local/state/infinitydesk.log` ohne Fehler
    - [ ] Log zeigt `Explicit sync: on`; ein Spiel, Chrome/VS Code/Discord und ein X11-Programm flackern nicht
    - [ ] Video in mpv läuft flüssig
    - [ ] Strg+Alt+F3 und zurück, dann Mod+Enter und tippen: klemmt keine Taste (Strg/Alt)?
    - [ ] Sperre (swaylock o. ä.) sperrt und entsperrt; Bildschirm aus (`desk.screens_off` oder Leerlauf) und wieder an
    - [ ] Zweiter Monitor anstecken und abziehen (falls vorhanden), `desk.output` mit Auflösung/Bildrate
    - [ ] wlsunset (Nachtlicht), wlopm (Monitor aus/an), wlr-randr (Auflösung wechseln)
    - [ ] Spiel mit Mausfang (Maus bleibt im Fenster), `grim -c` (Zeiger im Bild), Bildschirm teilen in Firefox oder OBS
    - [ ] Grafiktablett / Touchscreen, nur falls vorhanden

**Externes Code-Review (9.12.2026):** keine gravierenden Fehler.
- ✅ Fenster außerhalb der Ansicht malen nur etwa einmal pro Sekunde (`c4fdf9d`, siehe oben)
- ✅ Ein Fenster, das sich beim Ziehen schließt, bleibt weg (`495afb6`; vorher setzte das Ziehen es wieder auf den Canvas)
- ✅ Speicherlimit für Lua (9.12.2026): Config und Skripte zusammen höchstens 256 MiB; wer mehr will, bekommt einen Fehler, statt den Rechner vollzuschreiben (ohne Bildschirm getestet, `string.rep` mit 1 GiB)
- ✅ Veraltete Kommentare („Provisional controls…“, „Alt+Shift“) und der deutsche Kommentar in `Cargo.toml` (9.12.2026)
- Bewusst gelassen: `infinitydesk msg` wartet bis zu 1 s auf ein Programm, das die Antwort nicht abholt; `msg events` trennt eine zu langsame Leiste (dabei kann eine halbe Zeile ankommen). Betrifft nur fehlerhafte eigene Programme

**Offene Fehler und Entscheidungen (Stand 10.12.2026, aus dem vollständigen Review und den Haiku-Funden vom 9.12.):**
Pyro (10.12.2026): aufschreiben, noch nicht beheben. Reihenfolge zum Abarbeiten: 1, 4, 2, 3, dann der Rest.

Echte Fehler
1. ✅ (`cca6d58`) Tastenkürzel gehen bei nicht-lateinischer Belegung nicht (bestätigt mit `us,ru`: Mod+Q schließt in Russisch nichts). InfinityDesk vergleicht das Zeichen der aktuellen Belegung statt der lateinischen Taste. Behebung wie niri: `raw_latin_sym_or_raw_current_sym` in `input.rs` `key()`.
2. ✅ (`752b5ec`, wie niri: es kommt zurück wie ein neues Fenster) Ein Fenster, das sich versteckt statt sich zu schließen (z. B. ins Tray), bleibt als unsichtbarer „Geist“ (bestätigt): 0×0, ohne Namen, im Cluster, behält Tastatur-Fokus und `active`, steht in der Fensterliste. Taucht es wieder auf, bekommt es eine neue Größe statt der alten. Behebung wie niri: ohne Puffer aus Canvas und Cluster nehmen (wie beim Schließen, aber das Fenster bleibt), wieder als „noch nicht platziert“ führen.
3. ✅ (`4c85e6a`, mit Dolphin im unsichtbaren KWin geprüft) Beim Ziehen und Ablegen (Datei, Browser-Tab) wird kein Symbol gezeichnet: `dnd_requested` wirft das Bild weg.

Kleine Fehler
4. ✅ (`b1d73ad`, `7704095`) Bei einem Tastenkürzel bekommt das Programm das Loslassen der Taste, aber nicht das Drücken (bestätigt mit Mod+Links). niri merkt sich unterdrückte Tasten.
5. ✅ (`087fe75`) Vorlagen-Menü offen und ein Programm geht ins Vollbild: der Vollbild-Zustand bleibt hängen (`start_fullscreen` schließt das Menü nicht).
6. ✅ (`bbdccf3`) Letztes Fenster geschlossen: Tastatur-Fokus bleibt auf dem geschlossenen Fenster (kein `refocus`).
7. ✅ (`184a319`) Ein freier Vorlagen-Platz geht verloren, wenn ein Fenster vor dem ersten Bild wieder zugeht.
8. ✅ (`64420b6`, der Klick ist die Wahl) Alt+Tab mit einem Klick dazwischen: die Reihenfolge der zuletzt benutzten Fenster stimmt danach nicht.
9. ✅ (`5b11c8c`, mit `prlimit` geprüft: 100 % → 0 % CPU) `infinitydesk msg`: sind alle Dateihandles belegt (EMFILE), dreht die Annahme-Schleife und belegt die CPU.
10. ✅ (`typing_keymap` nur bei Erfolg; Modifikatoren bewusst gelassen: wie bei sway gelten die des Geräts, das zuletzt etwas schickte, und sauber getrennt ginge es nur mit einem zweiten Tastaturzustand. Smithay prüft die Belegung schon beim Empfang, der Fehlerfall ist kaum erreichbar) Virtuelle Tastatur (wtype) überschreibt Modifikatoren, die auf der echten Tastatur gehalten werden; `typing_keymap` wird auch bei fehlerhafter Belegung gesetzt.
11. ✅ (versteckte Fenster zählen beim Ziehen, Größe-Ändern, Auswahl-Ziehen und Gleiten wie geschlossene; vorher kam ein beim Ziehen verstecktes Fenster als namenloser Geist zurück) Winzige Reste: ein beim Ziehen geschlossenes Fenster kann beim Monitorwechsel wieder in `resizing` landen; ein beim Auswahl-Ziehen geschlossenes Fenster kommt in die Auswahl zurück.
12. ✅ (alle Tests mit `XKB_DEFAULT_LAYOUT=us`; dabei gefunden: ein leer gesetztes `XKB_DEFAULT_LAYOUT` brachte den Start zum Absturz, behoben) Die Tests ohne Bildschirm benutzen die Tastaturbelegung des PCs (bei Pyro ist Taste 12 „ß“, auf GitHub „-“). Tests mit Tasten sollen `layout = "us"` setzen.
13. Noch nicht am Code geprüft (aus den Haiku-Funden): Sperre beendet die Übersicht nicht; Übersicht zählt das Schließen des aktiven Fensters als Auswahl; Monitorwechsel beendet Vollbild auch, wenn er abgelehnt wird; Stifttaste über einem Programm gedrückt, woanders losgelassen; genestet zeigt „Zeiger versteckt“ den Pfeil des Hosts; wlr-output-management meldet zwei Protokollfehler nicht; Screenshot über einen Auflösungswechsel; Testeingaben mit unsinnigen Werten; Rahmen am Bildschirmrand bei Bruch-Skalierung; Zoom 0 bzw. NaN vor der ersten Bildschirmgröße oder bei Pinch mit Faktor 0.

Entscheidungen (Pyro, 10.12.2026, alle Empfehlungen)
- ✅ (`b32801a`; sie docken an den alten Platz des Vollbild-Fensters an) Vollbild: neue Fenster öffnen **hinter** dem Vollbild und werden als „will Aufmerksamkeit“ (`urgent`) markiert; das Vollbild bleibt. Dialoge des Vollbild-Programms selbst erscheinen davor (wie Hyprland). Ersetzt „jedes neue Fenster beendet das Vollbild“.
- ✅ (`28bf7ee`) Mod+Shift+E: **zweimal drücken** innerhalb von 3 s. Der erste Druck zeigt einen roten Rahmen um den Bildschirm; kommt kein zweiter, passiert nichts.
- ✅ (`0698c44`; beim Start 5 s verzögert, damit der Benachrichtigungsdienst schon läuft; geprüft mit einem Ersatzdienst im privaten D-Bus) Config-Fehler: zusätzlich zum Log eine **Desktop-Benachrichtigung** (freedesktop, wie `notify-send`) und ein Ereignis **`config.error`** für Skripte und Leisten. InfinityDesk zeichnet selbst keinen Text.

Lücken (keine Fehler, bei Bedarf)
- Monitore melden Hersteller, Modell und Seriennummer als „Unknown“ (kein EDID): kanshi und Leisten können sie nicht am Modell erkennen.
- Keine systemd-Sitzung (`graphical-session.target`): waybar, kanshi usw. als Dienste starten nicht von selbst.
- Ziehen und Ablegen per Touchscreen wird abgebrochen; genestet fehlen ein selbst gezeichneter und ein versteckter Zeiger.
- Protokolle, die Smithay schon kann: single-pixel-buffer (GTK4), fifo und commit-timing (gleichmäßigere Bilder bei Spielen), alpha-modifier, content-type, drm-lease (VR-Brillen), ext-foreign-toplevel-list, ext-image-copy-capture.

## 7b. Eigenständige Sitzung (begonnen 17.11.2026)

- ✅ Start ohne `WAYLAND_DISPLAY`/`DISPLAY` (z. B. auf einer Text-Konsole) = eigenständig, sonst genestet als Fenster. Eigenständig ist **Mod = Super**, auch für die Maus-Gesten (Mod+Ziehen, Mod+Mausrad).
- ✅ Erste Stufe, so klein wie möglich: **eine Grafikkarte, ein Monitor** (die erste Karte mit angeschlossenem Monitor; bei Pyro die NVIDIA RTX 4070 SUPER mit DP-2), Auflösung des Monitors mit der höchsten Bildrate dort (bei Pyro 3440×1440 @ 175 Hz).
- ✅ Mauszeiger zeichnet InfinityDesk selbst (Thema aus `XCURSOR_THEME`/`XCURSOR_SIZE`), auch die Zeiger der Programme (z. B. Text-Cursor in Firefox).
- ✅ dmabuf: Programme geben ihre Bilder direkt als GPU-Puffer weiter.
- ✅ Mod+Shift+E beendet InfinityDesk, seit 10.12.2026 erst beim zweiten Druck innerhalb von 3 s (der erste zeigt einen roten Rahmen; `desk.quit` aus Skripten beendet sofort). Strg+Alt+F1…F12 wechselt die Konsole.
- ✅ Login-Eintrag `resources/infinitydesk.desktop` (für den Login-Manager, wenn die Konsole klappt).
- ✅ Maus-Einstellungen in der Config (21.11.2026, siehe 6c).
- Pyro will (21.11.2026) alle vier: ✅ Maus-Einstellungen, ✅ Autostart, ✅ XWayland, mehrere Monitore (Bedienung entschieden, siehe Punkt 8; gebaut, sobald ein zweiter Bildschirm zum Testen da ist). Die Bildrate stimmt schon: eigenständig nimmt InfinityDesk die eigene Auflösung des Monitors mit der höchsten Bildrate dort.
- ✅ XWayland (21.11.2026) über xwayland-satellite wie niri: InfinityDesk belegt selbst ein freies X-Display (Lock-Datei, Socket-Datei und abstrakter Socket; ist der abstrakte Socket fremd belegt, gilt das Display als besetzt, sonst könnte ein anderer Benutzer mithören; verwaiste Locks toter Prozesse werden wiederverwendet; `/tmp/.X11-unix` muss root gehören und das Sticky-Bit haben) und reicht den Socket per `-listenfd` weiter. So können X11-Programme aus dem Autostart sofort verbinden. Gestartete Programme bekommen `DISPLAY`; ohne xwayland-satellite wird `DISPLAY` entfernt (nie das X-Display des Hosts). X11-Fenster bekommen dieselbe halbe Breite wie Wayland-Fenster (geprüft mit glxgears; ein früherer Verdacht kam vom Test: das Programm startete, bevor das genestete Fenster Vollbild war). Stürzt xwayland-satellite ab, startet InfinityDesk es mit denselben Sockets neu (22.11.2026; wer sich in der Zwischenzeit verbindet, wartet dort). Stoppt es keine 10 s nach dem Start wieder, gibt InfinityDesk auf (Warnung im Log), statt es endlos neu zu starten.
- ✅ Monitor-Einstellungen in der Config (22.11.2026, `desk.output`, siehe 6c).
- Noch nicht: Monitore an mehreren Grafikkarten zugleich.
- Mehrere Monitore, Schritte (geplant 23.11.2026, Pyro: als Nächstes; Bedienung siehe Punkt 8). Jeder Schritt für sich fertig und getestet, bei einem Monitor bleibt alles wie bisher:
  1. ✅ (25.11.2026, 3 Tests mit zwei virtuellen Monitoren; bei einem Monitor unverändert) **Eine Ansicht je Monitor** (Ausschnitt und Zoom). Der „aktuelle“ Monitor ist der mit dem Zeiger; Tasten (schwenken, zoomen, Übersicht, neue Fenster, Halb/Ganz-Größen) wirken dort. Halb und ganz richten sich nach dem Monitor, auf dem das Fenster liegt. Getestet ohne Bildschirm mit zwei virtuellen Monitoren (wie niri `add_output`), Lua sieht die Monitore (`desk.outputs()`, `desk.focus_output(name)`). Dabei entschieden: Vollbild und Übersicht gelten je Monitor. Ist ein Fenster, das man per Taste ansteuert, schon ganz auf einem anderen Monitor zu sehen, wird dieser der aktuelle (der Zeiger springt in seine Mitte), statt dass die eigene Ansicht dorthin schwenkt. Neue Fenster docken nicht an ein aktives Fenster auf einem anderen Monitor an. Programme zeichnen in Takt und Skalierung des Monitors, der ihr Fenster zeigt.
  2. ✅ (25.11.2026 gebaut; **auf echter Hardware noch ungetestet**, auch mit einem Monitor einmal eigenständig prüfen) **Zeichnen je Monitor**: eigenständig ein Bild je angeschlossenem Monitor (udev), genestet bleibt es ein Fenster (zum Anschauen evtl. zwei).
  3. ✅ (25.11.2026, mit künstlicher Maus ohne Bildschirm getestet) **Zeiger über die Monitorgrenze** (Monitore nebeneinander, Lage aus `desk.output { position }` oder automatisch), **Fenster auf den anderen Monitor ziehen**: das Fenster springt dabei an die Stelle des Canvas, die der andere Monitor gerade zeigt (jede Ansicht zeigt ja einen anderen Ausschnitt). Dabei entschieden: Ein gezogener Cluster übernimmt die Größen des neuen Monitors (halb bleibt halb, ganz bleibt ganz, Lücken bleiben), Dialoge und freie Fenster behalten ihre; passt ein Programm nicht hinein (Mindestgröße), bleibt alles wie es ist. Fläche schwenken, Größe ändern, Auswahlbox und eine in einem Programm gehaltene Taste bleiben auf ihrem Monitor.
  4. ✅ (25.11.2026, ohne Bildschirm getestet; die Erkennung über udev noch nicht) **Monitor an- und abstecken im Betrieb**: Fenster eines abgesteckten Monitors bleiben im Canvas, die Ansicht des verbleibenden Monitors ändert sich nicht. Kommt derselbe Monitor wieder (z. B. nach dem Ausschalten), zeigt er die Ansicht von vorher. Ist gar kein Monitor mehr da, läuft alles weiter. Ereignis `output.changed` für Skripte und Leisten.

## 7c. Dux Shell als Oberfläche (gelesen 23.11.2026)

Pyro will in einem eigenen Repo die Dux Modular Shell (`github.com/duxlabs-dev/dux-shell`, MIT, Fork von DMS; Stand `ead2e74`) forken und für InfinityDesk umbauen. Gelesen, nichts ausgeführt. Aufbau: Oberfläche in Quickshell/QML (`quickshell/`), Hintergrunddienst `dms` in Go (`core/`).

**Wie sie den Compositor erkennt und anspricht** (`quickshell/Services/CompositorService.qml`):
- Erkennung über den Prozessnamen, dem der Wayland-Socket gehört (`/proc/<pid>/comm`, also `infinitydesk`), sonst über Umgebungsvariablen (`NIRI_SOCKET`, `XDG_CURRENT_DESKTOP` …). Im Fork: `infinitydesk` in `_compositorNameFromComm` und `_applyCompositor` eintragen.
- Je Compositor ein eigener Dienst: `NiriService.qml` (2036 Zeilen), `HyprlandService.qml` (1129), `MangoService.qml` (844), `LabwcService.qml` (15, kann nur abmelden). Ein `InfinityDeskService.qml` wäre das neue Stück; er spricht über `infinitydesk msg events` und `msg eval`.
- Unbekannte Compositors laufen schon: Leiste, Benachrichtigungen, Launcher usw. gehen über Standard-Protokolle. Was fehlt, sind Arbeitsflächen (`hasWorkspaceIpc` nur für bekannte), Übersicht, Fensterregeln, Fenster-Screenshot (nur Hyprland/Mango/niri, über deren eigene Befehle) und die Tastenkürzel-Anzeige (liest die Config des Compositors).
- Was NiriService aus niris Ereignisstrom nutzt: Fenster geöffnet/geändert/geschlossen/Fokus/Dringlichkeit/Lage, Arbeitsflächen, Monitore, Übersicht auf/zu, Tastaturbelegung geändert/gewechselt, Config geladen, Screenshot gemacht, Bildschirm-Teilen gestartet/gestoppt. Befehle: Übersicht an/aus/zu, Monitore aus/an, Fokus links/rechts.
- Arbeitsflächen gibt es bei uns nicht. Im Fork die Arbeitsflächen-Anzeige ersetzen (z. B. Cluster oder ein Knopf für die Übersicht) oder ausblenden.

**Was InfinityDesk dafür anbieten muss.** Haben wir: layer-shell (Leiste, Menüs, Benachrichtigungen; Quickshell nutzt sie überall), viewporter, dmabuf, fractional-scale, Ereignisse und Befehle über `infinitydesk msg`. Fehlt (deckt sich mit Roadmap 9; in Klammern, welcher DMS-Teil es braucht):
- `ext-session-lock` (Sperrbildschirm, `WlSessionLock`)
- `ext-idle-notify` und `idle-inhibit` (Leerlauf, `IdleMonitor`/`IdleInhibitor`)
- `wlr-foreign-toplevel-management` (Fensterliste, Taskleiste, Dock; `ToplevelManager`, 39 Stellen)
- `ext-data-control` (Zwischenablage-Verlauf, im Go-Teil), ✅ `virtual-keyboard` (Einfügen per Tastendruck aus dem Verlauf; 9.12.2026, ohne Bildschirm und mit wtype genestet getestet: eigene Belegung des Programms gilt für seine Tasten, die echte Tastatur bekommt danach wieder die aus der Config; Tastenkürzel gehen auch getippt; nicht in der Sandbox)
- `wlr-screencopy` (Screenshots, Bereichsauswahl, Vorschau; Go-Teil und `ScreencopyView`)
- `wlr-gamma-control` (Nachtlicht) — **neu**, stand noch nicht auf Roadmap 9
- `wlr-output-management` und `wlr-output-power-management` (Monitor-Einstellungen, Monitore aus)
- ✅ `keyboard-shortcuts-inhibit` (`ShortcutInhibitor`; 9.12.2026, ohne Bildschirm getestet: jedes Programm bekommt es, solange es die Tastatur hat, Programme in einer Sandbox erst nach Mod+Escape; Mod+Escape holt die Kürzel zurück, wie niri), ✅ `cursor-shape` (9.12.2026, kitty genestet geprüft), `color-management` erst mit HDR (9.12.2026): damit sagen Programme (mpv, Browser, Spiele über Proton, neuere GTK/Qt), dass ihr Bild HDR oder ein großer Farbraum ist. Ohne es zeichnen sie wie bisher in sRGB, nichts geht kaputt. Nur anbieten ohne echte Farbumrechnung wäre falsch (HDR-Bilder sähen falsch aus); richtig heißt Umrechnung im Shader und HDR-Ausgabe an den Monitor, ein eigenes großes Vorhaben (Smithay hat nichts dafür, niri auch nicht, Hyprland schon). Braucht einen HDR-Monitor zum Testen
- ✅ Fokus-Weitergabe an Ebenen mit Tastatur (`WlrKeyboardFocus`, 68 Stellen): exklusiv und auf Abruf (9.12.2026 mit niri verglichen, ohne Bildschirm getestet). Exklusiv behält die Tastatur, bis es zugeht; auf Abruf bekommt sie beim Erscheinen und beim Klick darauf (wie niri und Hyprland), ein Klick woanders oder ein Fensterwechsel nimmt sie weg. Dabei behoben: Versteckt sich ein Menü (leerer Puffer), bekam es sofort eine neue Größe statt erst nach seinem Neustart; beim Wiederzeigen brach das Programm mit einem Protokollfehler ab

**Was in `infinitydesk msg` fehlte** (9.12.2026 geprüft und ergänzt: Tastaturbelegung `desk.keyboard_layouts`/`set_keyboard_layout` + Ereignis `keyboard.layout`, Dringlichkeit `urgent`/`window.urgent`; schon da waren Übersicht `view.overview`/`desk.overview`, Monitore `output.changed`, Config `config.reloaded`, Monitore aus `desk.screens_off`, Abmelden `desk.quit`): Übersicht auf/zu als Ereignis und Befehl, Monitore als Ereignis (mit Roadmap 8), Tastaturbelegung als Ereignis und Wechsel, Dringlichkeit von Fenstern, Config neu geladen, Monitore aus/an, Abmelden.

**Vorgehen, wenn es dran ist:** Protokolle in der Reihenfolge Sperre → Leerlauf → Fensterliste → Zwischenablage → Screenshots → Nachtlicht → Monitore bauen, dabei jeweils mit dem passenden DMS-Teil prüfen (wenn möglich auch headless mit einem kleinen Test-Client). Den Fork selbst schreibt Pyro (eigenes Repo).

## 8. Offene Fragen

- Bedienung des Ganzen (Punkt 6)
- ✅ **Cluster, die beim Größe-Ändern auseinanderfallen** (gefunden mit dem Zufallstest, 22.11.2026): Beispiel links ein Fenster über die volle Höhe, rechts daneben unten bündig ein halbhohes. Macht man das linke an seiner Unterkante halb so hoch, berührten sich die beiden nur noch an einer Ecke. **Pyro (22.11.2026): zur anderen Seite schrumpfen.** Das Fenster ändert seine Größe dann an der anderen Kante (Oberkante kommt runter, Zeiger und Kante laufen gegeneinander), die blauen Kanten zeigen das schon beim Darüberfahren. Nur wenn die gegriffene Kante ginge, der Cluster dabei aber zerfiele; geht die gegriffene aus anderen Gründen nicht, passiert wie bisher nichts. Hilft auch die andere Kante nicht (Nachbar oben auf der einen, unten auf der anderen Seite), passiert nichts: ein Cluster hängt immer zusammen (Zufallstest, max. 3 Fenster: ca. 1 % der Schritte). **Gebaut 23.11.2026 (Pyro 22.11.2026, nachdem es ihn gestört hat: ganz breites Fenster, Nachbar oben links und unten rechts, waagrecht nicht mehr schmaler zu machen): der Nachbar, der sonst nur an der Ecke hinge, rückt mit (gleitet zur Seite und bleibt angedockt), wenn dort Platz ist.** Erst werden die gegriffene und die andere Kante ohne Mitrücken probiert, dann beide mit; mit rückt alles, was sonst vom gezogenen Fenster abgetrennt wäre, um dieselbe Strecke wie dessen Kante, nur wenn danach nichts überlappt und alles zusammenhängt. Unterwegs beim Ziehen darf ein wachsendes Fenster seinen neuen Nachbarn erst am Ende erreichen. Überlappungen sind seit `0df532b` gesperrt.
- ✅ **Größe ändern: die Zugrichtung entscheidet** (Pyros Video 22.11.2026: „manchmal passiert gar nichts“, das mittlere Fenster ging gar nicht). Ursachen: Mod+Rechtsziehen nimmt immer eine Ecke, und ging eine der beiden Achsen nicht, passierte gar nichts (im Video alle 4 Ecken gesperrt, 3 von 4 Kanten einzeln möglich). An einer Naht griff man immer das obenliegende Fenster, und dessen Kante kann nur in eine Richtung (zur anderen Größe); die andere Richtung tat nichts. Pyros Wahl: (1) an einer Ecke geht, was geht (beide Achsen, sonst die, in die man mehr zieht, sonst die andere); (2) entschieden wird bei der ersten Bewegung (6 px): das erste der gegriffenen Fenster (zwischen zwei Fenstern beide), das sich in Zugrichtung ändern kann; (3) geht nichts, ruckt das Fenster 16 px in Zugrichtung und gleitet zurück, der Zeiger zeigt „verboten“ bis zum Loslassen. Beim Darüberfahren leuchten die Kanten des ersten Fensters, das sich überhaupt ändern kann. Mod+Rechtsziehen (Pyros zweites Video, 22.11.2026: unten gegriffen und nach oben gezogen ging nicht): egal wo im Fenster gegriffen, alle vier Ecken sind Kandidaten (die nächste zuerst), die Zugrichtung wählt; nach oben ziehen lässt das Fenster oben wachsen oder, wenn es schon ganz hoch ist, unten schrumpfen. Erst werden bei allen Kandidaten beide Achsen probiert, dann je eine.
- ✅ Mehrere Monitore (Pyro, 22.11.2026): **ein gemeinsamer Canvas, jeder Monitor hat seine eigene Ansicht**, schwenkt und zoomt für sich; Fenster zieht man von einem Monitor auf den anderen. Verworfen: alle Monitore als ein großer Bildschirm (schwenken gemeinsam), je Monitor ein eigener Canvas. Gebaut wird es, wenn ein zweiter Bildschirm zum Testen da ist (bei Pyro ist nur einer angeschlossen).
- ✅ **Fokus nach dem Schließen** (Pyro, 9.12.2026: Nachbar im Cluster): Schließt man das aktive Fenster, bekommt das daran angedockte Fenster die Tastatur, dessen Mitte am nächsten liegt; die Ansicht bleibt ruhig. Ohne Nachbarn das zuletzt benutzte (die Ansicht schwenkt hin), sonst keins. Verworfen: immer das zuletzt benutzte, nur wenn sichtbar, keins (vorher so).
- ✅ Neue Fenster (eingebaut): zuerst füllen sie freie Plätze der letzten Vorlage (Mod+R). Sonst docken sie am **aktiven Fenster** an: rechts daneben (Oberkanten bündig), sonst darunter (linke Kanten bündig), links, oben. Seiten, die auf dem Bildschirm liegen, kommen zuerst; ist nirgends auf dem Bildschirm Platz, dockt es trotzdem an der ersten freien Seite an und die **Ansicht rückt gerade so weit mit**, dass es ganz zu sehen ist. Ist kein Fenster aktiv (vorher auf leere Fläche geklickt), kommt es in die linke Bildschirmhälfte (seit 21.11.2026, vorher frei in der Mitte). Neue Fenster sind halb so breit und so hoch wie der Bildschirm (mit Lücken), zwei neue Fenster füllen ihn also genau. Dialoge erscheinen immer frei in der Mitte und wählen ihre Größe selbst. Ein Launcher (fuzzel) ändert das aktive Fenster nicht. 💬 Feinabstimmung beim Ausprobieren.
