// Notes editor. The document is a flat list of blocks:
// <div data-t="p|h1|h2|li" data-l="level" data-ai>. Lists are blocks with a
// level, so Enter, Tab and Backspace only change attributes. data-ai marks a
// line the model wrote; the first edit makes the line the owner's own.
import type { NoteBlock } from "@/bindings";
import {
  boldParts,
  MAX_LEVEL,
  parseMarkdown,
  toMarkdown,
  type NoteKind,
} from "./markdown";
import { pairLines, sameBlock } from "./merge";

type Block = HTMLElement;
interface Point {
  block: Block;
  offset: number;
}
interface Range2 {
  start: Point;
  end: Point;
  flat: boolean;
}
interface Shot {
  html: string;
  at: [number, number, number, number] | null;
}

const HISTORY = 200;
/** Typing within this pause is one step of undo. */
const JOIN_MS = 900;
const MARKS: Record<string, NoteKind> = {
  "#": "h1",
  "##": "h2",
  "-": "li",
  "*": "li",
};

const makeBlock = (kind: NoteKind = "p", level = 0, ai = false): Block => {
  const block = document.createElement("div");
  block.dataset.t = kind;
  if (kind === "li") block.dataset.l = String(level);
  if (ai) block.dataset.ai = "";
  return block;
};

/** **bold** only; everything else stays text, never HTML. */
const fillInline = (block: Block, text: string): Block => {
  block.replaceChildren(
    ...boldParts(text)
      .map((part, i) => {
        if (i % 2 === 0) return part;
        const bold = document.createElement("b");
        bold.textContent = part;
        return bold;
      })
      .filter((part) => typeof part !== "string" || part !== ""),
  );
  if (!block.textContent) block.replaceChildren(document.createElement("br"));
  return block;
};

const inlineOf = (block: Node): string =>
  [...block.childNodes]
    .map((node) =>
      /^(B|STRONG)$/.test(node.nodeName) && node.textContent?.trim()
        ? `**${node.textContent}**`
        : (node.textContent ?? ""),
    )
    .join("");

const textOf = (block: Block): string => block.textContent ?? "";
const isList = (block: Element | null | undefined): block is Block =>
  (block as Block | null | undefined)?.dataset.t === "li";
const levelOf = (block: Block): number => Number(block.dataset.l) || 0;
const own = (block: Block) => {
  delete block.dataset.ai;
};
const setKind = (block: Block, kind: NoteKind, level = 0) => {
  block.dataset.t = kind;
  if (kind === "li") block.dataset.l = String(level);
  else delete block.dataset.l;
};
const fix = (block: Block) => {
  if (!block.textContent && !block.querySelector("br"))
    block.replaceChildren(document.createElement("br"));
};

export interface NotesEditor {
  /** Remembers the present state for undo. */
  record: (kind?: string) => void;
  undo: () => void;
  /** Another document: nothing of the last one stays, undo neither. */
  set: (blocks: NoteBlock[]) => void;
  /**
   * The same document as it has become elsewhere. Only the lines that differ
   * are touched, and the caret stays where it is in the text.
   */
  update: (blocks: NoteBlock[], undoable: boolean) => void;
  /** An input method is in the middle of a word; the text must wait. */
  composing: () => boolean;
  /** Adds text of the model at the end. */
  append: (markdown: string) => void;
  dropModel: () => void;
  hasModel: () => boolean;
  /** Shows the whole text the model has written so far, under the notes. */
  stream: (markdown: string, done: boolean) => void;
  blocks: () => NoteBlock[];
  markdown: () => string;
  setEditable: (on: boolean) => void;
  focus: () => void;
  destroy: () => void;
}

/** Where a caret goes when the text around it is replaced. */
const shifted = (offset: number, before: string, after: string): number => {
  let start = 0;
  while (start < before.length && before[start] === after[start]) start++;
  if (offset <= start) return offset;
  return Math.max(start, after.length - (before.length - offset));
};

