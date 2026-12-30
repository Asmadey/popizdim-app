// Notes that changed in two places at once: here and in the backend. The
// common ancestor (`base`) tells who changed what. What the owner typed always
// stays; the news of the backend is put around it.
import type { NoteBlock } from "@/bindings";

type Same<T> = (a: T, b: T) => boolean;

export const sameBlock: Same<NoteBlock> = (a, b) =>
  a.kind === b.kind &&
  a.level === b.level &&
  a.ai === b.ai &&
  a.text === b.text;

export const sameNotes = (a: NoteBlock[], b: NoteBlock[]): boolean =>
  a.length === b.length && a.every((block, i) => sameBlock(block, b[i]));

/** The longest common subsequence: for every item of `a` its index in `b`. */
const match = <T>(a: T[], b: T[], same: Same<T>): (number | null)[] => {
  const width = b.length + 1;
  const best = new Uint32Array((a.length + 1) * width);
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      best[i * width + j] = same(a[i], b[j])
        ? best[(i + 1) * width + j + 1] + 1
        : Math.max(best[(i + 1) * width + j], best[i * width + j + 1]);
  const found: (number | null)[] = a.map(() => null);
  for (let i = 0, j = 0; i < a.length && j < b.length; ) {
    if (same(a[i], b[j])) found[i++] = j++;
    else if (best[(i + 1) * width + j] >= best[i * width + j + 1]) i++;
    else j++;
  }
  return found;
};

const wordsOf = (text: string): string[] =>
  text.match(/[\p{L}\p{N}]+|\s+|[^\p{L}\p{N}\s]/gu) ?? [];

/** The same line before and after an edit. */
const alike: Same<NoteBlock> = (a, b) => {
  if (a.text === b.text) return true;
  if (!a.text || !b.text) return false;
  if (a.text.startsWith(b.text) || b.text.startsWith(a.text)) return true;
  const letters = (text: string) =>
    wordsOf(text).filter((word) => /[\p{L}\p{N}]/u.test(word));
  const [first, second] = [letters(a.text), letters(b.text)];
  const common = match(first, second, (x, y) => x === y).filter(
    (at) => at !== null,
  ).length;
  return common * 2 >= Math.min(first.length, second.length) && common > 0;
};

/** For every line of `a` the line of `b` it is or has become. */
export const pairLines = (
  a: NoteBlock[],
  b: NoteBlock[],
): (number | null)[] => {
  const pairs = match(a, b, sameBlock);
  // Between the lines that did not change, the edited ones are looked for.
  for (let from = 0; from < a.length; ) {
    if (pairs[from] !== null) {
      from++;
      continue;
    }
    let to = from;
    while (to < a.length && pairs[to] === null) to++;
    const start = from ? pairs[from - 1]! + 1 : 0;
    const end = to < a.length ? pairs[to]! : b.length;
    match(a.slice(from, to), b.slice(start, end), alike).forEach((at, i) => {
      if (at !== null) pairs[from + i] = start + at;
    });
    from = to;
  }
  return pairs;
};

const mergeText = (base: string, mine: string, theirs: string): string => {
  if (mine === base) return theirs;
  if (theirs === base || theirs === mine) return mine;
  const [b, m, t] = [base, mine, theirs].map(wordsOf);
  const same = (x: string, y: string) => x === y;
  const inMine = match(b, m, same);
  const inTheirs = match(b, t, same);
  let text = "";
  let [atB, atM, atT] = [0, 0, 0];
  for (let i = 0; i <= b.length; i++) {
    const nextM = i < b.length ? inMine[i] : m.length;
    const nextT = i < b.length ? inTheirs[i] : t.length;
    if (nextM === null || nextT === null) continue;
    // Between two words that both sides kept.
    const was = b.slice(atB, i).join("");
    const my = m.slice(atM, nextM).join("");
    text += my === was ? t.slice(atT, nextT).join("") : my;
    if (i < b.length) text += b[i];
    [atB, atM, atT] = [i + 1, nextM + 1, nextT + 1];
  }
  return text;
};

const mergeLine = (
  base: NoteBlock,
  mine: NoteBlock,
  theirs: NoteBlock,
): NoteBlock => {
  const { kind, level } =
    mine.kind === base.kind && mine.level === base.level ? theirs : mine;
  return {
    kind,
    level,
    text: mergeText(base.text, mine.text, theirs.text),
    // Touched by the owner, it is the owner's.
    ai: mine.ai && theirs.ai,
  };
};

export const mergeNotes = (
  base: NoteBlock[],
  mine: NoteBlock[],
  theirs: NoteBlock[],
): NoteBlock[] => {
  if (sameNotes(mine, base)) return theirs;
  if (sameNotes(theirs, base) || sameNotes(theirs, mine)) return mine;
  const inMine = pairLines(base, mine);
  const inTheirs = pairLines(base, theirs);
  const merged: NoteBlock[] = [];
  let [atMine, atTheirs] = [0, 0];
  const added = (toMine: number, toTheirs: number) => {
    const my = mine.slice(atMine, toMine);
    const news = theirs.slice(atTheirs, toTheirs);
    merged.push(...my);
    // Both may have added the same line.
    merged.push(
      ...news.filter((each) => !my.some((line) => sameBlock(line, each))),
    );
    [atMine, atTheirs] = [toMine, toTheirs];
  };
  base.forEach((line, i) => {
    const [my, their] = [inMine[i], inTheirs[i]];
    added(my ?? atMine, their ?? atTheirs);
    if (my !== null) atMine = my + 1;
    if (their !== null) atTheirs = their + 1;
    if (my !== null && their !== null)
      merged.push(mergeLine(line, mine[my], theirs[their]));
    // Deleted there, but edited here.
    else if (my !== null && !sameBlock(mine[my], line)) merged.push(mine[my]);
  });
  added(mine.length, theirs.length);
  return merged;
};
