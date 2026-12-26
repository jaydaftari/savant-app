import type { Message, ToolStep } from "@/lib/chat-api";
import { fileType, parts, serviceInfo } from "@/lib/display";

/** Never infer that an entire service was searched from the vault selection alone. */
export function progressLine(steps: ToolStep[], writing: boolean): string {
  if (writing) return "Writing the answer…";
  const places = [...new Set(steps.flatMap((step) => {
    const path = step.path ?? step.label.match(/^(?:Opened|Looked in) (\/.*)$/)?.[1];
    const service = path && parts(path)[1];
    return service ? [serviceInfo(service).label] : [];
  }))];
  if (!places.length) return steps.length ? "Searching your drive…" : "Thinking…";
  const names = places.length > 2 ? `${places.slice(0, 2).join(", ")} and ${places.length - 2} more` : places.join(" and ");
  return `Searching ${names}…`;
}

/** Counts come from the saved tool output; truncated output is explicitly a lower bound. */
export function stepDetail(step: ToolStep): string {
  const label = step.label || step.name;
  if (step.error) return `${label}: could not complete this step`;
  if (!step.output) return label;
  const output = step.output;
  const partial = /Stopped early|search limit|more results not shown/.test(output);
  if (step.name === "grep") {
    const lines = output.match(/(?:^|\n)([\d,]+) (?:matches?|matching lines?) in ([\d,]+) files? \(searched /);
    const files = output.match(/(?:^|\n)([\d,]+) files? match \(([\d,]+) lines?; searched /);
    if (lines || files) return `${label}: ${partial ? "at least " : ""}${lines?.[1] ?? files![2]} matches in ${lines?.[2] ?? files![1]} files${partial ? " (search stopped early)" : ""}`;
    if (output.startsWith("No matches")) return `${label}: no matches`;
  }
  if (step.name === "find") {
    const count = output.split("\n").filter((line) => line.startsWith("/")).length;
    return `${label}: ${partial ? "at least " : ""}${count} ${count === 1 ? "item" : "items"}${partial ? " (more not shown)" : ""}`;
  }
  if (step.name === "tally") return `${label}: ${output.split("\n")[0]}`;
  return label;
}

/** A file request gets original cards; ordinary summaries keep their compact source list. */
export function originalSources(question: string, sources: string[]): string[] {
  if (!/\b(show|find|open|locate|where|download|give|get|pull)\b/i.test(question)) return [];
  return [...new Set(sources)].filter((path) => ["pdf", "image", "doc", "sheet", "slides", "note"].includes(fileType(path, "file") ?? "") && !/\/message\.md$/i.test(path));
}

export function savedSteps(message: Message): ToolStep[] {
  return message.parts.flatMap((part) => {
    if (part.type !== "tool") return [];
    const args = part.args && typeof part.args === "object" ? part.args as Record<string, unknown> : {};
    return [{ ...part, path: typeof args.path === "string" ? args.path : undefined }];
  });
}