export const createEditor = (
  root: HTMLElement,
  onChange: () => void,
): NotesEditor => {
  const past: Shot[] = [];
  const future: Shot[] = [];
  let lastKind = "";
  let lastTime = 0;
  let isComposing = false;
  const listeners = new AbortController();
  const { signal } = listeners;

  const children = () => [...root.children] as Block[];
  const blockOf = (node: Node | null): Block | null => {
    while (node && node.parentNode !== root) node = node.parentNode;
    return node as Block | null;
  };

  // Selection as block and character offset: survives any change of the DOM.
  const point = (node: Node, offset: number): Point | null => {
    if (node === root) {
      const all = children();
      const block = all[Math.min(offset, all.length - 1)];
      return (
        block && {
          block,
          offset: offset >= all.length ? textOf(block).length : 0,
        }
      );
    }
    const block = blockOf(node);
    if (!block) return null;
    const range = document.createRange();
    range.setStart(block, 0);
    range.setEnd(node, offset);
    return { block, offset: range.toString().length };
  };

  const selection = (): Range2 | null => {
    const native = window.getSelection();
    if (!native?.rangeCount || !root.contains(native.anchorNode)) return null;
    const range = native.getRangeAt(0);
    const start = point(range.startContainer, range.startOffset);
    let end = point(range.endContainer, range.endOffset);
    if (!start || !end) return null;
    // A triple click ends at the start of the next block, which is not selected.
    if (end.block !== start.block && end.offset === 0 && !range.collapsed) {
      const block = end.block.previousElementSibling as Block;
      end = { block, offset: textOf(block).length };
    }
    return {
      start,
      end,
      flat: start.block === end.block && start.offset === end.offset,
    };
  };

  const place = (block: Block, offset: number): [Node, number] => {
    const walk = document.createTreeWalker(block, NodeFilter.SHOW_TEXT);
    let last: Text | null = null;
    while (walk.nextNode()) {
      last = walk.currentNode as Text;
      if (offset <= last.length) return [last, offset];
      offset -= last.length;
    }
    return last ? [last, last.length] : [block, 0];
  };
  const select = (start: Point, end: Point = start) =>
    window
      .getSelection()
      ?.setBaseAndExtent(
        ...place(start.block, start.offset),
        ...place(end.block, end.offset),
      );
  const indexOf = (block: Block) => children().indexOf(block);
  const covered = (at: Range2) =>
    children().slice(indexOf(at.start.block), indexOf(at.end.block) + 1);

  const shot = (): Shot => {
    const at = selection();
    return {
      html: root.innerHTML,
      at: at && [
        indexOf(at.start.block),
        at.start.offset,
        indexOf(at.end.block),
        at.end.offset,
      ],
    };
  };
  const record = (kind = "") => {
    const now = Date.now();
    const joins = kind && kind === lastKind && now - lastTime < JOIN_MS;
    lastKind = kind;
    lastTime = now;
    future.length = 0;
    if (joins) return;
    past.push(shot());
    if (past.length > HISTORY) past.shift();
  };

  const refresh = () => {
    if (!root.children.length) root.append(fillInline(makeBlock(), ""));
    const first = root.firstElementChild as Block;
    root.classList.toggle(
      "blank",
      root.children.length === 1 && first.dataset.t === "p" && !textOf(root),
    );
  };
  const changed = () => {
    refresh();
    onChange();
  };

  const travel = (from: Shot[], to: Shot[]) => {
    const step = from.pop();
    if (!step) return;
    to.push(shot());
    // The editor's own earlier DOM, in which all text was escaped.
    root.innerHTML = step.html;
    lastKind = "";
    if (step.at && root.contains(document.activeElement)) {
      const all = children();
      select(
        { block: all[step.at[0]], offset: step.at[1] },
        { block: all[step.at[2]], offset: step.at[3] },
      );
    }
    changed();
  };

  const merge = (first: Block, second: Block) => {
    const offset = textOf(first).length;
    first.querySelector("br")?.remove();
    second.querySelector("br")?.remove();
    first.append(...second.childNodes);
    second.remove();
    first.normalize();
    fix(first);
    own(first);
    select({ block: first, offset });
  };

  const removeSelection = (at: Range2) => {
    if (at.flat) return;
    const { start, end } = at;
    const range = document.createRange();
    range.setStart(...place(start.block, start.offset));
    range.setEnd(...place(end.block, end.offset));
    if (start.block === end.block) {
      range.deleteContents();
      fix(start.block);
      own(start.block);
    } else {
      const middle = covered(at).slice(1, -1);
      const tail = document.createRange();
      tail.setStart(range.endContainer, range.endOffset);
      tail.setEnd(end.block, end.block.childNodes.length);
      const rest = tail.extractContents();
      range.setEnd(start.block, start.block.childNodes.length);
      range.deleteContents();
      middle.forEach((block) => block.remove());
      end.block.replaceChildren(rest);
      merge(start.block, end.block);
    }
    select(start);
  };

  /** Plain text at the caret, one line. */
  const insert = (text: string) => {
    const at = selection()?.start;
    if (!at) return;
    const [node, offset] = place(at.block, at.offset);
    if (node instanceof Text) node.insertData(offset, text);
    else at.block.replaceChildren(text);
    own(at.block);
    select({ block: at.block, offset: at.offset + text.length });
  };

  const split = () => {
    const at = selection()?.start;
    if (!at) return;
    const { block, offset } = at;
    const list = isList(block);
    if (list && !textOf(block)) {
      if (levelOf(block)) block.dataset.l = String(levelOf(block) - 1);
      else setKind(block, "p");
      own(block);
      return;
    }
    const next = makeBlock(list ? "li" : "p", levelOf(block));
    if (!offset && textOf(block)) {
      block.before(fillInline(next, ""));
      select({ block, offset: 0 });
      return;
    }
    const range = document.createRange();
    range.setStart(...place(block, offset));
    range.setEnd(block, block.childNodes.length);
    next.append(range.extractContents());
    if (next.textContent && "ai" in block.dataset) next.dataset.ai = "";
    block.after(next);
    for (const each of [block, next]) {
      if (!each.textContent) each.replaceChildren();
      fix(each);
    }
    select({ block: next, offset: 0 });
  };

  const nest = (step: 1 | -1) => {
    const at = selection();
    if (!at) return;
    const items = covered(at).filter(isList);
    if (!items.length) return;
    // Children move with their parent.
    const lowest = Math.min(...items.map(levelOf));
    let next = items[items.length - 1].nextElementSibling;
    while (isList(next) && levelOf(next) > lowest) {
      items.push(next);
      next = next.nextElementSibling;
    }
    const before = items[0].previousElementSibling;
    if (step > 0) {
      if (!isList(before) || lowest > levelOf(before)) return;
      if (items.some((item) => levelOf(item) >= MAX_LEVEL)) return;
    } else if (!lowest) return;
    record();
    items.forEach((item) => {
      item.dataset.l = String(levelOf(item) + step);
    });
    changed();
  };

  const backspace = (block: Block) => {
    const before = block.previousElementSibling as Block | null;
    if (isList(block) && levelOf(block))
      block.dataset.l = String(levelOf(block) - 1);
    else if (block.dataset.t !== "p") setKind(block, "p");
    else if (before) return merge(before, block);
    own(block);
  };

  const onBeforeInput = (event: InputEvent) => {
    const type = event.inputType;
    const at = selection();
    const mine = (act: () => void) => {
      event.preventDefault();
      act();
      changed();
      selection()?.end.block.scrollIntoView({ block: "nearest" });
    };
    if (!at) return event.preventDefault();
    const { start, end } = at;
    if (type === "insertParagraph" || type === "insertLineBreak")
      return mine(() => {
        record();
        removeSelection(at);
        split();
      });
    if (/^insert(Text|ReplacementText|CompositionText)$/.test(type)) {
      const mark =
        event.data === " " &&
        at.flat &&
        start.block.dataset.t === "p" &&
        MARKS[textOf(start.block).slice(0, start.offset)];
      if (mark)
        // Two steps, so that undo gives the typed characters back.
        return mine(() => {
          const { block, offset } = start;
          record();
          insert(" ");
          record();
          removeSelection({
            start: { block, offset: 0 },
            end: { block, offset: offset + 1 },
            flat: false,
          });
          setKind(block, mark);
          select({ block, offset: 0 });
        });
      record(at.flat ? "type" : "");
      if (start.block !== end.block) removeSelection(at);
      return;
    }
    if (type.startsWith("delete")) {
      if (start.block !== end.block)
        return mine(() => {
          record();
          removeSelection(at);
        });
      if (at.flat && type.includes("Backward") && !start.offset)
        return mine(() => {
          record();
          backspace(start.block);
        });
      if (
        at.flat &&
        type.includes("Forward") &&
        start.offset === textOf(start.block).length
      ) {
        const next = start.block.nextElementSibling as Block | null;
        if (!next) return event.preventDefault();
        return mine(() => {
          record();
          merge(start.block, next);
        });
      }
      return record("delete");
    }
    if (type === "formatBold") return record();
    event.preventDefault(); // drops, other formats, native undo
  };

  const onKeyDown = (event: KeyboardEvent) => {
    const command = event.metaKey || event.ctrlKey;
    // By code, so that it works in any keyboard layout.
    if (command && event.code === "KeyZ") {
      event.preventDefault();
      if (event.shiftKey) travel(future, past);
      else travel(past, future);
    } else if (command && event.code === "KeyY") {
      event.preventDefault();
      travel(future, past);
    } else if (command && event.code === "KeyB") {
      event.preventDefault();
      document.execCommand("bold");
    } else if (event.key === "Tab") {
      const at = selection();
      if (!at || !covered(at).some(isList)) return;
      event.preventDefault();
      nest(event.shiftKey ? -1 : 1);
    } else if (event.key === "Escape") {
      root.blur(); // Tab nests inside a list, so Escape is the way out
    }
  };

  const onPaste = (event: ClipboardEvent) => {
    event.preventDefault();
    const at = selection();
    const lines = (event.clipboardData?.getData("text/plain") ?? "")
      .replace(/\r/g, "")
      .split("\n")
      .filter((line, _, all) => line.trim() || all.length === 1);
    if (!at || !lines[0]) return;
    record();
    removeSelection(at);
    lines.forEach((line, i) => {
      if (i) {
        const block = selection()?.start.block;
        if (block && !textOf(block) && isList(block)) setKind(block, "p");
        split();
      }
      insert(line);
    });
    changed();
    selection()?.end.block.scrollIntoView({ block: "nearest" });
  };

  const onCut = (event: ClipboardEvent) => {
    event.preventDefault();
    const at = selection();
    if (!at || at.flat) return;
    event.clipboardData?.setData(
      "text/plain",
      window.getSelection()?.toString() ?? "",
    );
    record();
    removeSelection(at);
    changed();
  };

  // Clicks below the text go to the last line.
  const onMouseDown = (event: MouseEvent) => {
    const last = root.lastElementChild as Block | null;
    if (event.target !== root || !root.isContentEditable || !last) return;
    if (event.offsetY <= last.offsetTop + last.offsetHeight) return;
    event.preventDefault();
    root.focus();
    select({ block: last, offset: textOf(last).length });
  };

  root.addEventListener("beforeinput", onBeforeInput, { signal });
  root.addEventListener(
    "input",
    () => {
      const at = selection();
      if (at) {
        own(at.start.block);
        fix(at.start.block);
      }
      changed();
    },
    { signal },
  );
  root.addEventListener(
    "compositionstart",
    () => {
      isComposing = true;
    },
    { signal },
  );
  root.addEventListener(
    "compositionend",
    () => {
      isComposing = false;
      // Saves the word, and lets in what waited for it.
      changed();
    },
    { signal },
  );
  root.addEventListener("keydown", onKeyDown, { signal });
  root.addEventListener("paste", onPaste, { signal });
  root.addEventListener("cut", onCut, { signal });
  root.addEventListener("mousedown", onMouseDown, { signal });
  document.execCommand("styleWithCSS", false, "false");

  /** What the model is writing right now, with the text each block shows. */
  let written: { block: Block; text: string }[] = [];

  const clearBlank = () => {
    if (root.classList.contains("blank")) root.replaceChildren();
    root.classList.remove("blank");
  };
  const blocksOf = (all: Block[]): NoteBlock[] =>
    all.map((block) => ({
      kind: (block.dataset.t as NoteKind) ?? "p",
      level: levelOf(block),
      text: inlineOf(block),
      ai: "ai" in block.dataset,
    }));

  refresh();

  return {
    record,
    undo: () => travel(past, future),
    set: (blocks) => {
      past.length = future.length = 0;
      written = [];
      root.replaceChildren(
        ...blocks.map((each) =>
          fillInline(makeBlock(each.kind, each.level, each.ai), each.text),
        ),
      );
      refresh();
    },
    update: (blocks, undoable) => {
      const old = children();
      const now = blocksOf(old);
      if (undoable) record();
      const at = root.contains(document.activeElement) ? selection() : null;
      let lost = false;
      const settle = (point: Point | undefined, block: Block, text: string) => {
        if (point?.block !== block) return;
        point.offset = shifted(point.offset, text, textOf(block));
        lost = true;
      };

      const pairs = pairLines(now, blocks);
      const kept = new Map<number, Block>();
      pairs.forEach((to, i) => {
        const block = old[i];
        if (to === null) return;
        kept.set(to, block);
        const next = blocks[to];
        if (sameBlock(now[i], next)) return;
        setKind(block, next.kind, next.level);
        block.toggleAttribute("data-ai", next.ai);
        if (now[i].text === next.text) return;
        const text = textOf(block);
        fillInline(block, next.text);
        settle(at?.start, block, text);
        settle(at?.end, block, text);
      });
      // The lines that stay are never taken out: that would lose the caret.
      let last: Block | null = null;
      blocks.forEach((each, i) => {
        let block = kept.get(i);
        if (!block) {
          block = fillInline(
            makeBlock(each.kind, each.level, each.ai),
            each.text,
          );
          if (last) last.after(block);
          else root.prepend(block);
        }
        last = block;
      });
      const end = (block: Block): Point => ({
        block,
        offset: textOf(block).length,
      });
      old.forEach((block, i) => {
        if (pairs[i] !== null) return;
        const near = (block.previousElementSibling ??
          block.nextElementSibling) as Block | null;
        for (const point of at ? [at.start, at.end] : [])
          if (point.block === block && near) {
            Object.assign(point, end(near));
            lost = true;
          }
        block.remove();
      });
      refresh();
      if (at && lost && at.start.block.isConnected && at.end.block.isConnected)
        select(at.start, at.end);
    },
    composing: () => isComposing,
    append: (markdown) => {
      clearBlank();
      root.append(
        ...parseMarkdown(markdown).map((each) =>
          fillInline(makeBlock(each.kind, each.level, true), each.text),
        ),
      );
      changed();
    },
    dropModel: () => {
      root
        .querySelectorAll(":scope > [data-ai]")
        .forEach((block) => block.remove());
      refresh();
    },
    hasModel: () => !!root.querySelector("[data-ai]"),
    stream: (markdown, done) => {
      const parsed = parseMarkdown(markdown);
      if (parsed.length) clearBlank();
      parsed.forEach(({ kind, level, text }, i) => {
        let line = written[i];
        if (!line) {
          line = { block: makeBlock(kind, level, true), text: "" };
          written.push(line);
          root.append(line.block);
        }
        if (line.block.dataset.t !== kind || levelOf(line.block) !== level)
          setKind(line.block, kind, level);
        const fresh = text.slice(line.text.length);
        const goesOn = text.startsWith(line.text) && !text.includes("**");
        if (goesOn && fresh && !done) {
          const span = document.createElement("span");
          span.className = "new";
          span.textContent = fresh;
          line.block.append(span);
        } else if (text !== line.text || done) {
          // An unfinished pair of asterisks is bold up to the end.
          const open = boldParts(text).length % 2 === 0;
          fillInline(line.block, open ? `${text}**` : text);
        }
        line.text = text;
      });
      written.splice(parsed.length).forEach(({ block }) => block.remove());
      if (done) written = [];
      refresh();
    },
    blocks: () =>
      root.classList.contains("blank") ? [] : blocksOf(children()),
    markdown: () => toMarkdown(blocksOf(children())),
    setEditable: (on) => {
      root.contentEditable = String(on);
    },
    focus: () => root.focus(),
    destroy: () => listeners.abort(),
  };
};
