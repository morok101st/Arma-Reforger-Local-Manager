// Assistent zum Export der Spiel-Logs als ZIP. Nichts wird gesendet, die Datei bleibt beim Nutzer.
import { api, type LogPreview, type LogRedaction, type LogSession } from "./api";
import { element, open } from "./dialogs";

const MAX_COMMENT = 2000;

const STEP_TITLES = ["Spielsitzung wählen", "Datenschutz", "Kommentar", "Zusammenfassung"];

export function size(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} Byte`;
  }
  if (bytes < 1024 * 1024) {
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1).replace(".", ",")} MB`;
}

function places(count: number): string {
  return count === 1 ? "1 Stelle" : `${count} Stellen`;
}

interface Choice {
  key: keyof LogRedaction;
  title: string;
  text: string;
}

const CHOICES: Choice[] = [
  { key: "userName", title: "Windows-Benutzername", text: "steckt in Dateipfaden, zum Beispiel C:\\Users\\…" },
  { key: "computerName", title: "Computername", text: "Name deines Rechners im Netzwerk" },
  { key: "serverAddress", title: "Adresse deiner eingetragenen Server", text: "Name oder IP der Spielserver in dieser App" },
  { key: "ipAddress", title: "Weitere IP-Adressen", text: "zum Beispiel Verbindungspartner. Versionsnummern und lokale Adressen bleiben." },
];

