import { HighlightStyle, StreamLanguage, syntaxHighlighting } from "@codemirror/language";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { tags } from "@lezer/highlight";

const recordHighlight = HighlightStyle.define([
  { tag: tags.atom, color: "var(--foreground)", fontWeight: "600" },
  { tag: tags.propertyName, color: "var(--foreground)" },
  { tag: tags.string, color: "var(--success-foreground)" },
  { tag: tags.number, color: "var(--warning-foreground)" },
  { tag: tags.comment, color: "var(--muted-foreground)", fontStyle: "italic" },
  { tag: [tags.bracket, tags.punctuation], color: "var(--muted-foreground)" },
]);

export const recordLanguage = [StreamLanguage.define(toml), syntaxHighlighting(recordHighlight)];
