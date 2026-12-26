import { Fragment, useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import { api, errorText } from "@/lib/api";
import { title } from "@/lib/display";

interface Props {
  text: string;
  onOpen: (path: string) => void;
  onError: (message: string) => void;
}

/** Only explicit web links leave the app. Model output never becomes HTML or an image request. */
export function isWebLink(url: string): boolean {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" || parsed.protocol === "http:";
  } catch {
    return false;
  }
}

function CodeBlock({ language, text, onError }: { language: string; text: string; onError: Props["onError"] }) {
  const [copied, setCopied] = useState<string | null>(null);
  return (
    <div className="my-3 overflow-hidden rounded-lg border border-line bg-void">
      <div className="flex items-center justify-between border-b border-line px-3 py-1.5 text-[12px] text-ink-3">
        <span>{language || "Code"}</span>
        <button
          type="button"
          className="flex items-center gap-1 hover:text-ink"
          onClick={() =>
            void api
              .copyText(text)
              .then(() => setCopied(text))
              .catch((e) => onError(errorText(e)))
          }
        >
          {copied === text ? <Check className="size-3.5" /> : <Copy className="size-3.5" />} {copied === text ? "Copied" : "Copy code"}
        </button>
      </div>
      <pre className="overflow-x-auto p-3 text-[13px] leading-relaxed">
        <code>{text}</code>
      </pre>
    </div>
  );
}

/** Split table cells without breaking escaped pipes or pipes inside inline code. */
export function tableCells(line: string): string[] {
  const value = line
    .trim()
    .replace(/^\|/, "")
    .replace(/(?<!\\)\|$/, "");
  const cells: string[] = [];
  let cell = "",
    code = false;
  for (let i = 0; i < value.length; i++) {
    const char = value[i];
    if (char === "\\" && value[i + 1] === "|") {
      cell += "|";
      i++;
    } else if (char === "`") {
      code = !code;
      cell += char;
    } else if (char === "|" && !code) {
      cells.push(cell.trim());
      cell = "";
    } else cell += char;
  }
  cells.push(cell.trim());
  return cells;
}