/** Öffnet den Assistenten. Läuft, bis der Nutzer ihn schließt oder die ZIP gespeichert hat. */
export async function logExportWizard(gameRunning: boolean): Promise<void> {
  const sessions = await api.logSessions();

  return new Promise((resolve) => {
    const selected = new Set<string>(sessions.slice(0, 1).map((session) => session.id));
    const redaction: LogRedaction = { userName: true, computerName: true, serverAddress: true, ipAddress: true };
    let comment = "";
    let step = 0;
    let saved: string | null = null;
    let saving = false;
    let preview: LogPreview | null = null;
    let problem = "";

    const body = element("div", { className: "wizard-body" });
    const stepLabel = element("p", { className: "wizard-step" });
    const back = element("button", { type: "button", textContent: "Zurück", className: "left" });
    const cancel = element("button", { type: "button", textContent: "Abbrechen" });
    const next = element("button", { type: "button", className: "accent" });
    const dialog = element(
      "div",
      { className: "dialog wide wizard", role: "dialog", ariaLabel: "Spiel-Logs exportieren" },
      element("h2", { textContent: "Spiel-Logs exportieren" }),
      stepLabel,
      body,
      element("div", { className: "dialog-buttons" }, back, cancel, next),
    );

    const close = open(dialog, () => finish());
    function finish() {
      close();
      resolve();
    }

    const ids = () => sessions.filter((session) => selected.has(session.id)).map((session) => session.id);
    const text = (value: string, className = "hint") => element("p", { className, textContent: value });

    function checkbox(label: string, description: string, checked: boolean, onChange: (value: boolean) => void, extra?: Node) {
      const input = element("input", { type: "checkbox", checked });
      input.addEventListener("change", () => onChange(input.checked));
      return element(
        "label",
        { className: "check" },
        input,
        element("span", {}, element("span", { className: "check-title", textContent: label }), element("span", { className: "check-text", textContent: description }), ...(extra ? [extra] : [])),
      );
    }

    function renderSessions() {
      body.replaceChildren(
        text(
          "Eine Spielsitzung ist ein Start von Arma Reforger über diese App, beim Sync oder bei „Direkt beitreten“. Wähle, aus welchen die Logs in die ZIP kommen. Spiele, die du ohne diese App startest, sind nicht enthalten.",
        ),
      );
      if (sessions.length === 0) {
        body.append(text("Es gibt noch keine Spielsitzung. Starte das Spiel einmal über die App, dann sind hier Logs vorhanden.", "wizard-note"));
        return;
      }
      if (gameRunning) {
        body.append(text("Arma Reforger läuft gerade. Das Log der laufenden Sitzung ist vielleicht noch nicht vollständig, besser erst nach dem Beenden exportieren.", "wizard-note"));
      }
      const list = element("div", { className: "wizard-list" });
      sessions.forEach((session: LogSession, index) => {
        list.append(
          checkbox(
            index === 0 ? `${session.started} (neueste)` : session.started,
            `${session.files} ${session.files === 1 ? "Datei" : "Dateien"}, ${size(session.sizeBytes)}`,
            selected.has(session.id),
            (value) => {
              if (value) {
                selected.add(session.id);
              } else {
                selected.delete(session.id);
              }
              update();
            },
          ),
        );
      });
      body.append(list, text("Je mehr Sitzungen, desto größer die Datei. Eine ZIP über 25 MB wird nicht erstellt."));
    }

    /** Die Zahlen kommen aus einer Vorschau mit allen Ersetzungen, sie ändern sich beim Umschalten nicht. */
    function infoText(key: keyof LogRedaction): string {
      const count = preview ? places(preview.counts[key]) : "…";
      return redaction[key] ? `wird ersetzt: ${count}` : `bleibt lesbar: ${count}`;
    }

    function renderPrivacy() {
      const shown = element("div", { className: "wizard-list" });
      for (const choice of CHOICES) {
        const info = element("span", { className: "check-count", textContent: infoText(choice.key) });
        shown.append(
          checkbox(
            `${choice.title} ersetzen`,
            choice.text,
            redaction[choice.key],
            (value) => {
              redaction[choice.key] = value;
              info.textContent = infoText(choice.key);
            },
            info,
          ),
        );
      }
      body.replaceChildren(
        text("Welche persönlichen Angaben sollen in den Logs unkenntlich gemacht werden? Sie werden durch Platzhalter wie <BENUTZER> oder <IP> ersetzt."),
        shown,
        text("Immer ausgeschlossen: die Passwortdatei und alle Dateien, die keine Textlogs sind. Die Logs enthalten außerdem Angaben zu deiner Hardware, zum Beispiel Prozessor und Grafikkarte, das hilft bei der Fehlersuche.", "wizard-note"),
      );
    }

    function renderComment() {
      const area = element("textarea", { className: "wizard-comment", maxLength: MAX_COMMENT, rows: 6, spellcheck: true, value: comment });
      const counter = element("p", { className: "hint wizard-counter", textContent: `${comment.length} / ${MAX_COMMENT}` });
      area.addEventListener("input", () => {
        comment = area.value;
        counter.textContent = `${comment.length} / ${MAX_COMMENT}`;
      });
      body.replaceChildren(
        text("Beschreibe kurz, was passiert ist, zum Beispiel „Das Spiel stürzt beim Beitritt ab“. Das ist freiwillig. Der Text liegt als kommentar.txt in der ZIP."),
        area,
        counter,
        text("Bitte schreibe keine Passwörter oder persönlichen Daten hinein.", "wizard-note"),
      );
      area.focus();
    }

    function renderSummary() {
      if (saved) {
        body.replaceChildren(
          element("p", { className: "wizard-done" }, element("span", { className: "gold", textContent: "✓ " }), "Gespeichert"),
          text(saved, "wizard-path"),
          text("Sieh dir die ZIP vor dem Weitergeben an, zum Beispiel ob dein Kommentar und die Logs so passen. Gesendet wurde nichts, du gibst die Datei selbst weiter."),
        );
        return;
      }
      const chosen = sessions.filter((session) => selected.has(session.id));
      const active = CHOICES.filter((choice) => redaction[choice.key]).map((choice) => choice.title);
      const row = (label: string, value: string) => element("div", { className: "summary-row" }, element("span", { className: "muted", textContent: label }), element("span", { textContent: value }));
      body.replaceChildren(
        text("Das kommt in die ZIP:"),
        element(
          "div",
          { className: "summary-list" },
          row("Spielsitzungen", chosen.map((session) => session.started).join(", ")),
          row("Dateien", preview ? `${preview.files} Textlogs, ${size(preview.sizeBytes)} vor dem Packen` : "…"),
          row("Ersetzt", active.length > 0 ? active.join(", ") : "nichts, die Logs bleiben unverändert"),
          row("Kommentar", comment.trim() ? "ja (kommentar.txt)" : "kein"),
        ),
        text("Außerdem eine info.txt mit der App-Version und der Windows-Version. Die Passwortdatei ist nie dabei.", "wizard-note"),
      );
      if (problem) {
        body.append(text(problem, "field-error"));
      }
    }

    /** Vorschau mit allen Ersetzungen, nur für die Zahlen und die Größe. */
    async function refreshPreview() {
      try {
        preview = await api.logExportPreview(ids(), { userName: true, computerName: true, serverAddress: true, ipAddress: true });
        problem = "";
      } catch (error) {
        preview = null;
        problem = String(error);
      }
      render();
    }

    function nextEnabled(): boolean {
      return !saving && (step !== 0 || selected.size > 0 || sessions.length === 0);
    }

    function update() {
      next.disabled = !nextEnabled();
    }

    function render() {
      const finished = saved !== null;
      stepLabel.textContent = finished ? "Fertig" : `Schritt ${step + 1} von ${STEP_TITLES.length}: ${STEP_TITLES[step]}`;
      [renderSessions, renderPrivacy, renderComment, renderSummary][step]();
      back.hidden = step === 0 || finished;
      cancel.hidden = finished;
      cancel.disabled = saving;
      back.disabled = saving;
      next.textContent = finished || sessions.length === 0 ? "Schließen" : step === STEP_TITLES.length - 1 ? "Als ZIP speichern …" : "Weiter";
      update();
    }

    async function go(delta: number) {
      step += delta;
      render();
      if (delta > 0 && step === 1) {
        await refreshPreview();
      }
    }

    async function save() {
      saving = true;
      problem = "";
      render();
      try {
        const result = await api.logExportSave(ids(), redaction, comment);
        if (result) {
          saved = result.path;
        }
      } catch (error) {
        problem = String(error);
      } finally {
        saving = false;
        render();
      }
    }

    cancel.addEventListener("click", finish);
    back.addEventListener("click", () => void go(-1));
    next.addEventListener("click", () => {
      if (saved !== null || sessions.length === 0) {
        finish();
      } else if (step === STEP_TITLES.length - 1) {
        void save();
      } else {
        void go(1);
      }
    });

    render();
    next.focus();
  });
}
