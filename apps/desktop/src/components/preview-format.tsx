/** Small, bounded readers for Savant's extracted text. Never interpret file text as HTML. */
export function extension(path: string): string {
  return path.split("/").pop()?.split(".").pop()?.toLowerCase() ?? "";
}

export function previewKind(path: string): "pdf" | "sheet" | "slides" | "code" | "calendar" | "image" | "video" | "text" {
  const ext = extension(path);
  if (ext === "pdf") return "pdf";
  if (/^(csv|tsv|xlsx|xls|xlsb|xlsm|xltx|xltm|ods|numbers)$/.test(ext)) return "sheet";
  if (/^(pptx|pptm|ppsx|ppsm|potx|potm|ppt|odp|key)$/.test(ext)) return "slides";
  if (/^(ics|ical)$/.test(ext)) return "calendar";
  if (/^(png|jpg|jpeg|gif|webp|avif|bmp|ico|heic|heif|tiff?|svg)$/.test(ext)) return "image";
  if (/^(mp4|mov|m4v|webm|ogg|avi|mkv)$/.test(ext)) return "video";
  if (/^(rs|tsx?|jsx?|mjs|cjs|py|rb|go|java|kt|swift|c|h|cpp|hpp|cs|php|sh|zsh|bash|ps1|sql|css|scss|json|ya?ml|toml|xml|html|vue|svelte)$/.test(ext)) return "code";
  return "text";
}

/** CSV quoting includes escaped quotes and embedded newlines. Stop after the requested rows. */
export function delimitedRows(text: string, delimiter: string, limit = 200): string[][] {
  const rows: string[][] = [];
  let row: string[] = [], cell = "", quoted = false;
  text = text.replace(/^\uFEFF/, "");
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"' && (quoted || cell === "")) {
      if (quoted && text[i + 1] === '"') { cell += '"'; i++; }
      else quoted = !quoted;
    } else if (!quoted && (c === delimiter || c === "\n" || c === "\r")) {
      row.push(cell); cell = "";
      if (c !== delimiter) {
        rows.push(row); row = [];
        if (rows.length >= limit) return rows;
        if (c === "\r" && text[i + 1] === "\n") i++;
      }
    } else cell += c;
  }
  if (cell || row.length) rows.push([...row, cell]);
  return rows;
}

export function extractedSections(text: string, kind: "sheet" | "slides"): { name: string; text: string }[] {
  const pattern = kind === "sheet" ? /^\[Sheet: (.*)\]$/ : /^\[(Slide(?: \d+)?)\]$/;
  const sections: { name: string; text: string }[] = [];
  for (const line of text.split("\n")) {
    const match = line.match(pattern);
    if (match) sections.push({ name: match[1], text: "" });
    else {
      if (!sections.length) sections.push({ name: kind === "sheet" ? "Sheet" : "Slides", text: "" });
      sections[sections.length - 1].text += `${line}\n`;
    }
  }
  return sections.filter((section) => section.text.trim() || section.name !== "Slides");
}

export interface CalendarEvent { [field: string]: string[] }
export function calendarEvents(text: string): CalendarEvent[] {
  const events: CalendarEvent[] = [];
  let event: CalendarEvent | null = null, nested = 0;
  for (const line of text.replace(/\r?\n[ \t]/g, "").split(/\r?\n/)) {
    if (line.toUpperCase() === "BEGIN:VEVENT") { event = {}; nested = 0; }
    else if (line.toUpperCase() === "END:VEVENT") { if (event) events.push(event); event = null; }
    else if (event) {
      if (/^BEGIN:/i.test(line)) { nested++; continue; }
      if (/^END:/i.test(line)) { nested--; continue; }
      if (nested) continue;
      const colon = line.indexOf(":");
      if (colon < 0) continue;
      const [name, ...params] = line.slice(0, colon).split(";");
      let value = line.slice(colon + 1).replace(/\\([nN,;\\])/g, (_, c: string) => /n/i.test(c) ? "\n" : c);
      if (/^DT(START|END)$/i.test(name)) {
        const zone = params.find((p) => p.startsWith("TZID="))?.slice(5);
        value = value.replace(/^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})(Z)?)?$/, (_, y, m, d, h, min, _sec, utc) =>
          `${y}-${m}-${d}${h ? ` ${h}:${min}${utc ? " UTC" : zone ? ` (${zone})` : " (local time)"}` : " (all day)"}`);
      }
      (event[name.toUpperCase()] ??= []).push(value);
    }
  }
  return events;
}

export function validDestination(path: string, sources: string[], copying: boolean): boolean {
  return !sources.some((source) => path === source || path.startsWith(`${source}/`))
    && (copying || !sources.every((source) => source.slice(0, source.lastIndexOf("/")) === path));
}

/** Extra route data is kept on the route itself; no global draft or saved chat is overwritten. */
export function fileQuestionRoute(path: string) {
  return { name: "ask" as const, initialQuestion: `About ${path.split("/").pop()}: `, path };
}

export function fileQuestionFromRoute(route: { name: string }): { question: string; path: string; cursor: number } | null {
  if (route.name !== "ask" || !("initialQuestion" in route) || typeof route.initialQuestion !== "string"
    || !("path" in route) || typeof route.path !== "string" || !route.path.startsWith("/")) return null;
  return { question: `${route.initialQuestion}\n\nFile in Savant: ${JSON.stringify(route.path)}`, path: route.path, cursor: route.initialQuestion.length };
}
