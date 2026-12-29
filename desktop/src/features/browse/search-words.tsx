import type { ReactNode } from "react";

type Word = { from: number; to: number; text: string };

const FILTER = /^(?:site|page|pattern):/i;
const WORD_OR_CHARACTER =
  /[\u0e00-\u0eff\u1000-\u109f\u1780-\u17ff\u3005-\u3007\u3040-\u30ff\u31f0-\u31ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\uff66-\uff9f\u{20000}-\u{3ffff}]\p{M}*|(?:(?![\u0e00-\u0eff\u1000-\u109f\u1780-\u17ff\u3005-\u3007\u3040-\u30ff\u31f0-\u31ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\uff66-\uff9f\u{20000}-\u{3ffff}])[\p{L}\p{N}\p{M}])+/gu;

function wordsOf(text: string): Word[] {
  return [...text.matchAll(WORD_OR_CHARACTER)].map((match) => ({
    from: match.index,
    to: match.index + match[0].length,
    text: match[0].normalize("NFKC").toLowerCase(),
  }));
}

export function searchedPhrases(input: string | undefined): string[][] {
  const phrases: string[][] = [];
  for (const [token, quoted] of (input ?? "").matchAll(/"([^"]*)"?|[^\s"]+/g)) {
    if (quoted !== undefined) {
      phrases.push(wordsOf(quoted).map((word) => word.text));
      continue;
    }
    if (FILTER.test(token)) continue;
    let end = -1;
    for (const word of wordsOf(token)) {
      if (word.from === end) phrases[phrases.length - 1].push(word.text);
      else phrases.push([word.text]);
      end = word.to;
    }
  }
  return phrases.filter((phrase) => phrase.length > 0);
}

export function markPhrases(text: string, phrases: string[][]): ReactNode {
  const words = wordsOf(text);
  const found = words.flatMap((word, at) =>
    phrases
      .filter((phrase) => phrase.every((part, index) => words[at + index]?.text === part))
      .map((phrase) => ({ from: word.from, to: words[at + phrase.length - 1].to })),
  );
  const parts: ReactNode[] = [];
  let shown = 0;
  for (const { from, to } of found) {
    const start = Math.max(from, shown);
    if (to <= start) continue;
    parts.push(
      text.slice(shown, start),
      <mark key={start} className="rounded-[3px] bg-found/35 px-0.5 font-semibold text-found-text dark:bg-found/18">
        {text.slice(start, to)}
      </mark>,
    );
    shown = to;
  }
  return parts.length > 0 ? [...parts, text.slice(shown)] : text;
}

export function onlySites(input: string | undefined): boolean {
  return !/(?:^|\s)(?:page|pattern):/i.test((input ?? "").replace(/"[^"]*"?/g, ""));
}

export function searchedText(input: string | undefined): string {
  return [...(input ?? "").matchAll(/"[^"]*"?|[^\s"]+/g)]
    .map(([token]) => (token.startsWith('"') && !/^".*"$/.test(token) ? `${token}"` : token))
    .filter((token) => !FILTER.test(token))
    .join(" ");
}