const listItem = /^(\s*)([-+*•]|\d+[.)])\s+(.*)$/;
const fence = /^\s{0,3}(`{3,}|~{3,})\s*([^\s]*)[^\n]*$/;
const rule = /^\s{0,3}(?:\*\s*){3,}$|^\s{0,3}(?:-\s*){3,}$|^\s{0,3}(?:_\s*){3,}$/;
const divider = (line: string) => line.includes("-") && tableCells(line).every((cell) => /^:?-{3,}:?$/.test(cell));

/** A deliberately small, inert Markdown renderer. Unclosed delimiters remain readable as text. */
export function ChatMarkdown({ text, onOpen, onError }: Props) {
  const inline = (value: string, depth = 0): ReactNode => {
    if (depth > 12) return value;
    const pattern =
      /\\([\\`*_[\]{}()#+.!>|~-])|(`+)([\s\S]*?)\2|\[([^\]\n]+)\]\(([^\s]+?)(?:\s+"[^"]*")?\)|\*\*\*([^*]+)\*\*\*|\*\*([\s\S]+?)\*\*|__([\s\S]+?)__|\*([^*\n]+)\*|(?<!\w)_([^_\n]+)_(?!\w)/g;
    const out: ReactNode[] = [];
    let from = 0;
    for (const match of value.matchAll(pattern)) {
      const at = match.index!;
      out.push(value.slice(from, at));
      let node: ReactNode;
      if (match[1]) node = match[1];
      else if (match[2]) {
        const code = match[3];
        node =
          code.startsWith("/") && !code.startsWith("//") ? (
            <button
              type="button"
              title={code}
              onClick={() => onOpen(code)}
              className="rounded bg-data/8 px-1 text-[0.92em] text-data hover:underline"
            >
              {title(code)}
            </button>
          ) : (
            <code className="rounded bg-fill-strong px-1 font-mono text-[0.88em]">{code}</code>
          );
      } else if (match[4]) {
        const url = match[5];
        node = isWebLink(url) ? (
          <button
            type="button"
            title={url}
            className="text-data underline decoration-data/40 underline-offset-2 hover:decoration-data"
            onClick={() => void api.openLink(url).catch((e) => onError(errorText(e)))}
          >
            {inline(match[4], depth + 1)}
          </button>
        ) : (
          match[4]
        );
      } else if (match[6])
        node = (
          <strong>
            <em>{inline(match[6], depth + 1)}</em>
          </strong>
        );
      else if (match[7] || match[8]) node = <strong>{inline(match[7] || match[8], depth + 1)}</strong>;
      else node = <em>{inline(match[9] || match[10], depth + 1)}</em>;
      out.push(<Fragment key={at}>{node}</Fragment>);
      from = at + match[0].length;
    }
    out.push(value.slice(from));
    return out;
  };

  const blocks = (lines: string[], depth = 0): ReactNode[] => {
    const result: ReactNode[] = [];
    const startsBlock = (i: number) =>
      !lines[i]?.trim() ||
      fence.test(lines[i]) ||
      /^#{1,6}\s/.test(lines[i]) ||
      rule.test(lines[i]) ||
      /^\s*>/.test(lines[i]) ||
      listItem.test(lines[i]) ||
      (lines[i].includes("|") && divider(lines[i + 1] ?? ""));
    for (let i = 0; i < lines.length;) {
      const line = lines[i];
      const key = i;
      if (!line.trim()) {
        i++;
        continue;
      }
      const start = fence.exec(line);
      if (start) {
        const body: string[] = [];
        i++;
        const close = new RegExp(`^\\s{0,3}${start[1][0]}{${start[1].length},}\\s*$`);
        while (i < lines.length && !close.test(lines[i])) body.push(lines[i++]);
        if (i < lines.length) i++;
        result.push(<CodeBlock key={key} language={start[2]} text={body.join("\n")} onError={onError} />);
        continue;
      }
      const heading = /^(#{1,6})\s+(.*?)(?:\s+#+)?$/.exec(line);
      if (heading) {
        const Tag = `h${heading[1].length}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
        result.push(
          <Tag key={key} className={heading[1].length < 3 ? "mt-5 mb-2 text-[20px] font-semibold" : "mt-4 mb-2 text-[16px] font-semibold"}>
            {inline(heading[2])}
          </Tag>,
        );
        i++;
        continue;
      }
      if (rule.test(line)) {
        result.push(<hr key={key} className="my-4 border-line" />);
        i++;
        continue;
      }
      if (/^\s*>/.test(line) && depth < 8) {
        const quote: string[] = [];
        while (i < lines.length && /^\s*>/.test(lines[i])) quote.push(lines[i++].replace(/^\s*>\s?/, ""));
        result.push(
          <blockquote key={key} className="my-3 border-l-2 border-line-strong pl-4 text-ink-2">
            {blocks(quote, depth + 1)}
          </blockquote>,
        );
        continue;
      }
      if (line.includes("|") && divider(lines[i + 1] ?? "")) {
        const headers = tableCells(line),
          alignment = tableCells(lines[i + 1]);
        const rows: string[][] = [];
        i += 2;
        while (i < lines.length && lines[i].trim() && lines[i].includes("|")) rows.push(tableCells(lines[i++]));
        const align = (col: number) => (alignment[col]?.endsWith(":") ? (alignment[col]?.startsWith(":") ? "center" : "right") : "left");
        result.push(
          <div key={key} className="my-3 overflow-x-auto rounded-lg border border-line">
            <table className="w-full border-collapse text-[14px]">
              <thead className="bg-fill">
                <tr>
                  {headers.map((header, col) => (
                    <th key={col} style={{ textAlign: align(col) }} className="border-b border-line px-3 py-2 font-semibold">
                      {inline(header)}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.map((row, index) => (
                  <tr key={index}>
                    {headers.map((_, col) => (
                      <td key={col} style={{ textAlign: align(col) }} className="border-b border-line px-3 py-2">
                        {inline(row[col] ?? "")}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>,
        );
        continue;
      }
      const first = listItem.exec(line);
      if (first) {
        const ordered = /^\d/.test(first[2]),
          indent = first[1].length;
        const items: ReactNode[] = [];
        while (i < lines.length) {
          const item = listItem.exec(lines[i]);
          if (!item || item[1].length !== indent || /^\d/.test(item[2]) !== ordered) break;
          const itemKey = i++;
          const nested: string[] = [];
          while (i < lines.length && lines[i].trim() && /^\s+/.test(lines[i]) && (lines[i].match(/^\s*/)?.[0].length ?? 0) > indent)
            nested.push(lines[i++].slice(indent + 2));
          items.push(
            <li key={itemKey}>
              {inline(item[3])}
              {nested.length > 0 && (depth < 1 ? blocks(nested, depth + 1) : <div className="whitespace-pre-wrap">{inline(nested.join("\n"))}</div>)}
            </li>,
          );
        }
        result.push(
          ordered ? (
            <ol key={key} start={parseInt(first[2], 10)} className="my-2 list-decimal space-y-1 pl-6">
              {items}
            </ol>
          ) : (
            <ul key={key} className="my-2 list-disc space-y-1 pl-5">
              {items}
            </ul>
          ),
        );
        continue;
      }
      const paragraph = [line];
      i++;
      while (i < lines.length && !startsBlock(i)) paragraph.push(lines[i++]);
      result.push(
        <p key={key} className="my-2 whitespace-pre-wrap">
          {inline(paragraph.join("\n"))}
        </p>,
      );
    }
    return result;
  };
  return (
    <div className="selectable min-w-0 break-words text-[15px] leading-relaxed text-ink">{blocks(text.replace(/\r\n?/g, "\n").split("\n"))}</div>
  );
}
