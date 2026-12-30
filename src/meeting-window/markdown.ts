import type { NoteBlock } from "@/bindings";

export type NoteKind = NoteBlock["kind"];
export interface TextBlock {
  kind: NoteKind;
  level: number;
  text: string;
}

export const MAX_LEVEL = 4;

/** Headings, lists and paragraphs; everything else stays plain text. */
export const parseMarkdown = (source: string): TextBlock[] =>
  source
    .split("\n")
    .filter((line) => line.trim())
    .map((line) => {
      const item = /^(\s*)[-*] (.*)/.exec(line);
      if (item)
        return {
          kind: "li",
          level: Math.min(MAX_LEVEL, item[1].length >> 1),
          text: item[2],
        };
      const heading = /^(##?)#* (.*)/.exec(line);
      if (heading)
        return {
          kind: heading[1].length === 1 ? "h1" : "h2",
          level: 0,
          text: heading[2],
        };
      return { kind: "p", level: 0, text: line };
    });

const PREFIX: Record<NoteKind, string> = {
  h1: "# ",
  h2: "## ",
  li: "- ",
  p: "",
};

/** Sections are separated by an empty line, list items are not. */
export const toMarkdown = (blocks: TextBlock[]): string => {
  let before: NoteKind | null = null;
  return blocks
    .filter((block) => block.text.trim())
    .map(({ kind, level, text }) => {
      const gap = before && !(kind === "li" && before === "li") ? "\n" : "";
      before = kind;
      return (
        gap + (kind === "li" ? "  ".repeat(level) : "") + PREFIX[kind] + text
      );
    })
    .join("\n");
};

/** Odd parts are bold. */
export const boldParts = (text: string): string[] => text.split("**");
